#![cfg(test)]

use cpfs_core_types::{CorrelationId, DeviceId, SyncItemId};
use proptest::prelude::*;

proptest! {
    #[test]
    fn byte_round_trips(device in any::<[u8; 32]>(), item in any::<[u8; 16]>(), correlation in any::<[u8; 8]>()) {
        let device = DeviceId::from_bytes(device);
        let item = SyncItemId::from_bytes(item);
        let correlation = CorrelationId::from_bytes(correlation);
        prop_assert_eq!(DeviceId::parse(&device.to_string()), Ok(device));
        prop_assert_eq!(SyncItemId::parse(&item.to_string()), Ok(item));
        prop_assert_eq!(CorrelationId::parse(&correlation.to_string()), Ok(correlation));
        prop_assert_eq!(device.short().len(), 8);
        prop_assert!(device.to_string().starts_with(&device.short()));
    }

    #[test]
    fn accepted_strings_are_canonical(s in "[a-z2-7]{13}|[a-z2-7]{26}|[a-z2-7]{52}") {
        if let Ok(id) = DeviceId::parse(&s) { prop_assert_eq!(id.to_string(), s.as_str()); }
        if let Ok(id) = SyncItemId::parse(&s) { prop_assert_eq!(id.to_string(), s.as_str()); }
        if let Ok(id) = CorrelationId::parse(&s) { prop_assert_eq!(id.to_string(), s.as_str()); }
    }

    #[test]
    fn arbitrary_unicode_never_panics(s in any::<String>()) {
        if let Ok(id) = DeviceId::parse(&s) { prop_assert_eq!(id.to_string(), s.as_str()); }
        if let Ok(id) = SyncItemId::parse(&s) { prop_assert_eq!(id.to_string(), s.as_str()); }
        if let Ok(id) = CorrelationId::parse(&s) { prop_assert_eq!(id.to_string(), s.as_str()); }
    }
}
