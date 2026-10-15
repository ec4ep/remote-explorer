#![cfg(test)]
//! Random scenarios on Ubuntu and Windows (SPEC.md §6.3), biased toward collisions: names that
//! differ only in case, a folder and a file of the same name, reuse of deleted names. I2 is
//! checked after every step, I1 once the devices settle.
use cpfs_core_types::DeviceKind;
use cpfs_sim_harness::{UserOp, World};
use proptest::prelude::*;

const PATHS: [&str; 8] = [
    "a.txt", "A.txt", "b.txt", "d", "D", "d/a.txt", "D/A.txt", "d/b.txt",
];

#[derive(Clone, Debug)]
enum Step {
    Create(usize, usize, bool),
    Edit(usize, usize),
    Delete(usize, usize),
    Rename(usize, usize, usize),
    Sync(usize),
}

fn step() -> impl Strategy<Value = Step> {
    let dev = 0..2usize;
    let path = 0..PATHS.len();
    prop_oneof![
        3 => (dev.clone(), path.clone(), any::<bool>()).prop_map(|(d, p, dir)| Step::Create(d, p, dir)),
        2 => (dev.clone(), path.clone()).prop_map(|(d, p)| Step::Edit(d, p)),
        1 => (dev.clone(), path.clone()).prop_map(|(d, p)| Step::Delete(d, p)),
        1 => (dev.clone(), path.clone(), path.clone()).prop_map(|(d, p, q)| Step::Rename(d, p, q)),
        3 => dev.prop_map(Step::Sync),
    ]
}

fn run(steps: &[Step]) -> Result<(), TestCaseError> {
    let mut world = World::new(&[DeviceKind::Ubuntu, DeviceKind::Windows]);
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
            Step::Sync(d) => {
                world
                    .sync(*d)
                    .map_err(|e| TestCaseError::fail(format!("sync: {e:?}")))?;
            }
        }
        let lost: Vec<String> = world
            .violations()
            .into_iter()
            .filter(|v| v.starts_with("I2"))
            .collect();
        prop_assert!(lost.is_empty(), "step {i}: {lost:?}");
    }
    world
        .settle(30)
        .map_err(|e| TestCaseError::fail(format!("settle: {e:?}")))?;
    let violations = world.violations();
    prop_assert!(violations.is_empty(), "{violations:?}");
    Ok(())
}

proptest! {
    #[test]
    fn random_scenarios_converge_without_losing_data(steps in prop::collection::vec(step(), 1..48)) {
        run(&steps)?;
    }
}
