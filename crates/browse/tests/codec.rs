#![cfg(test)]
//! Bodies decode to exactly what was encoded, and anything else is refused before it costs
//! memory: truncated, trailing, unknown version or tag, bad flags, counts above their limits.
use cpfs_browse::{
    BlobRef, BrowseError, Entry, EntryKind, ItemInfo, Listed, MAX_ENTRIES, MAX_ITEMS,
    MAX_LISTING_BYTES, MAX_NAME, MAX_SHARES, OpId, OpKind, OpResult, Outcome, Perms, RemoteOp,
    Seen, Share, ShareInfo, Stamp, Summary, decode_op, decode_result, decode_seen, decode_shares,
    decode_summary, encode_op, encode_result, encode_seen, encode_shares, encode_summary,
    fit_listing,
};
use cpfs_core_types::{DeviceId, SyncItemId};
use proptest::prelude::*;

fn perms() -> impl Strategy<Value = Perms> {
    (any::<bool>(), any::<bool>()).prop_map(|(modify, attach)| Perms { modify, attach })
}

fn stamp() -> impl Strategy<Value = Stamp> {
    (any::<u64>(), any::<u64>(), any::<u64>(), any::<i64>()).prop_map(
        |(dev, ino, size, mtime_ns)| Stamp {
            dev,
            ino,
            size,
            mtime_ns,
        },
    )
}

fn entry() -> impl Strategy<Value = Entry> {
    (
        "[^/\u{0}]{1,40}",
        prop_oneof![
            Just(EntryKind::File),
            Just(EntryKind::Dir),
            Just(EntryKind::Link),
            Just(EntryKind::Other)
        ],
        stamp(),
    )
        .prop_map(|(name, kind, stamp)| Entry { name, kind, stamp })
}

fn blob() -> impl Strategy<Value = BlobRef> {
    (any::<u64>(), any::<[u8; 32]>()).prop_map(|(size, sha256)| BlobRef { size, sha256 })
}

fn kind() -> impl Strategy<Value = OpKind> {
    prop_oneof![
        ".{0,80}".prop_map(|dir| OpKind::List { dir }),
        (".{0,80}", proptest::option::of(stamp()))
            .prop_map(|(path, expect)| OpKind::Download { path, expect }),
        (".{0,80}", ".{0,40}", blob()).prop_map(|(dir, name, blob)| OpKind::Upload {
            dir,
            name,
            blob
        }),
        (".{0,80}", ".{0,40}").prop_map(|(dir, name)| OpKind::Mkdir { dir, name }),
        (".{0,80}", stamp(), ".{0,80}", ".{0,40}").prop_map(|(path, expect, to_dir, to_name)| {
            OpKind::Rename {
                path,
                expect,
                to_dir,
                to_name,
            }
        }),
        (".{0,80}", stamp()).prop_map(|(path, expect)| OpKind::Delete { path, expect }),
        ".{0,40}".prop_map(|label| OpKind::CreateItem { label }),
        (any::<[u8; 16]>(), ".{0,80}").prop_map(|(item, path)| OpKind::Attach {
            item: SyncItemId::from_bytes(item),
            path
        }),
    ]
}

fn op() -> impl Strategy<Value = RemoteOp> {
    (
        any::<[u8; 16]>(),
        any::<[u8; 32]>(),
        any::<[u8; 32]>(),
        any::<[u8; 16]>(),
        any::<i64>(),
        any::<i64>(),
        kind(),
    )
        .prop_map(
            |(id, from, to, share, issued_ms, expires_ms, kind)| RemoteOp {
                id: OpId::from_bytes(id),
                from: DeviceId::from_bytes(from),
                to: DeviceId::from_bytes(to),
                share: SyncItemId::from_bytes(share),
                issued_ms,
                expires_ms,
                kind,
            },
        )
}

