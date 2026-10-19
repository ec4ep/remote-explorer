#![cfg(test)]
//! ADR-003 Q9: the arbitration core checked as a runnable model. Three devices propose
//! concurrently from one base; every arrival order of their batches must agree on which
//! entries exist and on their current content (I3, I4b), keep every edited content (I2 at
//! the hub), and ignore repeated delivery (I4a). Expectations come from the scenario only.
use cpfs_core_types::{CivilDateTime, DeviceId, DeviceKind};
use cpfs_index::{
    Batch, BatchId, BlobId, Canonical, Content, EntryId, EntryKind, Event, Op, Proposal,
    ProposalId, RejectCode, Sha256, Status,
};
use cpfs_path_model::{Name, NameKey};
use cpfs_sync_engine::{Members, arbitrate};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

const DEVICES: [(u8, DeviceKind); 3] = [
    (1, DeviceKind::Ubuntu),
    (2, DeviceKind::Windows),
    (3, DeviceKind::Android),
];
const FILES: u8 = 3;
const NAMES: [&str; 3] = ["a.txt", "A.TXT", "b.txt"];

fn device(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}
fn members() -> Members {
    Members::new(DEVICES.map(|(n, k)| (device(n), k)))
}
fn content(byte: u8) -> Content {
    Content {
        blob: BlobId::from_bytes([byte; 32]),
        sha256: Sha256::from_bytes([byte; 32]),
        size: 1,
        mtime_ms: 0,
    }
}
fn time() -> CivilDateTime {
    CivilDateTime::new(2026, 10, 15, 12, 0, 0).unwrap()
}

#[derive(Clone, Debug)]
enum Action {
    Edit,
    Delete,
    Move(usize),
}

/// The base: Ubuntu created files f0..f2 at the root, in one batch each.
fn base() -> Canonical {
    let mut state = Canonical::new();
    for f in 0..FILES {
        let proposal = Proposal {
            id: ProposalId::from_bytes([200 + f; 32]),
            entry: EntryId::from_bytes([f; 16]),
            op: Op::Create {
                parent: None,
                name: Name::parse(&format!("f{f}")).unwrap(),
                kind: EntryKind::File,
                content: Some(content(100 + f)),
                unseen: vec![],
            },
            base_content: 0,
            base_exist: 0,
            base_name: 0,
        };
        let batch = Batch {
            id: BatchId::from_bytes([f; 16]),
            device: device(1),
            applied_seq: 0,
            proposals: vec![proposal],
        };
        arbitrate(&mut state, &batch, &members(), time()).unwrap();
    }
    state
}

/// Content written by `device` to file `f`: unique per (device, file).
fn edit_byte(device: u8, f: u8) -> u8 {
    10 * device + f
}

fn batches(plan: &[Vec<(u8, Action)>; 3], head: u64) -> Vec<Batch> {
    plan.iter()
        .zip(DEVICES)
        .map(|(actions, (dev, _))| {
            let proposals = actions
                .iter()
                .map(|(f, action)| {
                    let op = match action {
                        Action::Edit => Op::Edit {
                            content: content(edit_byte(dev, *f)),
                        },
                        Action::Delete => Op::Delete,
                        Action::Move(n) => Op::Move {
                            parent: None,
                            name: Name::parse(NAMES[*n]).unwrap(),
                        },
                    };
                    // Every base is the file's creation: all three devices are concurrent.
                    let created = u64::from(*f) + 1;
                    Proposal {
                        id: ProposalId::from_bytes([dev * 16 + f; 32]),
                        entry: EntryId::from_bytes([*f; 16]),
                        op,
                        base_content: created,
                        base_exist: created,
                        base_name: created,
                    }
                })
                .collect();
            Batch {
                id: BatchId::from_bytes([dev; 16]),
                device: device(dev),
                applied_seq: head,
                proposals,
            }
        })
        .collect()
}

struct Outcome {
    /// Per original file: exists, and current content byte.
    files: BTreeMap<u8, (bool, Option<u8>)>,
    /// Content bytes held by any live entry.
    live_contents: Vec<u8>,
    /// Content bytes whose proposal came back `conflict.lost`.
    lost: Vec<u8>,
    state: Canonical,
}

