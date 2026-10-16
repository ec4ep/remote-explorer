//! Windows: every access walks from the root's directory handle with `NtCreateFile` opens
//! relative to the parent handle, never following a reparse point (junction, symlink, mount
//! point, cloud placeholder), so nothing checked can be swapped before it is used (GW1-GW6,
//! D51). Renames and deletes act on a handle that was checked, never on a name looked up again.
mod trash;
mod write;

pub use trash::{TRASH_DIR, TrashBin, Trashed};
pub use write::{Displaced, Failure, Held, Placed, Rollback, Scratch, Staged};

use super::{GuardError, Ident, Kind, Listing, MARKER, MAX_MARKER, Meta};
use cpfs_core_types::SyncItemId;
use cpfs_path_model::{Profile, ValidPath};
use std::{
    ffi::c_void,
    fs::{File, OpenOptions},
    io::Read,
    marker::PhantomData,
    mem::{offset_of, size_of},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
            FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, FileIdBothDirectoryInformation,
            NTCREATEFILE_CREATE_DISPOSITION, NTCREATEFILE_CREATE_OPTIONS, NtCreateFile,
            NtQueryDirectoryFile,
        },
    },
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_DIR_NOT_EMPTY, ERROR_DISK_FULL,
            ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE,
            ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION, ERROR_NO_MORE_FILES,
            ERROR_NOT_SAME_DEVICE, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION,
            ERROR_WRITE_PROTECT, GetLastError, HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE,
            RtlNtStatusToDosError, UNICODE_STRING,
        },
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
            FILE_GENERIC_WRITE, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
            FileAttributeTagInfo, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
            GetFileInformationByHandle, GetFileInformationByHandleEx,
            GetVolumeInformationByHandleW, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

/// A reparse point is a link (symlink, junction, mount point) when its tag has the
/// name-surrogate bit; other tags (cloud placeholders, dedup) are left alone too (`Other`).
const NAME_SURROGATE: u32 = 0x2000_0000;
/// 100 ns ticks from 1601-01-01 to 1970-01-01.
const UNIX_EPOCH_TICKS: i128 = 116_444_736_000_000_000;

/// A Win32 error code by meaning.
pub fn win32_error(code: u32) -> GuardError {
    win32(code)
}

pub(super) fn win32(code: u32) -> GuardError {
    match code {
        ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION => GuardError::Busy,
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => GuardError::NotFound,
        ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS | ERROR_DIR_NOT_EMPTY => GuardError::Exists,
        ERROR_ACCESS_DENIED | ERROR_WRITE_PROTECT => GuardError::Denied,
        ERROR_DISK_FULL => GuardError::NoSpace,
        ERROR_NOT_SAME_DEVICE => GuardError::MountBoundary,
        ERROR_FILENAME_EXCED_RANGE => GuardError::NameTooLong,
        ERROR_INVALID_NAME | ERROR_INVALID_PARAMETER => GuardError::Unsupported,
        // ERROR_DIRECTORY: a file where a directory was asked for.
        267 => GuardError::NotADirectory,
        _ => GuardError::Io,
    }
}

/// An NT status, by meaning: through its Win32 code, except the few that code loses.
pub(super) fn nt(status: NTSTATUS) -> GuardError {
    match status as u32 {
        // STATUS_NOT_A_DIRECTORY, STATUS_FILE_IS_A_DIRECTORY
        0xC000_0103 => GuardError::NotADirectory,
        0xC000_00BA => GuardError::NotAFile,
        // STATUS_DELETE_PENDING: someone is removing it right now.
        0xC000_0056 => GuardError::Raced,
        // SAFETY: a pure conversion of a status value; no memory is involved.
        #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
        _ => win32(unsafe { RtlNtStatusToDosError(status) }),
    }
}

pub(super) fn last_error() -> GuardError {
    // SAFETY: reads the calling thread's last-error value.
    #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
    win32(unsafe { GetLastError() })
}

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// How an entry is opened relative to a directory handle.
#[derive(Clone, Copy)]
pub(super) struct How {
    pub access: FILE_ACCESS_RIGHTS,
    pub share: FILE_SHARE_MODE,
    pub disposition: NTCREATEFILE_CREATE_DISPOSITION,
    pub options: NTCREATEFILE_CREATE_OPTIONS,
}

