#![cfg(test)]
#![cfg(target_os = "linux")]
//! The Linux disk over the bounded path layer, on a temporary root with a trash of its own
//! (never the machine's): every change checks what it expects, and a version sync did not
//! expect is never lost.
use cpfs_core_runtime::{ASIDE_PREFIX, Disk, DiskError, FileId, LinuxDisk, sha256};
use cpfs_core_types::{CivilDateTime, DeviceKind, SyncItemId};
use cpfs_path_model::Name;
use cpfs_platform_adapters::guarded_fs::GuardedRoot;
use std::{
    fs,
    io::Write,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

struct Setup {
    _base: tempfile::TempDir,
    root: PathBuf,
    trash: PathBuf,
    disk: LinuxDisk,
}

fn setup() -> Setup {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("root");
    let share = base.path().join("home/.local/share");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(&share).unwrap();
    let guarded = GuardedRoot::init(
        &root,
        std::slice::from_ref(&root),
        SyncItemId::from_bytes([1; 16]),
    )
    .unwrap();
    let trash = share.join("Trash");
    let bin = guarded.open_trash(&trash).unwrap();
    Setup {
        _base: base,
        root,
        trash,
        disk: LinuxDisk::new(guarded, bin, DeviceKind::Ubuntu),
    }
}

fn name(s: &str) -> Name {
    Name::parse(s).unwrap()
}
fn now() -> CivilDateTime {
    CivilDateTime::new(2026, 10, 15, 9, 30, 0).unwrap()
}
/// A user-side write, outside the crate.
fn put(path: &Path, text: &str) {
    fs::File::create_new(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}
/// A user-side rename, outside the crate.
fn mv(from: &Path, to: &Path) {
    let status = std::process::Command::new("mv")
        .arg(from)
        .arg(to)
        .status()
        .unwrap();
    assert!(status.success());
}
fn trashed(s: &Setup) -> usize {
    fs::read_dir(s.trash.join("files")).map_or(0, |d| d.count())
}

impl Setup {
    fn find(&mut self, parent: Option<FileId>, n: &str) -> Option<FileId> {
        self.disk.scan().unwrap().lookup(parent, n)
    }
}

#[test]
fn the_scan_sees_files_and_dirs_by_identity_and_nothing_else() {
    let mut s = setup();
    fs::create_dir(s.root.join("Docs")).unwrap();
    put(&s.root.join("Docs/a.txt"), "aa");
    symlink("/etc", s.root.join("link")).unwrap();
    put(&s.root.join("Thumbs.db"), "x");
    let scan = s.disk.scan().unwrap();
    let docs = scan.lookup(None, "Docs").unwrap();
    let a = scan.lookup(Some(docs), "a.txt").unwrap();
    assert!(scan.nodes[&docs].dir);
    assert_eq!(scan.nodes[&a].size, 2);
    // Neither the marker nor ignored names are content; the symlink and the name no device can
    // hold are counted.
    assert_eq!(scan.lookup(None, ".cpfs-root"), None);
    assert_eq!(scan.lookup(None, "Thumbs.db"), None);
    assert_eq!(scan.lookup(None, "link"), None);
    assert_eq!(scan.skipped, 1);
    assert_eq!(s.disk.read(a).unwrap(), b"aa");
    // A rename keeps the identity.
    mv(&s.root.join("Docs/a.txt"), &s.root.join("b.txt"));
    assert_eq!(s.find(None, "b.txt"), Some(a));
    assert_eq!(FileId::from_bytes(&a.to_bytes()), Some(a));
    assert_eq!(FileId::from_bytes(&[1, 2]), None);
}

#[test]
fn sync_creates_renames_and_never_replaces() {
    let mut s = setup();
    s.disk.scan().unwrap();
    let dir = s.disk.create_dir(None, &name("Docs")).unwrap();
    let file = s
        .disk
        .create_file(Some(dir), &name("a.txt"), &mut &b"one"[..])
        .unwrap();
    assert_eq!(s.disk.read(file).unwrap(), b"one");
    assert_eq!(
        s.disk
            .create_file(Some(dir), &name("a.txt"), &mut &b"two"[..]),
        Err(DiskError::Exists)
    );
    // A directory moved aside keeps its children reachable.
    let aside = name(&format!("{ASIDE_PREFIX}1"));
    s.disk.rename(dir, None, &aside).unwrap();
    assert_eq!(s.disk.read(file).unwrap(), b"one");
    s.disk.scan().unwrap();
    assert_eq!(s.find(Some(dir), "a.txt"), Some(file));
    s.disk.rename(dir, None, &name("Docs")).unwrap();
    s.disk.create_dir(None, &name("Other")).unwrap();
    assert_eq!(
        s.disk.rename(dir, None, &name("Other")),
        Err(DiskError::Exists)
    );
    assert_eq!(
        fs::read_to_string(s.root.join("Docs/a.txt")).unwrap(),
        "one"
    );
}

#[test]
fn a_replace_trashes_only_the_version_sync_expected() {
    let mut s = setup();
    put(&s.root.join("a.txt"), "one");
    let a = s.find(None, "a.txt").unwrap();
    let new = s
        .disk
        .replace(a, sha256(b"one"), &mut &b"two"[..], now())
        .unwrap()
        .unwrap();
    assert_ne!(new, a);
    assert_eq!(fs::read_to_string(s.root.join("a.txt")).unwrap(), "two");
    assert_eq!(trashed(&s), 1);
    // The old version is in the trash under its real name.
    assert_eq!(
        fs::read_to_string(s.trash.join("files/a.txt")).unwrap(),
        "one"
    );
    // The user saved something else meanwhile: it stays, sync's content does not go in.
    assert_eq!(
        s.disk
            .replace(new, sha256(b"one"), &mut &b"three"[..], now()),
        Ok(None)
    );
    assert_eq!(fs::read_to_string(s.root.join("a.txt")).unwrap(), "two");
    assert_eq!(trashed(&s), 1);
    // Replaced by another inode since the scan: nothing happens.
    mv(&s.root.join("a.txt"), &s.root.join("old.txt"));
    put(&s.root.join("a.txt"), "user");
    assert_eq!(
        s.disk
            .replace(new, sha256(b"two"), &mut &b"four"[..], now()),
        Ok(None)
    );
    assert_eq!(fs::read_to_string(s.root.join("a.txt")).unwrap(), "user");
    assert_eq!(fs::read_to_string(s.root.join("old.txt")).unwrap(), "two");
    let leftovers: Vec<_> = fs::read_dir(&s.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with(".cpfs-tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn only_the_expected_version_goes_to_the_trash() {
    let mut s = setup();
    put(&s.root.join("a.txt"), "one");
    fs::create_dir(s.root.join("dir")).unwrap();
    let a = s.find(None, "a.txt").unwrap();
    let dir = s.find(None, "dir").unwrap();
    assert_eq!(
        s.disk.trash(a, Some(sha256(b"other")), now()),
        Err(DiskError::Changed)
    );
    assert!(s.root.join("a.txt").exists());
    s.disk.trash(a, Some(sha256(b"one")), now()).unwrap();
    s.disk.trash(dir, None, now()).unwrap();
    assert!(!s.root.join("a.txt").exists() && !s.root.join("dir").exists());
    assert_eq!(trashed(&s), 2);
    assert_eq!(s.disk.read(a), Err(DiskError::Unknown));
}

/// The trash went away after the disk was opened: the old version of a replace is kept under a
/// conflict name next to the new one, and a delete refuses; nothing is lost.
#[test]
fn without_a_trash_old_versions_are_kept_beside() {
    let mut s = setup();
    put(&s.root.join("a.txt"), "one");
    fs::create_dir(s.root.join("dir")).unwrap();
    put(&s.root.join("dir/b.txt"), "bee");
    let a = s.find(None, "a.txt").unwrap();
    let dir = s.find(None, "dir").unwrap();
    let b = s.find(Some(dir), "b.txt").unwrap();
    mv(&s.trash, &s.trash.with_file_name("Trash-gone"));
    assert!(
        s.disk
            .replace(a, sha256(b"one"), &mut &b"two"[..], now())
            .unwrap()
            .is_some()
    );
    assert!(
        s.disk
            .replace(b, sha256(b"bee"), &mut &b"bee2"[..], now())
            .unwrap()
            .is_some()
    );
    let names = |p: &Path| -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    };
    let top = names(&s.root);
    let kept = top
        .iter()
        .find(|n| n.starts_with("a.conflict-ubuntu-") && n.ends_with(".txt"));
    assert_eq!(
        fs::read_to_string(s.root.join(kept.unwrap())).unwrap(),
        "one"
    );
    assert_eq!(fs::read_to_string(s.root.join("a.txt")).unwrap(), "two");
    let inner = names(&s.root.join("dir"));
    assert_eq!(inner.len(), 2, "{inner:?}");
    s.disk.scan().unwrap();
    let a2 = s.find(None, "a.txt").unwrap();
    assert!(matches!(
        s.disk.trash(a2, Some(sha256(b"two")), now()),
        Err(DiskError::Fs(..))
    ));
    assert!(s.root.join("a.txt").exists());
}

#[test]
fn vanished_and_oversized_entries_are_reported() {
    let mut s = setup();
    put(&s.root.join("a.txt"), "one");
    let status = std::process::Command::new("truncate")
        .args(["-s", "300M"])
        .arg(s.root.join("big.bin"))
        .status()
        .unwrap();
    assert!(status.success());
    let a = s.find(None, "a.txt").unwrap();
    let big = s.find(None, "big.bin").unwrap();
    assert_eq!(s.disk.read(big), Err(DiskError::TooLarge));
    // Removed by the user after the scan: nothing to replace, nothing written.
    mv(
        &s.root.join("a.txt"),
        &s.trash.with_file_name("elsewhere.txt"),
    );
    assert_eq!(
        s.disk.replace(a, sha256(b"one"), &mut &b"two"[..], now()),
        Ok(None)
    );
    assert!(!s.root.join("a.txt").exists());
    assert!(matches!(s.disk.read(a), Err(DiskError::Fs(..))));
    let gone = FileId { dev: 0, ino: 0 };
    assert_eq!(s.disk.read(gone), Err(DiskError::Unknown));
    assert_eq!(
        s.disk.rename(gone, None, &name("x")),
        Err(DiskError::Unknown)
    );
    assert_eq!(
        s.disk.create_dir(Some(gone), &name("x")),
        Err(DiskError::Unknown)
    );
}
