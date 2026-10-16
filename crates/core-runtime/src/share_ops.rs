//! What an operation from another device does on this device's shares (ADR-010 §3): every path
//! checked against this device's name rules, every access through the bounded path layer from
//! the share's own marked root, a change only on the very entry the sender saw (`expect`),
//! nothing ever overwritten, and nothing deleted for good: a delete moves to the trash.
use crate::{
    agent::Here,
    xfer::{Area, Outgoing},
};
use cpfs_browse::{
    Entry, EntryKind, MAX_ENTRIES, MAX_TRANSFER, OpId, Outcome, Share, Stamp, fit_listing,
    local_child, local_path, xfer_name,
};
use cpfs_core_types::{CivilDateTime, Classify, DeviceId};
use cpfs_path_model::{Name, NameKey, ValidPath};
use cpfs_platform_adapters::guarded_fs::{GuardedRoot, Kind, Meta, Scratch};
use cpfs_transfer::Keyring;
use std::path::{Path, PathBuf};

fn open_share(share: &Share) -> Result<GuardedRoot<Here>, &'static str> {
    let path = PathBuf::from(&share.path);
    GuardedRoot::<Here>::open(&path, std::slice::from_ref(&path), share.id).map_err(|e| e.code())
}

fn hidden(name: &str) -> bool {
    Name::parse(name).is_ok_and(|n| NameKey::of(&n).as_str().starts_with(".cpfs"))
}

/// What a listing shows of an entry, and what a later change must find again.
pub(crate) fn stamp(meta: &Meta) -> Stamp {
    Stamp {
        dev: meta.ident.dev,
        ino: meta.ident.ino,
        size: meta.size,
        mtime_ns: i64::try_from(meta.mtime_ns).unwrap_or(if meta.mtime_ns < 0 {
            i64::MIN
        } else {
            i64::MAX
        }),
    }
}

fn entry(name: String, meta: &Meta) -> Entry {
    Entry {
        name,
        kind: match meta.kind {
            Kind::File => EntryKind::File,
            Kind::Dir => EntryKind::Dir,
            Kind::Symlink => EntryKind::Link,
            Kind::Other => EntryKind::Other,
        },
        stamp: stamp(meta),
    }
}

/// One directory of a share: `.cpfs*` entries (the marker, the app trash) are never shown, and
/// a nested root can be seen but not entered (GF3).
pub(crate) fn list(share: &Share, dir: &str) -> Result<Outcome, &'static str> {
    let dir = local_path::<Here>(dir)?;
    // One more than an answer holds, so a cut is seen; a huge directory is never read whole.
    let (listing, more) = open_share(share)?
        .list_up_to(dir.as_ref(), MAX_ENTRIES + 1)
        .map_err(|e| e.code())?;
    let entries = listing
        .entries
        .into_iter()
        .filter(|(name, _)| !hidden(name))
        .map(|(name, meta)| entry(name, &meta));
    let mut listed = fit_listing(entries, listing.not_utf8);
    listed.truncated |= more;
    Ok(Outcome::Listed(listed))
}

pub(crate) fn mkdir(share: &Share, dir: &str, name: &str) -> Result<Outcome, &'static str> {
    let path = local_child::<Here>(dir, name)?;
    let placed = open_share(share)?.create_dir(&path).map_err(|e| e.code())?;
    Ok(Outcome::Done(Some(entry(name.to_owned(), &placed.meta))))
}

/// An entry an operation names, as it is now. The share's root itself is never renamed, moved
/// or deleted from another device.
fn existing(root: &GuardedRoot<Here>, wire: &str) -> Result<(ValidPath<Here>, Meta), &'static str> {
    let path = local_path::<Here>(wire)?.ok_or("op.share_root")?;
    let meta = root
        .stat(&path)
        .map_err(|e| e.code())?
        .ok_or("fs.not_found")?;
    Ok((path, meta))
}

/// The entry is still what the sender saw when it listed it.
fn unchanged(meta: &Meta, expect: &Stamp) -> Result<(), &'static str> {
    if stamp(meta) == *expect {
        Ok(())
    } else {
        Err("op.changed")
    }
}

pub(crate) fn rename(
    share: &Share,
    path: &str,
    expect: &Stamp,
    to_dir: &str,
    to_name: &str,
) -> Result<Outcome, &'static str> {
    let root = open_share(share)?;
    let (from, meta) = existing(&root, path)?;
    unchanged(&meta, expect)?;
    let to = local_child::<Here>(to_dir, to_name)?;
    // A folder holding another root (a sync folder, the agent's own state) never moves with
    // it (security review of S3, F2).
    root.check_movable(&from, meta.ident)
        .map_err(|e| e.code())?;
    let placed = root.rename(&from, &to).map_err(|e| e.code())?;
    Ok(Outcome::Done(Some(entry(to_name.to_owned(), &placed.meta))))
}

