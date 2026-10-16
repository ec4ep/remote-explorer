#![cfg(test)]
#![cfg(any(target_os = "linux", target_os = "android"))]
//! Adversarial tests of the bounded path layer. Hostile setup (moving the root, swapping
//! entries, FIFOs, bind mounts) runs through external `mv`/`mkfifo`/`unshare`, so the tests
//! need no lint exemption. Several reproduce findings of the security review of 2026-10-15.
use cpfs_core_types::{Classify, SyncItemId};
use cpfs_path_model::{Linux, RelPath, RootLength, ValidPath, validate};
use cpfs_platform_adapters::guarded_fs::{
    Failure, GuardError, GuardedRoot, Kind, MARKER, Rollback,
};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::Duration,
};

fn vp(s: &str) -> ValidPath<Linux> {
    validate::<Linux>(RelPath::parse(s).unwrap(), RootLength::ZERO)
        .into_valid()
        .unwrap()
}
fn item(n: u8) -> SyncItemId {
    SyncItemId::from_bytes([n; 16])
}
fn sh(args: &[&str]) {
    let status = Command::new(args[0]).args(&args[1..]).status().unwrap();
    assert!(status.success(), "{args:?}");
}
fn read(mut file: fs::File) -> String {
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    text
}
/// Writes a file without going through the crate (hostile or user-side setup).
fn put(path: &Path, text: &str) {
    fs::File::create_new(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}
fn temp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".cpfs-tmp-"))
        .collect()
}

