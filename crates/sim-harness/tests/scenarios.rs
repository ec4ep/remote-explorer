#![cfg(test)]
//! Ubuntu ↔ Windows scenarios (D36), judged from what is on each fake disk.
use cpfs_core_types::DeviceKind;
use cpfs_sim_harness::{UserOp, World};
use std::collections::BTreeMap;

const U: usize = 0;
const W: usize = 1;

fn world() -> World {
    World::new(&[DeviceKind::Ubuntu, DeviceKind::Windows])
}
fn create(path: &str, data: u32) -> UserOp {
    UserOp::Create {
        path: path.into(),
        data: Some(data),
    }
}
fn mkdir(path: &str) -> UserOp {
    UserOp::Create {
        path: path.into(),
        data: None,
    }
}
fn edit(path: &str, data: u32) -> UserOp {
    UserOp::Edit {
        path: path.into(),
        data,
    }
}
fn delete(path: &str) -> UserOp {
    UserOp::Delete { path: path.into() }
}
fn rename(path: &str, to: &str) -> UserOp {
    UserOp::Rename {
        path: path.into(),
        to: to.into(),
    }
}
fn act(world: &mut World, device: usize, op: UserOp) {
    assert!(world.user(device, &op), "{op:?} refused");
}
/// Settles, checks I1/I2, and returns the common tree.
fn settled(world: &mut World) -> BTreeMap<String, Option<u32>> {
    let rounds = world.settle(20).unwrap();
    assert!(rounds <= 6, "took {rounds} rounds");
    assert_eq!(world.violations(), Vec::<String>::new());
    world.tree(U)
}
fn tree(entries: &[(&str, Option<u32>)]) -> BTreeMap<String, Option<u32>> {
    entries.iter().map(|(p, d)| ((*p).to_owned(), *d)).collect()
}
fn conflicts(tree: &BTreeMap<String, Option<u32>>) -> Vec<(String, Option<u32>)> {
    tree.iter()
        .filter(|(p, _)| p.contains("conflict"))
        .map(|(p, d)| (p.clone(), *d))
        .collect()
}

#[test]
fn a_new_tree_reaches_the_other_device() {
    let mut w = world();
    act(&mut w, U, mkdir("d"));
    act(&mut w, U, create("d/a.txt", 1));
    assert_eq!(settled(&mut w), tree(&[("d", None), ("d/a.txt", Some(1))]));
}

/// I8: edits that saw the latest version never conflict.
#[test]
fn follow_up_edits_from_both_sides_never_conflict() {
    let mut w = world();
    act(&mut w, W, create("a.txt", 1));
    settled(&mut w);
    act(&mut w, U, edit("a.txt", 2));
    settled(&mut w);
    act(&mut w, W, edit("a.txt", 3));
    settled(&mut w);
    act(&mut w, U, edit("a.txt", 4));
    assert_eq!(settled(&mut w), tree(&[("a.txt", Some(4))]));
}

/// I3: concurrent edits, Ubuntu outranks Windows; Windows' version survives as a conflict copy
/// on both disks.
#[test]
fn concurrent_edits_keep_the_ubuntu_version_and_a_conflict_copy() {
    for first in [U, W] {
        let mut w = world();
        act(&mut w, U, create("a.txt", 1));
        settled(&mut w);
        act(&mut w, U, edit("a.txt", 2));
        act(&mut w, W, edit("a.txt", 3));
        w.sync(first).unwrap();
        let t = settled(&mut w);
        assert_eq!(t.get("a.txt"), Some(&Some(2)), "first={first}");
        let copies = conflicts(&t);
        assert_eq!(copies.len(), 1, "{t:?}");
        assert_eq!(copies[0].1, Some(3));
    }
}

#[test]
fn delete_against_edit_follows_priority_and_keeps_the_edit() {
    // Ubuntu deletes, Windows edits: deleted, Windows' edit kept as a conflict copy.
    let mut w = world();
    act(&mut w, U, create("a.txt", 1));
    settled(&mut w);
    act(&mut w, U, delete("a.txt"));
    act(&mut w, W, edit("a.txt", 2));
    let t = settled(&mut w);
    assert_eq!(t.get("a.txt"), None, "{t:?}");
    assert_eq!(
        conflicts(&t).iter().map(|c| c.1).collect::<Vec<_>>(),
        vec![Some(2)]
    );

    // Windows deletes, Ubuntu edits: the file stays with Ubuntu's content.
    let mut w = world();
    act(&mut w, U, create("a.txt", 1));
    settled(&mut w);
    act(&mut w, W, delete("a.txt"));
    act(&mut w, U, edit("a.txt", 3));
    w.sync(W).unwrap();
    assert_eq!(settled(&mut w), tree(&[("a.txt", Some(3))]));
}

#[test]
fn renames_and_case_only_renames_travel() {
    let mut w = world();
    act(&mut w, U, mkdir("d"));
    act(&mut w, U, create("a.txt", 1));
    settled(&mut w);
    act(&mut w, U, rename("a.txt", "d/b.txt"));
    assert_eq!(settled(&mut w), tree(&[("d", None), ("d/b.txt", Some(1))]));
    act(&mut w, W, rename("d/b.txt", "d/B.txt"));
    assert_eq!(settled(&mut w), tree(&[("d", None), ("d/B.txt", Some(1))]));
}

/// Names that are one on NTFS: Windows cannot hold both, so the hub gives one a conflict name.
#[test]
fn names_equal_on_windows_get_distinct_names_everywhere() {
    let mut w = world();
    act(&mut w, U, create("x.txt", 7));
    act(&mut w, W, create("X.txt", 8));
    let t = settled(&mut w);
    assert_eq!(t.len(), 2, "{t:?}");
    assert_eq!(
        t.get("x.txt"),
        Some(&Some(7)),
        "Ubuntu keeps its name: {t:?}"
    );

    // Ubuntu holding both spellings from the start: one is renamed for Windows.
    let mut w = world();
    act(&mut w, U, create("y.txt", 1));
    act(&mut w, U, create("Y.txt", 2));
    let t = settled(&mut w);
    assert_eq!(t.len(), 2, "{t:?}");
}

#[test]
fn same_content_and_same_folder_created_twice_become_one() {
    let mut w = world();
    act(&mut w, U, mkdir("d"));
    act(&mut w, W, mkdir("D"));
    act(&mut w, U, create("d/a.txt", 5));
    act(&mut w, W, create("D/A.txt", 5));
    let t = settled(&mut w);
    assert_eq!(t.len(), 2, "{t:?}");
}

/// ADR-003 §5.1: a folder is deleted only when nothing in it is live; a file created into it
/// concurrently brings it back.
#[test]
fn a_file_created_into_a_concurrently_deleted_folder_survives() {
    let mut w = world();
    act(&mut w, U, mkdir("d"));
    act(&mut w, U, create("d/a.txt", 1));
    settled(&mut w);
    act(&mut w, U, delete("d"));
    act(&mut w, W, create("d/new.txt", 2));
    let t = settled(&mut w);
    assert_eq!(t.get("d/new.txt"), Some(&Some(2)), "{t:?}");
    assert_eq!(t.get("d/a.txt"), None, "{t:?}");
}
