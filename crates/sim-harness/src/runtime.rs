//! S-OQ7 (D48): the real member engine, hub and links of `core-runtime` on the fake file system,
//! over the in-memory depot with injectable faults and real keys. What the driver in `lib.rs`
//! stands in for (scanner, transfer, runtime) is the product code here; invariants are judged
//! from the fake disks as before.
use crate::{
    UserOp, apply,
    fs::{FakeFs, Fold, FsError, Inode, ROOT},
};
use cpfs_channel::memory::{Fault, MemoryChannel, MemoryDepot, Op};
use cpfs_core_runtime::{
    Disk, DiskError, FileId, Fleet, Hub, Link, Member, Node, RuntimeError, Scan, sha256,
};
use cpfs_core_types::{
    CivilDateTime, Classify, DeviceId, DeviceKind, ErrorClass, FakeClock, MonoTime, SyncItemId,
    WallTime,
};
use cpfs_identity_crypto::{
    EpochKey, Identity, Member as TrustMember, MemberStatus, Scope, TrustState, sign_trust_list,
};
use cpfs_index::{Sha256, Store};
use cpfs_path_model::{Android, Linux, Name, RelPath, RootLength, Windows, validate};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
    path::PathBuf,
    time::Duration,
};

/// The item every runtime world syncs.
pub const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

fn id_of(inode: Inode) -> FileId {
    FileId { dev: 0, ino: inode }
}

fn inode_of(parent: Option<FileId>) -> Inode {
    parent.map_or(ROOT, |p| p.ino)
}

fn tag_bytes(tag: u32) -> Vec<u8> {
    tag.to_be_bytes().to_vec()
}

fn fs_error(e: FsError) -> DiskError {
    match e {
        FsError::Exists => DiskError::Exists,
        FsError::NotFound | FsError::NotADir => DiskError::Changed,
    }
}

/// A `Disk` over a fake file system: content is the 4-byte version tag, and the tag stands for
/// the mtime too (an edit always changes it). Names follow the rules of the device's file
/// system: Windows and Android refuse FAT-style names (ADR-006 §3).
pub struct SimDisk {
    pub fs: FakeFs,
    scan: Scan,
    kind: DeviceKind,
}

impl SimDisk {
    pub fn new(kind: DeviceKind) -> Self {
        let fold = match kind {
            DeviceKind::Ubuntu => Fold::Exact,
            DeviceKind::Windows | DeviceKind::Android => Fold::Upcase,
        };
        Self {
            fs: FakeFs::new(fold),
            scan: Scan::default(),
            kind,
        }
    }

    /// `name` is one this device's file system can hold.
    fn valid(&self, name: &str) -> bool {
        let Ok(path) = RelPath::parse(name) else {
            return false;
        };
        let errors = match self.kind {
            DeviceKind::Ubuntu => validate::<Linux>(path, RootLength::ZERO).errors().len(),
            DeviceKind::Windows => validate::<Windows>(path, RootLength::ZERO).errors().len(),
            DeviceKind::Android => validate::<Android>(path, RootLength::ZERO).errors().len(),
        };
        errors == 0
    }

    fn checked(&self, name: &Name) -> Result<(), DiskError> {
        if self.valid(name.as_str()) {
            Ok(())
        } else {
            Err(DiskError::Name)
        }
    }

    fn data(&self, id: FileId) -> Result<u32, DiskError> {
        let node = self.fs.node(id.ino).ok_or(DiskError::Unknown)?;
        node.data.ok_or(DiskError::Changed)
    }

    fn take_tag(data: &mut dyn Read) -> Result<u32, DiskError> {
        let mut bytes = Vec::new();
        data.read_to_end(&mut bytes)
            .map_err(|_| DiskError::Fs("fs.io", ErrorClass::Retryable))?;
        let four: [u8; 4] = bytes.try_into().map_err(|_| DiskError::TooLarge)?;
        Ok(u32::from_be_bytes(four))
    }
}

impl Disk for SimDisk {
    type Scratch = Cursor<Vec<u8>>;
    type Reader = Cursor<Vec<u8>>;

    fn scan(&mut self) -> Result<&Scan, DiskError> {
        let mut scan = Scan::default();
        let mut queue = vec![ROOT];
        while let Some(dir) = queue.pop() {
            for inode in self.fs.children(dir) {
                let Some(node) = self.fs.node(inode) else {
                    continue;
                };
                let Ok(name) = Name::parse(&node.name) else {
                    scan.skipped += 1;
                    continue;
                };
                if node.dir {
                    queue.push(inode);
                }
                scan.nodes.insert(
                    id_of(inode),
                    Node {
                        parent: (dir != ROOT).then(|| id_of(dir)),
                        name,
                        dir: node.dir,
                        size: if node.dir { 0 } else { 4 },
                        mtime_ns: i128::from(node.data.unwrap_or(0)),
                    },
                );
            }
        }
        self.scan = scan;
        Ok(&self.scan)
    }

