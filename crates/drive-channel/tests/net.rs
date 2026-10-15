#![cfg(test)]
//! Tunnel tests with an in-process CONNECT proxy and TLS server. The proxy hands the accepted
//! socket straight to the TLS server, so the test itself never opens an outbound connection.
use cpfs_core_types::{Clock, FakeClock, MonoTime, WallTime};
use cpfs_drive_channel::{
    Connector, DriveError, Host, HttpClient, HttpRequest, MAX_CONNECTION_AGE, Method, NetConfig,
    NetProfile, ProxyAddr, TlsRoots,
};
use hyper::header::{HeaderName, HeaderValue};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::TlsAcceptor;

struct Ca(CertifiedIssuer<'static, KeyPair>);

impl Ca {
    fn new() -> Self {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        Self(CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap())
    }
    fn roots(&self) -> TlsRoots {
        TlsRoots::only_test_ca(self.0.der().to_vec()).unwrap()
    }
    fn server(&self, name: &str) -> TlsAcceptor {
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec![name.to_owned()])
            .unwrap()
            .signed_by(&key, &self.0)
            .unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.der().to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap();
        TlsAcceptor::from(Arc::new(config))
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Allow,
    Http,
    Deny,
    HangUpAfterOk,
    EndlessHeader,
}

#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    requests: Mutex<Vec<String>>,
}

async fn read_head(stream: &mut (impl AsyncReadExt + Unpin)) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.ok()?);
    }
    String::from_utf8(head).ok()
}

/// Minimal HTTP/1.1 keep-alive server. `/echo` returns the request head and body,
/// `/big` 10000 bytes, `/close` closes after replying, anything else never answers.
async fn http(acceptor: TlsAcceptor, stream: TcpStream) {
    let Ok(mut tls) = acceptor.accept(stream).await else {
        return;
    };
    while let Some(head) = read_head(&mut tls).await {
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length: "))
            .map_or(0, |n| n.parse().unwrap());
        let mut body = vec![0; length];
        tls.read_exact(&mut body).await.unwrap();
        let path = head.split(' ').nth(1).unwrap().to_owned();
        let (reply, close) = match path.as_str() {
            "/echo" => ([head.into_bytes(), body].concat(), false),
            "/big" => (vec![b'x'; 10_000], false),
            "/close" => (b"bye".to_vec(), true),
            _ => {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                return;
            }
        };
        let connection = if close { "close" } else { "keep-alive" };
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: {connection}\r\n\r\n",
            reply.len()
        );
        tls.write_all(head.as_bytes()).await.unwrap();
        tls.write_all(&reply).await.unwrap();
        if close {
            return;
        }
    }
}

async fn echo(acceptor: TlsAcceptor, stream: TcpStream) {
    let Ok(mut tls) = acceptor.accept(stream).await else {
        return;
    };
    let mut buf = [0; 256];
    while let Ok(n @ 1..) = tls.read(&mut buf).await {
        if tls.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

async fn proxy(mode: Mode, acceptor: TlsAcceptor) -> (ProxyAddr, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Seen::default());
    let stats = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            stats.connections.fetch_add(1, Ordering::SeqCst);
            let head = read_head(&mut stream).await.unwrap();
            stats.requests.lock().unwrap().push(head);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                match mode {
                    Mode::Allow => {
                        stream
                            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                            .await
                            .unwrap();
                        echo(acceptor, stream).await;
                    }
                    Mode::Http => {
                        stream
                            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                            .await
                            .unwrap();
                        http(acceptor, stream).await;
                    }
                    Mode::Deny => {
                        let denied = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
                        stream.write_all(denied).await.unwrap();
                    }
                    Mode::HangUpAfterOk => {
                        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                    }
                    Mode::EndlessHeader => {
                        let filler = vec![b'x'; 16 * 1024];
                        stream.write_all(b"HTTP/1.1 200 OK\r\nX: ").await.unwrap();
                        // The client gives up after 8 KiB and closes, so this write may fail.
                        drop(stream.write_all(&filler).await);
                    }
                }
            });
        }
    });
    let addr = ProxyAddr::parse(&format!("http://localhost:{port}")).unwrap();
    (addr, seen)
}

