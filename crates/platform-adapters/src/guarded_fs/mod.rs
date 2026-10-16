//! The bounded path layer (CLAUDE.md, I6, SPEC-platform-adapters GF1-GF6). Every access starts
//! from the root's file descriptor and walks one component at a time without following
//! symlinks, so nothing checked can be swapped before it is used. The layer only ever removes
//! an inode it created itself; anything else it moves is handed back to the caller to keep.
mod trash;
mod write;

use cpfs_core_types::{Classify, ErrorClass, SyncItemId};
use cpfs_path_model::{Profile, ValidPath};
use rustix::{
    fs::{
        AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, StatxFlags, fstat, openat, statat, statx,
    },
    io::Errno,
};
use std::{
    fmt,
    fs::File,
    io::Read,
    marker::PhantomData,
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
};
pub use trash::{Restored, TrashBin, TrashStamps, Trashed};
pub use write::{Displaced, Failure, Held, Placed, Rollback, Scratch, Staged};

/// Ownership evidence: a regular file holding the item's id (GF1).
pub const MARKER: &str = ".cpfs-root";
const MAX_MARKER: u64 = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardError {
    NotAllowed,
    RootMissing,
    MarkerMissing,
    MarkerMismatch,
    RootChanged,
    /// The trash directory is no longer the one opened.
    TrashChanged,
    /// A directory on the path is the root of another item.
    NestedRoot,
    Symlink,
    MountBoundary,
    /// Permission denied or read-only file system: retrying will not help.
    Denied,
    NotADirectory,
    Exists,
    NotFound,
    NotAFile,
    /// A directory cannot move into itself.
    IntoItself,
    /// The file system refuses this name length (e.g. eCryptfs, NAME_MAX 143).
    NameTooLong,
    /// Disk, quota or directory link count is full: the user has to make room.
    NoSpace,
    /// Another process changed an entry between the check and the operation.
    Raced,
    Unsupported,
    Io,
}

impl Classify for GuardError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::NotAllowed
            | Self::RootMissing
            | Self::MarkerMissing
            | Self::MarkerMismatch
            | Self::RootChanged
            | Self::TrashChanged
            | Self::NestedRoot
            | Self::Symlink
            | Self::MountBoundary
            | Self::Denied
            | Self::NoSpace => ErrorClass::NeedsUser,
            Self::NotADirectory
            | Self::Exists
            | Self::NotFound
            | Self::NotAFile
            | Self::IntoItself
            | Self::NameTooLong => ErrorClass::Rejected,
            Self::Raced | Self::Io => ErrorClass::Retryable,
            Self::Unsupported => ErrorClass::Invariant,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::NotAllowed => "fs.not_allowed",
            Self::RootMissing => "fs.root_missing",
            Self::MarkerMissing => "fs.marker_missing",
            Self::MarkerMismatch => "fs.marker_mismatch",
            Self::RootChanged => "fs.root_changed",
            Self::TrashChanged => "fs.trash_changed",
            Self::NestedRoot => "fs.nested_root",
            Self::Symlink => "fs.symlink",
            Self::MountBoundary => "fs.mount_boundary",
            Self::Denied => "fs.denied",
            Self::NotADirectory => "fs.not_a_directory",
            Self::Exists => "fs.exists",
            Self::NotFound => "fs.not_found",
            Self::NotAFile => "fs.not_a_file",
            Self::IntoItself => "fs.into_itself",
            Self::NameTooLong => "fs.name_too_long",
            Self::NoSpace => "fs.no_space",
            Self::Raced => "fs.raced",
            Self::Unsupported => "fs.unsupported",
            Self::Io => "fs.io",
        }
    }
}

impl fmt::Display for GuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for GuardError {}

