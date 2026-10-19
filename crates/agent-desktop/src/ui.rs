//! The local UI and its API (SPEC-control-api, D53): served on 127.0.0.1 only, behind an access
//! token, a host check against DNS rebinding and an origin check on writes. Requests are answered
//! from the status the agent's loop leaves after each round and from its `Remote`, so the UI
//! never waits on a round: what needs the depot is queued, and the loop is woken for it.
use cpfs_core_runtime::{
    AgentStatus, Audit, Cached, OpState, OpView, PART, Remote,
    browse::{Entry, EntryKind, OpId, OpKind, Perms, Share, ShareInfo, Stamp, Summary},
};
use cpfs_core_types::{DeviceId, DeviceKind, SyncItemId};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Method, Response, StatusCode,
    body::Bytes,
    header::{self, HeaderValue},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

/// Request bodies above this are refused before they are read whole.
const MAX_BODY: usize = 64 * 1024;
/// Folders of one local directory shown to choose from.
const MAX_DIRS: usize = 5_000;

const INDEX: &str = include_str!("../ui/index.html");
const APP: &str = include_str!("../ui/app.js");
const FORMAT: &str = include_str!("../ui/format.js");
const STYLE: &str = include_str!("../ui/style.css");

/// What the agent's loop leaves after each round, the running agent's `Remote`, and the UI's
/// requests to stop and to come back now.
#[derive(Default)]
pub struct Shared {
    inner: Mutex<Snapshot>,
    stop: tokio::sync::Notify,
    wake: tokio::sync::Notify,
}

#[derive(Clone, Default)]
struct Snapshot {
    status: Option<AgentStatus>,
    rounds: u64,
    /// The last round's error code; `None` after a good round.
    last_error: Option<String>,
    /// Why the agent is not started, when it is not.
    start_error: Option<String>,
    remote: Option<Arc<Remote>>,
    /// The last remote round's error code; `None` after a good one.
    remote_error: Option<String>,
}

impl Shared {
    fn snapshot(&self) -> Snapshot {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn with(&self, change: impl FnOnce(&mut Snapshot)) {
        change(&mut self.inner.lock().unwrap_or_else(PoisonError::into_inner));
    }

    /// After a round: the agent's status and the round's error code, if any.
    pub fn round(&self, status: AgentStatus, error: Option<String>) {
        self.with(|s| {
            s.status = Some(status);
            s.rounds += 1;
            s.last_error = error;
            s.start_error = None;
        });
    }

    /// The agent could not start (it is tried again).
    pub fn start_failed(&self, error: String) {
        self.with(|s| s.start_error = Some(error));
    }

    /// The agent's status after the last round, if one ran.
    pub fn status(&self) -> Option<AgentStatus> {
        self.snapshot().status
    }

    /// Why the agent is not started, if it is not.
    pub fn start_error(&self) -> Option<String> {
        self.snapshot().start_error
    }

    /// Returns once the UI asked the agent to stop (the Windows shell's "Thoát").
    pub async fn stopped(&self) {
        self.stop.notified().await;
    }

    /// Asks the agent's loop to stop; a request made before it waits is kept for it.
    pub fn request_stop(&self) {
        self.stop.notify_one();
    }

    /// The started agent's shares and remote operations.
    pub fn attach(&self, remote: Arc<Remote>) {
        self.with(|s| s.remote = Some(remote));
    }

    /// The agent ended: its remote state is let go, so the next start can open it again.
    pub fn detach(&self) {
        self.with(|s| s.remote = None);
    }

    fn remote(&self) -> Option<Arc<Remote>> {
        self.snapshot().remote
    }

    /// After a remote round: its error code, if any.
    pub fn remote_round(&self, error: Option<String>) {
        self.with(|s| s.remote_error = error);
    }

    /// Returns once the UI queued something for the depot (or changed the shares).
    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    fn wake(&self) {
        self.wake.notify_one();
    }
}

/// The server's fixed facts.
pub struct Ui {
    pub token: String,
    pub port: u16,
}

type Reply = Response<Full<Bytes>>;

fn reply(status: StatusCode, kind: &'static str, body: impl Into<Bytes>) -> Reply {
    let mut response = Response::new(Full::new(body.into()));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; frame-ancestors 'none'"),
    );
    response
}

fn json_reply(status: StatusCode, value: &Value) -> Reply {
    reply(status, "application/json", value.to_string())
}

fn error(status: StatusCode, code: &str) -> Reply {
    json_reply(status, &json!({ "error": code }))
}

/// `name[:port]` of a `Host` or the authority of an `Origin`.
fn split_authority(authority: &str) -> (&str, Option<&str>) {
    match authority.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (name, Some(port))
        }
        _ => (authority, None),
    }
}

impl Ui {
    /// The host the request names is this machine, on this port (DNS rebinding sends another).
    fn host_ok(&self, headers: &HeaderMap) -> bool {
        let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
            return false;
        };
        let (name, port) = split_authority(host);
        matches!(name, "127.0.0.1" | "localhost")
            && port.is_none_or(|p| p.parse::<u16>().ok() == Some(self.port))
    }

    /// A write coming from a page: only from this UI's own origin.
    fn origin_ok(&self, headers: &HeaderMap) -> bool {
        let Some(origin) = headers.get(header::ORIGIN) else {
            return true;
        };
        let Some(authority) = origin.to_str().ok().and_then(|o| o.strip_prefix("http://")) else {
            return false;
        };
        let (name, port) = split_authority(authority);
        matches!(name, "127.0.0.1" | "localhost")
            && port.and_then(|p| p.parse::<u16>().ok()) == Some(self.port)
    }

    /// The bearer token, compared in time that does not depend on where it differs.
    fn token_ok(&self, headers: &HeaderMap) -> bool {
        let Some(given) = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
        else {
            return false;
        };
        let (a, b) = (given.as_bytes(), self.token.as_bytes());
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }

    /// Answers one request without a body.
    #[cfg(test)]
    pub fn handle(
        &self,
        method: &Method,
        target: &str,
        headers: &HeaderMap,
        shared: &Shared,
    ) -> Reply {
        self.respond(method, target, headers, &[], shared)
    }

    /// What a request must pass before its body is even read: this machine as host, and for
    /// the API the token, and this UI as origin of a write.
    pub fn gate(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<(), (StatusCode, &'static str)> {
        if !self.host_ok(headers) {
            return Err((StatusCode::MISDIRECTED_REQUEST, "ui.host"));
        }
        if path.starts_with("/api/") {
            if *method != Method::GET && !self.origin_ok(headers) {
                return Err((StatusCode::FORBIDDEN, "ui.origin"));
            }
            if !self.token_ok(headers) {
                return Err((StatusCode::UNAUTHORIZED, "ui.token"));
            }
        }
        Ok(())
    }

    /// The largest body a request to `path` may carry: one part of an upload, or a small JSON
    /// object.
    pub fn body_limit(method: &Method, path: &str) -> usize {
        if *method == Method::PUT && path.starts_with("/api/v1/ops/") && path.ends_with("/part") {
            PART + 1024
        } else {
            MAX_BODY
        }
    }

    /// Answers one request (SPEC-control-api CA1, CA2); `target` is the path and query.
    pub fn respond(
        &self,
        method: &Method,
        target: &str,
        headers: &HeaderMap,
        body: &[u8],
        shared: &Shared,
    ) -> Reply {
        let (path, query) = target
            .split_once('?')
            .map_or((target, None), |(p, q)| (p, Some(q)));
        if let Err((status, code)) = self.gate(method, path, headers) {
            return error(status, code);
        }
        if *method == Method::GET {
            match path {
                "/" | "/index.html" => {
                    return reply(StatusCode::OK, "text/html; charset=utf-8", INDEX);
                }
                "/app.js" => return reply(StatusCode::OK, "text/javascript; charset=utf-8", APP),
                "/format.js" => {
                    return reply(StatusCode::OK, "text/javascript; charset=utf-8", FORMAT);
                }
                "/style.css" => return reply(StatusCode::OK, "text/css; charset=utf-8", STYLE),
                // Proof that this server holds the token, for a client that is about to hand it
                // over: no token needed, none shown (D60).
                "/proof" => {
                    return match query
                        .and_then(|q| param(q, "c"))
                        .and_then(|c| challenge(&c))
                    {
                        Some(c) => reply(
                            StatusCode::OK,
                            "text/plain; charset=utf-8",
                            cpfs_core_runtime::ui_proof(&self.token, &c),
                        ),
                        None => error(StatusCode::BAD_REQUEST, "ui.challenge"),
                    };
                }
                _ => {}
            }
        }
        let Some(api) = path.strip_prefix("/api/v1/") else {
            return error(StatusCode::NOT_FOUND, "ui.not_found");
        };
        let route: Vec<&str> = api.split('/').collect();
        match (method, route.as_slice()) {
            (&Method::GET, ["status"]) => json_reply(StatusCode::OK, &status_json(shared)),
            (&Method::GET, ["devices"]) => json_reply(StatusCode::OK, &devices_json(shared)),
            (&Method::POST, ["shutdown"]) => {
                shared.request_stop();
                json_reply(StatusCode::OK, &json!({ "stopping": true }))
            }
            (&Method::GET, ["local", "dirs"]) => match local_dirs(query) {
                Ok(value) => json_reply(StatusCode::OK, &value),
                Err(code) => error(StatusCode::BAD_REQUEST, code),
            },
            (_, ["shares", ..] | ["remote", ..] | ["ops", ..] | ["audit"] | ["items", ..]) => {
                match shared.remote() {
                    Some(remote) => remote_api(method, &route, query, body, &remote, shared),
                    None => error(StatusCode::SERVICE_UNAVAILABLE, "ui.not_ready"),
                }
            }
            (_, ["trash", ..]) => match shared.remote() {
                Some(remote) => trash_api(method, &route, body, &remote),
                None => error(StatusCode::SERVICE_UNAVAILABLE, "ui.not_ready"),
            },
            _ => error(StatusCode::NOT_FOUND, "ui.not_found"),
        }
    }
}

