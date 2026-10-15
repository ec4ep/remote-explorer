#![cfg(test)]
//! Member reconcile (ADR-003 §2-§3), one test per rule. Expectations come from the scenario:
//! what the user did on disk and what the hub decided.
use cpfs_core_types::{CivilDateTime, DeviceId, DeviceKind};
use cpfs_index::{
    Batch, BatchId, BlobId, Canonical, Content, EntryId, EntryKind, EntryState, Event, Mark, Op,
    Proposal, ProposalId, Seq, Sha256, Status, Synced,
};
use cpfs_path_model::Name;
use cpfs_sync_engine::{
    AfterReject, ContentStep, Disk, Members, NameStep, Observed, Plan, arbitrate, on_accept,
    on_reject, reconcile, unseen,
};

const U: DeviceId = DeviceId::from_bytes([1; 32]);
const W: DeviceId = DeviceId::from_bytes([2; 32]);

fn content(n: u8) -> Content {
    Content {
        blob: BlobId::from_bytes([n; 32]),
        sha256: Sha256::from_bytes([n; 32]),
        size: 1,
        mtime_ms: 0,
    }
}
fn sha(n: u8) -> Sha256 {
    Sha256::from_bytes([n; 32])
}
fn name(s: &str) -> Name {
    Name::parse(s).unwrap()
}
fn mark(seq: u64) -> Mark {
    Mark {
        seq: Seq::new(seq).unwrap(),
        by: U,
    }
}
fn file(n: &str, c: u8, seqs: [u64; 3], status: Status) -> EntryState {
    EntryState {
        parent: None,
        name: name(n),
        kind: EntryKind::File,
        status,
        content: Some(content(c)),
        ver_content: mark(seqs[0]),
        ver_name: mark(seqs[1]),
        ver_exist: mark(seqs[2]),
    }
}
fn seen(n: &str, c: u8) -> Disk {
    Disk::Present(Observed {
        kind: EntryKind::File,
        parent: None,
        name: name(n),
        sha256: Some(sha(c)),
    })
}
fn plan(content: ContentStep, name: NameStep) -> Plan {
    Plan { content, name }
}

#[test]
fn a_disk_that_matches_layer_b_follows_the_canonical_state() {
    let synced = Synced::of(&file("a.txt", 1, [1, 1, 1], Status::Live));
    let edited = file("a.txt", 2, [5, 1, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&edited), Some(&synced), &seen("a.txt", 1), false),
        plan(
            ContentStep::Fetch {
                content: content(2),
                expect: Some(sha(1))
            },
            NameStep::None
        )
    );
    let deleted = file("a.txt", 1, [1, 1, 6], Status::Deleted);
    assert_eq!(
        reconcile(Some(&deleted), Some(&synced), &seen("a.txt", 1), false).content,
        ContentStep::Remove {
            expect: Some(sha(1))
        }
    );
    let moved = file("b.txt", 1, [1, 7, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&moved), Some(&synced), &seen("a.txt", 1), false),
        plan(
            ContentStep::None,
            NameStep::Relocate {
                parent: None,
                name: name("b.txt")
            }
        )
    );
    // Nothing new: nothing to do.
    let same = file("a.txt", 1, [1, 1, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&same), Some(&synced), &seen("a.txt", 1), false),
        plan(ContentStep::None, NameStep::None)
    );
}

#[test]
fn a_disk_that_differs_from_layer_b_is_proposed_with_bases_from_layer_b() {
    let synced = Synced::of(&file("a.txt", 1, [3, 2, 1], Status::Live));
    // The canonical state moved on meanwhile: the bases still come from layer (b), so the hub
    // sees the concurrent change (ADR-003 §3).
    let canonical = file("a.txt", 9, [8, 2, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&canonical), Some(&synced), &seen("a.txt", 4), false),
        plan(
            ContentStep::ProposeEdit {
                sha256: sha(4),
                base_content: 3,
                base_exist: 1
            },
            NameStep::None
        )
    );
    assert_eq!(
        reconcile(Some(&canonical), Some(&synced), &Disk::Absent, false),
        plan(
            ContentStep::ProposeDelete {
                base_content: 3,
                base_exist: 1
            },
            NameStep::None
        )
    );
    // A case-only rename is a rename.
    assert_eq!(
        reconcile(Some(&canonical), Some(&synced), &seen("A.txt", 1), false).name,
        NameStep::ProposeMove {
            parent: None,
            name: name("A.txt"),
            base_name: 2
        }
    );
}

