#![cfg(test)]

use cpfs_core_types::{
    Classify, ErrorClass, Redacted, RedactionInstallError, Sensitive, install_redaction_hasher,
};
use proptest::prelude::*;
use std::{borrow::Cow, sync::Once};

static INSTALL: Once = Once::new();
fn install() {
    INSTALL.call_once(|| {
        install_redaction_hasher(|bytes| {
            [
                bytes.len() as u8,
                bytes.first().copied().unwrap_or(0),
                1,
                0xff,
            ]
        })
        .unwrap()
    });
}

struct Owned(Vec<u8>);
impl Sensitive for Owned {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.0.clone())
    }
}

#[test]
fn a_second_installation_is_rejected_and_keeps_the_original_hasher() {
    install();
    assert_eq!(
        install_redaction_hasher(|_| [0; 4]),
        Err(RedactionInstallError)
    );
    assert_eq!(Redacted::new("Báo.txt").to_string(), "«redacted:084201ff»");
    assert_eq!(RedactionInstallError.class(), ErrorClass::Invariant);
    assert_eq!(
        RedactionInstallError.code(),
        "core.redaction_already_installed"
    );
    assert_eq!(
        RedactionInstallError.to_string(),
        "redaction hasher already installed"
    );
}

proptest! {
    #[test]
    fn display_and_debug_have_only_fixed_shape(text in any::<String>(), bytes in any::<Vec<u8>>()) {
        install();
        let expected = format!("«redacted:{:02x}{:02x}01ff»", text.len() as u8, text.as_bytes().first().copied().unwrap_or(0));
        let text = Redacted::new(&text);
        prop_assert_eq!(format!("{text}"), expected.as_str());
        prop_assert_eq!(format!("{text:?}"), expected);
        let expected = format!("«redacted:{:02x}{:02x}01ff»", bytes.len() as u8, bytes.first().copied().unwrap_or(0));
        let owned = Redacted::new(Owned(bytes.clone()));
        let borrowed = Redacted::new(bytes.as_slice());
        prop_assert_eq!(format!("{owned:?}"), expected.as_str());
        prop_assert_eq!(format!("{borrowed}"), expected);
    }
}

#[test]
fn exact_bytes_reach_the_hasher_without_normalization_or_replacement() {
    install();
    assert_ne!(
        Redacted::new("Báo.txt").to_string(),
        Redacted::new("Cáo.txt").to_string()
    );
    let vietnamese = "Báo.txt";
    assert_eq!(vietnamese.sensitive_bytes().as_ref(), b"B\xc3\xa1o.txt");
    assert_eq!(
        vietnamese.to_owned().sensitive_bytes().as_ref(),
        b"B\xc3\xa1o.txt"
    );
    let bytes = vec![0, 0xff, 0xfe, 0x7f];
    assert_eq!(bytes.sensitive_bytes().as_ref(), &[0, 0xff, 0xfe, 0x7f]);
    assert_eq!(
        Owned(bytes).sensitive_bytes().as_ref(),
        &[0, 0xff, 0xfe, 0x7f]
    );
    fn send_sync<T: Send + Sync>() {}
    send_sync::<RedactionInstallError>();
    send_sync::<Redacted<String>>();
    send_sync::<Redacted<Vec<u8>>>();
}
