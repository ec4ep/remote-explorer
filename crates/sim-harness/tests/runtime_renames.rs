#![cfg(test)]
//! R7c: names that trade places in one round (a swap through a temporary name, a cycle of
//! three, folders swapped) reach every device through the real runtime with no version lost and
//! nothing left at a temporary name.
use cpfs_core_types::DeviceKind;
use cpfs_sim_harness::{UserOp, runtime::RuntimeWorld};
use std::collections::BTreeMap;

fn create(world: &mut RuntimeWorld, n: usize, path: &str, data: Option<u32>) {
    assert!(world.user(
        n,
        &UserOp::Create {
            path: path.into(),
            data
        }
    ));
}

fn rename(world: &mut RuntimeWorld, n: usize, path: &str, to: &str) {
    assert!(
        world.user(
            n,
            &UserOp::Rename {
                path: path.into(),
                to: to.into()
            }
        ),
        "{path} -> {to}"
    );
}

fn settled(world: &mut RuntimeWorld) -> BTreeMap<String, Option<u32>> {
    world.settle(30).unwrap();
    let violations = world.violations();
    assert!(violations.is_empty(), "{violations:?}");
    world.fs(0).unwrap().tree()
}

fn tree(entries: &[(&str, Option<u32>)]) -> BTreeMap<String, Option<u32>> {
    entries.iter().map(|(p, d)| ((*p).into(), *d)).collect()
}

fn world(kinds: &[DeviceKind]) -> RuntimeWorld {
    RuntimeWorld::new(kinds).unwrap()
}

#[test]
fn a_swap_through_a_temporary_name_crosses_in_both_directions() {
    for n in 0..2 {
        let mut w = world(&[DeviceKind::Ubuntu, DeviceKind::Windows]);
        create(&mut w, 0, "a.txt", Some(1));
        create(&mut w, 0, "b.txt", Some(2));
        settled(&mut w);
        rename(&mut w, n, "a.txt", "t.txt");
        rename(&mut w, n, "b.txt", "a.txt");
        rename(&mut w, n, "t.txt", "b.txt");
        assert_eq!(
            settled(&mut w),
            tree(&[("a.txt", Some(2)), ("b.txt", Some(1))]),
            "swap on device {n}"
        );
    }
}

#[test]
fn a_cycle_of_three_names_crosses() {
    let mut w = world(&[DeviceKind::Ubuntu, DeviceKind::Windows]);
    for (p, d) in [("a", 1), ("b", 2), ("c", 3)] {
        create(&mut w, 0, p, Some(d));
    }
    settled(&mut w);
    rename(&mut w, 1, "a", "t");
    rename(&mut w, 1, "c", "a");
    rename(&mut w, 1, "b", "c");
    rename(&mut w, 1, "t", "b");
    assert_eq!(
        settled(&mut w),
        tree(&[("a", Some(3)), ("b", Some(1)), ("c", Some(2))])
    );
}

#[test]
fn folders_swapped_with_their_files_cross() {
    let mut w = world(&[DeviceKind::Ubuntu, DeviceKind::Windows]);
    create(&mut w, 0, "x", None);
    create(&mut w, 0, "y", None);
    create(&mut w, 0, "x/f", Some(1));
    create(&mut w, 0, "y/f", Some(2));
    settled(&mut w);
    rename(&mut w, 0, "x", "t");
    rename(&mut w, 0, "y", "x");
    rename(&mut w, 0, "t", "y");
    assert_eq!(
        settled(&mut w),
        tree(&[("x", None), ("x/f", Some(2)), ("y", None), ("y/f", Some(1))])
    );
}

#[test]
fn a_swap_with_an_edit_and_a_case_only_swap_on_windows() {
    let mut w = world(&[DeviceKind::Ubuntu, DeviceKind::Windows]);
    create(&mut w, 0, "a.txt", Some(1));
    create(&mut w, 0, "b.txt", Some(2));
    settled(&mut w);
    // Windows swaps the two; Ubuntu edits one of them in the same round.
    rename(&mut w, 1, "a.txt", "t.txt");
    rename(&mut w, 1, "b.txt", "a.txt");
    rename(&mut w, 1, "t.txt", "b.txt");
    assert!(w.user(
        0,
        &UserOp::Edit {
            path: "a.txt".into(),
            data: 10
        }
    ));
    let after = settled(&mut w);
    // The edit follows the file it was made on, now named b.txt.
    assert_eq!(after.get("b.txt"), Some(&Some(10)), "{after:?}");
    assert_eq!(after.get("a.txt"), Some(&Some(2)), "{after:?}");
}