#[test]
fn a_local_edit_is_never_trashed_by_a_canonical_delete() {
    let synced = Synced::of(&file("a.txt", 1, [1, 1, 1], Status::Live));
    let deleted = file("a.txt", 1, [1, 1, 6], Status::Deleted);
    assert_eq!(
        reconcile(Some(&deleted), Some(&synced), &seen("a.txt", 2), false).content,
        ContentStep::ProposeEdit {
            sha256: sha(2),
            base_content: 1,
            base_exist: 1
        }
    );
}

#[test]
fn unknown_disk_and_in_flight_proposals_wait() {
    let synced = Synced::of(&file("a.txt", 1, [1, 1, 1], Status::Live));
    let deleted = file("a.txt", 1, [1, 1, 6], Status::Deleted);
    let wait = plan(ContentStep::Wait, NameStep::Wait);
    assert_eq!(
        reconcile(Some(&deleted), Some(&synced), &Disk::Unknown, false),
        wait
    );
    let live = file("a.txt", 1, [1, 1, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&live), None, &Disk::Unknown, false).content,
        ContentStep::Wait
    );
    // Neither layer knows the entry: nothing to wait for.
    assert_eq!(
        reconcile(None, None, &Disk::Unknown, false),
        plan(ContentStep::None, NameStep::None)
    );
    assert_eq!(
        reconcile(Some(&live), Some(&synced), &Disk::Absent, true).content,
        ContentStep::Wait
    );
    assert_eq!(
        reconcile(Some(&live), Some(&synced), &seen("b.txt", 1), true).name,
        NameStep::Wait
    );
}

#[test]
fn a_local_change_equal_to_the_canonical_value_is_adopted() {
    let synced = Synced::of(&file("a.txt", 1, [1, 1, 1], Status::Live));
    let canonical = file("b.txt", 2, [4, 5, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&canonical), Some(&synced), &seen("b.txt", 2), false),
        plan(ContentStep::Adopt, NameStep::Adopt)
    );
    let deleted = file("a.txt", 1, [1, 1, 6], Status::Deleted);
    assert_eq!(
        reconcile(Some(&deleted), Some(&synced), &Disk::Absent, false).content,
        ContentStep::Adopt
    );
}

#[test]
fn entries_new_to_this_disk_are_placed_and_dead_ones_ignored() {
    let live = file("a.txt", 3, [2, 2, 2], Status::Live);
    assert_eq!(
        reconcile(Some(&live), None, &Disk::Absent, false).content,
        ContentStep::Fetch {
            content: content(3),
            expect: None
        }
    );
    let mut dir = live.clone();
    dir.kind = EntryKind::Dir;
    dir.content = None;
    assert_eq!(
        reconcile(Some(&dir), None, &Disk::Absent, false).content,
        ContentStep::MakeDir
    );
    let deleted = file("a.txt", 3, [2, 2, 4], Status::Deleted);
    assert_eq!(
        reconcile(Some(&deleted), None, &Disk::Absent, false),
        plan(ContentStep::None, NameStep::None)
    );
    // A synced delete undone by the canonical state comes back.
    let mut gone = Synced::of(&deleted);
    gone.live = false;
    let undeleted = file("a.txt", 3, [2, 2, 9], Status::Live);
    assert_eq!(
        reconcile(Some(&undeleted), Some(&gone), &Disk::Absent, false).content,
        ContentStep::Fetch {
            content: content(3),
            expect: None
        }
    );
}