fn ok(value: &Value) -> Reply {
    json_reply(StatusCode::OK, value)
}

fn refused(code: &str) -> Reply {
    error(StatusCode::BAD_REQUEST, code)
}

/// A JSON object body, or nothing.
fn object(body: &[u8]) -> Option<serde_json::Map<String, Value>> {
    match serde_json::from_slice(body).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// The app's trash on Android (D58): list, restore, purge one or all. Purging is final: the page
/// asks the user first.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn trash_api(method: &Method, route: &[&str], body: &[u8], remote: &Remote) -> Reply {
    let name =
        || object(body).and_then(|r| r.get("name").and_then(Value::as_str).map(str::to_owned));
    let swept = |s: cpfs_core_runtime::Swept| ok(&json!({ "purged": s.purged, "left": s.left }));
    match (method, route) {
        (&Method::GET, ["trash"]) => match remote.trash_list() {
            Ok((items, more)) => ok(&json!({
                "keep_days": cpfs_core_runtime::KEEP_DAYS,
                "more": more,
                "entries": items.iter().map(|i| json!({
                    "name": i.name,
                    "path": i.original.as_ref().map(|p| p.display().to_string()),
                    "deleted": i.deleted.map(|d| {
                        let (y, m, day, h, min, s) = d.parts();
                        format!("{y:04}-{m:02}-{day:02} {h:02}:{min:02}:{s:02}")
                    }),
                    "dir": i.dir,
                    "size": i.size,
                })).collect::<Vec<_>>(),
            })),
            Err(code) => refused(code),
        },
        (&Method::POST, ["trash", "restore"]) => match name() {
            Some(name) => match remote.trash_restore(&name) {
                Ok(path) => ok(&json!({ "restored": path })),
                Err(code) => refused(code),
            },
            None => refused("ui.body"),
        },
        (&Method::POST, ["trash", "purge"]) => {
            let all = object(body)
                .and_then(|r| r.get("all").and_then(Value::as_bool))
                .unwrap_or(false);
            match (name(), all) {
                (Some(name), false) => remote.trash_purge(Some(&name)).map_or_else(refused, swept),
                (None, true) => remote.trash_purge(None).map_or_else(refused, swept),
                _ => refused("ui.body"),
            }
        }
        _ => error(StatusCode::NOT_FOUND, "ui.not_found"),
    }
}

#[cfg(windows)]
fn trash_api(_: &Method, _: &[&str], _: &[u8], _: &Remote) -> Reply {
    refused("trash.not_managed")
}

/// A stamp as a listing gave it to the page (`dev:ino:size:mtime_ns`).
fn parse_stamp(text: &str) -> Result<Stamp, &'static str> {
    let parts: Vec<&str> = text.split(':').collect();
    let [dev, ino, size, mtime_ns] = parts.as_slice() else {
        return Err("ui.stamp");
    };
    let number = |t: &str| t.parse::<u64>().map_err(|_| "ui.stamp");
    Ok(Stamp {
        dev: number(dev)?,
        ino: number(ino)?,
        size: number(size)?,
        mtime_ns: mtime_ns.parse().map_err(|_| "ui.stamp")?,
    })
}

/// An operation the page asks for, from its JSON: `mkdir`, `rename`, `delete` or `download`.
fn op_kind(request: &serde_json::Map<String, Value>) -> Result<OpKind, &'static str> {
    let text = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_owned);
    let needed = |key: &str| text(key).ok_or("ui.body");
    Ok(match text("op").as_deref() {
        Some("mkdir") => OpKind::Mkdir {
            dir: text("dir").unwrap_or_default(),
            name: needed("name")?,
        },
        Some("rename") => OpKind::Rename {
            path: needed("path")?,
            expect: parse_stamp(&needed("stamp")?)?,
            to_dir: text("to_dir").unwrap_or_default(),
            to_name: needed("to_name")?,
        },
        Some("delete") => OpKind::Delete {
            path: needed("path")?,
            expect: parse_stamp(&needed("stamp")?)?,
        },
        Some("download") => OpKind::Download {
            path: needed("path")?,
            expect: text("stamp").as_deref().map(parse_stamp).transpose()?,
        },
        Some("attach") => OpKind::Attach {
            item: SyncItemId::parse(&needed("item")?).map_err(|_| "ui.body")?,
            path: needed("path")?,
        },
        _ => return Err("ui.body"),
    })
}