    fn read(&self, id: FileId) -> Result<Vec<u8>, DiskError> {
        self.data(id).map(tag_bytes)
    }

    fn reader(&self, id: FileId) -> Result<Cursor<Vec<u8>>, DiskError> {
        self.read(id).map(Cursor::new)
    }

    fn scratch(&mut self) -> Result<Cursor<Vec<u8>>, DiskError> {
        Ok(Cursor::new(Vec::new()))
    }

    fn drop_scratch(&mut self, _scratch: Cursor<Vec<u8>>) -> Result<(), DiskError> {
        Ok(())
    }

    /// Working files live in memory: none outlives the process.
    fn scratch_tag(&self, _scratch: &Cursor<Vec<u8>>) -> Vec<u8> {
        Vec::new()
    }

    fn reopen_scratch(&mut self, _tag: &[u8]) -> Result<Option<Cursor<Vec<u8>>>, DiskError> {
        Ok(None)
    }

    fn holds(&self, name: &Name) -> bool {
        self.valid(name.as_str())
    }

    fn create_dir(&mut self, parent: Option<FileId>, name: &Name) -> Result<FileId, DiskError> {
        self.checked(name)?;
        self.fs
            .create(inode_of(parent), name.as_str(), None)
            .map(id_of)
            .map_err(fs_error)
    }

    fn create_file(
        &mut self,
        parent: Option<FileId>,
        name: &Name,
        data: &mut dyn Read,
    ) -> Result<FileId, DiskError> {
        self.checked(name)?;
        let tag = Self::take_tag(data)?;
        self.fs
            .create(inode_of(parent), name.as_str(), Some(tag))
            .map(id_of)
            .map_err(fs_error)
    }

