#![cfg(test)]
//! S-OQ7 (D48): random scenarios with the real member engine, hub and links of `core-runtime`
//! on fake disks (Ubuntu exact names, Windows case-insensitive), over the in-memory depot with
//! injected faults and crashes. I2 is checked after every step, I1 once the devices settle with
//! no fault left.
use cpfs_channel::{
    ChannelError,
    memory::{Fault, Op},
};
use cpfs_core_types::DeviceKind;
use cpfs_sim_harness::{UserOp, runtime::RuntimeWorld};
use proptest::prelude::*;

const PATHS: [&str; 8] = [
    "a.txt", "A.txt", "b.txt", "d", "D", "d/a.txt", "D/A.txt", "d/b.txt",
];
const OPS: [Op; 7] = [
    Op::Create,
    Op::OpenUpload,
    Op::PutChunk,
    Op::CommitUpload,
    Op::Get,
    Op::List,
    Op::Delete,
];
/// Failures a depot or the way to it can give: transient ones, and a full depot (the user frees
/// space and sync goes on).
const ERRORS: [ChannelError; 5] = [
    ChannelError::Network,
    ChannelError::Unavailable,
    ChannelError::RateLimited,
    ChannelError::Server,
    ChannelError::StorageFull,
];

#[derive(Clone, Debug)]
enum Step {
    Create(usize, usize, bool),
    Edit(usize, usize),
    Delete(usize, usize),
    Rename(usize, usize, usize),
    /// Two names trade places through a temporary name, in one round (R7c).
    Swap(usize, usize, usize),
    Sync(usize),
    Hub,
    /// The next `OPS[op]` of a device fails with `ERRORS[e]` before (`false`) or after (`true`)
    /// it takes effect.
    Fault(usize, usize, bool, usize),
    Crash(usize),
    /// The device's next `OPS[op]` takes effect, then its process stops before it learns so.
    CrashAfter(usize, usize),
    /// The device loses its index and starts again on its disk as it is (R3, I9).
    LoseIndex(usize),
    /// The hub stops between rounds and starts again from its store.
    CrashHub,
}

fn step(devices: usize) -> impl Strategy<Value = Step> {
    let dev = 0..devices;
    let path = 0..PATHS.len();
    prop_oneof![
        3 => (dev.clone(), path.clone(), any::<bool>()).prop_map(|(d, p, dir)| Step::Create(d, p, dir)),
        2 => (dev.clone(), path.clone()).prop_map(|(d, p)| Step::Edit(d, p)),
        1 => (dev.clone(), path.clone()).prop_map(|(d, p)| Step::Delete(d, p)),
        1 => (dev.clone(), path.clone(), path.clone()).prop_map(|(d, p, q)| Step::Rename(d, p, q)),
        1 => (dev.clone(), path.clone(), path.clone()).prop_map(|(d, p, q)| Step::Swap(d, p, q)),
        3 => dev.clone().prop_map(Step::Sync),
        2 => Just(Step::Hub),
        1 => (dev.clone(), 0..OPS.len(), any::<bool>(), 0..ERRORS.len())
            .prop_map(|(d, o, after, e)| Step::Fault(d, o, after, e)),
        1 => dev.clone().prop_map(Step::Crash),
        1 => (dev.clone(), 0..OPS.len()).prop_map(|(d, o)| Step::CrashAfter(d, o)),
        1 => dev.prop_map(Step::LoseIndex),
        1 => Just(Step::CrashHub),
    ]
}

fn check(world: &mut RuntimeWorld, when: &str) -> Result<(), TestCaseError> {
    let lost: Vec<String> = world
        .violations()
        .into_iter()
        .filter(|v| v.starts_with("I2"))
        .collect();
    prop_assert!(lost.is_empty(), "{when}: {lost:?}");
    Ok(())
}

fn rename(world: &mut RuntimeWorld, d: usize, path: &str, to: &str) -> bool {
    world.user(
        d,
        &UserOp::Rename {
            path: path.into(),
            to: to.into(),
        },
    )
}

/// p → t, q → p, t → q; undone as far as it got when a step is refused.
fn swap(world: &mut RuntimeWorld, d: usize, p: &str, q: &str) {
    const T: &str = "swap-t";
    if !rename(world, d, p, T) {
        return;
    }
    if !rename(world, d, q, p) {
        rename(world, d, T, p);
        return;
    }
    if !rename(world, d, T, q) {
        rename(world, d, p, q);
        rename(world, d, T, p);
    }
}