/// A client's challenge: 32 bytes as 64 hex digits.
fn challenge(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (byte, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

/// A number from the query string, 0 when absent.
fn query_number(query: Option<&str>, key: &str) -> Result<u64, &'static str> {
    match query.and_then(|q| param(q, key)) {
        Some(text) => text.parse().map_err(|_| "ui.query"),
        None => Ok(0),
    }
}

/// Shares, other devices' summaries, listings, operations and their files, and the log of what
/// other devices did here (CA2, S2-S3).
fn remote_api(
    method: &Method,
    route: &[&str],
    query: Option<&str>,
    body: &[u8],
    remote: &Remote,
    shared: &Shared,
) -> Reply {
    let device = |text: &str| DeviceId::parse(text).ok();
    let share = |text: &str| SyncItemId::parse(text).ok();
    match (method, route) {
        (&Method::GET, ["shares"]) => {
            let shares: Vec<Value> = remote
                .shares()
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id.to_string(),
                        "label": s.label,
                        "path": s.path,
                        "modify": s.perms.modify,
                        "attach": s.perms.attach,
                        "shared": s.shared,
                    })
                })
                .collect();
            ok(&json!({ "shares": shares }))
        }
        (&Method::POST, ["shares"]) => {
            let Some(request) = object(body) else {
                return refused("ui.body");
            };
            let Some(path) = request.get("path").and_then(Value::as_str) else {
                return refused("ui.body");
            };
            let folder = Path::new(path);
            let label = match request.get("label").and_then(Value::as_str) {
                Some(label) if !label.trim().is_empty() => label.to_owned(),
                _ => folder
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path)
                    .to_owned(),
            };
            let perms = Perms {
                modify: request.get("modify").and_then(Value::as_bool) == Some(true),
                attach: request.get("attach").and_then(Value::as_bool) == Some(true),
            };
            match remote.share(folder, &label, perms) {
                Ok(id) => {
                    shared.wake();
                    json_reply(StatusCode::CREATED, &json!({ "id": id.to_string() }))
                }
                Err(code) => refused(code),
            }
        }
        (&Method::PATCH, ["shares", id]) => {
            let (Some(id), Some(request)) = (share(id), object(body)) else {
                return refused("ui.body");
            };
            let label = request.get("label").and_then(Value::as_str);
            // Only what the page sends changes; the other permission stays as it is.
            let flag = |key: &str| request.get(key).and_then(Value::as_bool);
            let current = remote
                .shares()
                .into_iter()
                .find(|s| s.id == id)
                .map(|s| s.perms)
                .unwrap_or_default();
            let perms = (flag("modify").is_some() || flag("attach").is_some()).then(|| Perms {
                modify: flag("modify").unwrap_or(current.modify),
                attach: flag("attach").unwrap_or(current.attach),
            });
            done(remote.update_share(id, label, perms), shared)
        }
        (&Method::DELETE, ["shares", id]) => match share(id) {
            Some(id) => done(remote.unshare(id), shared),
            None => refused("ui.body"),
        },
        (&Method::GET, ["remote", who, "summary"]) => {
            let Some(who) = device(who) else {
                return refused("ui.device");
            };
            let summary = remote
                .summaries()
                .into_iter()
                .find(|(d, _)| *d == who)
                .map(|(_, s)| summary_json(&s));
            ok(&json!({ "summary": summary }))
        }
        (&Method::POST, ["remote", who, id, "list"]) => {
            let (Some(who), Some(id)) = (device(who), share(id)) else {
                return refused("ui.device");
            };
            let dir = object(body)
                .and_then(|r| r.get("dir").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            match remote.ask_list(who, id, &dir) {
                Ok((op, cached)) => {
                    shared.wake();
                    ok(&json!({
                        "op": op.hex(),
                        "cached": cached.as_ref().map(listing_json),
                    }))
                }
                Err(code) => refused(code),
            }
        }
        (&Method::POST, ["remote", who, id, "ops"]) => {
            let (Some(who), Some(id)) = (device(who), share(id)) else {
                return refused("ui.device");
            };
            let asked = object(body)
                .ok_or("ui.body")
                .and_then(|r| op_kind(&r))
                .and_then(|kind| remote.ask(who, id, kind));
            match asked {
                Ok(op) => {
                    shared.wake();
                    ok(&json!({ "op": op.hex() }))
                }
                Err(code) => refused(code),
            }
        }
        (&Method::POST, ["remote", who, id, "upload"]) => {
            let (Some(who), Some(id), Some(request)) = (device(who), share(id), object(body))
            else {
                return refused("ui.body");
            };
            let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or_default();
            let Some(size) = request.get("size").and_then(Value::as_u64) else {
                return refused("ui.body");
            };
            match remote.begin_upload(who, id, text("dir"), text("name"), size) {
                Ok(op) => {
                    shared.wake();
                    ok(&json!({ "op": op.hex() }))
                }
                Err(code) => refused(code),
            }
        }
        (&Method::PUT, ["ops", id, "part"]) => {
            let Some(id) = OpId::parse_hex(id) else {
                return error(StatusCode::NOT_FOUND, "op.unknown");
            };
            match query_number(query, "offset").and_then(|at| remote.upload_part(id, at, body)) {
                Ok(received) => {
                    shared.wake();
                    ok(&json!({ "received": received }))
                }
                Err(code) => refused(code),
            }
        }
        (&Method::GET, ["ops", id, "file"]) => {
            let Some(id) = OpId::parse_hex(id) else {
                return error(StatusCode::NOT_FOUND, "op.unknown");
            };
            match query_number(query, "part").and_then(|part| remote.file_part(id, part)) {
                Ok((bytes, size)) => {
                    let mut response = reply(StatusCode::OK, "application/octet-stream", bytes);
                    if let Ok(value) = HeaderValue::from_str(&size.to_string()) {
                        response.headers_mut().insert("x-cpfs-size", value);
                    }
                    response
                }
                Err(code) => refused(code),
            }
        }
        (&Method::DELETE, ["ops", id, "file"]) => {
            let released = OpId::parse_hex(id).is_some_and(|id| remote.release_file(id));
            ok(&json!({ "released": released }))
        }
        (&Method::GET, ["ops", id]) => match OpId::parse_hex(id).and_then(|id| remote.op(id)) {
            Some(view) => ok(&op_json(&view, remote)),
            None => error(StatusCode::NOT_FOUND, "op.unknown"),
        },
        (&Method::GET, ["audit"]) => ok(&audit_json(&remote.audit(), &remote.shares())),
        (&Method::GET, ["items"]) => ok(&items_json(remote, shared)),
        (&Method::POST, ["items"]) => {
            let label = object(body)
                .and_then(|r| r.get("label").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            match remote.create_item(&label) {
                Ok((id, op)) => {
                    shared.wake();
                    ok(&json!({ "id": id.to_string(), "op": op.map(|o| o.hex()) }))
                }
                Err(code) => refused(code),
            }
        }
        (&Method::POST, ["items", id, "attach"]) => {
            let (Some(id), Some(request)) = (share(id), object(body)) else {
                return refused("ui.body");
            };
            let Some(path) = request.get("path").and_then(Value::as_str) else {
                return refused("ui.body");
            };
            done(remote.attach(id, Path::new(path)), shared)
        }
        (&Method::DELETE, ["items", id, "attach"]) => match share(id) {
            Some(id) => done(remote.detach(id), shared),
            None => refused("ui.body"),
        },
        _ => error(StatusCode::NOT_FOUND, "ui.not_found"),
    }
}

/// The fleet's sync items: which this device syncs and where, and which devices sync each.
fn items_json(remote: &Remote, shared: &Shared) -> Value {
    let status = shared.status();
    let kind_of = |device: DeviceId| {
        status
            .as_ref()
            .and_then(|st| st.members.iter().find(|m| m.device == device))
            .map(|m| kind_name(m.kind))
    };
    let attached = remote.attached();
    let items: Vec<Value> = remote
        .items()
        .iter()
        .map(|item| {
            let primary = item.id == remote.primary();
            let here = if primary {
                status.as_ref().map(|st| st.item_root.display().to_string())
            } else {
                attached
                    .iter()
                    .find(|(id, _)| *id == item.id)
                    .map(|(_, p)| p.display().to_string())
            };
            let holders: Vec<Value> = remote
                .holders(item.id)
                .into_iter()
                .map(|d| json!({ "device": d.short(), "kind": kind_of(d) }))
                .collect();
            json!({
                "id": item.id.to_string(),
                "label": item.label,
                "primary": primary,
                "path": here,
                "holders": holders,
            })
        })
        .collect();
    json!({ "items": items })
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// What other devices did on this machine, newest first, with the names only this machine's
/// UI ever shows.
fn audit_json(audit: &[Audit], shares: &[Share]) -> Value {
    let entries: Vec<Value> = audit
        .iter()
        .rev()
        .map(|a| {
            let (path, to) = match &a.op.kind {
                OpKind::List { dir } => (dir.clone(), None),
                OpKind::Download { path, .. } | OpKind::Delete { path, .. } => (path.clone(), None),
                OpKind::Upload { dir, name, .. } | OpKind::Mkdir { dir, name } => {
                    (join(dir, name), None)
                }
                OpKind::Rename {
                    path,
                    to_dir,
                    to_name,
                    ..
                } => (path.clone(), Some(join(to_dir, to_name))),
                OpKind::CreateItem { label } => (label.clone(), None),
                OpKind::Attach { path, .. } => (path.clone(), None),
            };
            let share = shares
                .iter()
                .find(|s| s.id == a.op.share)
                .map_or_else(|| a.op.share.to_string(), |s| s.label.clone());
            json!({
                "at_ms": a.done_ms,
                "from": a.op.from.short(),
                "share": share,
                "op": a.op.kind.code(),
                "path": path,
                "to": to,
                "outcome": a.outcome,
            })
        })
        .collect();
    json!({ "audit": entries })
}

fn done(result: Result<(), &'static str>, shared: &Shared) -> Reply {
    match result {
        Ok(()) => {
            shared.wake();
            ok(&json!({}))
        }
        Err(code) => refused(code),
    }
}

fn summary_json(summary: &Summary) -> Value {
    let shares: Vec<Value> = summary
        .shares
        .iter()
        .map(|s: &ShareInfo| {
            json!({
                "id": s.id.to_string(),
                "label": s.label,
                "modify": s.perms.modify,
                "attach": s.perms.attach,
            })
        })
        .collect();
    json!({ "at_ms": summary.at_ms, "shares": shares })
}

fn entry_kind(kind: EntryKind) -> &'static str {
    match kind {
        EntryKind::File => "file",
        EntryKind::Dir => "dir",
        EntryKind::Link => "link",
        EntryKind::Other => "other",
    }
}

