#![cfg(test)]
//! Object names: valid depot names for any IDs, parsed back exactly, listed in send order, and
//! nothing else parses as one.
use cpfs_channel::proto::ObjectName;
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_index::{BatchId, BlobId};
use cpfs_transfer::{
    SegmentPlace, batch_name, batch_prefix, blob_name, keywrap_name, parse_batch_name,
    parse_segment_name, segment_name, segment_prefix,
};
use proptest::prelude::*;

proptest! {
    #[test]
    fn batch_names_round_trip_in_order(
        d in any::<[u8; 32]>(), i in any::<[u8; 16]>(), a in any::<u64>(), b in any::<u64>(),
        x in any::<[u8; 16]>(), y in any::<[u8; 16]>(),
    ) {
        let (device, item) = (DeviceId::from_bytes(d), SyncItemId::from_bytes(i));
        let first = batch_name(device, item, a, BatchId::from_bytes(x)).unwrap();
        let second = batch_name(device, item, b, BatchId::from_bytes(y)).unwrap();
        prop_assert!(first.starts_with(&batch_prefix(device, item).unwrap()));
        prop_assert_eq!(parse_batch_name(&first, device, item), Some((a, BatchId::from_bytes(x))));
        if a != b {
            prop_assert_eq!(a < b, first < second);
        }
        // Another device or item does not own it.
        let other = DeviceId::from_bytes([d[0] ^ 1; 32]);
        if other != device {
            prop_assert_eq!(parse_batch_name(&first, other, item), None);
        }
    }

    #[test]
    fn segment_names_round_trip_in_order(
        i in any::<[u8; 16]>(), term in any::<u64>(), from in 0..u64::MAX / 2, len in 0..1000u64,
        later in 1..1000u64,
    ) {
        let item = SyncItemId::from_bytes(i);
        let place = SegmentPlace { term, from, to: from + len };
        let name = segment_name(item, place).unwrap();
        prop_assert!(name.starts_with(&segment_prefix(item).unwrap()));
        prop_assert_eq!(parse_segment_name(&name, item), Some(place));
        let next = SegmentPlace { term, from: from + len + later, to: from + len + later };
        prop_assert!(name < segment_name(item, next).unwrap());
    }

    #[test]
    fn blob_and_keywrap_names_are_valid(d in any::<[u8; 32]>(), i in any::<[u8; 16]>(), b in any::<[u8; 32]>(), epoch in any::<u64>()) {
        let (device, item) = (DeviceId::from_bytes(d), SyncItemId::from_bytes(i));
        let name = blob_name(device, item, BlobId::from_bytes(b)).unwrap();
        prop_assert!(name.as_str().len() <= 255);
        let wrap = keywrap_name(item, epoch, device).unwrap();
        prop_assert!(wrap.as_str().starts_with("hub/"));
    }
}

#[test]
fn malformed_names_do_not_parse() {
    let (device, item) = (
        DeviceId::from_bytes([1; 32]),
        SyncItemId::from_bytes([2; 16]),
    );
    let base = batch_prefix(device, item).unwrap().as_str().to_owned();
    let id = "00".repeat(16);
    for bad in [
        format!("{base}{:016x}{id}", 1),
        format!("{base}{:015x}-{id}", 1),
        format!("{base}{:016x}-{}", 10, "0g".repeat(16)),
        format!("{base}{:016x}-{}", 1, "00".repeat(15)),
        format!("{base}x"),
    ] {
        let name = ObjectName::parse(&bad).unwrap();
        assert_eq!(parse_batch_name(&name, device, item), None, "{bad}");
    }
    let seg = segment_prefix(item).unwrap().as_str().to_owned();
    for bad in [
        format!("{seg}{:016x}-{:016x}", 1, 2),
        format!("{seg}{:016x}-{:016x}-{:016x}-x", 1, 2, 3),
        // `to` before `from`.
        format!("{seg}{:016x}-{:016x}-{:016x}", 1, 5, 4),
        format!("{seg}{:016x}-{:016x}-{:015x}", 1, 2, 3),
    ] {
        let name = ObjectName::parse(&bad).unwrap();
        assert_eq!(parse_segment_name(&name, item), None, "{bad}");
    }
    let other = SyncItemId::from_bytes([3; 16]);
    let name = segment_name(
        item,
        SegmentPlace {
            term: 1,
            from: 1,
            to: 1,
        },
    )
    .unwrap();
    assert_eq!(parse_segment_name(&name, other), None);
}
