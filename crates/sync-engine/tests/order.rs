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
use cpfs_path_model::Name;
use cpfs_sync_engine::{Members, arbitrate};
use proptest::prelude::*;
use std::collections::BTreeMap;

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
