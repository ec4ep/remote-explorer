#![cfg(test)]
//! ADR-006 §3, D59: a name a device's file system cannot hold (`a:b.txt` on Windows or Android)
//! stays out of that device without stopping it; the device is told, the rest converges, and the
//! entry arrives once its source gives it a name every device can hold.
use cpfs_core_types::DeviceKind;
use cpfs_sim_harness::{UserOp, runtime::RuntimeWorld};
use std::collections::BTreeMap;

fn create(world: &mut RuntimeWorld, path: &str, data: Option<u32>) {
    assert!(world.user(
        0,
        &UserOp::Create {
            path: path.into(),
            data
        }
    ));
}

fn tree(world: &mut RuntimeWorld, n: usize) -> BTreeMap<String, Option<u32>> {
    world.fs(n).unwrap().tree()
}

#[test]
fn names_a_device_cannot_hold_stay_out_and_the_rest_converges() {
    let kinds = [DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android];
    let mut w = RuntimeWorld::new(&kinds).unwrap();
    create(&mut w, "ok.txt", Some(1));
    create(&mut w, "a:b.txt", Some(2));
    create(&mut w, "q?", None);
    create(&mut w, "q?/inside.txt", Some(3));
    // Converges: nothing is fetched again and again for a name that cannot be made.
    w.settle(30).unwrap();
    let only_ok: BTreeMap<String, Option<u32>> = [("ok.txt".to_owned(), Some(1))].into();
    for n in 1..3 {
        assert_eq!(tree(&mut w, n), only_ok, "device {n}");
        assert_eq!(w.findings(n), ["name.unrepresentable"], "device {n}");
    }
    assert_eq!(tree(&mut w, 0).len(), 4);
    assert!(w.findings(0).is_empty());
    // Renamed at the source: it arrives everywhere.
    assert!(w.user(
        0,
        &UserOp::Rename {
            path: "a:b.txt".into(),
            to: "a-b.txt".into()
        }
    ));
    assert!(w.user(
        0,
        &UserOp::Rename {
            path: "q?".into(),
            to: "q".into()
        }
    ));
    w.settle(30).unwrap();
    let all = tree(&mut w, 0);
    assert_eq!(all.get("a-b.txt"), Some(&Some(2)));
    assert_eq!(all.get("q/inside.txt"), Some(&Some(3)));
    for n in 1..3 {
        assert_eq!(tree(&mut w, n), all, "device {n}");
        assert!(w.findings(n).is_empty(), "device {n}: {:?}", w.findings(n));
    }
}

#[test]
fn a_synced_file_renamed_to_such_a_name_stays_at_its_old_name_there() {
    let kinds = [DeviceKind::Ubuntu, DeviceKind::Android];
    let mut w = RuntimeWorld::new(&kinds).unwrap();
    create(&mut w, "ok.txt", Some(1));
    w.settle(30).unwrap();
    let rename = |w: &mut RuntimeWorld, from: &str, to: &str| {
        assert!(w.user(
            0,
            &UserOp::Rename {
                path: from.into(),
                to: to.into()
            }
        ));
    };
    rename(&mut w, "ok.txt", "o:k.txt");
    w.settle(30).unwrap();
    let kept: BTreeMap<String, Option<u32>> = [("ok.txt".to_owned(), Some(1))].into();
    assert_eq!(tree(&mut w, 1), kept);
    assert!(!w.findings(1).is_empty());
    // Named again so every device can hold it: the file moves there too.
    rename(&mut w, "o:k.txt", "ok-2.txt");
    w.settle(30).unwrap();
    let moved: BTreeMap<String, Option<u32>> = [("ok-2.txt".to_owned(), Some(1))].into();
    assert_eq!(tree(&mut w, 0), moved);
    assert_eq!(tree(&mut w, 1), moved);
    assert!(w.findings(1).is_empty(), "{:?}", w.findings(1));
}
