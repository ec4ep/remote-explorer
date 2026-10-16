//! The local UI and its API (SPEC-control-api, D53): served on 127.0.0.1 only, behind an access
//! token, a host check against DNS rebinding and an origin check on writes. Requests are answered
//! from the status the agent's loop leaves after each round, so the UI never waits on a round.
use cpfs_core_runtime::AgentStatus;
use cpfs_core_types::DeviceKind;
use http_body_util::Full;
use hyper::{
    HeaderMap, Method, Response, StatusCode,
    body::Bytes,
    header::{self, HeaderValue},
};
use serde_json::{Value, json};
use std::sync::{Mutex, PoisonError};

const INDEX: &str = include_str!("../ui/index.html");
const APP: &str = include_str!("../ui/app.js");
const FORMAT: &str = include_str!("../ui/format.js");
const STYLE: &str = include_str!("../ui/style.css");

/// What the agent's loop leaves after each round, and the UI's request to stop.
#[derive(Default)]
pub struct Shared {
    inner: Mutex<Snapshot>,
    stop: tokio::sync::Notify,
}

#[derive(Clone, Default)]
struct Snapshot {
    status: Option<AgentStatus>,
    rounds: u64,
    /// The last round's error code; `None` after a good round.
    last_error: Option<String>,
    /// Why the agent is not started, when it is not.
    start_error: Option<String>,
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

    /// Answers one request (SPEC-control-api CA1, CA2).
    pub fn handle(
        &self,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        shared: &Shared,
    ) -> Reply {
        if !self.host_ok(headers) {
            return error(StatusCode::MISDIRECTED_REQUEST, "ui.host");
        }
        let path = path.split('?').next().unwrap_or("");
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
                _ => {}
            }
        }
        let Some(api) = path.strip_prefix("/api/v1/") else {
            return error(StatusCode::NOT_FOUND, "ui.not_found");
        };
        if *method != Method::GET && !self.origin_ok(headers) {
            return error(StatusCode::FORBIDDEN, "ui.origin");
        }
        if !self.token_ok(headers) {
            return error(StatusCode::UNAUTHORIZED, "ui.token");
        }
        match (method, api) {
            (&Method::GET, "status") => json_reply(StatusCode::OK, &status_json(shared)),
            (&Method::GET, "devices") => json_reply(StatusCode::OK, &devices_json(shared)),
            (&Method::POST, "shutdown") => {
                shared.stop.notify_one();
                json_reply(StatusCode::OK, &json!({ "stopping": true }))
            }
            _ => error(StatusCode::NOT_FOUND, "ui.not_found"),
        }
    }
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
            "items": [{
                "id": st.item.to_string(),
                "path": st.item_root.display().to_string(),
                "pending": st.pending,
                "findings": st.findings,
            }],
        })
    });
    json!({
        "agent": agent,
        "rounds": s.rounds,
        "last_error": s.last_error,
        "start_error": shared.start_error(),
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
            continue;
        };
        let (ui, shared) = (ui.clone(), shared.clone());
        tokio::spawn(async move {
            let service = hyper::service::service_fn(
                move |request: hyper::Request<hyper::body::Incoming>| {
                    let response = ui.handle(
                        request.method(),
                        request.uri().path(),
                        request.headers(),
                        &shared,
                    );
                    async move { Ok::<_, std::convert::Infallible>(response) }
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
        assert_eq!(devices["devices"][1]["kind"], "windows");
        assert_eq!(devices["devices"][1]["active"], false);
    }
}
