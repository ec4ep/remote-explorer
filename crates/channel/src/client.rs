//! HTTP client of the depot (SPEC-channel CH3): every request is signed by the device, and every
//! response is checked before it is believed (digests, sizes, feed order).
use crate::{
    ChangePage, Channel, ChannelError, Created, Fetched, Host, HttpRequest, HttpResponse,
    HttpTransport, MAX_CHUNK, Method, Opened, SessionId,
    proto::{
        Auth, ByteRange, Digest, Entry, HEADER_AUTH, HEADER_HEAD, HEADER_OFFSET, HEADER_REPLY,
        HEADER_SEQ, HEADER_SESSION, HEADER_SHA256, MAX_PAGE, ObjectName, Prefix, REPLY_HEADERS,
        ReplySigned, Signed, Signer, Verifier, decode_changes, decode_entries, hex_array, number,
    },
};
use cpfs_core_types::{Classify, Clock};
use hyper::header::{HeaderName, HeaderValue};
use std::{future::Future, sync::Arc, time::Duration};

/// Control requests; data requests add time for their bytes at a floor rate (SPEC-channel CH1).
const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
const FLOOR_RATE: u64 = 256 * 1024;
const SMALL_REPLY: usize = 4096;
const PAGE_REPLY: usize = MAX_PAGE * 600;

/// All error codes a depot may send in `cpfs-error`, with the status that must carry them.
const CODES: [(ChannelError, u16); 13] = [
    (ChannelError::Unauthorized, 401),
    (ChannelError::Forbidden, 403),
    (ChannelError::NotFound, 404),
    (ChannelError::AlreadyExists, 409),
    (ChannelError::Conflict, 409),
    (ChannelError::RangeNotSatisfiable, 416),
    (ChannelError::RateLimited, 429),
    (ChannelError::StorageFull, 507),
    (ChannelError::TooLarge, 413),
    (ChannelError::Unavailable, 503),
    (ChannelError::BadRequest, 400),
    (ChannelError::Limit, 400),
    (ChannelError::Server, 500),
];

/// What a non-2xx answer means. The depot's code is believed only with its matching status;
/// tunnel and edge errors (502, 504, 530) mean the home machine is not reachable now.
fn error_of(response: &HttpResponse) -> ChannelError {
    let named = response.header("cpfs-error").and_then(|code| {
        CODES
            .iter()
            .find(|(e, status)| e.code() == code && *status == response.status)
            .map(|(e, _)| *e)
    });
    named.unwrap_or(match response.status {
        401 => ChannelError::Unauthorized,
        403 => ChannelError::Forbidden,
        408 => ChannelError::Network,
        404 => ChannelError::NotFound,
        409 => ChannelError::Conflict,
        413 => ChannelError::TooLarge,
        416 => ChannelError::RangeNotSatisfiable,
        429 => ChannelError::RateLimited,
        502..=504 | 530 => ChannelError::Unavailable,
        507 => ChannelError::StorageFull,
        500..=599 => ChannelError::Server,
        _ => ChannelError::Malformed,
    })
}

fn nonce() -> Result<[u8; 16], ChannelError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| ChannelError::Config)?;
    Ok(bytes)
}

pub struct DepotClient<T> {
    transport: T,
    host: Host,
    signer: Arc<dyn Signer>,
    depot: Arc<dyn Verifier>,
    clock: Arc<dyn Clock>,
}

struct Call {
    method: Method,
    target: String,
    body: Vec<u8>,
    headers: Vec<(&'static str, String)>,
    max_reply: usize,
}

impl Call {
    fn new(method: Method, target: String) -> Self {
        Self {
            method,
            target,
            body: Vec::new(),
            headers: Vec::new(),
            max_reply: SMALL_REPLY,
        }
    }
    fn body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }
    fn header(mut self, name: &'static str, value: String) -> Self {
        self.headers.push((name, value));
        self
    }
    fn reply(mut self, max: usize) -> Self {
        self.max_reply = max;
        self
    }
}

fn seq_of(response: &HttpResponse) -> Result<u64, ChannelError> {
    number(response.header(HEADER_SEQ).ok_or(ChannelError::Malformed)?)
}