fn run(plan: &[Vec<(u8, Action)>; 3], order: &[usize]) -> Outcome {
    let mut state = base();
    let all = batches(plan, state.head());
    let mut lost = Vec::new();
    for &i in order {
        let events = arbitrate(&mut state, &all[i], &members(), time()).unwrap();
        assert_eq!(state.verify(), Ok(()));
        for event in &events {
            if let Event::Reject {
                proposal,
                code: RejectCode::ConflictLost,
                ..
            } = event
            {
                let p = all[i].proposals.iter().find(|p| p.id == *proposal).unwrap();
                if let Op::Edit { content } = p.op {
                    lost.push(content.sha256.as_bytes()[0]);
                }
            }
        }
    }
    let files = (0..FILES)
        .map(|f| {
            let s = state.entry(&EntryId::from_bytes([f; 16])).unwrap();
            // I4b compares current content, or the deleted state: what a deleted entry last
            // held may differ by order, and is kept either way (copy or `conflict.lost`).
            let live = s.status == Status::Live;
            let current = s.content.filter(|_| live).map(|c| c.sha256.as_bytes()[0]);
            (f, (live, current))
        })
        .collect();
    let live_contents = state
        .entries()
        .filter(|(_, s)| s.status == Status::Live)
        .filter_map(|(_, s)| s.content.map(|c| c.sha256.as_bytes()[0]))
        .collect();
    Outcome {
        files,
        live_contents,
        lost,
        state,
    }
}

fn arb_plan() -> impl Strategy<Value = [Vec<(u8, Action)>; 3]> {
    let action = prop_oneof![
        Just(Action::Edit),
        Just(Action::Delete),
        (0..NAMES.len()).prop_map(Action::Move)
    ];
    // One proposal in flight per (device, file): a subset of files, one action each.
    let device_plan = prop::collection::btree_map(0..FILES, action, 0..=FILES as usize)
        .prop_map(|m| m.into_iter().collect::<Vec<_>>());
    [device_plan.clone(), device_plan.clone(), device_plan]
}

const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

proptest! {
    #[test]
    fn every_arrival_order_agrees_and_keeps_every_edit(plan in arb_plan()) {
        let outcomes: Vec<Outcome> = ORDERS.iter().map(|o| run(&plan, o)).collect();
        for outcome in &outcomes {
            prop_assert_eq!(&outcome.files, &outcomes[0].files, "plan {:?}", plan);
            for (actions, (dev, _)) in plan.iter().zip(DEVICES) {
                for (f, action) in actions {
                    if let Action::Edit = action {
                        let byte = edit_byte(dev, *f);
                        let kept = outcome.live_contents.contains(&byte);
                        let returned = outcome.lost.contains(&byte);
                        prop_assert!(kept ^ returned, "content {} of plan {:?}", byte, plan);
                    }
                }
            }
        }
        // I4a: delivering everything again changes nothing but adds verdicts.
        let mut again = outcomes[0].state.clone();
        let replay = batches(&plan, base().head());
        for batch in &replay {
            let events = arbitrate(&mut again, batch, &members(), time()).unwrap();
            let only_verdicts = events.iter().all(|e| matches!(e, Event::Verdict { .. }));
            prop_assert!(only_verdicts, "{:?}", events);
        }
        let entries = |c: &Canonical| c.entries().map(|(id, s)| (*id, s.clone())).collect::<Vec<_>>();
        prop_assert_eq!(entries(&again), entries(&outcomes[0].state));
    }

    /// I8: sequential edits by any devices, each from the latest version, never conflict.
    #[test]
    fn sequential_edits_never_produce_conflicts(editors in prop::collection::vec(0usize..3, 1..12)) {
        let mut state = base();
        for (i, d) in editors.iter().enumerate() {
            let (dev, _) = DEVICES[*d];
            let entry = EntryId::from_bytes([0; 16]);
            let latest = state.entry(&entry).unwrap().ver_content.seq.get();
            let proposal = Proposal {
                id: ProposalId::from_bytes([100 + i as u8; 32]),
                entry,
                op: Op::Edit { content: content(150 + i as u8) },
                base_content: latest,
                base_exist: latest,
                base_name: latest,
            };
            let batch = Batch { id: BatchId::from_bytes([i as u8; 16]), device: device(dev), applied_seq: state.head(), proposals: vec![proposal] };
            let events = arbitrate(&mut state, &batch, &members(), time()).unwrap();
            let accepted = matches!(events[..], [Event::Accept { .. }]);
            prop_assert!(accepted, "{:?}", events);
        }
        prop_assert_eq!(state.entries().count(), FILES as usize);
    }
}

#[derive(Clone, Debug)]
struct NewEntry {
    in_dir: bool,
    name: usize,
    dir: bool,
    /// 0 is shared by every device (joins as a duplicate); otherwise unique per device.
    content: u8,
}

