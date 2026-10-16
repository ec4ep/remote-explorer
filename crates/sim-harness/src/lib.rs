//! Deterministic simulation of members and a hub (SPEC.md §6.3), used by tests only.
//!
//! The hub runs the real `arbitrate`; each member runs a small driver around the real
//! `reconcile`, `on_accept` and `on_reject` over a fake file system ([`fs`]). The driver is
//! test code standing in for scanner, transfer and runtime: invariants are judged from the fake
//! file systems (what is really on each disk), never from the engine's own state.
#![forbid(unsafe_code)]

pub mod fs;
pub mod runtime;

use cpfs_core_types::{CivilDateTime, DeviceId, DeviceKind};
use cpfs_index::{
    Batch, BatchId, BlobId, Canonical, Content, EntryId, EntryKind, EntryState, Event, ModelError,
    Op, Proposal, ProposalId, Sha256, Status, Synced,
};
use cpfs_path_model::{Name, NameKey, ParseError, conflict_name};
use cpfs_sync_engine::{
    AfterReject, ContentStep, Disk, EngineError, Members, NameStep, Observed, arbitrate, on_accept,
    on_reject, reconcile, unseen,
};
use fs::{FakeFs, Fold, FsError, Inode, ROOT};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub enum SimError {
    Model(ModelError),
    Engine(EngineError),
    Name(ParseError),
    Fs(FsError),
    /// The simulation itself is inconsistent (a bug in the driver or the scenario).
    Driver(&'static str),
}
impl From<ModelError> for SimError {
    fn from(error: ModelError) -> Self {
        Self::Model(error)
    }
}
impl From<EngineError> for SimError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}
impl From<ParseError> for SimError {
    fn from(error: ParseError) -> Self {
        Self::Name(error)
    }
}
impl From<FsError> for SimError {
    fn from(error: FsError) -> Self {
        Self::Fs(error)
    }
}

