#![cfg(test)]
//! One test per row of ADR-003 §5.1-§5.2. Expectations come from the scenario (who edited
//! from which base), never from running the engine twice.
use cpfs_core_types::{CivilDateTime, DeviceId, DeviceKind};
use cpfs_index::{
    Batch, BatchId, BlobId, Canonical, Content, EntryId, EntryKind, Event, Op, Proposal,
    ProposalId, RejectCode, Sha256, Status,
};
use cpfs_path_model::Name;
use cpfs_sync_engine::{Members, arbitrate};

const U: DeviceId = DeviceId::from_bytes([1; 32]);
const W: DeviceId = DeviceId::from_bytes([2; 32]);
const A: DeviceId = DeviceId::from_bytes([3; 32]);

fn members() -> Members {
    Members::new([
        (U, DeviceKind::Ubuntu),
        (W, DeviceKind::Windows),
        (A, DeviceKind::Android),
    ])
}
fn content(n: u8) -> Content {
    Content {
        blob: BlobId::from_bytes([n; 32]),
        sha256: Sha256::from_bytes([n; 32]),
        size: 1,
        mtime_ms: 0,
    }
}
fn id(n: u8) -> EntryId {
    EntryId::from_bytes([n; 16])
}
fn name(s: &str) -> Name {
    Name::parse(s).unwrap()
}

struct Hub {
    state: Canonical,
    next: u8,
}

impl Hub {
    fn new() -> Self {
        Self {
            state: Canonical::new(),
            next: 0,
        }
    }
    fn proposal(&mut self, entry: EntryId, op: Op, base: u64) -> Proposal {
        self.next += 1;
        Proposal {
            id: ProposalId::from_bytes([self.next; 32]),
            entry,
            op,
            base_content: base,
            base_exist: base,
            base_name: base,
        }
    }
    fn send(&mut self, device: DeviceId, applied: u64, proposals: Vec<Proposal>) -> Vec<Event> {
        let batch = Batch {
            id: BatchId::from_bytes([self.next; 16]),
            device,
            applied_seq: applied,
            proposals,
        };
        let time = CivilDateTime::new(2026, 10, 15, 9, 30, 0).unwrap();
        let events = arbitrate(&mut self.state, &batch, &members(), time).unwrap();
        assert_eq!(self.state.verify(), Ok(()));
        events
    }
    fn one(&mut self, device: DeviceId, entry: EntryId, op: Op, base: u64) -> Vec<Event> {
        let applied = self.state.head();
        let p = self.proposal(entry, op, base);
        self.send(device, applied, vec![p])
    }
    fn create_file(
        &mut self,
        device: DeviceId,
        entry: EntryId,
        parent: Option<EntryId>,
        n: &str,
        c: u8,
    ) -> Vec<Event> {
        let op = Op::Create {
            parent,
            name: name(n),
            kind: EntryKind::File,
            content: Some(content(c)),
            unseen: vec![],
        };
        self.one(device, entry, op, 0)
    }
    fn create_dir(
        &mut self,
        device: DeviceId,
        entry: EntryId,
        parent: Option<EntryId>,
        n: &str,
    ) -> Vec<Event> {
        let op = Op::Create {
            parent,
            name: name(n),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![],
        };
        self.one(device, entry, op, 0)
    }
    fn edit(&mut self, device: DeviceId, entry: EntryId, c: u8, base: u64) -> Vec<Event> {
        self.one(
            device,
            entry,
            Op::Edit {
                content: content(c),
            },
            base,
        )
    }
    /// Live entries as (name, content byte) for comparisons.
    fn live(&self) -> Vec<(String, Option<u8>)> {
        let mut out: Vec<_> = self
            .state
            .entries()
            .filter(|(_, s)| s.status == Status::Live)
            .map(|(_, s)| {
                (
                    s.name.as_str().to_owned(),
                    s.content.map(|c| c.sha256.as_bytes()[0]),
                )
            })
            .collect();
        out.sort();
        out
    }
}

fn reject_code(events: &[Event]) -> Option<RejectCode> {
    events.iter().find_map(|e| match e {
        Event::Reject { code, .. } => Some(*code),
        _ => None,
    })
}
fn copies(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::ConflictCopy { .. }))
        .count()
}

