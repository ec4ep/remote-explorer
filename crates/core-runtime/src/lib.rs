//! Coordination loops (CAPABILITY-MAP `core-runtime`, SPEC-core-runtime): the hub takes members'
//! batches from the depot, arbitrates them and publishes the log; a member reads the log and
//! sends its outbox. Every step commits to the index before the next one depends on it, so a
//! crash at any point resumes without losing or repeating an effect.
#![forbid(unsafe_code)]

mod error;
mod fleet;
mod hub;
mod link;

pub use error::RuntimeError;
pub use fleet::Fleet;
pub use hub::{Hub, HubRound, SEGMENT_EVENTS};
pub use link::{BATCH_POS, BATCH_PROPOSALS, Link, Pulled, SEG_NAME, SEG_PREV, SENT};
