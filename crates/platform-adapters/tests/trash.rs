#![cfg(test)]
#![cfg(any(target_os = "linux", target_os = "android"))]
//! freedesktop Trash through the bounded path layer, on a fake home trash in a temp
//! directory; the real trash of the machine is never touched.
use cpfs_core_types::{CivilDateTime, Classify, SyncItemId};
use cpfs_path_model::{Linux, RelPath, RootLength, ValidPath, validate};
use cpfs_platform_adapters::guarded_fs::{GuardError, GuardedRoot, MARKER, TrashBin, Trashed};
use std::{
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
};

fn vp(s: &str) -> ValidPath<Linux> {
    validate::<Linux>(RelPath::parse(s).unwrap(), RootLength::ZERO)
        .into_valid()
        .unwrap()
}
fn at() -> CivilDateTime {
    CivilDateTime::new(2026, 10, 15, 9, 30, 0).unwrap()
}
fn put(path: &Path, text: &str) {
    fs::File::create_new(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

struct Setup {
    base: tempfile::TempDir,
    root_path: PathBuf,
    trash: PathBuf,
    root: GuardedRoot<Linux>,
}

fn setup() -> Setup {
    let base = tempfile::tempdir().unwrap();
    let root_path = base.path().join("root");
    let share = base.path().join("home/.local/share");
    fs::create_dir(&root_path).unwrap();
    fs::create_dir_all(&share).unwrap();
    let root = GuardedRoot::init(
        &root_path,
        std::slice::from_ref(&root_path),
        SyncItemId::from_bytes([1; 16]),
    )
    .unwrap();
    Setup {
        trash: share.join("Trash"),
        base,
        root_path,
        root,
    }
}

impl Setup {
    fn bin(&self) -> TrashBin {
        self.root.open_trash(&self.trash).unwrap()
    }
    fn file(&self, path: &str, text: &str) -> cpfs_platform_adapters::guarded_fs::Ident {
        self.root
            .write_new(&vp(path), &mut text.as_bytes())
            .unwrap()
            .meta
            .ident
    }
    fn info(&self, name: &str) -> String {
        fs::read_to_string(self.trash.join("info").join(format!("{name}.trashinfo"))).unwrap()
    }
}

#[test]
fn a_file_goes_to_files_with_a_spec_conformant_trashinfo() {
    let s = setup();
    let bin = s.bin();
    let ident = s.file("Tài liệu a.txt", "one");
    let trashed = s
        .root
        .trash(&bin, &vp("Tài liệu a.txt"), ident, at())
        .unwrap();
    assert!(trashed.matched() && trashed.durable());
    assert_eq!(trashed.name(), "Tài liệu a.txt");
    assert_eq!(
        fs::read_to_string(s.trash.join("files").join(trashed.name())).unwrap(),
        "one"
    );
    let original = s.root_path.canonicalize().unwrap().join("Tài liệu a.txt");
    let escaped: String = original
        .to_str()
        .unwrap()
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    assert_eq!(
        s.info(trashed.name()),
        format!("[Trash Info]\nPath={escaped}\nDeletionDate=2026-10-15T09:30:00\n")
    );
    assert!(!s.root_path.join("Tài liệu a.txt").exists());
    for dir in ["", "files", "info"] {
        let mode = fs::metadata(s.trash.join(dir))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "{dir}");
    }
}

/// The old version of a replace goes to the trash under its real name and origin (ADR-007 §3),
/// and only from the place it was displaced from; on failure the handle comes back.
#[test]
fn a_displaced_version_is_trashed_under_its_real_name() {
    let s = setup();
    let bin = s.bin();
    s.root.create_dir(&vp("dir")).unwrap();
    let expect = s.file("dir/a.txt", "one");
    let staged = s.root.stage(&vp("dir/a.txt"), &mut &b"two"[..]).unwrap();
    let displaced = s.root.commit_replace(staged, expect).unwrap();
    let temp = displaced.temp_name().to_owned();
    // Not where it was displaced from: refused, still held.
    s.file("b.txt", "other");
    let held = s
        .root
        .trash_displaced(&bin, displaced, &vp("b.txt"), at())
        .unwrap_err();
    assert_eq!(held.error, GuardError::Raced);
    assert!(s.root_path.join("dir").join(&temp).exists());
    let trashed = s
        .root
        .trash_displaced(&bin, held.displaced, &vp("dir/a.txt"), at())
        .unwrap();
    assert!(trashed.matched());
    assert_eq!(trashed.name(), "a.txt");
    assert_eq!(
        fs::read_to_string(s.trash.join("files/a.txt")).unwrap(),
        "one"
    );
    assert!(s.info("a.txt").contains("/dir/a.txt\n"));
    assert!(!s.root_path.join("dir").join(&temp).exists());
    assert_eq!(
        fs::read_to_string(s.root_path.join("dir/a.txt")).unwrap(),
        "two"
    );
}

#[test]
fn same_names_get_numbered_and_long_names_are_shortened() {
    let s = setup();
    let bin = s.bin();
    s.root.create_dir(&vp("d")).unwrap();
    let first = s.file("same.txt", "1");
    let second = s.file("d/same.txt", "2");
    assert_eq!(
        s.root
            .trash(&bin, &vp("same.txt"), first, at())
            .unwrap()
            .name(),
        "same.txt"
    );
    assert_eq!(
        s.root
            .trash(&bin, &vp("d/same.txt"), second, at())
            .unwrap()
            .name(),
        "same.txt.2"
    );
    assert!(s.info("same.txt.2").contains("/d/same.txt\n"));
    let long = format!("{}.txt", "x".repeat(240));
    let ident = s.file(&long, "long");
    let trashed = s.root.trash(&bin, &vp(&long), ident, at()).unwrap();
    assert!(
        trashed.name().len() <= 200 && trashed.name().ends_with(".txt"),
        "{}",
        trashed.name().len()
    );
    assert!(
        s.info(trashed.name()).contains(&long),
        "Path= keeps the full name"
    );
}

#[test]
fn a_changed_entry_or_a_failing_trash_leaves_everything_in_place() {
    let s = setup();
    let bin = s.bin();
    let old = s.file("a.txt", "one");
    let newer = s.file("b.txt", "two");
    assert_eq!(
        s.root.trash(&bin, &vp("a.txt"), newer, at()).err(),
        Some(GuardError::Raced)
    );
    assert_eq!(fs::read_dir(s.trash.join("info")).unwrap().count(), 0);
    let files = s.trash.join("files");
    fs::set_permissions(&files, fs::Permissions::from_mode(0o500)).unwrap();
    let uid = Command::new("id").arg("-u").output().unwrap();
    let result = s.root.trash(&bin, &vp("a.txt"), old, at());
    fs::set_permissions(&files, fs::Permissions::from_mode(0o700)).unwrap();
    if String::from_utf8(uid.stdout).unwrap().trim() == "0" {
        eprintln!("SKIP: running as root, permission bits do not deny");
        return;
    }
    assert_eq!(result.err(), Some(GuardError::Denied));
    assert_eq!(
        fs::read_to_string(s.root_path.join("a.txt")).unwrap(),
        "one",
        "never deleted"
    );
    assert_eq!(
        fs::read_dir(s.trash.join("info")).unwrap().count(),
        0,
        "reservation removed"
    );
}

#[test]
fn directories_go_whole_but_other_roots_and_symlinks_never() {
    let s = setup();
    let bin = s.bin();
    s.root.create_dir(&vp("dir")).unwrap();
    s.file("dir/inner.txt", "in");
    let dir = s.root.stat(&vp("dir")).unwrap().unwrap().ident;
    let trashed = s.root.trash(&bin, &vp("dir"), dir, at()).unwrap();
    assert_eq!(
        fs::read_to_string(s.trash.join("files").join(trashed.name()).join("inner.txt")).unwrap(),
        "in"
    );
    s.root.create_dir(&vp("other")).unwrap();
    put(
        &s.root_path.join("other").join(MARKER),
        &SyncItemId::from_bytes([2; 16]).to_string(),
    );
    let other = s.root.stat(&vp("other")).unwrap().unwrap().ident;
    assert_eq!(
        s.root.trash(&bin, &vp("other"), other, at()).err(),
        Some(GuardError::NestedRoot)
    );
    symlink("/etc/hostname", s.root_path.join("link")).unwrap();
    let link = s.root.stat(&vp("link")).unwrap().unwrap().ident;
    assert_eq!(
        s.root.trash(&bin, &vp("link"), link, at()).err(),
        Some(GuardError::NotAFile)
    );
}

#[test]
fn untrash_restores_without_replacing() {
    let s = setup();
    let bin = s.bin();
    let ident = s.file("a.txt", "one");
    let trashed = s.root.trash(&bin, &vp("a.txt"), ident, at()).unwrap();
    s.file("a.txt", "new");
    assert_eq!(
        s.root.untrash(&bin, &trashed, &vp("a.txt")).err(),
        Some(GuardError::Exists)
    );
    assert_eq!(
        fs::read_to_string(s.root_path.join("a.txt")).unwrap(),
        "new"
    );
    let placed = s
        .root
        .untrash(&bin, &trashed, &vp("a (restored).txt"))
        .unwrap();
    assert_eq!(placed.meta.map(|m| m.size), Some(3));
    assert!(placed.info_removed && placed.durable);
    assert_eq!(
        fs::read_to_string(s.root_path.join("a (restored).txt")).unwrap(),
        "one"
    );
    assert_eq!(fs::read_dir(s.trash.join("info")).unwrap().count(), 0);
}

#[test]
fn a_symlinked_trash_is_refused() {
    let s = setup();
    let elsewhere = s.base.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, &s.trash).unwrap();
    assert_eq!(s.root.open_trash(&s.trash).err(), Some(GuardError::Symlink));
}