/// A listing for the UI. The stamp goes as an opaque string: JavaScript numbers lose the low
/// bits of 64-bit inode numbers, and a later operation sends it back unchanged.
fn listing_json(cached: &Cached) -> Value {
    let entries: Vec<Value> = cached.listed.entries.iter().map(entry_json).collect();
    json!({
        "at_ms": cached.at_ms,
        "truncated": cached.listed.truncated,
        "not_utf8": cached.listed.not_utf8,
        "entries": entries,
    })
}

fn entry_json(entry: &Entry) -> Value {
    json!({
        "name": entry.name,
        "kind": entry_kind(entry.kind),
        "size": entry.stamp.size,
        "mtime_ms": entry.stamp.mtime_ns.div_euclid(1_000_000),
        "stamp": format!(
            "{}:{}:{}:{}",
            entry.stamp.dev, entry.stamp.ino, entry.stamp.size, entry.stamp.mtime_ns
        ),
    })
}

fn op_json(view: &OpView, remote: &Remote) -> Value {
    let mut progress = json!({});
    let (state, code) = match &view.state {
        OpState::Queued => ("queued", None),
        OpState::Preparing { received, size } => {
            progress = json!({ "done": received, "total": size });
            ("preparing", None)
        }
        OpState::Sending => ("sending", None),
        OpState::Sent => ("sent", None),
        OpState::Receiving { done, total } => {
            progress = json!({ "done": done, "total": total });
            ("receiving", None)
        }
        OpState::Ready { size } => {
            progress = json!({ "size": size });
            ("ready", None)
        }
        OpState::Listed => ("listed", None),
        OpState::Done(entry) => {
            progress = json!({ "entry": entry.as_ref().map(entry_json) });
            ("done", None)
        }
        OpState::Refused(code) => ("refused", Some(code.as_str())),
        OpState::Failed(code) => ("failed", Some(code.as_str())),
    };
    let listing = match (&view.state, &view.kind) {
        (OpState::Listed, OpKind::List { dir }) => remote
            .cached(view.to, view.share, dir)
            .as_ref()
            .map(listing_json),
        _ => None,
    };
    json!({
        "op": view.id.hex(),
        "kind": view.kind.code(),
        "state": state,
        "code": code,
        "listing": listing,
        "progress": progress,
    })
}

/// `key`'s value in a query string, percent-decoded as UTF-8.
fn param(query: &str, key: &str) -> Option<String> {
    let raw = query
        .split('&')
        .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))?;
    let digit = |b: u8| {
        char::from(b)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    let mut bytes = Vec::with_capacity(raw.len());
    let mut rest = raw.bytes();
    while let Some(b) = rest.next() {
        bytes.push(match b {
            b'+' => b' ',
            b'%' => digit(rest.next()?)? << 4 | digit(rest.next()?)?,
            other => other,
        });
    }
    String::from_utf8(bytes).ok()
}

/// Where choosing a folder starts: the file system root, or the drives on Windows.
fn starts() -> Vec<String> {
    if cfg!(windows) {
        (b'A'..=b'Z')
            .map(|letter| format!("{}:\\", char::from(letter)))
            .filter(|drive| Path::new(drive).is_dir())
            .collect()
    } else {
        vec!["/".to_owned()]
    }
}

/// The folders in one directory of this machine, to choose one to share (CA2): directories only,
/// a link is never followed, names that are not UTF-8 are left out.
fn local_dirs(query: Option<&str>) -> Result<Value, &'static str> {
    let path = query.and_then(|q| param(q, "path")).unwrap_or_default();
    if path.is_empty() {
        return Ok(json!({ "path": "", "parent": null, "dirs": starts(), "truncated": false }));
    }
    let dir = std::fs::canonicalize(&path).map_err(|_| "local.not_found")?;
    // Read no further than one name past what is shown.
    let mut dirs: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|_| "local.denied")?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .take(MAX_DIRS + 1)
        .collect();
    dirs.sort_by_key(|name| name.to_lowercase());
    let truncated = dirs.len() > MAX_DIRS;
    dirs.truncate(MAX_DIRS);
    Ok(json!({
        "path": dir.to_str().ok_or("local.not_utf8")?,
        "parent": dir.parent().and_then(Path::to_str),
        "dirs": dirs,
        "truncated": truncated,
    }))
}

fn kind_name(kind: DeviceKind) -> &'static str {
    kind.label()
}

fn status_json(shared: &Shared) -> Value {
    let s = shared.snapshot();
    let agent = shared.status().map(|st| {
        json!({
            "device": st.device.short(),
            "kind": kind_name(st.kind),
            "root": st.root,
            "trust_version": st.trust_version,
            "depot": st.depot_host,
            "items": std::iter::once(json!({
                "id": st.item.to_string(),
                "path": st.item_root.display().to_string(),
                "pending": st.pending,
                "findings": st.findings,
            }))
            .chain(st.extras.iter().map(|e| json!({
                "id": e.item.to_string(),
                "path": e.path.as_ref().map(|p| p.display().to_string()),
                "pending": e.pending,
                "findings": e.findings,
            })))
            .collect::<Vec<_>>(),
            "app_trash": st.kind == DeviceKind::Android,
            "trash_error": st.trash_error,
        })
    });
    let remote = s.remote.as_ref().map(|r| {
        let st = r.status();
        json!({
            "following": st.following,
            "shared": st.shared,
            "waiting": st.waiting,
            "refused": st.refused,
        })
    });
    json!({
        "agent": agent,
        "rounds": s.rounds,
        "last_error": s.last_error,
        "start_error": shared.start_error(),
        "remote": remote,
        "remote_error": s.remote_error,
    })
}