/// `ELOOP` from `O_NOFOLLOW` means a symlink; the rest maps by meaning, never by text.
/// Only errors that can clear by themselves are `Io` (retryable).
fn errno(error: Errno) -> GuardError {
    match error {
        // rename(2): a mount point is "busy"; it never clears by retrying.
        Errno::BUSY => GuardError::MountBoundary,
        Errno::NAMETOOLONG => GuardError::NameTooLong,
        Errno::NOSPC | Errno::DQUOT | Errno::MLINK => GuardError::NoSpace,
        Errno::LOOP => GuardError::Symlink,
        Errno::NOTDIR => GuardError::NotADirectory,
        Errno::NOENT => GuardError::NotFound,
        Errno::EXIST | Errno::NOTEMPTY => GuardError::Exists,
        Errno::ACCESS | Errno::PERM | Errno::ROFS => GuardError::Denied,
        Errno::XDEV => GuardError::MountBoundary,
        Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP => GuardError::Unsupported,
        _ => GuardError::Io,
    }
}

/// Inode identity of a directory entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ident {
    pub dev: u64,
    pub ino: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

/// What change detection compares with `!=` (ADR-003 §10).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Meta {
    pub kind: Kind,
    pub size: u64,
    pub mtime_ns: i128,
    pub ident: Ident,
    /// Permission bits (`0o7777`).
    pub mode: u32,
}

fn meta(stat: &Stat) -> Meta {
    let kind = match FileType::from_raw_mode(stat.st_mode) {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Dir,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Other,
    };
    Meta {
        kind,
        size: u64::try_from(stat.st_size).unwrap_or(0),
        mtime_ns: i128::from(stat.st_mtime) * 1_000_000_000 + i128::from(stat.st_mtime_nsec),
        ident: Ident {
            dev: stat.st_dev,
            ino: stat.st_ino,
        },
        mode: stat.st_mode & 0o7777,
    }
}

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
/// `NONBLOCK`: a FIFO or device in place of a file must never hang the agent.
const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY);

/// Mount ID of an open file (`statx`, Linux 5.8+): catches bind mounts on the same device,
/// which `st_dev` alone misses (ADR-003 §10).
fn mount_id(fd: impl AsFd) -> Result<u64, GuardError> {
    let st = statx(fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).map_err(errno)?;
    if st.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(GuardError::Unsupported);
    }
    Ok(st.stx_mnt_id)
}

/// Metadata of `name` in `dir` without following it; `None` if absent.
fn entry_meta(dir: impl AsFd, name: &str) -> Result<Option<Meta>, GuardError> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(meta(&st))),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(errno(e)),
    }
}

/// Opens a child directory; with `O_DIRECTORY` Linux reports a symlink as `ENOTDIR`, so the
/// entry is looked at to say which it was.
fn open_child_dir(dir: &OwnedFd, name: &str) -> Result<OwnedFd, GuardError> {
    match openat(dir, name, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(fd),
        Err(Errno::NOTDIR) => match entry_meta(dir, name)?.map(|m| m.kind) {
            Some(Kind::Symlink) => Err(GuardError::Symlink),
            _ => Err(GuardError::NotADirectory),
        },
        Err(e) => Err(errno(e)),
    }
}

/// An allowlisted, marked root of one sync item, for target profile `P`.
pub struct GuardedRoot<P: Profile> {
    fd: OwnedFd,
    path: PathBuf,
    ident: Ident,
    mount: u64,
    item: SyncItemId,
    profile: PhantomData<P>,
}

impl<P: Profile> GuardedRoot<P> {
    /// Opens a root that is in the allowlist (after `realpath` of both sides) and carries
    /// this item's marker.
    pub fn open(path: &Path, allowlist: &[PathBuf], item: SyncItemId) -> Result<Self, GuardError> {
        let root = Self::open_dir(path, allowlist, item)?;
        root.check_marker()?;
        Ok(root)
    }

    /// Writes the marker into an allowlisted directory that has none yet; a user action.
    pub fn init(path: &Path, allowlist: &[PathBuf], item: SyncItemId) -> Result<Self, GuardError> {
        let root = Self::open_dir(path, allowlist, item)?;
        root.write_marker()?;
        root.check_marker()?;
        Ok(root)
    }

