#![cfg(test)]

use cpfs_core_types::{Classify, ErrorClass};
use cpfs_path_model::{Name, ParseError, RelPath};
use proptest::prelude::*;
use std::ffi::OsStr;

#[test]
fn name_validation_is_bounded_and_preserves_original_spelling() {
    for (text, error) in [
        ("", ParseError::Empty),
        (".", ParseError::Dot),
        ("..", ParseError::Dot),
        ("a/b", ParseError::Separator),
        ("a\0b", ParseError::Nul),
    ] {
        assert_eq!(Name::parse(text), Err(error));
        assert_eq!(error.class(), ErrorClass::Rejected);
    }
    assert!(Name::parse(&"a".repeat(1024)).is_ok());
    assert_eq!(
        Name::parse(&"a".repeat(1025)),
        Err(ParseError::ComponentTooLong)
    );
    for text in ["Báo.txt", "Ba\u{301}o.txt", "a:b.txt", "..\\x", "❤️.txt"] {
        let name = Name::parse(text).unwrap();
        assert_eq!(name.as_str(), text);
        assert_eq!(Name::from_os(OsStr::new(text)), Ok(name.clone()));
        assert_eq!(format!("{name}"), "«redacted»");
        assert_eq!(format!("{name:?}"), "«redacted»");
    }
}

#[cfg(unix)]
#[test]
fn invalid_unix_bytes_are_rejected_without_lossy_conversion() {
    use std::os::unix::ffi::OsStrExt;
    assert_eq!(
        Name::from_os(OsStr::from_bytes(&[0xff])),
        Err(ParseError::NotUnicode)
    );
}

#[cfg(windows)]
#[test]
fn unpaired_windows_surrogates_are_rejected() {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    assert_eq!(
        Name::from_os(&OsString::from_wide(&[0xd800])),
        Err(ParseError::NotUnicode)
    );
}

proptest! {
    #[test]
    fn arbitrary_name_input_is_total_and_redacted(text in any::<String>()) {
        if let Ok(name) = Name::parse(&text) {
            prop_assert_eq!(name.as_str(), text.as_str());
            prop_assert!(!name.as_str().is_empty());
            prop_assert!(name.as_str().len() <= 1024);
            prop_assert_eq!(format!("{name:?}"), "«redacted»");
            prop_assert_eq!(format!("{name}"), "«redacted»");
        }
    }

    #[test]
    fn arbitrary_paths_are_total_canonical_and_redacted(text in any::<String>()) {
        if let Ok(path) = RelPath::parse(&text) {
            prop_assert_eq!(RelPath::parse(path.as_str()), Ok(path.clone()));
            prop_assert!(path.names().count() <= 256);
            prop_assert!(path.as_str().len() <= 32768);
            prop_assert!(!path.file_name().as_str().is_empty());
            prop_assert_eq!(format!("{path:?}"), "«redacted»");
            prop_assert_eq!(format!("{path}"), "«redacted»");
        }
    }
}

#[test]
fn traversal_absolute_and_app_reserved_paths_are_rejected() {
    for path in [
        "",
        "..",
        "a/../b",
        "/etc/passwd",
        "a//b",
        "a/./b",
        "a/",
        "a\0b",
        ".cpfs-trash/x",
        "a/.CpFs-state/b",
        "a/..\u{200d}/b",
        "a/.\u{200d}/b",
    ] {
        assert!(RelPath::parse(path).is_err(), "path: {path}");
    }
    // Linux spelling stays intact; only target validation may authorize IO later.
    assert_eq!(
        RelPath::parse("C:\\Windows/..\\x").unwrap().as_str(),
        "C:\\Windows/..\\x"
    );
    let errors = [
        ParseError::Empty,
        ParseError::Dot,
        ParseError::Separator,
        ParseError::Nul,
        ParseError::ComponentTooLong,
        ParseError::TooManyComponents,
        ParseError::PathTooLong,
        ParseError::NotUnicode,
        ParseError::Reserved,
    ];
    let mut codes = std::collections::HashSet::new();
    for error in errors {
        assert_eq!(error.class(), ErrorClass::Rejected);
        assert!(codes.insert(error.code()));
        assert!(error.code().starts_with("path."));
        assert_eq!(error.to_string(), error.code());
    }
}

#[test]
fn path_operations_keep_components_and_enforce_both_limits() {
    let path = RelPath::parse("Music/Báo.txt").unwrap();
    assert_eq!(path.file_name().as_str(), "Báo.txt");
    let parent = path.parent().unwrap();
    assert_eq!(parent.as_str(), "Music");
    assert_eq!(parent.parent(), None);
    assert_eq!(parent.join(Name::parse("Báo.txt").unwrap()), Ok(path));
    assert_eq!(RelPath::from_names([]), Err(ParseError::Empty));
    let path = RelPath::from_names((0..256).map(|_| Name::parse("a").unwrap())).unwrap();
    assert_eq!(
        path.join(Name::parse("b").unwrap()),
        Err(ParseError::TooManyComponents)
    );
    assert_eq!(
        RelPath::parse(&vec!["a"; 257].join("/")),
        Err(ParseError::TooManyComponents)
    );
    let mut names = vec!["a".repeat(1024); 31];
    names.push("a".repeat(993));
    let maximum = names.join("/");
    assert_eq!(maximum.len(), 32768);
    assert!(RelPath::parse(&maximum).is_ok());
    assert_eq!(
        RelPath::parse(&(maximum + "a")),
        Err(ParseError::PathTooLong)
    );
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Name>();
    send_sync::<RelPath>();
    send_sync::<ParseError>();
}
