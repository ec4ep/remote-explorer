//! Fallible identity and authenticated encryption boundary; private keys never format.
#![forbid(unsafe_code)]
mod identity;
use cpfs_core_types::{Classify, ErrorClass};
pub use identity::{Identity, PublicIdentity};
mod admission;
mod trust;
#[cfg(feature = "testing")]
pub use trust::sign_raw_trust_list;
pub use trust::{Member, MemberStatus, TrustFloor, TrustState, sign_trust_head, sign_trust_list};
mod context;
mod envelope;
mod pairing;
mod stream;
pub use admission::{Admission, InviteSession, verify_admission};
pub use pairing::{
    PairCode, TrustedBootstrap, VerifiedJoin, create_invitation, create_join, verify_invitation,
    verify_join,
};
mod mac;
pub use mac::hmac_sha256;
mod wrap;
pub use stream::{
    BLOB_CLAIM_LEN, BlobDigest, CHUNK_SIZE, MAX_PLAINTEXT, claimed_blob_domain, decrypt_blob,
    encrypt_blob,
};
pub use wrap::{unwrap_key, wrap_key};
mod wire;
pub use context::{Domain, EpochKey, Scope};
pub use envelope::{ObjectKind, VerifiedEnvelope, claimed_domain, seal_object, verify_object};
use sha2::{Digest, Sha256};
use std::fmt;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CryptoError {
    Random,
    Key,
    Signature,
    Malformed,
    Domain,
    Authentication,
    Limit,
    Replay,
    Stale,
    Expired,
    Io,
}
impl Classify for CryptoError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Random | Self::Stale => ErrorClass::NeedsUser,
            Self::Io => ErrorClass::Retryable,
            _ => ErrorClass::Rejected,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Random => "crypto.random",
            Self::Key => "crypto.key",
            Self::Signature => "crypto.signature",
            Self::Malformed => "crypto.malformed",
            Self::Domain => "crypto.domain",
            Self::Authentication => "crypto.authentication",
            Self::Limit => "crypto.limit",
            Self::Replay => "crypto.replay",
            Self::Stale => "crypto.stale",
            Self::Expired => "crypto.expired",
            Self::Io => "crypto.io",
        }
    }
}
impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for CryptoError {}
pub fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
pub(crate) fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, CryptoError> {
    let mut bytes = Zeroizing::new([0; N]);
    getrandom::fill(&mut *bytes).map_err(|_| CryptoError::Random)?;
    Ok(bytes)
}
