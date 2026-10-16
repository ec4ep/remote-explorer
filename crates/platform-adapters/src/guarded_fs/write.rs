//! Writes that never lose a version (GF4-GF6, ADR-003 §7). New content is fully written and
//! fsynced under a temp name first (`stage`), so the name can be journaled before anything
//! moves (ADR-008 §3); it is then put in place with `renameat2` flags only. This layer deletes
//! only an inode it staged itself; anything else it moves is handed back as [`Displaced`],
//! and every failure returns the handle, so nothing is ever left behind unknown.
use super::{
    GuardError, GuardedRoot, Ident, Kind, MARKER, Meta, READ_FLAGS, entry_meta, errno, meta,
    open_child_dir,
};
use cpfs_path_model::{Profile, ValidPath};
use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, fchmod, fstat, fsync, mkdirat, openat, renameat_with,
    unlinkat,
};
use rustix::io::Errno;
use std::{
    fmt,
    fs::File,
    io::{Read, Write, copy},
    os::fd::OwnedFd,
};

/// Ignored by scanning (ADR-008 §3); the journal resolves leftovers by name at startup.
const TEMP_PREFIX: &str = ".cpfs-tmp-";
const TEMP_HEX: usize = 32;
const FALLBACK_UMASK: u32 = 0o022;

fn temp_name() -> Result<String, GuardError> {
    let mut random = [0u8; TEMP_HEX / 2];
    getrandom::fill(&mut random).map_err(|_| GuardError::Io)?;
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{TEMP_PREFIX}{hex}"))
}

fn is_temp_name(name: &str) -> bool {
    name.strip_prefix(TEMP_PREFIX).is_some_and(|hex| {
        hex.len() == TEMP_HEX
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The process umask, read from `/proc/self/status` (Linux 4.7+) without changing it.
fn umask() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|l| l.strip_prefix("Umask:").map(|v| v.trim().to_owned()))
        })
        .and_then(|v| u32::from_str_radix(&v, 8).ok())
        .unwrap_or(FALLBACK_UMASK)
}

#[allow(clippy::disallowed_methods, reason = "guarded rename (GF4)")]
pub(super) fn rename_flags(
    from_dir: &OwnedFd,
    from: &str,
    to_dir: &OwnedFd,
    to: &str,
    flags: RenameFlags,
) -> Result<(), GuardError> {
    renameat_with(from_dir, from, to_dir, to, flags).map_err(errno)
}

/// Removes a temp entry only while it is the very inode this layer staged (GF6).
fn unlink_ours(dir: &OwnedFd, name: &str, ours: Ident) -> Result<(), GuardError> {
    if !is_temp_name(name) {
        return Err(GuardError::NotAFile);
    }
    unlink_if_inode(dir, name, ours)
}

/// Removes `name` only while it is the regular file `ours` this layer created (GF6).
#[allow(clippy::disallowed_methods, reason = "own inode only (GF6)")]
pub(super) fn unlink_if_inode(dir: &OwnedFd, name: &str, ours: Ident) -> Result<(), GuardError> {
    match entry_meta(dir, name)? {
        None => Ok(()),
        Some(m) if m.kind == Kind::File && m.ident == ours => {
            unlinkat(dir, name, AtFlags::empty()).map_err(errno)
        }
        Some(_) => Err(GuardError::Raced),
    }
}

/// Done, but `durable == false` when the directory fsync after the change failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Placed {
    pub meta: Meta,
    pub durable: bool,
}

