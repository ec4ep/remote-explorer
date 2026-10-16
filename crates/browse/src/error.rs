use cpfs_channel::ChannelError;
use cpfs_core_types::{Classify, ErrorClass};
use cpfs_identity_crypto::CryptoError;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowseError {
    Crypto(CryptoError),
    /// A depot name could not be built (an ID that does not fit the name rules).
    Channel(ChannelError),
    /// A body that does not decode: truncated, trailing bytes, unknown tag, bad text.
    Malformed,
    /// A value above its limit, refused before anything is sent or allocated.
    Limit,
    /// The object is not what its name says: author, recipient, operation or kind.
    Mismatch,
    /// The object claims a fleet epoch whose key this device does not hold (yet).
    MissingKey,
    /// The object claims a trust list newer than this device has applied: follow it first.
    TrustBehind,
}

impl From<CryptoError> for BrowseError {
    fn from(e: CryptoError) -> Self {
        Self::Crypto(e)
    }
}

impl From<ChannelError> for BrowseError {
    fn from(e: ChannelError) -> Self {
        Self::Channel(e)
    }
}

impl Classify for BrowseError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Crypto(e) => e.class(),
            Self::Channel(e) => e.class(),
            Self::MissingKey | Self::TrustBehind => ErrorClass::Retryable,
            Self::Malformed | Self::Limit | Self::Mismatch => ErrorClass::Rejected,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Crypto(e) => e.code(),
            Self::Channel(e) => e.code(),
            Self::Malformed => "browse.malformed",
            Self::Limit => "browse.limit",
            Self::Mismatch => "browse.mismatch",
            Self::MissingKey => "browse.missing_key",
            Self::TrustBehind => "browse.trust_behind",
        }
    }
}

impl fmt::Display for BrowseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for BrowseError {}
