#![cfg(test)]
//! Runs the trait contract suite through `GoogleDrive` against an in-process REST emulator
//! backed by `FakeDrive`. The emulator speaks the documented wire shapes (string sizes, hex
//! MD5, `fields` selection, multipart, resumable 308) so the REST translation is exercised.
#[path = "contract.rs"]
mod contract;

use cpfs_core_types::{Clock, FakeClock, MonoTime, WallTime};
use cpfs_drive_channel::{
    API_HOST, AppProperties, ByteRange, ChangeCursor, DriveChannel, DriveError, FakeDrive, Fault,
    FileId, GoogleDrive, HttpRequest, HttpResponse, HttpTransport, Method, NewObject, OAuthClient,
    ObjectKind, ObjectMeta, ObjectName, Op, PageToken, PublishOutcome, RefreshToken, TOKEN_HOST,
    TokenSource, UploadProgress, UploadSession, publish_small,
};
use hyper::header::{HeaderName, HeaderValue};
use md5::{Digest, Md5};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

const FOLDER: &str = "application/vnd.google-apps.folder";

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(n, _)| n.as_str() == name)
        .map(|(_, v)| v.to_str().unwrap())
}

fn reply(status: u16, body: Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![],
        body: body.to_string().into_bytes(),
    }
}

/// Google's error responses for the fake's errors (handle-errors guide).
fn error(e: DriveError) -> HttpResponse {
    let (status, reason) = match e {
        DriveError::NotFound | DriveError::UploadSessionExpired => (404, "notFound"),
        DriveError::AlreadyExists => (409, "duplicate"),
        DriveError::BadRequest | DriveError::Limit => (400, "badRequest"),
        DriveError::InvalidPageToken => (410, "invalid"),
        DriveError::RangeNotSatisfiable => (416, "requestedRangeNotSatisfiable"),
        DriveError::RateLimited => (403, "userRateLimitExceeded"),
        DriveError::NoAccess => (403, "appNotAuthorizedToFile"),
        DriveError::StorageQuota => (403, "storageQuotaExceeded"),
        DriveError::Unauthorized => (401, "authError"),
        _ => (503, "backendError"),
    };
    reply(
        status,
        json!({"error": {"code": status, "message": "m", "errors": [{"reason": reason}]}}),
    )
}

/// Only the requested fields, like Drive's `fields` parameter.
fn resource(meta: &ObjectMeta, fields: &str) -> Value {
    let mut out = Map::new();
    let mut put = |key: &str, value: Value| {
        if fields.contains(key) {
            out.insert(key.to_owned(), value);
        }
    };
    put("id", json!(meta.id.as_str()));
    put("name", json!(meta.name.as_str()));
    if let Some(parent) = &meta.parent {
        put("parents", json!([parent.as_str()]));
    }
    let folder = meta.kind == ObjectKind::Folder;
    put(
        "mimeType",
        json!(if folder {
            FOLDER
        } else {
            "application/octet-stream"
        }),
    );
    if !folder {
        put("size", json!(meta.size.to_string()));
        let md5 = meta.md5.unwrap();
        put(
            "md5Checksum",
            json!(md5.iter().map(|b| format!("{b:02x}")).collect::<String>()),
        );
    }
    let props: Map<String, Value> = meta
        .app_properties
        .iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    put("appProperties", Value::Object(props));
    put("trashed", json!(meta.trashed));
    Value::Object(out)
}

fn new_object(meta: &Value) -> NewObject {
    let mut app_properties = AppProperties::new();
    for (k, v) in meta["appProperties"].as_object().unwrap() {
        app_properties.insert(k, v.as_str().unwrap()).unwrap();
    }
    NewObject {
        id: FileId::parse(meta["id"].as_str().unwrap()).unwrap(),
        parent: meta["parents"]
            .as_array()
            .map(|p| FileId::parse(p[0].as_str().unwrap()).unwrap()),
        name: ObjectName::parse(meta["name"].as_str().unwrap()).unwrap(),
        app_properties,
    }
}

struct Session {
    upload: UploadSession,
    total: u64,
    fields: String,
}

struct Emulator {
    drive: FakeDrive,
    sessions: Mutex<HashMap<String, Session>>,
    next_session: AtomicU64,
    tokens_issued: AtomicU64,
    reject_next_call: AtomicBool,
    raw_next_calls: Mutex<VecDeque<HttpResponse>>,
    calls: Mutex<Vec<(Method, String)>>,
}

