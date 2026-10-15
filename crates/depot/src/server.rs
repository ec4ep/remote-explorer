//! HTTP/1.1 front of the depot (SPEC-channel CH3). It listens on loopback only; `cloudflared`
//! connects to it. Every route but `/v1/health` and `/v1/join/…` needs a signed request, and the
//! signer is checked from the headers before any body byte is read (H6 review, H1).
use crate::{
    gate::{
        Gate, JOIN_PREFIX, MAX_TICKETS_PER_MEMBER, Request as Signed, TRUST_PREFIX, parse_ticket,
    },
    store::Store,
};
use cpfs_channel::{
    ChannelError, Created, MAX_CHUNK, Opened, SessionId,
    proto::{
        Auth, ByteRange, Digest, HEADER_AUTH, HEADER_ERROR, HEADER_HEAD, HEADER_JOIN_TOKEN,
        HEADER_OFFSET, HEADER_REPLY, HEADER_SEQ, HEADER_SESSION, HEADER_SHA256, HEADER_SIZE,
        MAX_JOIN_REQUEST, MAX_PAGE, MAX_SMALL_OBJECT, ObjectName, Prefix, REPLY_HEADERS,
        ReplySigned, encode_changes, encode_entries, hex, hex_array, number,
    },
};
use cpfs_core_types::{Classify, Clock, DeviceId};
use cpfs_identity_crypto::Identity;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{CONTENT_LENGTH, HeaderName, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{collections::HashMap, convert::Infallible, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, watch},
    time::{interval, timeout},
};

/// Headers must arrive within this; a slow sender is cut.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// A body gets this plus its declared size at the floor rate of the client (SPEC-channel CH1).
const BODY_BASE: Duration = Duration::from_secs(30);
const FLOOR_RATE: u64 = 256 * 1024;
/// Work after the body: a store call, a reply.
const WORK_TIMEOUT: Duration = Duration::from_secs(120);
const CHUNK_LIMIT: usize = MAX_CHUNK as usize;
/// Connections served at once; more are closed at accept.
pub const MAX_CONNECTIONS: usize = 64;
/// Body bytes held in memory at once, across all requests.
pub const MAX_INFLIGHT_BYTES: usize = 64 * 1024 * 1024;
/// Upkeep (stale sessions, free pages) runs this often.
const MAINTENANCE: Duration = Duration::from_secs(600);
/// Unauthenticated join attempts share one bucket; each invite also has its own small one.
const JOIN_BUCKET: DeviceId = DeviceId::from_bytes([0; 32]);
/// A twentieth of the device budget: a burst of five attempts per invite (wrong token, retries).
const PER_INVITE: f64 = 0.05;

/// One finished request, for the log: no names, no paths beyond the route, no content.
pub struct LogLine<'a> {
    pub route: &'static str,
    pub status: u16,
    pub bytes_in: usize,
    pub bytes_out: usize,
    pub millis: u128,
    pub device: Option<DeviceId>,
    pub code: Option<&'a str>,
}

pub type Logger = dyn Fn(&LogLine<'_>) + Send + Sync;

pub struct Depot {
    pub store: Arc<Store>,
    pub gate: Gate,
    pub clock: Arc<dyn Clock>,
    pub log: Option<Box<Logger>>,
    /// Signs every reply to a request that carries a readable `Cpfs-Auth` (H7); devices pin its
    /// public half.
    pub key: Identity,
}

enum Route {
    Health,
    Join(String),
    Create(ObjectName),
    Get(ObjectName),
    Delete(ObjectName),
    Open,
    Put(SessionId),
    Offset(SessionId),
    Commit(SessionId),
    List,
    Changes,
}

impl Route {
    fn label(&self) -> &'static str {
        match self {
            Self::Health => "health",
            Self::Join(_) => "join",
            Self::Create(_) => "create",
            Self::Get(_) => "get",
            Self::Delete(_) => "delete",
            Self::Open => "open",
            Self::Put(_) => "put",
            Self::Offset(_) => "offset",
            Self::Commit(_) => "commit",
            Self::List => "list",
            Self::Changes => "changes",
        }
    }
    fn body_limit(&self) -> usize {
        match self {
            Self::Create(_) => MAX_SMALL_OBJECT,
            Self::Put(_) => CHUNK_LIMIT,
            Self::Join(_) => MAX_JOIN_REQUEST,
            _ => 0,
        }
    }
}

