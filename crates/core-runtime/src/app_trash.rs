//! The app's trash on Android (ADR-007 §2, D14, D15, D58): `home_trash`, a freedesktop-style
//! trash on the sync folders' volume. Each entry's `.trashinfo` is its record: written by this
//! device with its own clock when sync or another device's operation trashed the entry, and
//! found again after the app is reinstalled. Every action names an entry as it was listed and
//! is done only while it is still that very entry; restores never replace anything and land
//! only inside a sync folder (I6).
use crate::agent::Here;
use cpfs_browse::local_path;
use cpfs_core_types::{CivilDateTime, SyncItemId, WallTime};
use cpfs_platform_adapters::guarded_fs::{GuardError, GuardedRoot, Kind, TrashBin, TrashEntry};
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

/// How long the app keeps what sync trashed (D15).
pub const KEEP_DAYS: i64 = 30;
/// Entries one listing shows, the newest; the rest are reached after these are dealt with.
pub const MAX_LISTED: usize = 2000;
/// Entries read from the trash at most, to sort them by date or sweep them.
const MAX_SCAN: usize = 100_000;
/// Names a restore tries before giving up: the original, then numbered "(khôi phục)" ones.
const MAX_RESTORE_NAMES: u32 = 100;
const DAY_MS: i64 = 86_400_000;

/// An entry of the app's trash, as the local UI shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashItem {
    /// Its name in the trash, which names it in later requests.
    pub name: String,
    /// Where it was, when its record says so (shown only; checked again on restore).
    pub original: Option<PathBuf>,
    pub deleted: Option<CivilDateTime>,
    pub dir: bool,
    pub size: u64,
}

/// Where the trash is: opened through the primary sync folder, on the same volume.
pub(crate) struct Place<'a> {
    pub(crate) primary: (&'a Path, SyncItemId),
    pub(crate) trash: &'a Path,
}

/// One change to the trash at a time in this process: the local UI and the agent's hourly
/// sweep never act on the same entry together (security review of D58, L2).
static CHANGING: Mutex<()> = Mutex::new(());

fn changing() -> MutexGuard<'static, ()> {
    CHANGING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn code(e: GuardError) -> &'static str {
    cpfs_core_types::Classify::code(&e)
}

