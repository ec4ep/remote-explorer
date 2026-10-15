//! The depot: object store on the home Windows machine, reached by the other devices through
//! Cloudflare Tunnel and by the local agent over loopback (D42, ADR-009, SPEC-channel CH3–CH4).
//! It stores only ciphertext under opaque names and never arbitrates.
#![forbid(unsafe_code)]

mod config;
mod gate;
mod key;
#[cfg(any(test, feature = "testing"))]
mod local;
mod server;
mod store;

pub use config::{Config, parse_config};
pub use gate::{
    DEVICE_PREFIX, Gate, HUB_PREFIX, JOIN_PREFIX, Limits, MAX_TICKET_LIFETIME,
    MAX_TICKETS_PER_MEMBER, Request, TICKET_LEN, TRUST_PREFIX,
};
pub use key::{KEY_FILE, load_or_create_key};
#[cfg(any(test, feature = "testing"))]
pub use local::LocalDepot;
pub use server::{Depot, LogLine, Logger, MAX_CONNECTIONS, MAX_INFLIGHT_BYTES, serve};
pub use store::{
    FEED_COST, MAX_SESSIONS_PER_DEVICE, OBJECT_COST, ROW_COST, SESSION_TTL, Store, TOMBSTONE_COST,
};