fn via(proxy: ProxyAddr, roots: &TlsRoots) -> Connector {
    Connector::new(
        NetConfig::new(NetProfile::CompanyProxy, Some(proxy)).unwrap(),
        roots,
    )
}

fn google() -> Host {
    Host::parse("www.googleapis.com").unwrap()
}

#[tokio::test]
async fn traffic_goes_through_connect_to_the_named_host_and_tls_is_verified() {
    let ca = Ca::new();
    let (addr, seen) = proxy(Mode::Allow, ca.server("www.googleapis.com")).await;
    let mut tunnel = via(addr, &ca.roots())
        .connect(&google(), 443)
        .await
        .unwrap();
    tunnel.write_all(b"ping").await.unwrap();
    let mut reply = [0; 4];
    tunnel.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ping");
    assert_eq!(seen.connections.load(Ordering::SeqCst), 1);
    let requests = seen.requests.lock().unwrap().clone();
    assert_eq!(
        requests,
        ["CONNECT www.googleapis.com:443 HTTP/1.1\r\nHost: www.googleapis.com:443\r\n\r\n"]
    );
}

#[tokio::test]
async fn proxy_refusal_is_reported_and_never_bypassed() {
    let ca = Ca::new();
    let (addr, seen) = proxy(Mode::Deny, ca.server("www.googleapis.com")).await;
    let result = via(addr, &ca.roots()).connect(&google(), 443).await;
    assert_eq!(result.err(), Some(DriveError::ProxyDenied));
    assert_eq!(seen.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn untrusted_or_mismatched_certificates_need_the_owner() {
    let trusted = Ca::new();
    let rogue = Ca::new();
    let (addr, _) = proxy(Mode::Allow, rogue.server("www.googleapis.com")).await;
    let result = via(addr, &trusted.roots()).connect(&google(), 443).await;
    assert_eq!(result.err(), Some(DriveError::Tls));
    let (addr, _) = proxy(Mode::Allow, trusted.server("www.googleapis.com")).await;
    let other = Host::parse("oauth2.googleapis.com").unwrap();
    let result = via(addr, &trusted.roots()).connect(&other, 443).await;
    assert_eq!(result.err(), Some(DriveError::Tls));
}

#[tokio::test]
async fn broken_proxies_are_transient_network_errors() {
    let ca = Ca::new();
    for mode in [Mode::HangUpAfterOk, Mode::EndlessHeader] {
        let (addr, _) = proxy(mode, ca.server("www.googleapis.com")).await;
        let result = via(addr, &ca.roots()).connect(&google(), 443).await;
        assert_eq!(result.err(), Some(DriveError::Network));
    }
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let addr = ProxyAddr::parse(&format!("http://localhost:{port}")).unwrap();
    let result = via(addr, &ca.roots()).connect(&google(), 443).await;
    assert_eq!(result.err(), Some(DriveError::Network));
}

#[tokio::test]
async fn open_profile_without_proxy_connects_directly() {
    let ca = Ca::new();
    let acceptor = ca.server("localhost");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(echo(acceptor.clone(), stream));
        }
    });
    let connector = Connector::new(NetConfig::new(NetProfile::Open, None).unwrap(), &ca.roots());
    let mut tunnel = connector
        .connect(&Host::parse("localhost").unwrap(), port)
        .await
        .unwrap();
    tunnel.write_all(b"hi").await.unwrap();
    let mut reply = [0; 2];
    tunnel.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"hi");
}

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ))
}

async fn http_client() -> (HttpClient, Arc<Seen>, Arc<FakeClock>) {
    let ca = Ca::new();
    let (addr, seen) = proxy(Mode::Http, ca.server("www.googleapis.com")).await;
    let clock = clock();
    let shared: Arc<dyn Clock> = clock.clone();
    (HttpClient::new(via(addr, &ca.roots()), shared), seen, clock)
}

fn request(method: Method, path: &str, body: &[u8]) -> HttpRequest {
    HttpRequest {
        method,
        host: google(),
        path: path.to_owned(),
        headers: vec![(
            HeaderName::from_static("authorization"),
            HeaderValue::from_static("Bearer test-only"),
        )],
        body: body.to_vec(),
        timeout: Duration::from_secs(10),
        max_body: 4096,
    }
}