#[test]
fn sequential_edits_never_conflict_whatever_the_devices() {
    let mut hub = Hub::new();
    hub.create_file(A, id(1), None, "f.txt", 1);
    let e1 = hub.edit(W, id(1), 2, 1);
    let e2 = hub.edit(U, id(1), 3, 2);
    let e3 = hub.edit(A, id(1), 4, 3);
    assert_eq!(copies(&e1) + copies(&e2) + copies(&e3), 0);
    assert_eq!(reject_code(&[e1, e2, e3].concat()), None);
    assert_eq!(hub.live(), vec![("f.txt".to_owned(), Some(4))]);
}

#[test]
fn a_winning_concurrent_edit_keeps_the_other_content_as_a_copy() {
    let mut hub = Hub::new();
    hub.create_file(U, id(1), None, "f.txt", 1);
    hub.edit(W, id(1), 2, 1);
    let events = hub.edit(U, id(1), 3, 1);
    assert_eq!(copies(&events), 1);
    let live = hub.live();
    assert!(live.contains(&("f.txt".to_owned(), Some(3))));
    assert!(
        live.iter()
            .any(|(n, c)| n.starts_with("f.conflict-windows-20261015-093000") && *c == Some(2)),
        "{live:?}"
    );
    let blob2 = BlobId::from_bytes([2; 32]);
    assert_eq!(hub.state.blob_refs(&blob2), 1);
}

#[test]
fn a_losing_concurrent_edit_is_rejected_for_the_sender_to_keep() {
    let mut hub = Hub::new();
    hub.create_file(W, id(1), None, "f.txt", 1);
    hub.edit(U, id(1), 2, 1);
    let events = hub.edit(W, id(1), 3, 1);
    assert_eq!(reject_code(&events), Some(RejectCode::ConflictLost));
    assert_eq!(hub.live(), vec![("f.txt".to_owned(), Some(2))]);
}

/// V5: U, W and A edit from v1. In every arrival order Ubuntu's content is current, and each
/// loser's content is either a hub conflict copy or came back as `conflict.lost`.
#[test]
fn v5_three_concurrent_edits_in_every_order() {
    let orders = [
        [U, W, A],
        [U, A, W],
        [W, U, A],
        [W, A, U],
        [A, U, W],
        [A, W, U],
    ];
    for order in orders {
        let mut hub = Hub::new();
        hub.create_file(U, id(1), None, "f.txt", 1);
        let byte = |d: DeviceId| d.as_bytes()[0] + 10;
        let mut rejected = Vec::new();
        for device in order {
            let events = hub.edit(device, id(1), byte(device), 1);
            if reject_code(&events) == Some(RejectCode::ConflictLost) {
                rejected.push(byte(device));
            }
        }
        let live = hub.live();
        assert!(
            live.contains(&("f.txt".to_owned(), Some(byte(U)))),
            "{order:?}: {live:?}"
        );
        for loser in [W, A] {
            let kept = live
                .iter()
                .any(|(n, c)| n.contains("conflict") && *c == Some(byte(loser)));
            assert!(
                kept ^ rejected.contains(&byte(loser)),
                "{order:?}: {live:?}"
            );
        }
    }
}

#[test]
fn delete_against_edit_follows_priority_in_both_orders() {
    // Ubuntu deletes, Android edits: deleted everywhere, Android's content survives.
    for delete_first in [true, false] {
        let mut hub = Hub::new();
        hub.create_file(U, id(1), None, "x.txt", 1);
        let (del, edit) = if delete_first {
            (hub.one(U, id(1), Op::Delete, 1), hub.edit(A, id(1), 2, 1))
        } else {
            let edit = hub.edit(A, id(1), 2, 1);
            (hub.one(U, id(1), Op::Delete, 1), edit)
        };
        assert_eq!(hub.state.entry(&id(1)).unwrap().status, Status::Deleted);
        let copy = hub
            .live()
            .iter()
            .any(|(n, c)| n.contains("conflict-android") && *c == Some(2));
        let lost = reject_code(&edit) == Some(RejectCode::ConflictLost);
        assert!(copy ^ lost, "delete first: {delete_first}");
        assert_eq!(reject_code(&del), None);
    }
    // Android deletes, Windows edits: the file stays with Windows' content.
    for delete_first in [true, false] {
        let mut hub = Hub::new();
        hub.create_file(U, id(1), None, "x.txt", 1);
        if delete_first {
            hub.one(A, id(1), Op::Delete, 1);
            hub.edit(W, id(1), 2, 1);
        } else {
            hub.edit(W, id(1), 2, 1);
            let del = hub.one(A, id(1), Op::Delete, 1);
            assert_eq!(
                reject_code(&del),
                Some(RejectCode::DeleteEditedConcurrently)
            );
        }
        assert_eq!(
            hub.live(),
            vec![("x.txt".to_owned(), Some(2))],
            "delete first: {delete_first}"
        );
    }
}

