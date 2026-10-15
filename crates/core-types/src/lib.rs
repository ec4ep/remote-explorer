//! Shared contracts for devices, time, errors and redacted logging.
//! This crate has no runtime dependencies or filesystem/network operations.
#![forbid(unsafe_code)]

mod device;
mod error;
#[cfg(any(test, feature = "testing"))]
mod fake_clock;
mod ids;
mod redact;
mod time;

pub use device::DeviceKind;
pub use error::{Classify, ErrorClass};
#[cfg(any(test, feature = "testing"))]
pub use fake_clock::FakeClock;
pub use ids::{CorrelationId, DeviceId, IdParseError, SyncItemId};
pub use redact::{Redacted, RedactionInstallError, Sensitive, install_redaction_hasher};
pub use time::{CivilDateTime, Clock, MonoTime, PeerWallTime, SystemClock, TimeError, WallTime};
