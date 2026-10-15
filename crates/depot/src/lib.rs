//! The depot: object store on the home Windows machine, reached by the other devices through
//! Cloudflare Tunnel and by the local agent over loopback (D42, ADR-009, SPEC-channel CH3–CH4).
//! It stores only ciphertext under opaque names and never arbitrates.
#![forbid(unsafe_code)]

mod store;

pub use store::{LocalDepot, MAX_SESSIONS_PER_DEVICE, SESSION_TTL, Store};
