use cpfs_channel::ChannelError;
use cpfs_core_types::{Classify, ErrorClass};
use cpfs_identity_crypto::CryptoError;
use cpfs_index::ModelError;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferError {
    Channel(ChannelError),
    Crypto(CryptoError),
    Model(ModelError),
    /// The object claims an epoch whose key this device does not hold (yet).
    MissingKey,
    /// The object claims a trust list newer than this device has applied: fetch it first.
    TrustBehind,
    /// The object is not what its name, size or digest says it is.
    Mismatch,
    /// Reading or writing the caller's local stream failed; the transfer resumes later.
    LocalIo,
}

impl From<ChannelError> for TransferError {
    fn from(e: ChannelError) -> Self {
        Self::Channel(e)
    }
}

impl From<CryptoError> for TransferError {
    fn from(e: CryptoError) -> Self {
        Self::Crypto(e)
    }
}

impl From<ModelError> for TransferError {
    fn from(e: ModelError) -> Self {
        Self::Model(e)
    }
}

impl Classify for TransferError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Channel(e) => e.class(),
            Self::Crypto(e) => e.class(),
            Self::Model(e) => e.class(),
            Self::MissingKey | Self::TrustBehind | Self::LocalIo => ErrorClass::Retryable,
            Self::Mismatch => ErrorClass::Rejected,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Channel(e) => e.code(),
            Self::Crypto(e) => e.code(),
            Self::Model(e) => e.code(),
            Self::MissingKey => "transfer.missing_key",
            Self::TrustBehind => "transfer.trust_behind",
            Self::Mismatch => "transfer.mismatch",
            Self::LocalIo => "transfer.local_io",
        }
    }
}

impl fmt::Display for TransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for TransferError {}