#[tokio::test]
async fn requests_reuse_one_tunnel_and_carry_host_and_body() {
    let (client, seen, _) = http_client().await;
    for i in 0..3 {
        let body = format!("payload {i}");
        let response = client
            .send(request(Method::Post, "/echo", body.as_bytes()))
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.header("Connection"), Some("keep-alive"));
        let text = String::from_utf8(response.body).unwrap();
        assert!(text.starts_with("POST /echo HTTP/1.1\r\n"), "{text}");
        assert!(text.contains("host: www.googleapis.com\r\n"), "{text}");
        assert!(
            text.contains("authorization: Bearer test-only\r\n"),
            "{text}"
        );
        assert!(text.ends_with(&body), "{text}");
    }
    assert_eq!(client.connections_opened(), 1);
    assert_eq!(seen.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn connections_are_replaced_before_five_minutes() {
    let (client, seen, clock) = http_client().await;
    client
        .send(request(Method::Get, "/echo", b""))
        .await
        .unwrap();
    clock
        .advance(MAX_CONNECTION_AGE - Duration::from_secs(1))
        .unwrap();
    client
        .send(request(Method::Get, "/echo", b""))
        .await
        .unwrap();
    assert_eq!(client.connections_opened(), 1);
    clock.advance(Duration::from_secs(1)).unwrap();
    client
        .send(request(Method::Get, "/echo", b""))
        .await
        .unwrap();
    assert_eq!(client.connections_opened(), 2);
    assert_eq!(seen.connections.load(Ordering::SeqCst), 2);
    assert!(MAX_CONNECTION_AGE < Duration::from_secs(300));
}

#[tokio::test]
async fn closed_connections_are_not_reused() {
    let (client, _, _) = http_client().await;
    let response = client
        .send(request(Method::Get, "/close", b""))
        .await
        .unwrap();
    assert_eq!(response.body, b"bye");
    client
        .send(request(Method::Get, "/echo", b""))
        .await
        .unwrap();
    assert_eq!(client.connections_opened(), 2);
}

#[tokio::test]
async fn oversized_bodies_slow_servers_and_bad_paths_fail_cleanly() {
    let (client, seen, _) = http_client().await;
    let big = client.send(request(Method::Get, "/big", b"")).await;
    assert_eq!(big.err(), Some(DriveError::Malformed));
    let mut slow = request(Method::Delete, "/slow", b"");
    slow.timeout = Duration::from_millis(200);
    assert_eq!(client.send(slow).await.err(), Some(DriveError::Network));
    for path in ["no-slash", "/with space", "/x\r\nInjected: 1"] {
        let bad = client.send(request(Method::Put, path, b"")).await;
        assert_eq!(bad.err(), Some(DriveError::Limit), "{path:?}");
    }
    let opened = seen.connections.load(Ordering::SeqCst);
    let ok = client
        .send(request(Method::Patch, "/echo", b"after"))
        .await
        .unwrap();
    assert!(
        String::from_utf8(ok.body)
            .unwrap()
            .starts_with("PATCH /echo")
    );
    assert_eq!(seen.connections.load(Ordering::SeqCst), opened + 1);
}

#[tokio::test]
async fn http_errors_from_the_tunnel_are_preserved() {
    let ca = Ca::new();
    let (addr, _) = proxy(Mode::Deny, ca.server("www.googleapis.com")).await;
    let client = HttpClient::new(via(addr, &ca.roots()), clock());
    let denied = client.send(request(Method::Get, "/echo", b"")).await;
    assert_eq!(denied.err(), Some(DriveError::ProxyDenied));
    assert_eq!(client.connections_opened(), 0);
}

/// D17: proxy variables in the environment never override the configured proxy. Re-runs one
/// test of this binary with hostile values: a dead proxy everywhere and `NO_PROXY=*`. An
/// env-aware client would fail or bypass the configured proxy; the child must still pass.
#[test]
fn proxy_environment_variables_are_ignored() {
    let dead = "http://127.0.0.1:9";
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args([
        "--exact",
        "traffic_goes_through_connect_to_the_named_host_and_tls_is_verified",
    ]);
    for name in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        child.env(name, dead);
    }
    child.env("NO_PROXY", "*").env("no_proxy", "*");
    let output = child.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}