#[test]
fn deletes_purges_replays_and_unknowns() {
    let mut hub = Hub::new();
    hub.create_dir(U, id(1), None, "d");
    hub.create_file(U, id(2), Some(id(1)), "f", 1);
    let not_empty = hub.one(W, id(1), Op::Delete, 1);
    assert_eq!(reject_code(&not_empty), Some(RejectCode::DeleteNotEmpty));
    hub.one(W, id(2), Op::Delete, 2);
    let concurrent = hub.one(A, id(2), Op::Delete, 2);
    assert!(
        matches!(concurrent[..], [Event::Accept { .. }]),
        "a concurrent delete is recorded"
    );
    assert_eq!(hub.state.entry(&id(2)).unwrap().ver_exist.by, A);
    let seen = hub.state.entry(&id(2)).unwrap().ver_exist.seq.get();
    assert!(
        hub.one(U, id(2), Op::Delete, seen).is_empty(),
        "a delete that saw it adds nothing"
    );
    hub.edit(U, id(9), 1, 0);
    assert_eq!(
        reject_code(&hub.edit(U, id(9), 1, 0)),
        Some(RejectCode::EntryUnknown)
    );
    // Purge only the confirmed version (I5).
    hub.create_file(U, id(3), None, "p", 5);
    let created = hub.state.entry(&id(3)).unwrap().ver_content.seq.get();
    hub.edit(W, id(3), 6, created);
    let newer = hub.one(U, id(3), Op::Purge, created);
    assert_eq!(reject_code(&newer), Some(RejectCode::PurgeNewerVersion));
    let current = hub.state.entry(&id(3)).unwrap().ver_content.seq.get();
    let purged = hub.one(U, id(3), Op::Purge, current);
    assert!(matches!(purged[..], [Event::Purge { .. }]));
    assert_eq!(hub.state.blob_refs(&BlobId::from_bytes([6; 32])), 0);
    assert_eq!(
        reject_code(&hub.edit(U, id(3), 7, current)),
        Some(RejectCode::EntryPurged)
    );
    // A replayed proposal gets its verdict; an unknown device gets a batch_reject.
    let p = hub.proposal(id(1), Op::Delete, 1);
    let first = hub.send(W, hub.state.head(), vec![p.clone()]);
    let again = hub.send(W, hub.state.head(), vec![p]);
    assert!(matches!(again[..], [Event::Verdict { of_seq, .. }] if of_seq == first[0].seq()));
    let stranger = DeviceId::from_bytes([7; 32]);
    let p = hub.proposal(id(1), Op::Delete, 1);
    assert!(matches!(
        hub.send(stranger, 0, vec![p])[..],
        [Event::BatchReject {
            code: RejectCode::BatchUnknownDevice,
            ..
        }]
    ));
}

#[test]
fn a_forgotten_old_proposal_is_stale() {
    let mut hub = Hub::new();
    hub.create_file(W, id(1), None, "f", 1);
    hub.edit(W, id(1), 2, 1);
    let accepted = hub.state.head();
    // An older W proposal with a new id but the old base arrives after W's newer edit.
    assert_eq!(
        reject_code(&hub.edit(W, id(1), 3, 1)),
        Some(RejectCode::ProposalStale)
    );
    assert_eq!(reject_code(&hub.edit(W, id(1), 3, accepted)), None);
}