#[test]
fn another_kind_at_the_same_identity_is_not_this_entry() {
    let synced = Synced::of(&file("a", 1, [1, 1, 1], Status::Live));
    let dir = Disk::Present(Observed {
        kind: EntryKind::Dir,
        parent: None,
        name: name("a"),
        sha256: None,
    });
    let live = file("a", 1, [1, 1, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&live), Some(&synced), &dir, false).content,
        ContentStep::ProposeDelete {
            base_content: 1,
            base_exist: 1
        }
    );
}

fn members() -> Members {
    Members::new([(U, DeviceKind::Ubuntu), (W, DeviceKind::Windows)])
}
fn send(hub: &mut Canonical, device: DeviceId, n: u8, proposal: Proposal) -> Vec<Event> {
    let batch = Batch {
        id: BatchId::from_bytes([n; 16]),
        device,
        applied_seq: hub.head(),
        proposals: vec![proposal],
    };
    let time = CivilDateTime::new(2026, 10, 15, 9, 30, 0).unwrap();
    arbitrate(hub, &batch, &members(), time).unwrap()
}
fn accepted(events: &[Event]) -> (&EntryState, Option<&Name>) {
    match events {
        [
            Event::Accept {
                state,
                requested_name,
                ..
            },
        ] => (state, requested_name.as_ref()),
        other => panic!("expected one accept, got {other:?}"),
    }
}

/// I8 on the member side: W creates, edits again after the accept, and the second edit goes
/// out as a follow-up on the accepted `seq`, so the hub records no conflict.
#[test]
fn a_follow_up_edit_after_an_accept_is_based_on_the_accepted_seq() {
    let mut hub = Canonical::new();
    let entry = EntryId::from_bytes([7; 16]);
    let create = Proposal {
        id: ProposalId::from_bytes([1; 32]),
        entry,
        op: Op::Create {
            parent: None,
            name: name("a.txt"),
            kind: EntryKind::File,
            content: Some(content(1)),
            unseen: vec![],
        },
        base_content: 0,
        base_exist: 0,
        base_name: 0,
    };
    let events = send(&mut hub, W, 1, create.clone());
    let (state, requested) = accepted(&events);
    let synced = on_accept(None, &create, state, requested);
    assert_eq!(synced, Synced::of(state));
    // Meanwhile the user saved new content.
    let step = reconcile(hub.entry(&entry), Some(&synced), &seen("a.txt", 2), false);
    let ContentStep::ProposeEdit {
        base_content,
        base_exist,
        ..
    } = step.content
    else {
        panic!("expected an edit, got {step:?}");
    };
    let edit = Proposal {
        id: ProposalId::from_bytes([2; 32]),
        entry,
        op: Op::Edit {
            content: content(2),
        },
        base_content,
        base_exist,
        base_name: synced.name_seq,
    };
    let events = send(&mut hub, W, 2, edit.clone());
    let (state, _) = accepted(&events);
    let synced = on_accept(Some(&synced), &edit, state, None);
    assert_eq!(synced.sha256, Some(sha(2)));
    assert_eq!(
        reconcile(hub.entry(&entry), Some(&synced), &seen("a.txt", 2), false),
        plan(ContentStep::None, NameStep::None)
    );
}