impl Emulator {
    fn new(drive: FakeDrive) -> Self {
        Self {
            drive,
            sessions: Mutex::new(HashMap::new()),
            next_session: AtomicU64::new(0),
            tokens_issued: AtomicU64::new(0),
            reject_next_call: AtomicBool::new(false),
            raw_next_calls: Mutex::new(VecDeque::new()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn token(&self) -> HttpResponse {
        let n = self.tokens_issued.fetch_add(1, Ordering::SeqCst) + 1;
        reply(
            200,
            json!({"access_token": format!("ya29.emu-{n}"), "expires_in": 3600, "token_type": "Bearer"}),
        )
    }

    async fn upload_put(
        &self,
        request: &HttpRequest,
        id: &str,
    ) -> Result<HttpResponse, DriveError> {
        let (upload, total, fields) = {
            let sessions = self.sessions.lock().unwrap();
            let s = sessions.get(id).ok_or(DriveError::UploadSessionExpired)?;
            (s.upload.clone(), s.total, s.fields.clone())
        };
        let range = header(request, "content-range").unwrap();
        let (span, declared) = range
            .strip_prefix("bytes ")
            .unwrap()
            .split_once('/')
            .unwrap();
        assert_eq!(declared.parse::<u64>().unwrap(), total);
        // `bytes */0` is the only way to send the final (empty) chunk of a zero-byte file, so
        // it completes the upload. UNVERIFIED on real Drive: checked in the real contract run.
        let progress = if span == "*" && total == 0 {
            self.drive.upload_chunk(&upload, 0, &[], 0).await?
        } else if span == "*" {
            self.drive.upload_status(&upload, total).await?
        } else {
            let (start, end) = span.split_once('-').unwrap();
            let (start, end): (u64, u64) = (start.parse().unwrap(), end.parse().unwrap());
            assert_eq!(end - start + 1, request.body.len() as u64);
            self.drive
                .upload_chunk(&upload, start, &request.body, total)
                .await?
        };
        Ok(match progress {
            UploadProgress::Complete(meta) => reply(200, resource(&meta, &fields)),
            UploadProgress::Incomplete { received } => HttpResponse {
                status: 308,
                headers: (received > 0)
                    .then(|| {
                        let range = format!("bytes=0-{}", received - 1);
                        (
                            HeaderName::from_static("range"),
                            HeaderValue::from_str(&range).unwrap(),
                        )
                    })
                    .into_iter()
                    .collect(),
                body: vec![],
            },
        })
    }

    async fn route(&self, request: &HttpRequest) -> Result<HttpResponse, DriveError> {
        let (base, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
        let q: HashMap<String, String> = query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap();
                (k.to_owned(), decode(v))
            })
            .collect();
        let fields = q
            .get("fields")
            .cloned()
            .unwrap_or_else(|| "id,name,mimeType".to_owned());
        let segments: Vec<&str> = base.trim_start_matches('/').split('/').collect();
        match (request.method, segments.as_slice()) {
            (Method::Get, ["drive", "v3", "files", "generateIds"]) => {
                assert_eq!(
                    (q["space"].as_str(), q["type"].as_str()),
                    ("drive", "files")
                );
                let ids = self.drive.generate_ids(q["count"].parse().unwrap()).await?;
                Ok(reply(
                    200,
                    json!({"ids": ids.iter().map(FileId::as_str).collect::<Vec<_>>()}),
                ))
            }
            (Method::Post, ["drive", "v3", "files"]) => {
                assert!(
                    header(request, "content-type")
                        .unwrap()
                        .starts_with("application/json")
                );
                let meta: Value = serde_json::from_slice(&request.body).unwrap();
                assert_eq!(meta["mimeType"], FOLDER);
                let created = self.drive.create_folder(&new_object(&meta)).await?;
                Ok(reply(200, resource(&created, &fields)))
            }
            (Method::Post, ["upload", "drive", "v3", "files"])
                if q["uploadType"] == "multipart" =>
            {
                let content_type = header(request, "content-type").unwrap();
                let boundary = content_type
                    .strip_prefix("multipart/related; boundary=")
                    .unwrap();
                let delimiter = format!("--{boundary}");
                let body = &request.body;
                let find = |from: usize, needle: &[u8]| {
                    from + body[from..]
                        .windows(needle.len())
                        .position(|w| w == needle)
                        .unwrap()
                };
                let meta_start = find(0, b"\r\n\r\n") + 4;
                let meta_end = find(meta_start, format!("\r\n{delimiter}").as_bytes());
                let meta: Value = serde_json::from_slice(&body[meta_start..meta_end]).unwrap();
                let media_start = find(meta_end + 2, b"\r\n\r\n") + 4;
                let media_end = body.len() - format!("\r\n{delimiter}--").len();
                assert!(body.ends_with(format!("\r\n{delimiter}--").as_bytes()));
                let created = self
                    .drive
                    .create_small(&new_object(&meta), &body[media_start..media_end])
                    .await?;
                Ok(reply(200, resource(&created, &fields)))
            }
            (Method::Post, ["upload", "drive", "v3", "files"])
                if q["uploadType"] == "resumable" =>
            {
                let total: u64 = header(request, "x-upload-content-length")
                    .unwrap()
                    .parse()
                    .unwrap();
                let meta: Value = serde_json::from_slice(&request.body).unwrap();
                let upload = self.drive.start_upload(&new_object(&meta), total).await?;
                let id = format!("emu{}", self.next_session.fetch_add(1, Ordering::SeqCst));
                let location = format!(
                    "https://{API_HOST}/upload/drive/v3/files?uploadType=resumable&upload_id={id}"
                );
                self.sessions.lock().unwrap().insert(
                    id,
                    Session {
                        upload,
                        total,
                        fields,
                    },
                );
                Ok(HttpResponse {
                    status: 200,
                    headers: vec![(
                        HeaderName::from_static("location"),
                        HeaderValue::from_str(&location).unwrap(),
                    )],
                    body: vec![],
                })
            }
            (Method::Put, ["upload", "drive", "v3", "files"]) => {
                self.upload_put(request, &q["upload_id"]).await
            }
            (Method::Get, ["drive", "v3", "files", id])
                if q.get("alt").map(String::as_str) == Some("media") =>
            {
                let id = FileId::parse(id).unwrap();
                match header(request, "range") {
                    None => Ok(HttpResponse {
                        status: 200,
                        headers: vec![],
                        body: self.drive.download(&id, None).await?,
                    }),
                    Some(range) => {
                        let (a, b) = range
                            .strip_prefix("bytes=")
                            .unwrap()
                            .split_once('-')
                            .unwrap();
                        let range = ByteRange::new(a.parse().unwrap(), b.parse().unwrap()).unwrap();
                        let body = self.drive.download(&id, Some(range)).await?;
                        let size = self.drive.get(&id).await?.size;
                        let span = format!(
                            "bytes {}-{}/{size}",
                            range.start(),
                            range.start() + body.len() as u64 - 1
                        );
                        Ok(HttpResponse {
                            status: 206,
                            headers: vec![(
                                HeaderName::from_static("content-range"),
                                HeaderValue::from_str(&span).unwrap(),
                            )],
                            body,
                        })
                    }
                }
            }
            (Method::Get, ["drive", "v3", "files", id]) => {
                let meta = self.drive.get(&FileId::parse(id).unwrap()).await?;
                Ok(reply(200, resource(&meta, &fields)))
            }
            (Method::Delete, ["drive", "v3", "files", id]) => {
                self.drive.delete(&FileId::parse(id).unwrap()).await?;
                Ok(HttpResponse {
                    status: 204,
                    headers: vec![],
                    body: vec![],
                })
            }
            (Method::Get, ["drive", "v3", "files"]) => {
                let query = &q["q"];
                let parent = query
                    .strip_prefix('\'')
                    .and_then(|r| r.strip_suffix("' in parents and trashed = false"))
                    .unwrap();
                let parent = (parent != "root").then(|| FileId::parse(parent).unwrap());
                let token = q.get("pageToken").map(|t| PageToken::parse(t).unwrap());
                let page = self
                    .drive
                    .list_children(parent.as_ref(), token.as_ref())
                    .await?;
                let inner = fields.strip_prefix("nextPageToken,files(").unwrap();
                let mut out = json!({"files": page.objects.iter().map(|m| resource(m, inner)).collect::<Vec<_>>()});
                if let Some(next) = page.next {
                    out["nextPageToken"] = json!(next.as_str());
                }
                Ok(reply(200, out))
            }
            (Method::Get, ["drive", "v3", "changes", "startPageToken"]) => {
                let token = self.drive.start_page_token().await?;
                Ok(reply(200, json!({"startPageToken": token.as_str()})))
            }
            (Method::Get, ["drive", "v3", "changes"]) => {
                assert_eq!(q["includeRemoved"], "true");
                let page = self
                    .drive
                    .changes(&PageToken::parse(&q["pageToken"]).unwrap())
                    .await?;
                let changes: Vec<Value> = page
                    .changes
                    .iter()
                    .map(|c| {
                        let mut v = json!({"fileId": c.file_id.as_str(), "removed": c.removed, "changeType": "file"});
                        if let Some(meta) = &c.object {
                            v["file"] = resource(meta, &fields);
                        }
                        v
                    })
                    .collect();
                let mut out = json!({"changes": changes});
                match page.cursor {
                    ChangeCursor::More(t) => out["nextPageToken"] = json!(t.as_str()),
                    ChangeCursor::UpToDate(t) => out["newStartPageToken"] = json!(t.as_str()),
                }
                Ok(reply(200, out))
            }
            other => panic!("unrouted request {other:?}"),
        }
    }
}

impl HttpTransport for Emulator {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, DriveError> {
        if request.host.as_str() == TOKEN_HOST {
            return Ok(self.token());
        }
        assert_eq!(request.host.as_str(), API_HOST);
        let issued = self.tokens_issued.load(Ordering::SeqCst);
        assert_eq!(
            header(&request, "authorization"),
            Some(format!("Bearer ya29.emu-{issued}").as_str())
        );
        self.calls
            .lock()
            .unwrap()
            .push((request.method, request.path.clone()));
        let raw = self.raw_next_calls.lock().unwrap().pop_front();
        if let Some(raw) = raw {
            return Ok(raw);
        }
        if self.reject_next_call.swap(false, Ordering::SeqCst) {
            return Ok(error(DriveError::Unauthorized));
        }
        Ok(self.route(&request).await.unwrap_or_else(error))
    }
}

fn google() -> (GoogleDrive<Emulator>, Arc<Emulator>, FakeDrive) {
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ));
    let drive = FakeDrive::new(clock.clone());
    let emulator = Arc::new(Emulator::new(drive.clone()));
    let tokens = TokenSource::new(
        emulator.clone(),
        OAuthClient::new("client.apps.googleusercontent.com", "emulator").unwrap(),
        RefreshToken::from_store("1//emulator").unwrap(),
        clock,
    );
    (
        GoogleDrive::new(emulator.clone(), tokens).unwrap(),
        emulator,
        drive,
    )
}