#[test]
fn moves_follow_name_priority_and_never_resurrect() {
    let mut hub = Hub::new();
    hub.create_dir(U, id(1), None, "a");
    hub.create_dir(U, id(2), None, "b");
    hub.create_file(A, id(3), Some(id(1)), "f", 1);
    let mv = |parent, n: &str| Op::Move {
        parent,
        name: name(n),
    };
    hub.one(A, id(3), mv(Some(id(2)), "f"), 3);
    let u = hub.one(U, id(3), mv(None, "g"), 3);
    assert_eq!(
        reject_code(&u),
        None,
        "Ubuntu outranks the concurrent Android move"
    );
    let w = hub.one(W, id(3), mv(Some(id(1)), "h"), 3);
    assert_eq!(reject_code(&w), Some(RejectCode::NameLost));
    assert_eq!(hub.live().iter().filter(|(n, _)| n == "g").count(), 1);
    let cycle = hub.one(U, id(1), mv(Some(id(1)), "a"), 1);
    assert_eq!(reject_code(&cycle), Some(RejectCode::MoveCycle));
    hub.create_dir(U, id(4), Some(id(1)), "inner");
    let into_child = hub.one(U, id(1), mv(Some(id(4)), "a"), hub.state.head());
    assert_eq!(reject_code(&into_child), Some(RejectCode::MoveCycle));
    let missing = hub.one(U, id(3), mv(Some(id(9)), "g"), hub.state.head());
    assert_eq!(reject_code(&missing), Some(RejectCode::MoveParent));
    // Into a taken name: the moved entry is renamed, the holder keeps its name.
    hub.create_file(U, id(5), None, "G", 2);
    let head = hub.state.head();
    let taken = hub.one(W, id(5), mv(Some(id(2)), "x"), head);
    assert_eq!(reject_code(&taken), None);
    let head = hub.state.head();
    let clash = hub.one(U, id(5), mv(None, "G"), head);
    assert_eq!(
        hub.state.entry(&id(3)).unwrap().name.as_str(),
        "g",
        "the holder keeps it"
    );
    assert!(matches!(
        clash[..],
        [Event::Accept {
            renamed_for_collision: true,
            ..
        }]
    ));
    hub.one(U, id(3), Op::Delete, hub.state.head());
    let gone = hub.one(U, id(3), mv(None, "z"), hub.state.head());
    assert_eq!(reject_code(&gone), Some(RejectCode::MoveDeleted));
}

#[test]
fn concurrent_creates_merge_dirs_join_duplicates_and_rank_names() {
    let mut hub = Hub::new();
    // Two concurrent directories with the same key merge into the first.
    hub.create_dir(A, id(1), None, "Docs");
    let p = hub.proposal(
        id(2),
        Op::Create {
            parent: None,
            name: name("docs"),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![],
        },
        0,
    );
    let merged = hub.send(U, 0, vec![p]);
    assert!(
        matches!(merged[..], [Event::Reject { code: RejectCode::CreateMergedDir, existing: Some(e), .. }] if e == id(1))
    );
    assert_eq!(hub.state.alias(&id(2)), Some(id(1)));
    // Same content: joined to the existing entry.
    hub.create_file(A, id(3), None, "same.txt", 4);
    let p = hub.proposal(
        id(4),
        Op::Create {
            parent: None,
            name: name("SAME.txt"),
            kind: EntryKind::File,
            content: Some(content(4)),
            unseen: vec![],
        },
        0,
    );
    assert_eq!(
        reject_code(&hub.send(W, 0, vec![p])),
        Some(RejectCode::CreateDuplicate)
    );
    // Different content, Ubuntu wins: the Android entry is renamed, Ubuntu keeps the name.
    hub.create_file(A, id(5), None, "n.txt", 5);
    let p = hub.proposal(
        id(6),
        Op::Create {
            parent: None,
            name: name("n.txt"),
            kind: EntryKind::File,
            content: Some(content(6)),
            unseen: vec![],
        },
        0,
    );
    let events = hub.send(U, 0, vec![p]);
    assert!(
        matches!(events[..], [Event::RenameForCollision { entry, .. }, Event::Accept { renamed_for_collision: false, .. }] if entry == id(5))
    );
    assert_eq!(hub.state.entry(&id(6)).unwrap().name.as_str(), "n.txt");
    assert!(
        hub.state
            .entry(&id(5))
            .unwrap()
            .name
            .as_str()
            .starts_with("n.conflict-android-")
    );
    // A sender that had seen the holder gets the conflict name itself.
    let head = hub.state.head();
    let p = hub.proposal(
        id(7),
        Op::Create {
            parent: None,
            name: name("N.TXT"),
            kind: EntryKind::File,
            content: Some(content(7)),
            unseen: vec![],
        },
        0,
    );
    let seen = hub.send(U, head, vec![p]);
    assert!(matches!(
        seen[..],
        [Event::Accept {
            renamed_for_collision: true,
            ..
        }]
    ));
    assert!(
        hub.state
            .entry(&id(7))
            .unwrap()
            .name
            .as_str()
            .starts_with("N.conflict-ubuntu-")
    );
    // `unseen` makes an already-applied holder concurrent again.
    hub.create_file(U, id(8), None, "u.txt", 8);
    let head = hub.state.head();
    let p = hub.proposal(
        id(9),
        Op::Create {
            parent: None,
            name: name("u.txt"),
            kind: EntryKind::File,
            content: Some(content(9)),
            unseen: vec![id(8)],
        },
        0,
    );
    let unseen = hub.send(A, head, vec![p]);
    assert!(
        matches!(
            unseen[..],
            [Event::Accept {
                renamed_for_collision: true,
                ..
            }]
        ),
        "Android loses to Ubuntu"
    );
    let reuse = hub.proposal(
        id(3),
        Op::Create {
            parent: None,
            name: name("x"),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![],
        },
        0,
    );
    assert_eq!(
        reject_code(&hub.send(U, hub.state.head(), vec![reuse])),
        Some(RejectCode::EntryExists)
    );
    let bad = hub.proposal(
        id(10),
        Op::Create {
            parent: None,
            name: name("x"),
            kind: EntryKind::Dir,
            content: Some(content(1)),
            unseen: vec![],
        },
        0,
    );
    assert_eq!(
        reject_code(&hub.send(U, hub.state.head(), vec![bad])),
        Some(RejectCode::BatchInvalid)
    );
}