    fn open_dir(path: &Path, allowlist: &[PathBuf], item: SyncItemId) -> Result<Self, GuardError> {
        let canonical = std::fs::canonicalize(path).map_err(|_| GuardError::RootMissing)?;
        let allowed = allowlist
            .iter()
            .filter_map(|a| std::fs::canonicalize(a).ok())
            .any(|a| a == canonical);
        if !allowed {
            return Err(GuardError::NotAllowed);
        }
        let fd = openat(CWD, &canonical, DIR_FLAGS, Mode::empty()).map_err(|e| match errno(e) {
            GuardError::NotFound | GuardError::NotADirectory => GuardError::RootMissing,
            other => other,
        })?;
        let ident = meta(&fstat(&fd).map_err(errno)?).ident;
        let mount = mount_id(&fd)?;
        Ok(Self {
            fd,
            path: canonical,
            ident,
            mount,
            item,
            profile: PhantomData,
        })
    }

    fn check_marker(&self) -> Result<(), GuardError> {
        let fd =
            openat(&self.fd, MARKER, READ_FLAGS, Mode::empty()).map_err(|e| match errno(e) {
                GuardError::NotFound => GuardError::MarkerMissing,
                other => other,
            })?;
        if meta(&fstat(&fd).map_err(errno)?).kind != Kind::File {
            return Err(GuardError::MarkerMismatch);
        }
        let mut text = String::new();
        File::from(fd)
            .take(MAX_MARKER)
            .read_to_string(&mut text)
            .map_err(|_| GuardError::MarkerMismatch)?;
        if text.trim() == self.item.to_string() {
            Ok(())
        } else {
            Err(GuardError::MarkerMismatch)
        }
    }

    /// GF2: the root path still names the directory we opened, and still carries the marker.
    fn guard(&self) -> Result<(), GuardError> {
        let now =
            statat(CWD, &self.path, AtFlags::SYMLINK_NOFOLLOW).map_err(|e| match errno(e) {
                GuardError::NotFound => GuardError::RootChanged,
                other => other,
            })?;
        if meta(&now).ident != self.ident {
            return Err(GuardError::RootChanged);
        }
        self.check_marker()
    }

    /// GF3: the parent directory of `path`, reached component by component, never leaving
    /// the root's mount and never entering another item's root.
    fn walk<'p>(&self, path: &'p ValidPath<P>) -> Result<(OwnedFd, &'p str), GuardError> {
        let names: Vec<&str> = path.relative().names().map(|n| n.as_str()).collect();
        let (leaf, dirs) = names.split_last().ok_or(GuardError::NotFound)?;
        let mut dir = openat(&self.fd, ".", DIR_FLAGS, Mode::empty()).map_err(errno)?;
        for name in dirs {
            let next = open_child_dir(&dir, name)?;
            if meta(&fstat(&next).map_err(errno)?).ident.dev != self.ident.dev
                || mount_id(&next)? != self.mount
            {
                return Err(GuardError::MountBoundary);
            }
            if entry_meta(&next, MARKER)?.is_some() {
                return Err(GuardError::NestedRoot);
            }
            dir = next;
        }
        Ok((dir, leaf))
    }

    /// Metadata without following a final symlink; `None` if absent.
    pub fn stat(&self, path: &ValidPath<P>) -> Result<Option<Meta>, GuardError> {
        let (dir, leaf) = self.walk(path)?;
        entry_meta(&dir, leaf)
    }

    /// Opens a regular file for reading; symlinks, FIFOs and devices are refused.
    pub fn open_read(&self, path: &ValidPath<P>) -> Result<File, GuardError> {
        let (dir, leaf) = self.walk(path)?;
        let fd = openat(&dir, leaf, READ_FLAGS, Mode::empty()).map_err(errno)?;
        if meta(&fstat(&fd).map_err(errno)?).kind != Kind::File {
            return Err(GuardError::NotAFile);
        }
        Ok(File::from(fd))
    }

    /// Entries of the root (`None`) or of a directory under it, by name; `.` and `..` left out.
    /// Nothing is followed: a symlink is listed as one. The directory itself is reached like any
    /// other path, so another mount or a nested root below is refused (GF3, GF7).
    pub fn list(&self, dir: Option<&ValidPath<P>>) -> Result<Listing, GuardError> {
        let fd = match dir {
            None => openat(&self.fd, ".", DIR_FLAGS, Mode::empty()).map_err(errno)?,
            Some(path) => {
                let (parent, leaf) = self.walk(path)?;
                let fd = open_child_dir(&parent, leaf)?;
                if meta(&fstat(&fd).map_err(errno)?).ident.dev != self.ident.dev
                    || mount_id(&fd)? != self.mount
                {
                    return Err(GuardError::MountBoundary);
                }
                if entry_meta(&fd, MARKER)?.is_some() {
                    return Err(GuardError::NestedRoot);
                }
                fd
            }
        };
        let mut listing = Listing::default();
        for entry in Dir::read_from(&fd).map_err(errno)? {
            let entry = entry.map_err(errno)?;
            let raw = entry.file_name().to_bytes();
            if raw == b"." || raw == b".." {
                continue;
            }
            match std::str::from_utf8(raw) {
                // Gone between the read and the stat: as if it was never there.
                Ok(name) => {
                    if let Some(m) = entry_meta(&fd, name)? {
                        listing.entries.push((name.to_owned(), m));
                    }
                }
                Err(_) => listing.not_utf8 += 1,
            }
        }
        listing.entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(listing)
    }

    pub fn item(&self) -> SyncItemId {
        self.item
    }
}

