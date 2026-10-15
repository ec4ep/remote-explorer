#![cfg(test)]
//! The member's layer (b), file ids, outbox, cursors and intents survive a reopen, change
//! together or not at all, and frozen proposals keep their first bytes.
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_index::{
    BlobId, Canonical, Content, EntryId, EntryKind, EntryState, Event, Intent, Mark, MemberWrite,
    OUTBOX_LAST, Op, Proposal, ProposalId, Seq, Sha256, Status, Store, Synced,
};
use cpfs_path_model::Name;

fn item() -> SyncItemId {
    SyncItemId::from_bytes([9; 16])
}
fn id(n: u8) -> EntryId {
    EntryId::from_bytes([n; 16])
}
fn name(s: &str) -> Name {
    Name::parse(s).unwrap()
}
fn synced(n: &str, seq: u64) -> Synced {
    Synced {
        kind: EntryKind::File,
        content_seq: seq,
        exist_seq: seq,
        live: true,
        sha256: Some(Sha256::from_bytes([seq as u8; 32])),
        name_seq: seq,
        parent: Some(id(1)),
        name: name(n),
        held_base: Some((1, 1)),
    }
}
fn proposal(n: u8, content: u8) -> Proposal {
    Proposal {
        id: ProposalId::from_bytes([n; 32]),
        entry: id(n),
        op: Op::Edit {
            content: Content {
                blob: BlobId::from_bytes([content; 32]),
                sha256: Sha256::from_bytes([content; 32]),
                size: 3,
                mtime_ms: 5,
            },
        },
        base_content: 1,
        base_exist: 1,
        base_name: 1,
    }
}

#[test]
fn member_state_round_trips_across_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut store = Store::open(dir.path()).unwrap();
        let queued = [proposal(3, 1), proposal(2, 1)];
        store
            .commit_member(
                item(),
                &MemberWrite {
                    synced: &[
                        (id(2), Some(synced("a.txt", 4))),
                        (id(3), Some(synced("b.txt", 5))),
                    ],
                    file_ids: &[(id(2), Some(vec![1, 2, 3]))],
                    queued: &queued,
                    cursors: &[("depot_feed", 42), ("applied", 7)],
                    marks: &[("seg_prev", &[1, 2]), ("seg_name", b"hub/x")],
                    ..MemberWrite::default()
                },
            )
            .unwrap();
        // The result of proposal 3 arrived; entry 3 left this disk; a later queue keeps order.
        store
            .commit_member(
                item(),
                &MemberWrite {
                    synced: &[(id(3), None)],
                    file_ids: &[(id(2), Some(vec![4])), (id(5), Some(vec![5]))],
                    queued: &[proposal(4, 1)],
                    done: &[ProposalId::from_bytes([3; 32])],
                    cursors: &[("depot_feed", 43)],
                    marks: &[("seg_prev", &[3])],
                    ..MemberWrite::default()
                },
            )
            .unwrap();
    }
    let store = Store::open(dir.path()).unwrap();
    let state = store.load_member(item()).unwrap();
    assert_eq!(state.synced.len(), 1);
    assert_eq!(state.synced[&id(2)], synced("a.txt", 4));
    assert_eq!(state.file_ids[&id(2)], vec![4]);
    assert_eq!(state.file_ids[&id(5)], vec![5]);
    // Positions keep counting after a removal.
    assert_eq!(state.outbox, vec![(2, proposal(2, 1)), (3, proposal(4, 1))]);
    assert_eq!(state.cursors["depot_feed"], 43);
    assert_eq!(state.marks["seg_prev"], vec![3]);
    assert_eq!(state.marks["seg_name"], b"hub/x".to_vec());
    assert_eq!(state.cursors["applied"], 7);
    // Other items see nothing.
    assert_eq!(
        store.load_member(SyncItemId::from_bytes([1; 16])).unwrap(),
        Default::default()
    );
}

/// Two entries swap file ids in one write (a conflict copy takes the old file, the canonical
/// version a new one).
#[test]
fn file_ids_can_swap_in_one_write() {
    let dir = tempfile::tempdir().unwrap();
    let ids = |pairs: &[(EntryId, Option<Vec<u8>>)]| {
        let mut store = Store::open(dir.path()).unwrap();
        store
            .commit_member(
                item(),
                &MemberWrite {
                    file_ids: pairs,
                    ..MemberWrite::default()
                },
            )
            .unwrap();
        store.load_member(item()).unwrap().file_ids
    };
    ids(&[(id(1), Some(vec![1])), (id(2), Some(vec![2]))]);
    let swapped = ids(&[(id(1), Some(vec![2])), (id(2), Some(vec![1]))]);
    assert_eq!(swapped[&id(1)], vec![2]);
    assert_eq!(swapped[&id(2)], vec![1]);
}

