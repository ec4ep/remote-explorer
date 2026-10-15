//! HTTP/1.1 with keep-alive over [`Connector`] tunnels (D27, ADR-004 §1). No automatic retry:
//! a request that may have reached the server is reported, and idempotency is the caller's.
use super::{Connector, Host};
use crate::ChannelError;
use cpfs_core_types::{Clock, MonoTime};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request,
    body::Bytes,
    client::conn::http1::{self, SendRequest},
    header::{HOST, HeaderName, HeaderValue},
};
use hyper_util::rt::TokioIo;
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

/// Connections are replaced before they are five minutes old (ADR-004 §1).
pub const MAX_CONNECTION_AGE: Duration = Duration::from_secs(270);
const MAX_IDLE_PER_HOST: usize = 4;
const HTTPS_PORT: u16 = 443;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    /// The method name as it appears on the wire (and in request signatures).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
    fn as_hyper(self) -> hyper::Method {
        match self {
            Self::Get => hyper::Method::GET,
            Self::Post => hyper::Method::POST,
            Self::Put => hyper::Method::PUT,
            Self::Patch => hyper::Method::PATCH,
            Self::Delete => hyper::Method::DELETE,
        }
    }
}

/// Request to `https://host/path`. Header values may hold tokens, so `Debug` is not derived.
pub struct HttpRequest {
    pub method: Method,
    pub host: Host,
    /// Origin-form path and query, already percent-encoded.
    pub path: String,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Vec<u8>,
    /// Whole exchange, from connect to the last body byte.
    pub timeout: Duration,
    /// Larger response bodies fail with `Malformed`.
    pub max_body: usize,
}

pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Vec<u8>,
}

/// Header values can carry an upload session URI (a write capability, DC1), so only names
/// and sizes are printed.
impl std::fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("headers", &names)
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.as_str().eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.to_str().ok())
    }
}

/// One HTTPS exchange. `HttpClient` is the real implementation; depot client logic is also
/// tested against scripted transports.
pub trait HttpTransport: Send + Sync {
    fn send(
        &self,
        request: HttpRequest,
    ) -> impl std::future::Future<Output = Result<HttpResponse, ChannelError>> + Send;
}

impl HttpTransport for HttpClient {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, ChannelError> {
        HttpClient::send(self, request).await
    }
}

struct Idle {
    host: Host,
    sender: SendRequest<Full<Bytes>>,
    opened: MonoTime,
}

pub struct HttpClient {
    connector: Connector,
    clock: Arc<dyn Clock>,
    idle: Mutex<Vec<Idle>>,
    opened: AtomicU64,
}

fn valid_path(path: &str) -> bool {
    path.starts_with('/') && path.len() <= 8192 && path.bytes().all(|b| b.is_ascii_graphic())
}

impl HttpClient {
    pub fn new(connector: Connector, clock: Arc<dyn Clock>) -> Self {
        Self {
            connector,
            clock,
            idle: Mutex::new(Vec::new()),
            opened: AtomicU64::new(0),
        }
    }

    /// Connections opened so far (metric; also proves reuse in tests).
    pub fn connections_opened(&self) -> u64 {
        self.opened.load(Ordering::Relaxed)
    }

    fn idle(&self) -> MutexGuard<'_, Vec<Idle>> {
        self.idle.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn young(&self, opened: MonoTime) -> bool {
        self.clock
            .mono()
            .since(opened)
            .is_some_and(|age| age < MAX_CONNECTION_AGE)
    }

    fn take_idle(&self, host: &Host) -> Option<Idle> {
        let mut idle = self.idle();
        idle.retain(|c| !c.sender.is_closed() && self.young(c.opened));
        let at = idle.iter().position(|c| &c.host == host)?;
        Some(idle.swap_remove(at))
    }

    fn put_idle(&self, conn: Idle) {
        if conn.sender.is_closed() || !self.young(conn.opened) {
            return;
        }
        let mut idle = self.idle();
        if idle.iter().filter(|c| c.host == conn.host).count() < MAX_IDLE_PER_HOST {
            idle.push(conn);
        }
    }

