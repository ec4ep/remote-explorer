//! freedesktop.org Trash (ADR-007 §1, D4): deleted entries go to the trash the desktop
//! shows, never away. Source: https://specifications.freedesktop.org/trash-spec/1.0/
//! The `.trashinfo` file is created first with `O_EXCL` (the spec's atomic name
//! reservation), then the entry moves with `RENAME_NOREPLACE`. Before the move any failure
//! leaves the entry in place; after the move nothing is reported as a failure, so the
//! caller always gets the handle to record (review of 2026-10-15). Moving into the trash is
//! the one move that leaves the root, so it lives in the bounded path layer.
use super::{
    DIR_FLAGS, GuardError, GuardedRoot, Ident, Kind, MARKER, Meta, READ_FLAGS, entry_meta, errno,
    meta, mount_id, open_child_dir,
    write::{Displaced, Held, rename_flags, unlink_if_inode},
};
use cpfs_core_types::CivilDateTime;
use cpfs_path_model::{Name, Profile, ValidPath, truncate_name};
use rustix::{
    fs::{
        AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, StatxFlags, fchmod, fstat, fsync,
        makedev, mkdirat, openat, statat, statx, unlinkat,
    },
    io::Errno,
    process::getuid,
};
use std::{
    ffi::{CStr, OsStr},
    fmt,
    fs::File,
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
};

const INFO_SUFFIX: &str = ".trashinfo";
/// Names in `files/` and `info/` stay under 255 bytes with the suffix (spike T6).
const MAX_TRASH_NAME: usize = 200;
const MAX_ATTEMPTS: u32 = 1000;
/// A `.trashinfo` larger than this is not one this layer wrote: it is read no further.
const MAX_INFO: u64 = 8 * 1024;
/// Directories deeper than this in the trash are left for the user (purge, D58).
const MAX_DEPTH: usize = 256;

/// Birth time when the file system reports it: a long-lived handle must not mistake a
/// reused inode number for its entry.
type Born = Option<(i64, u32)>;

/// Identity of an entry as `statx` reports it (dev in the same encoding as `stat`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    ident: Ident,
    born: Born,
}

fn stamp(dir: &OwnedFd, name: &str) -> Result<Option<Stamp>, GuardError> {
    match statx(
        dir,
        name,
        AtFlags::SYMLINK_NOFOLLOW,
        StatxFlags::TYPE | StatxFlags::INO | StatxFlags::BTIME,
    ) {
        Ok(st) => Ok(Some(Stamp {
            ident: Ident {
                dev: makedev(st.stx_dev_major, st.stx_dev_minor),
                ino: st.stx_ino,
            },
            born: (st.stx_mask & StatxFlags::BTIME.bits() != 0)
                .then_some((st.stx_btime.tv_sec, st.stx_btime.tv_nsec)),
        })),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(errno(e)),
    }
}

/// Same entry: same inode, and same birth time when both sides know it.
fn same(stamp: Stamp, ident: Ident, born: Born) -> bool {
    stamp.ident == ident && (stamp.born.is_none() || born.is_none() || stamp.born == born)
}

fn io_error(error: &io::Error) -> GuardError {
    error
        .raw_os_error()
        .map_or(GuardError::Io, |code| errno(Errno::from_raw_os_error(code)))
}

/// fsync of a directory or file: unsupported means "not durable", any other error aborts.
fn sync(fd: &impl rustix::fd::AsFd) -> Result<bool, GuardError> {
    match fsync(fd) {
        Ok(()) => Ok(true),
        Err(Errno::INVAL | Errno::OPNOTSUPP) => Ok(false),
        Err(e) => Err(errno(e)),
    }
}

/// What the index stores to purge or restore exactly this trashed entry (ADR-007 §4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrashStamps {
    pub entry: Ident,
    pub entry_born: Born,
    pub info: Ident,
    pub info_born: Born,
}

/// A trashed entry. Fields are private: a name from storage is re-validated as a single
/// path component by [`Trashed::from_record`] before it can be used (I6).
pub struct Trashed {
    name: String,
    stamps: TrashStamps,
    matched: bool,
    durable: bool,
}