fn devices_json(shared: &Shared) -> Value {
    let devices: Vec<Value> = shared
        .status()
        .map(|st| {
            st.members
                .iter()
                .map(|m| {
                    json!({
                        "id": m.device.to_string(),
                        "device": m.device.short(),
                        "kind": kind_name(m.kind),
                        "active": m.active,
                        "me": m.device == st.device,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({ "devices": devices })
}

/// Serves the UI on `listener` until the task is dropped.
pub async fn serve(
    ui: std::sync::Arc<Ui>,
    shared: std::sync::Arc<Shared>,
    listener: tokio::net::TcpListener,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // Out of descriptors, say: wait a little rather than spin.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            continue;
        };
        let (ui, shared) = (ui.clone(), shared.clone());
        tokio::spawn(async move {
            let service = hyper::service::service_fn(
                move |request: hyper::Request<hyper::body::Incoming>| {
                    let (ui, shared) = (ui.clone(), shared.clone());
                    async move {
                        let (parts, body) = request.into_parts();
                        let target = parts
                            .uri
                            .path_and_query()
                            .map_or(parts.uri.path(), |p| p.as_str());
                        let path = parts.uri.path();
                        // Nothing of the body is read for a request refused at the gate.
                        let limit = Ui::body_limit(&parts.method, path);
                        let response = match ui.gate(&parts.method, path, &parts.headers) {
                            Err((status, code)) => error(status, code),
                            Ok(()) => match Limited::new(body, limit).collect().await {
                                Ok(body) => {
                                    // An answer may touch the disk (a folder listing, a share's
                                    // marker, a file part): never on the thread the agent's
                                    // loop runs on.
                                    let (ui, shared) = (ui.clone(), shared.clone());
                                    let (method, headers) =
                                        (parts.method.clone(), parts.headers.clone());
                                    let (target, bytes) = (target.to_owned(), body.to_bytes());
                                    tokio::task::spawn_blocking(move || {
                                        ui.respond(&method, &target, &headers, &bytes, &shared)
                                    })
                                    .await
                                    .unwrap_or_else(|_| {
                                        error(StatusCode::INTERNAL_SERVER_ERROR, "ui.failed")
                                    })
                                }
                                Err(_) => error(StatusCode::PAYLOAD_TOO_LARGE, "ui.body"),
                            },
                        };
                        Ok::<_, std::convert::Infallible>(response)
                    }
                },
            );
            let io = hyper_util::rt::TokioIo::new(stream);
            // A client gone mid-request is no failure of the agent.
            drop(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, service)
                    .await,
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_core_runtime::MemberView;
    use cpfs_core_types::{DeviceId, SyncItemId};

    fn ui() -> Ui {
        Ui {
            token: "ab".repeat(32),
            port: 47390,
        }
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn get(ui: &Ui, path: &str, pairs: &[(&'static str, &str)], shared: &Shared) -> Reply {
        ui.handle(&Method::GET, path, &headers(pairs), shared)
    }

    fn body(reply: Reply) -> Value {
        let bytes = futures_body(reply);
        serde_json::from_slice(&bytes).unwrap()
    }

    fn futures_body(reply: Reply) -> Vec<u8> {
        use http_body_util::BodyExt;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime
            .block_on(reply.into_body().collect())
            .unwrap()
            .to_bytes()
            .to_vec()
    }

    const BEARER: &str = "Bearer abababababababababababababababababababababababababababababababab";

    #[test]
    fn only_this_machine_on_this_port_is_served() {
        let (ui, shared) = (ui(), Shared::default());
        for host in [
            "127.0.0.1:47390",
            "localhost:47390",
            "localhost",
            "127.0.0.1",
        ] {
            let r = get(&ui, "/", &[("host", host)], &shared);
            assert_eq!(r.status(), StatusCode::OK, "{host}");
        }
        for host in [
            "evil.example:47390",
            "127.0.0.1:8080",
            "127.0.0.1.nip.io:47390",
            "",
        ] {
            let r = get(
                &ui,
                "/api/v1/status",
                &[("host", host), ("authorization", BEARER)],
                &shared,
            );
            assert_eq!(r.status(), StatusCode::MISDIRECTED_REQUEST, "{host}");
        }
        let r = ui.handle(&Method::GET, "/", &HeaderMap::new(), &shared);
        assert_eq!(r.status(), StatusCode::MISDIRECTED_REQUEST);
    }

    #[test]
    fn the_api_needs_the_token_and_pages_carry_a_strict_policy() {
        let (ui, shared) = (ui(), Shared::default());
        let host = ("host", "127.0.0.1:47390");
        assert_eq!(
            get(&ui, "/api/v1/status", &[host], &shared).status(),
            StatusCode::UNAUTHORIZED
        );
        let wrong = "Bearer abababababababababababababababababababababababababababababababac";
        for auth in [wrong, "Bearer ", "Basic abab", "abababab"] {
            let r = get(
                &ui,
                "/api/v1/status",
                &[host, ("authorization", auth)],
                &shared,
            );
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{auth}");
        }
        let ok = get(
            &ui,
            "/api/v1/status",
            &[host, ("authorization", BEARER)],
            &shared,
        );
        assert_eq!(ok.status(), StatusCode::OK);
        for page in ["/", "/app.js", "/format.js", "/style.css"] {
            let r = get(&ui, page, &[host], &shared);
            assert_eq!(r.status(), StatusCode::OK, "{page}");
            let csp = r.headers().get(header::CONTENT_SECURITY_POLICY).unwrap();
            assert_eq!(csp, "default-src 'self'; frame-ancestors 'none'");
            assert_eq!(r.headers().get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
        }
        assert_eq!(
            get(&ui, "/secret.txt", &[host], &shared).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(
                &ui,
                "/api/v1/nothing",
                &[host, ("authorization", BEARER)],
                &shared
            )
            .status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn writes_from_another_origin_are_refused() {
        let (ui, shared) = (ui(), Shared::default());
        let host = ("host", "127.0.0.1:47390");
        let auth = ("authorization", BEARER);
        for origin in [
            "http://evil.example",
            "http://127.0.0.1:8080",
            "https://127.0.0.1:47390",
            "null",
        ] {
            let r = ui.handle(
                &Method::POST,
                "/api/v1/status",
                &headers(&[host, auth, ("origin", origin)]),
                &shared,
            );
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{origin}");
        }
        for origin in ["http://127.0.0.1:47390", "http://localhost:47390"] {
            let r = ui.handle(
                &Method::POST,
                "/api/v1/status",
                &headers(&[host, auth, ("origin", origin)]),
                &shared,
            );
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{origin}");
        }
    }

    #[test]
    fn the_server_proves_it_holds_the_token_without_showing_it() {
        let (ui, shared) = (ui(), Shared::default());
        let host = ("host", "127.0.0.1:47390");
        let c = "0f".repeat(32);
        let reply = ui.respond(
            &Method::GET,
            &format!("/proof?c={c}"),
            &headers(&[host]),
            b"",
            &shared,
        );
        assert_eq!(reply.status(), StatusCode::OK);
        let proof = String::from_utf8(futures_body(reply)).unwrap();
        assert_eq!(proof, cpfs_core_runtime::ui_proof(&ui.token, &[0x0f; 32]));
        // The value the Windows shell computes (HMAC-SHA256, key = the token's ASCII, message =
        // "cpfs-ui-proof/1\n" then the 32 bytes), made independently with Python's hmac.
        assert_eq!(
            proof,
            "4ac5a7f6244c1dfc294820630dfdd571fef058458d13725c7ae2e2364292644f"
        );
        assert!(!proof.contains(&ui.token));
        for bad in ["", "c=12", "c=zz", &format!("c={}", "é".repeat(32))] {
            let reply = ui.respond(
                &Method::GET,
                &format!("/proof?{bad}"),
                &headers(&[host]),
                b"",
                &shared,
            );
            assert_eq!(reply.status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        // Another host name: refused before anything (DNS rebinding).
        let reply = ui.respond(
            &Method::GET,
            &format!("/proof?c={c}"),
            &headers(&[("host", "evil.example:47390")]),
            b"",
            &shared,
        );
        assert_eq!(reply.status(), StatusCode::MISDIRECTED_REQUEST);
    }

    #[test]
    fn the_shell_can_stop_the_agent_with_the_token_only() {
        let (ui, shared) = (ui(), std::sync::Arc::new(Shared::default()));
        let host = ("host", "127.0.0.1:47390");
        let r = ui.handle(
            &Method::POST,
            "/api/v1/shutdown",
            &headers(&[host]),
            &shared,
        );
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        let r = ui.handle(
            &Method::GET,
            "/api/v1/shutdown",
            &headers(&[host, ("authorization", BEARER)]),
            &shared,
        );
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = ui.handle(
            &Method::POST,
            "/api/v1/shutdown",
            &headers(&[host, ("authorization", BEARER)]),
            &shared,
        );
        assert_eq!(r.status(), StatusCode::OK);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let stopped = runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(1), shared.stopped()).await
        });
        assert!(stopped.is_ok(), "the stop request reached the loop");
    }

    /// A `Remote` of its own in `state`, without an agent.
    fn remote_at(state: &std::path::Path, me: DeviceId) -> Remote {
        Remote::open(cpfs_core_runtime::RemoteSetup {
            state_dir: state,
            me,
            root: me,
            primary: (state, SyncItemId::from_bytes([9; 16])),
            trash: &state.join("trash"),
            app_trash: false,
            clock: std::sync::Arc::new(cpfs_core_types::SystemClock::new(|_| Ok(0))),
        })
        .unwrap()
    }

    fn send(
        ui: &Ui,
        method: Method,
        target: &str,
        body: &str,
        shared: &Shared,
    ) -> (StatusCode, Value) {
        let host = ("host", "127.0.0.1:47390");
        let reply = ui.respond(
            &method,
            target,
            &headers(&[host, ("authorization", BEARER)]),
            body.as_bytes(),
            shared,
        );
        let status = reply.status();
        (status, body_of(reply))
    }

    fn body_of(reply: Reply) -> Value {
        body(reply)
    }

    #[test]
    fn shares_are_chosen_from_local_folders_and_changed_through_the_api() {
        let (ui, shared) = (ui(), Shared::default());
        // No agent started yet: nothing to change.
        let (status, value) = send(&ui, Method::GET, "/api/v1/shares", "", &shared);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(value["error"], "ui.not_ready");

        let base = tempfile::tempdir().unwrap();
        let state = base.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let docs = base.path().join("Tài liệu");
        std::fs::create_dir_all(docs.join("sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", base.path().join("link")).unwrap();
        let me = DeviceId::from_bytes([1; 32]);
        let remote = Arc::new(remote_at(&state, me));
        shared.attach(remote.clone());

        // The folder picker: directories only, no link followed, any name spelled out.
        let encoded: String = base
            .path()
            .to_str()
            .unwrap()
            .bytes()
            .map(|b| format!("%{b:02X}"))
            .collect();
        let (status, value) = send(
            &ui,
            Method::GET,
            &format!("/api/v1/local/dirs?path={encoded}"),
            "",
            &shared,
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["dirs"], json!(["state", "Tài liệu"]));
        assert_eq!(
            value["parent"],
            base.path().parent().unwrap().to_str().unwrap()
        );
        let (_, value) = send(&ui, Method::GET, "/api/v1/local/dirs", "", &shared);
        assert_eq!(value["dirs"], json!(starts()));
        assert!(cfg!(windows) || value["dirs"] == json!(["/"]));
        let (status, value) = send(
            &ui,
            Method::GET,
            "/api/v1/local/dirs?path=%2Fno%2Fsuch",
            "",
            &shared,
        );
        assert_eq!(
            (status, &value["error"]),
            (StatusCode::BAD_REQUEST, &json!("local.not_found"))
        );

        // Share, with the folder's name as the label when none is given.
        let path = docs.to_str().unwrap();
        let (status, value) = send(
            &ui,
            Method::POST,
            "/api/v1/shares",
            &json!({ "path": path, "modify": true }).to_string(),
            &shared,
        );
        assert_eq!(status, StatusCode::CREATED);
        let id = value["id"].as_str().unwrap().to_owned();
        let (_, value) = send(&ui, Method::GET, "/api/v1/shares", "", &shared);
        assert_eq!(value["shares"][0]["label"], "Tài liệu");
        assert_eq!(value["shares"][0]["modify"], true);
        assert_eq!(value["shares"][0]["shared"], true);
        let (status, _) = send(
            &ui,
            Method::PATCH,
            &format!("/api/v1/shares/{id}"),
            r#"{"label": "Docs", "modify": false}"#,
            &shared,
        );
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/shares/{id}"),
            "",
            &shared,
        );
        assert_eq!(status, StatusCode::OK);
        let (_, value) = send(&ui, Method::GET, "/api/v1/shares", "", &shared);
        assert_eq!(
            (
                &value["shares"][0]["label"],
                &value["shares"][0]["modify"],
                &value["shares"][0]["shared"]
            ),
            (&json!("Docs"), &json!(false), &json!(false))
        );
        // What the API refuses, with the reason.
        for (method, target, body, code) in [
            (Method::POST, "/api/v1/shares", "not json", "ui.body"),
            (
                Method::POST,
                "/api/v1/shares",
                r#"{"label": "x"}"#,
                "ui.body",
            ),
            (
                Method::POST,
                "/api/v1/shares",
                r#"{"path": "/no/such"}"#,
                "share.not_found",
            ),
            (Method::PATCH, "/api/v1/shares/zz", "{}", "ui.body"),
            (Method::DELETE, "/api/v1/shares/zz", "", "ui.body"),
        ] {
            let (status, value) = send(&ui, method, target, body, &shared);
            assert_eq!(
                (status, &value["error"]),
                (StatusCode::BAD_REQUEST, &json!(code)),
                "{target} {body}"
            );
        }
        let unknown = SyncItemId::from_bytes([3; 16]);
        let (_, value) = send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/shares/{unknown}"),
            "",
            &shared,
        );
        assert_eq!(value["error"], "share.unknown");
    }

    #[test]
    fn listings_are_queued_and_their_operation_followed() {
        let (ui, shared) = (ui(), Shared::default());
        let base = tempfile::tempdir().unwrap();
        let me = DeviceId::from_bytes([1; 32]);
        let other = DeviceId::from_bytes([2; 32]);
        let remote = Arc::new(remote_at(base.path(), me));
        shared.attach(remote);
        let share = SyncItemId::from_bytes([4; 16]);
        let (status, value) = send(
            &ui,
            Method::GET,
            &format!("/api/v1/remote/{other}/summary"),
            "",
            &shared,
        );
        assert_eq!((status, &value["summary"]), (StatusCode::OK, &Value::Null));
        let (status, value) = send(
            &ui,
            Method::POST,
            &format!("/api/v1/remote/{other}/{share}/list"),
            r#"{"dir": "a/b"}"#,
            &shared,
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["cached"], Value::Null);
        let op = value["op"].as_str().unwrap().to_owned();
        let (status, value) = send(&ui, Method::GET, &format!("/api/v1/ops/{op}"), "", &shared);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (&value["state"], &value["kind"]),
            (&json!("queued"), &json!("list"))
        );
        // The loop is woken for it.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let woken = runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(1), shared.woken()).await
        });
        assert!(woken.is_ok());
        for (target, status, code) in [
            (
                format!("/api/v1/remote/{me}/{share}/list"),
                StatusCode::BAD_REQUEST,
                "op.to_self",
            ),
            (
                format!("/api/v1/remote/nobody/{share}/list"),
                StatusCode::BAD_REQUEST,
                "ui.device",
            ),
            (
                "/api/v1/remote/nobody/summary".to_owned(),
                StatusCode::BAD_REQUEST,
                "ui.device",
            ),
            (
                format!("/api/v1/ops/{}", "0".repeat(32)),
                StatusCode::NOT_FOUND,
                "op.unknown",
            ),
            (
                "/api/v1/ops/zz".to_owned(),
                StatusCode::NOT_FOUND,
                "op.unknown",
            ),
        ] {
            let method = if target.ends_with("/list") {
                Method::POST
            } else {
                Method::GET
            };
            let (got, value) = send(&ui, method, &target, "{}", &shared);
            assert_eq!((got, &value["error"]), (status, &json!(code)), "{target}");
        }
        // After the agent ended, nothing is queued any more.
        shared.detach();
        let (status, _) = send(&ui, Method::GET, &format!("/api/v1/ops/{op}"), "", &shared);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn changes_and_transfers_are_queued_from_the_page() {
        let (ui, shared) = (ui(), Shared::default());
        let base = tempfile::tempdir().unwrap();
        let me = DeviceId::from_bytes([1; 32]);
        let other = DeviceId::from_bytes([2; 32]);
        shared.attach(Arc::new(remote_at(base.path(), me)));
        let share = SyncItemId::from_bytes([4; 16]);
        let ops = format!("/api/v1/remote/{other}/{share}/ops");
        let stamp = "1:2:3:-4";
        for body in [
            json!({ "op": "mkdir", "dir": "a", "name": "b" }),
            json!({ "op": "rename", "path": "a/x", "stamp": stamp, "to_dir": "", "to_name": "y" }),
            json!({ "op": "delete", "path": "a/x", "stamp": stamp }),
            json!({ "op": "download", "path": "a/x" }),
            json!({ "op": "download", "path": "a/x", "stamp": stamp }),
        ] {
            let (status, value) = send(&ui, Method::POST, &ops, &body.to_string(), &shared);
            assert_eq!(status, StatusCode::OK, "{body}");
            let op = value["op"].as_str().unwrap();
            let (_, view) = send(&ui, Method::GET, &format!("/api/v1/ops/{op}"), "", &shared);
            assert_eq!(view["state"], "queued");
            assert_eq!(view["kind"], body["op"]);
        }
        for (body, code) in [
            (json!({ "op": "mkdir" }), "ui.body"),
            (
                json!({ "op": "rename", "path": "x", "stamp": "1:2", "to_name": "y" }),
                "ui.stamp",
            ),
            (
                json!({ "op": "delete", "path": "x", "stamp": "a:b:c:d" }),
                "ui.stamp",
            ),
            (json!({ "op": "list", "dir": "" }), "ui.body"),
            (json!({ "op": "format" }), "ui.body"),
        ] {
            let (status, value) = send(&ui, Method::POST, &ops, &body.to_string(), &shared);
            assert_eq!(
                (status, &value["error"]),
                (StatusCode::BAD_REQUEST, &json!(code)),
                "{body}"
            );
        }

        // An upload: begun with its size, then its parts at the right offsets.
        let upload = format!("/api/v1/remote/{other}/{share}/upload");
        let (status, value) = send(
            &ui,
            Method::POST,
            &upload,
            &json!({ "dir": "a", "name": "n.txt", "size": 5 }).to_string(),
            &shared,
        );
        assert_eq!(status, StatusCode::OK);
        let op = value["op"].as_str().unwrap().to_owned();
        let (_, view) = send(&ui, Method::GET, &format!("/api/v1/ops/{op}"), "", &shared);
        assert_eq!(view["state"], "preparing");
        assert_eq!(view["progress"], json!({ "done": 0, "total": 5 }));
        let part = |offset: u64, bytes: &str| {
            send(
                &ui,
                Method::PUT,
                &format!("/api/v1/ops/{op}/part?offset={offset}"),
                bytes,
                &shared,
            )
        };
        assert_eq!(part(0, "ab").1["received"], 2);
        assert_eq!(part(0, "ab").1["error"], "op.offset");
        assert_eq!(part(2, "cde").1["received"], 5);
        let (_, view) = send(&ui, Method::GET, &format!("/api/v1/ops/{op}"), "", &shared);
        assert_eq!(view["state"], "queued");
        let (_, value) = send(
            &ui,
            Method::POST,
            &upload,
            &json!({ "name": "n" }).to_string(),
            &shared,
        );
        assert_eq!(value["error"], "ui.body");
        // No file to read before a download finished; nothing done here yet.
        let (status, value) = send(
            &ui,
            Method::GET,
            &format!("/api/v1/ops/{op}/file?part=0"),
            "",
            &shared,
        );
        assert_eq!(
            (status, &value["error"]),
            (StatusCode::BAD_REQUEST, &json!("op.no_file"))
        );
        let (_, value) = send(
            &ui,
            Method::DELETE,
            &format!("/api/v1/ops/{op}/file"),
            "",
            &shared,
        );
        assert_eq!(value["released"], false);
        let (_, value) = send(&ui, Method::GET, "/api/v1/audit", "", &shared);
        assert_eq!(value["audit"], json!([]));
        let (status, _) = send(&ui, Method::PUT, "/api/v1/ops/zz/part", "x", &shared);
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn only_upload_parts_may_be_large_and_the_gate_comes_first() {
        assert_eq!(
            Ui::body_limit(&Method::PUT, "/api/v1/ops/ab/part"),
            PART + 1024
        );
        for (method, path) in [
            (Method::POST, "/api/v1/shares"),
            (Method::PUT, "/api/v1/shares/part"),
            (Method::POST, "/api/v1/ops/ab/part"),
        ] {
            assert_eq!(Ui::body_limit(&method, path), MAX_BODY, "{method} {path}");
        }
        let ui = ui();
        let host = ("host", "127.0.0.1:47390");
        assert_eq!(
            ui.gate(&Method::PUT, "/api/v1/ops/ab/part", &headers(&[host])),
            Err((StatusCode::UNAUTHORIZED, "ui.token"))
        );
        assert_eq!(
            ui.gate(&Method::GET, "/", &headers(&[("host", "evil.example")])),
            Err((StatusCode::MISDIRECTED_REQUEST, "ui.host"))
        );
        assert_eq!(ui.gate(&Method::GET, "/", &headers(&[host])), Ok(()));
        assert_eq!(
            parse_stamp("18446744073709551615:2:3:-9223372036854775808"),
            Ok(Stamp {
                dev: u64::MAX,
                ino: 2,
                size: 3,
                mtime_ns: i64::MIN
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_app_trash_is_listed_restored_and_purged_from_the_page() {
        use std::io::Write;
        let (ui, shared) = (ui(), Shared::default());
        let base = tempfile::tempdir().unwrap();
        let base = base.path().canonicalize().unwrap();
        let (state, folder, trash) = (
            base.join("state"),
            base.join("CPFS"),
            base.join(".cpfs-trash"),
        );
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let identity = cpfs_core_runtime::load_or_create_identity(&base.join("key")).unwrap();
        let key = cpfs_core_runtime::public_hex(&identity.public());
        let item = SyncItemId::from_bytes([4; 16]);
        let config = cpfs_core_runtime::parse_agent_config(&format!(
            "kind = android\nstate_dir = {}\ndepot_host = depot.example.org\ndepot_key = {key}\n\
             root = {key}\nitem = {item}\nitem_root = {}\nhome_trash = {}\n",
            state.display(),
            folder.display(),
            trash.display(),
        ))
        .unwrap();
        cpfs_core_runtime::claim_item_root(&config).unwrap();
        let me = DeviceId::from_bytes([1; 32]);
        let open = |app_trash| {
            Remote::open(cpfs_core_runtime::RemoteSetup {
                state_dir: &state,
                me,
                root: me,
                primary: (&folder, item),
                trash: &trash,
                app_trash,
                clock: std::sync::Arc::new(cpfs_core_types::SystemClock::new(|_| Ok(0))),
            })
            .unwrap()
        };
        shared.attach(Arc::new(open(false)));
        let (_, value) = send(&ui, Method::GET, "/api/v1/trash", "", &shared);
        assert_eq!(value["error"], "trash.not_managed");
        shared.detach();
        shared.attach(Arc::new(open(true)));
        // Empty at first (and made on first use).
        let (status, value) = send(&ui, Method::GET, "/api/v1/trash", "", &shared);
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (
                value["entries"].as_array().map(Vec::len),
                &value["keep_days"]
            ),
            (Some(0), &json!(30))
        );
        // An entry as sync leaves it: the file and its record.
        let put = |path: std::path::PathBuf, text: &str| {
            std::fs::File::create_new(path)
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        };
        put(trash.join("files/a.txt"), "old");
        put(
            trash.join("info/a.txt.trashinfo"),
            &format!(
                "[Trash Info]\nPath={}/docs/a.txt\nDeletionDate=2026-10-01T09:00:00\n",
                folder.display()
            ),
        );
        put(trash.join("files/b.txt"), "b");
        put(trash.join("info/b.txt.trashinfo"), "[Trash Info]\n");
        let (_, value) = send(&ui, Method::GET, "/api/v1/trash", "", &shared);
        let first = &value["entries"][0];
        assert_eq!(
            (
                &first["name"],
                &first["deleted"],
                &first["size"],
                &first["dir"]
            ),
            (
                &json!("a.txt"),
                &json!("2026-10-01 09:00:00"),
                &json!(3),
                &json!(false)
            )
        );
        assert_eq!(first["path"], format!("{}/docs/a.txt", folder.display()));
        let (status, value) = send(
            &ui,
            Method::POST,
            "/api/v1/trash/restore",
            r#"{"name": "a.txt"}"#,
            &shared,
        );
        assert_eq!(
            (status, &value["restored"]),
            (StatusCode::OK, &json!("docs/a.txt"))
        );
        assert_eq!(
            std::fs::read_to_string(folder.join("docs/a.txt")).unwrap(),
            "old"
        );
        let (_, value) = send(
            &ui,
            Method::POST,
            "/api/v1/trash/restore",
            r#"{"name": "b.txt"}"#,
            &shared,
        );
        assert_eq!(value["error"], "trash.no_origin");
        let (_, value) = send(
            &ui,
            Method::POST,
            "/api/v1/trash/purge",
            r#"{"name": "a.txt"}"#,
            &shared,
        );
        assert_eq!(value["error"], "trash.not_found");
        let (_, value) = send(&ui, Method::POST, "/api/v1/trash/purge", r#"{}"#, &shared);
        assert_eq!(value["error"], "ui.body");
        let (_, value) = send(
            &ui,
            Method::POST,
            "/api/v1/trash/purge",
            r#"{"all": true}"#,
            &shared,
        );
        assert_eq!((&value["purged"], &value["left"]), (&json!(1), &json!(0)));
        let (_, value) = send(
            &ui,
            Method::POST,
            "/api/v1/trash/purge",
            r#"{"name": "b.txt"}"#,
            &shared,
        );
        assert_eq!(value["error"], "trash.not_found");
        let (_, value) = send(&ui, Method::POST, "/api/v1/trash/restore", "", &shared);
        assert_eq!(value["error"], "ui.body");
        let (status, _) = send(&ui, Method::GET, "/api/v1/trash/nothing", "", &shared);
        assert_eq!(status, StatusCode::NOT_FOUND);
        shared.detach();
        let (status, _) = send(&ui, Method::GET, "/api/v1/trash", "", &shared);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn sync_items_are_listed_made_and_attached_from_the_page() {
        let (ui, shared) = (ui(), Shared::default());
        let base = tempfile::tempdir().unwrap();
        let state = base.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let me = DeviceId::from_bytes([1; 32]);
        shared.attach(Arc::new(remote_at(&state, me)));
        // This device is the root here: its configured item is listed first.
        let (_, value) = send(&ui, Method::GET, "/api/v1/items", "", &shared);
        assert_eq!(value["items"][0]["primary"], true);
        let (status, value) = send(
            &ui,
            Method::POST,
            "/api/v1/items",
            r#"{"label": "Ảnh"}"#,
            &shared,
        );
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["op"], Value::Null);
        let id = value["id"].as_str().unwrap().to_owned();
        let folder = base.path().join("Anh");
        std::fs::create_dir_all(&folder).unwrap();
        let attach = format!("/api/v1/items/{id}/attach");
        let body = json!({ "path": folder.to_str().unwrap() }).to_string();
        let (status, _) = send(&ui, Method::POST, &attach, &body, &shared);
        assert_eq!(status, StatusCode::OK);
        let (_, value) = send(&ui, Method::GET, "/api/v1/items", "", &shared);
        let item = &value["items"][1];
        assert_eq!(
            (&item["label"], &item["primary"]),
            (&json!("Ảnh"), &json!(false))
        );
        assert_eq!(
            item["path"],
            folder.canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(item["holders"][0]["device"], me.short());
        let (_, value) = send(&ui, Method::POST, &attach, &body, &shared);
        assert_eq!(value["error"], "item.attached");
        let (status, _) = send(&ui, Method::DELETE, &attach, "", &shared);
        assert_eq!(status, StatusCode::OK);
        let (_, value) = send(&ui, Method::DELETE, &attach, "", &shared);
        assert_eq!(value["error"], "item.not_attached");
        let (_, value) = send(
            &ui,
            Method::POST,
            "/api/v1/items",
            r#"{"label": " "}"#,
            &shared,
        );
        assert_eq!(value["error"], "share.label");
        let (_, value) = send(&ui, Method::POST, "/api/v1/items/zz/attach", "{}", &shared);
        assert_eq!(value["error"], "ui.body");
        // Attaching a folder of another device's share goes as an operation.
        let other = DeviceId::from_bytes([2; 32]);
        let share = SyncItemId::from_bytes([4; 16]);
        let (status, value) = send(
            &ui,
            Method::POST,
            &format!("/api/v1/remote/{other}/{share}/ops"),
            &json!({ "op": "attach", "item": id, "path": "x" }).to_string(),
            &shared,
        );
        assert_eq!(status, StatusCode::OK, "{value}");
    }

    #[test]
    fn query_values_are_percent_decoded_as_utf8() {
        assert_eq!(
            param("path=%2Ftmp%2Fa+b&x=1", "path").as_deref(),
            Some("/tmp/a b")
        );
        assert_eq!(param("x=1&path=%C3%A1", "path").as_deref(), Some("á"));
        assert_eq!(param("path=%zz", "path"), None);
        assert_eq!(param("path=%C3", "path"), None);
        assert_eq!(param("paths=1", "path"), None);
    }

    #[test]
    fn status_and_devices_come_from_the_last_round() {
        let (ui, shared) = (ui(), Shared::default());
        let host = ("host", "localhost:47390");
        let auth = ("authorization", BEARER);
        let before = body(get(&ui, "/api/v1/status", &[host, auth], &shared));
        assert_eq!(before["agent"], Value::Null);
        shared.start_failed("trust head: stale".into());
        let failed = body(get(&ui, "/api/v1/status", &[host, auth], &shared));
        assert_eq!(failed["start_error"], "trust head: stale");
        let me = DeviceId::from_bytes([1; 32]);
        let other = DeviceId::from_bytes([2; 32]);
        shared.round(
            AgentStatus {
                device: me,
                kind: DeviceKind::Ubuntu,
                root: true,
                trust_version: 3,
                members: vec![
                    MemberView {
                        device: me,
                        kind: DeviceKind::Ubuntu,
                        active: true,
                    },
                    MemberView {
                        device: other,
                        kind: DeviceKind::Windows,
                        active: false,
                    },
                ],
                depot_host: "depot.example.org".into(),
                item: SyncItemId::from_bytes([7; 16]),
                item_root: "/home/me/Sync".into(),
                pending: 2,
                findings: vec!["1 version(s) left under a temp name".into()],
                extras: Vec::new(),
                trash_error: None,
            },
            Some("channel.network".into()),
        );
        let status = body(get(&ui, "/api/v1/status", &[host, auth], &shared));
        assert_eq!(status["agent"]["device"], me.short());
        assert_eq!(status["agent"]["kind"], "ubuntu");
        assert_eq!(status["agent"]["root"], true);
        assert_eq!(status["agent"]["items"][0]["pending"], 2);
        assert_eq!(status["agent"]["items"][0]["path"], "/home/me/Sync");
        assert_eq!(status["last_error"], "channel.network");
        assert_eq!(status["start_error"], Value::Null);
        assert_eq!(status["rounds"], 1);
        let devices = body(get(&ui, "/api/v1/devices", &[host, auth], &shared));
        assert_eq!(devices["devices"][0]["me"], true);
        assert_eq!(devices["devices"][1]["id"], other.to_string());
        assert_eq!(status["remote"], Value::Null);
        shared.remote_round(Some("channel.network".into()));
        let status = body(get(&ui, "/api/v1/status", &[host, auth], &shared));
        assert_eq!(status["remote_error"], "channel.network");
        assert_eq!(devices["devices"][1]["kind"], "windows");
        assert_eq!(devices["devices"][1]["active"], false);
    }
}
