//! Errors of the channel to the depot (ADR-009); the runtime decides retries from the class only
//! (ADR-004 §11).
use cpfs_core_types::{Classify, ErrorClass};
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ChannelError {
    /// The signature, clock window or nonce was refused (`401`).
    Unauthorized,
    /// The device is not (or no longer) a member, or the operation is not its to do (`403`).
    Forbidden,
    NotFound,
    /// A create-only name is taken, or was used and deleted (`409`).
    AlreadyExists,
    /// A precondition does not hold: upload offset, digest at commit or delete (`409`).
    Conflict,
    RangeNotSatisfiable,
    /// Too many requests from this device (`429`).
    RateLimited,
    /// The depot refuses writes below its free-space floor (`507`).
    StorageFull,
    /// Object, session or request above the depot's limits (`413`).
    TooLarge,
    /// The depot, the tunnel or the home machine is not reachable right now (`502`, `503`,
    /// `504`, `530`).
    Unavailable,
    BadRequest,
    Server,
    Network,
    Tls,
    ProxyDenied,
    Config,
    Malformed,
    Limit,
    /// Reading the local ciphertext file failed; the transfer resumes later.
    LocalIo,
}

impl Classify for ChannelError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::RateLimited
            | Self::Unavailable
            | Self::Server
            | Self::Network
            | Self::ProxyDenied
            | Self::LocalIo => ErrorClass::Retryable,
            Self::Unauthorized | Self::Forbidden | Self::StorageFull | Self::Tls | Self::Config => {
                ErrorClass::NeedsUser
            }
            Self::NotFound
            | Self::AlreadyExists
            | Self::Conflict
            | Self::RangeNotSatisfiable
            | Self::TooLarge
            | Self::Limit => ErrorClass::Rejected,
            Self::BadRequest | Self::Malformed => ErrorClass::Invariant,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "channel.unauthorized",
            Self::Forbidden => "channel.forbidden",
            Self::NotFound => "channel.not_found",
            Self::AlreadyExists => "channel.already_exists",
            Self::Conflict => "channel.conflict",
            Self::RangeNotSatisfiable => "channel.range_not_satisfiable",
            Self::RateLimited => "channel.rate_limited",
            Self::StorageFull => "channel.storage_full",
            Self::TooLarge => "channel.too_large",
            Self::Unavailable => "channel.unavailable",
            Self::BadRequest => "channel.bad_request",
            Self::Server => "channel.server",
            Self::Network => "channel.network",
            Self::Tls => "channel.tls",
            Self::ProxyDenied => "channel.proxy_denied",
            Self::Config => "channel.config",
            Self::Malformed => "channel.malformed",
            Self::Limit => "channel.limit",
            Self::LocalIo => "channel.local_io",
        }
    }
}

impl fmt::Display for ChannelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for ChannelError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_unique_and_classified() {
        use ChannelError::*;
        let all = [
            Unauthorized,
            Forbidden,
            NotFound,
            AlreadyExists,
            Conflict,
            RangeNotSatisfiable,
            RateLimited,
            StorageFull,
            TooLarge,
            Unavailable,
            BadRequest,
            Server,
            Network,
            Tls,
            ProxyDenied,
            Config,
            Malformed,
            Limit,
            LocalIo,
        ];
        let codes: std::collections::BTreeSet<_> = all.iter().map(|e| e.code()).collect();
        assert_eq!(codes.len(), all.len());
        assert!(all.iter().all(|e| e.to_string().starts_with("channel.")));
        assert_eq!(Unavailable.class(), ErrorClass::Retryable);
        assert_eq!(Forbidden.class(), ErrorClass::NeedsUser);
        assert_eq!(AlreadyExists.class(), ErrorClass::Rejected);
        assert_eq!(Malformed.class(), ErrorClass::Invariant);
    }
}
