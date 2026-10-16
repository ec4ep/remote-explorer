#![cfg(test)]
#![cfg(windows)]
//! The bounded path layer on real Windows (GW1-GW6, D51), run from the Windows test bundle.
//! Hostile setup (junctions, renames, a file held open without sharing) goes through `cmd` or
//! plain `std::fs` opens, never through the crate.
use cpfs_core_types::{CivilDateTime, Classify, SyncItemId};
use cpfs_path_model::{RelPath, RootLength, ValidPath, Windows, validate};
use cpfs_platform_adapters::guarded_fs::{
    Failure, GuardError, GuardedRoot, Kind, MARKER, Rollback,
};
use std::{
    fs,
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn vp(s: &str) -> ValidPath<Windows> {
    validate::<Windows>(RelPath::parse(s).unwrap(), RootLength::ZERO)
        .into_valid()
        .unwrap()
}
fn item(n: u8) -> SyncItemId {
    SyncItemId::from_bytes([n; 16])
}
fn now() -> CivilDateTime {
    CivilDateTime::new(2026, 10, 16, 12, 0, 0).unwrap()
}
/// Runs `line` through `cmd /C` exactly as written: Rust's own argument quoting (`\"`) is not
/// something `cmd` understands (first owner run, 2026-10-16).
fn cmd(line: &str) {
    use std::os::windows::process::CommandExt;
    let status = Command::new("cmd")
        .raw_arg("/C")
        .raw_arg(line)
        .status()
        .unwrap();
    assert!(status.success(), "{line}");
}
fn read(mut file: fs::File) -> String {
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    text
}
/// Writes a file without going through the crate (user-side setup).
fn put(path: &Path, text: &str) {
    fs::File::create_new(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}
fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}
/// Every file under the app trash, as `container/name`.
fn trashed(root: &Path) -> Vec<String> {
    let bin = root.join(".cpfs-trash");
    let mut out = Vec::new();
    for container in names(&bin) {
        for name in names(&bin.join(&container)) {
            out.push(name);
        }
    }
    out.sort();
    out
}

/// base\root (allowlisted) and base\outside holding a secret, under %TEMP% (NTFS on C:).
struct Fixture {
    _base: tempfile::TempDir,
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
        _base: base,
        root,
        outside,
    }
}

impl Fixture {
    fn root(&self) -> GuardedRoot<Windows> {
        GuardedRoot::init(&self.root, std::slice::from_ref(&self.root), item(1)).unwrap()
    }
}

#[test]
fn a_root_needs_the_allowlist_and_its_own_marker() {
    let f = fixture();
    let other = f.outside.clone();
    assert_eq!(
        GuardedRoot::<Windows>::open(&f.root, &[other], item(1)).err(),
        Some(GuardError::NotAllowed)
    );
    assert_eq!(
        GuardedRoot::<Windows>::open(&f.root, std::slice::from_ref(&f.root), item(1)).err(),
        Some(GuardError::MarkerMissing)
    );
    drop(f.root());
    assert!(f.root.join(MARKER).is_file());
    assert_eq!(
        GuardedRoot::<Windows>::open(&f.root, std::slice::from_ref(&f.root), item(2)).err(),
        Some(GuardError::MarkerMismatch)
    );
    assert!(GuardedRoot::<Windows>::open(&f.root, std::slice::from_ref(&f.root), item(1)).is_ok());
}

/// A listing can stop early: a huge directory is never read to its end for one answer.
#[test]
fn a_listing_reads_no_further_than_asked() {
    let f = fixture();
    let root = f.root();
    for n in 0..9 {
        put(&f.root.join(format!("f{n}")), "x");
    }
    let (some, more) = root.list_up_to(None, 4).unwrap();
    assert_eq!(some.entries.len(), 4);
    assert!(more);
    let (all, more) = root.list_up_to(None, 10).unwrap();
    assert_eq!((all.entries.len(), more), (10, false));
    assert_eq!(all, root.list(None).unwrap());
}

#[test]
fn a_junction_is_listed_as_a_link_and_never_entered() {
    let f = fixture();
    let root = f.root();
    cmd(&format!(
        "mklink /J \"{}\" \"{}\"",
        f.root.join("j").display(),
        f.outside.display()
    ));
    let listing = root.list(None).unwrap();
    let j = listing.entries.iter().find(|(n, _)| n == "j").unwrap();
    assert_eq!(j.1.kind, Kind::Symlink);
    assert_eq!(
        root.open_read(&vp("j/secret")).err(),
        Some(GuardError::Symlink)
    );
    assert_eq!(root.stat(&vp("j/secret")).err(), Some(GuardError::Symlink));
    assert_eq!(root.list(Some(&vp("j"))).err(), Some(GuardError::Symlink));
    assert_eq!(
        root.write_new(&vp("j/new.txt"), &mut "x".as_bytes()).err(),
        Some(GuardError::Symlink)
    );
    assert!(!f.outside.join("new.txt").exists());
}

