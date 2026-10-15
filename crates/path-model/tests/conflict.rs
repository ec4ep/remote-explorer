#![cfg(test)]
use cpfs_core_types::{CivilDateTime, DeviceKind};
use cpfs_path_model::{
    ConflictError, Name, NameKey, RelPath, Rename, RootLength, Strictest, classify_rename,
    collision_groups, conflict_name, is_ignored, truncate_name, validate,
};
use proptest::prelude::*;

#[test]
fn conflict_examples_extensions_and_collision_retry() {
    let time = CivilDateTime::new(2026, 10, 1, 21, 30, 45).unwrap();
    for (input, expected) in [
        (
            "baocao.docx",
            "baocao.conflict-windows-20261001-213045.docx",
        ),
        (
            "archive.tar.gz",
            "archive.tar.conflict-windows-20261001-213045.gz",
        ),
        (".bashrc", ".bashrc.conflict-windows-20261001-213045"),
        ("Makefile", "Makefile.conflict-windows-20261001-213045"),
    ] {
        let original = Name::parse(input).unwrap();
        let result = conflict_name(&original, DeviceKind::Windows, time, |_| false).unwrap();
        assert_eq!(result.as_str(), expected);
        let key = NameKey::of(&result);
        let retry = conflict_name(&original, DeviceKind::Windows, time, |k| k == &key).unwrap();
        assert!(retry.as_str().contains("213045-2"));
        assert!(
            validate::<Strictest>(RelPath::from_names([retry]).unwrap(), RootLength::ZERO)
                .into_valid()
                .is_ok()
        );
    }
    assert_eq!(
        conflict_name(
            &Name::parse("x").unwrap(),
            DeviceKind::Android,
            time,
            |_| true
        ),
        Err(ConflictError::Exhausted)
    );
    assert!(
        conflict_name(
            &Name::parse("a:b").unwrap(),
            DeviceKind::Ubuntu,
            time,
            |_| false
        )
        .is_err()
    );
}

#[test]
fn ignore_collision_and_rename_use_canonical_keys() {
    for p in [
        "a/THUMBS.DB/b",
        "a.tmp",
        "a/.TRASH/x",
        "~$doc.docx",
        "x.crdownload",
        ".pending-x",
        ".trashed-x",
        ".~lock.x#",
        "$Recycle.Bin/x",
        "System Volume Information/x",
    ] {
        assert!(is_ignored(&RelPath::parse(p).unwrap()));
    }
    let names = [
        Name::parse("A").unwrap(),
        Name::parse("a").unwrap(),
        Name::parse("B").unwrap(),
    ];
    assert_eq!(collision_groups(&names), vec![vec![0, 1]]);
    assert_eq!(classify_rename(&names[0], &names[0]), Rename::Same);
    assert_eq!(classify_rename(&names[0], &names[1]), Rename::SpellingOnly);
    assert_eq!(classify_rename(&names[0], &names[2]), Rename::Different);
    assert_eq!(
        truncate_name(&Name::parse("báo.txt").unwrap(), 8, 8)
            .unwrap()
            .as_str(),
        "báo.txt"
    );
    assert_eq!(
        truncate_name(&Name::parse("báo.txt").unwrap(), 6, 6)
            .unwrap()
            .as_str(),
        "b.txt"
    );
    assert!(truncate_name(&names[0], 0, 0).is_err());
}

proptest! {
    #[test]
    fn long_unicode_conflict_names_remain_valid(stem in "[a-zé💾]{1,70}") {
        let original = Name::parse(&format!("{stem}.txt")).unwrap();
        let time = CivilDateTime::new(2026,10,1,0,0,0).unwrap();
        let result = conflict_name(&original,DeviceKind::Ubuntu,time, |_|false).unwrap();
        prop_assert_ne!(NameKey::of(&original),NameKey::of(&result));
        prop_assert!(validate::<Strictest>(RelPath::from_names([result]).unwrap(),RootLength::ZERO).into_valid().is_ok());
    }
}

#[test]
fn truncation_cannot_create_windows_devices_or_the_original_key() {
    let time = CivilDateTime::new(2026, 10, 1, 21, 30, 45).unwrap();
    for input in [
        format!("CONX.{}", "a".repeat(218)),
        format!(
            "x.conflict-windows-20261001-213045{}",
            "\u{200d}".repeat(63)
        ),
    ] {
        let original = Name::parse(&input).unwrap();
        let result = conflict_name(&original, DeviceKind::Windows, time, |_| false).unwrap();
        assert_ne!(NameKey::of(&original), NameKey::of(&result));
        assert!(
            validate::<Strictest>(RelPath::from_names([result]).unwrap(), RootLength::ZERO)
                .into_valid()
                .is_ok()
        );
    }
    assert_eq!(
        truncate_name(&Name::parse("abc.txt").unwrap(), 4, 4)
            .unwrap()
            .as_str(),
        ".txt"
    );
}

#[test]
fn original_canonical_key_is_reserved_even_if_callback_reports_free() {
    let original = Name::parse(&format!(
        "x.conflict-windows-20261001-213045{}",
        "\u{200d}".repeat(63)
    ))
    .unwrap();
    let result = conflict_name(
        &original,
        DeviceKind::Windows,
        CivilDateTime::new(2026, 10, 1, 21, 30, 45).unwrap(),
        |_| false,
    )
    .unwrap();
    assert_ne!(NameKey::of(&original), NameKey::of(&result));
}

#[test]
fn collisions_and_warning_codes_are_explicit() {
    let a = Name::parse("A").unwrap();
    assert!(cpfs_path_model::collides(
        &[NameKey::of(&a)],
        &Name::parse("a").unwrap()
    ));
    assert!(!cpfs_path_model::collides(
        &[NameKey::of(&a)],
        &Name::parse("B").unwrap()
    ));
    assert_eq!(
        cpfs_path_model::Warning::LegacyPathLength.code(),
        "path.legacy_path_length"
    );
    assert_eq!(
        cpfs_path_model::Warning::MayAliasShortName.code(),
        "path.may_alias_short_name"
    );
}

proptest! {
    #[test]
    fn varied_extensions_and_ignorables_cannot_break_generated_names(text in "[a-zA-Z.é\u{200d}]{1,180}") {
        if let Ok(original)=Name::parse(&text) {
            let path=RelPath::from_names([original.clone()]);
            if path.is_ok_and(|p|validate::<Strictest>(p,RootLength::ZERO).into_valid().is_ok()) {
                let result=conflict_name(&original,DeviceKind::Windows,CivilDateTime::new(2026,10,1,0,0,0).unwrap(), |_|false).unwrap();
                prop_assert_ne!(NameKey::of(&original),NameKey::of(&result));
                prop_assert!(validate::<Strictest>(RelPath::from_names([result]).unwrap(),RootLength::ZERO).into_valid().is_ok());
            }
        }
    }
}