#[tokio::test]
async fn google_client_passes_the_contract_suite() {
    let (client, emulator, _) = google();
    contract::run_contract(&client).await;
    assert_eq!(emulator.tokens_issued.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn google_client_follows_page_tokens() {
    let (client, _, drive) = google();
    drive.set_page_size(1);
    contract::run_contract(&client).await;
}

#[tokio::test]
async fn a_401_refreshes_the_token_and_retries_once() {
    let (client, emulator, _) = google();
    client.start_page_token().await.unwrap();
    emulator.reject_next_call.store(true, Ordering::SeqCst);
    client.start_page_token().await.unwrap();
    assert_eq!(emulator.tokens_issued.load(Ordering::SeqCst), 2);
    assert_eq!(emulator.calls.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn drive_errors_round_trip_through_http_statuses() {
    let (client, _, drive) = google();
    for (op, injected) in [
        (Op::Get, DriveError::RateLimited),
        (Op::Get, DriveError::NoAccess),
        (Op::Get, DriveError::StorageQuota),
        (Op::Get, DriveError::Server),
        (Op::Changes, DriveError::InvalidPageToken),
    ] {
        drive.fail_next(op, Fault::Fail(injected));
        let result = match op {
            Op::Get => client.get(&FileId::parse("x").unwrap()).await.map(drop),
            _ => client
                .changes(&PageToken::parse("1").unwrap())
                .await
                .map(drop),
        };
        assert_eq!(result, Err(injected));
    }
    let session = UploadSession::from_persisted(
        "https://www.googleapis.com/upload/drive/v3/files?upload_id=gone",
    )
    .unwrap();
    assert_eq!(
        client.upload_status(&session, 5).await,
        Err(DriveError::UploadSessionExpired)
    );
    let foreign = UploadSession::from_persisted("https://evil.example/upload?upload_id=1").unwrap();
    assert_eq!(
        client.upload_status(&foreign, 5).await,
        Err(DriveError::Malformed)
    );
    assert_eq!(
        client.upload_chunk(&session, 4, b"xx", 5).await,
        Err(DriveError::Limit)
    );
    assert_eq!(client.generate_ids(0).await, Err(DriveError::Limit));
}

#[tokio::test]
async fn publish_over_rest_survives_a_lost_response() {
    let (client, _, drive) = google();
    let id = client.generate_ids(1).await.unwrap().remove(0);
    let new = NewObject {
        id: id.clone(),
        parent: None,
        name: ObjectName::parse("b-1").unwrap(),
        app_properties: AppProperties::new(),
    };
    drive.fail_next(Op::CreateSmall, Fault::LoseResponse(DriveError::Server));
    assert_eq!(
        publish_small(&client, &new, b"batch").await,
        Err(DriveError::Server)
    );
    let outcome = publish_small(&client, &new, b"batch").await.unwrap();
    let PublishOutcome::AlreadyPresent(meta) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(meta.md5, Some(Md5::digest(b"batch").into()));
    drive
        .external_rename(&id, ObjectName::parse("ok").unwrap())
        .unwrap();
    assert!(matches!(
        publish_small(&client, &new, b"batch").await,
        Ok(PublishOutcome::Misplaced(_))
    ));
}

fn raw(status: u16, body: &str) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![],
        body: body.as_bytes().to_vec(),
    }
}

async fn pending(client: &GoogleDrive<Emulator>) -> NewObject {
    NewObject {
        id: client.generate_ids(1).await.unwrap().remove(0),
        parent: None,
        name: ObjectName::parse("b-9").unwrap(),
        app_properties: AppProperties::new(),
    }
}

/// Security review 2026-10-15 (M): a 403 about the account or project must not look like
/// "this object is gone", or every publish would burn its ID.
#[tokio::test]
async fn account_wide_403s_stop_instead_of_burning_ids() {
    let (client, emulator, _) = google();
    let new = pending(&client).await;
    for body in [
        "<html><title>Sorry...</title></html>",
        r#"{"error":{"errors":[{"reason":"accessNotConfigured"}],"code":403}}"#,
        r#"{"error":{"errors":[{"reason":"insufficientPermissions"}],"code":403}}"#,
    ] {
        emulator
            .raw_next_calls
            .lock()
            .unwrap()
            .push_back(raw(403, body));
        assert_eq!(
            publish_small(&client, &new, b"x").await,
            Err(DriveError::Forbidden),
            "{body}"
        );
    }
    let gone = r#"{"error":{"errors":[{"reason":"appNotAuthorizedToFile"}],"code":403}}"#;
    emulator
        .raw_next_calls
        .lock()
        .unwrap()
        .push_back(raw(403, gone));
    assert_eq!(
        publish_small(&client, &new, b"x").await,
        Ok(PublishOutcome::IdBurned)
    );
}

#[tokio::test]
async fn a_create_reply_about_another_object_is_malformed() {
    let (client, emulator, _) = google();
    let new = pending(&client).await;
    let other = json!({"id": "OTHER", "name": "b-9", "size": "999",
        "mimeType": "application/octet-stream", "md5Checksum": "00000000000000000000000000000000"});
    {
        let mut queue = emulator.raw_next_calls.lock().unwrap();
        queue.push_back(raw(404, "{}"));
        queue.push_back(reply(200, other));
    }
    assert_eq!(
        publish_small(&client, &new, b"x").await,
        Err(DriveError::Malformed)
    );
}

#[tokio::test]
async fn ranges_are_bounded_and_partial_replies_must_match() {
    let (client, emulator, _) = google();
    let new = pending(&client).await;
    client.create_small(&new, &[7; 100]).await.unwrap();
    for (a, b) in [(0, u64::MAX), (0, 16 * 1024 * 1024)] {
        let range = ByteRange::new(a, b).unwrap();
        assert_eq!(
            client.download(&new.id, Some(range)).await,
            Err(DriveError::Limit)
        );
    }
    let range = ByteRange::new(10, 19).unwrap();
    assert_eq!(
        client.download(&new.id, Some(range)).await.unwrap(),
        vec![7; 10]
    );
    let wrong = HttpResponse {
        status: 206,
        headers: vec![(
            HeaderName::from_static("content-range"),
            HeaderValue::from_static("bytes 50-59/100"),
        )],
        body: vec![7; 10],
    };
    emulator.raw_next_calls.lock().unwrap().push_back(wrong);
    assert_eq!(
        client.download(&new.id, Some(range)).await,
        Err(DriveError::Malformed)
    );
}
