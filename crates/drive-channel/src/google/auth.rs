//! OAuth 2.0 access tokens from a stored refresh token (DC5, V18). Tokens never format and
//! never reach logs; the refresh token lives outside the repository in the platform store.
//! Source: https://developers.google.com/identity/protocols/oauth2/native-app#offline
//! Error codes: RFC 6749 §5.2.
use crate::{DriveError, Host, HttpRequest, HttpResponse, Method, net::HttpTransport};
use cpfs_core_types::{Clock, MonoTime};
use hyper::header::{CONTENT_TYPE, HeaderValue};
use serde_json::Value;
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use zeroize::Zeroizing;

pub const TOKEN_HOST: &str = "oauth2.googleapis.com";
/// Refresh this long before Google's stated expiry, so a token never expires mid-request.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TOKEN_RESPONSE: usize = 16 * 1024;

fn token_chars(s: &str) -> bool {
    !s.is_empty() && s.len() <= 4096 && s.bytes().all(|b| b.is_ascii_graphic())
}

/// Installed-app client. Google says such a secret "is obviously not treated as a secret",
/// but it is still kept out of logs.
pub struct OAuthClient {
    id: String,
    secret: Zeroizing<String>,
}

impl OAuthClient {
    pub fn new(id: &str, secret: &str) -> Result<Self, DriveError> {
        if !token_chars(id) || !token_chars(secret) {
            return Err(DriveError::Config);
        }
        Ok(Self {
            id: id.to_owned(),
            secret: Zeroizing::new(secret.to_owned()),
        })
    }
}

pub struct RefreshToken(Zeroizing<String>);

impl RefreshToken {
    pub fn from_store(s: &str) -> Result<Self, DriveError> {
        if token_chars(s) {
            Ok(Self(Zeroizing::new(s.to_owned())))
        } else {
            Err(DriveError::Config)
        }
    }
}

struct AccessToken {
    header: HeaderValue,
    refresh_at: MonoTime,
}

/// `application/x-www-form-urlencoded` (WHATWG URL §5.2): unreserved bytes pass, the rest
/// is percent-encoded.
fn form_encode(pairs: &[(&str, &str)]) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::new());
    for (i, (key, value)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        for (j, part) in [key, value].into_iter().enumerate() {
            if j > 0 {
                out.push('=');
            }
            for b in part.bytes() {
                if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                    out.push(char::from(b));
                } else {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
        }
    }
    out
}

fn refresh_error(response: &HttpResponse) -> DriveError {
    let code = serde_json::from_slice::<Value>(&response.body)
        .ok()
        .and_then(|v| v.get("error")?.as_str().map(str::to_owned));
    match (response.status, code.as_deref()) {
        (400 | 401, Some("invalid_grant")) => DriveError::InvalidGrant,
        (400 | 401, Some("invalid_client" | "unauthorized_client")) => DriveError::Config,
        (429, _) => DriveError::RateLimited,
        (500..=599, _) => DriveError::Server,
        (400, _) => DriveError::BadRequest,
        _ => DriveError::Malformed,
    }
}

fn parse_token(body: &[u8], now: MonoTime) -> Result<AccessToken, DriveError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| DriveError::Malformed)?;
    let token = value
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| token_chars(t))
        .ok_or(DriveError::Malformed)?;
    let lifetime = value
        .get("expires_in")
        .and_then(Value::as_u64)
        .filter(|s| (1..=86_400).contains(s))
        .ok_or(DriveError::Malformed)?;
    let kind = value.get("token_type").and_then(Value::as_str);
    if !kind.is_some_and(|k| k.eq_ignore_ascii_case("bearer")) {
        return Err(DriveError::Malformed);
    }
    let usable = Duration::from_secs(lifetime).saturating_sub(EXPIRY_MARGIN);
    let mut header =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| DriveError::Malformed)?;
    header.set_sensitive(true);
    Ok(AccessToken {
        header,
        refresh_at: now.checked_add(usable).ok_or(DriveError::Malformed)?,
    })
}