impl Trashed {
    pub fn from_record(name: &str, stamps: TrashStamps) -> Result<Self, GuardError> {
        if !valid_trash_name(name) {
            return Err(GuardError::NotAFile);
        }
        Ok(Self {
            name: name.to_owned(),
            stamps,
            matched: true,
            durable: true,
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn stamps(&self) -> TrashStamps {
        self.stamps
    }
    /// False when another entry had taken the path between the check and the move: that
    /// entry is now safely in the trash, but it is not the version the caller meant.
    pub fn matched(&self) -> bool {
        self.matched
    }
    pub fn durable(&self) -> bool {
        self.durable
    }
}

impl fmt::Debug for Trashed {
    /// Trash names are file names and stay out of logs (PM13).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Trashed(matched: {})", self.matched)
    }
}

/// Result of moving an entry back out of the trash.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Restored {
    pub meta: Option<Meta>,
    pub durable: bool,
    /// False when the `.trashinfo` was no longer ours and was left alone.
    pub info_removed: bool,
}

/// An entry of the trash as its `.trashinfo` describes it (D58). `original` and `deleted` come
/// from a file other programs can write: `original` is checked against a root before any
/// restore (I6), and a missing or malformed date never makes an entry old.
pub struct TrashEntry {
    pub trashed: Trashed,
    /// Where the entry was, from `Path=`, absolute.
    pub original: Option<PathBuf>,
    /// `DeletionDate=`, on the clock of the device that trashed it.
    pub deleted: Option<CivilDateTime>,
    pub kind: Kind,
    pub size: u64,
}

impl fmt::Debug for TrashEntry {
    /// Names and paths stay out of logs (PM13).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TrashEntry({:?}, {} bytes)", self.kind, self.size)
    }
}

fn valid_trash_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\0'])
}

/// RFC 2396 escaping of `Path=`; `/` stays a separator.
fn escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn deletion_date(at: CivilDateTime) -> String {
    let (y, m, d, h, min, s) = at.parts();
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}")
}

/// The bytes of an RFC 2396 escaped `Path=` value; `None` when an escape is malformed.
fn unescape(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

/// `Path=` and `DeletionDate=` of a `.trashinfo` body; whatever is malformed is `None`.
fn parse_info(body: &str) -> (Option<Vec<u8>>, Option<CivilDateTime>) {
    let mut path = None;
    let mut date = None;
    for line in body.lines() {
        if let Some(value) = line.strip_prefix("Path=") {
            path = unescape(value);
        } else if let Some(value) = line.strip_prefix("DeletionDate=") {
            date = parse_date(value);
        }
    }
    (path, date)
}

/// `YYYY-MM-DDThh:mm:ss`, as [`deletion_date`] writes it.
fn parse_date(value: &str) -> Option<CivilDateTime> {
    let b = value.as_bytes();
    if b.len() != 19
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let n = |range: std::ops::Range<usize>| value.get(range)?.parse::<u32>().ok();
    let year = u16::try_from(n(0..4)?).ok()?;
    let at = |r| n(r).and_then(|v| u8::try_from(v).ok());
    CivilDateTime::new(
        year,
        at(5..7)?,
        at(8..10)?,
        at(11..13)?,
        at(14..16)?,
        at(17..19)?,
    )
    .ok()
}

/// A short random name for entries whose own name cannot be used in the trash.
fn generated_name() -> Result<String, GuardError> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| GuardError::Io)?;
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("cpfs-trash-{hex}"))
}

/// The trash name: the leaf itself, or a shortened one for long names, or a generated one
/// when shortening leaves nothing usable (e.g. a leaf starting with `..`).
fn trash_base(leaf: &str) -> Result<String, GuardError> {
    if leaf.len() + INFO_SUFFIX.len() + ".1000".len() <= 255 {
        return Ok(leaf.to_owned());
    }
    let shortened = Name::parse(leaf)
        .ok()
        .and_then(|name| truncate_name(&name, MAX_TRASH_NAME, MAX_TRASH_NAME).ok())
        .map(|name| name.as_str().to_owned())
        .filter(|name| valid_trash_name(name));
    match shortened {
        Some(name) => Ok(name),
        None => generated_name(),
    }
}

/// The mode bits a private directory must not have. Android's shared storage is a FUSE file
/// system that shows every directory with rwx for its group (`media_rw`) and ignores chmod;
/// access there is the apps' permissions, so only the bits for others count (D57).
#[cfg(target_os = "android")]
const NOT_PRIVATE: u32 = 0o007;
#[cfg(not(target_os = "android"))]
const NOT_PRIVATE: u32 = 0o077;

/// Group `media_rw` (AID_MEDIA_RW) of Android's shared storage.
#[cfg(target_os = "android")]
const MEDIA_RW: u32 = 1023;

/// Whether a directory is this user's. Android's shared storage shows one owner for every entry
/// (its storage owner, never the app) under group `media_rw`: there that group stands for the
/// owner (D57).
#[cfg(target_os = "android")]
fn own(uid: u32, gid: u32) -> bool {
    uid == getuid().as_raw() || gid == MEDIA_RW
}
#[cfg(not(target_os = "android"))]
fn own(uid: u32, _gid: u32) -> bool {
    uid == getuid().as_raw()
}