#[test]
fn creating_or_editing_inside_deleted_directories_restores_them() {
    let mut hub = Hub::new();
    hub.create_dir(U, id(1), None, "top");
    hub.create_dir(U, id(2), Some(id(1)), "mid");
    hub.create_file(U, id(3), Some(id(2)), "f", 1);
    let head = hub.state.head();
    for entry in [id(3), id(2), id(1)] {
        hub.one(W, entry, Op::Delete, head);
    }
    let deleted_at = hub.state.entry(&id(3)).unwrap().ver_exist.seq.get();
    // Someone reuses the top name meanwhile: the restored directory is renamed.
    hub.create_dir(A, id(4), None, "TOP");
    // W restores the file it deleted and edits it: its exist base is its own delete.
    let mut p = hub.proposal(
        id(3),
        Op::Edit {
            content: content(2),
        },
        head,
    );
    p.base_exist = deleted_at;
    let restored = hub.send(W, hub.state.head(), vec![p]);
    let undeletes = restored
        .iter()
        .filter(|e| matches!(e, Event::Undelete { .. }))
        .count();
    assert_eq!(undeletes, 2);
    assert!(
        hub.state
            .entry(&id(1))
            .unwrap()
            .name
            .as_str()
            .starts_with("top.conflict-windows-")
    );
    assert_eq!(hub.live().iter().filter(|(_, c)| *c == Some(2)).count(), 1);
    // A create under a deleted directory restores it too; under a purged one it fails.
    let head = hub.state.head();
    hub.one(U, id(3), Op::Delete, head);
    hub.one(U, id(2), Op::Delete, head);
    let p = hub.proposal(
        id(5),
        Op::Create {
            parent: Some(id(2)),
            name: name("new"),
            kind: EntryKind::File,
            content: Some(content(5)),
            unseen: vec![],
        },
        0,
    );
    let events = hub.send(A, hub.state.head(), vec![p]);
    assert!(matches!(
        events[..],
        [Event::Undelete { .. }, Event::Accept { .. }]
    ));
    let head = hub.state.head();
    hub.one(U, id(5), Op::Delete, head);
    hub.one(U, id(3), Op::Delete, head);
    hub.one(U, id(2), Op::Delete, head);
    let base = hub.state.entry(&id(2)).unwrap().ver_content.seq.get();
    hub.one(U, id(2), Op::Purge, base);
    let p = hub.proposal(
        id(6),
        Op::Create {
            parent: Some(id(2)),
            name: name("late"),
            kind: EntryKind::File,
            content: Some(content(6)),
            unseen: vec![],
        },
        0,
    );
    assert_eq!(
        reject_code(&hub.send(A, hub.state.head(), vec![p])),
        Some(RejectCode::CreateParent)
    );
}

