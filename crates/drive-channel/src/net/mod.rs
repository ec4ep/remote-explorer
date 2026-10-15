//! Network boundary of the whole product: explicit proxy, CONNECT, verified TLS (DC4).
mod http;
mod tunnel;

pub use http::{HttpClient, HttpRequest, HttpResponse, HttpTransport, MAX_CONNECTION_AGE, Method};
pub use tunnel::{Connector, Host, NetConfig, NetProfile, ProxyAddr, TlsRoots, Tunnel};