/// Hands out a valid `Authorization` value, refreshing when the cached one is about to
/// expire or after `invalidate` (a 401 from Drive).
pub struct TokenSource<T> {
    transport: Arc<T>,
    client: OAuthClient,
    refresh: RefreshToken,
    clock: Arc<dyn Clock>,
    cached: Mutex<Option<AccessToken>>,
}

impl<T: HttpTransport> TokenSource<T> {
    pub fn new(
        transport: Arc<T>,
        client: OAuthClient,
        refresh: RefreshToken,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            transport,
            client,
            refresh,
            clock,
            cached: Mutex::new(None),
        }
    }

    fn cached(&self) -> MutexGuard<'_, Option<AccessToken>> {
        self.cached.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn invalidate(&self) {
        *self.cached() = None;
    }

    pub async fn authorization(&self) -> Result<HeaderValue, DriveError> {
        let now = self.clock.mono();
        if let Some(token) = self.cached().as_ref()
            && now.since(token.refresh_at).is_none()
        {
            return Ok(token.header.clone());
        }
        let body = form_encode(&[
            ("client_id", &self.client.id),
            ("client_secret", &self.client.secret),
            ("refresh_token", &self.refresh.0),
            ("grant_type", "refresh_token"),
        ]);
        let request = HttpRequest {
            method: Method::Post,
            host: Host::parse(TOKEN_HOST)?,
            path: "/token".to_owned(),
            headers: vec![(
                CONTENT_TYPE,
                HeaderValue::from_static("application/x-www-form-urlencoded"),
            )],
            body: body.as_bytes().to_vec(),
            timeout: TOKEN_TIMEOUT,
            max_body: MAX_TOKEN_RESPONSE,
        };
        let response = self.transport.send(request).await?;
        if response.status != 200 {
            return Err(refresh_error(&response));
        }
        let token = parse_token(&response.body, self.clock.mono())?;
        let header = token.header.clone();
        *self.cached() = Some(token);
        Ok(header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_encoding_escapes_everything_but_unreserved_bytes() {
        let encoded = form_encode(&[("a b", "1/2+3=é"), ("k", "-._~")]);
        assert_eq!(encoded.as_str(), "a%20b=1%2F2%2B3%3D%C3%A9&k=-._~");
    }

    #[test]
    fn token_responses_are_validated() {
        let now = MonoTime::from_elapsed(Duration::ZERO);
        let ok =
            br#"{"access_token":"ya29.x","expires_in":3599,"token_type":"Bearer","scope":"s"}"#;
        let token = parse_token(ok, now).unwrap();
        assert!(token.header.is_sensitive());
        assert_eq!(
            token.refresh_at,
            MonoTime::from_elapsed(Duration::from_secs(3539))
        );
        for bad in [
            &br#"{"access_token":"","expires_in":3599,"token_type":"Bearer"}"#[..],
            br#"{"access_token":"a b","expires_in":3599,"token_type":"Bearer"}"#,
            br#"{"access_token":"x","expires_in":0,"token_type":"Bearer"}"#,
            br#"{"access_token":"x","expires_in":-5,"token_type":"Bearer"}"#,
            br#"{"access_token":"x","expires_in":3599,"token_type":"mac"}"#,
            br#"{"access_token":"x","expires_in":3599}"#,
            b"not json",
        ] {
            assert_eq!(parse_token(bad, now).err(), Some(DriveError::Malformed));
        }
    }

    #[test]
    fn secrets_are_validated_without_echoing_them() {
        assert!(OAuthClient::new("id.apps.googleusercontent.com", "s").is_ok());
        assert_eq!(OAuthClient::new("", "s").err(), Some(DriveError::Config));
        assert_eq!(
            OAuthClient::new("id", "has space").err(),
            Some(DriveError::Config)
        );
        assert!(RefreshToken::from_store("1//0g").is_ok());
        assert_eq!(RefreshToken::from_store("").err(), Some(DriveError::Config));
    }
}
