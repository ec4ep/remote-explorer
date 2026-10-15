#![cfg(test)]
use cpfs_core_types::{Clock, FakeClock, MonoTime, WallTime};
use cpfs_drive_channel::{
    DriveError, HttpRequest, HttpResponse, HttpTransport, Method, OAuthClient, RefreshToken,
    TOKEN_HOST, TokenSource,
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Replays canned responses and records every request.
#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<Result<HttpResponse, DriveError>>>,
    seen: Mutex<Vec<HttpRequest>>,
}

impl Script {
    fn reply(&self, status: u16, body: &str) {
        self.replies.lock().unwrap().push_back(Ok(HttpResponse {
            status,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        }));
    }
    fn fail(&self, error: DriveError) {
        self.replies.lock().unwrap().push_back(Err(error));
    }
    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

impl HttpTransport for Script {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, DriveError> {
        self.seen.lock().unwrap().push(request);
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request")
    }
}

const TOKEN: &str = r#"{"access_token":"ya29.first","expires_in":3600,"token_type":"Bearer"}"#;

fn source() -> (TokenSource<Script>, Arc<Script>, Arc<FakeClock>) {
    let script = Arc::new(Script::default());
    let clock = Arc::new(FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ));
    let shared: Arc<dyn Clock> = clock.clone();
    let tokens = TokenSource::new(
        script.clone(),
        OAuthClient::new("client.apps.googleusercontent.com", "not-a-real-secret").unwrap(),
        RefreshToken::from_store("1//refresh-test").unwrap(),
        shared,
    );
    (tokens, script, clock)
}

#[tokio::test]
async fn refreshes_once_then_caches_until_a_minute_before_expiry() {
    let (tokens, script, clock) = source();
    script.reply(200, TOKEN);
    let header = tokens.authorization().await.unwrap();
    assert_eq!(header.to_str().unwrap(), "Bearer ya29.first");
    assert_eq!(format!("{header:?}"), "Sensitive");
    {
        let seen = script.seen.lock().unwrap();
        let request = &seen[0];
        assert_eq!(
            (request.method, request.host.as_str()),
            (Method::Post, TOKEN_HOST)
        );
        assert_eq!(request.path, "/token");
        assert_eq!(
            String::from_utf8(request.body.clone()).unwrap(),
            "client_id=client.apps.googleusercontent.com&client_secret=not-a-real-secret\
             &refresh_token=1%2F%2Frefresh-test&grant_type=refresh_token"
        );
    }
    clock.advance(Duration::from_secs(3539)).unwrap();
    assert_eq!(tokens.authorization().await.unwrap(), header);
    assert_eq!(script.requests(), 1);
    clock.advance(Duration::from_secs(1)).unwrap();
    script.reply(200, &TOKEN.replace("first", "second"));
    let renewed = tokens.authorization().await.unwrap();
    assert_eq!(renewed.to_str().unwrap(), "Bearer ya29.second");
    assert_eq!(script.requests(), 2);
}

#[tokio::test]
async fn invalidation_after_a_401_forces_a_refresh() {
    let (tokens, script, _) = source();
    script.reply(200, TOKEN);
    tokens.authorization().await.unwrap();
    tokens.invalidate();
    script.reply(200, TOKEN);
    tokens.authorization().await.unwrap();
    assert_eq!(script.requests(), 2);
}

#[tokio::test]
async fn refresh_failures_are_classified_and_nothing_is_cached() {
    let (tokens, script, _) = source();
    let cases = [
        (
            400,
            r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
            DriveError::InvalidGrant,
        ),
        (401, r#"{"error":"invalid_client"}"#, DriveError::Config),
        (
            400,
            r#"{"error":"unauthorized_client"}"#,
            DriveError::Config,
        ),
        (
            400,
            r#"{"error":"invalid_request"}"#,
            DriveError::BadRequest,
        ),
        (429, "", DriveError::RateLimited),
        (503, "<html>", DriveError::Server),
        (302, "", DriveError::Malformed),
        (200, r#"{"access_token":"x"}"#, DriveError::Malformed),
    ];
    for (status, body, expected) in cases {
        script.reply(status, body);
        assert_eq!(
            tokens.authorization().await.err(),
            Some(expected),
            "{status} {body}"
        );
    }
    script.fail(DriveError::ProxyDenied);
    assert_eq!(
        tokens.authorization().await.err(),
        Some(DriveError::ProxyDenied)
    );
    script.reply(200, TOKEN);
    assert!(tokens.authorization().await.is_ok());
    assert_eq!(script.requests(), cases.len() + 2);
}