impl Place<'_> {
    fn bin(&self) -> Result<TrashBin, &'static str> {
        let (path, item) = self.primary;
        let root = GuardedRoot::<Here>::open(path, &[path.to_path_buf()], item).map_err(code)?;
        root.open_trash(self.trash).map_err(code)
    }

    /// The `MAX_LISTED` newest entries, newest first (all are read, then sorted); `true` when
    /// more were left out.
    pub(crate) fn list(&self) -> Result<(Vec<TrashItem>, bool), &'static str> {
        let (entries, cut) = self.bin()?.entries(MAX_SCAN).map_err(code)?;
        let mut items: Vec<TrashItem> = entries.iter().map(item).collect();
        let when = |i: &TrashItem| i.deleted.map(CivilDateTime::parts);
        items.sort_by(|a, b| when(b).cmp(&when(a)).then_with(|| a.name.cmp(&b.name)));
        let more = cut || items.len() > MAX_LISTED;
        items.truncate(MAX_LISTED);
        Ok((items, more))
    }

    /// Deletes for good the entry `name`.
    pub(crate) fn purge(&self, name: &str) -> Result<(), &'static str> {
        let _changing = changing();
        let bin = self.bin()?;
        let entry = find(&bin, name)?;
        bin.purge(&entry.trashed).map_err(code)
    }

    /// Deletes for good every entry ("Dọn thùng rác", ADR-007 §6).
    pub(crate) fn purge_all(&self) -> Result<Swept, &'static str> {
        self.sweep(|_| true)
    }

    /// Deletes for good what was trashed `KEEP_DAYS` or more before `now`, by this device's
    /// clock (D15). An entry without a readable date is never old, nor one dated after `now`.
    /// The agent sweeps only after a round the depot took, whose requests carry this clock
    /// within its 10-minute window: a clock pushed weeks ahead never gets here.
    pub(crate) fn expire(&self, now: WallTime) -> Result<Swept, &'static str> {
        let offset = now.utc_offset_seconds();
        self.sweep(|e| {
            e.deleted
                .and_then(|d| d.to_wall(offset).ok())
                .is_some_and(|d| now.unix_ms().saturating_sub(d.unix_ms()) >= KEEP_DAYS * DAY_MS)
        })
    }

    /// Purges the chosen entries, in one pass over the whole trash; one that cannot go now
    /// (changed, another mount inside) is counted and left, never holding up the others. What
    /// a stopped purge left in `expunged/` goes first.
    fn sweep(&self, chosen: impl Fn(&TrashEntry) -> bool) -> Result<Swept, &'static str> {
        let _changing = changing();
        let bin = self.bin()?;
        let mut swept = Swept {
            purged: 0,
            left: 0,
            finished: bin.clean_expunged().map_err(code)?,
        };
        let (entries, _) = bin.entries(MAX_SCAN).map_err(code)?;
        for entry in entries.iter().filter(|e| chosen(e)) {
            if bin.purge(&entry.trashed).is_ok() {
                swept.purged += 1;
            } else {
                swept.left += 1;
            }
        }
        Ok(swept)
    }

    /// Moves the entry `name` back to where it was, inside one of the sync folders `roots`,
    /// under its own name or, when that is taken, "<name> (khôi phục)" (ADR-007 §5); missing
    /// folders on the way are made again. Returns where it went, relative to its folder.
    pub(crate) fn restore(
        &self,
        roots: &[(PathBuf, SyncItemId)],
        name: &str,
    ) -> Result<String, &'static str> {
        let _changing = changing();
        let bin = self.bin()?;
        let entry = find(&bin, name)?;
        let original = entry.original.as_deref().ok_or("trash.no_origin")?;
        let (root_path, item, relative) = roots
            .iter()
            .find_map(|(root, item)| {
                let rest = original.strip_prefix(root).ok()?;
                (!rest.as_os_str().is_empty()).then_some((root, *item, rest))
            })
            .ok_or("trash.outside_roots")?;
        let wire = relative.to_str().ok_or("path.not_utf8")?;
        let target = local_path::<Here>(wire)?.ok_or("trash.outside_roots")?;
        let root = GuardedRoot::<Here>::open(root_path, std::slice::from_ref(root_path), item)
            .map_err(code)?;
        let names: Vec<&str> = target.relative().names().map(|n| n.as_str()).collect();
        let (leaf, parents) = names.split_last().ok_or("trash.outside_roots")?;
        for depth in 1..=parents.len() {
            let dir = local_path::<Here>(&parents[..depth].join("/"))?.ok_or("path.invalid")?;
            if root.stat(&dir).map_err(code)?.is_none() {
                match root.create_dir(&dir) {
                    Ok(_) | Err(GuardError::Exists) => {}
                    Err(e) => return Err(code(e)),
                }
            }
        }
        for attempt in 0..MAX_RESTORE_NAMES {
            let candidate = restored_name(leaf, attempt);
            let mut path = parents.to_vec();
            path.push(&candidate);
            let wire = path.join("/");
            let Some(to) = local_path::<Here>(&wire)? else {
                return Err("path.invalid");
            };
            match root.untrash(&bin, &entry.trashed, &to) {
                Ok(_) => return Ok(wire),
                Err(GuardError::Exists) => {}
                Err(e) => return Err(code(e)),
            }
        }
        Err("trash.no_free_name")
    }
}

/// What a sweep did: entries purged, and entries chosen but left (changed, or holding another
/// mount); a later sweep tries those again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    pub purged: usize,
    pub left: usize,
    /// Leftovers of stopped purges removed from `expunged/`.
    pub finished: usize,
}

/// The entry named `name`, as it is now.
fn find(bin: &TrashBin, name: &str) -> Result<TrashEntry, &'static str> {
    bin.entry(name).map_err(code)?.ok_or("trash.not_found")
}