/// Base plus a directory `d` (entry 9) holding nothing yet.
fn base_with_dir() -> Canonical {
    let mut state = base();
    let proposal = Proposal {
        id: ProposalId::from_bytes([250; 32]),
        entry: EntryId::from_bytes([9; 16]),
        op: Op::Create {
            parent: None,
            name: Name::parse("d").unwrap(),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![],
        },
        base_content: 0,
        base_exist: 0,
        base_name: 0,
    };
    let batch = Batch {
        id: BatchId::from_bytes([9; 16]),
        device: device(1),
        applied_seq: state.head(),
        proposals: vec![proposal],
    };
    arbitrate(&mut state, &batch, &members(), time()).unwrap();
    state
}

fn create_batches(plan: &[Vec<NewEntry>; 3], head: u64) -> Vec<Batch> {
    plan.iter()
        .zip(DEVICES)
        .map(|(entries, (dev, _))| {
            let proposals = entries
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let byte = if e.content == 0 {
                        0
                    } else {
                        30 + 3 * dev + e.content
                    };
                    Proposal {
                        id: ProposalId::from_bytes([dev * 32 + i as u8; 32]),
                        entry: EntryId::from_bytes([dev * 32 + i as u8; 16]),
                        op: Op::Create {
                            parent: e.in_dir.then(|| EntryId::from_bytes([9; 16])),
                            name: Name::parse(NAMES[e.name]).unwrap(),
                            kind: if e.dir {
                                EntryKind::Dir
                            } else {
                                EntryKind::File
                            },
                            content: (!e.dir).then(|| content(byte)),
                            unseen: vec![],
                        },
                        base_content: 0,
                        base_exist: 0,
                        base_name: 0,
                    }
                })
                .collect();
            Batch {
                id: BatchId::from_bytes([dev; 16]),
                device: device(dev),
                applied_seq: head,
                proposals,
            }
        })
        .collect()
}

type Tree = Vec<(String, String, bool, Option<u8>)>;

/// I4b also lets the device label inside a conflict name vary with order.
fn normalized(name: &Name) -> String {
    let key = NameKey::of(name).as_str().to_owned();
    ["ubuntu", "windows", "android"]
        .iter()
        .fold(key, |k, label| {
            k.replace(&format!("conflict-{label}-"), "conflict-*-")
        })
}

/// Live tree as sorted (parent, name, kind, content). With `original`, names are the ones
/// asked for at creation, so the comparison ignores which entry ended up renamed.
fn tree(state: &Canonical, original: bool) -> Tree {
    let shown = |id: &EntryId, s: &cpfs_index::EntryState| {
        let history = state.history(id);
        let asked = history.and_then(|h| {
            h.created_as
                .clone()
                .or_else(|| h.name.first().map(|n| n.name.clone()))
        });
        match (original, asked) {
            (true, Some(asked)) => normalized(&asked),
            _ => normalized(&s.name),
        }
    };
    let mut out: Vec<_> = state
        .entries()
        .filter(|(_, s)| s.status == Status::Live)
        .map(|(id, s)| {
            let parent = s
                .parent
                .and_then(|p| state.entry(&p).map(|ps| shown(&p, ps)))
                .unwrap_or_default();
            (
                parent,
                shown(id, s),
                s.kind == EntryKind::Dir,
                s.content.map(|c| c.sha256.as_bytes()[0]),
            )
        })
        .collect();
    out.sort();
    out
}

fn arb_creates() -> impl Strategy<Value = [Vec<NewEntry>; 3]> {
    let entry = (any::<bool>(), 0..NAMES.len(), any::<bool>(), 0u8..3).prop_map(
        |(in_dir, name, dir, content)| NewEntry {
            in_dir,
            name,
            dir,
            content,
        },
    );
    // One disk never holds two entries with the same comparison key in one directory
    // (only Ubuntu can hold different spellings of one key, a case I4b exempts).
    let device_plan = prop::collection::vec(entry, 0..4).prop_map(|entries| {
        let mut seen = std::collections::BTreeSet::new();
        entries
            .into_iter()
            .filter(|e| seen.insert((e.in_dir, NAMES[e.name].to_lowercase())))
            .collect::<Vec<_>>()
    });
    [device_plan.clone(), device_plan.clone(), device_plan]
}

