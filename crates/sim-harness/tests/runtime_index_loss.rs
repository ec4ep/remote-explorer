#![cfg(test)]
//! R3, I9: a device that loses its index starts again on its disk as it is; what it holds is
//! found again, nothing is taken as deleted, and the devices converge.
use cpfs_core_types::DeviceKind;
use cpfs_sim_harness::{UserOp, runtime::RuntimeWorld};

fn create(world: &mut RuntimeWorld, n: usize, path: &str, data: Option<u32>) {
    assert!(world.user(
        n,
        &UserOp::Create {
            path: path.into(),
            data
        }
    ));
}

fn settled(world: &mut RuntimeWorld) {
    world.settle(40).unwrap();
    let violations = world.violations();
    assert!(violations.is_empty(), "{violations:?}");
}

#[test]
fn a_device_that_lost_its_index_finds_its_files_again() {
    let mut w = RuntimeWorld::new(&[DeviceKind::Ubuntu, DeviceKind::Windows]).unwrap();
    create(&mut w, 0, "a.txt", Some(1));
    create(&mut w, 0, "d", None);
    create(&mut w, 0, "d/b.txt", Some(2));
    settled(&mut w);
    w.lose_index(1).unwrap();
    settled(&mut w);
    assert_eq!(w.fs(1).unwrap().tree(), w.fs(0).unwrap().tree());
    assert_eq!(w.fs(0).unwrap().tree().len(), 3);
}

/// Found by the random runs: a folder made on the device, sent, and the index lost before the
/// hub took the proposal.
#[test]
fn a_proposal_still_on_the_depot_when_the_index_goes() {
    let mut w = RuntimeWorld::new(&[DeviceKind::Ubuntu, DeviceKind::Windows]).unwrap();
    create(&mut w, 1, "b.txt", None);
    w.sync(1).unwrap();
    w.sync(0).unwrap();
    w.lose_index(1).unwrap();
    create(&mut w, 0, "a.txt", None);
    if let Err(e) = w.settle(40) {
        for n in 0..2 {
            eprintln!(
                "device {n}: {:?} findings {:?}",
                w.fs(n).unwrap().tree(),
                w.findings(n)
            );
        }
        panic!("{e}");
    }
    let violations = w.violations();
    assert!(violations.is_empty(), "{violations:?}");
}

/// A file at a temporary name that no entry knows (its device lost the index while it was
/// aside) takes back the name it carries, or one beside it, and syncs like any file.
#[test]
fn a_file_left_at_a_temporary_name_gets_its_name_back() {
    let mut w = RuntimeWorld::new(&[DeviceKind::Ubuntu, DeviceKind::Windows]).unwrap();
    create(&mut w, 0, "report.txt", Some(1));
    settled(&mut w);
    create(&mut w, 1, "~cpfs-aside-0123456789ab-report.txt", Some(2));
    create(&mut w, 1, "~cpfs-aside-ba9876543210-notes.txt", Some(3));
    create(&mut w, 1, "~cpfs-aside-aaaaaaaaaaaa", Some(4));
    settled(&mut w);
    let tree = w.fs(0).unwrap().tree();
    assert_eq!(tree.get("report.txt"), Some(&Some(1)));
    assert_eq!(tree.get("report (khôi phục).txt"), Some(&Some(2)));
    assert_eq!(tree.get("notes.txt"), Some(&Some(3)));
    assert_eq!(tree.get("khôi phục aaaaaaaaaaaa"), Some(&Some(4)));
    assert_eq!(w.fs(1).unwrap().tree(), tree);
}

/// The hub stops between rounds and starts again from its store: what came before and after
/// reaches every device once.
#[test]
fn a_restarted_hub_goes_on_from_its_store() {
    let mut w = RuntimeWorld::new(&[DeviceKind::Ubuntu, DeviceKind::Android]).unwrap();
    create(&mut w, 0, "a.txt", Some(1));
    w.sync(0).unwrap();
    w.hub().unwrap();
    w.crash_hub().unwrap();
    create(&mut w, 1, "b.txt", Some(2));
    w.crash_hub().unwrap();
    settled(&mut w);
    let tree = w.fs(0).unwrap().tree();
    assert_eq!(tree.len(), 2, "{tree:?}");
    assert_eq!(w.fs(1).unwrap().tree(), tree);
}

/// Found by the deep random runs: a delete still on its way when the index goes is sent again
/// by the new index; the hub takes the first, finds the second stale, and the device takes up
/// the deletion instead of waiting on a rebuild nobody does.
#[test]
fn a_delete_sent_twice_across_an_index_loss_settles() {
    let mut w = RuntimeWorld::new(&[DeviceKind::Ubuntu, DeviceKind::Windows]).unwrap();
    create(&mut w, 0, "D", Some(1));
    w.sync(0).unwrap();
    w.hub().unwrap();
    assert!(w.user(0, &UserOp::Delete { path: "D".into() }));
    w.sync(0).unwrap();
    w.lose_index(0).unwrap();
    w.sync(0).unwrap();
    settled(&mut w);
    assert!(w.fs(0).unwrap().tree().is_empty());
    assert!(w.fs(1).unwrap().tree().is_empty());
}
