//! The depot: object store on the home Windows machine, reached by the other devices through
//! Cloudflare Tunnel and by the local agent over loopback (D42, ADR-009, SPEC-channel CH3–CH4).
//! It stores only ciphertext under opaque names and never arbitrates.
#![forbid(unsafe_code)]

mod config;
mod gate;
mod server;
mod store;

pub use config::{Config, parse_config};
pub use gate::{Gate, JOIN_PREFIX, Limits, TICKET_LEN, TRUST_PREFIX};
pub use server::{Depot, serve};
pub use store::{LocalDepot, MAX_SESSIONS_PER_DEVICE, SESSION_TTL, Store};
