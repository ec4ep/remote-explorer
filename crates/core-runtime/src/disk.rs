//! The member's disk as the engine sees it (SPEC-core-runtime R3): a tree of files and
//! directories by stable identity, and the few changes sync makes, each checking first that the
//! target is still what the engine expects (ADR-003 §7). The Linux implementation goes only
//! through the bounded path layer (`platform-adapters::guarded_fs`).
use cpfs_core_types::{CivilDateTime, Classify, ErrorClass};
use cpfs_index::Sha256;
use cpfs_path_model::Name;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{Read, Seek, Write},
};

/// Prefix of names the engine gives entries it moves aside for a moment to free a place
/// (ADR-003 §5.2). The path layer refuses `.cpfs` names, so this one is visible; the engine knows
/// the entry by identity and keeps its real place meanwhile.
pub const ASIDE_PREFIX: &str = "~cpfs-aside-";

/// Largest file sync reads into memory; larger ones stream through scratch files (SPEC
/// core-runtime R6).
pub const MAX_INLINE: u64 = 16 * 1024 * 1024;

/// Identity of a file or directory on this disk: kept across renames, new when content is
/// replaced.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

impl FileId {
    /// The bytes kept in the index's `file_ids` table.
    pub fn to_bytes(self) -> Vec<u8> {
        let mut out = self.dev.to_be_bytes().to_vec();
        out.extend(self.ino.to_be_bytes());
        out
    }
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (dev, ino) = bytes.split_first_chunk::<8>()?;
        let ino: [u8; 8] = ino.try_into().ok()?;
        Some(Self {
            dev: u64::from_be_bytes(*dev),
            ino: u64::from_be_bytes(ino),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Node {
    /// `None`: directly under the root.
    pub parent: Option<FileId>,
    pub name: Name,
    pub dir: bool,
    pub size: u64,
    pub mtime_ns: i128,
}

/// The whole tree under the root, files and directories only.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub nodes: BTreeMap<FileId, Node>,
    /// Symlinks, special files and names no device can hold: never synced.
    pub skipped: usize,
    /// Directories whose content could not be read this time (denied, or moved while the scan
    /// ran): what was inside is unknown, never absent (I9).
    pub unknown: BTreeSet<FileId>,
    /// Files under a temp name, by tag (as [`Disk::scratch_tag`] gives it): working files of
    /// transfers under way, or versions the path layer left (a failure it could not undo), which
    /// the user must be told about and which are never synced or removed.
    pub leftovers: Vec<Vec<u8>>,
}

impl Scan {
    pub fn children(&self, parent: Option<FileId>) -> impl Iterator<Item = (&FileId, &Node)> {
        self.nodes.iter().filter(move |(_, n)| n.parent == parent)
    }
    pub fn lookup(&self, parent: Option<FileId>, name: &str) -> Option<FileId> {
        self.children(parent)
            .find(|(_, n)| n.name.as_str() == name)
            .map(|(id, _)| *id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiskError {
    /// From the bounded path layer; its code says which (`fs.*`).
    Fs(&'static str, ErrorClass),
    /// Not in the last scan: scan again.
    Unknown,
    /// The place is taken (nothing was replaced); it frees itself once the hub has resolved the
    /// collision.
    Exists,
    /// The entry changed since the scan: nothing was done.
    Changed,
    /// A directory still holds something: only an empty one goes to the trash.
    NotEmpty,
    TooLarge,
    Name,
}

impl Classify for DiskError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Fs(_, class) => *class,
            // A taken place frees itself once the hub has resolved the collision.
            Self::Unknown | Self::Changed | Self::Exists => ErrorClass::Retryable,
            Self::TooLarge | Self::Name | Self::NotEmpty => ErrorClass::Rejected,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Fs(code, _) => code,
            Self::Unknown => "disk.unknown",
            Self::Exists => "disk.exists",
            Self::Changed => "disk.changed",
            Self::NotEmpty => "disk.not_empty",
            Self::TooLarge => "disk.too_large",
            Self::Name => "disk.name",
        }
    }
}

impl fmt::Display for DiskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for DiskError {}

/// What sync does to a disk. Every change names what it expects to find and does nothing
/// otherwise; nothing is ever deleted, only moved to the trash.
pub trait Disk {
    /// A private working file for transfers (GF9): read, write, seek.
    type Scratch: Read + Write + Seek;
    /// The content of a file, read as a stream.
    type Reader: Read;
    /// Reads the tree again; ids from earlier scans stay valid while their entries live.
    fn scan(&mut self) -> Result<&Scan, DiskError>;
    /// Content of a file of the last scan (at most `MAX_INLINE`).
    fn read(&self, id: FileId) -> Result<Vec<u8>, DiskError>;
    /// Content of a file of the last scan, any size.
    fn reader(&self, id: FileId) -> Result<Self::Reader, DiskError>;
    fn scratch(&mut self) -> Result<Self::Scratch, DiskError>;
    /// Removes a working file; if its name no longer holds it, it stays (a leftover the user is
    /// told about), never anything else.
    fn drop_scratch(&mut self, scratch: Self::Scratch) -> Result<(), DiskError>;
    /// What finds this working file again after a restart (its name and file identity), as
    /// bytes the runtime records; empty when working files do not outlive the process.
    fn scratch_tag(&self, scratch: &Self::Scratch) -> Vec<u8>;
    /// The working file an earlier process recorded with `tag`; `None`, touching nothing, when
    /// its name no longer holds that very file.
    fn reopen_scratch(&mut self, tag: &[u8]) -> Result<Option<Self::Scratch>, DiskError>;
    fn create_dir(&mut self, parent: Option<FileId>, name: &Name) -> Result<FileId, DiskError>;
    /// Whether this disk can hold an entry named `name` at all (`a:b.txt` cannot be made on
    /// Windows or Android, ADR-006 §3). The default: any name.
    fn holds(&self, _name: &Name) -> bool {
        true
    }
    /// The modification time of file `id` as this disk wrote it with `create_file`, taken from
    /// the written file itself before it became visible (P3): a later change by anyone moves
    /// it on. `None` when not known; the file is then hashed again at the next scan.
    fn written_mtime(&self, _id: FileId) -> Option<i128> {
        None
    }
    /// Never replaces an entry already there (`Exists`).
    fn create_file(
        &mut self,
        parent: Option<FileId>,
        name: &Name,
        data: &mut dyn Read,
    ) -> Result<FileId, DiskError>;
    /// Puts `data` in place of file `id` if it still holds `expect`; the previous version goes
    /// to the trash. `Ok(None)`: the file had changed, the user's version stays where it was or
    /// under a conflict name, and nothing of it is lost.
    fn replace(
        &mut self,
        id: FileId,
        expect: Sha256,
        data: &mut dyn Read,
        now: CivilDateTime,
    ) -> Result<Option<FileId>, DiskError>;
    /// Moves `id` under `parent` as `name`, never replacing an entry there.
    fn rename(&mut self, id: FileId, parent: Option<FileId>, name: &Name) -> Result<(), DiskError>;
    /// Moves `id` (a file still holding `expect`, or an empty directory) to the trash. A directory
    /// with anything left in it, even a name sync ignores, is `NotEmpty`: nothing unchecked goes.
    fn trash(
        &mut self,
        id: FileId,
        expect: Option<Sha256>,
        now: CivilDateTime,
    ) -> Result<(), DiskError>;
}

pub fn sha256(data: &[u8]) -> Sha256 {
    Sha256::from_bytes(cpfs_identity_crypto::digest(data))
}

/// SHA-256 of a stream, in fixed-size pieces: memory does not grow with the file.
pub fn sha256_of(input: &mut impl Read) -> std::io::Result<Sha256> {
    let mut hasher = cpfs_channel::proto::Hasher::default();
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(Sha256::from_bytes(*hasher.finish().as_bytes()));
        }
        hasher.update(&buffer[..n]);
    }
}

#[cfg(windows)]
pub use guarded::WindowsDisk;
#[cfg(any(target_os = "linux", target_os = "android", windows))]
pub use guarded::{GuardedDisk, GuardedScratch};
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use guarded::{LinuxDisk, LinuxScratch};

/// A sync root reached only through the bounded path layer, for target profile `P`: the same
/// code on Linux/Android (`*at` syscalls) and Windows (NT relative opens, D51).
#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod guarded {
    use super::*;
    use cpfs_core_types::DeviceKind;
    use cpfs_path_model::{
        NameKey, Problem, Profile, RelPath, RootLength, ValidPath, conflict_name, validate,
    };
    use cpfs_platform_adapters::guarded_fs::{
        Displaced, Failure, GuardError, GuardedRoot, Ident, Kind, Meta, Rollback, Scratch, TrashBin,
    };
    use std::{collections::BTreeSet, fs::File};