const SHARE_ALL: FILE_SHARE_MODE = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// The options every open carries: synchronous I/O (so `std::fs::File` works on the handle)
/// and the reparse point itself, never its target.
const BASE_OPTIONS: NTCREATEFILE_CREATE_OPTIONS =
    FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT;

/// A directory to walk, list, or name as the parent of a rename or create; read rights only,
/// so read-only directories can still be walked.
pub(super) const DIR: How = How {
    access: FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
    share: SHARE_ALL,
    disposition: FILE_OPEN,
    options: BASE_OPTIONS | FILE_DIRECTORY_FILE,
};
/// Attributes only: never blocks another program, never reads content.
pub(super) const LOOK: How = How {
    access: FILE_READ_ATTRIBUTES | SYNCHRONIZE,
    share: SHARE_ALL,
    disposition: FILE_OPEN,
    options: BASE_OPTIONS,
};
/// Reading a file while its owner may still write or rename it.
pub(super) const READ: How = How {
    access: FILE_GENERIC_READ,
    share: SHARE_ALL,
    disposition: FILE_OPEN,
    options: BASE_OPTIONS | FILE_NON_DIRECTORY_FILE,
};
/// An existing entry to move or remove: the handle the rename or delete then acts on.
pub(super) const MOVE: How = How {
    access: DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
    share: SHARE_ALL,
    disposition: FILE_OPEN,
    options: BASE_OPTIONS,
};
/// A new private file of this layer.
pub(super) const CREATE: How = How {
    access: FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
    share: FILE_SHARE_READ | FILE_SHARE_DELETE,
    disposition: FILE_CREATE,
    options: BASE_OPTIONS | FILE_NON_DIRECTORY_FILE,
};

/// `NtCreateFile` of the single component `name` relative to `dir`.
pub(super) fn open_at(dir: &OwnedHandle, name: &str, how: How) -> Result<OwnedHandle, GuardError> {
    let name16 = wide(name);
    let bytes = u16::try_from(name16.len() * 2).map_err(|_| GuardError::NameTooLong)?;
    let unicode = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name16.as_ptr().cast_mut(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir.as_raw_handle() as HANDLE,
        ObjectName: &unicode,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: ptr::null(),
        SecurityQualityOfService: ptr::null(),
    };
    let mut handle: HANDLE = ptr::null_mut();
    let mut io = IO_STATUS_BLOCK::default();
    // SAFETY: every pointer is to a live local (`name16` outlives the call through `unicode`),
    // `dir` is an open directory handle, and the returned handle is owned right after.
    #[allow(unsafe_code, reason = "NT call (GW, D51)")]
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            how.access,
            &attributes,
            &mut io,
            ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            how.share,
            how.disposition,
            how.options,
            ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(nt(status));
    }
    // SAFETY: a successful `NtCreateFile` returns a new handle that nothing else owns.
    #[allow(unsafe_code, reason = "NT call (GW, D51)")]
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// `open_at`, `None` if absent.
pub(super) fn try_open_at(
    dir: &OwnedHandle,
    name: &str,
    how: How,
) -> Result<Option<OwnedHandle>, GuardError> {
    match open_at(dir, name, how) {
        Ok(h) => Ok(Some(h)),
        Err(GuardError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

fn by_handle(handle: &OwnedHandle) -> Result<BY_HANDLE_FILE_INFORMATION, GuardError> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `info` is a properly sized, writable local; the handle is open.
    #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
    let ok = unsafe { GetFileInformationByHandle(handle.as_raw_handle() as HANDLE, &mut info) };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(info)
}

fn reparse_tag(handle: &OwnedHandle) -> Result<u32, GuardError> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: `info` is a writable local of exactly the size passed.
    #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle() as HANDLE,
            FileAttributeTagInfo,
            ptr::from_mut(&mut info).cast::<c_void>(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    Ok(info.ReparseTag)
}

fn kind_of(attributes: u32, tag: u32) -> Kind {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        if tag & NAME_SURROGATE != 0 {
            Kind::Symlink
        } else {
            Kind::Other
        }
    } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Kind::Dir
    } else {
        Kind::File
    }
}

fn mtime_ns(ticks: i128) -> i128 {
    (ticks - UNIX_EPOCH_TICKS) * 100
}