/// Opens `name` in `parent` as a private directory, creating it (0700) if missing. Refuses
/// symlinks and directories owned by someone else, and tightens loose permission bits.
fn private_dir(parent: &OwnedFd, name: &str) -> Result<(OwnedFd, Ident), GuardError> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(errno(e)),
    }
    let dir = open_child_dir(parent, name)?;
    let st = fstat(&dir).map_err(errno)?;
    if !own(st.st_uid, st.st_gid) {
        return Err(GuardError::Denied);
    }
    if st.st_mode & NOT_PRIVATE != 0 {
        fchmod(&dir, Mode::RWXU).map_err(errno)?;
        if fstat(&dir).map_err(errno)?.st_mode & NOT_PRIVATE != 0 {
            return Err(GuardError::Denied);
        }
    }
    let ident = Ident {
        dev: st.st_dev,
        ino: st.st_ino,
    };
    Ok((dir, ident))
}

/// `O_PATH` needs only search permission on the way, not read permission.
fn open_path_only(path: &Path) -> Result<OwnedFd, GuardError> {
    openat(
        CWD,
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(errno)
}

/// An opened trash directory on the root's mount, re-checked before every use.
/// What goes to the trash: `entry` in `dir`, known to the user as `leaf` at `path`.
struct Source<'a, P: Profile> {
    dir: &'a OwnedFd,
    entry: &'a str,
    leaf: &'a str,
    path: &'a ValidPath<P>,
    expect: Ident,
}

impl<P: Profile> Clone for Source<'_, P> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<P: Profile> Copy for Source<'_, P> {}

pub struct TrashBin {
    path: PathBuf,
    dir: OwnedFd,
    dir_ident: Ident,
    files: OwnedFd,
    files_ident: Ident,
    info: OwnedFd,
    info_ident: Ident,
    /// `Path=` is absolute in the home trash and relative to the top directory elsewhere.
    relative_to: Option<PathBuf>,
}

impl TrashBin {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The trash directory and its `files/` and `info/` are still the ones opened.
    fn check(&self) -> Result<(), GuardError> {
        let now =
            statat(CWD, &self.path, AtFlags::SYMLINK_NOFOLLOW).map_err(|e| match errno(e) {
                GuardError::NotFound => GuardError::TrashChanged,
                other => other,
            })?;
        let current = |dir: &OwnedFd, name: &str| entry_meta(dir, name).map(|m| m.map(|m| m.ident));
        if (now.st_dev, now.st_ino) != (self.dir_ident.dev, self.dir_ident.ino)
            || current(&self.dir, "files")? != Some(self.files_ident)
            || current(&self.dir, "info")? != Some(self.info_ident)
        {
            return Err(GuardError::TrashChanged);
        }
        Ok(())
    }

    /// The entries that have both their `files/` entry and their `.trashinfo`, at most `limit`
    /// of them in directory order; `true` when more were left out. An entry that cannot be read
    /// now is skipped, never failing the rest. The trash is read, never changed.
    pub fn entries(&self, limit: usize) -> Result<(Vec<TrashEntry>, bool), GuardError> {
        self.check()?;
        let mut dir = Dir::read_from(&self.info).map_err(errno)?;
        let mut found = Vec::new();
        while let Some(item) = dir.read() {
            let Ok(item) = item else {
                continue;
            };
            let Some(name) = item
                .file_name()
                .to_str()
                .ok()
                .and_then(|n| n.strip_suffix(INFO_SUFFIX))
            else {
                continue;
            };
            let Ok(Some(entry)) = self.describe(name) else {
                continue;
            };
            if found.len() == limit {
                return Ok((found, true));
            }
            found.push(entry);
        }
        Ok((found, false))
    }

    /// The entry named `name`, if it has both its `files/` entry and its `.trashinfo`.
    pub fn entry(&self, name: &str) -> Result<Option<TrashEntry>, GuardError> {
        self.check()?;
        self.describe(name)
    }

    fn describe(&self, name: &str) -> Result<Option<TrashEntry>, GuardError> {
        if !valid_trash_name(name) {
            return Ok(None);
        }
        let info_name = format!("{name}{INFO_SUFFIX}");
        let (Some(entry), Some(info), Some(entry_meta)) = (
            stamp(&self.files, name)?,
            stamp(&self.info, &info_name)?,
            entry_meta(&self.files, name)?,
        ) else {
            return Ok(None);
        };
        let (path, deleted) = self.read_info(&info_name).unwrap_or((None, None));
        let original = path.map(|bytes| {
            let path = PathBuf::from(OsStr::from_bytes(&bytes));
            match &self.relative_to {
                Some(top) if path.is_relative() => top.join(path),
                _ => path,
            }
        });
        Ok(Some(TrashEntry {
            trashed: Trashed {
                name: name.to_owned(),
                stamps: TrashStamps {
                    entry: entry.ident,
                    entry_born: entry.born,
                    info: info.ident,
                    info_born: info.born,
                },
                matched: true,
                durable: true,
            },
            original,
            deleted,
            kind: entry_meta.kind,
            size: entry_meta.size,
        }))
    }