/// Found by the E4 model: U deletes, W edits, A deletes, all concurrent. In the order
/// A, U, W the second delete used to vanish and W's edit, beating only A, resurrected the
/// file although Ubuntu outranks Windows.
#[test]
fn a_concurrent_second_delete_still_outranks_a_later_edit() {
    let mut hub = Hub::new();
    hub.create_file(U, id(1), None, "f", 1);
    hub.one(A, id(1), Op::Delete, 1);
    hub.one(U, id(1), Op::Delete, 1);
    let edit = hub.edit(W, id(1), 2, 1);
    assert_eq!(reject_code(&edit), Some(RejectCode::ConflictLost));
    assert_eq!(hub.state.entry(&id(1)).unwrap().status, Status::Deleted);
}

/// Found by E4b: W and A create the same file concurrently with U's different `a.txt`. If
/// W's copy was already given a conflict name, A's identical copy still joins it.
#[test]
fn a_concurrent_twin_joins_even_after_a_collision_renamed_it() {
    let mut hub = Hub::new();
    let create = |n: &str, c| Op::Create {
        parent: None,
        name: name(n),
        kind: EntryKind::File,
        content: Some(content(c)),
        unseen: vec![],
    };
    let p = hub.proposal(id(1), create("a.txt", 34), 0);
    hub.send(U, 0, vec![p]);
    let p = hub.proposal(id(2), create("a.txt", 7), 0);
    let w = hub.send(W, 0, vec![p]);
    assert!(matches!(
        w[..],
        [Event::Accept {
            renamed_for_collision: true,
            requested_name: Some(_),
            ..
        }]
    ));
    assert_eq!(
        hub.state
            .history(&id(2))
            .unwrap()
            .created_as
            .as_ref()
            .map(Name::as_str),
        Some("a.txt")
    );
    let p = hub.proposal(id(3), create("A.TXT", 7), 0);
    let a = hub.send(A, 0, vec![p]);
    assert!(
        matches!(a[..], [Event::Reject { code: RejectCode::CreateDuplicate, existing: Some(e), .. }] if e == id(2))
    );
    assert_eq!(hub.live().len(), 2);
}

/// A child created in the same batch as its merged directory, or later moved into it, lands in
/// the surviving directory through the alias (ADR-003 §5.2).
#[test]
fn children_of_a_merged_directory_follow_its_alias() {
    let mut hub = Hub::new();
    hub.create_dir(W, id(1), None, "d");
    let dir = hub.proposal(
        id(2),
        Op::Create {
            parent: None,
            name: name("D"),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![],
        },
        0,
    );
    let child = hub.proposal(
        id(3),
        Op::Create {
            parent: Some(id(2)),
            name: name("a.txt"),
            kind: EntryKind::File,
            content: Some(content(5)),
            unseen: vec![],
        },
        0,
    );
    let events = hub.send(U, 0, vec![dir, child]);
    assert!(matches!(
        events[..],
        [
            Event::Reject {
                code: RejectCode::CreateMergedDir,
                ..
            },
            Event::Accept { .. }
        ]
    ));
    assert_eq!(hub.state.entry(&id(3)).unwrap().parent, Some(id(1)));
    hub.create_file(U, id(4), None, "b.txt", 6);
    let head = hub.state.head();
    let moved = hub.one(
        U,
        id(4),
        Op::Move {
            parent: Some(id(2)),
            name: name("b.txt"),
        },
        head,
    );
    assert!(matches!(moved[..], [Event::Accept { .. }]), "{moved:?}");
    assert_eq!(hub.state.entry(&id(4)).unwrap().parent, Some(id(1)));
}

/// The sender's directory was merged (it had `d` in its log but not on its disk, so `unseen`):
/// it never saw the surviving directory's files either, so a same-key, same-content file there
/// is a concurrent twin even if the hub log already had it when the batch was built.
#[test]
fn a_file_in_a_merged_directory_joins_its_twin() {
    let mut hub = Hub::new();
    hub.create_dir(U, id(1), None, "d");
    hub.create_file(U, id(2), Some(id(1)), "a.txt", 5);
    let applied = hub.state.head();
    let dir = hub.proposal(
        id(3),
        Op::Create {
            parent: None,
            name: name("D"),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![id(1)],
        },
        0,
    );
    let child = hub.proposal(
        id(4),
        Op::Create {
            parent: Some(id(3)),
            name: name("A.txt"),
            kind: EntryKind::File,
            content: Some(content(5)),
            unseen: vec![],
        },
        0,
    );
    let events = hub.send(W, applied, vec![dir, child]);
    assert!(
        matches!(
            events[..],
            [
                Event::Reject {
                    code: RejectCode::CreateMergedDir,
                    ..
                },
                Event::Reject {
                    code: RejectCode::CreateDuplicate,
                    existing: Some(e),
                    ..
                }
            ] if e == id(2)
        ),
        "{events:?}"
    );
}