#[test]
fn an_8_3_alias_never_reaches_the_long_named_file() {
    let f = fixture();
    let root = f.root();
    put(&f.root.join("abcdefghij.txt"), "long");
    let alias = vp("ABCDEF~1.TXT");
    // Only meaningful where short names exist (C: on the owner's machine has them).
    let short_names = f.root.join("ABCDEF~1.TXT").exists();
    eprintln!("8.3 names on this volume: {short_names}");
    assert_eq!(root.stat(&alias).unwrap(), None);
    assert_eq!(root.open_read(&alias).err(), Some(GuardError::NotFound));
    let meta = root.stat(&vp("abcdefghij.txt")).unwrap().unwrap();
    let bin = root.open_trash(Path::new("")).unwrap();
    assert_eq!(
        root.trash(&bin, &alias, meta.ident, now()).err(),
        Some(GuardError::NotFound)
    );
    if short_names {
        // Creating under the alias collides instead of writing into the long-named file.
        assert_eq!(
            root.write_new(&alias, &mut "x".as_bytes()).err(),
            Some(GuardError::Exists)
        );
    }
    assert_eq!(
        read(fs::File::open(f.root.join("abcdefghij.txt")).unwrap()),
        "long"
    );
}

#[test]
fn writes_never_replace_and_a_replace_keeps_the_old_version() {
    let f = fixture();
    let root = f.root();
    let path = vp("d/a.txt");
    root.create_dir(&vp("d")).unwrap();
    root.write_new(&path, &mut "v1".as_bytes()).unwrap();
    assert_eq!(
        root.write_new(&path, &mut "other".as_bytes()).err(),
        Some(GuardError::Exists)
    );
    let old = root.stat(&path).unwrap().unwrap();
    let staged = root.stage(&path, &mut "v2".as_bytes()).unwrap();
    let displaced = root.commit_replace(staged, old.ident).unwrap();
    assert_eq!(read(displaced.old().unwrap()), "v1");
    assert_eq!(read(root.open_read(&path).unwrap()), "v2");
    // The old version goes to the app trash under its real name.
    let bin = root.open_trash(Path::new("")).unwrap();
    root.trash_displaced(&bin, displaced, &path, now()).unwrap();
    assert_eq!(trashed(&f.root), ["a.txt"]);
    assert!(
        names(&f.root.join("d"))
            .iter()
            .all(|n| !n.starts_with(".cpfs-tmp-"))
    );
}