fn outcome() -> impl Strategy<Value = Outcome> {
    prop_oneof![
        (
            proptest::collection::vec(entry(), 0..20),
            any::<bool>(),
            any::<u32>()
        )
            .prop_map(|(entries, truncated, not_utf8)| Outcome::Listed(Listed {
                entries,
                truncated,
                not_utf8
            })),
        "[a-z][a-z0-9._]{0,40}".prop_map(Outcome::Error),
        proptest::option::of(entry()).prop_map(Outcome::Done),
        blob().prop_map(Outcome::Blob),
    ]
}

proptest! {
    #[test]
    fn summaries_round_trip(
        at_ms in any::<i64>(),
        shares in proptest::collection::vec((any::<[u8; 16]>(), ".{0,40}", perms()), 0..10),
        items in proptest::collection::vec((any::<[u8; 16]>(), ".{0,40}"), 0..5),
        attached in proptest::collection::vec(any::<[u8; 16]>(), 0..5),
    ) {
        let summary = Summary {
            at_ms,
            shares: shares
                .into_iter()
                .map(|(id, label, perms)| ShareInfo { id: SyncItemId::from_bytes(id), label, perms })
                .collect(),
            items: items
                .into_iter()
                .map(|(id, label)| ItemInfo { id: SyncItemId::from_bytes(id), label })
                .collect(),
            attached: attached.into_iter().map(SyncItemId::from_bytes).collect(),
        };
        let bytes = encode_summary(&summary).unwrap();
        prop_assert_eq!(decode_summary(&bytes).unwrap(), summary);
        for cut in 0..bytes.len() {
            prop_assert_eq!(decode_summary(&bytes[..cut]), Err(BrowseError::Malformed));
        }
    }

    #[test]
    fn operations_round_trip(op in op()) {
        let bytes = encode_op(&op).unwrap();
        prop_assert_eq!(decode_op(&bytes).unwrap(), op);
        for cut in 0..bytes.len() {
            prop_assert_eq!(decode_op(&bytes[..cut]), Err(BrowseError::Malformed));
        }
        let mut longer = bytes.clone();
        longer.push(0);
        prop_assert_eq!(decode_op(&longer), Err(BrowseError::Malformed));
    }

    #[test]
    fn results_round_trip(
        id in any::<[u8; 16]>(),
        asker in any::<[u8; 32]>(),
        done_ms in any::<i64>(),
        outcome in outcome(),
    ) {
        let result = OpResult {
            id: OpId::from_bytes(id),
            asker: DeviceId::from_bytes(asker),
            done_ms,
            outcome,
        };
        let bytes = encode_result(&result).unwrap();
        prop_assert_eq!(decode_result(&bytes).unwrap(), result);
        let mut longer = bytes.clone();
        longer.push(1);
        prop_assert_eq!(decode_result(&longer), Err(BrowseError::Malformed));
    }

    #[test]
    fn local_shares_round_trip(
        shares in proptest::collection::vec(
            (any::<[u8; 16]>(), ".{0,30}", ".{1,60}", perms(), any::<bool>()),
            0..8,
        ),
    ) {
        let shares: Vec<Share> = shares
            .into_iter()
            .map(|(id, label, path, perms, shared)| Share {
                id: SyncItemId::from_bytes(id),
                label,
                path,
                perms,
                shared,
            })
            .collect();
        let bytes = encode_shares(&shares).unwrap();
        prop_assert_eq!(decode_shares(&bytes).unwrap(), shares);
    }

    /// Arbitrary bytes never panic any decoder.
    #[test]
    fn hostile_bodies_are_refused_without_panic(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let _summary = decode_summary(&bytes);
        let _op = decode_op(&bytes);
        let _result = decode_result(&bytes);
        let _shares = decode_shares(&bytes);
        let _seen = decode_seen(&bytes);
    }
}

fn sample_op() -> RemoteOp {
    RemoteOp {
        id: OpId::from_bytes([1; 16]),
        from: DeviceId::from_bytes([2; 32]),
        to: DeviceId::from_bytes([3; 32]),
        share: SyncItemId::from_bytes([4; 16]),
        issued_ms: 1_000,
        expires_ms: 2_000,
        kind: OpKind::List { dir: "a/b".into() },
    }
}