/// Metadata of an open handle.
pub(super) fn handle_meta(handle: &OwnedHandle) -> Result<Meta, GuardError> {
    let info = by_handle(handle)?;
    let tag = if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        reparse_tag(handle)?
    } else {
        0
    };
    let ticks = (i128::from(info.ftLastWriteTime.dwHighDateTime) << 32)
        | i128::from(info.ftLastWriteTime.dwLowDateTime);
    Ok(Meta {
        kind: kind_of(info.dwFileAttributes, tag),
        size: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
        mtime_ns: mtime_ns(ticks),
        ident: Ident {
            dev: u64::from(info.dwVolumeSerialNumber),
            ino: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        },
        mode: 0,
    })
}

/// The entry `dir` lists under `asked` (which matches a long or an 8.3 name), read by a
/// directory query on a fresh file object of `dir`: its long name and file id. The name a
/// handle was opened with cannot tell (it keeps the alias).
fn listed_as(dir: &OwnedHandle, asked: &str) -> Result<Option<(String, u64)>, GuardError> {
    let fresh = open_at(dir, "", DIR)?;
    let name16 = wide(asked);
    let bytes = u16::try_from(name16.len() * 2).map_err(|_| GuardError::NameTooLong)?;
    let unicode = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name16.as_ptr().cast_mut(),
    };
    let mut buffer = vec![0u64; 1024];
    let size = u32::try_from(buffer.len() * 8).map_err(|_| GuardError::Io)?;
    let mut io = IO_STATUS_BLOCK::default();
    // SAFETY: the buffer is writable, 8-byte aligned and `size` bytes long; `name16` outlives
    // the call through `unicode`; `fresh` is an open directory with list access.
    #[allow(unsafe_code, reason = "NT call (GW, D51)")]
    let status = unsafe {
        NtQueryDirectoryFile(
            fresh.as_raw_handle() as HANDLE,
            ptr::null_mut(),
            None,
            ptr::null(),
            &mut io,
            buffer.as_mut_ptr().cast::<c_void>(),
            size,
            FileIdBothDirectoryInformation,
            true,
            &unicode,
            true,
        )
    };
    // STATUS_NO_SUCH_FILE, STATUS_NO_MORE_FILES
    if matches!(status as u32, 0xC000_000F | 0x8000_0006) {
        return Ok(None);
    }
    if status < 0 {
        return Err(nt(status));
    }
    let mut listing = Listing::default();
    read_entries(bytemuck_bytes(&buffer), 0, &mut listing)?;
    Ok(listing
        .entries
        .into_iter()
        .next()
        .map(|(name, meta)| (name, meta.ident.ino)))
}

/// UTF-16 code units from their native-endian bytes.
fn utf16(raw: &[u8]) -> Vec<u16> {
    raw.as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_ne_bytes(*c))
        .collect()
}

fn bytemuck_bytes(words: &[u64]) -> &[u8] {
    // SAFETY: any `u64` slice is valid as bytes of 8 times its length; the borrow is kept.
    #[allow(unsafe_code, reason = "view of an aligned buffer as bytes (GW)")]
    unsafe {
        std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), words.len() * 8)
    }
}

/// A name with `~` may be an 8.3 alias of another entry (`ABCDEF~1.TXT` for
/// `abcdefghij.txt`): what was opened must be the entry `dir` lists under that very long name
/// (D51, security review of GW, M1).
pub(super) fn same_name(
    dir: &OwnedHandle,
    handle: &OwnedHandle,
    asked: &str,
) -> Result<bool, GuardError> {
    if !asked.contains('~') {
        return Ok(true);
    }
    let ino = handle_meta(handle)?.ident.ino;
    Ok(listed_as(dir, asked)?
        .is_some_and(|(long, id)| long.to_uppercase() == asked.to_uppercase() && id == ino))
}

/// Opens an existing entry by its own name: an 8.3 alias of something else counts as absent.
pub(super) fn open_entry(
    dir: &OwnedHandle,
    name: &str,
    how: How,
) -> Result<Option<OwnedHandle>, GuardError> {
    match try_open_at(dir, name, how)? {
        Some(h) if same_name(dir, &h, name)? => Ok(Some(h)),
        Some(_) | None => Ok(None),
    }
}

