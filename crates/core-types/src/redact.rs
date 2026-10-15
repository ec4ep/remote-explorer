//! Redacted log boundary (CT8). Keyed hashing is injected by identity-crypto.

use crate::{Classify, ErrorClass};
use std::{borrow::Cow, error::Error, fmt, sync::OnceLock};

/// Explicit access to sensitive bytes, exclusively for the redaction boundary.
/// Implementations must retain exact bytes; owned data is allowed for composite paths.
pub trait Sensitive: Send + Sync {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]>;
}

impl Sensitive for str {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.as_bytes())
    }
}
impl Sensitive for String {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.as_bytes())
    }
}
impl Sensitive for [u8] {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self)
    }
}
impl Sensitive for Vec<u8> {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self)
    }
}
impl<T: Sensitive + ?Sized> Sensitive for &T {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        T::sensitive_bytes(*self)
    }
}

type Hasher = dyn Fn(&[u8]) -> [u8; 4] + Send + Sync;
static HASHER: OnceLock<Box<Hasher>> = OnceLock::new();

/// Reject repeated global initialization without exposing a callback or its key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RedactionInstallError;

impl fmt::Display for RedactionInstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("redaction hasher already installed")
    }
}
impl Error for RedactionInstallError {}
impl Classify for RedactionInstallError {
    fn class(&self) -> ErrorClass {
        ErrorClass::Invariant
    }
    fn code(&self) -> &'static str {
        "core.redaction_already_installed"
    }
}

/// Install a device-local keyed hasher once at startup (CT8, ADR-005).
/// The cryptographic implementation and key provisioning belong to identity-crypto.
/// https://doc.rust-lang.org/1.99.0/std/sync/struct.OnceLock.html#method.set
pub fn install_redaction_hasher(
    hasher: impl Fn(&[u8]) -> [u8; 4] + Send + Sync + 'static,
) -> Result<(), RedactionInstallError> {
    HASHER
        .set(Box::new(hasher))
        .map_err(|_| RedactionInstallError)
}

/// A log value whose Display and Debug never forward to the contained value (CT8).
pub struct Redacted<T: Sensitive> {
    value: T,
}

impl<T: Sensitive> Redacted<T> {
    pub const fn new(value: T) -> Self {
        Self { value }
    }
}

impl<T: Sensitive> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(hasher) = HASHER.get() {
            let [a, b, c, d] = hasher(&self.value.sensitive_bytes());
            write!(f, "«redacted:{a:02x}{b:02x}{c:02x}{d:02x}»")
        } else {
            f.write_str("«redacted»")
        }
    }
}

impl<T: Sensitive> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
