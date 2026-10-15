//! Profile rules: Microsoft naming/path docs; AOSP FileUtils; linux/limits.h.
use crate::{NameKey, RelPath};
use cpfs_core_types::{Classify, ErrorClass};
use std::{fmt, marker::PhantomData};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetFs {
    Linux,
    Windows,
    Android,
    Strictest,
}
mod sealed {
    pub trait Sealed {}
}
pub trait Profile: sealed::Sealed + Send + Sync + Clone {
    const TARGET: TargetFs;
}
macro_rules! profiles {
    ($($name:ident),*) => { $(
        #[derive(Clone, Debug)] pub struct $name;
        impl sealed::Sealed for $name {}
        impl Profile for $name { const TARGET: TargetFs = TargetFs::$name; }
    )* };
}
profiles!(Linux, Windows, Android, Strictest);

#[derive(Clone, Copy, Debug)]
pub struct RootLength {
    utf8: usize,
    utf16: usize,
}
impl RootLength {
    pub const ZERO: Self = Self::new(0, 0);
    pub const fn new(utf8: usize, utf16: usize) -> Self {
        Self { utf8, utf16 }
    }
    pub fn of(text: &str) -> Self {
        Self::new(text.len(), text.encode_utf16().count())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    ForbiddenCharacter,
    ReservedWindows,
    TrailingDotSpace,
    NameTooLong,
    PathTooLong,
    Ignored,
    EmptyKey,
}
impl Classify for Problem {
    fn class(&self) -> ErrorClass {
        ErrorClass::Rejected
    }
    fn code(&self) -> &'static str {
        match self {
            Self::ForbiddenCharacter => "path.forbidden_character",
            Self::ReservedWindows => "path.windows_device",
            Self::TrailingDotSpace => "path.trailing_dot_space",
            Self::NameTooLong => "path.target_name_too_long",
            Self::PathTooLong => "path.target_path_too_long",
            Self::Ignored => "path.ignored",
            Self::EmptyKey => "path.empty_key",
        }
    }
}
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for Problem {}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Warning {
    LegacyPathLength,
    MayAliasShortName,
}
impl Warning {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::LegacyPathLength => "path.legacy_path_length",
            Self::MayAliasShortName => "path.may_alias_short_name",
        }
    }
}

/// Private constructor prevents bypassing the profile check. Adapters recheck root length.
#[derive(Clone)]
pub struct ValidPath<P: Profile> {
    path: RelPath,
    profile: PhantomData<P>,
}
impl<P: Profile> ValidPath<P> {
    pub fn relative(&self) -> &RelPath {
        &self.path
    }
    pub fn as_str(&self) -> &str {
        self.path.as_str()
    }
}
impl<P: Profile> fmt::Display for ValidPath<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.path.fmt(f)
    }
}
impl<P: Profile> fmt::Debug for ValidPath<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
pub struct Verdict<P: Profile> {
    path: RelPath,
    errors: Vec<Problem>,
    warnings: Vec<Warning>,
    profile: PhantomData<P>,
}
impl<P: Profile> Verdict<P> {
    pub fn errors(&self) -> &[Problem] {
        &self.errors
    }
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }
    pub fn into_valid(self) -> Result<ValidPath<P>, Vec<Problem>> {
        if self.errors.is_empty() {
            Ok(ValidPath {
                path: self.path,
                profile: PhantomData,
            })
        } else {
            Err(self.errors)
        }
    }
}

pub fn validate<P: Profile>(path: RelPath, root: RootLength) -> Verdict<P> {
    let windows = matches!(P::TARGET, TargetFs::Windows | TargetFs::Strictest);
    let bytes = !matches!(P::TARGET, TargetFs::Windows);
    let fat = matches!(P::TARGET, TargetFs::Android | TargetFs::Strictest);
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for name in path.names() {
        let text = name.as_str();
        let key = NameKey::of(name);
        if key.as_str().is_empty() {
            errors.push(Problem::EmptyKey);
        }
        if ignored_key(key.as_str()) {
            errors.push(Problem::Ignored);
        }
        if bytes && text.len() > 255 || windows && text.encode_utf16().count() > 255 {
            errors.push(Problem::NameTooLong);
        }
        if (windows || fat)
            && text
                .chars()
                .any(|c| c <= '\u{1f}' || "<>:\"\\|?*".contains(c) || fat && c == '\u{7f}')
        {
            errors.push(Problem::ForbiddenCharacter);
        }
        if windows {
            if text.ends_with(['.', ' ']) {
                errors.push(Problem::TrailingDotSpace);
            }
            if windows_device(text) {
                errors.push(Problem::ReservedWindows);
            }
            if short_alias(text) {
                warnings.push(Warning::MayAliasShortName);
            }
        }
    }
    let utf8 = root
        .utf8
        .checked_add(usize::from(root.utf8 != 0))
        .and_then(|n| n.checked_add(path.as_str().len()));
    let utf16 = root
        .utf16
        .checked_add(usize::from(root.utf16 != 0))
        .and_then(|n| n.checked_add(path.as_str().encode_utf16().count()));
    if bytes && utf8.is_none_or(|n| n > 4095) || windows && utf16.is_none_or(|n| n > 32000) {
        errors.push(Problem::PathTooLong);
    }
    if windows && utf16.is_some_and(|n| n > 259) {
        warnings.push(Warning::LegacyPathLength);
    }
    Verdict {
        path,
        errors,
        warnings,
        profile: PhantomData,
    }
}

pub(crate) fn ignored_key(key: &str) -> bool {
    matches!(
        key,
        "desktop.ini"
            | "thumbs.db"
            | ".ds_store"
            | ".trash"
            | "$recycle.bin"
            | "system volume information"
    ) || [".cpfs", "~$", ".pending-", ".trashed-", ".trash-"]
        .iter()
        .any(|p| key.starts_with(p))
        || [".crdownload", ".part", ".tmp"]
            .iter()
            .any(|p| key.ends_with(p))
        || key.starts_with(".~lock.") && key.ends_with('#')
}

fn windows_device(text: &str) -> bool {
    let stem = text
        .split('.')
        .next()
        .unwrap_or(text)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}
fn short_alias(text: &str) -> bool {
    let stem = text.split('.').next().unwrap_or(text);
    stem.rsplit_once('~').is_some_and(|(prefix, n)| {
        !prefix.is_empty()
            && prefix.len() <= 6
            && !n.is_empty()
            && n.bytes().all(|b| b.is_ascii_digit())
    })
}