/// Positions are never reused, even after every queued proposal settled: the runtime sends by
/// position and would otherwise never send the next one.
#[test]
fn outbox_positions_only_grow() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let write = |store: &mut Store, queued: &[Proposal], done: &[ProposalId]| {
        store
            .commit_member(
                item(),
                &MemberWrite {
                    queued,
                    done,
                    ..MemberWrite::default()
                },
            )
            .unwrap();
    };
    write(&mut store, &[proposal(1, 1), proposal(2, 1)], &[]);
    let ids = [
        ProposalId::from_bytes([1; 32]),
        ProposalId::from_bytes([2; 32]),
    ];
    write(&mut store, &[], &ids);
    assert!(store.load_member(item()).unwrap().outbox.is_empty());
    // A repeat of a queued proposal takes no position.
    write(&mut store, &[proposal(3, 1), proposal(3, 1)], &[]);
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    let state = store.load_member(item()).unwrap();
    assert_eq!(state.outbox, vec![(3, proposal(3, 1))]);
    assert_eq!(state.cursors[OUTBOX_LAST], 3);
}

#[test]
fn a_frozen_proposal_keeps_its_first_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store
        .commit_member(
            item(),
            &MemberWrite {
                queued: &[proposal(1, 1)],
                ..MemberWrite::default()
            },
        )
        .unwrap();
    store
        .commit_member(
            item(),
            &MemberWrite {
                queued: &[proposal(1, 2)],
                ..MemberWrite::default()
            },
        )
        .unwrap();
    assert_eq!(
        store.load_member(item()).unwrap().outbox,
        vec![(1, proposal(1, 1))]
    );
}

#[test]
fn a_failing_write_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store
        .commit_member(
            item(),
            &MemberWrite {
                file_ids: &[(id(1), Some(vec![7]))],
                cursors: &[("depot_feed", 1)],
                ..MemberWrite::default()
            },
        )
        .unwrap();
    // The same file id for a second entry breaks a constraint mid-way: the cursor and layer (b)
    // written earlier in the same call must not survive.
    let result = store.commit_member(
        item(),
        &MemberWrite {
            synced: &[(id(2), Some(synced("x", 9)))],
            cursors: &[("depot_feed", 99)],
            file_ids: &[(id(2), Some(vec![7]))],
            ..MemberWrite::default()
        },
    );
    assert!(result.is_err());
    let state = store.load_member(item()).unwrap();
    assert!(state.synced.is_empty());
    assert_eq!(state.cursors["depot_feed"], 1);
}

#[test]
fn canonical_events_and_the_feed_cursor_commit_together() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let by = DeviceId::from_bytes([1; 32]);
    let mark = Mark {
        seq: Seq::new(1).unwrap(),
        by,
    };
    let event = Event::Accept {
        seq: Seq::new(1).unwrap(),
        proposal: ProposalId::from_bytes([1; 32]),
        entry: id(4),
        by,
        state: EntryState {
            parent: None,
            name: name("d"),
            kind: EntryKind::Dir,
            status: Status::Live,
            content: None,
            ver_content: mark,
            ver_name: mark,
            ver_exist: mark,
        },
        renamed_for_collision: false,
        requested_name: None,
    };
    let mut canonical = Canonical::new();
    canonical.apply(&event).unwrap();
    store
        .commit_member(
            item(),
            &MemberWrite {
                events: std::slice::from_ref(&event),
                state: Some(&canonical),
                cursors: &[("depot_feed", 1)],
                ..MemberWrite::default()
            },
        )
        .unwrap();
    assert!(store.load(item()).unwrap() == canonical);
    // Events without the state they produced are refused.
    assert!(
        store
            .commit_member(
                item(),
                &MemberWrite {
                    events: std::slice::from_ref(&event),
                    ..MemberWrite::default()
                }
            )
            .is_err()
    );
}

#[test]
fn intents_left_by_a_crash_are_found_at_start_up() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut store = Store::open(dir.path()).unwrap();
        let first = store
            .begin_intent(item(), "rename-two-step", b"a->tmp->b")
            .unwrap();
        let second = store.begin_intent(item(), "replace", b"x").unwrap();
        store.advance_intent(item(), first, 1).unwrap();
        store.finish_intent(item(), second).unwrap();
        assert!(store.advance_intent(item(), 99, 1).is_err());
    }
    let mut store = Store::open(dir.path()).unwrap();
    let open = store.open_intents(item()).unwrap();
    assert_eq!(
        open,
        vec![Intent {
            id: 1,
            kind: "rename-two-step".into(),
            body: b"a->tmp->b".to_vec(),
            step: 1
        }]
    );
    store.finish_intent(item(), 1).unwrap();
    assert!(store.open_intents(item()).unwrap().is_empty());
}
