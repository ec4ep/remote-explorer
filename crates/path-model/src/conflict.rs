use crate::{Name, NameKey, Problem, RelPath, RootLength, Strictest, validate};
use cpfs_core_types::{CivilDateTime, Classify, DeviceKind, ErrorClass};
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConflictError {
    InvalidName,
    Budget,
    Exhausted,
}
impl Classify for ConflictError {
    fn class(&self) -> ErrorClass {
        if *self == Self::Exhausted {
            ErrorClass::NeedsUser
        } else {
            ErrorClass::Rejected
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::InvalidName => "path.conflict_invalid_name",
            Self::Budget => "path.conflict_budget",
            Self::Exhausted => "path.conflict_exhausted",
        }
    }
}
impl fmt::Display for ConflictError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for ConflictError {}

fn split_extension(text: &str) -> (&str, &str) {
    match text.rfind('.') {
        Some(pos) if pos != 0 => (&text[..pos], &text[pos..]),
        _ => (text, ""),
    }
}
fn prefix(text: &str, bytes: usize, units: usize) -> &str {
    let mut end = 0;
    let mut utf16 = 0;
    for (i, c) in text.char_indices() {
        utf16 += c.len_utf16();
        if i + c.len_utf8() > bytes || utf16 > units {
            break;
        }
        end = i + c.len_utf8();
    }
    &text[..end]
}
pub fn truncate_name(
    name: &Name,
    max_utf8: usize,
    max_utf16: usize,
) -> Result<Name, ConflictError> {
    let (stem, mut ext) = split_extension(name.as_str());
    if ext.len() > max_utf8 || ext.encode_utf16().count() > max_utf16 {
        ext = "";
    }
    let cut = prefix(
        stem,
        max_utf8.saturating_sub(ext.len()),
        max_utf16.saturating_sub(ext.encode_utf16().count()),
    );
    Name::parse(&format!("{cut}{ext}")).map_err(|_| ConflictError::Budget)
}

/// Bounded even when every candidate is taken; never falls back to overwriting.
pub fn conflict_name(
    name: &Name,
    device: DeviceKind,
    time: CivilDateTime,
    mut is_taken: impl FnMut(&NameKey) -> bool,
) -> Result<Name, ConflictError> {
    let path = RelPath::from_names([name.clone()]).map_err(|_| ConflictError::InvalidName)?;
    if validate::<Strictest>(path, RootLength::ZERO)
        .errors()
        .iter()
        .any(|e| *e != Problem::NameTooLong)
    {
        return Err(ConflictError::InvalidName);
    }
    let (stem, extension) = split_extension(name.as_str());
    let original_key = NameKey::of(name);
    let (y, m, d, h, min, s) = time.parts();
    let fixed = format!(
        ".conflict-{}-{y:04}{m:02}{d:02}-{h:02}{min:02}{s:02}",
        device.label()
    );
    for attempt in 1..=10000 {
        let suffix = if attempt == 1 {
            fixed.clone()
        } else {
            format!("{fixed}-{attempt}")
        };
        let mut ext = extension;
        if suffix.len() + ext.len() > 255
            || suffix.encode_utf16().count() + ext.encode_utf16().count() > 255
        {
            ext = "";
        }
        let cut = prefix(
            stem,
            255 - suffix.len() - ext.len(),
            255 - suffix.encode_utf16().count() - ext.encode_utf16().count(),
        );
        let mut candidate =
            Name::parse(&format!("{cut}{suffix}{ext}")).map_err(|_| ConflictError::Budget)?;
        let path =
            RelPath::from_names([candidate.clone()]).map_err(|_| ConflictError::InvalidName)?;
        if validate::<Strictest>(path, RootLength::ZERO)
            .errors()
            .contains(&Problem::ReservedWindows)
        {
            let cut = prefix(
                stem,
                (255 - suffix.len() - ext.len()).saturating_sub(1),
                (255 - suffix.encode_utf16().count() - ext.encode_utf16().count())
                    .saturating_sub(1),
            );
            candidate =
                Name::parse(&format!("_{cut}{suffix}{ext}")).map_err(|_| ConflictError::Budget)?;
        }
        let path =
            RelPath::from_names([candidate.clone()]).map_err(|_| ConflictError::InvalidName)?;
        let key = NameKey::of(&candidate);
        if validate::<Strictest>(path, RootLength::ZERO)
            .errors()
            .is_empty()
            && key != original_key
            && !is_taken(&key)
        {
            return Ok(candidate);
        }
    }
    Err(ConflictError::Exhausted)
}
