//! Spike P1.1 (throwaway): a WSS client that opens the HTTP CONNECT tunnel through the corporate
//! proxy by hand, then runs TLS (rustls) and WebSocket over that tunnel. tokio-tungstenite has no
//! proxy support (DECISIONS R6), and a service must get its proxy explicitly (D6).
//!
//! Proxy choice: `--proxy URL` or `--direct`; otherwise `https_proxy`, then `HTTPS_PROXY`, unless
//! the host matches `no_proxy`/`NO_PROXY`. `http_proxy` is not used for wss, like the Python
//! websockets library. Only `http://host:port` proxies without credentials are supported here.
//!
//! APIs checked against the sources of the versions pinned in Cargo.lock:
//! - <https://docs.rs/tokio-rustls/0.26.6/tokio_rustls/struct.TlsConnector.html>
//! - <https://docs.rs/rustls/0.23.45/rustls/client/danger/trait.ServerCertVerifier.html>
//! - <https://docs.rs/rustls/0.23.45/rustls/crypto/fn.verify_tls13_signature.html>
//! - <https://docs.rs/webpki-roots/1.0.9/webpki_roots/>
//! - <https://docs.rs/tokio-tungstenite/0.30.0/tokio_tungstenite/fn.client_async.html>

use std::env;
use std::fmt::Display;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep, sleep_until, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{
    CryptoProvider, ring::default_provider, verify_tls12_signature, verify_tls13_signature,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore,
    SignatureScheme,
};
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::{Bytes, Message, http::Uri};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

const STEP_TIMEOUT: Duration = Duration::from_secs(15);
const USAGE: &str = "usage: rust-proxy-ws <wss://host[:port]/path> [--proxy http://host:port | --direct] \
[--pin-sha256 HEX] [--interval SECS] [--duration SECS]";

struct Args {
    url: String,
    host: String,
    port: u16,
    proxy: Option<(String, u16)>,
    proxy_source: String,
    pin: Option<[u8; 32]>,
    interval: Duration,
    duration: Duration,
}

#[derive(Default)]
struct Stats {
    sessions: u32,
    drops: u32,
    pings: u64,
    rtt_ms: Vec<f64>,
    longest: Duration,
}

fn say(msg: impl Display) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
        % 86_400;
    println!(
        "{:02}:{:02}:{:02}Z {msg}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    );
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, data);
    digest
        .as_ref()
        .try_into()
        .expect("SHA-256 output is 32 bytes")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_pin(text: &str) -> Result<[u8; 32], BoxError> {
    let digits: String = text.chars().filter(|c| *c != ':').collect();
    if digits.len() != 64 || !digits.is_ascii() {
        return Err("--pin-sha256 takes 64 hex digits (colons allowed)".into());
    }
    let mut pin = [0u8; 32];
    for (i, byte) in pin.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[2 * i..2 * i + 2], 16)?;
    }
    Ok(pin)
}

fn parse_proxy(url: &str) -> Result<(String, u16), BoxError> {
    if url.contains("://") && !url.starts_with("http://") {
        return Err(format!("only http:// proxies are supported, got {url}").into());
    }
    let rest = url.trim_start_matches("http://").trim_end_matches('/');
    if rest.contains('@') {
        return Err("proxy credentials are not supported by this spike".into());
    }
    match rest.rsplit_once(':') {
        Some((host, port)) => Ok((host.to_string(), port.parse()?)),
        None => Ok((rest.to_string(), 80)),
    }
}

fn bypassed_by_no_proxy(host: &str) -> bool {
    let list = env::var("no_proxy")
        .or_else(|_| env::var("NO_PROXY"))
        .unwrap_or_default();
    let host = host.to_ascii_lowercase();
    list.split(',')
        .map(|entry| entry.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|entry| !entry.is_empty())
        .any(|entry| entry == "*" || host == entry || host.ends_with(&format!(".{entry}")))
}