    /// The `Path=` and `DeletionDate=` of a `.trashinfo`: a regular file, read up to `MAX_INFO`.
    fn read_info(
        &self,
        info_name: &str,
    ) -> Result<(Option<Vec<u8>>, Option<CivilDateTime>), GuardError> {
        let fd = openat(&self.info, info_name, READ_FLAGS, Mode::empty()).map_err(errno)?;
        if meta(&fstat(&fd).map_err(errno)?).kind != Kind::File {
            return Err(GuardError::NotAFile);
        }
        let mut body = String::new();
        File::from(fd)
            .take(MAX_INFO)
            .read_to_string(&mut body)
            .map_err(|e| io_error(&e))?;
        Ok(parse_info(&body))
    }

    /// Deletes for good the entry `trashed` names, then its `.trashinfo` (ADR-007 §6, D58):
    /// only while `files/<name>` is still that very entry. It first moves, without replacing,
    /// to `expunged/` (as GLib does), out of every path a user knows, and is checked again
    /// there. A directory goes with everything below it, on this mount only and never through
    /// a symlink; on a mount boundary or past `MAX_DEPTH` it moves back with its `.trashinfo`
    /// kept. The `.trashinfo` goes only while it is still the one listed.
    #[allow(clippy::disallowed_methods, reason = "own trash only (D58)")]
    pub fn purge(&self, trashed: &Trashed) -> Result<(), GuardError> {
        self.check()?;
        let name = trashed.name.as_str();
        if !valid_trash_name(name) {
            return Err(GuardError::NotAFile);
        }
        let stamps = trashed.stamps;
        let current = stamp(&self.files, name)?.ok_or(GuardError::NotFound)?;
        if !same(current, stamps.entry, stamps.entry_born) {
            return Err(GuardError::Raced);
        }
        let (expunged, _) = private_dir(&self.dir, EXPUNGED)?;
        let staged = generated_name()?;
        rename_flags(
            &self.files,
            name,
            &expunged,
            &staged,
            RenameFlags::NOREPLACE,
        )?;
        let back = || {
            rename_flags(
                &expunged,
                &staged,
                &self.files,
                name,
                RenameFlags::NOREPLACE,
            )
        };
        let moved = stamp(&expunged, &staged)?;
        if !moved.is_some_and(|st| same(st, stamps.entry, stamps.entry_born)) {
            // Not the listed entry: it goes back; a failed move back reports itself.
            back()?;
            return Err(GuardError::Raced);
        }
        if let Err(e) = remove_entry(&expunged, &staged, stamps.entry, mount_id(&self.dir)?) {
            back()?;
            return Err(e);
        }
        let info_name = format!("{name}{INFO_SUFFIX}");
        if stamp(&self.info, &info_name)?.is_some_and(|st| same(st, stamps.info, stamps.info_born))
        {
            unlink_if_inode(&self.info, &info_name, stamps.info)?;
        }
        Ok(())
    }