impl<T: HttpTransport> DepotClient<T> {
    /// `host` is the depot's public name: it goes into every signature, also over loopback.
    /// `depot` checks replies against the depot key pinned at pairing (H7).
    pub fn new(
        transport: T,
        host: Host,
        signer: Arc<dyn Signer>,
        depot: Arc<dyn Verifier>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            transport,
            host,
            signer,
            depot,
            clock,
        }
    }

    /// Whether the depot signed this reply to the request with `nonce`.
    fn signed_by_depot(&self, response: &HttpResponse, nonce: &[u8; 16]) -> bool {
        let Some(signature) = response
            .header(HEADER_REPLY)
            .and_then(|h| hex_array::<64>(h).ok())
        else {
            return false;
        };
        let message = ReplySigned {
            host: self.host.as_str(),
            nonce,
            status: response.status,
            headers: REPLY_HEADERS.map(|name| response.header(name).unwrap_or("")),
            body: &Digest::of(&response.body),
        }
        .bytes();
        self.depot.verify(&message, &signature)
    }

    async fn call(&self, call: Call) -> Result<HttpResponse, ChannelError> {
        let ts_ms = self
            .clock
            .wall()
            .map_err(|_| ChannelError::Config)?
            .unix_ms();
        let nonce = nonce()?;
        let digest = Digest::of(&call.body);
        let header = |name: &str| {
            call.headers
                .iter()
                .find(|(n, _)| *n == name)
                .map_or("", |(_, v)| v.as_str())
        };
        let message = Signed {
            host: self.host.as_str(),
            method: call.method.as_str(),
            target: &call.target,
            body: &digest,
            range: header("range"),
            sha256: header(HEADER_SHA256),
            ts_ms,
            nonce: &nonce,
        }
        .bytes();
        let auth = Auth {
            device: self.signer.device(),
            ts_ms,
            nonce,
            sig: self.signer.sign(&message),
        };
        let mut headers = Vec::with_capacity(call.headers.len() + 1);
        for (name, value) in std::iter::once((HEADER_AUTH, auth.header())).chain(call.headers) {
            let value = HeaderValue::from_str(&value).map_err(|_| ChannelError::Limit)?;
            headers.push((HeaderName::from_static(name), value));
        }
        let bytes = (call.body.len() + call.max_reply) as u64;
        let request = HttpRequest {
            method: call.method,
            host: self.host.clone(),
            path: call.target,
            headers,
            body: call.body,
            timeout: CONTROL_TIMEOUT + Duration::from_secs(bytes / FLOOR_RATE),
            max_body: call.max_reply,
        };
        let response = self.transport.send(request).await?;
        if !self.signed_by_depot(&response, &nonce) {
            // Edge and tunnel errors never reach the depot, so they carry no signature; anything
            // else unsigned is not the depot's answer and is not believed (H7).
            return Err(match response.status {
                502..=504 | 530 => ChannelError::Unavailable,
                _ => ChannelError::Malformed,
            });
        }
        if (200..300).contains(&response.status) {
            Ok(response)
        } else {
            Err(error_of(&response))
        }
    }
}

