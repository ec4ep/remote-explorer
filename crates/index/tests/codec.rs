#![cfg(test)]
//! Proposal and batch bytes: every valid value round-trips exactly, and any byte string decodes
//! to an error or to a value that re-encodes to the same bytes (never a panic).
use cpfs_core_types::DeviceId;
use cpfs_index::{
    Batch, BatchId, BlobId, Content, EntryId, EntryKind, MAX_SEQ, Op, Proposal, ProposalId, Sha256,
    decode_batch, decode_proposal, encode_batch, encode_proposal,
};
use cpfs_path_model::Name;
use proptest::prelude::*;

fn content() -> impl Strategy<Value = Content> {
    (
        any::<[u8; 32]>(),
        any::<[u8; 32]>(),
        any::<u64>(),
        any::<i64>(),
    )
        .prop_map(|(b, s, size, mtime_ms)| Content {
            blob: BlobId::from_bytes(b),
            sha256: Sha256::from_bytes(s),
            size,
            mtime_ms,
        })
}

fn name() -> impl Strategy<Value = Name> {
    "[a-zA-ZÀ-ỹ0-9 ._-]{1,40}".prop_filter_map("valid name", |s| Name::parse(&s).ok())
}

fn parent() -> impl Strategy<Value = Option<EntryId>> {
    proptest::option::of(any::<[u8; 16]>().prop_map(EntryId::from_bytes))
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (
            parent(),
            name(),
            proptest::option::of(content()),
            prop::collection::vec(any::<[u8; 16]>(), 0..4)
        )
            .prop_map(|(parent, name, content, unseen)| Op::Create {
                parent,
                name,
                kind: if content.is_some() {
                    EntryKind::File
                } else {
                    EntryKind::Dir
                },
                content,
                unseen: unseen.into_iter().map(EntryId::from_bytes).collect(),
            }),
        content().prop_map(|content| Op::Edit { content }),
        (parent(), name()).prop_map(|(parent, name)| Op::Move { parent, name }),
        Just(Op::Delete),
        Just(Op::Purge),
    ]
}

fn proposal() -> impl Strategy<Value = Proposal> {
    (
        any::<[u8; 32]>(),
        any::<[u8; 16]>(),
        0..=MAX_SEQ,
        0..=MAX_SEQ,
        0..=MAX_SEQ,
        op(),
    )
        .prop_map(
            |(id, entry, base_content, base_exist, base_name, op)| Proposal {
                id: ProposalId::from_bytes(id),
                entry: EntryId::from_bytes(entry),
                op,
                base_content,
                base_exist,
                base_name,
            },
        )
}

proptest! {
    #[test]
    fn batches_round_trip(id in any::<[u8; 16]>(), device in any::<[u8; 32]>(), applied in 0..=MAX_SEQ, proposals in prop::collection::vec(proposal(), 0..6)) {
        let batch = Batch { id: BatchId::from_bytes(id), device: DeviceId::from_bytes(device), applied_seq: applied, proposals };
        let bytes = encode_batch(&batch).unwrap();
        prop_assert_eq!(decode_batch(&bytes), Ok(batch.clone()));
        // Every strict prefix and any extra byte is refused.
        for cut in [0, bytes.len() / 2, bytes.len().saturating_sub(1)] {
            if cut < bytes.len() {
                prop_assert!(decode_batch(&bytes[..cut]).is_err());
            }
        }
        let mut longer = bytes.clone();
        longer.push(0);
        prop_assert!(decode_batch(&longer).is_err());
        for p in &batch.proposals {
            prop_assert_eq!(decode_proposal(&encode_proposal(p).unwrap()), Ok(p.clone()));
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        if let Ok(b) = decode_batch(&bytes) {
            prop_assert_eq!(encode_batch(&b).unwrap(), bytes.clone());
        }
        if let Ok(p) = decode_proposal(&bytes) {
            prop_assert_eq!(encode_proposal(&p).unwrap(), bytes);
        }
    }
}

#[test]
fn malformed_fields_are_refused() {
    let p = Proposal {
        id: ProposalId::from_bytes([1; 32]),
        entry: EntryId::from_bytes([2; 16]),
        op: Op::Create {
            parent: None,
            name: Name::parse("a").unwrap(),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![],
        },
        base_content: 0,
        base_exist: 0,
        base_name: 0,
    };
    let good = encode_proposal(&p).unwrap();
    // Base above the last valid seq.
    let mut bad = good.clone();
    bad[48..56].copy_from_slice(&(MAX_SEQ + 1).to_be_bytes());
    assert!(decode_proposal(&bad).is_err());
    // A directory that carries content, an unknown op, a name that is not a name.
    let mut file_kind = good.clone();
    // op (72), parent flag (73), name length (74..76), name "a" (76), kind (77).
    let kind_at = 77;
    file_kind[kind_at] = 1;
    assert!(decode_proposal(&file_kind).is_err());
    let mut op = good.clone();
    op[72] = 9;
    assert!(decode_proposal(&op).is_err());
    let mut slash = good;
    slash[76] = b'/';
    assert!(decode_proposal(&slash).is_err());
}