#[test]
fn both_sides_swap_the_same_pair_at_once() {
    let mut w = world(&[DeviceKind::Ubuntu, DeviceKind::Windows]);
    create(&mut w, 0, "a", Some(1));
    create(&mut w, 0, "b", Some(2));
    settled(&mut w);
    for n in 0..2 {
        rename(&mut w, n, "a", "t");
        rename(&mut w, n, "b", "a");
        rename(&mut w, n, "t", "b");
    }
    let after = settled(&mut w);
    // Both wanted the same outcome.
    assert_eq!(after, tree(&[("a", Some(2)), ("b", Some(1))]));
}

#[test]
fn opposite_swaps_settle_with_both_versions() {
    let mut w = world(&[DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android]);
    create(&mut w, 0, "a", Some(1));
    create(&mut w, 0, "b", Some(2));
    create(&mut w, 0, "c", Some(3));
    settled(&mut w);
    // Two devices cycle the same three names in opposite directions.
    rename(&mut w, 1, "a", "t");
    rename(&mut w, 1, "c", "a");
    rename(&mut w, 1, "b", "c");
    rename(&mut w, 1, "t", "b");
    rename(&mut w, 2, "a", "t");
    rename(&mut w, 2, "b", "a");
    rename(&mut w, 2, "c", "b");
    rename(&mut w, 2, "t", "c");
    let after = settled(&mut w);
    let mut data: Vec<u32> = after.values().flatten().copied().collect();
    data.sort_unstable();
    assert_eq!(data, [1, 2, 3], "{after:?}");
}

fn case_swap(kinds: &[DeviceKind], fault: bool) -> Result<usize, String> {
    use cpfs_channel::{
        ChannelError,
        memory::{Fault, Op},
    };
    let mut w = world(kinds);
    create(&mut w, 1, "d", Some(1));
    create(&mut w, 1, "a.txt", Some(2));
    w.sync(1).unwrap();
    // Windows: A.txt is a.txt and D is d there.
    rename(&mut w, 1, "A.txt", "swap-t");
    rename(&mut w, 1, "D", "A.txt");
    rename(&mut w, 1, "swap-t", "D");
    if fault {
        w.fault(1, Op::Get, Fault::Before(ChannelError::Network));
    }
    let rounds = w.settle(40)?;
    let violations = w.violations();
    assert!(violations.is_empty(), "{violations:?}");
    Ok(rounds)
}

#[test]
fn a_swap_with_case_changes_settles() {
    for kinds in [
        &[DeviceKind::Ubuntu, DeviceKind::Windows][..],
        &[DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android][..],
    ] {
        for fault in [false, true] {
            let r = case_swap(kinds, fault);
            assert!(r.is_ok(), "{} devices, fault {fault}: {r:?}", kinds.len());
        }
    }
}

fn delete_dir_against_edit(kinds: &[DeviceKind]) -> Vec<String> {
    let mut w = world(kinds);
    create(&mut w, 1, "d", None);
    create(&mut w, 1, "d/b.txt", Some(1));
    w.sync(1).unwrap();
    w.hub().unwrap();
    w.sync(0).unwrap();
    assert!(w.user(0, &UserOp::Delete { path: "d".into() }));
    assert!(w.user(
        1,
        &UserOp::Edit {
            path: "d/b.txt".into(),
            data: 2
        }
    ));
    let after = settled(&mut w);
    after
        .into_iter()
        .map(|(p, d)| format!("{p}={d:?}"))
        .collect()
}

/// Ubuntu trashes a folder while Windows edits a file in it: the delete wins (priority), the
/// edit stays as a conflict copy in the folder brought back for it, and nobody is told about a
/// folder that could not be removed while it still held that edit.
#[test]
fn a_folder_deleted_while_a_file_in_it_is_edited() {
    for kinds in [
        &[DeviceKind::Ubuntu, DeviceKind::Windows][..],
        &[DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android][..],
    ] {
        let after = delete_dir_against_edit(kinds);
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(after[0], "d=None");
        assert!(
            after[1].starts_with("d/b.conflict-windows-") && after[1].ends_with("=Some(2)"),
            "{after:?}"
        );
    }
}
