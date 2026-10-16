use crate::DiskError;
use cpfs_browse::BrowseError;
use cpfs_channel::ChannelError;
use cpfs_core_types::{Classify, ErrorClass};
use cpfs_identity_crypto::CryptoError;
use cpfs_index::{ModelError, StoreError};
use cpfs_sync_engine::EngineError;
use cpfs_transfer::TransferError;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeError {
    Transfer(TransferError),
    Store(StoreError),
    Engine(EngineError),
    Model(ModelError),
    Disk(DiskError),
    /// A remote operation, its answer or a summary that does not open (ADR-010).
    Browse(BrowseError),
    /// The depot holds a segment that does not continue the log this device has: dropped,
    /// replaced, or a second hub wrote the same range (PROTOCOL §6, `chain.fork`).
    Fork,
    /// The next segment is not on the depot yet, though a later one is.
    Gap,
    /// This device holds no key for the epoch it must seal with.
    MissingKey,
    Clock,
    Random,
    /// Only the trust root may do this (admit a device).
    NotRoot,
    /// No fresh trust head for 72 hours: a revocation may be withheld, so the item stops until
    /// the root is heard from again (ADR-005 §2, Q5).
    TrustStale,
}

impl From<TransferError> for RuntimeError {
    fn from(e: TransferError) -> Self {
        Self::Transfer(e)
    }
}

impl From<ChannelError> for RuntimeError {
    fn from(e: ChannelError) -> Self {
        Self::Transfer(TransferError::Channel(e))
    }
}

impl From<CryptoError> for RuntimeError {
    fn from(e: CryptoError) -> Self {
        Self::Transfer(TransferError::Crypto(e))
    }
}

impl From<BrowseError> for RuntimeError {
    fn from(e: BrowseError) -> Self {
        Self::Browse(e)
    }
}

impl From<StoreError> for RuntimeError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl From<EngineError> for RuntimeError {
    fn from(e: EngineError) -> Self {
        Self::Engine(e)
    }
}

impl From<ModelError> for RuntimeError {
    fn from(e: ModelError) -> Self {
        Self::Model(e)
    }
}

impl Classify for RuntimeError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Transfer(e) => e.class(),
            Self::Store(e) => e.class(),
            Self::Engine(e) => e.class(),
            Self::Model(e) => e.class(),
            Self::Disk(e) => e.class(),
            Self::Browse(e) => e.class(),
            Self::Gap | Self::Random => ErrorClass::Retryable,
            Self::Fork | Self::MissingKey | Self::Clock | Self::NotRoot | Self::TrustStale => {
                ErrorClass::NeedsUser
            }
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Transfer(e) => e.code(),
            Self::Store(e) => e.code(),
            Self::Engine(e) => e.code(),
            Self::Model(e) => e.code(),
            Self::Disk(e) => e.code(),
            Self::Browse(e) => e.code(),
            Self::Fork => "runtime.fork",
            Self::Gap => "runtime.gap",
            Self::MissingKey => "runtime.missing_key",
            Self::Clock => "runtime.clock",
            Self::Random => "runtime.random",
            Self::NotRoot => "runtime.not_root",
            Self::TrustStale => "runtime.trust_stale",
        }
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RuntimeError {}