/// ADR-003 §5.2 step 2: Ubuntu holding `a` and `A` sends both in one batch. Its own creations
/// are never concurrent, so the second gets a conflict name instead of being merged into the
/// first (two directories) or joined (two files with the same content).
#[test]
fn same_key_names_from_one_sender_are_renamed_not_merged() {
    for kind in [EntryKind::Dir, EntryKind::File] {
        let mut hub = Hub::new();
        let content = (kind == EntryKind::File).then(|| content(3));
        let make = |hub: &mut Hub, n: u8, s: &str| {
            hub.proposal(
                id(n),
                Op::Create {
                    parent: None,
                    name: name(s),
                    kind,
                    content,
                    unseen: vec![],
                },
                0,
            )
        };
        let (first, second) = (make(&mut hub, 1, "a"), make(&mut hub, 2, "A"));
        let events = hub.send(U, 0, vec![first, second]);
        assert!(
            matches!(
                events[..],
                [
                    Event::Accept { .. },
                    Event::Accept {
                        renamed_for_collision: true,
                        ..
                    }
                ]
            ),
            "{kind:?}: {events:?}"
        );
    }
}

/// Ubuntu sends `d` and `D`, both unseen-listing Windows' `d`: its `d` merges into Windows' `d`,
/// and from then on Ubuntu knows that directory, so its `D` is renamed, not merged too.
#[test]
fn a_sender_merged_into_a_directory_knows_it_for_the_rest_of_the_batch() {
    let mut hub = Hub::new();
    hub.create_dir(W, id(1), None, "d");
    let make = |hub: &mut Hub, n: u8, s: &str| {
        hub.proposal(
            id(n),
            Op::Create {
                parent: None,
                name: name(s),
                kind: EntryKind::Dir,
                content: None,
                unseen: vec![id(1)],
            },
            0,
        )
    };
    let (lower, upper) = (make(&mut hub, 2, "d"), make(&mut hub, 3, "D"));
    let events = hub.send(U, 1, vec![lower, upper]);
    assert!(
        matches!(
            events[..],
            [
                Event::Reject {
                    code: RejectCode::CreateMergedDir,
                    ..
                },
                Event::Accept {
                    renamed_for_collision: true,
                    ..
                }
            ]
        ),
        "{events:?}"
    );
}

#[test]
fn names_that_trade_places_in_one_batch_keep_the_names_the_sender_chose() {
    let mut hub = Hub::new();
    hub.create_file(U, id(1), None, "a", 1);
    hub.create_file(U, id(2), None, "b", 2);
    hub.create_file(U, id(3), None, "c", 3);
    let mv = |n: &str| Op::Move {
        parent: None,
        name: name(n),
    };
    // Windows swaps a and b (through a temporary name the hub never saw).
    let head = hub.state.head();
    let swap = vec![
        hub.proposal(id(1), mv("b"), head),
        hub.proposal(id(2), mv("a"), head),
    ];
    let events = hub.send(W, head, swap);
    assert_eq!(reject_code(&events), None);
    assert!(
        events.iter().all(|e| !matches!(
            e,
            Event::Accept {
                renamed_for_collision: true,
                ..
            }
        )),
        "{events:?}"
    );
    assert_eq!(
        hub.live(),
        [
            ("a".into(), Some(2)),
            ("b".into(), Some(1)),
            ("c".into(), Some(3))
        ]
    );
    // A cycle of three from Android, after Ubuntu's own rename of c.
    let head = hub.state.head();
    let cycle = vec![
        hub.proposal(id(1), mv("c"), head),
        hub.proposal(id(3), mv("a"), head),
        hub.proposal(id(2), mv("b"), head),
    ];
    assert_eq!(reject_code(&hub.send(A, head, cycle)), None);
    assert_eq!(
        hub.live(),
        [
            ("a".into(), Some(3)),
            ("b".into(), Some(2)),
            ("c".into(), Some(1))
        ]
    );
}