/// The hub gave the create another name: layer (b) keeps the asked name, so reconcile moves the
/// file on disk to the hub's name instead of proposing the asked name again.
#[test]
fn a_create_renamed_by_the_hub_is_moved_to_the_hub_name() {
    let mut hub = Canonical::new();
    let first = Proposal {
        id: ProposalId::from_bytes([1; 32]),
        entry: EntryId::from_bytes([1; 16]),
        op: Op::Create {
            parent: None,
            name: name("a.txt"),
            kind: EntryKind::File,
            content: Some(content(1)),
            unseen: vec![],
        },
        base_content: 0,
        base_exist: 0,
        base_name: 0,
    };
    send(&mut hub, U, 1, first);
    // W had not seen U's file and creates the same name with other content.
    let entry = EntryId::from_bytes([2; 16]);
    let second = Proposal {
        id: ProposalId::from_bytes([2; 32]),
        entry,
        op: Op::Create {
            parent: None,
            name: name("A.txt"),
            kind: EntryKind::File,
            content: Some(content(2)),
            unseen: vec![],
        },
        base_content: 0,
        base_exist: 0,
        base_name: 0,
    };
    let mut batch_hub = hub.clone();
    let batch = Batch {
        id: BatchId::from_bytes([2; 16]),
        device: W,
        applied_seq: 0,
        proposals: vec![second.clone()],
    };
    let time = CivilDateTime::new(2026, 10, 15, 9, 30, 0).unwrap();
    let events = arbitrate(&mut batch_hub, &batch, &members(), time).unwrap();
    let (state, requested) = accepted(&events);
    assert_eq!(requested, Some(&name("A.txt")));
    assert_ne!(state.name, name("A.txt"));
    let synced = on_accept(None, &second, state, requested);
    assert_eq!(
        reconcile(
            batch_hub.entry(&entry),
            Some(&synced),
            &seen("A.txt", 2),
            false
        ),
        plan(
            ContentStep::None,
            NameStep::Relocate {
                parent: None,
                name: state.name.clone()
            }
        )
    );
}

#[test]
fn a_rename_is_proposed_while_new_content_comes_in_and_waits_behind_an_edit() {
    let synced = Synced::of(&file("a.txt", 1, [3, 2, 1], Status::Live));
    let canonical = file("a.txt", 9, [8, 2, 1], Status::Live);
    assert_eq!(
        reconcile(Some(&canonical), Some(&synced), &seen("b.txt", 1), false),
        plan(
            ContentStep::Fetch {
                content: content(9),
                expect: Some(sha(1))
            },
            NameStep::ProposeMove {
                parent: None,
                name: name("b.txt"),
                base_name: 2
            }
        )
    );
    assert_eq!(
        reconcile(Some(&canonical), Some(&synced), &seen("b.txt", 4), false).name,
        NameStep::Wait
    );
}

/// A small hub: proposals go through the real `arbitrate`.
struct Hub(Canonical, u8);

impl Hub {
    fn propose(&mut self, device: DeviceId, entry: EntryId, op: Op, bases: [u64; 3]) -> Vec<Event> {
        self.1 += 1;
        let p = Proposal {
            id: ProposalId::from_bytes([self.1; 32]),
            entry,
            op,
            base_content: bases[0],
            base_exist: bases[1],
            base_name: bases[2],
        };
        let applied = self.0.head();
        let batch = Batch {
            id: BatchId::from_bytes([self.1; 16]),
            device,
            applied_seq: applied,
            proposals: vec![p],
        };
        let time = CivilDateTime::new(2026, 10, 15, 9, 30, 0).unwrap();
        arbitrate(&mut self.0, &batch, &members(), time).unwrap()
    }
    fn create(&mut self, device: DeviceId, entry: EntryId, n: &str, c: u8) -> Vec<Event> {
        let op = Op::Create {
            parent: None,
            name: name(n),
            kind: EntryKind::File,
            content: Some(content(c)),
            unseen: vec![],
        };
        self.propose(device, entry, op, [0, 0, 0])
    }
}
fn rejected(events: &[Event]) -> (cpfs_index::RejectCode, Option<EntryId>) {
    match events {
        [Event::Reject { code, existing, .. }] => (*code, *existing),
        other => panic!("expected one reject, got {other:?}"),
    }
}
fn op_proposal(entry: EntryId, op: Op, bases: [u64; 3]) -> Proposal {
    Proposal {
        id: ProposalId::from_bytes([0; 32]),
        entry,
        op,
        base_content: bases[0],
        base_exist: bases[1],
        base_name: bases[2],
    }
}