    /// Finishes purges a stopped process left in `expunged/`: only names this layer gives there.
    pub fn clean_expunged(&self) -> Result<usize, GuardError> {
        self.check()?;
        let Some(expunged) = entry_meta(&self.dir, EXPUNGED)? else {
            return Ok(0);
        };
        if expunged.kind != Kind::Dir {
            return Ok(0);
        }
        let (dir, _) = private_dir(&self.dir, EXPUNGED)?;
        let mut names = Vec::new();
        let mut entries = Dir::read_from(&dir).map_err(errno)?;
        while let Some(entry) = entries.read() {
            let entry = entry.map_err(errno)?;
            if let Ok(name) = entry.file_name().to_str()
                && name.starts_with("cpfs-trash-")
            {
                names.push(name.to_owned());
            }
        }
        drop(entries);
        let mount = mount_id(&self.dir)?;
        let mut removed = 0;
        for name in names {
            if let Some(st) = stamp(&dir, &name)?
                && remove_entry(&dir, &name, st.ident, mount).is_ok()
            {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// Where a purge moves an entry before deleting it (GLib's name for it).
const EXPUNGED: &str = "expunged";

/// Removes `name` in `parent`, still the inode `ident`: a directory with everything below it
/// (on mount `mount` only), anything else as the entry itself.
#[allow(clippy::disallowed_methods, reason = "own trash only (D58)")]
fn remove_entry(parent: &OwnedFd, name: &str, ident: Ident, mount: u64) -> Result<(), GuardError> {
    let kind = entry_meta(parent, name)?.ok_or(GuardError::NotFound)?.kind;
    if kind == Kind::Dir {
        let dir = openat(parent, name, DIR_FLAGS, Mode::empty()).map_err(errno)?;
        if meta(&fstat(&dir).map_err(errno)?).ident != ident {
            return Err(GuardError::Raced);
        }
        if mount_id(&dir)? != mount {
            return Err(GuardError::MountBoundary);
        }
        empty_tree(&dir, mount, 0)?;
        unlinkat(parent, name, AtFlags::REMOVEDIR).map_err(errno)
    } else {
        // A file, or a link or special entry itself: what it points to is never touched.
        unlinkat(parent, name, AtFlags::empty()).map_err(errno)
    }
}

/// Removes everything below the open directory `dir`, on mount `mount` only: entries are
/// removed through their parent's descriptor, a directory after its content, nothing is
/// followed. Fails, leaving the rest, on another mount or past `MAX_DEPTH`. One descriptor per
/// level is open at a time.
#[allow(clippy::disallowed_methods, reason = "own trash only (D58)")]
fn empty_tree(dir: &OwnedFd, mount: u64, depth: usize) -> Result<(), GuardError> {
    if depth >= MAX_DEPTH {
        return Err(GuardError::Unsupported);
    }
    let mut names = Vec::new();
    let mut entries = Dir::read_from(dir).map_err(errno)?;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(errno)?;
        let name = entry.file_name();
        if name != c"." && name != c".." {
            names.push(name.to_owned());
        }
    }
    drop(entries);
    for name in names {
        let st = statx(
            dir,
            name.as_c_str(),
            AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::TYPE | StatxFlags::INO | StatxFlags::MNT_ID,
        )
        .map_err(errno)?;
        if st.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            return Err(GuardError::Unsupported);
        }
        if st.stx_mnt_id != mount {
            return Err(GuardError::MountBoundary);
        }
        if FileType::from_raw_mode(st.stx_mode.into()) == FileType::Directory {
            let child = openat(dir, name.as_c_str(), DIR_FLAGS, Mode::empty()).map_err(errno)?;
            if fstat(&child).map_err(errno)?.st_ino != st.stx_ino {
                return Err(GuardError::Raced);
            }
            if mount_id(&child)? != mount {
                return Err(GuardError::MountBoundary);
            }
            empty_tree(&child, mount, depth + 1)?;
            drop(child);
            unlinkat(dir, name.as_c_str(), AtFlags::REMOVEDIR).map_err(errno)?;
        } else {
            unlinkat(dir, name.as_c_str(), AtFlags::empty()).map_err(errno)?;
        }
    }
    Ok(())
}

impl<P: Profile> GuardedRoot<P> {
    /// The trash for this root: the home trash when it is on the root's mount, otherwise
    /// `$topdir/.Trash/$uid` (sticky, root-owned) or `$topdir/.Trash-$uid` (spec methods 1
    /// and 2). A trash on another mount is refused: copying across devices could lose data.
    pub fn open_trash(&self, home_trash: &Path) -> Result<TrashBin, GuardError> {
        let home_parent = home_trash.parent().ok_or(GuardError::NotFound)?;
        let home_name = home_trash
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(GuardError::NotFound)?;
        let parent = open_path_only(home_parent)?;
        if mount_id(&parent)? == self.mount {
            let (trash, ident) = private_dir(&parent, home_name)?;
            return self.bin(trash, ident, home_trash.to_path_buf(), None);
        }
        let topdir = self.topdir()?;
        let top = open_path_only(&topdir)?;
        let uid = getuid().as_raw().to_string();
        if let Ok(admin) = open_child_dir(&top, ".Trash") {
            let st = fstat(&admin).map_err(errno)?;
            // Method 1 only for an admin-made sticky directory; any failure falls back to
            // method 2, as GLib does.
            if st.st_mode & 0o1000 != 0
                && st.st_uid == 0
                && let Ok((trash, ident)) = private_dir(&admin, &uid)
            {
                let path = topdir.join(".Trash").join(&uid);
                return self.bin(trash, ident, path, Some(topdir));
            }
        }
        let name = format!(".Trash-{uid}");
        let (trash, ident) = private_dir(&top, &name)?;
        let path = topdir.join(name);
        self.bin(trash, ident, path, Some(topdir))
    }

    fn bin(
        &self,
        dir: OwnedFd,
        dir_ident: Ident,
        path: PathBuf,
        relative_to: Option<PathBuf>,
    ) -> Result<TrashBin, GuardError> {
        if mount_id(&dir)? != self.mount {
            return Err(GuardError::MountBoundary);
        }
        let (files, files_ident) = private_dir(&dir, "files")?;
        let (info, info_ident) = private_dir(&dir, "info")?;
        Ok(TrashBin {
            path,
            dir,
            dir_ident,
            files,
            files_ident,
            info,
            info_ident,
            relative_to,
        })
    }

    /// The highest ancestor of the root on the same mount, by path (search permission only).
    fn topdir(&self) -> Result<PathBuf, GuardError> {
        let mut top = self.path.clone();
        for ancestor in self.path.ancestors().skip(1) {
            let st = statx(CWD, ancestor, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID)
                .map_err(errno)?;
            if st.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
                return Err(GuardError::Unsupported);
            }
            if st.stx_mnt_id != self.mount {
                break;
            }
            top = ancestor.to_path_buf();
        }
        Ok(top)
    }

    /// A directory goes to the trash only if nothing below it is another mount or another
    /// item's root: emptying the trash later must never delete a file system the sync does
    /// not own (review of 2026-10-15).
    fn check_subtree(&self, top: OwnedFd) -> Result<(), GuardError> {
        if mount_id(&top)? != self.mount {
            return Err(GuardError::MountBoundary);
        }
        let mut stack = vec![top];
        while let Some(dir) = stack.pop() {
            let mut entries = Dir::read_from(&dir).map_err(errno)?;
            while let Some(entry) = entries.read() {
                let entry = entry.map_err(errno)?;
                let name: &CStr = entry.file_name();
                if name == c"." || name == c".." {
                    continue;
                }
                if name.to_bytes() == MARKER.as_bytes() {
                    return Err(GuardError::NestedRoot);
                }
                let st = statx(
                    &dir,
                    name,
                    AtFlags::SYMLINK_NOFOLLOW,
                    StatxFlags::TYPE | StatxFlags::MNT_ID,
                )
                .map_err(errno)?;
                if st.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
                    return Err(GuardError::Unsupported);
                }
                if st.stx_mnt_id != self.mount {
                    return Err(GuardError::MountBoundary);
                }
                if FileType::from_raw_mode(st.stx_mode.into()) == FileType::Directory {
                    stack.push(openat(&dir, name, DIR_FLAGS, Mode::empty()).map_err(errno)?);
                }
            }
        }
        Ok(())
    }

