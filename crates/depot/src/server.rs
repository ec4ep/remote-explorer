//! HTTP/1.1 front of the depot (SPEC-channel CH3). It listens on loopback only; `cloudflared`
//! connects to it. Every route but `/v1/health` and `/v1/join/…` needs a signed request.
use crate::{
    gate::{Gate, JOIN_PREFIX, TRUST_PREFIX, parse_ticket},
    store::Store,
};
use cpfs_channel::{
    ChannelError, MAX_CHUNK, Opened, SessionId,
    proto::{
        ByteRange, Digest, HEADER_AUTH, HEADER_HEAD, HEADER_JOIN_TOKEN, HEADER_OFFSET, HEADER_SEQ,
        HEADER_SESSION, HEADER_SHA256, MAX_JOIN_REQUEST, MAX_PAGE, MAX_SMALL_OBJECT, ObjectName,
        Prefix, encode_changes, encode_entries, hex_array, number,
    },
};
use cpfs_core_types::{Classify, Clock, DeviceId};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{HeaderName, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{collections::HashMap, convert::Infallible, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch, time::timeout};

/// A request must arrive within this, header and body (slow senders are cut).
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
const CHUNK_LIMIT: usize = MAX_CHUNK as usize;
/// Join requests of unknown devices share one rate bucket.
const JOIN_BUCKET: DeviceId = DeviceId::from_bytes([0; 32]);

pub struct Depot {
    pub store: Arc<Store>,
    pub gate: Gate,
    pub clock: Arc<dyn Clock>,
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

fn body_limit(route: &Route) -> usize {
    match route {
        Route::Create(_) => MAX_SMALL_OBJECT,
        Route::Put(_) => CHUNK_LIMIT,
        Route::Join(_) => MAX_JOIN_REQUEST,
        _ => 0,
    }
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
        Self::new(status(error)).header("cpfs-error", error.code())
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

/// Store calls block on SQLite: they run off the async threads.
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

async fn handle(depot: Arc<Depot>, req: Request<Incoming>) -> Response<Full<Bytes>> {
    match timeout(REQUEST_TIMEOUT, respond(&depot, req)).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(error)) => Reply::error(error),
        Err(_) => Reply::error(ChannelError::BadRequest),
    }
    .into_response()
}

async fn respond(depot: &Arc<Depot>, req: Request<Incoming>) -> Result<Reply, ChannelError> {
    let method = req.method().clone();
    let target = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_owned())
        .ok_or(ChannelError::BadRequest)?;
    let (path, query_text) = target.split_once('?').unwrap_or((&target, ""));
    let route = route(&method, path)?;
    let auth = header(&req, HEADER_AUTH);
    let sha = header(&req, HEADER_SHA256);
    let range = header(&req, "range");
    let join_token = header(&req, HEADER_JOIN_TOKEN);
    let limit = body_limit(&route);
    let body = match Limited::new(req.into_body(), limit).collect().await {
        Ok(collected) => collected.to_bytes().to_vec(),
        Err(e) if e.is::<http_body_util::LengthLimitError>() => {
            return Err(ChannelError::TooLarge);
        }
        Err(_) => return Err(ChannelError::BadRequest),
    };
    let digest = Digest::of(&body);
    let route = match route {
        Route::Health => return Ok(Reply::new(StatusCode::OK).body(b"cpfs-depot v1\n".to_vec())),
        Route::Join(invite) => return join(depot, &invite, join_token, body).await,
        other => other,
    };
    let device = {
        let (method, target, auth) = (method.as_str().to_owned(), target.clone(), auth);
        blocking(depot, move |d| {
            d.gate.authenticate(
                &d.store,
                d.clock.as_ref(),
                &method,
                &target,
                &digest,
                auth.as_deref(),
            )
        })
        .await?
    };
    let now = depot
        .clock
        .wall()
        .map_err(|_| ChannelError::Server)?
        .unix_ms();
    let expect = |sha: Option<String>| -> Result<Digest, ChannelError> {
        Digest::parse_hex(sha.as_deref().ok_or(ChannelError::BadRequest)?)
            .map_err(|_| ChannelError::BadRequest)
    };
    match route {
        Route::Create(name) => {
            if expect(sha)? != digest {
                return Err(ChannelError::BadRequest);
            }
            depot.gate.check_create(device, &name, &body)?;
            let trust = name.as_str().starts_with(TRUST_PREFIX);
            let created = blocking(depot, {
                let (name, body) = (name.clone(), body.clone());
                move |d| d.store.create(device, &name, &body)
            })
            .await?;
            if trust {
                depot.gate.accept_trust_list(&body)?;
            }
            Ok(Reply::new(if created.fresh {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            })
            .header(HEADER_SEQ, created.seq))
        }
        Route::Open => {
            let q = query(query_text, &["name", "size", "sha256"])?;
            let name = ObjectName::parse(q.get("name").ok_or(ChannelError::BadRequest)?)?;
            let size = number(q.get("size").ok_or(ChannelError::BadRequest)?)?;
            let want = Digest::parse_hex(q.get("sha256").ok_or(ChannelError::BadRequest)?)?;
            depot.gate.check_upload(&name)?;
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
            let q = query(query_text, &["offset"])?;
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
            Ok(Reply::new(if c.fresh {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            })
            .header(HEADER_SEQ, c.seq))
        }
        Route::Get(name) => {
            let range = range.map(|r| ByteRange::parse(&r)).transpose()?;
            let fetched = blocking(depot, move |d| {
                let size = d.store.entry(&name)?.ok_or(ChannelError::NotFound)?.size;
                let wanted = range.map_or(size, |r| r.len().min(size.saturating_sub(r.start)));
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
            .header("cpfs-size", fetched.size)
            .body(fetched.bytes))
        }
        Route::List => {
            let q = query(query_text, &["prefix", "after"])?;
            let prefix = Prefix::parse(q.get("prefix").copied().unwrap_or(""))?;
            let after = q.get("after").map(|a| ObjectName::parse(a)).transpose()?;
            let rows = blocking(depot, move |d| d.store.list(&prefix, after.as_ref())).await?;
            Ok(Reply::new(StatusCode::OK).body(encode_entries(&rows)))
        }
        Route::Changes => {
            let q = query(query_text, &["after", "limit"])?;
            let after = q.get("after").map_or(Ok(0), |a| number(a))?;
            let limit = q.get("limit").map_or(Ok(MAX_PAGE as u64), |l| number(l))?;
            let limit = usize::try_from(limit).unwrap_or(MAX_PAGE).min(MAX_PAGE);
            let page = blocking(depot, move |d| d.store.changes(after, limit)).await?;
            Ok(Reply::new(StatusCode::OK)
                .header(HEADER_HEAD, page.head)
                .body(encode_changes(&page.changes)))
        }
        Route::Delete(name) => {
            if name.as_str().starts_with(TRUST_PREFIX) {
                return Err(ChannelError::Forbidden);
            }
            let want = expect(sha)?;
            blocking(depot, move |d| d.store.delete(device, &name, want)).await?;
            Ok(Reply::new(StatusCode::NO_CONTENT))
        }
        Route::Health | Route::Join(_) => Err(ChannelError::NotFound),
    }
}

/// `POST /v1/join/<invite>`: a device that is not a member yet writes its one join request,
/// proving it holds the invitation's token (ADR-009 §2). Every refusal looks the same.
async fn join(
    depot: &Arc<Depot>,
    invite: &str,
    token: Option<String>,
    body: Vec<u8>,
) -> Result<Reply, ChannelError> {
    depot.gate.admit(JOIN_BUCKET, depot.clock.mono())?;
    let ticket = ObjectName::parse(&format!("{JOIN_PREFIX}{invite}/ticket"))
        .map_err(|_| ChannelError::Unauthorized)?;
    let request = ObjectName::parse(&format!("{JOIN_PREFIX}{invite}/request"))
        .map_err(|_| ChannelError::Unauthorized)?;
    let token: [u8; 32] = token
        .as_deref()
        .and_then(|t| hex_array(t).ok())
        .ok_or(ChannelError::Unauthorized)?;
    let now = depot
        .clock
        .wall()
        .map_err(|_| ChannelError::Server)?
        .unix_ms();
    let created = blocking(depot, move |d| {
        let entry = d.store.entry(&ticket)?.ok_or(ChannelError::Unauthorized)?;
        let bytes = d.store.get(&ticket, None)?.bytes;
        let (hash, expiry) = parse_ticket(&bytes).ok_or(ChannelError::Unauthorized)?;
        if Digest::of(&token) != hash || now >= expiry {
            return Err(ChannelError::Unauthorized);
        }
        // The request is owned by the inviter, who reads and later deletes it.
        d.store.create(entry.creator, &request, &body)
    })
    .await?;
    if !created.fresh {
        return Err(ChannelError::AlreadyExists);
    }
    Ok(Reply::new(StatusCode::CREATED).header(HEADER_SEQ, created.seq))
}

/// Serves until `shutdown` turns true. Connections run on their own tasks.
pub async fn serve(listener: TcpListener, depot: Arc<Depot>, mut shutdown: watch::Receiver<bool>) {
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            _ = shutdown.changed() => return,
        };
        let Ok((stream, _)) = accepted else { continue };
        let depot = depot.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let depot = depot.clone();
                async move { Ok::<_, Infallible>(handle(depot, req).await) }
            });
            let connection = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service);
            drop(connection.await);
        });
    }
}