/// Metadata of `name` in `dir` without following it; `None` if absent.
pub(super) fn entry_meta(dir: &OwnedHandle, name: &str) -> Result<Option<Meta>, GuardError> {
    match open_entry(dir, name, LOOK)? {
        Some(h) => handle_meta(&h).map(Some),
        None => Ok(None),
    }
}

/// Opens a child directory; a link or anything not a directory is refused by kind.
pub(super) fn open_child_dir(dir: &OwnedHandle, name: &str) -> Result<OwnedHandle, GuardError> {
    let look = open_entry(dir, name, LOOK)?.ok_or(GuardError::NotFound)?;
    match handle_meta(&look)?.kind {
        Kind::Dir => {}
        Kind::Symlink => return Err(GuardError::Symlink),
        Kind::Other => return Err(GuardError::MountBoundary),
        Kind::File => return Err(GuardError::NotADirectory),
    }
    let opened = open_at(dir, name, DIR)?;
    // What is used is the entry checked through this very handle.
    let m = handle_meta(&opened)?;
    if m.kind != Kind::Dir || m.ident != handle_meta(&look)?.ident {
        return Err(GuardError::Raced);
    }
    Ok(opened)
}

/// The name of the file system holding `handle` (`NTFS`, `ReFS`, `exFAT`…).
fn file_system(handle: &OwnedHandle) -> Result<String, GuardError> {
    let mut name = [0u16; 64];
    // SAFETY: `name` is a writable local of the length passed; the other out pointers are null.
    #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle.as_raw_handle() as HANDLE,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let end = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    String::from_utf16(name.get(..end).unwrap_or(&[])).map_err(|_| GuardError::Io)
}

/// Opens a directory path (the root itself) without following a final reparse point.
fn open_dir_path(path: &Path) -> Result<OwnedHandle, GuardError> {
    let file = OpenOptions::new()
        .access_mode(DIR.access)
        .share_mode(DIR.share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| e.raw_os_error().map_or(GuardError::Io, |c| win32(c as u32)))?;
    Ok(OwnedHandle::from(file))
}

/// An allowlisted, marked root of one sync item, for target profile `P`.
pub struct GuardedRoot<P: Profile> {
    handle: OwnedHandle,
    path: PathBuf,
    ident: Ident,
    item: SyncItemId,
    profile: PhantomData<P>,
}

