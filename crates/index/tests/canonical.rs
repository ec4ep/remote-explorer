#![cfg(test)]
use cpfs_core_types::DeviceId;
use cpfs_index::{
    BlobId, Canonical, Content, EntryId, EntryKind, EntryState, Event, Group, Mark, ModelError,
    ProposalId, RejectCode, Seq, Sha256, Status,
};
use cpfs_path_model::{Name, NameKey};
use proptest::prelude::*;
use std::collections::BTreeSet;

fn dev(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}
fn seq(n: u64) -> Seq {
    Seq::new(n).unwrap()
}
fn id(n: u8) -> EntryId {
    EntryId::from_bytes([n; 16])
}
fn mark(s: u64, by: u8) -> Mark {
    Mark {
        seq: seq(s),
        by: dev(by),
    }
}
fn content(blob: u8) -> Content {
    Content {
        blob: BlobId::from_bytes([blob; 32]),
        sha256: Sha256::from_bytes([blob; 32]),
        size: 1,
        mtime_ms: 0,
    }
}
fn state(
    parent: Option<EntryId>,
    name: &str,
    kind: EntryKind,
    s: u64,
    by: u8,
    blob: u8,
) -> EntryState {
    EntryState {
        parent,
        name: Name::parse(name).unwrap(),
        kind,
        status: Status::Live,
        content: (kind == EntryKind::File).then(|| content(blob)),
        ver_content: mark(s, by),
        ver_name: mark(s, by),
        ver_exist: mark(s, by),
    }
}
fn accept(s: u64, entry: EntryId, by: u8, state: EntryState) -> Event {
    Event::Accept {
        seq: seq(s),
        proposal: ProposalId::from_bytes([s as u8; 32]),
        entry,
        by: dev(by),
        state,
        renamed_for_collision: false,
        requested_name: None,
    }
}

/// D (dir, seq 1) containing f.txt (file, seq 2).
fn tree() -> Canonical {
    let mut c = Canonical::new();
    c.apply(&accept(
        1,
        id(1),
        1,
        state(None, "D", EntryKind::Dir, 1, 1, 0),
    ))
    .unwrap();
    c.apply(&accept(
        2,
        id(2),
        1,
        state(Some(id(1)), "f.txt", EntryKind::File, 2, 1, 7),
    ))
    .unwrap();
    c
}

#[test]
fn creates_and_moves_keep_the_name_index_and_history() {
    let mut c = tree();
    assert_eq!(c.head(), 2);
    assert_eq!(
        c.live_named(Some(id(1)), &Name::parse("F.TXT").unwrap()),
        Some(id(2))
    );
    assert_eq!(c.live_children(id(1)), vec![id(2)]);
    assert!(c.key_taken(Some(id(1)), &NameKey::of(&Name::parse("F.Txt").unwrap())));
    assert!(!c.key_taken(None, &NameKey::of(&Name::parse("f.txt").unwrap())));
    let mut moved = c.entry(&id(2)).unwrap().clone();
    moved.parent = None;
    moved.name = Name::parse("g.txt").unwrap();
    moved.ver_name = mark(3, 2);
    c.apply(&accept(3, id(2), 2, moved)).unwrap();
    assert_eq!(
        c.live_named(Some(id(1)), &Name::parse("f.txt").unwrap()),
        None
    );
    // The freed name is reusable in D.
    let reuse = state(Some(id(1)), "F.txt", EntryKind::File, 4, 3, 1);
    let mut reused = c.clone();
    reused.apply(&accept(4, id(3), 3, reuse)).unwrap();
    assert_eq!(reused.verify(), Ok(()));
    assert_eq!(
        c.live_named(None, &Name::parse("G.txt").unwrap()),
        Some(id(2))
    );
    assert!(c.live_children(id(1)).is_empty());
    let history = c.history(&id(2)).unwrap();
    assert_eq!(
        (
            history.name.len(),
            history.content.len(),
            history.exist.len()
        ),
        (2, 1, 1)
    );
    assert_eq!(history.name[1].by, dev(2));
    assert_eq!(c.last_by(&dev(2), id(2), Group::Name), 3);
    assert_eq!(c.last_by(&dev(2), id(2), Group::ContentExist), 0);
    assert_eq!(c.last_by(&dev(1), id(2), Group::ContentExist), 2);
    assert_eq!(c.processed(&ProposalId::from_bytes([3; 32])), Some(seq(3)));
}