#[test]
fn a_holder_whose_own_move_fails_keeps_the_conflict_name() {
    let mut hub = Hub::new();
    hub.create_file(U, id(1), None, "a", 1);
    hub.create_file(U, id(2), None, "b", 2);
    let head = hub.state.head();
    // Ubuntu renames b first; Android's swap was made from the older state.
    hub.one(
        U,
        id(2),
        Op::Move {
            parent: None,
            name: name("b2"),
        },
        head,
    );
    hub.one(
        U,
        id(2),
        Op::Move {
            parent: None,
            name: name("b"),
        },
        hub.state.head(),
    );
    let swap = vec![
        hub.proposal(
            id(1),
            Op::Move {
                parent: None,
                name: name("b"),
            },
            head,
        ),
        hub.proposal(
            id(2),
            Op::Move {
                parent: None,
                name: name("a"),
            },
            head,
        ),
    ];
    let events = hub.send(A, head, swap);
    assert_eq!(reject_code(&events), Some(RejectCode::NameLost));
    // Both versions are still there; b's holder stepped aside under a conflict name.
    let live = hub.live();
    assert_eq!(live.len(), 2, "{live:?}");
    assert!(live.contains(&("b".into(), Some(1))), "{live:?}");
    assert!(live[1].0.starts_with("b.conflict-ubuntu-"), "{live:?}");
    assert_eq!(live[1].1, Some(2), "{live:?}");
}

#[test]
fn a_collision_rename_by_the_hub_is_no_rival_for_a_later_move() {
    let mut hub = Hub::new();
    // Android's n.txt is renamed by the hub for Ubuntu's concurrent create.
    hub.create_file(A, id(5), None, "n.txt", 5);
    let p = hub.proposal(
        id(6),
        Op::Create {
            parent: None,
            name: name("n.txt"),
            kind: EntryKind::File,
            content: Some(content(6)),
            unseen: vec![],
        },
        0,
    );
    hub.send(U, 0, vec![p]);
    // Windows, which saw only Android's create, renames the file: nobody chose the hub's name.
    let w = hub.one(
        W,
        id(5),
        Op::Move {
            parent: None,
            name: name("m.txt"),
        },
        1,
    );
    assert_eq!(reject_code(&w), None);
    assert_eq!(hub.state.entry(&id(5)).unwrap().name.as_str(), "m.txt");
}

/// The step-aside of a swap stays nobody's choice after the swap's own moves land: who wins a
/// concurrent rename does not depend on arrival order (I4b, code review of D49).
#[test]
fn a_swap_and_a_concurrent_rename_end_the_same_in_both_orders() {
    let mv = |n: &str| Op::Move {
        parent: None,
        name: name(n),
    };
    let mut ends = Vec::new();
    for android_first in [true, false] {
        let mut hub = Hub::new();
        hub.create_file(U, id(1), None, "a", 1);
        hub.create_file(U, id(2), None, "b", 2);
        let base = hub.state.head();
        let swap = vec![
            hub.proposal(id(2), mv("a"), base),
            hub.proposal(id(1), mv("b"), base),
        ];
        let rename = vec![hub.proposal(id(1), mv("c"), base)];
        if android_first {
            hub.send(A, base, swap);
            hub.send(W, base, rename);
        } else {
            hub.send(W, base, rename);
            hub.send(A, base, swap);
        }
        ends.push(hub.live());
    }
    assert_eq!(ends[0], ends[1]);
    // Windows outranks Android for X's name.
    assert!(ends[0].contains(&("c".into(), Some(1))), "{:?}", ends[0]);
}

/// A create collision's rename of the holder is not a rival either, after a later real move.
#[test]
fn a_collision_rename_stays_no_rival_after_a_later_move() {
    let mut hub = Hub::new();
    hub.create_file(A, id(5), None, "n.txt", 5);
    let p = hub.proposal(
        id(6),
        Op::Create {
            parent: None,
            name: name("n.txt"),
            kind: EntryKind::File,
            content: Some(content(6)),
            unseen: vec![],
        },
        0,
    );
    hub.send(U, 0, vec![p]);
    // Android itself renames its file afterwards (a real choice, after the hub's rename).
    let head = hub.state.head();
    hub.one(
        A,
        id(5),
        Op::Move {
            parent: None,
            name: name("k.txt"),
        },
        head,
    );
    // Windows saw only the first create: Android's later move is its rival, the hub's rename
    // is not, and Windows outranks Android.
    let w = hub.one(
        W,
        id(5),
        Op::Move {
            parent: None,
            name: name("m.txt"),
        },
        1,
    );
    assert_eq!(reject_code(&w), None);
    assert_eq!(hub.state.entry(&id(5)).unwrap().name.as_str(), "m.txt");
}