fn route(method: &hyper::Method, path: &str) -> Result<Route, ChannelError> {
    use hyper::Method as M;
    let rest = path.strip_prefix("/v1/").ok_or(ChannelError::NotFound)?;
    let name = |text: &str| ObjectName::parse(text).map_err(|_| ChannelError::BadRequest);
    let session = |text: &str| SessionId::parse(text).map_err(|_| ChannelError::BadRequest);
    Ok(match (method, rest) {
        (&M::GET, "health") => Route::Health,
        (&M::POST, "u") => Route::Open,
        (&M::GET, "list") => Route::List,
        (&M::GET, "changes") => Route::Changes,
        (m, r) if r.starts_with("o/") => {
            let n = name(&r[2..])?;
            match *m {
                M::PUT => Route::Create(n),
                M::GET => Route::Get(n),
                M::DELETE => Route::Delete(n),
                _ => return Err(ChannelError::NotFound),
            }
        }
        (&M::POST, r) if r.starts_with("join/") => Route::Join(r[5..].to_owned()),
        (m, r) if r.starts_with("u/") => match (m, r[2..].split_once('/')) {
            (&M::POST, Some((id, "commit"))) => Route::Commit(session(id)?),
            (&M::PUT, None) => Route::Put(session(&r[2..])?),
            (&M::GET, None) => Route::Offset(session(&r[2..])?),
            _ => return Err(ChannelError::NotFound),
        },
        _ => return Err(ChannelError::NotFound),
    })
}

/// Strict query: known keys only, each at most once, no escapes (names never need any).
fn query<'a>(text: &'a str, allowed: &[&str]) -> Result<HashMap<&'a str, &'a str>, ChannelError> {
    let mut out = HashMap::new();
    if text.is_empty() {
        return Ok(out);
    }
    for pair in text.split('&') {
        let (k, v) = pair.split_once('=').ok_or(ChannelError::BadRequest)?;
        if !allowed.contains(&k) || v.contains(['%', '+']) || out.insert(k, v).is_some() {
            return Err(ChannelError::BadRequest);
        }
    }
    Ok(out)
}