#[test]
fn invalid_events_are_refused_without_side_effects() {
    let c = tree();
    let file = |name: &str, parent| state(parent, name, EntryKind::File, 3, 2, 9);
    let mut wrong_kind = c.entry(&id(1)).unwrap().clone();
    wrong_kind.kind = EntryKind::File;
    wrong_kind.content = Some(content(1));
    let mut stale_mark = c.entry(&id(2)).unwrap().clone();
    stale_mark.ver_content = mark(2, 3);
    let mut dir_with_content = state(None, "E", EntryKind::Dir, 3, 2, 0);
    dir_with_content.content = Some(content(1));
    let mut deleted_parent = c.clone();
    let mut gone = c.entry(&id(1)).unwrap().clone();
    let mut child_gone = c.entry(&id(2)).unwrap().clone();
    child_gone.status = Status::Deleted;
    child_gone.ver_exist = mark(3, 1);
    deleted_parent
        .apply(&accept(3, id(2), 1, child_gone))
        .unwrap();
    gone.status = Status::Deleted;
    gone.ver_exist = mark(4, 1);
    deleted_parent.apply(&accept(4, id(1), 1, gone)).unwrap();
    let cases = [
        (
            accept(3, id(3), 2, file("F.TXT", Some(id(1)))),
            ModelError::Invariant,
        ),
        (accept(4, id(3), 2, file("x", None)), ModelError::Sequence),
        (accept(3, id(1), 2, wrong_kind), ModelError::Invariant),
        (accept(3, id(2), 2, stale_mark), ModelError::Invariant),
        (accept(3, id(3), 2, dir_with_content), ModelError::Invariant),
        (
            accept(3, id(3), 2, file("x", Some(id(2)))),
            ModelError::Invariant,
        ),
        (
            accept(3, id(3), 2, file("x", Some(id(9)))),
            ModelError::Invariant,
        ),
    ];
    for (event, expected) in cases {
        let mut copy = c.clone();
        assert_eq!(copy.apply(&event), Err(expected), "{event:?}");
        assert!(copy == c, "{event:?} left a trace");
    }
    let mut copy = deleted_parent.clone();
    let under_deleted = accept(
        5,
        id(3),
        2,
        state(Some(id(1)), "y", EntryKind::File, 5, 2, 9),
    );
    assert_eq!(copy.apply(&under_deleted), Err(ModelError::Invariant));
    assert!(copy == deleted_parent);
}

#[test]
fn blobs_are_counted_across_copies_edits_deletes_and_purges() {
    let mut c = tree();
    let blob7 = BlobId::from_bytes([7; 32]);
    let blob8 = BlobId::from_bytes([8; 32]);
    assert_eq!(c.blob_refs(&blob7), 1);
    let copy = state(
        Some(id(1)),
        "f.conflict-android.txt",
        EntryKind::File,
        3,
        3,
        7,
    );
    c.apply(&Event::ConflictCopy {
        seq: seq(3),
        entry: id(3),
        from_entry: id(2),
        loser: dev(3),
        state: copy,
    })
    .unwrap();
    assert_eq!(c.blob_refs(&blob7), 2);
    let mut edited = c.entry(&id(2)).unwrap().clone();
    edited.content = Some(content(8));
    edited.ver_content = mark(4, 2);
    c.apply(&accept(4, id(2), 2, edited)).unwrap();
    assert_eq!((c.blob_refs(&blob7), c.blob_refs(&blob8)), (1, 1));
    let mut deleted = c.entry(&id(3)).unwrap().clone();
    deleted.status = Status::Deleted;
    deleted.ver_exist = mark(5, 1);
    c.apply(&accept(5, id(3), 1, deleted.clone())).unwrap();
    assert_eq!(
        c.blob_refs(&blob7),
        1,
        "deleted entries can still be restored"
    );
    let mut purged = deleted;
    purged.status = Status::Purged;
    purged.ver_exist = mark(6, 1);
    c.apply(&Event::Purge {
        seq: seq(6),
        entry: id(3),
        state: purged.clone(),
    })
    .unwrap();
    assert_eq!(c.blob_refs(&blob7), 0);
    let mut again = purged;
    again.ver_exist = mark(7, 1);
    assert_eq!(
        c.apply(&Event::Purge {
            seq: seq(7),
            entry: id(3),
            state: again
        }),
        Err(ModelError::Invariant)
    );
    let copy_twice = state(None, "other", EntryKind::File, 7, 3, 7);
    assert_eq!(
        c.apply(&Event::ConflictCopy {
            seq: seq(7),
            entry: id(3),
            from_entry: id(2),
            loser: dev(3),
            state: copy_twice
        }),
        Err(ModelError::Invariant)
    );
}

