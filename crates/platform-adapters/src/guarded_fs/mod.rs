//! The bounded path layer (CLAUDE.md, I6, SPEC-platform-adapters GF1-GF9, GW1-GW6). Every
//! access starts from the root's handle and walks one component at a time without following
//! links, so nothing checked can be swapped before it is used. The layer only ever removes an
//! entry it created itself; anything else it moves is handed back to the caller to keep.
//! Linux and Android walk with `*at` syscalls (`unix`), Windows with `NtCreateFile` relative to a
//! directory handle (`windows`); both offer the same API.
#[cfg(any(target_os = "linux", target_os = "android"))]
mod unix;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use unix::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

use cpfs_core_types::{Classify, ErrorClass};
use std::fmt;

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
    /// Another program holds the file open without sharing it (Windows sharing violation):
    /// sync waits for a later round, never forces (D51).
    Busy,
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
            Self::Raced | Self::Busy | Self::Io => ErrorClass::Retryable,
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
            Self::Busy => "fs.busy",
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

/// One directory's entries (GF7).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub entries: Vec<(String, Meta)>,
    /// Names that are not UTF-8: never synced, only counted so the user can be told.
    pub not_utf8: usize,
}