    async fn open(&self, host: &Host) -> Result<Idle, ChannelError> {
        let tunnel = self.connector.connect(host, HTTPS_PORT).await?;
        let (sender, connection) = http1::handshake(TokioIo::new(tunnel))
            .await
            .map_err(|_| ChannelError::Network)?;
        // The connection task ends when the sender is dropped or the peer closes; its
        // error, if any, surfaces on the request that was using it.
        tokio::spawn(async move { drop(connection.await) });
        self.opened.fetch_add(1, Ordering::Relaxed);
        Ok(Idle {
            host: host.clone(),
            sender,
            opened: self.clock.mono(),
        })
    }

    /// A pooled connection that is not ready has sent nothing, so it is safe to open a new one.
    async fn ready(&self, host: &Host) -> Result<Idle, ChannelError> {
        while let Some(mut conn) = self.take_idle(host) {
            if conn.sender.ready().await.is_ok() {
                return Ok(conn);
            }
        }
        let mut conn = self.open(host).await?;
        conn.sender
            .ready()
            .await
            .map_err(|_| ChannelError::Network)?;
        Ok(conn)
    }

    pub async fn send(&self, request: HttpRequest) -> Result<HttpResponse, ChannelError> {
        if !valid_path(&request.path) {
            return Err(ChannelError::Limit);
        }
        let limit = request.timeout;
        timeout(limit, self.exchange(request))
            .await
            .map_err(|_| ChannelError::Network)?
    }

    async fn exchange(&self, request: HttpRequest) -> Result<HttpResponse, ChannelError> {
        let mut conn = self.ready(&request.host).await?;
        let mut builder = Request::builder()
            .method(request.method.as_hyper())
            .uri(&request.path)
            .header(HOST, request.host.as_str());
        for (name, value) in request.headers {
            builder = builder.header(name, value);
        }
        let outgoing = builder
            .body(Full::new(Bytes::from(request.body)))
            .map_err(|_| ChannelError::Limit)?;
        let response = conn
            .sender
            .send_request(outgoing)
            .await
            .map_err(|_| ChannelError::Network)?;
        let (parts, body) = response.into_parts();
        let body = Limited::new(body, request.max_body)
            .collect()
            .await
            .map_err(|e| {
                if e.is::<http_body_util::LengthLimitError>() {
                    ChannelError::Malformed
                } else {
                    ChannelError::Network
                }
            })?
            .to_bytes()
            .to_vec();
        self.put_idle(conn);
        Ok(HttpResponse {
            status: parts.status.as_u16(),
            headers: parts
                .headers
                .iter()
                .map(|(n, v)| (n.clone(), v.clone()))
                .collect(),
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_origin_form_ascii_without_spaces() {
        assert!(valid_path("/v1/objects?prefix=it%2Fa"));
        for bad in ["", "v1/objects", "/a b", "/ạ", "/\r\nX: y"] {
            assert!(!valid_path(bad), "{bad:?}");
        }
        assert!(!valid_path(&format!("/{}", "a".repeat(8192))));
    }

    #[test]
    fn response_debug_hides_header_values_and_body() {
        let response = HttpResponse {
            status: 200,
            headers: vec![(
                hyper::header::LOCATION,
                HeaderValue::from_static("https://x/?upload_id=SECRETCAP"),
            )],
            body: b"secret body".to_vec(),
        };
        let printed = format!("{response:?}");
        assert!(printed.contains("location") && printed.contains("body_len: 11"));
        assert!(!printed.contains("SECRETCAP") && !printed.contains("secret body"));
    }

    #[test]
    fn methods_map_to_their_http_names() {
        let names: Vec<_> = [
            Method::Get,
            Method::Post,
            Method::Put,
            Method::Patch,
            Method::Delete,
        ]
        .iter()
        .map(|m| m.as_hyper().to_string())
        .collect();
        assert_eq!(names, ["GET", "POST", "PUT", "PATCH", "DELETE"]);
    }
}