#[test]
fn a_losing_edit_is_kept_as_a_local_conflict_copy() {
    let mut hub = Hub(Canonical::new(), 0);
    let entry = EntryId::from_bytes([5; 16]);
    hub.create(U, entry, "a.txt", 1);
    hub.propose(
        U,
        entry,
        Op::Edit {
            content: content(2),
        },
        [1, 1, 1],
    );
    // W edited from seq 1 without seeing U's edit: U outranks W.
    let synced = Synced::of(&file("a.txt", 1, [1, 1, 1], Status::Live));
    let edit = Op::Edit {
        content: content(3),
    };
    let (code, _) = rejected(&hub.propose(W, entry, edit.clone(), [1, 1, 1]));
    assert_eq!(code, cpfs_index::RejectCode::ConflictLost);
    assert_eq!(
        on_reject(
            Some(&synced),
            &op_proposal(entry, edit, [1, 1, 1]),
            code,
            None
        ),
        AfterReject::KeepAsConflict
    );
    // Layer (b) dropped and the file moved away: the canonical version is placed again.
    assert_eq!(
        reconcile(hub.0.entry(&entry), None, &Disk::Absent, false).content,
        ContentStep::Fetch {
            content: content(2),
            expect: None
        }
    );
}

#[test]
fn a_losing_or_invalid_move_goes_back_to_the_canonical_place() {
    let mut hub = Hub(Canonical::new(), 0);
    let entry = EntryId::from_bytes([5; 16]);
    hub.create(U, entry, "a.txt", 1);
    let synced = Synced::of(hub.0.entry(&entry).unwrap());
    hub.propose(
        U,
        entry,
        Op::Move {
            parent: None,
            name: name("b.txt"),
        },
        [1, 1, 1],
    );
    let lost = Op::Move {
        parent: None,
        name: name("c.txt"),
    };
    let (code, _) = rejected(&hub.propose(W, entry, lost.clone(), [1, 1, 1]));
    assert_eq!(code, cpfs_index::RejectCode::NameLost);
    let AfterReject::Synced(next) = on_reject(
        Some(&synced),
        &op_proposal(entry, lost, [1, 1, 1]),
        code,
        None,
    ) else {
        panic!("expected a layer (b) update");
    };
    assert_eq!(
        reconcile(hub.0.entry(&entry), Some(&next), &seen("c.txt", 1), false).name,
        NameStep::Relocate {
            parent: None,
            name: name("b.txt")
        }
    );

    // A move into its own subtree leaves the canonical name `seq` unchanged: the place the
    // hub refused still goes back.
    let mut hub = Hub(Canonical::new(), 0);
    let dir = EntryId::from_bytes([6; 16]);
    let op = Op::Create {
        parent: None,
        name: name("d"),
        kind: EntryKind::Dir,
        content: None,
        unseen: vec![],
    };
    hub.propose(U, dir, op, [0, 0, 0]);
    let synced = Synced::of(hub.0.entry(&dir).unwrap());
    let cycle = Op::Move {
        parent: Some(dir),
        name: name("d"),
    };
    let (code, _) = rejected(&hub.propose(U, dir, cycle.clone(), [1, 1, 1]));
    assert_eq!(code, cpfs_index::RejectCode::MoveCycle);
    let AfterReject::Synced(next) = on_reject(
        Some(&synced),
        &op_proposal(dir, cycle, [1, 1, 1]),
        code,
        None,
    ) else {
        panic!("expected a layer (b) update");
    };
    let inside = Disk::Present(Observed {
        kind: EntryKind::Dir,
        parent: Some(dir),
        name: name("d"),
        sha256: None,
    });
    assert_eq!(
        reconcile(hub.0.entry(&dir), Some(&next), &inside, false).name,
        NameStep::Relocate {
            parent: None,
            name: name("d")
        }
    );
}

