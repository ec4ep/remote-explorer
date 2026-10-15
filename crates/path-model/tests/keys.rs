#![cfg(test)]
use cpfs_path_model::{KEY_TABLES_VERSION, Name, NameKey, PathKey, RelPath};
use proptest::prelude::*;
use sha2::{Digest, Sha256};

fn unhex(text: &str) -> String {
    let bytes = text
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect::<Vec<_>>();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn independent_python_reference() {
    let reference = include_str!("fixtures/keys.reference");
    assert_eq!(
        reference.lines().next(),
        Some("# Python UCD 16.0.0; DI Unicode 17.0.0")
    );
    assert_eq!(
        reference.lines().filter(|s| !s.starts_with('#')).count(),
        6056
    );
    for line in include_str!("fixtures/keys.reference")
        .lines()
        .filter(|s| !s.starts_with('#'))
    {
        let (input, expected) = line.split_once('\t').unwrap();
        assert_eq!(
            NameKey::fold(&unhex(input)),
            unhex(expected),
            "input hex {input}"
        );
    }
}

#[test]
fn full_unicode_tables_fingerprint() {
    let mut hash = Sha256::new();
    for n in 0..=0x10ffffu32 {
        if let Some(c) = char::from_u32(n) {
            let key = NameKey::fold(&c.to_string());
            hash.update(n.to_be_bytes());
            hash.update((key.len() as u32).to_be_bytes());
            hash.update(key.as_bytes());
        }
    }
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(actual, include_str!("fixtures/keys.golden").trim());
}

#[test]
fn canonical_keys_match_cross_platform_collision_cases() {
    for (a, b) in [
        ("BÁO.txt", "Ba\u{301}o.TXT"),
        ("Straße", "STRASSE"),
        ("Σςσ", "σσσ"),
        ("ı", "I"),
        ("a\u{200d}b", "ab"),
        ("❤️", "❤"),
        ("\u{fb03}", "ffi"),
    ] {
        assert_eq!(
            NameKey::of(&Name::parse(a).unwrap()),
            NameKey::of(&Name::parse(b).unwrap())
        );
    }
    assert_ne!(
        NameKey::of(&Name::parse("İ").unwrap()),
        NameKey::of(&Name::parse("i").unwrap())
    );
    assert!(KEY_TABLES_VERSION.contains("2.3.0"));
    assert_eq!(
        PathKey::of(&RelPath::parse("A/BÁO.txt").unwrap()).as_str(),
        "a/báo.txt"
    );
    assert_eq!(
        format!("{:?}", NameKey::of(&Name::parse("secret").unwrap())),
        "«redacted»"
    );
    assert!(RelPath::parse(".c\u{200d}pfs-state/x").is_err());
}

proptest! {
    #[test]
    fn keys_are_idempotent(text in ".{1,100}") {
        if let Ok(name) = Name::parse(&text) {
            let key = NameKey::of(&name);
            prop_assert_eq!(NameKey::fold(key.as_str()), key.as_str());
        }
    }
}