fn item(entry: &TrashEntry) -> TrashItem {
    TrashItem {
        name: entry.trashed.name().to_owned(),
        original: entry.original.clone(),
        deleted: entry.deleted,
        dir: entry.kind == Kind::Dir,
        size: entry.size,
    }
}

/// `leaf` for the first attempt, then "stem (khôi phục).ext", "stem (khôi phục 2).ext"…
fn restored_name(leaf: &str, attempt: u32) -> String {
    if attempt == 0 {
        return leaf.to_owned();
    }
    let (stem, ext) = match leaf.rfind('.') {
        Some(dot) if dot > 0 => leaf.split_at(dot),
        _ => (leaf, ""),
    };
    let tag = if attempt == 1 {
        "khôi phục".to_owned()
    } else {
        format!("khôi phục {attempt}")
    };
    format!("{stem} ({tag}){ext}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_path_model::{RelPath, RootLength, ValidPath, validate};
    use std::fs;

    const ITEM: SyncItemId = SyncItemId::from_bytes([5; 16]);

    fn vp(s: &str) -> ValidPath<Here> {
        validate::<Here>(RelPath::parse(s).unwrap(), RootLength::ZERO)
            .into_valid()
            .unwrap()
    }

    struct Phone {
        _base: tempfile::TempDir,
        root_path: PathBuf,
        trash: PathBuf,
        root: GuardedRoot<Here>,
    }

    fn phone() -> Phone {
        let base = tempfile::tempdir().unwrap();
        let root_path = fs::canonicalize(base.path()).unwrap().join("CPFS");
        fs::create_dir(&root_path).unwrap();
        let root =
            GuardedRoot::<Here>::init(&root_path, std::slice::from_ref(&root_path), ITEM).unwrap();
        Phone {
            trash: root_path.with_file_name(".cpfs-trash"),
            _base: base,
            root_path,
            root,
        }
    }

    impl Phone {
        fn place(&self) -> Place<'_> {
            Place {
                primary: (&self.root_path, ITEM),
                trash: &self.trash,
            }
        }
        /// Writes `path` and trashes it as sync would, on `day` of October 2026.
        fn trashed(&self, path: &str, text: &str, day: u8) {
            for depth in 1..path.split('/').count() {
                let dir: Vec<&str> = path.split('/').take(depth).collect();
                if self.root.stat(&vp(&dir.join("/"))).unwrap().is_none() {
                    self.root.create_dir(&vp(&dir.join("/"))).unwrap();
                }
            }
            let placed = self
                .root
                .write_new(&vp(path), &mut text.as_bytes())
                .unwrap();
            let bin = self.root.open_trash(&self.trash).unwrap();
            let at = CivilDateTime::new(2026, 10, day, 9, 0, 0).unwrap();
            self.root
                .trash(&bin, &vp(path), placed.meta.ident, at)
                .unwrap();
        }
        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.root_path.join(path)).unwrap()
        }
    }

    fn on(day: u8) -> WallTime {
        CivilDateTime::new(2026, 11, day, 9, 0, 0)
            .unwrap()
            .to_wall(0)
            .unwrap()
    }

    #[test]
    fn the_trash_is_listed_newest_first_and_expires_after_thirty_days() {
        let p = phone();
        p.trashed("old.txt", "old", 1);
        p.trashed("docs/new.txt", "new", 20);
        let (items, more) = p.place().list().unwrap();
        assert!(!more);
        let names: Vec<_> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["new.txt", "old.txt"]);
        assert_eq!(items[0].original, Some(p.root_path.join("docs/new.txt")));
        assert_eq!((items[0].size, items[0].dir), (3, false));
        // 30 days after 1 October is 31 October: on 30 October nothing is old yet.
        let early = CivilDateTime::new(2026, 10, 30, 9, 0, 0)
            .unwrap()
            .to_wall(0)
            .unwrap();
        assert_eq!(p.place().expire(early).unwrap(), Swept::default());
        assert_eq!(
            p.place().expire(on(1)).unwrap(),
            Swept {
                purged: 1,
                left: 0,
                finished: 0
            }
        );
        let (items, _) = p.place().list().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            p.place().purge_all().unwrap(),
            Swept {
                purged: 1,
                left: 0,
                finished: 0
            }
        );
        assert!(p.place().list().unwrap().0.is_empty());
        assert_eq!(p.place().purge("old.txt").err(), Some("trash.not_found"));
    }

    #[test]
    fn restores_never_replace_and_remake_missing_folders() {
        let p = phone();
        p.trashed("docs/sub/a.txt", "first", 2);
        // Its folder went too: the restore makes it again.
        let (dir, sub) = (vp("docs/sub"), vp("docs"));
        let bin = p.root.open_trash(&p.trash).unwrap();
        let at = CivilDateTime::new(2026, 10, 3, 9, 0, 0).unwrap();
        let ident = p.root.stat(&dir).unwrap().unwrap().ident;
        p.root.trash(&bin, &dir, ident, at).unwrap();
        let ident = p.root.stat(&sub).unwrap().unwrap().ident;
        p.root.trash(&bin, &sub, ident, at).unwrap();
        let roots = [(p.root_path.clone(), ITEM)];
        assert_eq!(
            p.place().restore(&roots, "a.txt").unwrap(),
            "docs/sub/a.txt"
        );
        assert_eq!(p.read("docs/sub/a.txt"), "first");
        // The name is taken by the user's own file: the trashed one comes back beside it.
        p.trashed("c.txt", "trashed", 4);
        p.root.write_new(&vp("c.txt"), &mut &b"user"[..]).unwrap();
        assert_eq!(
            p.place().restore(&roots, "c.txt").unwrap(),
            "c (khôi phục).txt"
        );
        assert_eq!(p.read("c.txt"), "user");
        assert_eq!(p.read("c (khôi phục).txt"), "trashed");
        assert!(
            p.place()
                .list()
                .unwrap()
                .0
                .iter()
                .all(|i| i.name != "c.txt")
        );
    }

    #[test]
    fn restores_land_only_inside_a_sync_folder() {
        let p = phone();
        p.trashed("a.txt", "x", 1);
        let elsewhere = [(p.root_path.with_file_name("Other"), ITEM)];
        assert_eq!(
            p.place().restore(&elsewhere, "a.txt").err(),
            Some("trash.outside_roots")
        );
        // A record that names the folder itself, or a path outside it through "..", is refused.
        let put = |path: PathBuf, text: &str| {
            std::io::Write::write_all(&mut fs::File::create_new(path).unwrap(), text.as_bytes())
                .unwrap();
        };
        for (name, path) in [
            ("self", p.root_path.display().to_string()),
            ("up", format!("{}/../x.txt", p.root_path.display())),
        ] {
            put(p.trash.join("files").join(name), "x");
            put(
                p.trash.join("info").join(format!("{name}.trashinfo")),
                &format!("[Trash Info]\nPath={path}\n"),
            );
        }
        let roots = [(p.root_path.clone(), ITEM)];
        assert_eq!(
            p.place().restore(&roots, "self").err(),
            Some("trash.outside_roots")
        );
        assert_eq!(
            p.place().restore(&roots, "up").err(),
            Some("path.dot_segment")
        );
        assert_eq!(
            p.place().restore(&roots, "missing").err(),
            Some("trash.not_found")
        );
        assert!(p.root_path.join("a.txt").metadata().is_err());
    }

    #[test]
    fn restored_names_keep_the_extension() {
        assert_eq!(restored_name("a.txt", 0), "a.txt");
        assert_eq!(restored_name("a.txt", 1), "a (khôi phục).txt");
        assert_eq!(restored_name("a.tar.gz", 2), "a.tar (khôi phục 2).gz");
        assert_eq!(restored_name(".bashrc", 1), ".bashrc (khôi phục)");
        assert_eq!(restored_name("Thư mục", 3), "Thư mục (khôi phục 3)");
    }
}