/// Moves the entry into this device's trash (freedesktop on Linux, the share's `.cpfs-trash`
/// on Windows): what the owner can restore, never removed.
pub(crate) fn delete(
    share: &Share,
    path: &str,
    expect: &Stamp,
    trash: &Path,
    now: CivilDateTime,
) -> Result<Outcome, &'static str> {
    let root = open_share(share)?;
    let (from, meta) = existing(&root, path)?;
    unchanged(&meta, expect)?;
    let bin = root.open_trash(trash).map_err(|e| e.code())?;
    root.trash(&bin, &from, meta.ident, now)
        .map_err(|e| e.code())?;
    Ok(Outcome::Done(None))
}

/// What sealing content for another device takes: the working area, the fleet key of `epoch`,
/// and this device (whose name the content goes under).
pub(crate) struct Sealing<'a, K> {
    pub(crate) area: &'a Area,
    pub(crate) keyring: &'a K,
    pub(crate) epoch: u64,
    pub(crate) me: DeviceId,
}

/// A file's content sealed for operation `id`, ready to go to the depot under this device's
/// name; only a regular file, still as the sender saw it (when it says), within the size limit.
pub(crate) fn download<K: Keyring>(
    share: &Share,
    path: &str,
    expect: Option<&Stamp>,
    id: OpId,
    with: &Sealing<'_, K>,
) -> Result<Outgoing, &'static str> {
    let root = open_share(share)?;
    let (from, meta) = existing(&root, path)?;
    if meta.kind != Kind::File {
        return Err("fs.not_a_file");
    }
    if let Some(expect) = expect {
        unchanged(&meta, expect)?;
    }
    if meta.size > MAX_TRANSFER {
        return Err("op.too_large");
    }
    let mut file = root.open_read(&from).map_err(|e| e.code())?;
    // What is sealed is the very file opened, still as it was when checked: same size and
    // modification time (security review of S3, F8).
    let opened = file.metadata().map_err(|_| "fs.io")?;
    let mtime_ns = opened
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| i128::try_from(d.as_nanos()).unwrap_or(i128::MAX));
    let size = opened.len();
    if size != meta.size || mtime_ns.is_some_and(|m| m != meta.mtime_ns) {
        return Err("op.changed");
    }
    let name = xfer_name(with.me, id).map_err(|_| "op.name")?;
    Outgoing::seal(
        with.area,
        &mut file,
        size,
        with.keyring,
        with.epoch,
        id,
        name,
    )
    .map_err(|e| e.code())
}

/// Where an uploaded file goes: a free name in a folder of the share.
pub(crate) fn upload_target(
    share: &Share,
    dir: &str,
    name: &str,
) -> Result<ValidPath<Here>, &'static str> {
    let path = local_child::<Here>(dir, name)?;
    if open_share(share)?
        .stat(&path)
        .map_err(|e| e.code())?
        .is_some()
    {
        return Err("fs.exists");
    }
    Ok(path)
}

/// Writes the received content at `path`; an entry that appeared there meanwhile is never
/// overwritten (`fs.exists`).
pub(crate) fn place(
    share: &Share,
    path: &ValidPath<Here>,
    content: &mut Scratch,
) -> Result<Outcome, &'static str> {
    let placed = open_share(share)?
        .write_new(path, content.file())
        .map_err(|e| e.code())?;
    let name = path
        .relative()
        .names()
        .last()
        .map(|n| n.as_str().to_owned())
        .unwrap_or_default();
    Ok(Outcome::Done(Some(entry(name, &placed.meta))))
}

/// The folder of the share another device asks this one to sync an item in (`Attach`): a
/// directory below the share's root, reached through the bounded path layer, and still inside
/// the share once resolved.
pub(crate) fn attach_target(share: &Share, path: &str) -> Result<PathBuf, &'static str> {
    let root = open_share(share)?;
    let (rel, meta) = existing(&root, path)?;
    if meta.kind != Kind::Dir {
        return Err("fs.not_a_directory");
    }
    let base = PathBuf::from(&share.path);
    let folder = rel
        .relative()
        .names()
        .fold(base.clone(), |at, name| at.join(name.as_str()));
    let folder = std::fs::canonicalize(&folder).map_err(|_| "fs.not_found")?;
    if folder == base || !folder.starts_with(&base) {
        return Err("fs.symlink");
    }
    Ok(folder)
}