#[test]
fn a_concurrent_same_content_create_joins_the_entry_and_takes_its_spelling() {
    let mut hub = Hub(Canonical::new(), 0);
    let theirs = EntryId::from_bytes([1; 16]);
    let ours = EntryId::from_bytes([2; 16]);
    let op = Op::Create {
        parent: None,
        name: name("A.txt"),
        kind: EntryKind::File,
        content: Some(content(4)),
        unseen: vec![],
    };
    // Both created before seeing each other: W's batch was built at applied_seq 0.
    hub.create(U, theirs, "a.txt", 4);
    let p = op_proposal(ours, op, [0, 0, 0]);
    let batch = Batch {
        id: BatchId::from_bytes([9; 16]),
        device: W,
        applied_seq: 0,
        proposals: vec![p.clone()],
    };
    let time = CivilDateTime::new(2026, 10, 15, 9, 30, 0).unwrap();
    let events = arbitrate(&mut hub.0, &batch, &members(), time).unwrap();
    let (code, existing) = rejected(&events);
    assert_eq!(code, cpfs_index::RejectCode::CreateDuplicate);
    let state = hub.0.entry(&theirs).unwrap().clone();
    let AfterReject::Join { entry, synced } =
        on_reject(None, &p, code, existing.map(|id| (id, &state)))
    else {
        panic!("expected a join");
    };
    assert_eq!(entry, theirs);
    assert_eq!(
        reconcile(Some(&state), Some(&synced), &seen("A.txt", 4), false),
        plan(
            ContentStep::None,
            NameStep::Relocate {
                parent: None,
                name: name("a.txt")
            }
        )
    );
}

#[test]
fn a_losing_delete_places_the_current_version_again() {
    let mut hub = Hub(Canonical::new(), 0);
    let entry = EntryId::from_bytes([5; 16]);
    hub.create(W, entry, "a.txt", 1);
    hub.propose(
        U,
        entry,
        Op::Edit {
            content: content(2),
        },
        [1, 1, 1],
    );
    let (code, _) = rejected(&hub.propose(W, entry, Op::Delete, [1, 1, 1]));
    assert_eq!(code, cpfs_index::RejectCode::DeleteEditedConcurrently);
    assert_eq!(
        on_reject(None, &op_proposal(entry, Op::Delete, [1, 1, 1]), code, None),
        AfterReject::Refetch
    );
    assert_eq!(
        reconcile(hub.0.entry(&entry), None, &Disk::Absent, false).content,
        ContentStep::Fetch {
            content: content(2),
            expect: None
        }
    );
}

/// ADR-003 §7: W's editor kept version 1 in memory, sync replaced the file with U's version 2,
/// and the editor saved within 10 minutes. The save is based on version 1, so it conflicts and
/// U's version 2 is not silently overwritten.
#[test]
fn a_save_from_an_editor_holding_the_old_text_conflicts() {
    let mut hub = Hub(Canonical::new(), 0);
    let entry = EntryId::from_bytes([5; 16]);
    hub.create(W, entry, "a.txt", 1);
    let mut synced = Synced::of(hub.0.entry(&entry).unwrap());
    hub.propose(
        U,
        entry,
        Op::Edit {
            content: content(2),
        },
        [1, 1, 1],
    );
    synced.replaced(hub.0.entry(&entry).unwrap());
    let step = reconcile(hub.0.entry(&entry), Some(&synced), &seen("a.txt", 3), false);
    assert_eq!(
        step.content,
        ContentStep::ProposeEdit {
            sha256: sha(3),
            base_content: 1,
            base_exist: 1
        }
    );
    let (code, _) = rejected(&hub.propose(
        W,
        entry,
        Op::Edit {
            content: content(3),
        },
        [1, 1, 1],
    ));
    assert_eq!(code, cpfs_index::RejectCode::ConflictLost);
    // After 10 minutes the runtime clears the held base: a save is a follow-up edit again.
    synced.held_base = None;
    let step = reconcile(hub.0.entry(&entry), Some(&synced), &seen("a.txt", 3), false);
    assert_eq!(
        step.content,
        ContentStep::ProposeEdit {
            sha256: sha(3),
            base_content: 2,
            base_exist: 1
        }
    );
    // Taking new content (an accept) also ends the hold.
    synced.replaced(hub.0.entry(&entry).unwrap());
    synced.take_content(hub.0.entry(&entry).unwrap());
    assert_eq!(synced.held_base, None);
}