impl<T: HttpTransport> Channel for DepotClient<T> {
    fn create(
        &self,
        name: &ObjectName,
        bytes: &[u8],
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send {
        let call = Call::new(Method::Put, format!("/v1/o/{name}"))
            .header(HEADER_SHA256, Digest::of(bytes).hex())
            .body(bytes.to_vec());
        async move {
            let response = self.call(call).await?;
            Ok(Created {
                seq: seq_of(&response)?,
                fresh: response.status == 201,
            })
        }
    }

    fn open_upload(
        &self,
        name: &ObjectName,
        size: u64,
        digest: Digest,
    ) -> impl Future<Output = Result<Opened, ChannelError>> + Send {
        let call = Call::new(
            Method::Post,
            format!("/v1/u?name={name}&size={size}&sha256={}", digest.hex()),
        );
        async move {
            let response = self.call(call).await?;
            match response.status {
                201 => SessionId::parse(
                    response
                        .header(HEADER_SESSION)
                        .ok_or(ChannelError::Malformed)?,
                )
                .map(Opened::Session),
                _ => Ok(Opened::Present(Created {
                    seq: seq_of(&response)?,
                    fresh: false,
                })),
            }
        }
    }

    fn put_chunk(
        &self,
        session: SessionId,
        offset: u64,
        chunk: &[u8],
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send {
        let call = Call::new(
            Method::Put,
            format!("/v1/u/{}?offset={offset}", session.hex()),
        )
        .body(chunk.to_vec());
        async move {
            let response = self.call(call).await?;
            number(
                response
                    .header(HEADER_OFFSET)
                    .ok_or(ChannelError::Malformed)?,
            )
        }
    }

    fn upload_offset(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send {
        let call = Call::new(Method::Get, format!("/v1/u/{}", session.hex()));
        async move {
            let response = self.call(call).await?;
            number(
                response
                    .header(HEADER_OFFSET)
                    .ok_or(ChannelError::Malformed)?,
            )
        }
    }

    fn commit_upload(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send {
        let call = Call::new(Method::Post, format!("/v1/u/{}/commit", session.hex()));
        async move {
            let response = self.call(call).await?;
            Ok(Created {
                seq: seq_of(&response)?,
                fresh: response.status == 201,
            })
        }
    }

    fn get(
        &self,
        name: &ObjectName,
        range: Option<ByteRange>,
    ) -> impl Future<Output = Result<Fetched, ChannelError>> + Send {
        let mut call = Call::new(Method::Get, format!("/v1/o/{name}")).reply(MAX_CHUNK as usize);
        if let Some(r) = range {
            call = call.header("range", r.header());
        }
        async move {
            let response = self.call(call).await?;
            let digest = Digest::parse_hex(
                response
                    .header(HEADER_SHA256)
                    .ok_or(ChannelError::Malformed)?,
            )?;
            let size = number(
                response
                    .header("cpfs-size")
                    .ok_or(ChannelError::Malformed)?,
            )?;
            let bytes = response.body;
            let expected = match range {
                None => size,
                Some(r) if r.start < size => r.end.min(size - 1) - r.start + 1,
                Some(_) => return Err(ChannelError::Malformed),
            };
            // Never believe a body that is not exactly what was asked for.
            if bytes.len() as u64 != expected || (range.is_none() && Digest::of(&bytes) != digest) {
                return Err(ChannelError::Malformed);
            }
            Ok(Fetched {
                bytes,
                digest,
                size,
            })
        }
    }

    fn list(
        &self,
        prefix: &Prefix,
        after: Option<&ObjectName>,
    ) -> impl Future<Output = Result<Vec<Entry>, ChannelError>> + Send {
        let mut target = format!("/v1/list?prefix={}", prefix.as_str());
        if let Some(a) = after {
            target.push_str(&format!("&after={a}"));
        }
        let (prefix, after) = (prefix.clone(), after.cloned());
        let call = Call::new(Method::Get, target).reply(PAGE_REPLY);
        async move {
            let response = self.call(call).await?;
            let rows = decode_entries(&response.body)?;
            let ordered = rows.windows(2).all(|w| w[0].name < w[1].name);
            let inside = rows
                .iter()
                .all(|e| e.name.starts_with(&prefix) && after.as_ref().is_none_or(|a| e.name > *a));
            if !ordered || !inside {
                return Err(ChannelError::Malformed);
            }
            Ok(rows)
        }
    }

    fn changes(
        &self,
        after: u64,
        limit: usize,
    ) -> impl Future<Output = Result<ChangePage, ChannelError>> + Send {
        let limit = limit.clamp(1, MAX_PAGE);
        let call = Call::new(
            Method::Get,
            format!("/v1/changes?after={after}&limit={limit}"),
        )
        .reply(PAGE_REPLY);
        async move {
            let response = self.call(call).await?;
            let head = number(
                response
                    .header(HEADER_HEAD)
                    .ok_or(ChannelError::Malformed)?,
            )?;
            let changes = decode_changes(&response.body)?;
            // Consecutive seqs right after `after`, never past the head, never more than asked.
            let consecutive = changes
                .iter()
                .enumerate()
                .all(|(i, c)| after.checked_add(1 + i as u64) == Some(c.seq) && c.seq <= head);
            if !consecutive || changes.len() > limit {
                return Err(ChannelError::Malformed);
            }
            Ok(ChangePage { changes, head })
        }
    }

    fn delete(
        &self,
        name: &ObjectName,
        digest: Digest,
    ) -> impl Future<Output = Result<(), ChannelError>> + Send {
        let call =
            Call::new(Method::Delete, format!("/v1/o/{name}")).header(HEADER_SHA256, digest.hex());
        async move { self.call(call).await.map(drop) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_core_types::{DeviceId, FakeClock, MonoTime, WallTime};

    /// A stand-in for the depot key: the "signature" of a message is its digest, twice.
    struct DigestKey;
    impl Verifier for DigestKey {
        fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
            let d = Digest::of(message);
            signature[..32] == d.as_bytes()[..] && signature[32..] == d.as_bytes()[..]
        }
    }
    struct NoSigner;
    impl Signer for NoSigner {
        fn device(&self) -> DeviceId {
            DeviceId::from_bytes([1; 32])
        }
        fn sign(&self, _: &[u8]) -> [u8; 64] {
            [0; 64]
        }
    }
    struct Never;
    impl HttpTransport for Never {
        async fn send(&self, _: HttpRequest) -> Result<HttpResponse, ChannelError> {
            Err(ChannelError::Network)
        }
    }

    fn signed(nonce: [u8; 16], status: u16, seq: &str, body: &[u8]) -> HttpResponse {
        let mut headers = [""; REPLY_HEADERS.len()];
        headers[0] = seq;
        let message = ReplySigned {
            host: "depot.example.org",
            nonce: &nonce,
            status,
            headers,
            body: &Digest::of(body),
        }
        .bytes();
        let d = Digest::of(&message);
        let mut sig = d.as_bytes().to_vec();
        sig.extend_from_slice(d.as_bytes());
        HttpResponse {
            status,
            headers: vec![
                (
                    HeaderName::from_static(HEADER_SEQ),
                    HeaderValue::from_str(seq).unwrap(),
                ),
                (
                    HeaderName::from_static(HEADER_REPLY),
                    HeaderValue::from_str(&crate::proto::hex(&sig)).unwrap(),
                ),
            ],
            body: body.to_vec(),
        }
    }

    #[test]
    fn only_the_depots_reply_to_this_request_is_believed() {
        let clock = Arc::new(FakeClock::new(
            WallTime::new(1, 0).unwrap(),
            MonoTime::from_elapsed(Duration::ZERO),
        ));
        let client = DepotClient::new(
            Never,
            Host::parse("depot.example.org").unwrap(),
            Arc::new(NoSigner),
            Arc::new(DigestKey),
            clock,
        );
        let ok = signed([1; 16], 201, "7", b"");
        assert!(client.signed_by_depot(&ok, &[1; 16]));
        // A reply to another request, another status, a changed header or body: not believed.
        assert!(!client.signed_by_depot(&ok, &[2; 16]));
        let mut status = ok.clone_for_test();
        status.status = 200;
        assert!(!client.signed_by_depot(&status, &[1; 16]));
        let mut header = ok.clone_for_test();
        header.headers[0].1 = HeaderValue::from_static("8");
        assert!(!client.signed_by_depot(&header, &[1; 16]));
        let mut body = ok.clone_for_test();
        body.body = b"x".to_vec();
        assert!(!client.signed_by_depot(&body, &[1; 16]));
        let mut unsigned = ok.clone_for_test();
        unsigned.headers.truncate(1);
        assert!(!client.signed_by_depot(&unsigned, &[1; 16]));
    }

    impl HttpResponse {
        fn clone_for_test(&self) -> Self {
            Self {
                status: self.status,
                headers: self.headers.clone(),
                body: self.body.clone(),
            }
        }
    }

    fn response(status: u16, code: Option<&str>) -> HttpResponse {
        HttpResponse {
            status,
            headers: code
                .map(|c| {
                    (
                        HeaderName::from_static("cpfs-error"),
                        HeaderValue::from_str(c).unwrap(),
                    )
                })
                .into_iter()
                .collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn errors_follow_the_code_only_with_its_status() {
        assert_eq!(
            error_of(&response(409, Some("channel.already_exists"))),
            ChannelError::AlreadyExists
        );
        assert_eq!(
            error_of(&response(409, Some("channel.conflict"))),
            ChannelError::Conflict
        );
        // A code that does not fit its status is ignored.
        assert_eq!(
            error_of(&response(404, Some("channel.storage_full"))),
            ChannelError::NotFound
        );
        assert_eq!(error_of(&response(530, None)), ChannelError::Unavailable);
        assert_eq!(
            error_of(&response(408, Some("channel.network"))),
            ChannelError::Network
        );
        assert_eq!(error_of(&response(502, None)), ChannelError::Unavailable);
        assert_eq!(error_of(&response(500, None)), ChannelError::Server);
        assert_eq!(error_of(&response(418, None)), ChannelError::Malformed);
        assert_eq!(error_of(&response(301, None)), ChannelError::Malformed);
    }
}