proptest! {
    /// Concurrent creates: names are decided by `wins`, never by arrival order (§5.2).
    #[test]
    fn concurrent_creates_agree_on_the_tree(plan in arb_creates()) {
        let mut trees = Vec::new();
        let mut joined = false;
        for order in ORDERS {
            let mut state = base_with_dir();
            let all = create_batches(&plan, state.head());
            for i in order {
                let events = arbitrate(&mut state, &all[i], &members(), time()).unwrap();
                prop_assert_eq!(state.verify(), Ok(()));
                joined |= events.iter().any(|e| matches!(
                    e,
                    Event::Reject { code: RejectCode::CreateDuplicate | RejectCode::CreateMergedDir, .. }
                ));
            }
            trees.push((tree(&state, false), tree(&state, true)));
        }
        for (exact, original) in &trees {
            // Every order holds the same entries. Without joins the names agree too; with a
            // join, which entry kept the asked-for name may depend on order (E4c, D64).
            prop_assert_eq!(original, &trees[0].1, "plan {:?}", plan);
            if !joined {
                prop_assert_eq!(exact, &trees[0].0, "plan {:?}", plan);
            }
        }
    }
}

/// Targets of the moves in `name_batches`: the original names, and two fresh ones.
const TARGETS: [&str; 5] = ["f0", "f1", "f2", "x", "y"];

/// One device's batch of moves: (file, target), valid on its own disk (distinct targets, none
/// held by a file it leaves in place), in the given order.
fn arb_device_moves() -> impl Strategy<Value = Vec<(u8, usize)>> {
    (
        prop::collection::btree_map(0..FILES, 0..TARGETS.len(), 0..=FILES as usize),
        any::<bool>(),
    )
        .prop_filter("a batch one disk can hold", |(moves, _)| {
            let targets: BTreeSet<usize> = moves.values().copied().collect();
            targets.len() == moves.len()
                && moves.iter().all(|(f, t)| *t != usize::from(*f))
                && targets
                    .iter()
                    .all(|t| *t >= FILES as usize || moves.contains_key(&(*t as u8)))
        })
        .prop_map(|(moves, reversed)| {
            let mut moves: Vec<(u8, usize)> = moves.into_iter().collect();
            if reversed {
                moves.reverse();
            }
            moves
        })
}

fn name_batches(plan: &[Vec<(u8, usize)>; 3], head: u64) -> Vec<Batch> {
    plan.iter()
        .zip(DEVICES)
        .map(|(moves, (dev, _))| Batch {
            id: BatchId::from_bytes([dev + 100; 16]),
            device: device(dev),
            applied_seq: head,
            proposals: moves
                .iter()
                .map(|(f, t)| {
                    let created = u64::from(*f) + 1;
                    Proposal {
                        id: ProposalId::from_bytes([dev * 16 + f + 128; 32]),
                        entry: EntryId::from_bytes([*f; 16]),
                        op: Op::Move {
                            parent: None,
                            name: Name::parse(TARGETS[*t]).unwrap(),
                        },
                        base_content: created,
                        base_exist: created,
                        base_name: created,
                    }
                })
                .collect(),
        })
        .collect()
}

/// Each original file's name, conflict suffixes taken off.
fn names_after(plan: &[Vec<(u8, usize)>; 3], order: &[usize]) -> BTreeMap<u8, String> {
    let mut state = base();
    let all = name_batches(plan, state.head());
    for &i in order {
        arbitrate(&mut state, &all[i], &members(), time()).unwrap();
        assert_eq!(state.verify(), Ok(()));
    }
    (0..FILES)
        .map(|f| {
            let name = state
                .entry(&EntryId::from_bytes([f; 16]))
                .unwrap()
                .name
                .clone();
            let base = name
                .as_str()
                .split(".conflict-")
                .next()
                .unwrap_or("")
                .to_owned();
            (f, base)
        })
        .collect()
}

proptest! {
    /// D49: names that trade places in a batch (swaps, cycles, chains, in any proposal order),
    /// against concurrent moves of the other devices, end the same in every arrival order; a
    /// device moving alone gets exactly the names it chose.
    #[test]
    fn moves_in_batches_end_the_same_in_every_order(
        plan in [arb_device_moves(), arb_device_moves(), arb_device_moves()]
    ) {
        let first = names_after(&plan, &ORDERS[0]);
        for order in &ORDERS[1..] {
            prop_assert_eq!(&names_after(&plan, order), &first, "plan {:?} order {:?}", plan, order);
        }
        for (d, moves) in plan.iter().enumerate() {
            if plan.iter().enumerate().all(|(o, m)| o == d || m.is_empty()) {
                let mut alone = [vec![], vec![], vec![]];
                alone[d].clone_from(moves);
                let mut state = base();
                let all = name_batches(&alone, state.head());
                arbitrate(&mut state, &all[d], &members(), time()).unwrap();
                for (f, t) in moves {
                    let got = state.entry(&EntryId::from_bytes([*f; 16])).unwrap().name.clone();
                    prop_assert_eq!(got.as_str(), TARGETS[*t], "plan {:?}", plan);
                }
            }
        }
    }
}

