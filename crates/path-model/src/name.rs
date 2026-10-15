//! Original Unicode spelling is retained; validation never silently renames.

use cpfs_core_types::{Classify, ErrorClass, Redacted, Sensitive};
use std::{borrow::Cow, error::Error, ffi::OsStr, fmt};

/// Untrusted path syntax failure (PM1–PM2); never includes the rejected input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParseError {
    Empty,
    Dot,
    Separator,
    Nul,
    ComponentTooLong,
    TooManyComponents,
    PathTooLong,
    NotUnicode,
    Reserved,
}

impl Classify for ParseError {
    fn class(&self) -> ErrorClass {
        ErrorClass::Rejected
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Empty => "path.empty_name",
            Self::Dot => "path.dot_segment",
            Self::Separator => "path.separator",
            Self::Nul => "path.nul",
            Self::ComponentTooLong => "path.component_too_long",
            Self::TooManyComponents => "path.too_many_components",
            Self::PathTooLong => "path.path_too_long",
            Self::NotUnicode => "path.not_unicode",
            Self::Reserved => "path.reserved_app_name",
        }
    }
}
impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl Error for ParseError {}

/// One validated Unicode component (PM1), retaining the exact original spelling.
/// A Name is syntax only; it still requires target-profile validation before IO.
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct Name(String);

impl Name {
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        if text.is_empty() {
            return Err(ParseError::Empty);
        }
        if text == "." || text == ".." {
            return Err(ParseError::Dot);
        }
        if text.len() > 1024 {
            return Err(ParseError::ComponentTooLong);
        }
        if text.contains('/') {
            return Err(ParseError::Separator);
        }
        if text.contains('\0') {
            return Err(ParseError::Nul);
        }
        Ok(Self(text.to_owned()))
    }

    pub fn from_os(name: &OsStr) -> Result<Self, ParseError> {
        Self::parse(name.to_str().ok_or(ParseError::NotUnicode)?)
    }

    /// Explicit access for UI or encoding; Display and Debug remain redacted.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Sensitive for Name {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.0.as_bytes())
    }
}
impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Redacted::new(self).fmt(f)
    }
}
impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Bounded, slash-separated relative path (PM2). Never joins directly to an OS root.
/// Display is redacted; use as_str explicitly for encoding or UI.
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct RelPath {
    names: Vec<Name>,
    wire: String,
}

impl RelPath {
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        if text.len() > 32768 {
            return Err(ParseError::PathTooLong);
        }
        if text.starts_with('/') {
            return Err(ParseError::Separator);
        }
        Self::build(text.split('/').map(Name::parse))
    }

    pub fn from_names(names: impl IntoIterator<Item = Name>) -> Result<Self, ParseError> {
        Self::build(names.into_iter().map(Ok))
    }

    fn build(input: impl Iterator<Item = Result<Name, ParseError>>) -> Result<Self, ParseError> {
        let mut names = Vec::new();
        let mut wire = String::new();
        for name in input {
            if names.len() == 256 {
                return Err(ParseError::TooManyComponents);
            }
            let name = name?;
            let key = crate::NameKey::of(&name);
            if matches!(key.as_str(), "." | "..") {
                return Err(ParseError::Dot);
            }
            if key.as_str().starts_with(".cpfs") {
                return Err(ParseError::Reserved);
            }
            let separator = usize::from(!names.is_empty());
            if wire.len() + separator + name.as_str().len() > 32768 {
                return Err(ParseError::PathTooLong);
            }
            if separator == 1 {
                wire.push('/');
            }
            wire.push_str(name.as_str());
            names.push(name);
        }
        if names.is_empty() {
            return Err(ParseError::Empty);
        }
        Ok(Self { names, wire })
    }

    pub fn as_str(&self) -> &str {
        &self.wire
    }
    pub fn names(&self) -> impl ExactSizeIterator<Item = &Name> {
        self.names.iter()
    }
    /// Constructors guarantee a nonempty component list.
    pub fn file_name(&self) -> &Name {
        &self.names[self.names.len() - 1]
    }
    pub fn parent(&self) -> Option<Self> {
        Self::from_names(self.names[..self.names.len() - 1].iter().cloned()).ok()
    }
    pub fn join(&self, name: Name) -> Result<Self, ParseError> {
        Self::from_names(self.names.iter().cloned().chain(std::iter::once(name)))
    }
}

impl Sensitive for RelPath {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Borrowed(self.wire.as_bytes())
    }
}
impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Redacted::new(self).fmt(f)
    }
}
impl fmt::Debug for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
