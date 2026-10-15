use crate::{IdParseError, TimeError};

/// Runtime action for an error (CT7); never infer retry behavior from text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ErrorClass {
    Retryable,
    NeedsUser,
    Rejected,
    Invariant,
}

/// Stable machine-readable errors shared by runtime and UI (CT7).
pub trait Classify: Send + Sync {
    fn class(&self) -> ErrorClass;
    fn code(&self) -> &'static str;
}

impl Classify for IdParseError {
    fn class(&self) -> ErrorClass {
        ErrorClass::Rejected
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Length => "core.id_length",
            Self::Character => "core.id_character",
            Self::NonCanonical => "core.id_noncanonical",
        }
    }
}

impl Classify for TimeError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::OffsetOutOfRange => ErrorClass::NeedsUser,
            Self::CivilOutOfRange => ErrorClass::Rejected,
            Self::Overflow => ErrorClass::Invariant,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::OffsetOutOfRange => "core.time_offset",
            Self::CivilOutOfRange => "core.civil_range",
            Self::Overflow => "core.time_overflow",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IdParseError, TimeError};
    use std::collections::HashSet;

    #[test]
    fn classes_and_codes_are_stable_unique_and_well_formed() {
        let errors: [(&dyn Classify, ErrorClass, &str); 6] = [
            (
                &IdParseError::Length,
                ErrorClass::Rejected,
                "core.id_length",
            ),
            (
                &IdParseError::Character,
                ErrorClass::Rejected,
                "core.id_character",
            ),
            (
                &IdParseError::NonCanonical,
                ErrorClass::Rejected,
                "core.id_noncanonical",
            ),
            (
                &TimeError::OffsetOutOfRange,
                ErrorClass::NeedsUser,
                "core.time_offset",
            ),
            (
                &TimeError::CivilOutOfRange,
                ErrorClass::Rejected,
                "core.civil_range",
            ),
            (
                &TimeError::Overflow,
                ErrorClass::Invariant,
                "core.time_overflow",
            ),
        ];
        let mut codes = HashSet::new();
        for (error, class, code) in errors {
            assert_eq!(error.class(), class);
            assert_eq!(error.code(), code);
            assert!(codes.insert(code), "duplicate code");
            let parts: Vec<_> = code.split('.').collect();
            assert_eq!(parts.len(), 2);
            for part in parts {
                assert!(part.as_bytes()[0].is_ascii_lowercase());
                assert!(part.bytes().all(|byte| byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || byte == b'_'));
            }
        }
        assert_eq!(
            TimeError::OffsetOutOfRange.to_string(),
            "timezone offset out of range"
        );
        assert_eq!(
            TimeError::CivilOutOfRange.to_string(),
            "civil date out of range"
        );
        assert_eq!(TimeError::Overflow.to_string(), "time overflow");
    }
}
