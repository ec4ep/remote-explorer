//! One versioned canonical namespace across all target filesystems.
use crate::{Name, RelPath};
use cpfs_core_types::{Redacted, Sensitive};
use icu_casemap::CaseMapper;
use icu_normalizer::{ComposingNormalizer, DecomposingNormalizer};
use icu_properties::{CodePointSetData, props::DefaultIgnorableCodePoint};
use std::{borrow::Cow, fmt};

/// Persist alongside every index; upgrading these tables requires a collision migration.
pub const KEY_TABLES_VERSION: &str = "icu4x-2.3.0+nfd-fullfold-di-dotless-nfc-v1";

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct NameKey(String);
impl NameKey {
    pub fn of(name: &Name) -> Self {
        Self(Self::fold(name.as_str()))
    }
    /// Locale-independent Unicode key with conservative, explicitly versioned extra folds.
    pub fn fold(text: &str) -> String {
        let nfd = DecomposingNormalizer::new_nfd().normalize(text);
        let folded = CaseMapper::new().fold_string(&nfd);
        let ignorables = CodePointSetData::new::<DefaultIgnorableCodePoint>();
        let extra: String = folded
            .chars()
            .filter(|c| !ignorables.contains(*c))
            .map(|c| if c == 'ı' { 'i' } else { c })
            .collect();
        ComposingNormalizer::new_nfc()
            .normalize(&extra)
            .into_owned()
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PathKey(String);
impl PathKey {
    pub fn of(path: &RelPath) -> Self {
        Self(
            path.names()
                .map(|n| NameKey::of(n).0)
                .collect::<Vec<_>>()
                .join("/"),
        )
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

macro_rules! redacted_key {
    ($ty:ty) => {
        impl Sensitive for $ty {
            fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
                Cow::Borrowed(self.0.as_bytes())
            }
        }
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                Redacted::new(self).fmt(f)
            }
        }
        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(self, f)
            }
        }
    };
}
redacted_key!(NameKey);
redacted_key!(PathKey);