#[test]
fn only_the_operations_that_change_a_share_need_its_modify_permission() {
    let stamp = Stamp::default();
    let blob = BlobRef {
        size: 1,
        sha256: [0; 32],
    };
    let kinds = [
        (OpKind::List { dir: String::new() }, "list", false),
        (
            OpKind::Download {
                path: "a".into(),
                expect: None,
            },
            "download",
            false,
        ),
        (
            OpKind::Upload {
                dir: String::new(),
                name: "a".into(),
                blob,
            },
            "upload",
            true,
        ),
        (
            OpKind::Mkdir {
                dir: String::new(),
                name: "a".into(),
            },
            "mkdir",
            true,
        ),
        (
            OpKind::Rename {
                path: "a".into(),
                expect: stamp,
                to_dir: String::new(),
                to_name: "b".into(),
            },
            "rename",
            true,
        ),
        (
            OpKind::Delete {
                path: "a".into(),
                expect: stamp,
            },
            "delete",
            true,
        ),
    ];
    for (kind, code, modifies) in kinds {
        assert_eq!((kind.code(), kind.modifies()), (code, modifies));
    }
}

#[test]
fn version_tags_and_flags_have_one_meaning() {
    let bytes = encode_op(&sample_op()).unwrap();
    let mut other = bytes.clone();
    other[0] = 2;
    assert_eq!(decode_op(&other), Err(BrowseError::Malformed));
    // The kind tag follows the fixed fields: 1 + 16 + 32 + 32 + 16 + 8 + 8.
    let mut unknown = bytes.clone();
    unknown[113] = 99;
    assert_eq!(decode_op(&unknown), Err(BrowseError::Malformed));

    let summary = Summary {
        at_ms: 5,
        shares: vec![ShareInfo {
            id: SyncItemId::from_bytes([9; 16]),
            label: "x".into(),
            perms: Perms {
                modify: true,
                attach: false,
            },
        }],
        ..Summary::default()
    };
    let bytes = encode_summary(&summary).unwrap();
    // The permission flags come right before the two counts of items.
    let mut flags = bytes.clone();
    let at = flags.len() - 9;
    assert_eq!(flags[at], 1);
    flags[at] = 4;
    assert_eq!(decode_summary(&flags), Err(BrowseError::Malformed));

    let shares = vec![Share {
        id: SyncItemId::from_bytes([9; 16]),
        label: "x".into(),
        path: "/tmp/x".into(),
        perms: Perms::default(),
        shared: true,
    }];
    let mut bytes = encode_shares(&shares).unwrap();
    *bytes.last_mut().unwrap() = 2;
    assert_eq!(decode_shares(&bytes), Err(BrowseError::Malformed));
}

#[test]
fn limits_hold_on_both_sides() {
    let share = |n: u8| ShareInfo {
        id: SyncItemId::from_bytes([n; 16]),
        label: String::new(),
        perms: Perms::default(),
    };
    let too_many = Summary {
        at_ms: 0,
        shares: (0..=MAX_SHARES).map(|n| share(n as u8)).collect(),
        ..Summary::default()
    };
    assert_eq!(encode_summary(&too_many), Err(BrowseError::Limit));
    let too_many_items = Summary {
        items: (0..=MAX_ITEMS)
            .map(|n| ItemInfo {
                id: SyncItemId::from_bytes([n as u8; 16]),
                label: String::new(),
            })
            .collect(),
        ..Summary::default()
    };
    assert_eq!(encode_summary(&too_many_items), Err(BrowseError::Limit));
    // A count above the limit is refused before any entry is read.
    let mut claimed = vec![1];
    claimed.extend(0i64.to_be_bytes());
    claimed.extend(u32::try_from(MAX_SHARES + 1).unwrap().to_be_bytes());
    assert_eq!(decode_summary(&claimed), Err(BrowseError::Malformed));

    let long_label = Summary {
        at_ms: 0,
        shares: vec![ShareInfo {
            label: "a".repeat(257),
            ..share(1)
        }],
        ..Summary::default()
    };
    assert_eq!(encode_summary(&long_label), Err(BrowseError::Limit));

    let mut op = sample_op();
    op.kind = OpKind::List {
        dir: "a".repeat(32_769),
    };
    assert_eq!(encode_op(&op), Err(BrowseError::Limit));

    let result = |outcome| OpResult {
        id: OpId::from_bytes([1; 16]),
        asker: DeviceId::from_bytes([2; 32]),
        done_ms: 0,
        outcome,
    };
    for bad in ["", "Fs.Busy", "fs/busy", &"a".repeat(65)] {
        assert_eq!(
            encode_result(&result(Outcome::Error(bad.into()))),
            Err(BrowseError::Limit),
            "{bad}"
        );
    }
    let too_long = Listed {
        entries: vec![
            Entry {
                name: "n".into(),
                kind: EntryKind::File,
                stamp: Stamp::default(),
            };
            MAX_ENTRIES + 1
        ],
        ..Listed::default()
    };
    assert_eq!(
        encode_result(&result(Outcome::Listed(too_long))),
        Err(BrowseError::Limit)
    );
    // An error code that does not look like one is refused when read, too.
    let mut bytes = encode_result(&result(Outcome::Error("fs.busy".into()))).unwrap();
    let at = bytes.len() - 7;
    bytes[at] = b'F';
    assert_eq!(decode_result(&bytes), Err(BrowseError::Malformed));
}