#[test]
fn unseen_lists_same_key_entries_missing_from_this_disk() {
    let mut hub = Hub(Canonical::new(), 0);
    let missing = EntryId::from_bytes([1; 16]);
    let here = EntryId::from_bytes([2; 16]);
    hub.create(U, missing, "a.txt", 1);
    hub.create(U, here, "b.txt", 1);
    let b_here = Synced::of(hub.0.entry(&here).unwrap());
    let layer_b = |id: EntryId| (id == here).then_some(&b_here);
    assert_eq!(unseen(&hub.0, None, &name("A.txt"), layer_b), vec![missing]);
    assert_eq!(unseen(&hub.0, None, &name("B.txt"), layer_b), vec![]);
    // Renamed to a.txt elsewhere but still under its old name here: on this disk, so seen.
    let mut old_name = Synced::of(hub.0.entry(&missing).unwrap());
    old_name.name = name("z.txt");
    assert_eq!(
        unseen(&hub.0, None, &name("A.txt"), |id| (id == missing)
            .then_some(&old_name)),
        vec![]
    );
    old_name.live = false;
    assert_eq!(
        unseen(&hub.0, None, &name("A.txt"), |id| (id == missing)
            .then_some(&old_name)),
        vec![missing]
    );
}

#[test]
fn rejects_without_a_safe_automatic_step_are_held_or_rebuilt() {
    use cpfs_index::RejectCode::*;
    let entry = EntryId::from_bytes([5; 16]);
    let p = op_proposal(entry, Op::Delete, [1, 1, 1]);
    for code in [EntryExists, CreateParent, PurgeNewerVersion, BatchInvalid] {
        assert_eq!(on_reject(None, &p, code, None), AfterReject::Hold(code));
    }
    for code in [ProposalStale, EntryUnknown, NameLost, CreateDuplicate] {
        assert_eq!(on_reject(None, &p, code, None), AfterReject::Rebuild);
    }
    assert_eq!(
        on_reject(None, &p, EntryPurged, None),
        AfterReject::Recreate
    );
    assert_eq!(
        on_reject(None, &p, DeleteNotEmpty, None),
        AfterReject::Refetch
    );
}

/// An edit that revives a deleted entry whose name was taken meanwhile: the hub renames it in
/// the same accept. The editor keeps its place in layer (b) at that `seq`, then moves the file to
/// the hub's name; a rename made meanwhile goes out with a base the hub accepts.
#[test]
fn an_edit_that_revives_under_a_conflict_name_moves_the_file_there() {
    let mut hub = Hub(Canonical::new(), 0);
    let entry = EntryId::from_bytes([1; 16]);
    hub.create(U, entry, "a.txt", 1);
    let synced = Synced::of(hub.0.entry(&entry).unwrap());
    hub.propose(W, entry, Op::Delete, [1, 1, 1]);
    hub.create(W, EntryId::from_bytes([2; 16]), "a.txt", 2);
    let edit = Op::Edit {
        content: content(3),
    };
    let events = hub.propose(U, entry, edit.clone(), [1, 1, 1]);
    let (state, _) = accepted(&events);
    assert_ne!(state.name, name("a.txt"));
    let next = on_accept(
        Some(&synced),
        &op_proposal(entry, edit, [1, 1, 1]),
        state,
        None,
    );
    assert_eq!(
        reconcile(hub.0.entry(&entry), Some(&next), &seen("a.txt", 3), false).name,
        NameStep::Relocate {
            parent: None,
            name: state.name.clone()
        }
    );
    let NameStep::ProposeMove { base_name, .. } =
        reconcile(hub.0.entry(&entry), Some(&next), &seen("b.txt", 3), false).name
    else {
        panic!("expected a move");
    };
    let moved = Op::Move {
        parent: None,
        name: name("b.txt"),
    };
    let events = hub.propose(
        U,
        entry,
        moved,
        [
            state.ver_content.seq.get(),
            state.ver_exist.seq.get(),
            base_name,
        ],
    );
    assert!(matches!(events[..], [Event::Accept { .. }]), "{events:?}");
}