fn parse_args() -> Result<Args, BoxError> {
    let (mut url, mut proxy_flag, mut direct, mut pin) = (None, None, false, None);
    let (mut interval, mut duration) = (20.0_f64, 60.0_f64);
    let mut it = env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--proxy" => proxy_flag = Some(value()?),
            "--direct" => direct = true,
            "--pin-sha256" => pin = Some(parse_pin(&value()?)?),
            "--interval" => interval = value()?.parse()?,
            "--duration" => duration = value()?.parse()?,
            s if s.starts_with("wss://") && url.is_none() => url = Some(s.to_string()),
            other => return Err(format!("unexpected argument {other:?}\n{USAGE}").into()),
        }
    }
    let url = url.ok_or(USAGE)?;
    let uri: Uri = url.parse()?;
    let host = uri.host().ok_or("URL has no host")?.to_string();
    let port = uri.port_u16().unwrap_or(443);
    let (proxy, proxy_source) = match (proxy_flag, direct) {
        (Some(_), true) => return Err("use either --proxy or --direct".into()),
        (Some(p), false) => (Some(parse_proxy(&p)?), "--proxy".to_string()),
        (None, true) => (None, "--direct".to_string()),
        (None, false) if bypassed_by_no_proxy(&host) => (None, "no_proxy match".to_string()),
        (None, false) => match ["https_proxy", "HTTPS_PROXY"].into_iter().find_map(|var| {
            env::var(var)
                .ok()
                .filter(|v| !v.is_empty())
                .map(|v| (var, v))
        }) {
            Some((var, value)) => (Some(parse_proxy(&value)?), var.to_string()),
            None => (None, "no proxy variable set".to_string()),
        },
    };
    Ok(Args {
        url,
        host,
        port,
        proxy,
        proxy_source,
        pin,
        interval: Duration::from_secs_f64(interval),
        duration: Duration::from_secs_f64(duration),
    })
}