    /// Whether the entry at `path` may move as a whole, still the inode `expect`: a directory
    /// with another item's root or another mount anywhere below it may not, since a move would
    /// carry them along (security review of S3, F2).
    pub fn check_movable(&self, path: &ValidPath<P>, expect: Ident) -> Result<(), GuardError> {
        self.guard()?;
        let (dir, leaf) = self.walk(path)?;
        let current = entry_meta(&dir, leaf)?.ok_or(GuardError::NotFound)?;
        if current.ident != expect {
            return Err(GuardError::Raced);
        }
        match current.kind {
            Kind::Dir => self.check_subtree(open_child_dir(&dir, leaf)?),
            Kind::File | Kind::Symlink | Kind::Other => Ok(()),
        }
    }

    /// Moves the entry at `path`, which must still be the inode `expect`, into `bin`.
    /// Before the move any failure leaves the entry where it was; nothing is ever deleted (I2).
    pub fn trash(
        &self,
        bin: &TrashBin,
        path: &ValidPath<P>,
        expect: Ident,
        deleted_at: CivilDateTime,
    ) -> Result<Trashed, GuardError> {
        self.guard()?;
        bin.check()?;
        let (dir, leaf) = self.walk(path)?;
        let current = entry_meta(&dir, leaf)?.ok_or(GuardError::NotFound)?;
        if current.ident != expect {
            return Err(GuardError::Raced);
        }
        match current.kind {
            Kind::File => {}
            Kind::Dir => self.check_subtree(open_child_dir(&dir, leaf)?)?,
            Kind::Symlink | Kind::Other => return Err(GuardError::NotAFile),
        }
        let from = Source {
            dir: &dir,
            entry: leaf,
            leaf,
            path,
            expect,
        };
        self.move_to_trash(bin, &from, deleted_at)
    }

    /// Moves a version this layer moved aside (the old file of a replace) into `bin` under the
    /// name it had at `path`, with `path` as its recorded origin (ADR-007 §3): the user finds
    /// it in the trash by its real name. It must still be the held inode and a file. On any
    /// failure the handle comes back to be kept.
    pub fn trash_displaced(
        &self,
        bin: &TrashBin,
        displaced: Displaced,
        path: &ValidPath<P>,
        deleted_at: CivilDateTime,
    ) -> Result<Trashed, Held> {
        let checked = (|| {
            self.guard()?;
            bin.check()?;
            let (dir, leaf) = self.walk(path)?;
            if leaf != displaced.leaf
                || meta(&fstat(&dir).map_err(errno)?).ident
                    != meta(&fstat(&displaced.dir).map_err(errno)?).ident
            {
                return Err(GuardError::Raced);
            }
            let current =
                entry_meta(&displaced.dir, &displaced.temp)?.ok_or(GuardError::NotFound)?;
            if current.ident != displaced.held {
                return Err(GuardError::Raced);
            }
            if current.kind != Kind::File {
                return Err(GuardError::NotAFile);
            }
            Ok(())
        })();
        let result = checked.and_then(|()| {
            let from = Source {
                dir: &displaced.dir,
                entry: &displaced.temp,
                leaf: &displaced.leaf,
                path,
                expect: displaced.held,
            };
            self.move_to_trash(bin, &from, deleted_at)
        });
        result.map_err(|error| Held { error, displaced })
    }

