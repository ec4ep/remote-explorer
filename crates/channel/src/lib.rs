//! The channel to the depot on the home Windows machine (D42, ADR-009): the only network
//! boundary of the product. Everything that crosses it is already encrypted; names are opaque.
#![forbid(unsafe_code)]

mod error;
mod net;
mod pace;
pub mod proto;

pub use error::ChannelError;
pub use net::{
    Connector, Host, HttpClient, HttpRequest, HttpResponse, HttpTransport, MAX_CONNECTION_AGE,
    Method, NetConfig, NetProfile, ProxyAddr, TlsRoots, Tunnel,
};
pub use pace::{CHUNK_GRANULARITY, ChunkSizer, MAX_BACKOFF, MAX_CHUNK, MIN_CHUNK, backoff};