/// Accepts exactly one certificate, identified by the SHA-256 of its DER encoding. Name and
/// validity dates are not checked: the relay is reached by IP with a pinned self-signed cert
/// (DECISIONS A6). Handshake signatures are still verified, so the server must hold the key.
#[derive(Debug)]
struct PinnedCert {
    pin: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedCert {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if sha256(end_entity.as_ref()) == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn tls_connector(pin: Option<[u8; 32]>) -> Result<TlsConnector, BoxError> {
    let provider = Arc::new(default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?;
    let config = match pin {
        Some(pin) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedCert { pin, provider }))
            .with_no_client_auth(),
        None => builder
            .with_root_certificates(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            })
            .with_no_client_auth(),
    };
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Sends `CONNECT host:port` and returns the stream once the proxy answers 200. The response head
/// is read one byte at a time so no byte of the TLS handshake that follows is consumed here.
async fn open_tunnel(proxy: &(String, u16), host: &str, port: u16) -> Result<TcpStream, BoxError> {
    let mut stream = TcpStream::connect((proxy.0.as_str(), proxy.1)).await?;
    let request = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            return Err("proxy response head is too long".into());
        }
        head.push(stream.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    let status_line = head.lines().next().unwrap_or_default();
    if status_line.split_whitespace().nth(1) != Some("200") {
        let squid_error = head
            .lines()
            .find(|l| l.to_ascii_lowercase().starts_with("x-squid-error"))
            .unwrap_or_default();
        return Err(format!("proxy refused CONNECT: {status_line} {squid_error}").into());
    }
    Ok(stream)
}

async fn session(
    args: &Args,
    tls: &TlsConnector,
    deadline: Instant,
    stats: &mut Stats,
) -> Result<(), BoxError> {
    let started = Instant::now();
    let tcp = match &args.proxy {
        Some(proxy) => timeout(STEP_TIMEOUT, open_tunnel(proxy, &args.host, args.port)).await??,
        None => {
            timeout(
                STEP_TIMEOUT,
                TcpStream::connect((args.host.as_str(), args.port)),
            )
            .await??
        }
    };
    let tunnel_ms = started.elapsed().as_millis();
    let server_name = ServerName::try_from(args.host.clone())?;
    let tls_stream = timeout(STEP_TIMEOUT, tls.connect(server_name, tcp)).await??;
    let (_, conn) = tls_stream.get_ref();
    let tls_info = format!(
        "{:?} {:?}, cert sha256 {}",
        conn.protocol_version(),
        conn.negotiated_cipher_suite().map(|s| s.suite()),
        conn.peer_certificates()
            .and_then(|certs| certs.first())
            .map_or_else(|| "none".to_string(), |c| hex(&sha256(c.as_ref())))
    );
    let tls_ms = started.elapsed().as_millis();
    let (mut ws, response) =
        timeout(STEP_TIMEOUT, client_async(args.url.as_str(), tls_stream)).await??;
    say(format!(
        "open: tunnel {tunnel_ms} ms, tls {tls_ms} ms ({tls_info}), websocket {} ms (HTTP {})",
        started.elapsed().as_millis(),
        response.status().as_u16()
    ));

    let token = format!(
        "echo-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let echo_started = Instant::now();
    ws.send(Message::text(token.clone())).await?;
    loop {
        match timeout(Duration::from_secs(10), ws.next()).await? {
            Some(Ok(Message::Text(text))) if text.as_str() == token => break,
            Some(Ok(_)) => continue, // public echo servers may greet first
            Some(Err(e)) => return Err(e.into()),
            None => return Err("connection ended before the echo came back".into()),
        }
    }
    say(format!(
        "echo ok in {} ms",
        echo_started.elapsed().as_millis()
    ));

    // One ping per interval; the previous ping must be answered before the next one is due.
    // Reading continues between pings so control frames from the server are handled.
    let (mut seq, mut outstanding): (u64, Option<(u64, Instant)>) = (0, None);
    let mut next_ping = Instant::now() + args.interval;
    loop {
        tokio::select! {
            _ = sleep_until(next_ping) => {
                if let Some((n, _)) = outstanding {
                    return Err(format!("no pong for ping #{n} within {:?}", args.interval).into());
                }
                if Instant::now() >= deadline {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
                seq += 1;
                stats.pings += 1;
                ws.send(Message::Ping(Bytes::from(seq.to_be_bytes().to_vec()))).await?;
                outstanding = Some((seq, Instant::now()));
                next_ping += args.interval;
            }
            msg = ws.next() => match msg {
                Some(Ok(Message::Pong(payload))) => {
                    if let Some((n, sent)) = outstanding
                        && payload.as_ref() == n.to_be_bytes()
                    {
                        let rtt = sent.elapsed().as_secs_f64() * 1000.0;
                        stats.rtt_ms.push(rtt);
                        outstanding = None;
                        if n % 15 == 0 {
                            say(format!("alive {:.0} s, ping #{n} rtt {rtt:.0} ms", started.elapsed().as_secs_f64()));
                        }
                    }
                }
                Some(Ok(Message::Close(frame))) => return Err(format!("server closed: {frame:?}").into()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
                None => return Err("connection ended without a close frame".into()),
            }
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let proxy = args.proxy.as_ref().map_or_else(
        || "none (direct)".to_string(),
        |(h, p)| format!("http://{h}:{p}"),
    );
    say(format!(
        "target wss://{}:{}, proxy {proxy} [{}], tls {}, interval {:?}, duration {:?}",
        args.host,
        args.port,
        args.proxy_source,
        if args.pin.is_some() {
            "pinned cert"
        } else {
            "webpki-roots"
        },
        args.interval,
        args.duration
    ));
    let connector = match tls_connector(args.pin) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("tls setup failed: {e}");
            std::process::exit(2);
        }
    };
    let deadline = Instant::now() + args.duration;
    let mut stats = Stats::default();
    loop {
        stats.sessions += 1;
        let started = Instant::now();
        let result = session(&args, &connector, deadline, &mut stats).await;
        stats.longest = stats.longest.max(started.elapsed());
        match result {
            Ok(()) => {
                say(format!(
                    "session end after {:.1} s: duration reached",
                    started.elapsed().as_secs_f64()
                ));
                break;
            }
            Err(e) => {
                stats.drops += 1;
                say(format!(
                    "session end after {:.1} s: {e}",
                    started.elapsed().as_secs_f64()
                ));
            }
        }
        if Instant::now() + args.interval >= deadline {
            break;
        }
        sleep(Duration::from_secs(5)).await;
    }
    let rtt = &stats.rtt_ms;
    let (min, max) = rtt
        .iter()
        .fold((f64::MAX, 0.0_f64), |(lo, hi), &x| (lo.min(x), hi.max(x)));
    say(format!(
        "SUMMARY sessions={} drops={} pings={} pongs={} longest_session_s={:.1} rtt_ms_min_avg_max={}",
        stats.sessions,
        stats.drops,
        stats.pings,
        rtt.len(),
        stats.longest.as_secs_f64(),
        if rtt.is_empty() {
            "none".to_string()
        } else {
            format!(
                "{min:.0}/{:.0}/{max:.0}",
                rtt.iter().sum::<f64>() / rtt.len() as f64
            )
        }
    ));
    std::process::exit(if stats.drops == 0 { 0 } else { 1 });
}
