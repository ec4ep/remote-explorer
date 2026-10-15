#![cfg(test)]
//! Proposal, batch and log segment bytes: every valid value round-trips exactly, and any byte
//! string decodes to an error or to a value that re-encodes to the same bytes (never a panic).
use cpfs_core_types::DeviceId;
use cpfs_index::{
    Batch, BatchId, BlobId, Content, EntryId, EntryKind, EntryState, Event, MAX_SEQ, Mark, Op,
    Proposal, ProposalId, RejectCode, Seq, Sha256, Status, decode_batch, decode_proposal,
    decode_segment, encode_batch, encode_proposal, encode_segment,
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

const CODES: [RejectCode; 17] = [
    RejectCode::EntryUnknown,
    RejectCode::EntryPurged,
    RejectCode::EntryExists,
    RejectCode::ConflictLost,
    RejectCode::DeleteEditedConcurrently,
    RejectCode::DeleteNotEmpty,
    RejectCode::NameLost,
    RejectCode::MoveDeleted,
    RejectCode::MoveCycle,
    RejectCode::MoveParent,
    RejectCode::CreateParent,
    RejectCode::CreateDuplicate,
    RejectCode::CreateMergedDir,
    RejectCode::PurgeNewerVersion,
    RejectCode::ProposalStale,
    RejectCode::BatchUnknownDevice,
    RejectCode::BatchInvalid,
];

fn mark() -> impl Strategy<Value = Mark> {
    (1..=MAX_SEQ, any::<[u8; 32]>()).prop_map(|(seq, by)| Mark {
        seq: Seq::new(seq).unwrap(),
        by: DeviceId::from_bytes(by),
    })
}

fn state() -> impl Strategy<Value = EntryState> {
    (
        parent(),
        name(),
        proptest::option::of(content()),
        any::<bool>(),
        0..3u8,
        (mark(), mark(), mark()),
    )
        .prop_map(
            |(parent, name, content, file, status, (ver_content, ver_name, ver_exist))| {
                // A file may lack content (purged); a directory never has any.
                let kind = if file || content.is_some() {
                    EntryKind::File
                } else {
                    EntryKind::Dir
                };
                EntryState {
                    parent,
                    name,
                    kind,
                    status: [Status::Live, Status::Deleted, Status::Purged][usize::from(status)],
                    content,
                    ver_content,
                    ver_name,
                    ver_exist,
                }
            },
        )
}

fn code() -> impl Strategy<Value = RejectCode> {
    (0..CODES.len()).prop_map(|i| CODES[i])
}

/// An event at a placeholder seq; segments renumber.
fn event() -> impl Strategy<Value = Event> {
    let seq = Seq::new(1).unwrap();
    let id16 = || any::<[u8; 16]>().prop_map(EntryId::from_bytes);
    let id32 = || any::<[u8; 32]>();
    prop_oneof![
        (
            id32(),
            id16(),
            id32(),
            state(),
            any::<bool>(),
            proptest::option::of(name())
        )
            .prop_map(
                move |(p, entry, by, state, renamed_for_collision, requested_name)| {
                    Event::Accept {
                        seq,
                        proposal: ProposalId::from_bytes(p),
                        entry,
                        by: DeviceId::from_bytes(by),
                        state,
                        renamed_for_collision,
                        requested_name,
                    }
                }
            ),
        (id32(), id16(), code(), parent()).prop_map(move |(p, entry, code, existing)| {
            Event::Reject {
                seq,
                proposal: ProposalId::from_bytes(p),
                entry,
                code,
                existing,
            }
        }),
        (any::<[u8; 16]>(), id32(), code()).prop_map(move |(b, d, code)| Event::BatchReject {
            seq,
            batch: BatchId::from_bytes(b),
            device: DeviceId::from_bytes(d),
            code,
        }),
        (id16(), id16(), id32(), state()).prop_map(move |(entry, from_entry, loser, state)| {
            Event::ConflictCopy {
                seq,
                entry,
                from_entry,
                loser: DeviceId::from_bytes(loser),
                state,
            }
        }),
        (id16(), state()).prop_map(move |(entry, state)| Event::RenameForCollision {
            seq,
            entry,
            state
        }),
        (id16(), state()).prop_map(move |(entry, state)| Event::Undelete { seq, entry, state }),
        (id16(), state()).prop_map(move |(entry, state)| Event::Purge { seq, entry, state }),
        (id32(), 1..=MAX_SEQ).prop_map(move |(p, of)| Event::Verdict {
            seq,
            proposal: ProposalId::from_bytes(p),
            of_seq: Seq::new(of).unwrap(),
        }),
    ]
}

/// Gives `events` consecutive seqs from `first`.
fn numbered(events: Vec<Event>, first: u64) -> Vec<Event> {
    events
        .into_iter()
        .zip(first..)
        .map(|(mut e, n)| {
            let s = Seq::new(n).unwrap();
            match &mut e {
                Event::Accept { seq, .. }
                | Event::Reject { seq, .. }
                | Event::BatchReject { seq, .. }
                | Event::ConflictCopy { seq, .. }
                | Event::RenameForCollision { seq, .. }
                | Event::Undelete { seq, .. }
                | Event::Purge { seq, .. }
                | Event::Verdict { seq, .. } => *seq = s,
            }
            e
        })
        .collect()
}

proptest! {
    #[test]
    fn segments_round_trip(events in prop::collection::vec(event(), 1..8), first in 1..=MAX_SEQ - 8) {
        let events = numbered(events, first);
        let bytes = encode_segment(&events).unwrap();
        prop_assert_eq!(decode_segment(&bytes), Ok(events.clone()));
        for cut in [0, bytes.len() / 2, bytes.len() - 1] {
            prop_assert!(decode_segment(&bytes[..cut]).is_err());
        }
        let mut longer = bytes;
        longer.push(0);
        prop_assert!(decode_segment(&longer).is_err());
    }

    #[test]
    fn gaps_and_repeats_are_refused(events in prop::collection::vec(event(), 2..6), first in 1..1000u64, at in 1..6usize) {
        let mut events = numbered(events, first);
        let at = at % events.len();
        let shifted = numbered(vec![events[at].clone()], first + at as u64 + 1);
        events[at] = shifted.into_iter().next().unwrap();
        prop_assert!(encode_segment(&events).is_err());
    }

    #[test]
    fn arbitrary_segment_bytes_never_panic(tail in prop::collection::vec(any::<u8>(), 0..400)) {
        let mut bytes = b"CPS1".to_vec();
        bytes.extend_from_slice(&tail);
        if let Ok(events) = decode_segment(&bytes) {
            prop_assert_eq!(encode_segment(&events).unwrap(), bytes);
        }
    }
}

#[test]
fn empty_segments_and_unknown_codes_are_refused() {
    assert!(encode_segment(&[]).is_err());
    let mut empty = b"CPS1".to_vec();
    empty.extend_from_slice(&1u64.to_be_bytes());
    empty.extend_from_slice(&0u16.to_be_bytes());
    assert!(decode_segment(&empty).is_err());
    let reject = |code| {
        numbered(
            vec![Event::BatchReject {
                seq: Seq::new(1).unwrap(),
                batch: BatchId::from_bytes([1; 16]),
                device: DeviceId::from_bytes([2; 32]),
                code,
            }],
            7,
        )
    };
    // Every code has its own wire number; 0 and 18 mean nothing.
    let mut seen = std::collections::HashSet::new();
    for code in CODES {
        let bytes = encode_segment(&reject(code)).unwrap();
        assert!(seen.insert(*bytes.last().unwrap()));
        assert_eq!(decode_segment(&bytes), Ok(reject(code)));
    }
    let mut bytes = encode_segment(&reject(CODES[0])).unwrap();
    for bad in [0, 18, 255] {
        *bytes.last_mut().unwrap() = bad;
        assert!(decode_segment(&bytes).is_err());
    }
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
