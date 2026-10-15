//! Drive API v3 REST client implementing [`DriveChannel`] (ADR-004, SPEC-drive-channel D3b).
//! Endpoints: https://developers.google.com/workspace/drive/api/reference/rest/v3
use super::{TokenSource, error::classify};
use crate::{
    AppProperties, ByteRange, Change, ChangeCursor, ChangePage, DriveChannel, DriveError, FileId,
    Host, HttpRequest, HttpResponse, HttpTransport, ListPage, MAX_SMALL_OBJECT, Method, NewObject,
    ObjectKind, ObjectMeta, ObjectName, PageToken, UploadProgress, UploadSession,
};
use hyper::header::{AUTHORIZATION, CONTENT_RANGE, CONTENT_TYPE, HeaderName, HeaderValue, RANGE};
use serde_json::{Map, Value, json};
use std::{sync::Arc, time::Duration};

pub const API_HOST: &str = "www.googleapis.com";
const API_ORIGIN: &str = "https://www.googleapis.com/";
const FIELDS: &str = "id,name,parents,mimeType,size,md5Checksum,appProperties,trashed";
const FOLDER_MIME: &str = "application/vnd.google-apps.folder";
const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
/// Floor rate for transfer timeouts, well below the 25-48 Mbit/s measured through the proxy
/// (05 §3), so a slow but working transfer is never cut (SPEC-drive-channel DC4).
const MIN_RATE: u64 = 256 * 1024;

/// `30 s + len / MIN_RATE`, at least 60 s.
fn transfer_timeout(len: usize) -> Duration {
    let secs = 30 + len as u64 / MIN_RATE;
    Duration::from_secs(secs.max(60))
}
const MAX_JSON: usize = 1024 * 1024;
/// Whole-object downloads are for control objects; blobs are read by `Range`.
const MAX_WHOLE_DOWNLOAD: usize = MAX_SMALL_OBJECT;
const PAGE_SIZE: u32 = 100;
const MAX_GENERATED_IDS: u16 = 1000;
/// Ranged reads are chunk-sized; larger requests are a caller bug.
const MAX_RANGE: u64 = crate::MAX_CHUNK;

/// Percent-encodes everything except RFC 3986 unreserved bytes.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hex16(s: &str) -> Result<[u8; 16], DriveError> {
    // from_str_radix alone would accept a leading '+'.
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DriveError::Malformed);
    }
    let mut out = [0; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        let pair = s.get(2 * i..2 * i + 2).ok_or(DriveError::Malformed)?;
        *byte = u8::from_str_radix(pair, 16).map_err(|_| DriveError::Malformed)?;
    }
    Ok(out)
}