    /// Moves `from.entry` to the trash under a name made from `from.leaf`, recording
    /// `from.path`; the caller has checked the entry.
    fn move_to_trash(
        &self,
        bin: &TrashBin,
        from: &Source<'_, P>,
        deleted_at: CivilDateTime,
    ) -> Result<Trashed, GuardError> {
        let Source {
            dir,
            entry,
            leaf,
            path,
            expect,
        } = *from;
        let original = self.path.join(path.as_str());
        let recorded = match &bin.relative_to {
            None => original.as_path(),
            Some(top) => original
                .strip_prefix(top)
                .map_err(|_| GuardError::MountBoundary)?,
        };
        let path_value = escape(recorded.to_str().ok_or(GuardError::NotAFile)?);
        let body = format!(
            "[Trash Info]\nPath={path_value}\nDeletionDate={}\n",
            deletion_date(deleted_at)
        );
        let mut base = trash_base(leaf)?;
        let mut shortened = base != leaf;
        let mut attempt = 0;
        while attempt < MAX_ATTEMPTS {
            attempt += 1;
            let name = if attempt == 1 {
                base.clone()
            } else {
                format!("{base}.{attempt}")
            };
            let info_name = format!("{name}{INFO_SUFFIX}");
            let fd = match openat(
                &bin.info,
                info_name.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            ) {
                Ok(fd) => fd,
                Err(Errno::EXIST) => continue,
                // eCryptfs and similar allow shorter names: retry once with a short one.
                Err(Errno::NAMETOOLONG) if !shortened => {
                    base = generated_name()?;
                    shortened = true;
                    attempt = 0;
                    continue;
                }
                Err(e) => return Err(errno(e)),
            };
            let info = stamp(&bin.info, &info_name)?.ok_or(GuardError::Raced)?;
            let mut file = File::from(fd);
            let written = file.write_all(body.as_bytes()).map_err(|e| io_error(&e));
            let info_durable = written
                .and_then(|()| sync(&file))
                .and_then(|file_ok| sync(&bin.info).map(|dir_ok| file_ok && dir_ok));
            drop(file);
            let info_durable = match info_durable {
                Ok(durable) => durable,
                Err(error) => {
                    unlink_if_inode(&bin.info, &info_name, info.ident)?;
                    return Err(error);
                }
            };
            match rename_flags(dir, entry, &bin.files, &name, RenameFlags::NOREPLACE) {
                Ok(()) => {
                    // The entry is in the trash: from here on nothing is reported as a
                    // failure, so the caller always records where it went.
                    let moved = stamp(&bin.files, &name).ok().flatten();
                    let durable = info_durable
                        & sync(dir).unwrap_or(false)
                        & sync(&bin.files).unwrap_or(false);
                    let (entry, entry_born, matched) = match moved {
                        Some(st) => (st.ident, st.born, st.ident == expect),
                        None => (expect, None, false),
                    };
                    return Ok(Trashed {
                        name,
                        stamps: TrashStamps {
                            entry,
                            entry_born,
                            info: info.ident,
                            info_born: info.born,
                        },
                        matched,
                        durable,
                    });
                }
                // A stray entry in files/ without info: try the next name.
                Err(GuardError::Exists) => unlink_if_inode(&bin.info, &info_name, info.ident)?,
                Err(GuardError::NameTooLong) if !shortened => {
                    unlink_if_inode(&bin.info, &info_name, info.ident)?;
                    base = generated_name()?;
                    shortened = true;
                    attempt = 0;
                }
                Err(e) => {
                    unlink_if_inode(&bin.info, &info_name, info.ident)?;
                    return Err(e);
                }
            }
        }
        Err(GuardError::Exists)
    }