fn status(error: ChannelError) -> StatusCode {
    match error {
        ChannelError::Unauthorized => StatusCode::UNAUTHORIZED,
        ChannelError::Forbidden => StatusCode::FORBIDDEN,
        ChannelError::NotFound => StatusCode::NOT_FOUND,
        ChannelError::AlreadyExists | ChannelError::Conflict => StatusCode::CONFLICT,
        ChannelError::RangeNotSatisfiable => StatusCode::RANGE_NOT_SATISFIABLE,
        ChannelError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        ChannelError::StorageFull => StatusCode::INSUFFICIENT_STORAGE,
        ChannelError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ChannelError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        // A slow or stalled request: the client may retry (H6 review, L4).
        ChannelError::Network => StatusCode::REQUEST_TIMEOUT,
        ChannelError::BadRequest | ChannelError::Malformed | ChannelError::Limit => {
            StatusCode::BAD_REQUEST
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

struct Reply {
    status: StatusCode,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn new(status: StatusCode) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
    fn header(mut self, name: &'static str, value: impl ToString) -> Self {
        self.headers.push((name, value.to_string()));
        self
    }
    fn body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }
    fn error(error: ChannelError) -> Self {
        Self::new(status(error)).header(HEADER_ERROR, error.code())
    }
    fn created(created: Created) -> Self {
        Self::new(if created.fresh {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        })
        .header(HEADER_SEQ, created.seq)
    }
    fn into_response(self) -> Response<Full<Bytes>> {
        let mut response = Response::new(Full::new(Bytes::from(self.body)));
        *response.status_mut() = self.status;
        for (name, value) in self.headers {
            if let Ok(value) = HeaderValue::from_str(&value) {
                response
                    .headers_mut()
                    .insert(HeaderName::from_static(name), value);
            }
        }
        response
    }
}

/// Store calls (and hashing) block: they run off the async thread.
async fn blocking<T: Send + 'static>(
    depot: &Arc<Depot>,
    f: impl FnOnce(&Depot) -> Result<T, ChannelError> + Send + 'static,
) -> Result<T, ChannelError> {
    let depot = depot.clone();
    tokio::task::spawn_blocking(move || f(&depot))
        .await
        .map_err(|_| ChannelError::Server)?
}

fn header(req: &Request<Incoming>, name: &str) -> Option<String> {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

/// What the log keeps of a request.
struct Outcome {
    route: &'static str,
    device: Option<DeviceId>,
    bytes_in: usize,
}

/// One request's parts once its body is in.
struct Parts {
    method: String,
    target: String,
    query: String,
    sha: Option<String>,
    range: Option<String>,
    body: Bytes,
    now: i64,
}

async fn handle(
    depot: Arc<Depot>,
    inflight: Arc<Semaphore>,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    let started = depot.clock.mono();
    // The nonce of the request this reply answers, when it has one (H7).
    let nonce = req
        .headers()
        .get(HEADER_AUTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|h| Auth::parse(h).ok())
        .map(|a| a.nonce);
    let mut outcome = Outcome {
        route: "unknown",
        device: None,
        bytes_in: 0,
    };
    let reply = match respond(&depot, &inflight, req, &mut outcome).await {
        Ok(reply) => reply,
        Err(error) => Reply::error(error),
    };
    if let Some(log) = &depot.log {
        let code = reply
            .headers
            .iter()
            .find(|(n, _)| *n == HEADER_ERROR)
            .map(|(_, v)| v.as_str());
        log(&LogLine {
            route: outcome.route,
            status: reply.status.as_u16(),
            bytes_in: outcome.bytes_in,
            bytes_out: reply.body.len(),
            millis: depot
                .clock
                .mono()
                .since(started)
                .map_or(0, |d| d.as_millis()),
            device: outcome.device,
            code,
        });
    }
    let mut reply = reply;
    if let Some(nonce) = nonce {
        let value = |name: &str| {
            reply
                .headers
                .iter()
                .find(|(n, _)| *n == name)
                .map_or(String::new(), |(_, v)| v.clone())
        };
        let values = REPLY_HEADERS.map(value);
        let body = Digest::of(&reply.body);
        let message = ReplySigned {
            host: depot.gate.host(),
            nonce: &nonce,
            status: reply.status.as_u16(),
            headers: values.each_ref().map(String::as_str),
            body: &body,
        }
        .bytes();
        reply = reply.header(HEADER_REPLY, hex(&depot.key.sign(&message)));
    }
    reply.into_response()
}

async fn respond(
    depot: &Arc<Depot>,
    inflight: &Arc<Semaphore>,
    req: Request<Incoming>,
    outcome: &mut Outcome,
) -> Result<Reply, ChannelError> {
    let method = req.method().clone();
    let target = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_owned())
        .ok_or(ChannelError::BadRequest)?;
    let (path, query_text) = target.split_once('?').unwrap_or((&target, ""));
    let route = route(&method, path)?;
    outcome.route = route.label();
    let auth = header(&req, HEADER_AUTH);
    let join_token = header(&req, HEADER_JOIN_TOKEN);
    let now = depot
        .clock
        .wall()
        .map_err(|_| ChannelError::Server)?
        .unix_ms();
    // Outsiders stop here: no body byte is read or hashed for them (H6 review, H1).
    let claim = match route {
        Route::Health | Route::Join(_) => None,
        _ => Some(depot.gate.claim(auth.as_deref(), now)?),
    };
    let limit = route.body_limit();
    let declared = header(&req, CONTENT_LENGTH.as_str())
        .map(|v| number(&v))
        .transpose()
        .map_err(|_| ChannelError::BadRequest)?;
    if declared.is_some_and(|n| n > limit as u64) {
        return Err(ChannelError::TooLarge);
    }
    let expected = declared.map_or(limit, |n| usize::try_from(n).unwrap_or(limit));
    let permits = u32::try_from(expected.max(1)).map_err(|_| ChannelError::TooLarge)?;
    let _held = inflight
        .clone()
        .acquire_many_owned(permits)
        .await
        .map_err(|_| ChannelError::Server)?;
    let mut parts = Parts {
        method: method.as_str().to_owned(),
        target: target.clone(),
        query: query_text.to_owned(),
        sha: header(&req, HEADER_SHA256),
        range: header(&req, "range"),
        body: Bytes::new(),
        now,
    };
    let deadline = BODY_BASE + Duration::from_secs(expected as u64 / FLOOR_RATE);
    parts.body = match timeout(deadline, Limited::new(req.into_body(), limit).collect()).await {
        Err(_) => return Err(ChannelError::Network),
        Ok(Err(e)) if e.is::<http_body_util::LengthLimitError>() => {
            return Err(ChannelError::TooLarge);
        }
        Ok(Err(_)) => return Err(ChannelError::BadRequest),
        Ok(Ok(collected)) => collected.to_bytes(),
    };
    outcome.bytes_in = parts.body.len();
    let work = async {
        match (route, claim) {
            (Route::Health, _) => Ok(Reply::new(StatusCode::OK).body(b"cpfs-depot v1\n".to_vec())),
            (Route::Join(invite), _) => join(depot, &invite, join_token, parts).await,
            (other, Some(claim)) => {
                let (m, t, b) = (
                    parts.method.clone(),
                    parts.target.clone(),
                    parts.body.clone(),
                );
                let (r, s) = (
                    parts.range.clone().unwrap_or_default(),
                    parts.sha.clone().unwrap_or_default(),
                );
                let device = blocking(depot, move |d| {
                    let request = Signed {
                        method: &m,
                        target: &t,
                        range: &r,
                        sha256: &s,
                    };
                    d.gate.verify(
                        &d.store,
                        d.clock.as_ref(),
                        &claim,
                        &request,
                        &Digest::of(&b),
                    )
                })
                .await?;
                outcome.device = Some(device);
                signed(depot, other, device, parts).await
            }
            (_, None) => Err(ChannelError::Unauthorized),
        }
    };
    timeout(WORK_TIMEOUT, work)
        .await
        .map_err(|_| ChannelError::Network)?
}

fn expect(sha: Option<&str>) -> Result<Digest, ChannelError> {
    Digest::parse_hex(sha.ok_or(ChannelError::BadRequest)?).map_err(|_| ChannelError::BadRequest)
}

async fn signed(
    depot: &Arc<Depot>,
    route: Route,
    device: DeviceId,
    parts: Parts,
) -> Result<Reply, ChannelError> {
    let Parts {
        query: query_text,
        sha,
        range,
        body,
        now,
        ..
    } = parts;
    match route {
        Route::Create(name) => {
            let digest = expect(sha.as_deref())?;
            blocking(depot, move |d| {
                if Digest::of(&body) != digest {
                    return Err(ChannelError::BadRequest);
                }
                // An identical retry is answered as such, before any rule (H6 review, L3).
                if let Some(entry) = d.store.entry(&name)?
                    && entry.digest == digest
                {
                    return Ok(Reply::new(StatusCode::OK).header(HEADER_SEQ, entry.seq));
                }
                d.gate.check_create(device, &name, &body, now)?;
                let text = name.as_str();
                if text.starts_with(JOIN_PREFIX)
                    && d.store.tickets_of(device)? >= MAX_TICKETS_PER_MEMBER
                {
                    return Err(ChannelError::Limit);
                }
                let created = d.store.create(device, &name, &body)?;
                if text.starts_with(TRUST_PREFIX) {
                    d.gate.accept_trust_list(&body)?;
                    d.store.drop_sessions_of(&d.gate.revoked())?;
                }
                Ok(Reply::created(created))
            })
            .await
        }
        Route::Open => {
            let q = query(&query_text, &["name", "size", "sha256"])?;
            let name = ObjectName::parse(q.get("name").ok_or(ChannelError::BadRequest)?)?;
            let size = number(q.get("size").ok_or(ChannelError::BadRequest)?)?;
            let want = Digest::parse_hex(q.get("sha256").ok_or(ChannelError::BadRequest)?)?;
            depot.gate.check_upload(device, &name)?;
            match blocking(depot, move |d| {
                d.store.open_upload(device, &name, size, want, now)
            })
            .await?
            {
                Opened::Session(id) => {
                    Ok(Reply::new(StatusCode::CREATED).header(HEADER_SESSION, id.hex()))
                }
                Opened::Present(c) => Ok(Reply::new(StatusCode::OK).header(HEADER_SEQ, c.seq)),
            }
        }
        Route::Put(id) => {
            let q = query(&query_text, &["offset"])?;
            let offset = number(q.get("offset").ok_or(ChannelError::BadRequest)?)?;
            let at = blocking(depot, move |d| {
                d.store.put_chunk(device, id, offset, &body, now)
            })
            .await?;
            Ok(Reply::new(StatusCode::OK).header(HEADER_OFFSET, at))
        }
        Route::Offset(id) => {
            let at = blocking(depot, move |d| d.store.upload_offset(device, id)).await?;
            Ok(Reply::new(StatusCode::OK).header(HEADER_OFFSET, at))
        }
        Route::Commit(id) => {
            let c = blocking(depot, move |d| d.store.commit_upload(device, id)).await?;
            Ok(Reply::created(c))
        }
        Route::Get(name) => {
            let range = range.map(|r| ByteRange::parse(&r)).transpose()?;
            let fetched = blocking(depot, move |d| {
                let size = d.store.entry(&name)?.ok_or(ChannelError::NotFound)?.size;
                let wanted = match range {
                    None => size,
                    Some(r) => r
                        .end
                        .min(size.saturating_sub(1))
                        .saturating_sub(r.start)
                        .saturating_add(1),
                };
                if wanted > MAX_CHUNK {
                    return Err(ChannelError::TooLarge);
                }
                d.store.get(&name, range)
            })
            .await?;
            Ok(Reply::new(if range.is_some() {
                StatusCode::PARTIAL_CONTENT
            } else {
                StatusCode::OK
            })
            .header(HEADER_SHA256, fetched.digest.hex())
            .header(HEADER_SIZE, fetched.size)
            .body(fetched.bytes))
        }
        Route::List => {
            let q = query(&query_text, &["prefix", "after"])?;
            let prefix = Prefix::parse(q.get("prefix").copied().unwrap_or(""))?;
            let after = q.get("after").map(|a| ObjectName::parse(a)).transpose()?;
            let rows = blocking(depot, move |d| d.store.list(&prefix, after.as_ref())).await?;
            Ok(Reply::new(StatusCode::OK).body(encode_entries(&rows)))
        }
        Route::Changes => {
            let q = query(&query_text, &["after", "limit"])?;
            let after = q.get("after").map_or(Ok(0), |a| number(a))?;
            let limit = q.get("limit").map_or(Ok(MAX_PAGE as u64), |l| number(l))?;
            let limit = usize::try_from(limit).unwrap_or(MAX_PAGE).min(MAX_PAGE);
            let page = blocking(depot, move |d| d.store.changes(after, limit)).await?;
            Ok(Reply::new(StatusCode::OK)
                .header(HEADER_HEAD, page.head)
                .body(encode_changes(&page.changes)))
        }
        Route::Delete(name) => {
            let want = expect(sha.as_deref())?;
            blocking(depot, move |d| d.store.delete(device, &name, want)).await?;
            Ok(Reply::new(StatusCode::NO_CONTENT))
        }
        Route::Health | Route::Join(_) => Err(ChannelError::NotFound),
    }
}

/// `POST /v1/join/<invite>`: a device that is not a member yet writes its one join request,
/// proving it holds the invitation's token (ADR-009 §2). Every refusal is the same `401`, and a
/// ticket counts only while its creator is still an active member (H6 review, M2).
async fn join(
    depot: &Arc<Depot>,
    invite: &str,
    token: Option<String>,
    parts: Parts,
) -> Result<Reply, ChannelError> {
    let mono = depot.clock.mono();
    depot.gate.admit(JOIN_BUCKET, mono, 1.0)?;
    let ticket = ObjectName::parse(&format!("{JOIN_PREFIX}{invite}/ticket"))
        .map_err(|_| ChannelError::Unauthorized)?;
    let request = ObjectName::parse(&format!("{JOIN_PREFIX}{invite}/request"))
        .map_err(|_| ChannelError::Unauthorized)?;
    let per_invite = DeviceId::from_bytes(*Digest::of(ticket.as_str().as_bytes()).as_bytes());
    depot.gate.admit(per_invite, mono, PER_INVITE)?;
    let token: [u8; 32] = token
        .as_deref()
        .and_then(|t| hex_array(t).ok())
        .ok_or(ChannelError::Unauthorized)?;
    let (body, now) = (parts.body, parts.now);
    blocking(depot, move |d| {
        let entry = d.store.entry(&ticket)?.ok_or(ChannelError::Unauthorized)?;
        if !d.gate.is_active(entry.creator) {
            return Err(ChannelError::Unauthorized);
        }
        let bytes = d
            .store
            .get(&ticket, None)
            .map_err(|_| ChannelError::Unauthorized)?
            .bytes;
        let (hash, expiry) = parse_ticket(&bytes).ok_or(ChannelError::Unauthorized)?;
        if Digest::of(&token) != hash || now >= expiry {
            return Err(ChannelError::Unauthorized);
        }
        // The request is owned by the inviter, who reads and later deletes it. An identical
        // retry is answered 200; a different second request 409.
        d.store
            .create(entry.creator, &request, &body)
            .map(Reply::created)
    })
    .await
}

/// Serves until `shutdown` turns true. Connections beyond [`MAX_CONNECTIONS`] are closed at
/// accept; body bytes in memory are capped by [`MAX_INFLIGHT_BYTES`]; upkeep runs every ten
/// minutes.
pub async fn serve(listener: TcpListener, depot: Arc<Depot>, mut shutdown: watch::Receiver<bool>) {
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let inflight = Arc::new(Semaphore::new(MAX_INFLIGHT_BYTES));
    let mut upkeep = interval(MAINTENANCE);
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = upkeep.tick() => {
                if let Ok(now) = depot.clock.wall() {
                    let now = now.unix_ms();
                    if let (Err(error), Some(log)) = (blocking(&depot, move |d| d.store.maintain(now)).await, &depot.log) {
                        log(&LogLine {
                            route: "maintain",
                            status: 500,
                            bytes_in: 0,
                            bytes_out: 0,
                            millis: 0,
                            device: None,
                            code: Some(error.code()),
                        });
                    }
                }
                continue;
            }
            _ = shutdown.changed() => return,
        };
        let Ok((stream, _)) = accepted else { continue };
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let (depot, inflight) = (depot.clone(), inflight.clone());
        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let (depot, inflight) = (depot.clone(), inflight.clone());
                async move { Ok::<_, Infallible>(handle(depot, inflight, req).await) }
            });
            let connection = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service);
            drop(connection.await);
            drop(permit);
        });
    }
}