impl<P: Profile> GuardedRoot<P> {
    /// Opens a root that is in the allowlist (both sides canonical) and carries this item's
    /// marker.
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
        let handle = open_dir_path(&canonical).map_err(|e| match e {
            GuardError::NotFound | GuardError::NotADirectory => GuardError::RootMissing,
            other => other,
        })?;
        let m = handle_meta(&handle)?;
        match m.kind {
            Kind::Dir => {}
            Kind::Symlink | Kind::Other => return Err(GuardError::Symlink),
            Kind::File => return Err(GuardError::RootMissing),
        }
        // File ids are stable and unique only on NTFS (not FAT/exFAT, not always ReFS).
        if file_system(&handle)? != "NTFS" {
            return Err(GuardError::Unsupported);
        }
        Ok(Self {
            handle,
            path: canonical,
            ident: m.ident,
            item,
            profile: PhantomData,
        })
    }

    fn check_marker(&self) -> Result<(), GuardError> {
        let handle = open_at(&self.handle, MARKER, READ).map_err(|e| match e {
            GuardError::NotFound => GuardError::MarkerMissing,
            other => other,
        })?;
        if handle_meta(&handle)?.kind != Kind::File {
            return Err(GuardError::MarkerMismatch);
        }
        let mut text = String::new();
        File::from(handle)
            .take(MAX_MARKER)
            .read_to_string(&mut text)
            .map_err(|_| GuardError::MarkerMismatch)?;
        if text.trim() == self.item.to_string() {
            Ok(())
        } else {
            Err(GuardError::MarkerMismatch)
        }
    }

    /// GW2: the root path still names the directory opened, and still carries the marker.
    fn guard(&self) -> Result<(), GuardError> {
        let now = open_dir_path(&self.path).map_err(|e| match e {
            GuardError::NotFound => GuardError::RootChanged,
            other => other,
        })?;
        if handle_meta(&now)?.ident != self.ident {
            return Err(GuardError::RootChanged);
        }
        self.check_marker()
    }

    /// A new file object of the root directory itself (its own listing cursor).
    fn top(&self) -> Result<OwnedHandle, GuardError> {
        open_at(&self.handle, "", DIR)
    }

    /// GW3: the parent directory of `path`, reached component by component, never through a
    /// reparse point, never onto another volume, never into another item's root.
    fn walk<'p>(&self, path: &'p ValidPath<P>) -> Result<(OwnedHandle, &'p str), GuardError> {
        let names: Vec<&str> = path.relative().names().map(|n| n.as_str()).collect();
        let (leaf, dirs) = names.split_last().ok_or(GuardError::NotFound)?;
        let mut dir = self.top()?;
        for name in dirs {
            dir = self.enter(&dir, name)?;
        }
        Ok((dir, leaf))
    }

    /// One step down, with the volume and nested-root checks.
    fn enter(&self, dir: &OwnedHandle, name: &str) -> Result<OwnedHandle, GuardError> {
        let next = open_child_dir(dir, name)?;
        if handle_meta(&next)?.ident.dev != self.ident.dev {
            return Err(GuardError::MountBoundary);
        }
        if try_open_at(&next, MARKER, LOOK)?.is_some() {
            return Err(GuardError::NestedRoot);
        }
        Ok(next)
    }

    /// Metadata without following a final link; `None` if absent.
    pub fn stat(&self, path: &ValidPath<P>) -> Result<Option<Meta>, GuardError> {
        let (dir, leaf) = self.walk(path)?;
        entry_meta(&dir, leaf)
    }

    /// Opens a regular file for reading, sharing it fully with its owner; links and
    /// directories are refused.
    pub fn open_read(&self, path: &ValidPath<P>) -> Result<File, GuardError> {
        let (dir, leaf) = self.walk(path)?;
        let handle = open_entry(&dir, leaf, READ)?.ok_or(GuardError::NotFound)?;
        if handle_meta(&handle)?.kind != Kind::File {
            return Err(GuardError::NotAFile);
        }
        Ok(File::from(handle))
    }

    /// Entries of the root (`None`) or of a directory under it, by name. Nothing is followed:
    /// a link is listed as one (GW3, GF7).
    pub fn list(&self, dir: Option<&ValidPath<P>>) -> Result<Listing, GuardError> {
        self.list_up_to(dir, usize::MAX).map(|(listing, _)| listing)
    }

    /// `list`, reading no further than about `max` entries: a huge directory is cut short, and
    /// `true` says entries were left unread. The entries kept are the first the directory gives,
    /// by name.
    pub fn list_up_to(
        &self,
        dir: Option<&ValidPath<P>>,
        max: usize,
    ) -> Result<(Listing, bool), GuardError> {
        let handle = match dir {
            None => self.top()?,
            Some(path) => {
                let (parent, leaf) = self.walk(path)?;
                self.enter(&parent, leaf)?
            }
        };
        list_handle_up_to(&handle, max)
    }

    pub fn item(&self) -> SyncItemId {
        self.item
    }
}

/// The entries of an open directory, by name, `.` and `..` left out.
pub(super) fn list_handle(handle: &OwnedHandle) -> Result<Listing, GuardError> {
    list_handle_up_to(handle, usize::MAX).map(|(listing, _)| listing)
}

/// `list_handle` that stops reading once it holds `max` entries; `true`: some were left unread.
fn list_handle_up_to(handle: &OwnedHandle, max: usize) -> Result<(Listing, bool), GuardError> {
    let dev = handle_meta(handle)?.ident.dev;
    let mut listing = Listing::default();
    let mut buffer = vec![0u64; 8192];
    let size = u32::try_from(buffer.len() * 8).map_err(|_| GuardError::Io)?;
    let mut class = FileIdBothDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is writable, 8-byte aligned and `size` bytes long; the handle is
        // an open directory with list access.
        #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle() as HANDLE,
                class,
                buffer.as_mut_ptr().cast::<c_void>(),
                size,
            )
        };
        if ok == 0 {
            // SAFETY: reads the calling thread's last-error value.
            #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
            let code = unsafe { GetLastError() };
            if code == ERROR_NO_MORE_FILES {
                break;
            }
            return Err(win32(code));
        }
        class = FileIdBothDirectoryInfo;
        read_entries(bytemuck_bytes(&buffer), dev, &mut listing)?;
        if listing.entries.len() > max {
            listing.entries.truncate(max);
            listing.entries.sort_by(|a, b| a.0.cmp(&b.0));
            return Ok((listing, true));
        }
    }
    listing.entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((listing, false))
}