#[test]
fn a_listing_keeps_what_one_answer_holds() {
    let entry = |name: String| Entry {
        name,
        kind: EntryKind::File,
        stamp: Stamp::default(),
    };
    let few = fit_listing((0..3).map(|n| entry(n.to_string())), 2);
    assert_eq!(few.entries.len(), 3);
    assert!(!few.truncated);
    assert_eq!(few.not_utf8, 2);

    let many = fit_listing((0..MAX_ENTRIES + 5).map(|n| entry(n.to_string())), 0);
    assert_eq!(many.entries.len(), MAX_ENTRIES);
    assert!(many.truncated);

    // Long names fill the size limit before the count limit.
    let long = fit_listing((0..MAX_ENTRIES).map(|n| entry(format!("{n:01000}"))), 0);
    assert!(long.truncated);
    assert!(long.entries.len() < MAX_ENTRIES);
    let size: usize = long.entries.iter().map(|e| 37 + e.name.len()).sum();
    assert!(size <= MAX_LISTING_BYTES);
    let result = OpResult {
        id: OpId::from_bytes([1; 16]),
        asker: DeviceId::from_bytes([2; 32]),
        done_ms: 0,
        outcome: Outcome::Listed(long),
    };
    let bytes = encode_result(&result).unwrap();
    // Sealed (under 300 bytes more), it still fits one small object on the depot.
    assert!(bytes.len() + 300 < cpfs_channel::proto::MAX_SMALL_OBJECT);
    assert_eq!(decode_result(&bytes).unwrap(), result);

    // A name that cannot be sent is left out, the rest stays.
    let odd = fit_listing(
        vec![
            entry("a".into()),
            entry("x".repeat(MAX_NAME + 1)),
            entry("b".into()),
        ],
        0,
    );
    assert_eq!(
        odd.entries
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(odd.truncated);
}

#[test]
fn the_seen_list_round_trips_and_refuses_duplicates() {
    let mut seen = Seen::default();
    let a = DeviceId::from_bytes([7; 32]);
    seen.insert(a, OpId::from_bytes([1; 16]), 10, 0).unwrap();
    seen.insert(a, OpId::from_bytes([2; 16]), 20, 0).unwrap();
    seen.insert(
        DeviceId::from_bytes([8; 32]),
        OpId::from_bytes([1; 16]),
        30,
        0,
    )
    .unwrap();
    let bytes = encode_seen(&seen).unwrap();
    assert_eq!(decode_seen(&bytes).unwrap(), seen);
    // The same operation twice is not a list this device wrote.
    let mut twice = vec![1];
    twice.extend(2u32.to_be_bytes());
    for _ in 0..2 {
        twice.extend([7; 32]);
        twice.extend([1; 16]);
        twice.extend(10i64.to_be_bytes());
    }
    assert_eq!(decode_seen(&twice), Err(BrowseError::Malformed));
}