/// Where a new entry of the nested model goes: the root, the shared folder `d`, or a folder the
/// same device creates earlier in its batch.
#[derive(Clone, Debug)]
enum Under {
    Root,
    Shared,
    Own(usize),
}

#[derive(Clone, Debug)]
struct Nested {
    under: Under,
    name: usize,
    dir: bool,
    content: u8,
}

fn nested_batches(plan: &[Vec<Nested>; 3], head: u64) -> Vec<Batch> {
    plan.iter()
        .zip(DEVICES)
        .map(|(entries, (dev, _))| {
            let id = |i: usize| EntryId::from_bytes([dev * 32 + i as u8; 16]);
            let proposals = entries
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let byte = if e.content == 0 {
                        0
                    } else {
                        30 + 3 * dev + e.content
                    };
                    Proposal {
                        id: ProposalId::from_bytes([dev * 32 + i as u8; 32]),
                        entry: id(i),
                        op: Op::Create {
                            parent: match e.under {
                                Under::Root => None,
                                Under::Shared => Some(EntryId::from_bytes([9; 16])),
                                Under::Own(p) => Some(id(p)),
                            },
                            name: Name::parse(NAMES[e.name]).unwrap(),
                            kind: if e.dir {
                                EntryKind::Dir
                            } else {
                                EntryKind::File
                            },
                            content: (!e.dir).then(|| content(byte)),
                            unseen: vec![],
                        },
                        base_content: 0,
                        base_exist: 0,
                        base_name: 0,
                    }
                })
                .collect();
            Batch {
                id: BatchId::from_bytes([dev; 16]),
                device: device(dev),
                applied_seq: head,
                proposals,
            }
        })
        .collect()
}

/// A batch one disk could send: a folder before what it holds, one key per folder.
fn arb_nested_device() -> impl Strategy<Value = Vec<Nested>> {
    let entry = (0u8..3, 0usize..4, 0..NAMES.len(), any::<bool>(), 0u8..3);
    prop::collection::vec(entry, 0..6).prop_map(|raw| {
        let mut out: Vec<Nested> = Vec::new();
        let mut seen = BTreeSet::new();
        for (kind, own, name, dir, content) in raw {
            let under = match kind {
                0 => Under::Root,
                1 => Under::Shared,
                // Under a folder made earlier in this batch, when there is one.
                _ => match out
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.dir)
                    .map(|(i, _)| i)
                    .nth(own)
                {
                    Some(p) => Under::Own(p),
                    None => Under::Root,
                },
            };
            let place = match under {
                Under::Root => "/".to_owned(),
                Under::Shared => "d".to_owned(),
                Under::Own(p) => format!("own{p}"),
            };
            if seen.insert((place, NAMES[name].to_lowercase())) {
                out.push(Nested {
                    under,
                    name,
                    dir,
                    content,
                });
            }
        }
        out
    })
}

proptest! {
    /// E4c, nested folders: folders made concurrently with the same name merge, and what each
    /// device made inside lands in the merged folder; every arrival order holds the same tree
    /// of asked-for names (which twin keeps the plain name may vary: ADR-003 §5.2, D64).
    #[test]
    fn nested_concurrent_creates_agree_on_the_tree(
        plan in [arb_nested_device(), arb_nested_device(), arb_nested_device()]
    ) {
        let mut trees = Vec::new();
        for order in ORDERS {
            let mut state = base_with_dir();
            let all = nested_batches(&plan, state.head());
            for i in order {
                arbitrate(&mut state, &all[i], &members(), time()).unwrap();
                prop_assert_eq!(state.verify(), Ok(()));
            }
            // Nothing a device made is lost: every created file is live, under some name.
            for (entries, (dev, _)) in plan.iter().zip(DEVICES) {
                for e in entries.iter().filter(|e| !e.dir && e.content != 0) {
                    let byte = 30 + 3 * dev + e.content;
                    let live = state.entries().any(|(_, s)| {
                        s.status == Status::Live && s.content.is_some_and(|c| c.sha256.as_bytes()[0] == byte)
                    });
                    prop_assert!(live, "content {} of plan {:?} order {:?}", byte, plan, order);
                }
            }
            trees.push(tree(&state, true));
        }
        for original in &trees {
            prop_assert_eq!(original, &trees[0], "plan {:?}", plan);
        }
    }
}
