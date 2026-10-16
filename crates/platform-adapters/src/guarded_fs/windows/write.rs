//! Writes that never lose a version, on Windows (GW4-GW5, GF4-GF6, ADR-003 §7). New content is
//! written and flushed under a temp name first (`stage`); it is then put in place by renaming
//! the very handle that wrote it, never replacing anything. Windows has no atomic exchange, so a
//! replace moves the checked old version aside first and puts it back if the new one cannot go
//! in. This layer deletes only a file it created itself, through its own handle.
use super::{
    CREATE, DIR, GuardError, GuardedRoot, How, Ident, Kind, LOOK, MARKER, MOVE, Meta, handle_meta,
    nt, open_at, open_child_dir, open_entry, try_open_at, wide,
};
use cpfs_path_model::{Profile, ValidPath};
use std::{
    ffi::c_void,
    fmt,
    fs::File,
    io::{Read, Write, copy},
    mem::{offset_of, size_of},
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_CREATE, FILE_OPEN, FileRenameInformation, NtSetInformationFile,
    },
    Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_RENAME_INFO,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FileDispositionInfo, SetFileInformationByHandle,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

/// Ignored by scanning (ADR-008 §3); the journal resolves leftovers by name at startup.
const TEMP_PREFIX: &str = ".cpfs-tmp-";
const TEMP_HEX: usize = 32;

pub(super) fn temp_name() -> Result<String, GuardError> {
    let mut random = [0u8; TEMP_HEX / 2];
    getrandom::fill(&mut random).map_err(|_| GuardError::Io)?;
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{TEMP_PREFIX}{hex}"))
}