fn run(kinds: &[DeviceKind], steps: &[Step]) -> Result<(), TestCaseError> {
    let mut world = RuntimeWorld::new(kinds).map_err(TestCaseError::fail)?;
    for (i, step) in steps.iter().enumerate() {
        // Every version written by a user is distinct, so I2 can follow each one.
        let tag = 100 + u32::try_from(i).unwrap_or(0);
        match step {
            Step::Create(d, p, dir) => {
                let data = (!dir).then_some(tag);
                world.user(
                    *d,
                    &UserOp::Create {
                        path: PATHS[*p].into(),
                        data,
                    },
                );
            }
            Step::Edit(d, p) => {
                world.user(
                    *d,
                    &UserOp::Edit {
                        path: PATHS[*p].into(),
                        data: tag,
                    },
                );
            }
            Step::Delete(d, p) => {
                world.user(
                    *d,
                    &UserOp::Delete {
                        path: PATHS[*p].into(),
                    },
                );
            }
            Step::Rename(d, p, q) => {
                world.user(
                    *d,
                    &UserOp::Rename {
                        path: PATHS[*p].into(),
                        to: PATHS[*q].into(),
                    },
                );
            }
            Step::Swap(d, p, q) => swap(&mut world, *d, PATHS[*p], PATHS[*q]),
            Step::Sync(d) => {
                world.sync(*d).map_err(TestCaseError::fail)?;
            }
            Step::Hub => {
                world.hub().map_err(TestCaseError::fail)?;
            }
            Step::Fault(d, o, after, e) => {
                let fault = if *after {
                    Fault::After(ERRORS[*e])
                } else {
                    Fault::Before(ERRORS[*e])
                };
                world.fault(*d, OPS[*o], fault);
            }
            Step::Crash(d) => world.crash(*d).map_err(TestCaseError::fail)?,
            Step::CrashAfter(d, o) => {
                world.fault(*d, OPS[*o], Fault::After(ChannelError::Network));
                world.sync(*d).map_err(TestCaseError::fail)?;
                world.crash(*d).map_err(TestCaseError::fail)?;
            }
            Step::LoseIndex(d) => world.lose_index(*d).map_err(TestCaseError::fail)?,
            Step::CrashHub => world.crash_hub().map_err(TestCaseError::fail)?,
        }
        check(&mut world, &format!("step {i} {step:?}"))?;
    }
    if let Err(e) = world.settle(40) {
        return Err(TestCaseError::fail(format!("{e}{}", world.describe())));
    }
    let violations = world.violations();
    prop_assert!(violations.is_empty(), "{violations:?}");
    Ok(())
}

proptest! {
    #[test]
    fn random_runs_of_the_real_runtime_converge_and_lose_nothing(
        steps in prop::collection::vec(step(2), 1..24)
    ) {
        run(&[DeviceKind::Ubuntu, DeviceKind::Windows], &steps)?;
    }
}

proptest! {
    #[test]
    fn long_runs_on_three_devices_converge_and_lose_nothing(
        steps in prop::collection::vec(step(3), 1..48)
    ) {
        run(&[DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android], &steps)?;
    }
}

#[test]
fn a_file_crosses_and_a_case_only_twin_is_kept() {
    let mut world = RuntimeWorld::new(&[DeviceKind::Ubuntu, DeviceKind::Windows]).unwrap();
    assert!(world.user(
        0,
        &UserOp::Create {
            path: "a.txt".into(),
            data: Some(1)
        }
    ));
    // Ubuntu holds both spellings; Windows can hold only one name for them.
    assert!(world.user(
        0,
        &UserOp::Create {
            path: "A.txt".into(),
            data: Some(2)
        }
    ));
    world.settle(20).unwrap();
    let violations = world.violations();
    assert!(violations.is_empty(), "{violations:?}");
    let tree = world.fs(1).unwrap().tree();
    assert_eq!(tree.len(), 2, "{tree:?}");
    // A fault and a crash on the way of an edit.
    world.fault(1, Op::Get, Fault::Before(ChannelError::Network));
    // The hub may have renamed one twin: edit whatever the first file is called now.
    let first = world.fs(0).unwrap().tree().into_keys().next().unwrap();
    assert!(world.user(
        0,
        &UserOp::Edit {
            path: first,
            data: 3
        }
    ));
    world.sync(0).unwrap();
    world.hub().unwrap();
    world.sync(1).unwrap();
    world.crash(1).unwrap();
    world.settle(20).unwrap();
    let violations = world.violations();
    assert!(violations.is_empty(), "{violations:?}");
}

/// Found by the random runs (R3): index loss after a crash on the way of an upload.
#[test]
fn found_index_loss_after_a_crash_converges() {
    use Step::*;
    let steps = [
        Create(1, 2, true),
        CrashAfter(0, 1),
        Crash(1),
        Edit(1, 6),
        Create(0, 5, false),
        Sync(0),
        Rename(0, 6, 0),
        Sync(1),
        Sync(0),
        LoseIndex(1),
        Delete(0, 4),
        Swap(1, 3, 2),
        Edit(1, 3),
        Create(0, 0, true),
    ];
    if let Err(e) = run(&[DeviceKind::Ubuntu, DeviceKind::Windows], &steps) {
        panic!("{e}");
    }
}

/// Found by the random runs (R3): an edit between two index losses on the same device.
#[test]
fn found_an_edit_between_two_index_losses_converges() {
    use Step::*;
    let steps = [
        Create(2, 0, false),
        Sync(2),
        LoseIndex(2),
        CrashAfter(2, 4),
        Edit(2, 0),
        Hub,
        Sync(2),
        Sync(2),
        LoseIndex(2),
    ];
    let kinds = [DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android];
    if let Err(e) = run(&kinds, &steps) {
        panic!("{e}");
    }
}