/// Content of version `tag`: hash and blob id carry the tag, so the disk and the canonical state
/// can be compared without real bytes.
pub fn content(tag: u32) -> Content {
    let mut bytes = [0; 32];
    bytes[..4].copy_from_slice(&tag.to_be_bytes());
    Content {
        blob: BlobId::from_bytes(bytes),
        sha256: Sha256::from_bytes(bytes),
        size: 1,
        mtime_ms: 0,
    }
}
fn sha(tag: u32) -> Sha256 {
    content(tag).sha256
}
fn tag_of(content: &Content) -> u32 {
    let b = content.sha256.as_bytes();
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn hub_time() -> Result<CivilDateTime, SimError> {
    CivilDateTime::new(2026, 10, 15, 9, 30, 0).map_err(|_| SimError::Driver("hub time"))
}

pub struct Hub {
    pub state: Canonical,
    pub log: Vec<Event>,
    members: Members,
}

impl Hub {
    fn receive(&mut self, batch: &Batch) -> Result<(), SimError> {
        let events = arbitrate(&mut self.state, batch, &self.members, hub_time()?)?;
        self.log.extend(events);
        Ok(())
    }
}

/// One member: its disk, its replica of the canonical state (layer a), layer (b), and the
/// identity map a scanner keeps (file id ↔ entry).
pub struct Device {
    pub id: DeviceId,
    pub kind: DeviceKind,
    pub fs: FakeFs,
    replica: Canonical,
    read: usize,
    synced: BTreeMap<EntryId, Synced>,
    inode_of: BTreeMap<EntryId, Inode>,
    entry_of: BTreeMap<Inode, EntryId>,
    flying: BTreeMap<ProposalId, Proposal>,
    /// Entries moved aside to a temporary name to free a place another entry needs; the scanner
    /// still reports them at the place they had (ADR-003 §7: a journaled two-step move).
    staged: BTreeMap<Inode, (Inode, String)>,
    counter: u64,
    number: u8,
    /// A step ran or had to wait this round: the device is not settled.
    progress: bool,
    /// Anything the driver could not handle automatically (holds, rebuilds, batch rejects).
    pub findings: Vec<String>,
}

impl Device {
    fn new(number: u8, kind: DeviceKind) -> Self {
        let fold = match kind {
            DeviceKind::Ubuntu => Fold::Exact,
            DeviceKind::Windows | DeviceKind::Android => Fold::Upcase,
        };
        Self {
            id: DeviceId::from_bytes([number; 32]),
            kind,
            fs: FakeFs::new(fold),
            replica: Canonical::new(),
            read: 0,
            synced: BTreeMap::new(),
            inode_of: BTreeMap::new(),
            entry_of: BTreeMap::new(),
            flying: BTreeMap::new(),
            staged: BTreeMap::new(),
            counter: 0,
            number,
            progress: false,
            findings: Vec::new(),
        }
    }

    fn fresh(&mut self) -> [u8; 16] {
        self.counter += 1;
        let mut bytes = [0; 16];
        bytes[0] = self.number;
        bytes[8..].copy_from_slice(&self.counter.to_be_bytes());
        bytes
    }

    fn map(&mut self, inode: Inode, entry: EntryId) {
        self.inode_of.insert(entry, inode);
        self.entry_of.insert(inode, entry);
    }

    fn unmap(&mut self, entry: EntryId) {
        if let Some(inode) = self.inode_of.remove(&entry) {
            self.entry_of.remove(&inode);
        }
    }

    /// The inode where entry `parent` sits on this disk; `None` (the item root) is the fs root.
    fn dir_inode(&self, parent: Option<EntryId>) -> Option<Inode> {
        match parent {
            None => Some(ROOT),
            Some(entry) => self.inode_of.get(&entry).copied(),
        }
    }

    /// One sync round: read new canonical events, reconcile every entry, propose local changes.
    /// Returns whether anything happened.
    pub fn sync(&mut self, hub: &mut Hub) -> Result<bool, SimError> {
        self.progress = false;
        let mut busy = self.pull(hub)?;
        let mut proposals = self.reconcile_all()?;
        proposals.extend(self.new_items()?);
        if !proposals.is_empty() {
            busy = true;
            let batch = Batch {
                id: BatchId::from_bytes(self.fresh()),
                device: self.id,
                applied_seq: self.replica.head(),
                proposals: proposals.clone(),
            };
            for proposal in proposals {
                self.flying.insert(proposal.id, proposal);
            }
            hub.receive(&batch)?;
        }
        Ok(busy || self.progress || !self.flying.is_empty())
    }

    fn pull(&mut self, hub: &Hub) -> Result<bool, SimError> {
        let new: Vec<Event> = hub.log.get(self.read..).unwrap_or_default().to_vec();
        self.read = hub.log.len();
        for event in &new {
            self.replica.apply(event)?;
            self.own_result(event)?;
        }
        Ok(!new.is_empty())
    }

    fn own_result(&mut self, event: &Event) -> Result<(), SimError> {
        match event {
            Event::Accept {
                proposal,
                state,
                requested_name,
                ..
            } => {
                if let Some(p) = self.flying.remove(proposal) {
                    let next = on_accept(
                        self.synced.get(&p.entry),
                        &p,
                        state,
                        requested_name.as_ref(),
                    );
                    self.synced.insert(p.entry, next);
                }
            }
            Event::Reject {
                proposal,
                code,
                existing,
                ..
            } => {
                if let Some(p) = self.flying.remove(proposal) {
                    let existing = existing
                        .and_then(|id| self.replica.entry(&id).cloned().map(|state| (id, state)));
                    let after = on_reject(
                        self.synced.get(&p.entry),
                        &p,
                        *code,
                        existing.as_ref().map(|(id, state)| (*id, state)),
                    );
                    self.after_reject(&p, after)?;
                }
            }
            Event::BatchReject { device, code, .. } if *device == self.id => {
                self.findings.push(format!("batch reject {}", code.code()));
            }
            _ => {}
        }
        Ok(())
    }

    fn after_reject(&mut self, p: &Proposal, after: AfterReject) -> Result<(), SimError> {
        match after {
            AfterReject::KeepAsConflict => {
                // The user may have deleted or moved the file away meanwhile: nothing to keep.
                if let Some(inode) = self.inode_of.get(&p.entry).copied()
                    && self.fs.node(inode).is_some()
                {
                    self.keep_as_conflict(inode)?;
                }
                self.unmap(p.entry);
                self.synced.remove(&p.entry);
            }
            AfterReject::Refetch | AfterReject::Recreate => {
                self.unmap(p.entry);
                self.synced.remove(&p.entry);
            }
            AfterReject::Synced(next) => {
                self.synced.insert(p.entry, next);
            }
            AfterReject::Join { entry, synced } => {
                let inode = self.inode_of.get(&p.entry).copied();
                self.unmap(p.entry);
                // Joined to an entry this disk already holds elsewhere (waiting to move): two
                // local items cannot be one entry, so the local item goes out again as a new one,
                // and the hub, seeing the entry on this disk, gives it a conflict name.
                if let Some(inode) = inode
                    && !self.inode_of.contains_key(&entry)
                {
                    self.map(inode, entry);
                    self.synced.insert(entry, synced);
                }
            }
            AfterReject::Rebuild => self.findings.push("rebuild".into()),
            AfterReject::Hold(code) => self.findings.push(format!("hold {}", code.code())),
        }
        Ok(())
    }

    /// ADR-003 §6: the losing local version moves to a conflict name and becomes a new item.
    fn keep_as_conflict(&mut self, inode: Inode) -> Result<(), SimError> {
        let node = self.fs.node(inode).cloned().ok_or(FsError::NotFound)?;
        // A file moved aside to a temporary name keeps its real place for this.
        let (parent, logical) = self
            .staged
            .remove(&inode)
            .unwrap_or((node.parent, node.name));
        let taken: BTreeSet<String> = self
            .fs
            .children(parent)
            .into_iter()
            .filter_map(|i| self.fs.node(i))
            .filter_map(|n| Name::parse(&n.name).ok())
            .map(|n| NameKey::of(&n).as_str().to_owned())
            .collect();
        let name = conflict_name(&Name::parse(&logical)?, self.kind, hub_time()?, |key| {
            taken.contains(key.as_str())
        })
        .map_err(|_| SimError::Driver("conflict name"))?;
        self.fs.rename(inode, parent, name.as_str())?;
        Ok(())
    }

    /// What the scanner sees for `entry`.
    fn observe(&mut self, entry: EntryId) -> Disk {
        let Some(inode) = self.inode_of.get(&entry).copied() else {
            return Disk::Absent;
        };
        let Some(mut node) = self.fs.node(inode).cloned() else {
            self.unmap(entry);
            return Disk::Absent;
        };
        if let Some((parent, name)) = self.staged.get(&inode) {
            (node.parent, node.name) = (*parent, name.clone());
        }
        let parent = if node.parent == ROOT {
            None
        } else {
            match self.entry_of.get(&node.parent) {
                Some(parent) => Some(*parent),
                // Moved under a directory sync does not know yet: wait for that one.
                None => return Disk::Unknown,
            }
        };
        let (Ok(name), kind) = (
            Name::parse(&node.name),
            if node.dir {
                EntryKind::Dir
            } else {
                EntryKind::File
            },
        ) else {
            return Disk::Unknown;
        };
        Disk::Present(Observed {
            kind,
            parent,
            name,
            sha256: node.data.map(sha),
        })
    }

    fn depth(&self, entry: EntryId) -> usize {
        let mut depth = 0;
        let mut at = self.replica.entry(&entry).and_then(|s| s.parent);
        while let Some(parent) = at {
            depth += 1;
            at = self.replica.entry(&parent).and_then(|s| s.parent);
            if depth > 64 {
                break;
            }
        }
        depth
    }

    fn reconcile_all(&mut self) -> Result<Vec<Proposal>, SimError> {
        let mut entries: BTreeSet<EntryId> = self.synced.keys().copied().collect();
        entries.extend(self.inode_of.keys().copied());
        entries.extend(
            self.replica
                .entries()
                .filter(|(_, s)| s.status == Status::Live)
                .map(|(id, _)| *id),
        );
        // Parents are placed before children; deletes go children first.
        let mut order: Vec<EntryId> = entries.into_iter().collect();
        order.sort_by_key(|entry| self.depth(*entry));
        let mut proposals = Vec::new();
        let mut removes = Vec::new();
        for entry in order {
            let in_flight = self.flying.values().any(|p| p.entry == entry);
            let disk = self.observe(entry);
            let canonical = self.replica.entry(&entry).cloned();
            let plan = reconcile(
                canonical.as_ref(),
                self.synced.get(&entry),
                &disk,
                in_flight,
            );
            if let ContentStep::Remove { expect } = plan.content {
                removes.push((entry, expect));
            } else {
                self.content_step(entry, canonical.as_ref(), plan.content, &mut proposals)?;
            }
            self.name_step(entry, canonical.as_ref(), plan.name, &mut proposals)?;
        }
        for (entry, expect) in removes.into_iter().rev() {
            self.remove(entry, expect)?;
        }
        self.unstage();
        // A directory delete goes after its children's (ADR-003 §5.1).
        proposals.sort_by_key(|p| {
            std::cmp::Reverse(matches!(p.op, Op::Delete).then(|| self.depth(p.entry)))
        });
        Ok(proposals)
    }

    fn proposal(&mut self, entry: EntryId, op: Op, bases: (u64, u64, u64)) -> Proposal {
        let mut id = [0; 32];
        id[..16].copy_from_slice(&self.fresh());
        Proposal {
            id: ProposalId::from_bytes(id),
            entry,
            op,
            base_content: bases.0,
            base_exist: bases.1,
            base_name: bases.2,
        }
    }

    fn content_step(
        &mut self,
        entry: EntryId,
        canonical: Option<&EntryState>,
        step: ContentStep,
        proposals: &mut Vec<Proposal>,
    ) -> Result<(), SimError> {
        let name_seq = self.synced.get(&entry).map_or(0, |s| s.name_seq);
        self.progress |= !matches!(step, ContentStep::None | ContentStep::Wait);
        match step {
            ContentStep::None | ContentStep::Wait | ContentStep::Remove { .. } => {}
            ContentStep::ProposeEdit {
                sha256,
                base_content,
                base_exist,
            } => {
                let b = sha256.as_bytes();
                let tag = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                let op = Op::Edit {
                    content: content(tag),
                };
                proposals.push(self.proposal(entry, op, (base_content, base_exist, name_seq)));
            }
            ContentStep::ProposeDelete {
                base_content,
                base_exist,
            } => {
                proposals.push(self.proposal(
                    entry,
                    Op::Delete,
                    (base_content, base_exist, name_seq),
                ));
            }
            ContentStep::Fetch { content, expect } => {
                let state = canonical.ok_or(SimError::Driver("fetch without state"))?;
                match self.inode_of.get(&entry).copied() {
                    Some(inode) => {
                        let on_disk = self.fs.node(inode).and_then(|n| n.data).map(sha);
                        if on_disk == expect {
                            self.fs.replace(inode, tag_of(&content))?;
                            if let Some(synced) = self.synced.get_mut(&entry) {
                                synced.take_content(state);
                            }
                        }
                    }
                    None => self.place(entry, state, Some(tag_of(&content)))?,
                }
            }
            ContentStep::MakeDir => {
                let state = canonical.ok_or(SimError::Driver("mkdir without state"))?;
                if !self.inode_of.contains_key(&entry) {
                    self.place(entry, state, None)?;
                } else if let Some(synced) = self.synced.get_mut(&entry) {
                    synced.take_content(state);
                }
            }
            ContentStep::Adopt => {
                if let (Some(state), Some(synced)) = (canonical, self.synced.get_mut(&entry)) {
                    synced.take_content(state);
                }
            }
        }
        Ok(())
    }

    /// Creates the entry at its canonical place; waits while the parent is missing or the name
    /// is taken on this disk (the hub resolves the collision through the local item's create).
    fn place(
        &mut self,
        entry: EntryId,
        state: &EntryState,
        data: Option<u32>,
    ) -> Result<(), SimError> {
        let Some(parent) = self.dir_inode(state.parent) else {
            return Ok(());
        };
        if self.fs.lookup(parent, state.name.as_str()).is_some() {
            self.evict(parent, state.name.as_str())?;
        }
        match self.fs.create(parent, state.name.as_str(), data) {
            Ok(inode) => {
                self.map(inode, entry);
                self.synced.insert(entry, Synced::of(state));
                Ok(())
            }
            Err(FsError::Exists | FsError::NotADir | FsError::NotFound) => Ok(()),
        }
    }

    /// Entries still at a temporary name go back to their place once it is free (their own
    /// relocation, if any, has already run this round).
    fn unstage(&mut self) {
        let staged: Vec<(Inode, (Inode, String))> =
            self.staged.iter().map(|(i, p)| (*i, p.clone())).collect();
        for (inode, (parent, name)) in staged {
            let gone = self.fs.node(inode).is_none();
            let back = !gone
                && self.fs.lookup(parent, &name).is_none()
                && self.fs.rename(inode, parent, &name).is_ok();
            if gone || back {
                self.staged.remove(&inode);
            } else {
                self.progress = true;
            }
        }
    }

    /// Frees the place `parent/name` when an entry sits there that the canonical state has
    /// moved elsewhere or deleted: it goes to a temporary name until its own step runs.
    fn evict(&mut self, parent: Inode, name: &str) -> Result<(), SimError> {
        let Some(occupant) = self.fs.lookup(parent, name) else {
            return Ok(());
        };
        let Some(entry) = self.entry_of.get(&occupant).copied() else {
            return Ok(());
        };
        // It goes elsewhere, or away: a deleted directory may wait for a child that has to
        // move out to the very name the directory holds.
        let moving = self.replica.entry(&entry).is_some_and(|state| {
            state.status != Status::Live
                || self.dir_inode(state.parent) != Some(parent)
                || self.fs.lookup(parent, state.name.as_str()) != Some(occupant)
        });
        if !moving || self.staged.contains_key(&occupant) {
            return Ok(());
        }
        let node = self.fs.node(occupant).cloned().ok_or(FsError::NotFound)?;
        self.fs
            .rename(occupant, parent, &format!(".cpfs-tmp-{occupant}"))?;
        self.staged.insert(occupant, (node.parent, node.name));
        Ok(())
    }

    fn remove(&mut self, entry: EntryId, expect: Option<Sha256>) -> Result<(), SimError> {
        self.progress = true;
        let Some(inode) = self.inode_of.get(&entry).copied() else {
            return Ok(());
        };
        let node = self.fs.node(inode).cloned().ok_or(FsError::NotFound)?;
        if node.data.map(sha) != expect {
            return Ok(());
        }
        // A directory goes only when everything in it is deleted canonically (ADR-003 §2).
        let inside = self.fs.subtree(inode);
        let all_deleted = inside.iter().skip(1).all(|i| {
            self.entry_of.get(i).is_some_and(|e| {
                self.replica
                    .entry(e)
                    .is_some_and(|s| s.status != Status::Live)
            })
        });
        if !all_deleted {
            return Ok(());
        }
        self.fs.trash(inode)?;
        for gone in inside {
            if let Some(gone_entry) = self.entry_of.get(&gone).copied() {
                self.unmap(gone_entry);
                if let (Some(state), Some(synced)) = (
                    self.replica.entry(&gone_entry).cloned(),
                    self.synced.get_mut(&gone_entry),
                ) {
                    synced.take_content(&state);
                }
            }
        }
        Ok(())
    }

    fn name_step(
        &mut self,
        entry: EntryId,
        canonical: Option<&EntryState>,
        step: NameStep,
        proposals: &mut Vec<Proposal>,
    ) -> Result<(), SimError> {
        self.progress |= !matches!(step, NameStep::None | NameStep::Wait);
        match step {
            NameStep::None | NameStep::Wait => {}
            NameStep::ProposeMove {
                parent,
                name,
                base_name,
            } => {
                let (c, e) = self
                    .synced
                    .get(&entry)
                    .map_or((0, 0), |s| (s.content_seq, s.exist_seq));
                proposals.push(self.proposal(entry, Op::Move { parent, name }, (c, e, base_name)));
            }
            NameStep::Relocate { parent, name } => {
                let (Some(inode), Some(dir)) =
                    (self.inode_of.get(&entry).copied(), self.dir_inode(parent))
                else {
                    return Ok(());
                };
                if self
                    .fs
                    .lookup(dir, name.as_str())
                    .is_some_and(|o| o != inode)
                {
                    self.evict(dir, name.as_str())?;
                }
                if self.fs.rename(inode, dir, name.as_str()).is_ok() {
                    self.staged.remove(&inode);
                    if let (Some(state), Some(synced)) = (canonical, self.synced.get_mut(&entry)) {
                        synced.take_name(state);
                    }
                }
            }
            NameStep::Adopt => {
                if let (Some(state), Some(synced)) = (canonical, self.synced.get_mut(&entry)) {
                    synced.take_name(state);
                }
            }
        }
        Ok(())
    }

    /// Items on disk that no entry maps yet: `create`, parents first, once the parent's entry is
    /// known canonically or created in the same batch.
    fn new_items(&mut self) -> Result<Vec<Proposal>, SimError> {
        let mut proposals = Vec::new();
        let mut queue = vec![ROOT];
        let mut batch_dirs = BTreeSet::new();
        while let Some(dir) = queue.pop() {
            for inode in self.fs.children(dir) {
                let Some(node) = self.fs.node(inode).cloned() else {
                    continue;
                };
                if self.entry_of.contains_key(&inode) {
                    if node.dir {
                        queue.push(inode);
                    }
                    continue;
                }
                let parent = if dir == ROOT {
                    None
                } else {
                    match self.entry_of.get(&dir).copied() {
                        Some(p) if self.replica.entry(&p).is_some() || batch_dirs.contains(&p) => {
                            Some(p)
                        }
                        _ => continue,
                    }
                };
                let name = Name::parse(&node.name)?;
                let synced = &self.synced;
                let unseen = unseen(&self.replica, parent, &name, |id| synced.get(&id));
                let entry = EntryId::from_bytes(self.fresh());
                let (kind, data) = if node.dir {
                    (EntryKind::Dir, None)
                } else {
                    (EntryKind::File, node.data.map(content))
                };
                let op = Op::Create {
                    parent,
                    name,
                    kind,
                    content: data,
                    unseen,
                };
                proposals.push(self.proposal(entry, op, (0, 0, 0)));
                self.map(inode, entry);
                if node.dir {
                    batch_dirs.insert(entry);
                    queue.push(inode);
                }
            }
        }
        Ok(proposals)
    }
}

/// What the user does on one device's disk.
#[derive(Clone, Debug)]
pub enum UserOp {
    Create { path: String, data: Option<u32> },
    Edit { path: String, data: u32 },
    Delete { path: String },
    Rename { path: String, to: String },
}

/// Applies a user operation to a disk; `false` when the disk refused it (the user sees an error).
pub fn apply(fs: &mut FakeFs, op: &UserOp) -> bool {
    match op {
        UserOp::Create { path, data } => {
            let (dir, name) = split(path);
            fs.resolve(dir)
                .is_some_and(|parent| fs.create(parent, name, *data).is_ok())
        }
        UserOp::Edit { path, data } => fs
            .resolve(path)
            .is_some_and(|inode| fs.write(inode, *data).is_ok()),
        UserOp::Delete { path } => fs
            .resolve(path)
            .is_some_and(|inode| fs.trash(inode).is_ok()),
        UserOp::Rename { path, to } => {
            let (dir, name) = split(to);
            match (fs.resolve(path), fs.resolve(dir)) {
                (Some(inode), Some(parent)) => fs.rename(inode, parent, name).is_ok(),
                _ => false,
            }
        }
    }
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

pub struct World {
    pub hub: Hub,
    pub devices: Vec<Device>,
}

impl World {
    pub fn new(kinds: &[DeviceKind]) -> Self {
        let devices: Vec<Device> = kinds
            .iter()
            .zip(1u8..)
            .map(|(kind, number)| Device::new(number, *kind))
            .collect();
        let members = Members::new(devices.iter().map(|d| (d.id, d.kind)));
        Self {
            hub: Hub {
                state: Canonical::new(),
                log: Vec::new(),
                members,
            },
            devices,
        }
    }

    /// Applies a user operation; `false` when the disk refused it (the user sees an error).
    pub fn user(&mut self, device: usize, op: &UserOp) -> bool {
        match self.devices.get_mut(device) {
            Some(d) => apply(&mut d.fs, op),
            None => false,
        }
    }

    /// Runs `device` for one round.
    pub fn sync(&mut self, device: usize) -> Result<bool, SimError> {
        let hub = &mut self.hub;
        match self.devices.get_mut(device) {
            Some(d) => d.sync(hub),
            None => Err(SimError::Driver("no such device")),
        }
    }

    /// Rounds of every device until a whole round changes nothing. Returns the rounds used, or
    /// an error after `limit` rounds (no convergence, I1).
    pub fn settle(&mut self, limit: usize) -> Result<usize, SimError> {
        for round in 1..=limit {
            let mut busy = false;
            for device in 0..self.devices.len() {
                busy |= self.sync(device)?;
            }
            if !busy {
                return Ok(round);
            }
        }
        Err(SimError::Driver("no convergence"))
    }

    /// I1 (same tree, exact spelling, on every device), I2 (nothing sync removed or replaced
    /// is gone), and nothing the driver had to hand to the user.
    pub fn violations(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(first) = self.devices.first() {
            let tree = first.fs.tree();
            for d in &self.devices[1..] {
                if d.fs.tree() != tree {
                    out.push(format!(
                        "I1: {:?} has {:?}, {:?} has {:?}",
                        first.kind,
                        tree,
                        d.kind,
                        d.fs.tree()
                    ));
                }
            }
        }
        for d in &self.devices {
            if let Some(temp) = d.fs.tree().keys().find(|p| p.contains(".cpfs-tmp-")) {
                out.push(format!("{:?}: left at a temporary name: {temp}", d.kind));
            }
            let lost = d.fs.lost_versions();
            if !lost.is_empty() {
                out.push(format!("I2: {:?} lost {lost:?}", d.kind));
            }
            out.extend(d.findings.iter().map(|f| format!("{:?}: {f}", d.kind)));
        }
        out
    }

    pub fn tree(&self, device: usize) -> BTreeMap<String, Option<u32>> {
        self.devices
            .get(device)
            .map(|d| d.fs.tree())
            .unwrap_or_default()
    }
}