pub(super) fn is_temp_name(name: &str) -> bool {
    name.strip_prefix(TEMP_PREFIX).is_some_and(|hex| {
        hex.len() == TEMP_HEX
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Opening one of this layer's own files again: read, write and delete it.
const OWN: How = How {
    access: FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
    share: FILE_SHARE_READ | FILE_SHARE_DELETE,
    disposition: FILE_OPEN,
    options: CREATE.options,
};

/// Renames the entry `handle` is open on to `name` in `dir`, never replacing anything there
/// (`Exists`). The entry renamed is the one checked through the handle, whatever its name.
pub(super) fn rename_handle(
    handle: &OwnedHandle,
    dir: &OwnedHandle,
    name: &str,
) -> Result<(), GuardError> {
    let name16 = wide(name);
    let name_bytes = name16.len() * 2;
    let header = offset_of!(FILE_RENAME_INFO, FileName);
    let total = header + name_bytes;
    let length = u32::try_from(total).map_err(|_| GuardError::NameTooLong)?;
    let mut buffer = vec![0u64; total.div_ceil(8).max(size_of::<FILE_RENAME_INFO>() / 8 + 1)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the buffer is 8-byte aligned, zeroed and at least `total` bytes long, so the
    // header fields and the name after them are in bounds; `ReplaceIfExists` stays false.
    #[allow(unsafe_code, reason = "NT call (GW, D51)")]
    unsafe {
        (*info).RootDirectory = dir.as_raw_handle() as HANDLE;
        (*info).FileNameLength = u32::try_from(name_bytes).map_err(|_| GuardError::NameTooLong)?;
        ptr::copy_nonoverlapping(
            name16.as_ptr(),
            buffer.as_mut_ptr().cast::<u8>().add(header).cast::<u16>(),
            name16.len(),
        );
    }
    let mut io = IO_STATUS_BLOCK::default();
    // SAFETY: the buffer holds a complete FILE_RENAME_INFORMATION of `length` bytes; both
    // handles are open.
    #[allow(unsafe_code, reason = "NT call (GW, D51)")]
    let status = unsafe {
        NtSetInformationFile(
            handle.as_raw_handle() as HANDLE,
            &mut io,
            buffer.as_ptr().cast::<c_void>(),
            length,
            FileRenameInformation,
        )
    };
    if status < 0 {
        return Err(nt(status));
    }
    Ok(())
}

/// Removes the file `handle` is open on (it goes when the handle closes), only while it is
/// this layer's file `ours` and still the entry `name` in `dir`, inside the root: a file of
/// ours moved elsewhere by another program is left alone (GF6, security review of GW, L4).
fn delete_ours(
    dir: &OwnedHandle,
    handle: OwnedHandle,
    name: &str,
    ours: Ident,
) -> Result<(), GuardError> {
    let m = handle_meta(&handle)?;
    let here = try_open_at(dir, name, LOOK)?
        .map(|h| handle_meta(&h).map(|m| m.ident))
        .transpose()?;
    if m.kind != Kind::File || m.ident != ours || here != Some(ours) {
        return Err(GuardError::Raced);
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: `info` is a live local of exactly the size passed; the handle has DELETE access.
    #[allow(unsafe_code, reason = "Win32 call (GW, D51)")]
    let ok = unsafe {
        SetFileInformationByHandle(
            handle.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            ptr::from_ref(&info).cast::<c_void>(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(super::last_error());
    }
    drop(handle);
    Ok(())
}

/// Done, but `durable == false` when flushing after the change failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Placed {
    pub meta: Meta,
    pub durable: bool,
}

/// New content written and flushed under a temp name in its target directory, not in place
/// yet. Journal [`Staged::temp_name`] before committing.
#[must_use = "a staged temp file stays on disk until committed or discarded"]
pub struct Staged {
    dir: OwnedHandle,
    temp: String,
    leaf: String,
    ident: Ident,
    handle: OwnedHandle,
}

impl Staged {
    pub fn temp_name(&self) -> &str {
        &self.temp
    }
    pub fn ident(&self) -> Ident {
        self.ident
    }
}

impl fmt::Debug for Staged {
    /// The target name is a user file name and stays out of logs (PM13).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Staged({})", self.temp)
    }
}

/// An entry this layer moved aside and does not own: the previous version of a replaced
/// file, or whatever a racing process left. The caller checks it, then keeps it under a real
/// name. This layer never deletes it.
#[must_use = "a displaced version stays under a temp name until kept or rolled back"]
pub struct Displaced {
    pub(super) dir: OwnedHandle,
    pub(super) temp: String,
    pub(super) leaf: String,
    pub(super) held: Ident,
    /// The staged file now at the leaf, when this handle came from our own replace.
    ours: Option<Ident>,
    durable: bool,
}

impl Displaced {
    pub fn temp_name(&self) -> &str {
        &self.temp
    }
    pub fn held(&self) -> Ident {
        self.held
    }
    pub fn durable(&self) -> bool {
        self.durable
    }

    /// The held version, for checking against what the caller expected (ADR-003 §7 step 3).
    pub fn old(&self) -> Result<File, GuardError> {
        let handle = open_at(&self.dir, &self.temp, super::READ)?;
        let m = handle_meta(&handle)?;
        if m.kind != Kind::File {
            return Err(GuardError::NotAFile);
        }
        if m.ident != self.held {
            return Err(GuardError::Raced);
        }
        Ok(File::from(handle))
    }

    /// A handle to move the held entry, checked to still be it.
    pub(super) fn open_held(&self) -> Result<OwnedHandle, GuardError> {
        let handle = open_at(&self.dir, &self.temp, MOVE)?;
        if handle_meta(&handle)?.ident != self.held {
            return Err(GuardError::Raced);
        }
        Ok(handle)
    }
}

impl fmt::Debug for Displaced {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Displaced({})", self.temp)
    }
}

/// A failure that leaves something under a temp name: the caller still holds it.
#[derive(Debug)]
pub struct Held {
    pub error: GuardError,
    pub displaced: Displaced,
}

#[derive(Debug)]
pub enum Rollback {
    /// The old version is back in place and our staged content is gone.
    Done,
    /// The leaf changed meanwhile (a newer save, or a removal); it was left alone and the
    /// returned entry must be kept under a conflict name.
    Kept(Displaced),
}

#[derive(Debug)]
pub enum Failure {
    /// Nothing moved; the staged content is returned to retry or discard.
    NotDone(GuardError, Staged),
    /// Something not ours is under a temp name and must be kept.
    Held(Held),
    /// Our content is in place, but what it displaced was removed by another process.
    Vanished(GuardError),
}

/// A private working file this layer created in the root's top directory (GF9).
pub struct Scratch {
    dir: OwnedHandle,
    name: String,
    ident: Ident,
    file: File,
}

impl Scratch {
    /// Read, write and seek: the handle is the one this layer opened.
    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }
    pub fn temp_name(&self) -> &str {
        &self.name
    }
    pub fn ident(&self) -> Ident {
        self.ident
    }
}

impl fmt::Debug for Scratch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Scratch({})", self.name)
    }
}

/// Writes `source` to a fresh private temp file in `dir`, flushed.
fn stage_in(dir: OwnedHandle, leaf: &str, source: &mut dyn Read) -> Result<Staged, GuardError> {
    let temp = temp_name()?;
    let handle = open_at(&dir, &temp, CREATE)?;
    let ident = handle_meta(&handle)?.ident;
    let mut file = File::from(handle);
    let written =
        copy(source, &mut file).and_then(|_| file.flush()).is_ok() && file.sync_all().is_ok();
    let handle = OwnedHandle::from(file);
    if !written {
        // Our own partial file goes; if even that fails, its error is the one reported.
        return Err(delete_ours(&dir, handle, &temp, ident).map_or_else(|e| e, |()| GuardError::Io));
    }
    Ok(Staged {
        dir,
        temp,
        leaf: leaf.to_owned(),
        ident,
        handle,
    })
}

impl<P: Profile> GuardedRoot<P> {
    pub(super) fn write_marker(&self) -> Result<(), GuardError> {
        let top = self.top()?;
        let handle = open_at(&top, MARKER, CREATE)?;
        let mut file = File::from(handle);
        file.write_all(self.item.to_string().as_bytes())
            .map_err(|_| GuardError::Io)?;
        file.sync_all().map_err(|_| GuardError::Io)
    }

    pub fn create_dir(&self, path: &ValidPath<P>) -> Result<Placed, GuardError> {
        self.guard()?;
        let (dir, leaf) = self.walk(path)?;
        let created = open_at(
            &dir,
            leaf,
            How {
                disposition: FILE_CREATE,
                options: DIR.options,
                ..DIR
            },
        )?;
        Ok(Placed {
            meta: handle_meta(&created)?,
            durable: true,
        })
    }

    /// A new private working file in the root's top directory (GF9).
    pub fn scratch(&self) -> Result<Scratch, GuardError> {
        self.guard()?;
        let dir = self.top()?;
        let name = temp_name()?;
        let handle = open_at(&dir, &name, CREATE)?;
        let ident = handle_meta(&handle)?.ident;
        Ok(Scratch {
            dir,
            name,
            ident,
            file: File::from(handle),
        })
    }

    /// A working file an earlier process created, by the name and identity recorded for it
    /// (GF9). `None`, touching nothing, when that name no longer holds that very file.
    pub fn reopen_scratch(&self, name: &str, ident: Ident) -> Result<Option<Scratch>, GuardError> {
        self.guard()?;
        if !is_temp_name(name) {
            return Err(GuardError::NotAFile);
        }
        let dir = self.top()?;
        let Some(look) = try_open_at(&dir, name, LOOK)? else {
            return Ok(None);
        };
        let ours = |m: &Meta| m.kind == Kind::File && m.ident == ident;
        if !ours(&handle_meta(&look)?) {
            return Ok(None);
        }
        let Some(handle) = try_open_at(&dir, name, OWN)? else {
            return Ok(None);
        };
        // What is used is the file checked through this very handle.
        if !ours(&handle_meta(&handle)?) {
            return Ok(None);
        }
        Ok(Some(Scratch {
            dir,
            name: name.to_owned(),
            ident,
            file: File::from(handle),
        }))
    }

    /// Removes a working file, only while it is still this very file under its name (GF6);
    /// otherwise the handle comes back.
    pub fn drop_scratch(&self, scratch: Scratch) -> Result<(), (GuardError, Scratch)> {
        let Scratch {
            dir,
            name,
            ident,
            file,
        } = scratch;
        let handle = OwnedHandle::from(file);
        match handle.try_clone() {
            Ok(own) => match delete_ours(&dir, own, &name, ident) {
                Ok(()) => Ok(()),
                Err(e) => Err((
                    e,
                    Scratch {
                        dir,
                        name,
                        ident,
                        file: File::from(handle),
                    },
                )),
            },
            Err(_) => Err((
                GuardError::Io,
                Scratch {
                    dir,
                    name,
                    ident,
                    file: File::from(handle),
                },
            )),
        }
    }

    /// Writes `source` under a temp name next to `path`; nothing visible changes yet.
    pub fn stage(&self, path: &ValidPath<P>, source: &mut dyn Read) -> Result<Staged, GuardError> {
        self.guard()?;
        let (dir, leaf) = self.walk(path)?;
        stage_in(dir, leaf, source)
    }

    /// Removes staged content that will not be used. If the temp entry is no longer our
    /// file, it is handed back instead of deleted.
    pub fn discard(&self, staged: Staged) -> Result<(), Held> {
        let Staged {
            dir,
            temp,
            leaf,
            ident,
            handle,
        } = staged;
        match delete_ours(&dir, handle, &temp, ident) {
            Ok(()) => Ok(()),
            Err(error) => Err(Held {
                error,
                displaced: Displaced {
                    dir,
                    temp,
                    leaf,
                    held: ident,
                    ours: None,
                    durable: true,
                },
            }),
        }
    }

    /// Puts staged content at its path if nothing is there; an existing entry is never
    /// replaced.
    pub fn commit_new(&self, staged: Staged) -> Result<Placed, (GuardError, Staged)> {
        if let Err(e) = self.guard() {
            return Err((e, staged));
        }
        if let Err(e) = rename_handle(&staged.handle, &staged.dir, &staged.leaf) {
            return Err((e, staged));
        }
        let meta = match handle_meta(&staged.handle) {
            Ok(m) => m,
            Err(_) => return Err((GuardError::Raced, staged)),
        };
        Ok(Placed {
            meta,
            durable: true,
        })
    }

    /// Creates `path` with `source`; an existing entry is never overwritten (`Exists`).
    pub fn write_new(
        &self,
        path: &ValidPath<P>,
        source: &mut dyn Read,
    ) -> Result<Placed, GuardError> {
        let staged = self.stage(path, source)?;
        self.commit_new(staged)
            .map_err(|(error, staged)| match self.discard(staged) {
                Ok(()) => error,
                Err(held) => held.error,
            })
    }

    /// Puts staged content in place of the file at its path, which must still be `expect`
    /// (what the caller scanned). The old version is renamed aside first, through the handle
    /// that checked it, and comes back as [`Displaced`]; if the new content cannot go in, the
    /// old version is put back.
    pub fn commit_replace(&self, staged: Staged, expect: Ident) -> Result<Displaced, Failure> {
        if let Err(e) = self.guard() {
            return Err(Failure::NotDone(e, staged));
        }
        let old = match open_entry(&staged.dir, &staged.leaf, MOVE) {
            Ok(Some(h)) => h,
            Ok(None) => return Err(Failure::NotDone(GuardError::NotFound, staged)),
            Err(e) => return Err(Failure::NotDone(e, staged)),
        };
        match handle_meta(&old) {
            Ok(m) if m.kind != Kind::File => {
                return Err(Failure::NotDone(GuardError::NotAFile, staged));
            }
            Ok(m) if m.ident != expect => return Err(Failure::NotDone(GuardError::Raced, staged)),
            Ok(_) => {}
            Err(e) => return Err(Failure::NotDone(e, staged)),
        }
        let aside = match temp_name() {
            Ok(n) => n,
            Err(e) => return Err(Failure::NotDone(e, staged)),
        };
        if let Err(e) = rename_handle(&old, &staged.dir, &aside) {
            return Err(Failure::NotDone(e, staged));
        }
        if let Err(error) = rename_handle(&staged.handle, &staged.dir, &staged.leaf) {
            // Someone took the name in between: the old version goes back if it can.
            return match rename_handle(&old, &staged.dir, &staged.leaf) {
                Ok(()) => Err(Failure::NotDone(error, staged)),
                Err(_) => {
                    let Staged {
                        dir,
                        temp,
                        leaf,
                        ident,
                        handle,
                    } = staged;
                    // Our own staged copy goes; if even that fails, that failure is the one
                    // reported and the copy stays under a temp name sync ignores.
                    let error =
                        delete_ours(&dir, handle, &temp, ident).map_or_else(|e| e, |()| error);
                    Err(Failure::Held(Held {
                        error,
                        displaced: Displaced {
                            dir,
                            temp: aside,
                            leaf,
                            held: expect,
                            ours: None,
                            durable: true,
                        },
                    }))
                }
            };
        }
        let Staged {
            dir, leaf, ident, ..
        } = staged;
        Ok(Displaced {
            dir,
            temp: aside,
            leaf,
            held: expect,
            ours: Some(ident),
            durable: true,
        })
    }

    /// Undoes our replace when the old version was not what the caller expected. If the leaf
    /// is no longer our staged file (the user saved again, or removed it), the leaf is left
    /// alone and the old version is returned to be kept (ADR-003 §7 step 5).
    pub fn rollback(&self, d: Displaced) -> Result<Rollback, Held> {
        let held = |error, displaced| Held { error, displaced };
        if let Err(error) = self.guard() {
            return Err(held(error, d));
        }
        let Some(ours) = d.ours else {
            return Err(held(GuardError::Unsupported, d));
        };
        let current = match open_entry(&d.dir, &d.leaf, MOVE) {
            Ok(Some(h)) => h,
            Ok(None) => return Ok(Rollback::Kept(d)),
            Err(error) => return Err(held(error, d)),
        };
        match handle_meta(&current) {
            Ok(m) if m.ident == ours => {}
            Ok(_) => return Ok(Rollback::Kept(d)),
            Err(error) => return Err(held(error, d)),
        }
        let old = match d.open_held() {
            Ok(h) => h,
            Err(error) => return Err(held(error, d)),
        };
        // Ours goes aside, the old version back to the leaf, then ours is removed.
        let ours_aside = match temp_name() {
            Ok(n) => n,
            Err(error) => return Err(held(error, d)),
        };
        if let Err(error) = rename_handle(&current, &d.dir, &ours_aside) {
            return Err(held(error, d));
        }
        if let Err(error) = rename_handle(&old, &d.dir, &d.leaf) {
            // Ours goes back where it was if it can; the old version stays held either way.
            let back = rename_handle(&current, &d.dir, &d.leaf);
            return Err(held(back.err().unwrap_or(error), d));
        }
        // Our own content goes through the handle that moved it; if that fails it stays under a
        // temp name sync ignores (reported as a leftover).
        match delete_ours(&d.dir, current, &ours_aside, ours) {
            Ok(()) | Err(_) => Ok(Rollback::Done),
        }
    }

    /// Moves a held entry to `target` (a conflict or "old version" name), never replacing
    /// anything there. On failure the handle comes back to try another name.
    pub fn keep_as(&self, d: Displaced, target: &ValidPath<P>) -> Result<Placed, Held> {
        let held = |error, displaced| Held { error, displaced };
        if let Err(error) = self.guard() {
            return Err(held(error, d));
        }
        let (to_dir, to_leaf) = match self.walk(target) {
            Ok(found) => found,
            Err(error) => return Err(held(error, d)),
        };
        let handle = match d.open_held() {
            Ok(h) => h,
            Err(error) => return Err(held(error, d)),
        };
        let kept = match handle_meta(&handle) {
            Ok(m) => m,
            Err(error) => return Err(held(error, d)),
        };
        if let Err(error) = rename_handle(&handle, &to_dir, to_leaf) {
            return Err(held(error, d));
        }
        Ok(Placed {
            meta: kept,
            durable: true,
        })
    }

    /// Re-attaches a temp entry recorded in the intent journal before a crash (ADR-008 §3).
    pub fn reattach(&self, path: &ValidPath<P>, temp: &str) -> Result<Displaced, GuardError> {
        self.guard()?;
        if !is_temp_name(temp) {
            return Err(GuardError::NotAFile);
        }
        let (dir, leaf) = self.walk(path)?;
        let handle = try_open_at(&dir, temp, LOOK)?.ok_or(GuardError::NotFound)?;
        let m = handle_meta(&handle)?;
        if m.kind != Kind::File {
            return Err(GuardError::NotAFile);
        }
        Ok(Displaced {
            dir,
            temp: temp.to_owned(),
            leaf: leaf.to_owned(),
            held: m.ident,
            ours: None,
            durable: true,
        })
    }

    /// Renames inside the root without replacing an existing entry; never moves a directory
    /// into itself or moves another item's root.
    pub fn rename(&self, from: &ValidPath<P>, to: &ValidPath<P>) -> Result<Placed, GuardError> {
        self.guard()?;
        let from_names: Vec<String> = from
            .relative()
            .names()
            .map(|n| n.as_str().to_uppercase())
            .collect();
        let to_names: Vec<String> = to
            .relative()
            .names()
            .map(|n| n.as_str().to_uppercase())
            .collect();
        if to_names.len() > from_names.len() && to_names.starts_with(&from_names) {
            return Err(GuardError::IntoItself);
        }
        let (from_dir, from_leaf) = self.walk(from)?;
        let (to_dir, to_leaf) = self.walk(to)?;
        let moving = open_entry(&from_dir, from_leaf, MOVE)?.ok_or(GuardError::NotFound)?;
        let meta = handle_meta(&moving)?;
        if meta.kind == Kind::Dir {
            let sub = open_child_dir(&from_dir, from_leaf)?;
            // The directory checked must be the one about to move.
            if handle_meta(&sub)?.ident != meta.ident {
                return Err(GuardError::Raced);
            }
            if try_open_at(&sub, MARKER, LOOK)?.is_some() {
                return Err(GuardError::NestedRoot);
            }
        }
        rename_handle(&moving, &to_dir, to_leaf)?;
        Ok(Placed {
            meta,
            durable: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Wdk::Storage::FileSystem::{FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE};

    #[test]
    fn temp_names_are_recognised_exactly() {
        let name = temp_name().unwrap_or_default();
        assert!(is_temp_name(&name), "{name}");
        assert!(!is_temp_name(".cpfs-tmp-xyz"));
        assert!(!is_temp_name("a.txt"));
        // Unused options of `How` stay meaningful for directory creation.
        assert_ne!(FILE_DIRECTORY_FILE & DIR.options, 0);
        assert_eq!(FILE_NON_DIRECTORY_FILE & DIR.options, 0);
    }
}