    fn replace(
        &mut self,
        id: FileId,
        expect: Sha256,
        data: &mut dyn Read,
        _now: CivilDateTime,
    ) -> Result<Option<FileId>, DiskError> {
        let tag = Self::take_tag(data)?;
        match self.data(id) {
            Ok(old) if sha256(&tag_bytes(old)) == expect => {
                self.fs.replace(id.ino, tag).map_err(fs_error)?;
                Ok(Some(id))
            }
            // The user's version stays.
            Ok(_) | Err(DiskError::Changed | DiskError::Unknown) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn rename(&mut self, id: FileId, parent: Option<FileId>, name: &Name) -> Result<(), DiskError> {
        self.checked(name)?;
        self.fs
            .rename(id.ino, inode_of(parent), name.as_str())
            .map_err(fs_error)
    }

    fn trash(
        &mut self,
        id: FileId,
        expect: Option<Sha256>,
        _now: CivilDateTime,
    ) -> Result<(), DiskError> {
        let node = self.fs.node(id.ino).ok_or(DiskError::Unknown)?;
        if node.dir {
            if !self.fs.children(id.ino).is_empty() {
                return Err(DiskError::NotEmpty);
            }
        } else if node.data.map(|t| sha256(&tag_bytes(t))) != expect {
            return Err(DiskError::Changed);
        }
        self.fs.trash(id.ino).map_err(fs_error)
    }
}

fn identity(n: usize) -> Identity {
    let b = u8::try_from(n + 1).unwrap_or(1);
    Identity::from_secrets([b; 32], [b.wrapping_add(100); 32])
}

/// One device of a runtime world: its store and member (absent while "crashed").
struct RtDevice {
    kind: DeviceKind,
    state: PathBuf,
    store: Option<Store>,
    member: Option<Member<MemoryChannel, SimDisk>>,
    disk: Option<SimDisk>,
}

/// Devices running the real runtime, a hub (device 0 is the trust root and the hub), and the
/// in-memory depot.
pub struct RuntimeWorld {
    _dir: tempfile::TempDir,
    /// Where new state folders go (index loss starts a device on a fresh one).
    base: PathBuf,
    /// State folders made so far, for fresh names.
    states: usize,
    pub depot: MemoryDepot,
    fleet: Fleet,
    hub: Hub<MemoryChannel>,
    hub_store: Store,
    devices: Vec<RtDevice>,
    clock: FakeClock,
    runtime: tokio::runtime::Runtime,
    devices_ids: Vec<(DeviceId, DeviceKind)>,
}

fn fail(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl RuntimeWorld {
    /// `kinds[0]` must be `Ubuntu` (the trust root, D5').
    pub fn new(kinds: &[DeviceKind]) -> Result<Self, String> {
        let dir = tempfile::tempdir().map_err(fail)?;
        let root = identity(0);
        let mut members: Vec<TrustMember> = kinds
            .iter()
            .enumerate()
            .map(|(n, kind)| TrustMember {
                public: identity(n).public(),
                kind: *kind,
                status: MemberStatus::Active,
            })
            .collect();
        members.sort_by_key(|m| *m.public.device_id().as_bytes());
        let mut trust = TrustState::for_root(&root);
        let list = sign_trust_list(&root, &trust, &members).map_err(fail)?;
        trust.apply(&list).map_err(fail)?;
        let mut fleet = Fleet::new(root.public(), trust);
        let root_id = root.public().device_id();
        let key = EpochKey::from_bytes(root_id, Scope::Item(ITEM), 1, [9; 32]).map_err(fail)?;
        fleet.add_key(Scope::Item(ITEM), 1, key);
        fleet.set_hub(ITEM, 1, root_id);
        let depot = MemoryDepot::new(root_id);
        let hub_dir = dir.path().join("hub");
        std::fs::create_dir(&hub_dir).map_err(fail)?;
        let hub_store = Store::open(&hub_dir).map_err(fail)?;
        let devices_ids: Vec<(DeviceId, DeviceKind)> = kinds
            .iter()
            .enumerate()
            .map(|(n, k)| (identity(n).public().device_id(), *k))
            .collect();
        let hub = Hub::new(
            depot.handle(root_id),
            identity(0),
            ITEM,
            1,
            1,
            &devices_ids,
            &hub_store,
        )
        .map_err(fail)?;
        let mut devices = Vec::new();
        for (n, kind) in kinds.iter().enumerate() {
            let state = dir.path().join(format!("device-{n}"));
            std::fs::create_dir(&state).map_err(fail)?;
            devices.push(RtDevice {
                kind: *kind,
                state,
                store: None,
                member: None,
                disk: Some(SimDisk::new(*kind)),
            });
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(fail)?;
        let clock = FakeClock::new(
            WallTime::new(1_760_000_000_000, 0).map_err(fail)?,
            MonoTime::from_elapsed(Duration::ZERO),
        );
        let base = dir.path().to_path_buf();
        let mut world = Self {
            states: kinds.len(),
            base,
            _dir: dir,
            depot,
            fleet,
            hub,
            hub_store,
            devices,
            clock,
            runtime,
            devices_ids,
        };
        for n in 0..world.devices.len() {
            world.start(n)?;
        }
        Ok(world)
    }

    fn start(&mut self, n: usize) -> Result<(), String> {
        let device = self.devices_ids[n].0;
        let d = &mut self.devices[n];
        let store = Store::open(&d.state).map_err(fail)?;
        let disk = d.disk.take().ok_or("no disk")?;
        let link = Link::new(self.depot.handle(device), identity(n), ITEM, 1);
        d.member = Some(Member::open(link, disk, device, d.kind, &store).map_err(fail)?);
        d.store = Some(store);
        Ok(())
    }

    /// The device's process stops (between rounds) and starts again from its index; the disk
    /// stays as it was.
    pub fn crash(&mut self, n: usize) -> Result<(), String> {
        let d = &mut self.devices[n];
        let member = d.member.take().ok_or("not running")?;
        d.disk = Some(member.into_disk());
        d.store = None;
        self.start(n)
    }

    /// The device loses its index (state folder gone, disk kept) and starts on a fresh one:
    /// what it holds must be found again, never taken as deleted (I9).
    pub fn lose_index(&mut self, n: usize) -> Result<(), String> {
        self.states += 1;
        let state = self.base.join(format!("device-{n}-again-{}", self.states));
        std::fs::create_dir(&state).map_err(fail)?;
        let d = &mut self.devices[n];
        let member = d.member.take().ok_or("not running")?;
        d.disk = Some(member.into_disk());
        d.store = None;
        d.state = state;
        self.start(n)
    }

    /// The hub's process stops between rounds and starts again from its store.
    pub fn crash_hub(&mut self) -> Result<(), String> {
        let hub_dir = self.base.join("hub");
        let root = identity(0);
        // A scratch store takes the place of the hub's, so that one closes (its writer lock
        // goes) before it is opened again.
        let scratch = self.base.join("hub-scratch");
        std::fs::create_dir_all(&scratch).map_err(fail)?;
        self.hub_store = Store::open(&scratch).map_err(fail)?;
        let store = Store::open(&hub_dir).map_err(fail)?;
        self.hub = Hub::new(
            self.depot.handle(root.public().device_id()),
            root,
            ITEM,
            1,
            1,
            &self.devices_ids,
            &store,
        )
        .map_err(fail)?;
        self.hub_store = store;
        Ok(())
    }

    pub fn fs(&mut self, n: usize) -> Option<&mut FakeFs> {
        let d = self.devices.get_mut(n)?;
        Some(&mut d.member.as_mut()?.disk_mut().fs)
    }

    /// Each device's tree, pending proposals and findings: what a failure report shows.
    pub fn describe(&mut self) -> String {
        let mut out = String::new();
        for n in 0..self.devices.len() {
            let tree = self.fs(n).map(|fs| fs.tree()).unwrap_or_default();
            let (pending, progressed) = self.devices[n]
                .member
                .as_ref()
                .map_or((0, false), |m| (m.pending(), m.progressed()));
            out.push_str(&format!(
                "\ndevice {n}: {tree:?} pending {pending} progress {progressed} findings {:?}",
                self.findings(n)
            ));
        }
        out
    }

    /// What device `n`'s member hands to the user, sorted.
    pub fn findings(&self, n: usize) -> Vec<String> {
        self.devices
            .get(n)
            .and_then(|d| d.member.as_ref())
            .map(|m| m.findings.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Applies a user operation; `false` when the disk refused it.
    pub fn user(&mut self, n: usize, op: &UserOp) -> bool {
        self.fs(n).is_some_and(|fs| apply(fs, op))
    }

    /// The next `op` of device `n` against the depot fails this way, once.
    pub fn fault(&self, n: usize, op: Op, fault: Fault) {
        self.depot.inject(self.devices_ids[n].0, op, fault);
    }

    /// One round of device `n`. A failed round is normal under faults; only errors that are
    /// not about the depot or the network are returned.
    pub fn sync(&mut self, n: usize) -> Result<bool, String> {
        let d = &mut self.devices[n];
        let (Some(member), Some(store)) = (d.member.as_mut(), d.store.as_mut()) else {
            return Err("not running".into());
        };
        let round = self
            .runtime
            .block_on(member.sync(store, &self.fleet, &self.clock));
        match round {
            Ok(busy) => Ok(busy),
            Err(e) if tolerated(&e) => Ok(true),
            Err(e) => Err(format!("device {n}: {e}")),
        }
    }

    /// One round of the hub.
    pub fn hub(&mut self) -> Result<bool, String> {
        let round = self.runtime.block_on(self.hub.round(
            &mut self.hub_store,
            &self.fleet,
            &self.clock,
        ));
        match round {
            Ok(r) => Ok(r.events > 0 || r.segments > 0),
            Err(e) if tolerated(&e) => Ok(true),
            Err(e) => Err(format!("hub: {e}")),
        }
    }

    /// Rounds of every device and the hub until a whole round changes nothing.
    pub fn settle(&mut self, limit: usize) -> Result<usize, String> {
        for round in 1..=limit {
            let mut busy = false;
            for n in 0..self.devices.len() {
                busy |= self.sync(n)?;
                busy |= self.hub()?;
            }
            if !busy {
                return Ok(round);
            }
        }
        Err("no convergence".into())
    }

    /// I1 (same tree everywhere), I2 (no version lost), nothing left at a temporary name, and
    /// nothing the member had to hand to the user.
    pub fn violations(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let trees: Vec<BTreeMap<String, Option<u32>>> = (0..self.devices.len())
            .filter_map(|n| self.fs(n).map(|fs| fs.tree()))
            .collect();
        if let Some(first) = trees.first() {
            for (n, tree) in trees.iter().enumerate().skip(1) {
                if tree != first {
                    out.push(format!(
                        "I1: device 0 has {first:?}, device {n} has {tree:?}"
                    ));
                }
            }
        }
        for n in 0..self.devices.len() {
            let Some(member) = self.devices[n].member.as_ref() else {
                continue;
            };
            let fs = &member.disk().fs;
            let lost = fs.lost_versions();
            if !lost.is_empty() {
                out.push(format!("I2: device {n} lost {lost:?}"));
            }
            if let Some(temp) = fs.tree().keys().find(|p| p.contains("~cpfs-aside-")) {
                out.push(format!("device {n}: left at a temporary name: {temp}"));
            }
            out.extend(
                member
                    .findings
                    .iter()
                    .map(|f| format!("device {n}: finding {f}")),
            );
        }
        out
    }
}

/// Depot and network failures are what the faults inject: the next rounds redo the work. A full
/// depot needs the user, who frees space; the run goes on as after that.
fn tolerated(e: &RuntimeError) -> bool {
    e.class() == ErrorClass::Retryable
        || matches!(e, RuntimeError::Transfer(_))
        || e.code() == "channel.storage_full"
}