/// base/root (allowlisted) and base/outside holding a secret.
struct Fixture {
    base: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

fn fixture() -> Fixture {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("root");
    let outside = base.path().join("outside");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    put(&outside.join("secret"), "secret");
    Fixture {
        base,
        root,
        outside,
    }
}

impl Fixture {
    fn allow(&self) -> Vec<PathBuf> {
        vec![self.root.clone()]
    }
    fn root(&self) -> GuardedRoot<Linux> {
        GuardedRoot::init(&self.root, &self.allow(), item(1)).unwrap()
    }
}

/// `a.txt` = "one", then a staged replacement "two" committed; returns the displaced handle.
fn replaced(root: &GuardedRoot<Linux>) -> cpfs_platform_adapters::guarded_fs::Displaced {
    root.write_new(&vp("a.txt"), &mut &b"one"[..]).unwrap();
    let expect = root.stat(&vp("a.txt")).unwrap().unwrap().ident;
    let staged = root.stage(&vp("a.txt"), &mut &b"two"[..]).unwrap();
    root.commit_replace(staged, expect).unwrap()
}

/// GF7: listing shows names and kinds without following anything, and refuses what a walk
/// refuses (a symlinked directory, a nested root).
#[test]
fn listing_reads_without_following() {
    let f = fixture();
    let root = f.root();
    fs::create_dir(f.root.join("dir")).unwrap();
    put(&f.root.join("dir/b.txt"), "b");
    put(&f.root.join("a.txt"), "aa");
    symlink(&f.outside, f.root.join("link")).unwrap();
    sh(&["mkfifo", f.root.join("pipe").to_str().unwrap()]);
    let top = root.list(None).unwrap();
    let kinds: Vec<(&str, Kind)> = top
        .entries
        .iter()
        .map(|(n, m)| (n.as_str(), m.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            (MARKER, Kind::File),
            ("a.txt", Kind::File),
            ("dir", Kind::Dir),
            ("link", Kind::Symlink),
            ("pipe", Kind::Other),
        ]
    );
    assert_eq!(top.entries[1].1.size, 2);
    assert_eq!(top.not_utf8, 0);
    let inside = root.list(Some(&vp("dir"))).unwrap();
    assert_eq!(inside.entries.len(), 1);
    assert_eq!(inside.entries[0].0, "b.txt");
    assert_eq!(
        root.list(Some(&vp("link"))).err(),
        Some(GuardError::Symlink)
    );
    assert_eq!(
        root.list(Some(&vp("a.txt"))).err(),
        Some(GuardError::NotADirectory)
    );
    assert_eq!(
        root.list(Some(&vp("missing"))).err(),
        Some(GuardError::NotFound)
    );
    // Another item's root inside this one.
    GuardedRoot::<Linux>::init(&f.root.join("dir"), &[f.root.join("dir")], item(2)).unwrap();
    assert_eq!(
        root.list(Some(&vp("dir"))).err(),
        Some(GuardError::NestedRoot)
    );
    // A name that is not UTF-8 is counted, not listed.
    sh(&[
        "sh",
        "-c",
        &format!("touch \"{}/$(printf '\\377')\"", f.root.display()),
    ]);
    let top = root.list(None).unwrap();
    assert_eq!(top.not_utf8, 1);
    assert_eq!(top.entries.len(), 5);
}

/// GF9: a working file is private, readable and writable through its handle, removed only while
/// its name is still the inode this layer created.
#[test]
fn scratch_files_are_private_and_only_ever_remove_themselves() {
    use std::io::{Seek, SeekFrom};
    let f = fixture();
    let root = f.root();
    let mut s = root.scratch().unwrap();
    s.file().write_all(b"ciphertext").unwrap();
    s.file().seek(SeekFrom::Start(0)).unwrap();
    let mut back = String::new();
    s.file().read_to_string(&mut back).unwrap();
    assert_eq!(back, "ciphertext");
    let path = f.root.join(s.temp_name());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    root.drop_scratch(s).unwrap();
    assert!(!path.exists());
    // Something else under its name: left alone, the handle comes back.
    let s = root.scratch().unwrap();
    let path = f.root.join(s.temp_name());
    sh(&[
        "mv",
        "-f",
        f.outside.join("secret").to_str().unwrap(),
        path.to_str().unwrap(),
    ]);
    let (error, s) = root.drop_scratch(s).unwrap_err();
    assert_eq!(error, GuardError::Raced);
    assert_eq!(fs::read_to_string(&path).unwrap(), "secret");
    assert!(s.temp_name().starts_with(".cpfs-tmp-"));
}

/// GF9 after a restart: a working file is found again only by its temp name and the very inode
/// recorded for it; anything else under that name (another file, a symlink) is left untouched.
#[test]
fn a_working_file_is_reopened_only_while_its_name_holds_that_inode() {
    use std::io::{Seek, SeekFrom};
    let f = fixture();
    let root = f.root();
    let mut s = root.scratch().unwrap();
    s.file().write_all(b"sealed part").unwrap();
    let (name, ident) = (s.temp_name().to_owned(), s.ident());
    drop(s);
    let mut again = root.reopen_scratch(&name, ident).unwrap().unwrap();
    let mut back = String::new();
    again.file().seek(SeekFrom::Start(0)).unwrap();
    again.file().read_to_string(&mut back).unwrap();
    assert_eq!(back, "sealed part");
    root.drop_scratch(again).unwrap();
    assert_eq!(root.reopen_scratch(&name, ident).unwrap().map(drop), None);
    // Another file, then a symlink, under the recorded name.
    let path = f.root.join(&name);
    put(&path, "someone else's");
    assert_eq!(root.reopen_scratch(&name, ident).unwrap().map(drop), None);
    sh(&[
        "ln",
        "-sfn",
        f.outside.join("secret").to_str().unwrap(),
        path.to_str().unwrap(),
    ]);
    assert!(
        fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(root.reopen_scratch(&name, ident).unwrap().map(drop), None);
    assert_eq!(
        fs::read_to_string(f.outside.join("secret")).unwrap(),
        "secret"
    );
    // Only temp names are ever reopened.
    assert_eq!(
        root.reopen_scratch("a.txt", ident).unwrap_err(),
        GuardError::NotAFile
    );
}

/// A listing can stop early: a huge directory is never read to its end for one answer.
#[test]
fn a_listing_reads_no_further_than_asked() {
    let f = fixture();
    let root = f.root();
    for n in 0..9 {
        put(&f.root.join(format!("f{n}")), "x");
    }
    // The marker counts as an entry too: ten in all.
    let (some, more) = root.list_up_to(None, 4).unwrap();
    assert_eq!(some.entries.len(), 4);
    assert!(more);
    let mut names: Vec<&str> = some.entries.iter().map(|(n, _)| n.as_str()).collect();
    let sorted = {
        let mut s = names.clone();
        s.sort_unstable();
        s
    };
    assert_eq!(names, sorted);
    names.dedup();
    assert_eq!(names.len(), 4);
    let (all, more) = root.list_up_to(None, 10).unwrap();
    assert_eq!((all.entries.len(), more), (10, false));
    assert_eq!(all, root.list(None).unwrap());
}

#[test]
fn roots_need_the_allowlist_and_this_items_marker() {
    let f = fixture();
    let allow = f.allow();
    let open = |p: &Path, n| GuardedRoot::<Linux>::open(p, &allow, item(n)).err();
    assert_eq!(open(&f.root, 1), Some(GuardError::MarkerMissing));
    assert_eq!(
        GuardedRoot::<Linux>::init(&f.outside, &allow, item(1)).err(),
        Some(GuardError::NotAllowed)
    );
    assert_eq!(
        open(&f.base.path().join("gone"), 1),
        Some(GuardError::RootMissing)
    );
    drop(f.root());
    assert_eq!(open(&f.root, 1), None);
    assert_eq!(open(&f.root, 2), Some(GuardError::MarkerMismatch));
    assert_eq!(
        GuardedRoot::<Linux>::init(&f.root, &allow, item(1)).err(),
        Some(GuardError::Exists)
    );
    assert_eq!(open(&f.outside.join("..").join("root"), 1), None);
    // A marker that is a symlink to a matching file elsewhere is not evidence.
    put(&f.outside.join("marker"), &item(1).to_string());
    let moved_marker = f.outside.join("old-marker");
    sh(&[
        "mv",
        f.root.join(MARKER).to_str().unwrap(),
        moved_marker.to_str().unwrap(),
    ]);
    symlink(f.outside.join("marker"), f.root.join(MARKER)).unwrap();
    assert_eq!(open(&f.root, 1), Some(GuardError::Symlink));
}

/// Review finding (Medium): a FIFO as marker made every write hang forever.
#[test]
fn a_fifo_marker_or_file_is_refused_without_hanging() {
    let f = fixture();
    let root = f.root();
    sh(&["mkfifo", f.root.join("pipe").to_str().unwrap()]);
    let marker = f.root.join(MARKER);
    sh(&[
        "mv",
        marker.to_str().unwrap(),
        f.outside.join("m").to_str().unwrap(),
    ]);
    sh(&["mkfifo", marker.to_str().unwrap()]);
    let (done, results) = mpsc::channel();
    let allow = f.allow();
    let root_path = f.root.clone();
    std::thread::spawn(move || {
        let write = root.write_new(&vp("x"), &mut &b"x"[..]).err();
        let read = root.open_read(&vp("pipe")).err();
        let open = GuardedRoot::<Linux>::open(&root_path, &allow, item(1)).err();
        done.send((write, read, open)).unwrap();
    });
    let (write, read, open) = results.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(write, Some(GuardError::MarkerMismatch));
    assert_eq!(read, Some(GuardError::NotAFile));
    assert_eq!(open, Some(GuardError::MarkerMismatch));
}

#[test]
fn symlinks_anywhere_on_the_path_are_never_followed() {
    let f = fixture();
    let root = f.root();
    symlink(&f.outside, f.root.join("link")).unwrap();
    symlink(f.outside.join("secret"), f.root.join("leak")).unwrap();
    assert_eq!(
        root.write_new(&vp("link/x"), &mut &b"x"[..]).err(),
        Some(GuardError::Symlink)
    );
    assert_eq!(
        root.create_dir(&vp("link/d")).err(),
        Some(GuardError::Symlink)
    );
    assert_eq!(root.open_read(&vp("leak")).err(), Some(GuardError::Symlink));
    let staged = root.stage(&vp("leak"), &mut &b"x"[..]).unwrap();
    let leak = root.stat(&vp("leak")).unwrap().unwrap();
    assert_eq!(leak.kind, Kind::Symlink);
    match root.commit_replace(staged, leak.ident) {
        Err(Failure::NotDone(GuardError::NotAFile, staged)) => root.discard(staged).unwrap(),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        root.stat(&vp("link/secret")).err(),
        Some(GuardError::Symlink)
    );
    assert_eq!(
        fs::read_dir(&f.outside).unwrap().count(),
        1,
        "nothing written outside"
    );
    assert_eq!(
        fs::read_to_string(f.outside.join("secret")).unwrap(),
        "secret"
    );
    assert!(temp_files(&f.root).is_empty());
}

#[test]
fn new_files_never_overwrite_and_get_umask_permissions() {
    let f = fixture();
    let root = f.root();
    let dir = root.create_dir(&vp("d")).unwrap();
    assert_eq!(dir.meta.kind, Kind::Dir);
    let written = root.write_new(&vp("d/a.txt"), &mut &b"one"[..]).unwrap();
    assert_eq!(
        (written.meta.kind, written.meta.size, written.durable),
        (Kind::File, 3, true)
    );
    let umask_out = Command::new("sh").args(["-c", "umask"]).output().unwrap();
    let umask =
        u32::from_str_radix(String::from_utf8(umask_out.stdout).unwrap().trim(), 8).unwrap();
    let mode = fs::metadata(f.root.join("d/a.txt"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o666 & !umask);
    assert_eq!(written.meta.mode, mode);
    assert_eq!(
        root.write_new(&vp("d/a.txt"), &mut &b"two"[..]).err(),
        Some(GuardError::Exists)
    );
    assert_eq!(read(root.open_read(&vp("d/a.txt")).unwrap()), "one");
    assert!(temp_files(&f.root.join("d")).is_empty());
    assert_eq!(root.create_dir(&vp("d")).err(), Some(GuardError::Exists));
    assert_eq!(root.stat(&vp("d/missing")).unwrap(), None);
    assert_eq!(root.open_read(&vp("d")).err(), Some(GuardError::NotAFile));
    assert_eq!(
        root.write_new(&vp("nope/a"), &mut &b""[..]).err(),
        Some(GuardError::NotFound)
    );
    assert_eq!(
        root.write_new(&vp("d/a.txt/x"), &mut &b""[..]).err(),
        Some(GuardError::NotADirectory)
    );
}

#[test]
fn replacing_keeps_the_old_version_its_mode_and_the_journaled_name() {
    let f = fixture();
    let root = f.root();
    root.write_new(&vp("a.txt"), &mut &b"one"[..]).unwrap();
    fs::set_permissions(f.root.join("a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
    let expect = root.stat(&vp("a.txt")).unwrap().unwrap().ident;
    let staged = root.stage(&vp("a.txt"), &mut &b"two"[..]).unwrap();
    // The temp name is known before anything moves, so it can be journaled.
    let journaled = staged.temp_name().to_owned();
    assert_eq!(read(root.open_read(&vp("a.txt")).unwrap()), "one");
    let displaced = root.commit_replace(staged, expect).unwrap();
    assert!(displaced.durable());
    assert_eq!(displaced.temp_name(), journaled);
    assert_eq!(read(displaced.old().unwrap()), "one");
    assert_eq!(read(root.open_read(&vp("a.txt")).unwrap()), "two");
    let mode = fs::metadata(f.root.join("a.txt"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o640, "the replacement keeps the old permissions");
    // Crash: the handle is lost; the journal re-attaches the entry by its recorded name.
    drop(displaced);
    let reattached = root.reattach(&vp("a.txt"), &journaled).unwrap();
    assert_eq!(read(reattached.old().unwrap()), "one");
    assert_eq!(
        root.reattach(&vp("a.txt"), "a.txt").err(),
        Some(GuardError::NotAFile)
    );
    // Keeping on a taken name fails but returns the handle (review finding, Medium).
    root.write_new(&vp("taken"), &mut &b"x"[..]).unwrap();
    let held = root.keep_as(reattached, &vp("taken")).unwrap_err();
    assert_eq!(held.error, GuardError::Exists);
    let kept = root.keep_as(held.displaced, &vp("a (old).txt")).unwrap();
    assert_eq!(kept.meta.size, 3);
    assert_eq!(read(root.open_read(&vp("a (old).txt")).unwrap()), "one");
    assert_eq!(read(root.open_read(&vp("taken")).unwrap()), "x");
    assert!(temp_files(&f.root).is_empty());
}

#[test]
fn rollback_restores_the_old_version_and_drops_only_our_own_content() {
    let f = fixture();
    let root = f.root();
    let displaced = replaced(&root);
    assert!(matches!(root.rollback(displaced).unwrap(), Rollback::Done));
    assert_eq!(read(root.open_read(&vp("a.txt")).unwrap()), "one");
    assert!(temp_files(&f.root).is_empty());
    let reattached = {
        let d = replaced_again(&root);
        let name = d.temp_name().to_owned();
        drop(d);
        root.reattach(&vp("a.txt"), &name).unwrap()
    };
    // A re-attached handle cannot prove which inode was ours: no rollback, nothing deleted.
    let held = root.rollback(reattached).unwrap_err();
    assert_eq!(held.error, GuardError::Unsupported);
    root.keep_as(held.displaced, &vp("a (old).txt")).unwrap();
}

fn replaced_again(root: &GuardedRoot<Linux>) -> cpfs_platform_adapters::guarded_fs::Displaced {
    let expect = root.stat(&vp("a.txt")).unwrap().unwrap().ident;
    let staged = root.stage(&vp("a.txt"), &mut &b"three"[..]).unwrap();
    root.commit_replace(staged, expect).unwrap()
}

/// Review finding (High): an editor saving `a.txt` while the caller checked the old version
/// had its save deleted by `rollback`. Now the newer save stays and the old one is kept.
#[test]
fn rollback_never_touches_a_newer_save_by_the_user() {
    let f = fixture();
    let root = f.root();
    let displaced = replaced(&root);
    put(&f.root.join("editor.tmp"), "USER-SAVE");
    let target = f.root.join("a.txt");
    sh(&[
        "mv",
        f.root.join("editor.tmp").to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    let Rollback::Kept(old) = root.rollback(displaced).unwrap() else {
        panic!("the newer save must not be swapped away");
    };
    assert_eq!(read(root.open_read(&vp("a.txt")).unwrap()), "USER-SAVE");
    assert_eq!(read(old.old().unwrap()), "one");
    root.keep_as(old, &vp("a (old).txt")).unwrap();
    assert_eq!(read(root.open_read(&vp("a (old).txt")).unwrap()), "one");
    assert!(temp_files(&f.root).is_empty());
}

/// Review finding (Medium): a directory (or another file) moved onto the target before the
/// commit is never swapped away; the staged content is returned and can be discarded.
#[test]
fn a_target_swapped_before_commit_is_left_alone() {
    let f = fixture();
    let root = f.root();
    root.write_new(&vp("a.txt"), &mut &b"one"[..]).unwrap();
    root.create_dir(&vp("photos")).unwrap();
    root.write_new(&vp("photos/img.jpg"), &mut &b"jpg"[..])
        .unwrap();
    let expect = root.stat(&vp("a.txt")).unwrap().unwrap().ident;
    let staged = root.stage(&vp("a.txt"), &mut &b"two"[..]).unwrap();
    let path = |n: &str| f.root.join(n).to_str().unwrap().to_owned();
    sh(&["mv", &path("a.txt"), &path("a.moved")]);
    sh(&["mv", &path("photos"), &path("a.txt")]);
    let staged = match root.commit_replace(staged, expect) {
        Err(Failure::NotDone(GuardError::NotAFile, staged)) => staged,
        other => panic!("{other:?}"),
    };
    // Same with a different regular file in place: refused by identity.
    sh(&["mv", &path("a.txt"), &path("photos")]);
    put(&f.root.join("a.txt"), "other");
    let staged = match root.commit_replace(staged, expect) {
        Err(Failure::NotDone(GuardError::Raced, staged)) => staged,
        other => panic!("{other:?}"),
    };
    root.discard(staged).unwrap();
    assert_eq!(read(root.open_read(&vp("photos/img.jpg")).unwrap()), "jpg");
    assert_eq!(read(root.open_read(&vp("a.txt")).unwrap()), "other");
    assert_eq!(read(root.open_read(&vp("a.moved")).unwrap()), "one");
    assert!(temp_files(&f.root).is_empty());
}

#[test]
fn discard_removes_only_our_own_staged_inode() {
    let f = fixture();
    let root = f.root();
    let staged = root.stage(&vp("a.txt"), &mut &b"ours"[..]).unwrap();
    let temp = f.root.join(staged.temp_name());
    put(&f.root.join("theirs"), "THEIRS");
    sh(&[
        "mv",
        f.root.join("theirs").to_str().unwrap(),
        temp.to_str().unwrap(),
    ]);
    let held = root.discard(staged).unwrap_err();
    assert_eq!(held.error, GuardError::Raced);
    assert_eq!(fs::read_to_string(&temp).unwrap(), "THEIRS");
    root.keep_as(held.displaced, &vp("theirs")).unwrap();
}

#[test]
fn renames_never_replace_nest_or_move_into_themselves() {
    let f = fixture();
    let root = f.root();
    root.create_dir(&vp("d")).unwrap();
    root.create_dir(&vp("d/e")).unwrap();
    root.write_new(&vp("a"), &mut &b"a"[..]).unwrap();
    root.write_new(&vp("b"), &mut &b"b"[..]).unwrap();
    assert_eq!(
        root.rename(&vp("d"), &vp("d/e/f")).err(),
        Some(GuardError::IntoItself)
    );
    assert_eq!(
        root.rename(&vp("a"), &vp("b")).err(),
        Some(GuardError::Exists)
    );
    assert_eq!(
        root.rename(&vp("d"), &vp("b")).err(),
        Some(GuardError::Exists)
    );
    let moved = root.rename(&vp("a"), &vp("d/e/a")).unwrap();
    assert!(moved.durable);
    assert_eq!(read(root.open_read(&vp("d/e/a")).unwrap()), "a");
    assert_eq!(read(root.open_read(&vp("b")).unwrap()), "b");
    // Review finding (Low): a directory holding another item's marker is another root.
    root.create_dir(&vp("inner")).unwrap();
    put(&f.root.join("inner").join(MARKER), &item(2).to_string());
    assert_eq!(
        root.write_new(&vp("inner/x"), &mut &b"x"[..]).err(),
        Some(GuardError::NestedRoot)
    );
    assert_eq!(
        root.rename(&vp("inner"), &vp("moved")).err(),
        Some(GuardError::NestedRoot)
    );
}

#[test]
fn a_root_moved_or_unmarked_after_opening_refuses_every_write() {
    let f = fixture();
    let root = f.root();
    let staged = root.stage(&vp("a.txt"), &mut &b"x"[..]).unwrap();
    let moved = f.root.with_file_name("root-old");
    sh(&["mv", f.root.to_str().unwrap(), moved.to_str().unwrap()]);
    fs::create_dir(&f.root).unwrap();
    put(&f.root.join(MARKER), &item(1).to_string());
    assert_eq!(
        root.write_new(&vp("x"), &mut &b"x"[..]).err(),
        Some(GuardError::RootChanged)
    );
    assert_eq!(
        root.create_dir(&vp("x")).err(),
        Some(GuardError::RootChanged)
    );
    match root.commit_new(staged) {
        Err((GuardError::RootChanged, staged)) => assert!(root.discard(staged).is_ok()),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        fs::read_dir(&moved).unwrap().count(),
        1,
        "only the marker in the old root"
    );
    // Same directory, marker removed: writes stop too (I9).
    let g = fixture();
    let root = g.root();
    sh(&[
        "mv",
        g.root.join(MARKER).to_str().unwrap(),
        g.outside.join("m").to_str().unwrap(),
    ]);
    assert_eq!(
        root.write_new(&vp("x"), &mut &b"x"[..]).err(),
        Some(GuardError::MarkerMissing)
    );
}

#[test]
fn permission_denied_is_reported_as_needing_the_user() {
    let f = fixture();
    let root = f.root();
    root.create_dir(&vp("ro")).unwrap();
    fs::set_permissions(f.root.join("ro"), fs::Permissions::from_mode(0o500)).unwrap();
    let uid = Command::new("id").arg("-u").output().unwrap();
    let as_root = String::from_utf8(uid.stdout).unwrap().trim() == "0";
    let result = root.write_new(&vp("ro/x"), &mut &b"x"[..]).err();
    fs::set_permissions(f.root.join("ro"), fs::Permissions::from_mode(0o700)).unwrap();
    if as_root {
        eprintln!("SKIP: running as root, permission bits do not deny");
    } else {
        assert_eq!(result, Some(GuardError::Denied));
    }
}

/// Review finding (Medium): a bind mount on the same device passed the `st_dev` check.
/// Needs unprivileged user namespaces (`unshare -rm`); where they are unavailable the check
/// is reported as not run, never as passed.
#[test]
fn a_bind_mount_inside_the_root_is_a_boundary() {
    let f = fixture();
    drop(f.root());
    fs::create_dir(f.root.join("mnt")).unwrap();
    put(&f.base.path().join(".bind-probe"), "");
    if !Command::new("unshare")
        .args(["-rm", "true"])
        .status()
        .is_ok_and(|s| s.success())
    {
        eprintln!("SKIP: unprivileged user namespaces unavailable; bind mount not checked here");
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let script = format!(
        "mount --bind '{}' '{}' && exec '{}' --exact bind_mount_probe_inside_namespace --nocapture",
        f.outside.display(),
        f.root.join("mnt").display(),
        exe.display()
    );
    let status = Command::new("unshare")
        .args(["-rm", "sh", "-c", &script])
        .current_dir(f.base.path())
        .status()
        .unwrap();
    assert!(status.success());
    let verdict = fs::read_to_string(f.base.path().join(".bind-result")).unwrap();
    assert_eq!(verdict, "fs.mount_boundary");
    assert!(
        !f.outside.join("x").exists(),
        "nothing written through the bind mount"
    );
}

/// Runs inside the namespace of the test above (found through the probe file in the working
/// directory); in a normal run there is no probe file and nothing to check.
#[test]
fn bind_mount_probe_inside_namespace() {
    let base = std::env::current_dir().unwrap();
    if !base.join(".bind-probe").exists() {
        return;
    }
    let root = base.join("root");
    let guarded = GuardedRoot::<Linux>::open(&root, std::slice::from_ref(&root), item(1)).unwrap();
    let verdict = guarded
        .write_new(&vp("mnt/x"), &mut &b"x"[..])
        .err()
        .map_or("written", |e| e.code());
    put(&base.join(".bind-result"), verdict);
}

struct Broken;
impl Read for Broken {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn every_failure_path_returns_or_cleans_what_it_touched() {
    let f = fixture();
    let root = f.root();
    // A source that fails while staging leaves no temp file behind.
    assert_eq!(
        root.stage(&vp("a.txt"), &mut Broken).err(),
        Some(GuardError::Io)
    );
    assert!(temp_files(&f.root).is_empty());
    let displaced = replaced(&root);
    // Target directory missing: the handle comes back.
    let held = root.keep_as(displaced, &vp("missing/old.txt")).unwrap_err();
    assert_eq!(held.error, GuardError::NotFound);
    // The user removed our new file before rollback: nothing to swap, keep the old one.
    sh(&["rm", f.root.join("a.txt").to_str().unwrap()]);
    let Rollback::Kept(old) = root.rollback(held.displaced).unwrap() else {
        panic!("a removed leaf leaves the old version to keep");
    };
    root.keep_as(old, &vp("a.txt")).unwrap();
    assert_eq!(read(root.open_read(&vp("a.txt")).unwrap()), "one");
    // The temp entry vanished (someone removed it): keep_as reports it, with the handle.
    let displaced = replaced_again(&root);
    sh(&["rm", f.root.join(displaced.temp_name()).to_str().unwrap()]);
    let held = root.keep_as(displaced, &vp("gone.txt")).unwrap_err();
    assert_eq!(held.error, GuardError::NotFound);
    assert_eq!(held.displaced.old().err(), Some(GuardError::NotFound));
    // A temp name holding a directory is not re-attached as a file.
    let fake = ".cpfs-tmp-0123456789abcdef0123456789abcdef";
    fs::create_dir(f.root.join(fake)).unwrap();
    assert_eq!(
        root.reattach(&vp("a.txt"), fake).err(),
        Some(GuardError::NotAFile)
    );
    assert_eq!(
        root.reattach(&vp("a.txt"), ".cpfs-tmp-ffffffffffffffffffffffffffffffff")
            .err(),
        Some(GuardError::NotFound)
    );
    // Rollback after the root changed: refused, handle returned.
    let displaced = replaced_again(&root);
    let moved = f.root.with_file_name("elsewhere");
    sh(&["mv", f.root.to_str().unwrap(), moved.to_str().unwrap()]);
    let held = root.rollback(displaced).unwrap_err();
    assert_eq!(held.error, GuardError::RootChanged);
    let held = root.keep_as(held.displaced, &vp("x")).unwrap_err();
    assert_eq!(held.error, GuardError::RootChanged);
    // A staged replace whose target vanished is returned as not done.
    let g = fixture();
    let root = g.root();
    root.write_new(&vp("b.txt"), &mut &b"b"[..]).unwrap();
    let expect = root.stat(&vp("b.txt")).unwrap().unwrap().ident;
    let staged = root.stage(&vp("b.txt"), &mut &b"bb"[..]).unwrap();
    sh(&["rm", g.root.join("b.txt").to_str().unwrap()]);
    match root.commit_replace(staged, expect) {
        Err(Failure::NotDone(GuardError::NotFound, staged)) => root.discard(staged).unwrap(),
        other => panic!("{other:?}"),
    }
}