#[test]
fn rejects_verdicts_aliases_undeletes_and_hub_renames() {
    let mut c = tree();
    let proposal = ProposalId::from_bytes([42; 32]);
    let reject = |s, code, existing| Event::Reject {
        seq: seq(s),
        proposal,
        entry: id(5),
        code,
        existing,
    };
    assert_eq!(
        c.apply(&reject(3, RejectCode::CreateMergedDir, None)),
        Err(ModelError::Invariant)
    );
    c.apply(&reject(3, RejectCode::CreateMergedDir, Some(id(1))))
        .unwrap();
    assert_eq!(
        (c.alias(&id(5)), c.processed(&proposal)),
        (Some(id(1)), Some(seq(3)))
    );
    c.apply(&Event::Verdict {
        seq: seq(4),
        proposal,
        of_seq: seq(3),
    })
    .unwrap();
    c.apply(&Event::BatchReject {
        seq: seq(5),
        batch: cpfs_index::BatchId::from_bytes([1; 16]),
        device: dev(9),
        code: RejectCode::BatchUnknownDevice,
    })
    .unwrap();
    let live = c.entry(&id(2)).unwrap().clone();
    assert_eq!(
        c.apply(&Event::Undelete {
            seq: seq(6),
            entry: id(2),
            state: live.clone()
        }),
        Err(ModelError::Invariant)
    );
    let mut renamed = live.clone();
    renamed.name = Name::parse("f.conflict-windows.txt").unwrap();
    c.apply(&Event::RenameForCollision {
        seq: seq(6),
        entry: id(2),
        state: renamed,
    })
    .unwrap();
    let history = c.history(&id(2)).unwrap();
    assert_eq!(
        history.name.last().unwrap().by,
        dev(1),
        "the hub rename keeps the name author"
    );
    let mut moved_mark = live;
    moved_mark.ver_name = mark(7, 2);
    assert_eq!(
        c.apply(&Event::RenameForCollision {
            seq: seq(7),
            entry: id(2),
            state: moved_mark
        }),
        Err(ModelError::Invariant)
    );
    let mut deleted = c.entry(&id(2)).unwrap().clone();
    deleted.status = Status::Deleted;
    deleted.ver_exist = mark(7, 1);
    c.apply(&accept(7, id(2), 1, deleted.clone())).unwrap();
    assert_eq!(
        c.live_named(Some(id(1)), &Name::parse("f.conflict-windows.txt").unwrap()),
        None
    );
    let mut restored = deleted;
    restored.status = Status::Live;
    restored.ver_exist = mark(8, 2);
    c.apply(&Event::Undelete {
        seq: seq(8),
        entry: id(2),
        state: restored,
    })
    .unwrap();
    assert_eq!(c.live_children(id(1)), vec![id(2)]);
}

/// Random events, valid or not: refused ones change nothing, accepted ones keep the name
/// index equal to the live entries and free of duplicate keys.
fn arb_event(head: u64) -> impl Strategy<Value = Event> {
    let names = prop::sample::select(vec!["a", "A", "b", "é", "e\u{301}", "c"]);
    (
        0u8..5,
        prop::option::of(0u8..5),
        names,
        any::<bool>(),
        0u8..3,
        0u8..4,
        0u64..2,
    )
        .prop_map(move |(entry, parent, name, dir, by, status, skew)| {
            let s = head + 1 + skew;
            let kind = if dir { EntryKind::Dir } else { EntryKind::File };
            let mut st = state(parent.map(id), name, kind, s, by, entry);
            st.status =
                [Status::Live, Status::Live, Status::Deleted, Status::Purged][status as usize];
            accept(s, id(entry), by, st)
        })
}

proptest! {
    #[test]
    fn apply_is_atomic_and_keeps_the_name_index_consistent(
        steps in prop::collection::vec(any::<prop::sample::Index>(), 1..40),
        seeds in prop::collection::vec(arb_event(0), 40),
    ) {
        let mut c = Canonical::new();
        for (i, _) in steps.iter().enumerate() {
            let mut event = seeds[i % seeds.len()].clone();
            if let Event::Accept { seq: s, state, .. } = &mut event {
                let shift = s.get() - 1;
                *s = Seq::new(c.head() + 1 + shift % 2).unwrap();
                for m in [&mut state.ver_content, &mut state.ver_name, &mut state.ver_exist] {
                    m.seq = *s;
                }
            }
            let before = c.clone();
            if c.apply(&event).is_err() {
                prop_assert!(c == before);
                continue;
            }
            prop_assert_eq!(c.verify(), Ok(()));
            let mut keys = BTreeSet::new();
            for (entry, st) in c.entries() {
                if st.status == Status::Live {
                    prop_assert!(keys.insert((st.parent, NameKey::of(&st.name))));
                    prop_assert_eq!(c.live_named(st.parent, &st.name), Some(*entry));
                }
            }
        }
    }
}

/// Found by the verify() property: a directory left `Live` with live children inside, and a
/// directory could be moved under its own child.
#[test]
fn non_empty_directories_stay_live_and_moves_cannot_make_cycles() {
    let mut c = tree();
    let mut deleted = c.entry(&id(1)).unwrap().clone();
    deleted.status = Status::Deleted;
    deleted.ver_exist = mark(3, 1);
    let before = c.clone();
    assert_eq!(
        c.apply(&accept(3, id(1), 1, deleted)),
        Err(ModelError::Invariant)
    );
    assert!(c == before);
    c.apply(&accept(
        3,
        id(3),
        1,
        state(Some(id(1)), "inner", EntryKind::Dir, 3, 1, 0),
    ))
    .unwrap();
    let mut cycle = c.entry(&id(1)).unwrap().clone();
    cycle.parent = Some(id(3));
    cycle.ver_name = mark(4, 1);
    assert_eq!(
        c.apply(&accept(4, id(1), 1, cycle)),
        Err(ModelError::Invariant)
    );
    assert_eq!(c.verify(), Ok(()));
}