    /// Moves a trashed entry back to `target` without replacing anything, then removes its
    /// `.trashinfo` if that is still ours (used when `matched` is false). After the move
    /// nothing is reported as a failure.
    pub fn untrash(
        &self,
        bin: &TrashBin,
        trashed: &Trashed,
        target: &ValidPath<P>,
    ) -> Result<Restored, GuardError> {
        self.guard()?;
        bin.check()?;
        if !valid_trash_name(&trashed.name) {
            return Err(GuardError::NotAFile);
        }
        let (dir, leaf) = self.walk(target)?;
        let stamps = trashed.stamps;
        let entry = stamp(&bin.files, &trashed.name)?.ok_or(GuardError::NotFound)?;
        if !same(entry, stamps.entry, stamps.entry_born) {
            return Err(GuardError::Raced);
        }
        // What comes back into a root meets what `trash` asks of what leaves one: a file, or a
        // directory with no other root or mount below it (security review of D58, L3).
        match entry_meta(&bin.files, &trashed.name)?
            .ok_or(GuardError::NotFound)?
            .kind
        {
            Kind::File => {}
            Kind::Dir => self.check_subtree(open_child_dir(&bin.files, &trashed.name)?)?,
            Kind::Symlink | Kind::Other => return Err(GuardError::NotAFile),
        }
        rename_flags(
            &bin.files,
            &trashed.name,
            &dir,
            leaf,
            RenameFlags::NOREPLACE,
        )?;
        let info_name = format!("{}{INFO_SUFFIX}", trashed.name);
        let info_ours = stamp(&bin.info, &info_name)
            .ok()
            .flatten()
            .is_some_and(|st| same(st, stamps.info, stamps.info_born));
        let info_removed = info_ours && unlink_if_inode(&bin.info, &info_name, stamps.info).is_ok();
        let durable = sync(&bin.files).unwrap_or(false)
            & sync(&dir).unwrap_or(false)
            & sync(&bin.info).unwrap_or(false);
        Ok(Restored {
            meta: entry_meta(&dir, leaf).ok().flatten(),
            durable,
            info_removed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_values_are_url_escaped_and_dates_follow_the_spec() {
        assert_eq!(
            escape("/home/u/Tài liệu/a b%.txt"),
            "/home/u/T%C3%A0i%20li%E1%BB%87u/a%20b%25.txt"
        );
        assert_eq!(escape("plain/-_.~"), "plain/-_.~");
        let at = CivilDateTime::new(2026, 1, 2, 3, 4, 5).unwrap();
        assert_eq!(deletion_date(at), "2026-01-02T03:04:05");
    }

    #[test]
    fn trash_names_are_single_components_and_never_dot_names() {
        for bad in ["", ".", "..", "a/b", "../x", "a\0b", &"x".repeat(256)] {
            assert!(!valid_trash_name(bad), "{bad:?}");
        }
        assert!(valid_trash_name("a.txt.2"));
        let dots = format!("..{}", "x".repeat(245));
        assert!(trash_base(&dots).unwrap().starts_with("cpfs-trash-"));
        let long = format!("{}.txt", "y".repeat(240));
        let base = trash_base(&long).unwrap();
        assert!(base.len() <= MAX_TRASH_NAME && base.ends_with(".txt"));
        assert_eq!(trash_base("short.txt").unwrap(), "short.txt");
        let stamps = TrashStamps {
            entry: Ident { dev: 1, ino: 2 },
            entry_born: None,
            info: Ident { dev: 1, ino: 3 },
            info_born: Some((5, 6)),
        };
        assert_eq!(
            Trashed::from_record("../../outside.txt", stamps).err(),
            Some(GuardError::NotAFile)
        );
        let ok = Trashed::from_record("a.txt.2", stamps).unwrap();
        assert_eq!(
            (ok.name(), ok.stamps(), ok.matched()),
            ("a.txt.2", stamps, true)
        );
    }

    #[test]
    fn trashinfo_values_are_read_back_strictly() {
        assert_eq!(
            unescape("/home/u/T%C3%A0i%20li%E1%BB%87u/a%20b%25.txt").as_deref(),
            Some("/home/u/Tài liệu/a b%.txt".as_bytes())
        );
        for bad in ["%", "%2", "%zz", "a%g1"] {
            assert_eq!(unescape(bad), None, "{bad}");
        }
        let at = CivilDateTime::new(2026, 1, 2, 3, 4, 5).unwrap();
        assert_eq!(parse_date(&deletion_date(at)), Some(at));
        for bad in [
            "2026-01-02 03:04:05",
            "2026-01-02T03:04",
            "2026-02-30T00:00:00",
            "2026-01-02T03:04:05Z",
            "+026-01-02T03:04:05",
        ] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
        let (path, date) =
            parse_info("[Trash Info]\nPath=/a%20b\nDeletionDate=2026-01-02T03:04:05\n");
        assert_eq!(
            (path.as_deref(), date),
            (Some(b"/a b".as_slice()), Some(at))
        );
    }

    #[test]
    fn birth_time_breaks_inode_reuse_ties() {
        let stamp = Stamp {
            ident: Ident { dev: 1, ino: 2 },
            born: Some((10, 0)),
        };
        assert!(same(stamp, stamp.ident, Some((10, 0))));
        assert!(same(stamp, stamp.ident, None));
        assert!(!same(stamp, stamp.ident, Some((11, 0))));
        assert!(!same(stamp, Ident { dev: 1, ino: 3 }, Some((10, 0))));
        assert_eq!(
            io_error(&io::Error::from_raw_os_error(28)),
            GuardError::NoSpace
        );
        assert_eq!(io_error(&io::Error::other("x")), GuardError::Io);
    }
}
