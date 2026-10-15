#![cfg(test)]
//! Property tests of the wire types: untrusted text never panics, and what parses re-encodes to
//! the same text.
use cpfs_channel::proto::{Auth, ByteRange, ObjectName, Prefix};
use proptest::prelude::*;

proptest! {
    #[test]
    fn names_never_panic_and_round_trip(text in any::<String>()) {
        if let Ok(name) = ObjectName::parse(&text) {
            prop_assert_eq!(name.as_str(), text.as_str());
            prop_assert!(!name.as_str().split('/').any(|s| s == ".." || s == "." || s.is_empty()));
        }
        let _prefix_is_total = Prefix::parse(&text).is_ok();
    }

    #[test]
    fn names_from_the_alphabet_parse(segments in prop::collection::vec("[a-z0-9_-][a-z0-9._-]{0,20}", 1..8)) {
        let text = segments.join("/");
        prop_assert!(ObjectName::parse(&text).is_ok(), "{}", text);
    }

    #[test]
    fn headers_never_panic(text in any::<String>()) {
        if let Ok(auth) = Auth::parse(&text) {
            prop_assert_eq!(auth.header(), text.clone());
        }
        if let Ok(range) = ByteRange::parse(&text) {
            prop_assert_eq!(range.header(), text.clone());
        }
    }
}