    fn fs(e: GuardError) -> DiskError {
        match e {
            GuardError::Exists => DiskError::Exists,
            GuardError::Raced => DiskError::Changed,
            other => DiskError::Fs(other.code(), other.class()),
        }
    }

    fn id_of(meta: &Meta) -> FileId {
        FileId {
            dev: meta.ident.dev,
            ino: meta.ident.ino,
        }
    }

    /// A working file of the bounded path layer, used through its own handle.
    pub struct GuardedScratch(Scratch);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub type LinuxScratch = GuardedScratch;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub type LinuxDisk = GuardedDisk<cpfs_path_model::Linux>;
    #[cfg(windows)]
    pub type WindowsDisk = GuardedDisk<cpfs_path_model::Windows>;

    /// The temp name, then the device and inode numbers (big-endian).
    fn tag_of(name: &str, ident: Ident) -> Vec<u8> {
        let mut tag = name.as_bytes().to_vec();
        tag.extend_from_slice(&ident.dev.to_be_bytes());
        tag.extend_from_slice(&ident.ino.to_be_bytes());
        tag
    }

    impl Read for GuardedScratch {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0.file().read(buf)
        }
    }
    impl Write for GuardedScratch {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.file().write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.file().flush()
        }
    }
    impl Seek for GuardedScratch {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.0.file().seek(pos)
        }
    }

    pub struct GuardedDisk<P: Profile> {
        root: GuardedRoot<P>,
        bin: TrashBin,
        kind: DeviceKind,
        scan: Scan,
        paths: BTreeMap<FileId, RelPath>,
        metas: BTreeMap<FileId, Meta>,
        /// Files `create_file` wrote, with the modification time read from the file handle
        /// before the rename made it visible.
        written: BTreeMap<FileId, i128>,
    }

    impl<P: Profile> GuardedDisk<P> {
        pub fn new(root: GuardedRoot<P>, bin: TrashBin, kind: DeviceKind) -> Self {
            Self {
                root,
                bin,
                kind,
                scan: Scan::default(),
                paths: BTreeMap::new(),
                metas: BTreeMap::new(),
                written: BTreeMap::new(),
            }
        }

        fn valid(path: RelPath) -> Result<ValidPath<P>, DiskError> {
            validate::<P>(path, RootLength::ZERO)
                .into_valid()
                .map_err(|_| DiskError::Name)
        }

        fn path(&self, id: FileId) -> Result<ValidPath<P>, DiskError> {
            Self::valid(self.paths.get(&id).ok_or(DiskError::Unknown)?.clone())
        }

        fn child(&self, parent: Option<FileId>, name: &Name) -> Result<ValidPath<P>, DiskError> {
            let path = match parent {
                None => RelPath::from_names([name.clone()]),
                Some(p) => self
                    .paths
                    .get(&p)
                    .ok_or(DiskError::Unknown)?
                    .join(name.clone()),
            };
            Self::valid(path.map_err(|_| DiskError::Name)?)
        }

        fn sibling(&self, path: &ValidPath<P>, name: &str) -> Result<ValidPath<P>, DiskError> {
            let mut names: Vec<Name> = path.relative().names().cloned().collect();
            names.pop();
            names.push(Name::parse(name).map_err(|_| DiskError::Name)?);
            Self::valid(RelPath::from_names(names).map_err(|_| DiskError::Name)?)
        }

        fn parent_dir(path: &ValidPath<P>) -> Result<Option<ValidPath<P>>, DiskError> {
            let names: Vec<Name> = path.relative().names().cloned().collect();
            match names.split_last() {
                Some((_, [])) | None => Ok(None),
                Some((_, dirs)) => Ok(Some(Self::valid(
                    RelPath::from_names(dirs.to_vec()).map_err(|_| DiskError::Name)?,
                )?)),
            }
        }

        /// Keeps a version this layer moved aside under a conflict name next to `path`.
        /// On failure it stays under its temp name, a name sync ignores: hidden, never lost.
        fn keep(
            &self,
            held: Displaced,
            path: &ValidPath<P>,
            now: CivilDateTime,
        ) -> Result<(), DiskError> {
            let leaf = path
                .relative()
                .names()
                .last()
                .cloned()
                .ok_or(DiskError::Name)?;
            let taken: BTreeSet<String> = self
                .root
                .list(Self::parent_dir(path)?.as_ref())
                .map_err(fs)?
                .entries
                .into_iter()
                .filter_map(|(n, _)| Name::parse(&n).ok())
                .map(|n| NameKey::of(&n).as_str().to_owned())
                .collect();
            let name = conflict_name(&leaf, self.kind, now, |k| taken.contains(k.as_str()))
                .map_err(|_| DiskError::Name)?;
            let target = self.sibling(path, name.as_str())?;
            self.root
                .keep_as(held, &target)
                .map(drop)
                .map_err(|h| fs(h.error))
        }
    }

    impl<P: Profile> Disk for GuardedDisk<P> {
        type Scratch = GuardedScratch;
        type Reader = File;

        fn scan(&mut self) -> Result<&Scan, DiskError> {
            // What the last round wrote has been taken up by now; the scan tells the rest.
            self.written.clear();
            let mut scan = Scan::default();
            let mut paths = BTreeMap::new();
            let mut metas = BTreeMap::new();
            let mut queue: Vec<(Option<FileId>, Option<RelPath>)> = vec![(None, None)];
            while let Some((parent, dir)) = queue.pop() {
                let valid = dir.clone().map(Self::valid).transpose()?;
                let listing = match (self.root.list(valid.as_ref()), parent) {
                    (Ok(l), _) => l,
                    // A subdirectory gone, moved, denied or turned into something else since its
                    // parent was read: its content is unknown this time, never absent (I9).
                    (Err(_), Some(dir)) => {
                        scan.unknown.insert(dir);
                        continue;
                    }
                    (Err(e), None) => return Err(fs(e)),
                };
                scan.skipped += listing.not_utf8;
                for (text, meta) in listing.entries {
                    if text.starts_with(".cpfs-tmp-") {
                        scan.leftovers.push(tag_of(&text, meta.ident));
                        continue;
                    }
                    let Ok(name) = Name::parse(&text) else {
                        scan.skipped += 1;
                        continue;
                    };
                    // `.cpfs` names (the marker, staged files) and ignored names are not
                    // content: left out without a word. Other names no device can hold, and
                    // symlinks or special files, are counted for the user.
                    let path = match &dir {
                        None => RelPath::from_names([name.clone()]),
                        Some(d) => d.join(name.clone()),
                    };
                    let Ok(path) = path else { continue };
                    let verdict = validate::<P>(path.clone(), RootLength::ZERO);
                    if verdict.errors().contains(&Problem::Ignored) {
                        continue;
                    }
                    if !verdict.errors().is_empty() || !matches!(meta.kind, Kind::File | Kind::Dir)
                    {
                        scan.skipped += 1;
                        continue;
                    }
                    let id = id_of(&meta);
                    let is_dir = meta.kind == Kind::Dir;
                    if is_dir {
                        queue.push((Some(id), Some(path.clone())));
                    }
                    scan.nodes.insert(
                        id,
                        Node {
                            parent,
                            name,
                            dir: is_dir,
                            size: meta.size,
                            mtime_ns: meta.mtime_ns,
                        },
                    );
                    paths.insert(id, path);
                    metas.insert(id, meta);
                }
            }
            self.scan = scan;
            self.paths = paths;
            self.metas = metas;
            Ok(&self.scan)
        }

        fn read(&self, id: FileId) -> Result<Vec<u8>, DiskError> {
            let meta = self.metas.get(&id).ok_or(DiskError::Unknown)?;
            if meta.size > MAX_INLINE {
                return Err(DiskError::TooLarge);
            }
            let file = self.root.open_read(&self.path(id)?).map_err(fs)?;
            let mut data = Vec::new();
            file.take(MAX_INLINE + 1)
                .read_to_end(&mut data)
                .map_err(|_| DiskError::Fs("fs.io", ErrorClass::Retryable))?;
            if data.len() as u64 > MAX_INLINE {
                return Err(DiskError::TooLarge);
            }
            Ok(data)
        }

        fn reader(&self, id: FileId) -> Result<File, DiskError> {
            self.root.open_read(&self.path(id)?).map_err(fs)
        }

        fn scratch(&mut self) -> Result<GuardedScratch, DiskError> {
            self.root.scratch().map(GuardedScratch).map_err(fs)
        }

        fn drop_scratch(&mut self, scratch: GuardedScratch) -> Result<(), DiskError> {
            self.root
                .drop_scratch(scratch.0)
                .map_err(|(e, _left)| fs(e))
        }

        fn scratch_tag(&self, scratch: &GuardedScratch) -> Vec<u8> {
            tag_of(scratch.0.temp_name(), scratch.0.ident())
        }

        fn reopen_scratch(&mut self, tag: &[u8]) -> Result<Option<GuardedScratch>, DiskError> {
            let unknown = DiskError::Fs("fs.scratch_tag", ErrorClass::Rejected);
            let split = tag.len().checked_sub(16).ok_or(unknown)?;
            let (name, numbers) = tag.split_at(split);
            let name = std::str::from_utf8(name).map_err(|_| unknown)?;
            let (dev, ino) = numbers.split_at(8);
            let ident = Ident {
                dev: u64::from_be_bytes(dev.try_into().map_err(|_| unknown)?),
                ino: u64::from_be_bytes(ino.try_into().map_err(|_| unknown)?),
            };
            self.root
                .reopen_scratch(name, ident)
                .map(|s| s.map(GuardedScratch))
                .map_err(fs)
        }

        fn holds(&self, name: &Name) -> bool {
            RelPath::from_names([name.clone()]).is_ok_and(|path| Self::valid(path).is_ok())
        }

        fn create_dir(&mut self, parent: Option<FileId>, name: &Name) -> Result<FileId, DiskError> {
            let path = self.child(parent, name)?;
            let placed = self.root.create_dir(&path).map_err(fs)?;
            let id = id_of(&placed.meta);
            self.paths.insert(id, path.relative().clone());
            self.metas.insert(id, placed.meta);
            Ok(id)
        }

        fn create_file(
            &mut self,
            parent: Option<FileId>,
            name: &Name,
            data: &mut dyn Read,
        ) -> Result<FileId, DiskError> {
            let path = self.child(parent, name)?;
            let placed = self.root.write_new(&path, data).map_err(fs)?;
            let id = id_of(&placed.meta);
            self.paths.insert(id, path.relative().clone());
            self.metas.insert(id, placed.meta);
            // Linux takes the time from the handle before the rename; Windows only after it.
            if cfg!(unix) {
                self.written.insert(id, placed.meta.mtime_ns);
            }
            Ok(id)
        }

        fn written_mtime(&self, id: FileId) -> Option<i128> {
            self.written.get(&id).copied()
        }

        fn replace(
            &mut self,
            id: FileId,
            expect: Sha256,
            data: &mut dyn Read,
            now: CivilDateTime,
        ) -> Result<Option<FileId>, DiskError> {
            let path = self.path(id)?;
            let ident = self.metas.get(&id).ok_or(DiskError::Unknown)?.ident;
            let staged = self.root.stage(&path, data).map_err(fs)?;
            let displaced = match self.root.commit_replace(staged, ident) {
                Ok(d) => d,
                Err(Failure::NotDone(e, staged)) => {
                    if let Err(held) = self.root.discard(staged) {
                        self.keep(held.displaced, &path, now)?;
                    }
                    return match e {
                        GuardError::Raced | GuardError::NotFound => Ok(None),
                        other => Err(fs(other)),
                    };
                }
                Err(Failure::Held(held)) => {
                    self.keep(held.displaced, &path, now)?;
                    return Ok(None);
                }
                // Ours is in place; what it displaced was removed by someone else.
                Err(Failure::Vanished(_)) => {
                    let placed = self.root.stat(&path).map_err(fs)?;
                    return Ok(placed.map(|m| {
                        let new = id_of(&m);
                        self.paths.insert(new, path.relative().clone());
                        self.metas.insert(new, m);
                        new
                    }));
                }
            };
            // ADR-003 §7 step 3: the version moved aside must be the one sync expected.
            let matches = displaced
                .old()
                .ok()
                .and_then(|mut f| sha256_of(&mut f).ok())
                == Some(expect);
            if matches {
                if let Err(held) = self.root.trash_displaced(&self.bin, displaced, &path, now) {
                    // Not trashed: kept next to the new version instead, never dropped.
                    self.keep(held.displaced, &path, now)?;
                }
                let placed = self
                    .root
                    .stat(&path)
                    .map_err(fs)?
                    .ok_or(DiskError::Changed)?;
                let new = id_of(&placed);
                self.paths.insert(new, path.relative().clone());
                self.metas.insert(new, placed);
                return Ok(Some(new));
            }
            match self.root.rollback(displaced) {
                Ok(Rollback::Done) => Ok(None),
                Ok(Rollback::Kept(d)) => self.keep(d, &path, now).map(|()| None),
                Err(held) => self.keep(held.displaced, &path, now).map(|()| None),
            }
        }

        fn rename(
            &mut self,
            id: FileId,
            parent: Option<FileId>,
            name: &Name,
        ) -> Result<(), DiskError> {
            let from = self.path(id)?;
            let to = self.child(parent, name)?;
            self.root.rename(&from, &to).map_err(fs)?;
            // The entry and everything under it now live under the new path.
            let (old, new) = (from.relative(), to.relative());
            let depth = old.names().len();
            for path in self.paths.values_mut() {
                if path.names().len() >= depth && path.names().take(depth).eq(old.names()) {
                    let rest = path.names().skip(depth).cloned();
                    *path = RelPath::from_names(new.names().cloned().chain(rest))
                        .map_err(|_| DiskError::Name)?;
                }
            }
            Ok(())
        }

        fn trash(
            &mut self,
            id: FileId,
            expect: Option<Sha256>,
            now: CivilDateTime,
        ) -> Result<(), DiskError> {
            let path = self.path(id)?;
            let meta = *self.metas.get(&id).ok_or(DiskError::Unknown)?;
            if meta.kind == Kind::File {
                let mut file = self.reader(id)?;
                let hash = sha256_of(&mut file)
                    .map_err(|_| DiskError::Fs("fs.io", ErrorClass::Retryable))?;
                let current = self.root.stat(&path).map_err(fs)?;
                if Some(hash) != expect
                    || current.map(|m| (m.size, m.mtime_ns)) != Some((meta.size, meta.mtime_ns))
                {
                    return Err(DiskError::Changed);
                }
            } else {
                // A name the listing cannot show still counts (security review of GW, M2).
                let listing = self.root.list(Some(&path)).map_err(fs)?;
                if !listing.entries.is_empty() || listing.not_utf8 > 0 {
                    return Err(DiskError::NotEmpty);
                }
            }
            self.root
                .trash(&self.bin, &path, meta.ident, now)
                .map_err(fs)?;
            self.paths.remove(&id);
            self.metas.remove(&id);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_have_stable_codes_and_classes() {
        let all = [
            DiskError::Fs("fs.io", ErrorClass::Retryable),
            DiskError::Unknown,
            DiskError::Exists,
            DiskError::Changed,
            DiskError::TooLarge,
            DiskError::Name,
            DiskError::NotEmpty,
        ];
        let codes: BTreeSet<_> = all.iter().map(|e| e.to_string()).collect();
        assert_eq!(codes.len(), all.len());
        assert_eq!(all[0].class(), ErrorClass::Retryable);
        assert_eq!(DiskError::Changed.class(), ErrorClass::Retryable);
        assert_eq!(DiskError::Exists.class(), ErrorClass::Retryable);
        assert_eq!(DiskError::NotEmpty.class(), ErrorClass::Rejected);
    }

    #[test]
    fn scans_answer_by_parent_and_name() {
        let node = |parent, name: &str, dir| Node {
            parent,
            name: Name::parse(name).unwrap(),
            dir,
            size: 0,
            mtime_ns: 0,
        };
        let (d, f) = (FileId { dev: 1, ino: 2 }, FileId { dev: 1, ino: 3 });
        let scan = Scan {
            nodes: [(d, node(None, "d", true)), (f, node(Some(d), "f", false))].into(),
            ..Scan::default()
        };
        assert_eq!(scan.lookup(None, "d"), Some(d));
        assert_eq!(scan.lookup(Some(d), "f"), Some(f));
        assert_eq!(scan.lookup(None, "f"), None);
        assert_eq!(scan.children(Some(d)).count(), 1);
    }
}
