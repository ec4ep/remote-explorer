#![cfg(test)]

use cpfs_core_types::{Redacted, Sensitive};
use proptest::prelude::*;
use std::borrow::Cow;

struct Owned(Vec<u8>);
impl Sensitive for Owned {
    fn sensitive_bytes(&self) -> Cow<'_, [u8]> {
        Cow::Owned(self.0.clone())
    }
}

proptest! {
    #[test]
    fn uninstalled_hasher_never_echoes_unicode_or_binary(text in any::<String>(), bytes in any::<Vec<u8>>()) {
        let text = Redacted::new(&text);
        let borrowed = Redacted::new(bytes.as_slice());
        let owned = Redacted::new(Owned(bytes.clone()));
        prop_assert_eq!(format!("{text}"), "«redacted»");
        prop_assert_eq!(format!("{text:?}"), "«redacted»");
        prop_assert_eq!(format!("{borrowed}"), "«redacted»");
        prop_assert_eq!(format!("{owned:?}"), "«redacted»");
    }
}