fn read_u32(bytes: &[u8], at: usize) -> Result<u32, GuardError> {
    bytes
        .get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_ne_bytes)
        .ok_or(GuardError::Io)
}

fn read_i64(bytes: &[u8], at: usize) -> Result<i64, GuardError> {
    bytes
        .get(at..at + 8)
        .and_then(|b| b.try_into().ok())
        .map(i64::from_ne_bytes)
        .ok_or(GuardError::Io)
}

/// The `FILE_ID_BOTH_DIR_INFO` records of one buffer, read field by field (no casts).
fn read_entries(bytes: &[u8], dev: u64, listing: &mut Listing) -> Result<(), GuardError> {
    let mut at = 0usize;
    loop {
        let next = read_u32(
            bytes,
            at + offset_of!(FILE_ID_BOTH_DIR_INFO, NextEntryOffset),
        )?;
        let attributes = read_u32(
            bytes,
            at + offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes),
        )?;
        // For a reparse point the EA size field holds its tag.
        let tag = read_u32(bytes, at + offset_of!(FILE_ID_BOTH_DIR_INFO, EaSize))?;
        let size = read_i64(bytes, at + offset_of!(FILE_ID_BOTH_DIR_INFO, EndOfFile))?;
        let written = read_i64(bytes, at + offset_of!(FILE_ID_BOTH_DIR_INFO, LastWriteTime))?;
        let id = read_i64(bytes, at + offset_of!(FILE_ID_BOTH_DIR_INFO, FileId))?;
        let length = read_u32(
            bytes,
            at + offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength),
        )? as usize;
        let start = at + offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        let raw = bytes.get(start..start + length).ok_or(GuardError::Io)?;
        let units = utf16(raw);
        match String::from_utf16(&units) {
            Ok(name) if name == "." || name == ".." => {}
            Ok(name) => listing.entries.push((
                name,
                Meta {
                    kind: kind_of(attributes, tag),
                    size: u64::try_from(size).unwrap_or(0),
                    mtime_ns: mtime_ns(i128::from(written)),
                    ident: Ident {
                        dev,
                        ino: id as u64,
                    },
                    mode: 0,
                },
            )),
            Err(_) => listing.not_utf8 += 1,
        }
        if next == 0 {
            return Ok(());
        }
        at += next as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_map_by_meaning() {
        assert_eq!(win32(ERROR_SHARING_VIOLATION), GuardError::Busy);
        assert_eq!(win32(ERROR_LOCK_VIOLATION), GuardError::Busy);
        assert_eq!(win32(ERROR_FILE_NOT_FOUND), GuardError::NotFound);
        assert_eq!(win32(ERROR_ALREADY_EXISTS), GuardError::Exists);
        assert_eq!(win32(ERROR_ACCESS_DENIED), GuardError::Denied);
        assert_eq!(win32(267), GuardError::NotADirectory);
        // STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_NAME_COLLISION, STATUS_SHARING_VIOLATION
        assert_eq!(nt(0xC000_0034_u32 as i32), GuardError::NotFound);
        assert_eq!(nt(0xC000_0035_u32 as i32), GuardError::Exists);
        assert_eq!(nt(0xC000_0043_u32 as i32), GuardError::Busy);
        assert_eq!(nt(0xC000_00BA_u32 as i32), GuardError::NotAFile);
    }

    #[test]
    fn links_and_placeholders_are_not_content() {
        assert_eq!(kind_of(FILE_ATTRIBUTE_DIRECTORY, 0), Kind::Dir);
        assert_eq!(kind_of(0, 0), Kind::File);
        // IO_REPARSE_TAG_MOUNT_POINT (junction), IO_REPARSE_TAG_SYMLINK
        for tag in [0xA000_0003, 0xA000_000C] {
            assert_eq!(
                kind_of(FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY, tag),
                Kind::Symlink
            );
        }
        // IO_REPARSE_TAG_CLOUD_6 (OneDrive placeholder)
        assert_eq!(
            kind_of(FILE_ATTRIBUTE_REPARSE_POINT, 0x9000_601A),
            Kind::Other
        );
        assert_eq!(mtime_ns(UNIX_EPOCH_TICKS + 10), 1000);
    }
}