/// New content written and fsynced under a temp name in its target directory, not in place
/// yet. Journal [`Staged::temp_name`] before committing.
#[must_use = "a staged temp file stays on disk until committed or discarded"]
pub struct Staged {
    dir: OwnedFd,
    temp: String,
    leaf: String,
    ident: Ident,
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
    pub(super) dir: OwnedFd,
    pub(super) temp: String,
    pub(super) leaf: String,
    pub(super) held: Ident,
    /// The staged inode now at the leaf, when this handle came from our own replace.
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
        let fd = openat(&self.dir, self.temp.as_str(), READ_FLAGS, Mode::empty()).map_err(errno)?;
        let m = meta(&fstat(&fd).map_err(errno)?);
        if m.kind != Kind::File {
            return Err(GuardError::NotAFile);
        }
        if m.ident != self.held {
            return Err(GuardError::Raced);
        }
        Ok(File::from(fd))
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

enum SwapBack {
    Ours(Staged),
    Kept(Displaced),
    Empty,
}

/// A private working file this layer created in the root's top directory (GF9): ciphertext or
/// plaintext on its way to or from the depot. Its name is a temp name, so the scanner never
/// takes it for content; only `drop_scratch` removes it, and only while it is this very inode.
pub struct Scratch {
    dir: OwnedFd,
    name: String,
    ident: Ident,
    file: File,
}

impl Scratch {
    /// Read, write and seek: the handle is the one this layer opened, never reopened by name.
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

/// Writes `source` to a fresh private temp file in `dir`, fsynced.
fn stage_in(dir: OwnedFd, leaf: &str, source: &mut dyn Read) -> Result<Staged, GuardError> {
    let temp = temp_name()?;
    let fd = openat(
        &dir,
        temp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(errno)?;
    let ident = meta(&fstat(&fd).map_err(errno)?).ident;
    let mut file = File::from(fd);
    let written =
        copy(source, &mut file).and_then(|_| file.flush()).is_ok() && fsync(&file).is_ok();
    drop(file);
    if !written {
        // Remove our own partial file; if even that fails, its error is the one reported
        // and the journal sweep finds the file by its temp name.
        return Err(unlink_ours(&dir, &temp, ident).map_or_else(|e| e, |()| GuardError::Io));
    }
    Ok(Staged {
        dir,
        temp,
        leaf: leaf.to_owned(),
        ident,
    })
}

/// Gives the staged file the final permission bits, after checking it is still ours.
fn set_mode(staged: &Staged, mode: u32) -> Result<Meta, GuardError> {
    let fd = openat(&staged.dir, staged.temp.as_str(), READ_FLAGS, Mode::empty()).map_err(errno)?;
    if meta(&fstat(&fd).map_err(errno)?).ident != staged.ident {
        return Err(GuardError::Raced);
    }
    fchmod(&fd, Mode::from_raw_mode(mode)).map_err(errno)?;
    Ok(meta(&fstat(&fd).map_err(errno)?))
}

impl<P: Profile> GuardedRoot<P> {
    pub(super) fn write_marker(&self) -> Result<(), GuardError> {
        let fd = openat(
            &self.fd,
            MARKER,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o644),
        )
        .map_err(errno)?;
        let mut file = File::from(fd);
        file.write_all(self.item.to_string().as_bytes())
            .map_err(|_| GuardError::Io)?;
        fsync(&file).map_err(errno)?;
        fsync(&self.fd).map_err(errno)
    }

    pub fn create_dir(&self, path: &ValidPath<P>) -> Result<Placed, GuardError> {
        self.guard()?;
        let (dir, leaf) = self.walk(path)?;
        mkdirat(&dir, leaf, Mode::from_raw_mode(0o777 & !umask())).map_err(errno)?;
        let durable = fsync(&dir).is_ok();
        let meta = entry_meta(&dir, leaf)?.ok_or(GuardError::Raced)?;
        Ok(Placed { meta, durable })
    }

    /// A new private working file (`O_EXCL`, 0600) in the root's top directory (GF9).
    pub fn scratch(&self) -> Result<Scratch, GuardError> {
        self.guard()?;
        let dir = openat(&self.fd, ".", super::DIR_FLAGS, Mode::empty()).map_err(errno)?;
        let name = temp_name()?;
        let fd = openat(
            &dir,
            name.as_str(),
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(errno)?;
        let ident = meta(&fstat(&fd).map_err(errno)?).ident;
        Ok(Scratch {
            dir,
            name,
            ident,
            file: File::from(fd),
        })
    }

    /// A working file an earlier process created, by the name and identity recorded for it, so a
    /// transfer goes on after a restart (GF9). `None`, touching nothing, when that name no longer
    /// holds that very regular file.
    pub fn reopen_scratch(&self, name: &str, ident: Ident) -> Result<Option<Scratch>, GuardError> {
        self.guard()?;
        if !is_temp_name(name) {
            return Err(GuardError::NotAFile);
        }
        let dir = openat(&self.fd, ".", super::DIR_FLAGS, Mode::empty()).map_err(errno)?;
        let ours = |m: &Meta| m.kind == Kind::File && m.ident == ident;
        if !entry_meta(&dir, name)?.is_some_and(|m| ours(&m)) {
            return Ok(None);
        }
        let fd = match openat(
            &dir,
            name,
            OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(errno(e)),
        };
        // What is used is the inode checked through this very handle.
        if !ours(&meta(&fstat(&fd).map_err(errno)?)) {
            return Ok(None);
        }
        Ok(Some(Scratch {
            dir,
            name: name.to_owned(),
            ident,
            file: File::from(fd),
        }))
    }

    /// Removes a working file, only while its name is still this very inode (GF6); otherwise
    /// the handle comes back.
    pub fn drop_scratch(&self, scratch: Scratch) -> Result<(), (GuardError, Scratch)> {
        match unlink_ours(&scratch.dir, &scratch.name, scratch.ident) {
            Ok(()) => Ok(()),
            Err(e) => Err((e, scratch)),
        }
    }

    /// Writes `source` under a temp name next to `path`; nothing visible changes yet.
    pub fn stage(&self, path: &ValidPath<P>, source: &mut dyn Read) -> Result<Staged, GuardError> {
        self.guard()?;
        let (dir, leaf) = self.walk(path)?;
        stage_in(dir, leaf, source)
    }

    /// Removes staged content that will not be used. If the temp entry is no longer our
    /// inode, it is handed back instead of deleted.
    pub fn discard(&self, staged: Staged) -> Result<(), Held> {
        match unlink_ours(&staged.dir, &staged.temp, staged.ident) {
            Ok(()) => Ok(()),
            Err(error) => {
                let held = entry_meta(&staged.dir, &staged.temp)
                    .ok()
                    .flatten()
                    .map_or(staged.ident, |m| m.ident);
                Err(Held {
                    error,
                    displaced: Displaced {
                        dir: staged.dir,
                        temp: staged.temp,
                        leaf: staged.leaf,
                        held,
                        ours: None,
                        durable: true,
                    },
                })
            }
        }
    }

    /// Puts staged content at its path if nothing is there (`RENAME_NOREPLACE`), with the
    /// permission bits a new file gets under the current umask.
    pub fn commit_new(&self, staged: Staged) -> Result<Placed, (GuardError, Staged)> {
        if let Err(e) = self.guard() {
            return Err((e, staged));
        }
        let placed = match set_mode(&staged, 0o666 & !umask()) {
            Ok(m) => m,
            Err(e) => return Err((e, staged)),
        };
        if let Err(e) = rename_flags(
            &staged.dir,
            &staged.temp,
            &staged.dir,
            &staged.leaf,
            RenameFlags::NOREPLACE,
        ) {
            return Err((e, staged));
        }
        Ok(Placed {
            meta: placed,
            durable: fsync(&staged.dir).is_ok(),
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
                // Our temp entry was replaced by someone else: it stays for the journal sweep.
                Err(held) => held.error,
            })
    }

    /// Swaps staged content in for the file at its path, which must still be the inode
    /// `expect` (what the caller scanned). The previous version comes back as [`Displaced`],
    /// with the staged file's permission bits copied from it.
    pub fn commit_replace(&self, staged: Staged, expect: Ident) -> Result<Displaced, Failure> {
        if let Err(e) = self.guard() {
            return Err(Failure::NotDone(e, staged));
        }
        let current = match entry_meta(&staged.dir, &staged.leaf) {
            Ok(Some(m)) => m,
            Ok(None) => return Err(Failure::NotDone(GuardError::NotFound, staged)),
            Err(e) => return Err(Failure::NotDone(e, staged)),
        };
        if current.kind != Kind::File {
            return Err(Failure::NotDone(GuardError::NotAFile, staged));
        }
        if current.ident != expect {
            return Err(Failure::NotDone(GuardError::Raced, staged));
        }
        if let Err(e) = set_mode(&staged, current.mode) {
            return Err(Failure::NotDone(e, staged));
        }
        if let Err(e) = rename_flags(
            &staged.dir,
            &staged.temp,
            &staged.dir,
            &staged.leaf,
            RenameFlags::EXCHANGE,
        ) {
            return Err(Failure::NotDone(e, staged));
        }
        let ours = Some(staged.ident);
        let Staged {
            dir, temp, leaf, ..
        } = staged;
        match entry_meta(&dir, &temp) {
            Ok(Some(m)) if m.kind == Kind::File && m.ident == expect => {
                let durable = fsync(&dir).is_ok();
                Ok(Displaced {
                    dir,
                    temp,
                    leaf,
                    held: expect,
                    ours,
                    durable,
                })
            }
            Ok(None) => Err(Failure::Vanished(GuardError::Raced)),
            Ok(Some(m)) => {
                // Something else was swapped out between the check and the exchange: put
                // it back; whatever then sits under the temp name is reported, not deleted.
                let swapped = Displaced {
                    dir,
                    temp,
                    leaf,
                    held: m.ident,
                    ours,
                    durable: false,
                };
                match self.swap_back(swapped) {
                    Ok(SwapBack::Ours(staged)) => Err(Failure::NotDone(GuardError::Raced, staged)),
                    Ok(SwapBack::Kept(displaced)) => Err(Failure::Held(Held {
                        error: GuardError::Raced,
                        displaced,
                    })),
                    Ok(SwapBack::Empty) => Err(Failure::Vanished(GuardError::Raced)),
                    Err(held) => Err(Failure::Held(held)),
                }
            }
            Err(error) => Err(Failure::Held(Held {
                error,
                displaced: Displaced {
                    dir,
                    temp,
                    leaf,
                    held: expect,
                    ours,
                    durable: false,
                },
            })),
        }
    }

    /// Exchanges temp and leaf again and reports what came back under the temp name.
    fn swap_back(&self, d: Displaced) -> Result<SwapBack, Held> {
        if let Err(error) = rename_flags(&d.dir, &d.temp, &d.dir, &d.leaf, RenameFlags::EXCHANGE) {
            return Err(Held {
                error,
                displaced: d,
            });
        }
        let durable = fsync(&d.dir).is_ok();
        let Displaced {
            dir,
            temp,
            leaf,
            held,
            ours,
            ..
        } = d;
        match entry_meta(&dir, &temp) {
            Ok(Some(m)) if m.kind == Kind::File && Some(m.ident) == ours => {
                Ok(SwapBack::Ours(Staged {
                    dir,
                    temp,
                    leaf,
                    ident: m.ident,
                }))
            }
            Ok(Some(m)) => Ok(SwapBack::Kept(Displaced {
                dir,
                temp,
                leaf,
                held: m.ident,
                ours: None,
                durable,
            })),
            Ok(None) => Ok(SwapBack::Empty),
            Err(error) => Err(Held {
                error,
                displaced: Displaced {
                    dir,
                    temp,
                    leaf,
                    held,
                    ours: None,
                    durable,
                },
            }),
        }
    }

    /// Undoes our replace when the old version was not what the caller expected. If the leaf
    /// is no longer our staged file (the user saved again, or removed it), the leaf is left
    /// alone and the old version is returned to be kept (ADR-003 §7 step 5).
    pub fn rollback(&self, d: Displaced) -> Result<Rollback, Held> {
        if let Err(error) = self.guard() {
            return Err(Held {
                error,
                displaced: d,
            });
        }
        let Some(ours) = d.ours else {
            return Err(Held {
                error: GuardError::Unsupported,
                displaced: d,
            });
        };
        match entry_meta(&d.dir, &d.leaf) {
            Ok(Some(m)) if m.ident == ours => {}
            Ok(_) => return Ok(Rollback::Kept(d)),
            Err(error) => {
                return Err(Held {
                    error,
                    displaced: d,
                });
            }
        }
        match self.swap_back(d)? {
            SwapBack::Ours(staged) => {
                self.discard(staged)?;
                Ok(Rollback::Done)
            }
            SwapBack::Kept(kept) => Ok(Rollback::Kept(kept)),
            SwapBack::Empty => Ok(Rollback::Done),
        }
    }

    /// Moves a held entry to `target` (a conflict or "old version" name), never replacing
    /// anything there. On failure the handle comes back to try another name.
    pub fn keep_as(&self, d: Displaced, target: &ValidPath<P>) -> Result<Placed, Held> {
        if let Err(error) = self.guard() {
            return Err(Held {
                error,
                displaced: d,
            });
        }
        let (to_dir, to_leaf) = match self.walk(target) {
            Ok(found) => found,
            Err(error) => {
                return Err(Held {
                    error,
                    displaced: d,
                });
            }
        };
        let kept = match entry_meta(&d.dir, &d.temp) {
            Ok(Some(m)) => m,
            Ok(None) => {
                return Err(Held {
                    error: GuardError::NotFound,
                    displaced: d,
                });
            }
            Err(error) => {
                return Err(Held {
                    error,
                    displaced: d,
                });
            }
        };
        if let Err(error) = rename_flags(&d.dir, &d.temp, &to_dir, to_leaf, RenameFlags::NOREPLACE)
        {
            return Err(Held {
                error,
                displaced: d,
            });
        }
        let durable = fsync(&d.dir).is_ok() & fsync(&to_dir).is_ok();
        Ok(Placed {
            meta: kept,
            durable,
        })
    }

    /// Re-attaches a temp entry recorded in the intent journal before a crash (ADR-008 §3);
    /// the caller decides by content whether it was staged or displaced.
    pub fn reattach(&self, path: &ValidPath<P>, temp: &str) -> Result<Displaced, GuardError> {
        self.guard()?;
        if !is_temp_name(temp) {
            return Err(GuardError::NotAFile);
        }
        let (dir, leaf) = self.walk(path)?;
        let m = entry_meta(&dir, temp)?.ok_or(GuardError::NotFound)?;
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
        let from_names: Vec<&str> = from.relative().names().map(|n| n.as_str()).collect();
        let to_names: Vec<&str> = to.relative().names().map(|n| n.as_str()).collect();
        if to_names.len() > from_names.len() && to_names.starts_with(&from_names) {
            return Err(GuardError::IntoItself);
        }
        let (from_dir, from_leaf) = self.walk(from)?;
        let (to_dir, to_leaf) = self.walk(to)?;
        let moving = entry_meta(&from_dir, from_leaf)?.ok_or(GuardError::NotFound)?;
        if moving.kind == Kind::Dir
            && entry_meta(&open_child_dir(&from_dir, from_leaf)?, MARKER)?.is_some()
        {
            return Err(GuardError::NestedRoot);
        }
        rename_flags(
            &from_dir,
            from_leaf,
            &to_dir,
            to_leaf,
            RenameFlags::NOREPLACE,
        )?;
        let durable = fsync(&from_dir).is_ok() & fsync(&to_dir).is_ok();
        Ok(Placed {
            meta: moving,
            durable,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_core_types::SyncItemId;
    use cpfs_path_model::{Linux, RelPath, RootLength, validate};
    use std::process::Command;

    fn vp(s: &str) -> ValidPath<Linux> {
        validate::<Linux>(RelPath::parse(s).unwrap(), RootLength::ZERO)
            .into_valid()
            .unwrap()
    }

    /// `a.txt` = "one" replaced by staged "two"; the handle holds "one".
    fn setup() -> (tempfile::TempDir, GuardedRoot<Linux>, Displaced) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let root = GuardedRoot::<Linux>::init(
            &path,
            std::slice::from_ref(&path),
            SyncItemId::from_bytes([1; 16]),
        )
        .unwrap();
        root.write_new(&vp("a.txt"), &mut &b"one"[..]).unwrap();
        let expect = root.stat(&vp("a.txt")).unwrap().unwrap().ident;
        let staged = root.stage(&vp("a.txt"), &mut &b"two"[..]).unwrap();
        let displaced = root.commit_replace(staged, expect).unwrap();
        (dir, root, displaced)
    }

    fn text(file: File) -> String {
        let mut s = String::new();
        let mut file = file;
        file.read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn swapping_back_reports_whatever_is_not_ours() {
        let (dir, root, displaced) = setup();
        match root.swap_back(displaced) {
            Ok(SwapBack::Ours(staged)) => root.discard(staged).unwrap(),
            _ => panic!("our staged file comes back"),
        }
        let (dir2, root2, displaced2) = setup();
        let user = dir2.path().join("u");
        File::create_new(&user).unwrap().write_all(b"USER").unwrap();
        let leaf = dir2.path().join("a.txt");
        assert!(
            Command::new("mv")
                .arg(&user)
                .arg(&leaf)
                .status()
                .unwrap()
                .success()
        );
        let Ok(SwapBack::Kept(kept)) = root2.swap_back(displaced2) else {
            panic!("a newer save is never treated as ours");
        };
        assert_eq!(text(kept.old().unwrap()), "USER");
        root2.keep_as(kept, &vp("user.txt")).unwrap();
        drop(dir);
    }

    #[test]
    fn a_failed_swap_back_keeps_the_handle() {
        let (dir, root, displaced) = setup();
        assert!(
            Command::new("rm")
                .arg(dir.path().join("a.txt"))
                .status()
                .unwrap()
                .success()
        );
        let Err(held) = root.swap_back(displaced) else {
            panic!("exchange with a missing leaf must fail");
        };
        assert_eq!(held.error, GuardError::NotFound);
        assert_eq!(text(held.displaced.old().unwrap()), "one");
        root.keep_as(held.displaced, &vp("a.txt")).unwrap();
    }

    #[test]
    fn temp_names_are_recognised_exactly() {
        let name = temp_name().unwrap();
        assert!(is_temp_name(&name));
        assert_ne!(name, temp_name().unwrap());
        for bad in [
            "a.txt",
            ".cpfs-tmp-",
            ".cpfs-tmp-0123",
            ".cpfs-tmp-0123456789abcdef0123456789ABCDEF",
            ".cpfs-tmp-0123456789abcdef0123456789abcdef0",
            "x.cpfs-tmp-0123456789abcdef0123456789abcdef",
        ] {
            assert!(!is_temp_name(bad), "{bad}");
        }
        assert!(umask() <= 0o777);
    }
}