/// A root on another mount than the home trash uses `$topdir/.Trash-$uid` with a path
/// relative to the top directory. Needs `unshare -rm`; otherwise reported as not run.
#[test]
fn a_root_on_another_mount_uses_the_topdir_trash() {
    let base = tempfile::tempdir().unwrap();
    fs::create_dir_all(base.path().join("mnt")).unwrap();
    fs::create_dir_all(base.path().join("home/.local/share")).unwrap();
    put(&base.path().join(".topdir-probe"), "");
    if !Command::new("unshare")
        .args(["-rm", "true"])
        .status()
        .is_ok_and(|s| s.success())
    {
        eprintln!("SKIP: unprivileged user namespaces unavailable; topdir trash not checked here");
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let script = format!(
        "mount -t tmpfs none '{}' && exec '{}' --exact topdir_probe_inside_namespace --nocapture",
        base.path().join("mnt").display(),
        exe.display()
    );
    let status = Command::new("unshare")
        .args(["-rm", "sh", "-c", &script])
        .current_dir(base.path())
        .status()
        .unwrap();
    assert!(status.success());
    let verdict = fs::read_to_string(base.path().join(".topdir-result")).unwrap();
    assert_eq!(
        verdict,
        "trashed:.Trash-0:Path=root/a.txt;dir-with-mount:fs.mount_boundary;\
         purge-mount:fs.mount_boundary:true"
    );
}

/// Runs inside the namespace of the test above; a normal run has no probe file.
#[test]
fn topdir_probe_inside_namespace() {
    let base = std::env::current_dir().unwrap();
    if !base.join(".topdir-probe").exists() {
        return;
    }
    let top = base.join("mnt");
    let root_path = top.join("root");
    fs::create_dir(&root_path).unwrap();
    let root = GuardedRoot::<Linux>::init(
        &root_path,
        std::slice::from_ref(&root_path),
        SyncItemId::from_bytes([1; 16]),
    )
    .unwrap();
    let ident = root
        .write_new(&vp("a.txt"), &mut &b"x"[..])
        .unwrap()
        .meta
        .ident;
    let verdict = match root.open_trash(&base.join("home/.local/share/Trash")) {
        Err(e) => e.code().to_owned(),
        Ok(bin) => match root.trash(&bin, &vp("a.txt"), ident, at()) {
            Err(e) => e.code().to_owned(),
            Ok(t) => {
                let dir = fs::read_dir(&top)
                    .unwrap()
                    .map(|e| e.unwrap().file_name().into_string().unwrap())
                    .find(|n| n.starts_with(".Trash"))
                    .unwrap();
                let info = fs::read_to_string(
                    top.join(&dir)
                        .join("info")
                        .join(format!("{}.trashinfo", t.name())),
                )
                .unwrap();
                let path = info
                    .lines()
                    .find(|l| l.starts_with("Path="))
                    .unwrap()
                    .to_owned();
                // A directory with a mount below it never goes to the trash (review, Medium).
                root.create_dir(&vp("d")).unwrap();
                root.create_dir(&vp("d/m")).unwrap();
                let mounted = Command::new("mount")
                    .args(["-t", "tmpfs", "none"])
                    .arg(root_path.join("d/m"))
                    .status()
                    .unwrap();
                assert!(mounted.success());
                let d = root.stat(&vp("d")).unwrap().unwrap().ident;
                let nested = root
                    .trash(&bin, &vp("d"), d, at())
                    .err()
                    .map_or("trashed", |e| e.code());
                // Purge never empties another mount found inside a trashed directory (D58).
                let inside = top.join(&dir).join("files").join(t.name());
                mv(&inside, &top.join("kept-a.txt"));
                fs::create_dir_all(inside.join("m")).unwrap();
                let mounted = Command::new("mount")
                    .args(["-t", "tmpfs", "none"])
                    .arg(inside.join("m"))
                    .status()
                    .unwrap();
                assert!(mounted.success());
                put(&inside.join("m/precious.txt"), "x");
                let (entries, _) = bin.entries(10).unwrap();
                let purged = bin
                    .purge(&entries[0].trashed)
                    .err()
                    .map_or("purged", |e| e.code());
                let kept = inside.join("m/precious.txt").exists();
                format!("trashed:{dir}:{path};dir-with-mount:{nested};purge-mount:{purged}:{kept}")
            }
        },
    };
    put(&base.join(".topdir-result"), &verdict);
}

/// Review findings (Low): loose trash permissions are tightened; a trash moved after opening
/// is refused; names from storage are single components; `..` names still go to the trash.
#[test]
fn trash_dirs_are_private_rechecked_and_names_validated() {
    let s = setup();
    fs::create_dir_all(s.trash.join("files")).unwrap();
    fs::set_permissions(s.trash.join("files"), fs::Permissions::from_mode(0o777)).unwrap();
    let bin = s.bin();
    let mode = fs::metadata(s.trash.join("files"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700);
    let dots = format!("..{}", "x".repeat(245));
    let ident = s.file(&dots, "dots");
    let trashed = s.root.trash(&bin, &vp(&dots), ident, at()).unwrap();
    assert!(
        trashed.name().starts_with("cpfs-trash-"),
        "{}",
        trashed.name()
    );
    assert!(s.info(trashed.name()).contains("Path="));
    let forged = Trashed::from_record("../../../outside.txt", trashed.stamps());
    assert_eq!(forged.err(), Some(GuardError::NotAFile));
    let ident = s.file("b.txt", "b");
    let old = s.trash.with_file_name("Trash.old");
    mv(&s.trash, &old);
    assert_eq!(
        s.root.trash(&bin, &vp("b.txt"), ident, at()).err(),
        Some(GuardError::TrashChanged)
    );
    assert_eq!(fs::read_to_string(s.root_path.join("b.txt")).unwrap(), "b");
}

/// Review finding (Medium): a directory holding another item's root deep inside never goes
/// to the trash (emptying it would delete that item).
#[test]
fn a_directory_hiding_another_root_stays() {
    let s = setup();
    let bin = s.bin();
    s.root.create_dir(&vp("top")).unwrap();
    s.root.create_dir(&vp("top/mid")).unwrap();
    fs::create_dir(s.root_path.join("top/mid/other")).unwrap();
    put(
        &s.root_path.join("top/mid/other").join(MARKER),
        &SyncItemId::from_bytes([2; 16]).to_string(),
    );
    let ident = s.root.stat(&vp("top")).unwrap().unwrap().ident;
    assert_eq!(
        s.root.trash(&bin, &vp("top"), ident, at()).err(),
        Some(GuardError::NestedRoot)
    );
    assert!(s.root_path.join("top/mid/other").join(MARKER).exists());
}

/// Moves a path with external `mv` (hostile setup; the tests never call rename themselves).
fn mv(from: &Path, to: &Path) {
    let status = Command::new("mv").arg(from).arg(to).status().unwrap();
    assert!(status.success());
}

#[test]
fn the_trash_lists_what_its_trashinfo_files_describe() {
    let s = setup();
    let bin = s.bin();
    let file = s.file("Tài liệu a.txt", "one");
    s.root
        .trash(&bin, &vp("Tài liệu a.txt"), file, at())
        .unwrap();
    s.root.create_dir(&vp("dir")).unwrap();
    s.file("dir/inner.txt", "in");
    let dir = s.root.stat(&vp("dir")).unwrap().unwrap().ident;
    s.root.trash(&bin, &vp("dir"), dir, at()).unwrap();
    // Not entries: a .trashinfo without its entry, an entry without one, another name.
    put(
        &s.trash.join("info/ghost.trashinfo"),
        "[Trash Info]\nPath=/x\n",
    );
    put(&s.trash.join("files/stray.txt"), "x");
    put(&s.trash.join("info/notes.txt"), "x");
    let (mut entries, more) = bin.entries(10).unwrap();
    assert!(!more);
    entries.sort_by(|a, b| a.trashed.name().cmp(b.trashed.name()));
    let names: Vec<_> = entries.iter().map(|e| e.trashed.name()).collect();
    assert_eq!(names, ["Tài liệu a.txt", "dir"]);
    assert_eq!(
        entries[0].original,
        Some(s.root_path.join("Tài liệu a.txt"))
    );
    assert_eq!(entries[0].deleted, Some(at()));
    assert_eq!(
        (entries[0].size, entries[1].kind),
        (3, cpfs_platform_adapters::guarded_fs::Kind::Dir)
    );
    let (cut, more) = bin.entries(1).unwrap();
    assert!(more && cut.len() == 1);
}

#[test]
fn a_damaged_trashinfo_gives_no_path_and_no_date() {
    let s = setup();
    let bin = s.bin();
    for (name, body) in [
        (
            "a",
            "[Trash Info]\nPath=%zz\nDeletionDate=2026-13-01T00:00:00\n".to_owned(),
        ),
        (
            "b",
            format!(
                "[Trash Info]\nDeletionDate=yesterday\n{}",
                "x".repeat(20_000)
            ),
        ),
        (
            "c",
            "[Trash Info]\nPath=rel%2Fpath\nDeletionDate=2026-10-15T09:30:00\n".to_owned(),
        ),
    ] {
        put(&s.trash.join("files").join(name), "x");
        put(
            &s.trash.join("info").join(format!("{name}.trashinfo")),
            &body,
        );
    }
    let (mut entries, _) = bin.entries(10).unwrap();
    entries.sort_by(|a, b| a.trashed.name().cmp(b.trashed.name()));
    assert_eq!(
        (entries[0].original.clone(), entries[0].deleted),
        (None, None)
    );
    assert_eq!(
        (entries[1].original.clone(), entries[1].deleted),
        (None, None)
    );
    // The home trash records absolute paths; a relative one is kept as written, and a
    // restore checks it against a root anyway.
    assert_eq!(entries[2].original, Some(PathBuf::from("rel/path")));
    assert_eq!(entries[2].deleted, Some(at()));
}

#[test]
fn purge_removes_exactly_the_listed_entry_and_never_follows_links() {
    let s = setup();
    let bin = s.bin();
    let outside = s.base.path().join("outside.txt");
    put(&outside, "keep me");
    s.root.create_dir(&vp("dir")).unwrap();
    s.root.create_dir(&vp("dir/sub")).unwrap();
    s.file("dir/sub/deep.txt", "deep");
    symlink(&outside, s.root_path.join("dir/sub/link")).unwrap();
    symlink(s.base.path(), s.root_path.join("dir/up")).unwrap();
    let dir = s.root.stat(&vp("dir")).unwrap().unwrap().ident;
    s.root.trash(&bin, &vp("dir"), dir, at()).unwrap();
    let file = s.file("a.txt", "one");
    s.root.trash(&bin, &vp("a.txt"), file, at()).unwrap();
    let (entries, _) = bin.entries(10).unwrap();
    for entry in &entries {
        bin.purge(&entry.trashed).unwrap();
    }
    assert_eq!(fs::read_dir(s.trash.join("files")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(s.trash.join("info")).unwrap().count(), 0);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "keep me");
    assert!(s.base.path().join("root").is_dir());
    // Gone already: nothing to purge.
    assert_eq!(
        bin.purge(&entries[0].trashed).err(),
        Some(GuardError::NotFound)
    );
}

#[test]
fn purge_refuses_an_entry_that_changed_and_keeps_a_trashinfo_that_is_not_its_own() {
    let s = setup();
    let bin = s.bin();
    let file = s.file("a.txt", "one");
    let trashed = s.root.trash(&bin, &vp("a.txt"), file, at()).unwrap();
    let (entries, _) = bin.entries(10).unwrap();
    // Someone put another file under the same name: it is not the listed one.
    let files = s.trash.join("files");
    mv(&files.join(trashed.name()), &s.base.path().join("moved"));
    put(&files.join(trashed.name()), "other");
    assert_eq!(
        bin.purge(&entries[0].trashed).err(),
        Some(GuardError::Raced)
    );
    assert_eq!(
        fs::read_to_string(files.join(trashed.name())).unwrap(),
        "other"
    );
    // The entry is the listed one again, but its .trashinfo was replaced: the entry goes, the
    // replacement stays.
    mv(&files.join(trashed.name()), &s.base.path().join("other"));
    mv(&s.base.path().join("moved"), &files.join(trashed.name()));
    let info = s
        .trash
        .join("info")
        .join(format!("{}.trashinfo", trashed.name()));
    mv(&info, &s.base.path().join("old.trashinfo"));
    put(&info, "[Trash Info]\n");
    bin.purge(&entries[0].trashed).unwrap();
    assert!(!files.join(trashed.name()).exists());
    assert!(info.exists());
}

#[test]
fn purge_stops_at_the_depth_limit_and_keeps_the_rest() {
    let s = setup();
    let bin = s.bin();
    s.root.create_dir(&vp("deep")).unwrap();
    let dir = s.root.stat(&vp("deep")).unwrap().unwrap().ident;
    let trashed = s.root.trash(&bin, &vp("deep"), dir, at()).unwrap();
    let mut path = s.trash.join("files").join(trashed.name());
    for _ in 0..300 {
        path.push("d");
    }
    fs::create_dir_all(&path).unwrap();
    put(&path.join("last.txt"), "x");
    let (entries, _) = bin.entries(10).unwrap();
    assert_eq!(
        bin.purge(&entries[0].trashed).err(),
        Some(GuardError::Unsupported)
    );
    // It moved back from expunged/, partly emptied, with its record.
    assert_eq!(fs::read_dir(s.trash.join("expunged")).unwrap().count(), 0);
    assert!(s.trash.join("files").join(trashed.name()).exists());
    assert!(
        s.trash
            .join("info")
            .join(format!("{}.trashinfo", trashed.name()))
            .exists()
    );
}

#[test]
fn purge_goes_through_expunged_and_leftovers_there_are_finished() {
    let s = setup();
    let bin = s.bin();
    let file = s.file("a.txt", "one");
    let trashed = s.root.trash(&bin, &vp("a.txt"), file, at()).unwrap();
    let entry = bin.entry(trashed.name()).unwrap().unwrap();
    assert_eq!(entry.original, Some(s.root_path.join("a.txt")));
    assert!(bin.entry("missing").unwrap().is_none());
    assert!(bin.entry("../x").unwrap().is_none());
    bin.purge(&entry.trashed).unwrap();
    let expunged = s.trash.join("expunged");
    assert_eq!(fs::read_dir(&expunged).unwrap().count(), 0);
    // What a stopped purge left there goes; anything else there stays.
    fs::create_dir_all(expunged.join("cpfs-trash-0123/sub")).unwrap();
    put(&expunged.join("cpfs-trash-0123/sub/x"), "x");
    put(&expunged.join("cpfs-trash-4567"), "y");
    put(&expunged.join("not-ours"), "z");
    assert_eq!(bin.clean_expunged().unwrap(), 2);
    let left: Vec<_> = fs::read_dir(&expunged)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["not-ours"]);
}

#[test]
fn untrash_brings_back_only_what_trash_would_take() {
    let s = setup();
    let bin = s.bin();
    let file = s.file("a.txt", "one");
    let trashed = s.root.trash(&bin, &vp("a.txt"), file, at()).unwrap();
    // Planted in the trash under the same record: a symlink, then a folder holding a root.
    let files = s.trash.join("files");
    mv(&files.join(trashed.name()), &s.base.path().join("kept"));
    symlink("/etc/hostname", files.join(trashed.name())).unwrap();
    let planted = bin.entry(trashed.name()).unwrap().unwrap();
    assert_eq!(
        s.root.untrash(&bin, &planted.trashed, &vp("b.txt")).err(),
        Some(GuardError::NotAFile)
    );
    mv(&files.join(trashed.name()), &s.base.path().join("link"));
    fs::create_dir(files.join(trashed.name())).unwrap();
    put(
        &files.join(trashed.name()).join(MARKER),
        &SyncItemId::from_bytes([3; 16]).to_string(),
    );
    let planted = bin.entry(trashed.name()).unwrap().unwrap();
    assert_eq!(
        s.root.untrash(&bin, &planted.trashed, &vp("b")).err(),
        Some(GuardError::NestedRoot)
    );
    assert!(!s.root_path.join("b").exists() && !s.root_path.join("b.txt").exists());
}