#[test]
fn a_rollback_puts_the_old_version_back_unless_the_user_saved_again() {
    let f = fixture();
    let root = f.root();
    let path = vp("a.txt");
    root.write_new(&path, &mut "v1".as_bytes()).unwrap();
    let old = root.stat(&path).unwrap().unwrap();
    let staged = root.stage(&path, &mut "v2".as_bytes()).unwrap();
    let displaced = root.commit_replace(staged, old.ident).unwrap();
    assert!(matches!(root.rollback(displaced), Ok(Rollback::Done)));
    assert_eq!(read(root.open_read(&path).unwrap()), "v1");
    // A replace whose new content the user then saves over: the old one is kept, not put back.
    let old = root.stat(&path).unwrap().unwrap();
    let staged = root.stage(&path, &mut "v2".as_bytes()).unwrap();
    let displaced = root.commit_replace(staged, old.ident).unwrap();
    cmd(&format!("ren \"{}\" b.txt", f.root.join("a.txt").display()));
    put(&f.root.join("a.txt"), "user save");
    match root.rollback(displaced) {
        Ok(Rollback::Kept(d)) => {
            root.keep_as(d, &vp("a (old).txt")).unwrap();
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        read(fs::File::open(f.root.join("a.txt")).unwrap()),
        "user save"
    );
    assert_eq!(
        read(fs::File::open(f.root.join("a (old).txt")).unwrap()),
        "v1"
    );
    assert!(names(&f.root).iter().all(|n| !n.starts_with(".cpfs-tmp-")));
}

#[test]
fn a_file_held_open_without_sharing_is_busy_and_untouched() {
    let f = fixture();
    let root = f.root();
    let path = vp("busy.txt");
    root.write_new(&path, &mut "v1".as_bytes()).unwrap();
    let old = root.stat(&path).unwrap().unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(f.root.join("busy.txt"))
        .unwrap();
    let staged = root.stage(&path, &mut "v2".as_bytes()).unwrap();
    match root.commit_replace(staged, old.ident) {
        Err(Failure::NotDone(e, staged)) => {
            assert_eq!(e, GuardError::Busy);
            assert!(e.class() == cpfs_core_types::ErrorClass::Retryable);
            root.discard(staged).unwrap();
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        root.rename(&path, &vp("moved.txt")).err(),
        Some(GuardError::Busy)
    );
    let bin = root.open_trash(Path::new("")).unwrap();
    assert_eq!(
        root.trash(&bin, &path, old.ident, now()).err(),
        Some(GuardError::Busy)
    );
    drop(lock);
    assert_eq!(read(root.open_read(&path).unwrap()), "v1");
    assert!(names(&f.root).iter().all(|n| !n.starts_with(".cpfs-tmp-")));
}

#[test]
fn renames_never_replace_and_never_move_into_themselves() {
    let f = fixture();
    let root = f.root();
    root.create_dir(&vp("d")).unwrap();
    root.write_new(&vp("a.txt"), &mut "a".as_bytes()).unwrap();
    root.write_new(&vp("b.txt"), &mut "b".as_bytes()).unwrap();
    assert_eq!(
        root.rename(&vp("a.txt"), &vp("b.txt")).err(),
        Some(GuardError::Exists)
    );
    assert_eq!(
        root.rename(&vp("d"), &vp("d/e")).err(),
        Some(GuardError::IntoItself)
    );
    // A case-only rename works on NTFS (W5).
    root.rename(&vp("a.txt"), &vp("A.txt")).unwrap();
    assert!(names(&f.root).contains(&"A.txt".to_owned()));
    root.rename(&vp("A.txt"), &vp("d/a.txt")).unwrap();
    assert_eq!(read(root.open_read(&vp("d/a.txt")).unwrap()), "a");
}

#[test]
fn a_folder_goes_to_the_trash_only_without_links_below() {
    let f = fixture();
    let root = f.root();
    root.create_dir(&vp("d")).unwrap();
    root.write_new(&vp("d/x.txt"), &mut "x".as_bytes()).unwrap();
    cmd(&format!(
        "mklink /J \"{}\" \"{}\"",
        f.root.join("d").join("j").display(),
        f.outside.display()
    ));
    let bin = root.open_trash(Path::new("")).unwrap();
    let d = root.stat(&vp("d")).unwrap().unwrap();
    assert_eq!(
        root.trash(&bin, &vp("d"), d.ident, now()).err(),
        Some(GuardError::Symlink)
    );
    assert!(f.root.join("d").join("x.txt").is_file());
    cmd(&format!(
        "rmdir \"{}\"",
        f.root.join("d").join("j").display()
    ));
    root.trash(&bin, &vp("d"), d.ident, now()).unwrap();
    assert!(!f.root.join("d").exists());
    assert_eq!(trashed(&f.root), ["d"]);
    assert!(f.outside.join("secret").is_file());
}

#[test]
fn working_files_are_private_and_only_ever_remove_themselves() {
    use std::io::{Seek, SeekFrom};
    let f = fixture();
    let root = f.root();
    let mut s = root.scratch().unwrap();
    s.file().write_all(b"ciphertext").unwrap();
    let (name, ident) = (s.temp_name().to_owned(), s.ident());
    drop(s);
    let mut again = root.reopen_scratch(&name, ident).unwrap().unwrap();
    again.file().seek(SeekFrom::Start(0)).unwrap();
    let mut back = String::new();
    again.file().read_to_string(&mut back).unwrap();
    assert_eq!(back, "ciphertext");
    root.drop_scratch(again).unwrap();
    assert!(!f.root.join(&name).exists());
    // Renamed away by someone else: the layer refuses to delete it.
    let s = root.scratch().unwrap();
    let name = s.temp_name().to_owned();
    cmd(&format!(
        "ren \"{}\" kept.bin",
        f.root.join(&name).display()
    ));
    let (error, _s) = root.drop_scratch(s).unwrap_err();
    assert_eq!(error, GuardError::Raced);
    assert!(f.root.join("kept.bin").is_file());
}

#[test]
fn long_paths_work_without_the_legacy_limit() {
    let f = fixture();
    let root = f.root();
    let mut path = String::new();
    for i in 0..6 {
        if i > 0 {
            path.push('/');
        }
        path.push_str(&format!("{i}{}", "d".repeat(60)));
        root.create_dir(&vp(&path)).unwrap();
    }
    let file = format!("{path}/{}.txt", "f".repeat(80));
    assert!(f.root.join(&file).as_os_str().len() > 400);
    root.write_new(&vp(&file), &mut "deep".as_bytes()).unwrap();
    assert_eq!(read(root.open_read(&vp(&file)).unwrap()), "deep");
    let meta = root.stat(&vp(&file)).unwrap().unwrap();
    let bin = root.open_trash(Path::new("")).unwrap();
    let t = root.trash(&bin, &vp(&file), meta.ident, now()).unwrap();
    assert!(t.matched());
    assert_eq!(root.stat(&vp(&file)).unwrap(), None);
    assert_eq!(trashed(&f.root), [format!("{}.txt", "f".repeat(80))]);
}