/// One directory's entries (GF7).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub entries: Vec<(String, Meta)>,
    /// Names that are not UTF-8: never synced, only counted so the user can be told.
    pub not_utf8: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn errors_have_stable_unique_codes_and_safe_classes() {
        use GuardError::*;
        let all = [
            NotAllowed,
            RootMissing,
            MarkerMissing,
            MarkerMismatch,
            RootChanged,
            TrashChanged,
            NestedRoot,
            Symlink,
            MountBoundary,
            Denied,
            NotADirectory,
            Exists,
            NotFound,
            NotAFile,
            IntoItself,
            NameTooLong,
            NoSpace,
            Raced,
            Unsupported,
            Io,
        ];
        let codes: BTreeSet<_> = all.iter().map(|e| e.code()).collect();
        assert_eq!(codes.len(), all.len());
        for e in all {
            assert!(e.code().starts_with("fs.") && e.to_string() == e.code());
        }
        for refusal in [
            NotAllowed,
            RootMissing,
            MarkerMissing,
            MarkerMismatch,
            RootChanged,
            TrashChanged,
            NestedRoot,
            Symlink,
            MountBoundary,
            Denied,
            NoSpace,
        ] {
            assert_eq!(refusal.class(), ErrorClass::NeedsUser, "{refusal:?}");
        }
        assert_eq!(Io.class(), ErrorClass::Retryable);
        assert_eq!(Raced.class(), ErrorClass::Retryable);
        assert_eq!(Exists.class(), ErrorClass::Rejected);
        assert_eq!(IntoItself.class(), ErrorClass::Rejected);
        assert_eq!(Unsupported.class(), ErrorClass::Invariant);
    }

    #[test]
    fn errno_maps_by_meaning() {
        assert_eq!(errno(Errno::LOOP), GuardError::Symlink);
        assert_eq!(errno(Errno::NOTDIR), GuardError::NotADirectory);
        assert_eq!(errno(Errno::NOENT), GuardError::NotFound);
        assert_eq!(errno(Errno::EXIST), GuardError::Exists);
        assert_eq!(errno(Errno::NOTEMPTY), GuardError::Exists);
        for denied in [Errno::ACCESS, Errno::PERM, Errno::ROFS] {
            assert_eq!(errno(denied), GuardError::Denied);
        }
        assert_eq!(errno(Errno::XDEV), GuardError::MountBoundary);
        assert_eq!(errno(Errno::BUSY), GuardError::MountBoundary);
        assert_eq!(errno(Errno::NAMETOOLONG), GuardError::NameTooLong);
        for full in [Errno::NOSPC, Errno::DQUOT, Errno::MLINK] {
            assert_eq!(errno(full), GuardError::NoSpace);
        }
        assert_eq!(GuardError::NameTooLong.class(), ErrorClass::Rejected);
        for unsupported in [Errno::INVAL, Errno::NOSYS, Errno::OPNOTSUPP] {
            assert_eq!(errno(unsupported), GuardError::Unsupported);
        }
        assert_eq!(errno(Errno::IO), GuardError::Io);
    }
}
