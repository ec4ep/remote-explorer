#![cfg(test)]
use cpfs_path_model::{
    Android, Linux, Problem, RelPath, RootLength, Strictest, Warning, Windows, validate,
};

#[test]
fn windows_devices_ads_and_dangerous_characters_are_rejected() {
    for text in [
        "CON",
        "nul.txt",
        "Aux .txt",
        "COM¹.log",
        "LPT9",
        "a:b",
        "a\\b",
        "a.",
        "a ",
        "a\u{1f}b",
        "a|b",
    ] {
        assert!(
            validate::<Windows>(RelPath::parse(text).unwrap(), RootLength::ZERO)
                .into_valid()
                .is_err(),
            "{text}"
        );
    }
    for text in ["CONSOLE", "COM10.txt", ".con", "Báo.txt", "❤.txt"] {
        assert!(
            validate::<Strictest>(RelPath::parse(text).unwrap(), RootLength::ZERO)
                .into_valid()
                .is_ok(),
            "{text}"
        );
    }
    assert!(
        validate::<Linux>(RelPath::parse("a:b").unwrap(), RootLength::ZERO)
            .into_valid()
            .is_ok()
    );
    assert!(
        validate::<Android>(RelPath::parse("a\u{7f}b").unwrap(), RootLength::ZERO)
            .errors()
            .contains(&Problem::ForbiddenCharacter)
    );
}

#[test]
fn limits_are_in_target_encoding_and_include_root_separator() {
    let name = RelPath::parse(&"é".repeat(128)).unwrap();
    assert!(
        validate::<Linux>(name.clone(), RootLength::ZERO)
            .errors()
            .contains(&Problem::NameTooLong)
    );
    assert!(
        validate::<Windows>(name, RootLength::ZERO)
            .into_valid()
            .is_ok()
    );
    let name = RelPath::parse(&"💾".repeat(128)).unwrap();
    assert!(
        validate::<Windows>(name, RootLength::ZERO)
            .errors()
            .contains(&Problem::NameTooLong)
    );
    let path = RelPath::parse("abc").unwrap();
    assert!(
        validate::<Linux>(path.clone(), RootLength::new(4091, 0))
            .into_valid()
            .is_ok()
    );
    assert!(
        validate::<Linux>(path.clone(), RootLength::new(4092, 0))
            .errors()
            .contains(&Problem::PathTooLong)
    );
    assert!(
        validate::<Strictest>(path.clone(), RootLength::new(usize::MAX, usize::MAX))
            .errors()
            .contains(&Problem::PathTooLong)
    );
    assert!(
        validate::<Windows>(path, RootLength::new(0, 256))
            .warnings()
            .contains(&Warning::LegacyPathLength)
    );
}

#[test]
fn ignored_and_empty_canonical_components_never_authorize_disk_io() {
    for text in [
        "a/Thumbs.db",
        "a/.DS_Store/b",
        "x.tmp",
        "~$x",
        ".Trash-1000/x",
        ".~lock.x#",
        "\u{200d}",
    ] {
        assert!(
            validate::<Strictest>(RelPath::parse(text).unwrap(), RootLength::ZERO)
                .into_valid()
                .is_err(),
            "{text}"
        );
    }
    assert!(
        validate::<Windows>(RelPath::parse("LONGFI~1.TXT").unwrap(), RootLength::ZERO)
            .warnings()
            .contains(&Warning::MayAliasShortName)
    );
}