/// A Drive `File` resource. Untrusted: only routing data, every field validated.
pub fn parse_meta(value: &Value) -> Result<ObjectMeta, DriveError> {
    let id = FileId::parse(value.get("id").and_then(Value::as_str).unwrap_or_default())?;
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .and_then(|n| ObjectName::parse(n).ok())
        .unwrap_or_else(ObjectName::foreign);
    let parent = match value.get("parents").and_then(Value::as_array) {
        Some(parents) => match parents.first() {
            Some(p) => Some(FileId::parse(p.as_str().ok_or(DriveError::Malformed)?)?),
            None => None,
        },
        None => None,
    };
    let folder = value.get("mimeType").and_then(Value::as_str) == Some(FOLDER_MIME);
    let size = match value.get("size") {
        Some(size) => size
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or(DriveError::Malformed)?,
        None => 0,
    };
    let md5 = value
        .get("md5Checksum")
        .map(|m| hex16(m.as_str().ok_or(DriveError::Malformed)?))
        .transpose()?;
    let mut app_properties = AppProperties::new();
    if let Some(props) = value.get("appProperties").and_then(Value::as_object) {
        for (key, value) in props {
            // A fast filter only (ADR-004 §4): entries we could not have written are skipped.
            if let Some(value) = value.as_str()
                && app_properties.insert(key, value).is_err()
            {
                continue;
            }
        }
    }
    Ok(ObjectMeta {
        id,
        name,
        parent,
        kind: if folder {
            ObjectKind::Folder
        } else {
            ObjectKind::File
        },
        size,
        md5,
        app_properties,
        trashed: value
            .get("trashed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn metadata(new: &NewObject, folder: bool) -> Value {
    let props: Map<String, Value> = new
        .app_properties
        .iter()
        .map(|(k, v)| (k.to_owned(), Value::from(v)))
        .collect();
    let mut meta = json!({
        "id": new.id.as_str(),
        "name": new.name.as_str(),
        "mimeType": if folder { FOLDER_MIME } else { "application/octet-stream" },
        "appProperties": props,
    });
    if let (Some(parent), Some(object)) = (&new.parent, meta.as_object_mut()) {
        object.insert("parents".to_owned(), json!([parent.as_str()]));
    }
    meta
}

/// `multipart/related` body (metadata part, then media part) with a boundary that does not
/// occur in the payload.
fn multipart(meta: &Value, bytes: &[u8]) -> (String, Vec<u8>) {
    let mut n = 0u32;
    let boundary = loop {
        let candidate = format!("cpfs-boundary-{n}");
        if !bytes
            .windows(candidate.len())
            .any(|w| w == candidate.as_bytes())
        {
            break candidate;
        }
        n += 1;
    };
    let mut body = format!(
        "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n\
         --{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--").as_bytes());
    (format!("multipart/related; boundary={boundary}"), body)
}

/// A 206 must describe exactly the bytes in its body, starting where we asked and not past
/// our end; a short tail is the end of the object (RFC 9110 §14.4).
fn check_content_range(response: &HttpResponse, asked: ByteRange) -> Result<(), DriveError> {
    let (span, _) = response
        .header("content-range")
        .and_then(|v| v.strip_prefix("bytes "))
        .and_then(|v| v.split_once('/'))
        .ok_or(DriveError::Malformed)?;
    let (start, end) = span.split_once('-').ok_or(DriveError::Malformed)?;
    let start: u64 = start.parse().map_err(|_| DriveError::Malformed)?;
    let end: u64 = end.parse().map_err(|_| DriveError::Malformed)?;
    let consistent = start == asked.start()
        && end >= start
        && end <= asked.end_inclusive()
        && end - start + 1 == response.body.len() as u64;
    if consistent {
        Ok(())
    } else {
        Err(DriveError::Malformed)
    }
}

fn json_body(response: &HttpResponse) -> Result<Value, DriveError> {
    serde_json::from_slice(&response.body).map_err(|_| DriveError::Malformed)
}

fn expect(response: HttpResponse, ok: &[u16]) -> Result<HttpResponse, DriveError> {
    if ok.contains(&response.status) {
        Ok(response)
    } else {
        Err(classify(response.status, &response.body))
    }
}

fn token(value: &Value, key: &str) -> Result<Option<PageToken>, DriveError> {
    value
        .get(key)
        .map(|t| PageToken::parse(t.as_str().ok_or(DriveError::Malformed)?))
        .transpose()
}

/// Resumable responses: 308 with `Range: bytes=0-N`, or the finished file (ADR-004 §9).
/// 404 and 410 mean the session is gone and the upload restarts from byte 0 (G8).
fn progress(response: HttpResponse) -> Result<UploadProgress, DriveError> {
    match response.status {
        200 | 201 => Ok(UploadProgress::Complete(parse_meta(&json_body(
            &response,
        )?)?)),
        308 => {
            let received = match response.header("range") {
                None => 0,
                Some(range) => range
                    .strip_prefix("bytes=0-")
                    .and_then(|end| end.parse::<u64>().ok())
                    .and_then(|end| end.checked_add(1))
                    .ok_or(DriveError::Malformed)?,
            };
            Ok(UploadProgress::Incomplete { received })
        }
        404 | 410 => Err(DriveError::UploadSessionExpired),
        status => Err(classify(status, &response.body)),
    }
}

struct Call {
    method: Method,
    path: String,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Vec<u8>,
    timeout: Duration,
    max_body: usize,
}

impl Call {
    fn get(path: String) -> Self {
        Self {
            method: Method::Get,
            path,
            headers: Vec::new(),
            body: Vec::new(),
            timeout: CONTROL_TIMEOUT,
            max_body: MAX_JSON,
        }
    }
    fn json(method: Method, path: String, body: &Value) -> Self {
        Self {
            method,
            headers: vec![(
                CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=UTF-8"),
            )],
            body: body.to_string().into_bytes(),
            ..Self::get(path)
        }
    }
}

pub struct GoogleDrive<T> {
    transport: Arc<T>,
    tokens: TokenSource<T>,
    host: Host,
}

impl<T: HttpTransport> GoogleDrive<T> {
    pub fn new(transport: Arc<T>, tokens: TokenSource<T>) -> Result<Self, DriveError> {
        Ok(Self {
            transport,
            tokens,
            host: Host::parse(API_HOST)?,
        })
    }

    async fn send(&self, call: &Call) -> Result<HttpResponse, DriveError> {
        let mut headers = call.headers.clone();
        headers.push((AUTHORIZATION, self.tokens.authorization().await?));
        let request = HttpRequest {
            method: call.method,
            host: self.host.clone(),
            path: call.path.clone(),
            headers,
            body: call.body.clone(),
            timeout: call.timeout,
            max_body: call.max_body,
        };
        self.transport.send(request).await
    }

    /// One refresh and one retry after a 401 (ADR-004 §11); a second 401 is returned.
    async fn call(&self, call: Call) -> Result<HttpResponse, DriveError> {
        let response = self.send(&call).await?;
        if response.status != 401 {
            return Ok(response);
        }
        self.tokens.invalidate();
        self.send(&call).await
    }

    fn session_path(session: &UploadSession) -> Result<String, DriveError> {
        let path = session
            .expose_for_persistence()
            .strip_prefix(API_ORIGIN)
            .ok_or(DriveError::Malformed)?;
        Ok(format!("/{path}"))
    }

    async fn put_chunk(
        &self,
        session: &UploadSession,
        range: String,
        chunk: &[u8],
    ) -> Result<UploadProgress, DriveError> {
        let range = HeaderValue::from_str(&range).map_err(|_| DriveError::Limit)?;
        let call = Call {
            method: Method::Put,
            headers: vec![(CONTENT_RANGE, range)],
            body: chunk.to_vec(),
            timeout: transfer_timeout(chunk.len()),
            ..Call::get(Self::session_path(session)?)
        };
        progress(self.call(call).await?)
    }
}

impl<T: HttpTransport> DriveChannel for GoogleDrive<T> {
    async fn generate_ids(&self, count: u16) -> Result<Vec<FileId>, DriveError> {
        if count == 0 || count > MAX_GENERATED_IDS {
            return Err(DriveError::Limit);
        }
        let path = format!("/drive/v3/files/generateIds?count={count}&space=drive&type=files");
        let response = expect(self.call(Call::get(path)).await?, &[200])?;
        let ids = json_body(&response)?
            .get("ids")
            .and_then(Value::as_array)
            .ok_or(DriveError::Malformed)?
            .iter()
            .map(|id| FileId::parse(id.as_str().ok_or(DriveError::Malformed)?))
            .collect::<Result<Vec<_>, _>>()?;
        if ids.len() != usize::from(count) {
            return Err(DriveError::Malformed);
        }
        Ok(ids)
    }

    async fn create_folder(&self, new: &NewObject) -> Result<ObjectMeta, DriveError> {
        let path = format!("/drive/v3/files?fields={}", percent_encode(FIELDS));
        let call = Call::json(Method::Post, path, &metadata(new, true));
        parse_meta(&json_body(&expect(self.call(call).await?, &[200])?)?)
    }

    async fn create_small(&self, new: &NewObject, bytes: &[u8]) -> Result<ObjectMeta, DriveError> {
        if bytes.len() > MAX_SMALL_OBJECT {
            return Err(DriveError::Limit);
        }
        let (content_type, body) = multipart(&metadata(new, false), bytes);
        let path = format!(
            "/upload/drive/v3/files?uploadType=multipart&fields={}",
            percent_encode(FIELDS)
        );
        let call = Call {
            method: Method::Post,
            headers: vec![(
                CONTENT_TYPE,
                HeaderValue::from_str(&content_type).map_err(|_| DriveError::Limit)?,
            )],
            body,
            ..Call::get(path)
        };
        parse_meta(&json_body(&expect(self.call(call).await?, &[200])?)?)
    }

    async fn get(&self, id: &FileId) -> Result<ObjectMeta, DriveError> {
        let path = format!(
            "/drive/v3/files/{}?fields={}",
            id.as_str(),
            percent_encode(FIELDS)
        );
        parse_meta(&json_body(&expect(
            self.call(Call::get(path)).await?,
            &[200],
        )?)?)
    }

    async fn list_children(
        &self,
        parent: Option<&FileId>,
        page: Option<&PageToken>,
    ) -> Result<ListPage, DriveError> {
        // FileId is [A-Za-z0-9_-], so it cannot break out of the quoted query literal.
        let query = format!(
            "'{}' in parents and trashed = false",
            parent.map_or("root", FileId::as_str)
        );
        let mut path = format!(
            "/drive/v3/files?q={}&spaces=drive&pageSize={PAGE_SIZE}&fields={}",
            percent_encode(&query),
            percent_encode(&format!("nextPageToken,files({FIELDS})"))
        );
        if let Some(page) = page {
            path.push_str(&format!("&pageToken={}", percent_encode(page.as_str())));
        }
        let value = json_body(&expect(self.call(Call::get(path)).await?, &[200])?)?;
        let objects = value
            .get("files")
            .and_then(Value::as_array)
            .ok_or(DriveError::Malformed)?
            .iter()
            .map(parse_meta)
            .collect::<Result<_, _>>()?;
        Ok(ListPage {
            objects,
            next: token(&value, "nextPageToken")?,
        })
    }

    async fn download(&self, id: &FileId, range: Option<ByteRange>) -> Result<Vec<u8>, DriveError> {
        let mut call = Call::get(format!("/drive/v3/files/{}?alt=media", id.as_str()));
        call.max_body = MAX_WHOLE_DOWNLOAD;
        let Some(range) = range else {
            return Ok(expect(self.call(call).await?, &[200])?.body);
        };
        let len = range
            .end_inclusive()
            .checked_sub(range.start())
            .and_then(|d| d.checked_add(1))
            .filter(|len| *len <= MAX_RANGE)
            .ok_or(DriveError::Limit)?;
        call.max_body = usize::try_from(len).map_err(|_| DriveError::Limit)?;
        call.timeout = transfer_timeout(call.max_body);
        let value = format!("bytes={}-{}", range.start(), range.end_inclusive());
        call.headers.push((
            RANGE,
            HeaderValue::from_str(&value).map_err(|_| DriveError::Limit)?,
        ));
        let response = expect(self.call(call).await?, &[206])?;
        check_content_range(&response, range)?;
        Ok(response.body)
    }

    async fn start_page_token(&self) -> Result<PageToken, DriveError> {
        let path = "/drive/v3/changes/startPageToken?fields=startPageToken".to_owned();
        let value = json_body(&expect(self.call(Call::get(path)).await?, &[200])?)?;
        token(&value, "startPageToken")?.ok_or(DriveError::Malformed)
    }

    async fn changes(&self, page: &PageToken) -> Result<ChangePage, DriveError> {
        let fields =
            format!("nextPageToken,newStartPageToken,changes(fileId,removed,file({FIELDS}))");
        let path = format!(
            "/drive/v3/changes?pageToken={}&pageSize={PAGE_SIZE}&spaces=drive&includeRemoved=true&fields={}",
            percent_encode(page.as_str()),
            percent_encode(&fields)
        );
        let value = json_body(&expect(self.call(Call::get(path)).await?, &[200])?)?;
        let mut changes = Vec::new();
        for change in value
            .get("changes")
            .and_then(Value::as_array)
            .ok_or(DriveError::Malformed)?
        {
            let file_id = FileId::parse(
                change
                    .get("fileId")
                    .and_then(Value::as_str)
                    .ok_or(DriveError::Malformed)?,
            )?;
            let removed = change
                .get("removed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let object = match (removed, change.get("file")) {
                (true, _) => None,
                (false, Some(file)) => Some(parse_meta(file)?),
                (false, None) => return Err(DriveError::Malformed),
            };
            changes.push(Change {
                file_id,
                removed,
                object,
            });
        }
        let cursor = match (
            token(&value, "nextPageToken")?,
            token(&value, "newStartPageToken")?,
        ) {
            (Some(next), _) => ChangeCursor::More(next),
            (None, Some(start)) => ChangeCursor::UpToDate(start),
            (None, None) => return Err(DriveError::Malformed),
        };
        Ok(ChangePage { changes, cursor })
    }

    async fn start_upload(&self, new: &NewObject, total: u64) -> Result<UploadSession, DriveError> {
        let path = format!(
            "/upload/drive/v3/files?uploadType=resumable&fields={}",
            percent_encode(FIELDS)
        );
        let mut call = Call::json(Method::Post, path, &metadata(new, false));
        call.headers.push((
            HeaderName::from_static("x-upload-content-type"),
            HeaderValue::from_static("application/octet-stream"),
        ));
        call.headers.push((
            HeaderName::from_static("x-upload-content-length"),
            HeaderValue::from(total),
        ));
        let response = expect(self.call(call).await?, &[200])?;
        let location = response.header("location").ok_or(DriveError::Malformed)?;
        let session = UploadSession::from_persisted(location)?;
        // Only ever follow a session on the Drive API host, never an arbitrary redirect.
        Self::session_path(&session)?;
        Ok(session)
    }

    async fn upload_chunk(
        &self,
        session: &UploadSession,
        offset: u64,
        chunk: &[u8],
        total: u64,
    ) -> Result<UploadProgress, DriveError> {
        let end = offset
            .checked_add(chunk.len() as u64)
            .filter(|end| *end <= total)
            .ok_or(DriveError::Limit)?;
        let range = if chunk.is_empty() {
            format!("bytes */{total}")
        } else {
            format!("bytes {offset}-{}/{total}", end - 1)
        };
        self.put_chunk(session, range, chunk).await
    }

    async fn upload_status(
        &self,
        session: &UploadSession,
        total: u64,
    ) -> Result<UploadProgress, DriveError> {
        self.put_chunk(session, format!("bytes */{total}"), &[])
            .await
    }

    async fn delete(&self, id: &FileId) -> Result<(), DriveError> {
        let call = Call {
            method: Method::Delete,
            ..Call::get(format!("/drive/v3/files/{}", id.as_str()))
        };
        expect(self.call(call).await?, &[200, 204]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_timeouts_grow_with_size_from_a_one_minute_floor() {
        assert_eq!(transfer_timeout(0), Duration::from_secs(60));
        assert_eq!(transfer_timeout(16 * 1024 * 1024), Duration::from_secs(94));
        assert_eq!(transfer_timeout(32 * 1024 * 1024), Duration::from_secs(158));
    }

    #[test]
    fn percent_encoding_and_hex_are_strict() {
        assert_eq!(percent_encode("'a' in parents"), "%27a%27%20in%20parents");
        assert_eq!(percent_encode("files(id,name)"), "files%28id%2Cname%29");
        assert_eq!(hex16("00ff10aa00ff10aa00ff10aa00ff10aa").unwrap()[1], 0xff);
        for bad in [
            "",
            "0",
            "zz",
            &"0".repeat(31),
            &"0".repeat(33),
            "+0ff10aa00ff10aa00ff10aa00ff10aa",
        ] {
            assert_eq!(hex16(bad), Err(DriveError::Malformed), "{bad}");
        }
    }

    #[test]
    fn file_resources_are_validated_and_foreign_names_are_marked() {
        let ok = json!({
            "id": "f1", "name": "seg-7", "parents": ["p1"], "mimeType": "application/octet-stream",
            "size": "12", "md5Checksum": "000102030405060708090a0b0c0d0e0f",
            "appProperties": {"cpfs": "1", "bad key": "x"}, "trashed": true
        });
        let meta = parse_meta(&ok).unwrap();
        assert_eq!(
            (meta.id.as_str(), meta.name.as_str(), meta.size),
            ("f1", "seg-7", 12)
        );
        assert_eq!(meta.parent, Some(FileId::parse("p1").unwrap()));
        assert_eq!(meta.md5.unwrap()[15], 15);
        assert_eq!((meta.app_properties.len(), meta.trashed), (1, true));
        let folder = json!({"id": "d", "name": "My Notes (1).txt", "mimeType": FOLDER_MIME});
        let folder = parse_meta(&folder).unwrap();
        assert_eq!(
            (folder.kind, folder.size, folder.md5, folder.parent),
            (ObjectKind::Folder, 0, None, None)
        );
        assert!(folder.name.is_foreign());
        for bad in [
            json!({}),
            json!({"id": "a/b"}),
            json!({"id": "x", "size": 12}),
            json!({"id": "x", "size": "-1"}),
            json!({"id": "x", "md5Checksum": "abc"}),
            json!({"id": "x", "parents": [7]}),
        ] {
            assert_eq!(parse_meta(&bad).err(), Some(DriveError::Malformed), "{bad}");
        }
    }

    #[test]
    fn multipart_boundary_never_occurs_in_the_payload() {
        let meta = json!({"name": "b-1"});
        let (content_type, body) = multipart(&meta, b"xx cpfs-boundary-0 yy");
        assert_eq!(content_type, "multipart/related; boundary=cpfs-boundary-1");
        let text = String::from_utf8(body).unwrap();
        assert!(text.starts_with("--cpfs-boundary-1\r\nContent-Type: application/json"));
        assert!(text.ends_with("xx cpfs-boundary-0 yy\r\n--cpfs-boundary-1--"));
    }

    #[test]
    fn resumable_progress_follows_the_308_protocol() {
        let response = |status: u16, range: Option<&str>| HttpResponse {
            status,
            headers: range
                .map(|r| (RANGE, HeaderValue::from_str(r).unwrap()))
                .into_iter()
                .collect(),
            body: Vec::new(),
        };
        assert_eq!(
            progress(response(308, None)),
            Ok(UploadProgress::Incomplete { received: 0 })
        );
        assert_eq!(
            progress(response(308, Some("bytes=0-262143"))),
            Ok(UploadProgress::Incomplete { received: 262_144 })
        );
        for bad in ["bytes=5-9", "bytes=0-", "bytes=0-18446744073709551615"] {
            assert_eq!(
                progress(response(308, Some(bad))),
                Err(DriveError::Malformed),
                "{bad}"
            );
        }
        assert_eq!(
            progress(response(404, None)),
            Err(DriveError::UploadSessionExpired)
        );
        assert_eq!(
            progress(response(410, None)),
            Err(DriveError::UploadSessionExpired)
        );
        assert_eq!(progress(response(503, None)), Err(DriveError::Server));
        assert_eq!(progress(response(200, None)), Err(DriveError::Malformed));
    }

    #[test]
    fn partial_content_must_match_the_requested_range() {
        let response = |range: Option<&str>, len: usize| HttpResponse {
            status: 206,
            headers: range
                .map(|r| (CONTENT_RANGE, HeaderValue::from_str(r).unwrap()))
                .into_iter()
                .collect(),
            body: vec![0; len],
        };
        let asked = ByteRange::new(0, 1023).unwrap();
        assert!(check_content_range(&response(Some("bytes 0-1023/5000"), 1024), asked).is_ok());
        assert!(check_content_range(&response(Some("bytes 0-9/10"), 10), asked).is_ok());
        for (header, len) in [
            (Some("bytes 500-509/510"), 10),
            (Some("bytes 0-1023/5000"), 1000),
            (Some("bytes 0-2047/5000"), 2048),
            (Some("bytes 9-0/10"), 0),
            (Some("bytes */10"), 0),
            (Some("items 0-9/10"), 10),
            (None, 1024),
        ] {
            assert_eq!(
                check_content_range(&response(header, len), asked),
                Err(DriveError::Malformed),
                "{header:?}"
            );
        }
    }

    #[test]
    fn metadata_carries_parent_mime_and_properties() {
        let mut app_properties = AppProperties::new();
        app_properties.insert("cpfs", "1").unwrap();
        let new = NewObject {
            id: FileId::parse("id1").unwrap(),
            parent: None,
            name: ObjectName::parse("root").unwrap(),
            app_properties,
        };
        let root = metadata(&new, true);
        assert_eq!(root["mimeType"], FOLDER_MIME);
        assert!(root.get("parents").is_none());
        assert_eq!(root["appProperties"]["cpfs"], "1");
        let child = NewObject {
            parent: Some(FileId::parse("p").unwrap()),
            ..new
        };
        assert_eq!(metadata(&child, false)["parents"], json!(["p"]));
    }
}
