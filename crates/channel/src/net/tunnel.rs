//! The only place that opens sockets (CONSTRAINTS §3.1, D17, D27): TCP to the configured
//! proxy, `CONNECT host:port`, then TLS with verified certificates.
use crate::ChannelError;
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Squid answers CONNECT with a status line and a few headers; anything larger is not a proxy.
const MAX_PROXY_RESPONSE: usize = 8 * 1024;

fn dns_name(s: &str) -> bool {
    // A numeric last label would make this an IPv4 literal (RFC 1123 §2.1).
    let numeric_tld = s
        .rsplit('.')
        .next()
        .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()));
    !numeric_tld
        && !s.is_empty()
        && s.len() <= 253
        && s.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// A lowercase DNS name; IP literals and anything needing escaping are refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Host(String);

impl Host {
    pub fn parse(s: &str) -> Result<Self, ChannelError> {
        if dns_name(s) {
            Ok(Self(s.to_owned()))
        } else {
            Err(ChannelError::Config)
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `http://host:port` from the config file; never read from the environment (D17).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProxyAddr {
    host: Host,
    port: u16,
}

impl ProxyAddr {
    pub fn parse(s: &str) -> Result<Self, ChannelError> {
        let rest = s.strip_prefix("http://").ok_or(ChannelError::Config)?;
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        let (host, port) = rest.rsplit_once(':').ok_or(ChannelError::Config)?;
        let port: u16 = port.parse().map_err(|_| ChannelError::Config)?;
        if port == 0 || port.to_string().len() != rest.len() - host.len() - 1 {
            return Err(ChannelError::Config);
        }
        Ok(Self {
            host: Host::parse(host)?,
            port,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetProfile {
    /// The Ubuntu machine: always behind the company proxy, so a proxy is mandatory (D17).
    CompanyProxy,
    /// Windows and Android at home: a proxy is optional.
    Open,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetConfig {
    profile: NetProfile,
    proxy: Option<ProxyAddr>,
}

impl NetConfig {
    /// A company profile without a proxy is refused before any socket exists (SPEC §6.4 case 4).
    pub fn new(profile: NetProfile, proxy: Option<ProxyAddr>) -> Result<Self, ChannelError> {
        if profile == NetProfile::CompanyProxy && proxy.is_none() {
            return Err(ChannelError::Config);
        }
        Ok(Self { profile, proxy })
    }
    pub fn profile(&self) -> NetProfile {
        self.profile
    }
}

/// Certificate roots. Production always uses the Mozilla set from `webpki-roots`.
#[derive(Clone)]
pub struct TlsRoots(Arc<ClientConfig>);

impl TlsRoots {
    pub fn webpki() -> Result<Self, ChannelError> {
        Self::from_store(RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        })
    }

    /// Only a test CA generated at run time; no key material lives in the repository.
    #[cfg(any(test, feature = "testing"))]
    pub fn only_test_ca(ca_der: Vec<u8>) -> Result<Self, ChannelError> {
        let mut store = RootCertStore::empty();
        store.add(ca_der.into()).map_err(|_| ChannelError::Config)?;
        Self::from_store(store)
    }

    fn from_store(store: RootCertStore) -> Result<Self, ChannelError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| ChannelError::Config)?
            .with_root_certificates(store)
            .with_no_client_auth();
        Ok(Self(Arc::new(config)))
    }
}

/// Certificate problems need the owner; everything else on the wire is transient.
fn tls_error(error: io::Error) -> ChannelError {
    match error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        Some(
            rustls::Error::InvalidCertificate(_)
            | rustls::Error::NoCertificatesPresented
            | rustls::Error::UnsupportedNameType
            | rustls::Error::PeerIncompatible(_),
        ) => ChannelError::Tls,
        _ => ChannelError::Network,
    }
}

async fn bounded<T>(
    limit: Duration,
    step: impl Future<Output = Result<T, ChannelError>>,
) -> Result<T, ChannelError> {
    timeout(limit, step)
        .await
        .map_err(|_| ChannelError::Network)?
}

#[derive(Clone)]
enum Route {
    /// Verified TLS to a public host, through the proxy when one is configured.
    Remote {
        config: NetConfig,
        tls: TlsConnector,
    },
    /// Plain HTTP to the depot on this machine (the Windows agent, D42); never leaves loopback.
    Loopback { port: u16 },
}

#[derive(Clone)]
pub struct Connector(Route);

/// A connection: TLS to a public host, or plain TCP on loopback.
pub enum Tunnel {
    Tls(Box<TlsStream<TcpStream>>),
    Loopback(TcpStream),
}

impl AsyncRead for Tunnel {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
            Self::Loopback(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Tunnel {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
            Self::Loopback(s) => Pin::new(s).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
            Self::Loopback(s) => Pin::new(s).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
            Self::Loopback(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

impl Connector {
    pub fn new(config: NetConfig, roots: &TlsRoots) -> Self {
        Self(Route::Remote {
            config,
            tls: TlsConnector::from(roots.0.clone()),
        })
    }

    /// The local depot on `127.0.0.1:port`. Refused on the company profile: the Ubuntu machine
    /// reaches the depot only through its proxy (D17, D42).
    pub fn loopback(config: &NetConfig, port: u16) -> Result<Self, ChannelError> {
        if config.profile() == NetProfile::CompanyProxy || port == 0 {
            return Err(ChannelError::Config);
        }
        Ok(Self(Route::Loopback { port }))
    }

    /// The product's only TCP connect; with a proxy configured, the target is the proxy.
    #[allow(clippy::disallowed_methods, reason = "socket boundary (D17)")]
    async fn tcp(host: &Host, port: u16) -> Result<TcpStream, ChannelError> {
        let stream = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|_| ChannelError::Network)?;
        stream
            .set_nodelay(true)
            .map_err(|_| ChannelError::Network)?;
        Ok(stream)
    }

    /// The loopback connect of the Windows agent to its own depot.
    #[allow(clippy::disallowed_methods, reason = "loopback only (D42)")]
    async fn local(port: u16) -> Result<TcpStream, ChannelError> {
        let stream = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .await
            .map_err(|_| ChannelError::Unavailable)?;
        stream
            .set_nodelay(true)
            .map_err(|_| ChannelError::Network)?;
        Ok(stream)
    }

    /// A verified TLS stream to `host:port` (through the proxy when one is configured), or the
    /// local depot for a loopback connector.
    pub async fn connect(&self, host: &Host, port: u16) -> Result<Tunnel, ChannelError> {
        let (config, tls) = match &self.0 {
            Route::Loopback { port } => {
                return bounded(CONNECT_TIMEOUT, Self::local(*port))
                    .await
                    .map(Tunnel::Loopback);
            }
            Route::Remote { config, tls } => (config, tls),
        };
        let tcp = match &config.proxy {
            Some(proxy) => {
                let mut stream =
                    bounded(CONNECT_TIMEOUT, Self::tcp(&proxy.host, proxy.port)).await?;
                bounded(HANDSHAKE_TIMEOUT, proxy_connect(&mut stream, host, port)).await?;
                stream
            }
            None => bounded(CONNECT_TIMEOUT, Self::tcp(host, port)).await?,
        };
        let name =
            ServerName::try_from(host.as_str().to_owned()).map_err(|_| ChannelError::Config)?;
        bounded(HANDSHAKE_TIMEOUT, async {
            tls.connect(name, tcp).await.map_err(tls_error)
        })
        .await
        .map(|s| Tunnel::Tls(Box::new(s)))
    }
}

/// RFC 9110 §9.3.6. The response is read byte by byte so no TLS bytes are consumed.
async fn proxy_connect(stream: &mut TcpStream, host: &Host, port: u16) -> Result<(), ChannelError> {
    let target = format!("{}:{port}", host.as_str());
    let request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| ChannelError::Network)?;
    let mut head = Vec::with_capacity(256);
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_PROXY_RESPONSE {
            return Err(ChannelError::Network);
        }
        head.push(stream.read_u8().await.map_err(|_| ChannelError::Network)?);
    }
    let status = head
        .strip_prefix(b"HTTP/1.")
        .filter(|rest| matches!(rest.get(..2), Some(b"0 " | b"1 ")))
        .and_then(|rest| rest.get(2..5))
        .and_then(|code| std::str::from_utf8(code).ok())
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or(ChannelError::Network)?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(ChannelError::ProxyDenied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_proxy_addresses_are_strict() {
        assert!(Host::parse("depot.example.org").is_ok());
        for bad in [
            "",
            "DEPOT.Example.org",
            "a..b",
            "-a.com",
            "a-.com",
            "1.2.3.4:80",
            "10.0.0.1",
            "a b",
            "ạ.vn",
        ] {
            assert_eq!(Host::parse(bad), Err(ChannelError::Config), "{bad}");
        }
        let proxy = ProxyAddr::parse("http://proxy.hcm.fpt.vn:80").unwrap();
        assert_eq!((proxy.host.as_str(), proxy.port), ("proxy.hcm.fpt.vn", 80));
        assert!(ProxyAddr::parse("http://proxy.example:3128/").is_ok());
        for bad in [
            "proxy.example:80",
            "https://proxy.example:443",
            "http://proxy.example",
            "http://proxy.example:0",
            "http://proxy.example:+80",
            "http://proxy.example:080",
            "http://proxy.example:65536",
            "http://user:pw@proxy.example:80",
            "socks5://proxy.example:1080",
        ] {
            assert_eq!(ProxyAddr::parse(bad), Err(ChannelError::Config), "{bad}");
        }
    }

    #[test]
    fn company_profile_requires_a_proxy() {
        assert_eq!(
            NetConfig::new(NetProfile::CompanyProxy, None),
            Err(ChannelError::Config)
        );
        let proxy = ProxyAddr::parse("http://proxy.example:80").unwrap();
        let config = NetConfig::new(NetProfile::CompanyProxy, Some(proxy)).unwrap();
        assert_eq!(config.profile(), NetProfile::CompanyProxy);
        assert!(NetConfig::new(NetProfile::Open, None).is_ok());
        assert!(TlsRoots::webpki().is_ok());
        assert_eq!(
            TlsRoots::only_test_ca(vec![1, 2, 3]).err(),
            Some(ChannelError::Config)
        );
    }

    #[test]
    fn only_certificate_failures_need_the_owner() {
        let cert = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        assert_eq!(tls_error(cert), ChannelError::Tls);
        let alert = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::AlertReceived(rustls::AlertDescription::InternalError),
        );
        assert_eq!(tls_error(alert), ChannelError::Network);
        assert_eq!(
            tls_error(io::ErrorKind::ConnectionReset.into()),
            ChannelError::Network
        );
    }
}
