//! A member of one item on one disk (ADR-003 §2-§8, SPEC-core-runtime R3c). Each round:
//! read the disk, apply the hub's new events and settle this device's own proposals, reconcile
//! every entry (place canonical changes, propose local ones), propose new local items, commit
//! all of it in one transaction, then send the outbox.
//! - Disk changes run before the commit; a crash between them is caught by the next round's
//!   reconcile, which compares the disk with layers (a) and (b) again.
//! - Content leaves the device as a blob uploaded before the proposal naming it is queued.
//! - Every disk change names what it expects (`Disk`); one that finds something else does
//!   nothing and is retried or reconciled in a later round.
use crate::{
    ASIDE_PREFIX, Disk, DiskError, FileId, Fleet, Link, MAX_INLINE, Node, Outgoing, RuntimeError,
    SEG_NAME, SEG_PREV, sha256, sha256_of,
};
use cpfs_channel::{Channel, proto::ObjectName};
use cpfs_core_types::{
    CivilDateTime, Classify, Clock, DeviceId, DeviceKind, ErrorClass, MonoTime, SyncItemId,
};
use cpfs_index::{
    BlobId, Canonical, Content, EntryId, EntryKind, EntryState, Event, MemberWrite, Op, Proposal,
    ProposalId, Sha256, Status, Store, StoreError, Synced,
};
use cpfs_path_model::{Name, NameKey, conflict_name};
use cpfs_sync_engine::{
    AfterReject, ContentStep, Disk as Seen, NameStep, Observed, on_accept, on_reject, reconcile,
    unseen,
};
use cpfs_transfer::Progress;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// A large upload under way: its sealed working file and the depot session, kept between
/// rounds so a failed attempt resumes instead of starting over.
struct Sending<S> {
    blob: BlobId,
    cipher: S,
    progress: Progress,
    sha256: Sha256,
    size: u64,
}

/// Fetched content, ready to be placed.
enum Fetched<S> {
    Memory(Vec<u8>),
    /// A working file holding the verified plaintext, read from its start.
    Scratch(S),
}

impl<S: std::io::Read> Fetched<S> {
    fn reader(&mut self) -> Box<dyn std::io::Read + '_> {
        match self {
            Self::Memory(data) => Box::new(&data[..]),
            Self::Scratch(file) => Box::new(file),
        }
    }
}

fn random<const N: usize>() -> Result<[u8; N], RuntimeError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| RuntimeError::Random)?;
    Ok(bytes)
}

/// How long a replaced file keeps the bases from before (ADR-003 §7, editors that hold the
/// file in memory).
pub const HOLD: Duration = Duration::from_secs(10 * 60);

/// What one round needs besides the member itself.
struct Round<'a> {
    fleet: &'a Fleet,
    clock: &'a dyn Clock,
    now: CivilDateTime,
    /// When a hold set in this round ends.
    held_until: MonoTime,
}

pub struct Member<C, D: Disk> {
    link: Link<C>,
    disk: D,
    device: DeviceId,
    kind: DeviceKind,
    replica: Canonical,
    synced: BTreeMap<EntryId, Synced>,
    file_of: BTreeMap<EntryId, FileId>,
    entry_of: BTreeMap<FileId, EntryId>,
    flying: BTreeMap<ProposalId, Proposal>,
    /// The disk as of the last scan, updated by every change this member makes.
    view: BTreeMap<FileId, Node>,
    /// The view by place: parent, then exact name.
    places: BTreeMap<Option<FileId>, BTreeMap<String, FileId>>,
    /// Content hash of each file, with the size and mtime it was computed for.
    hashes: BTreeMap<FileId, (u64, i128, Sha256)>,
    /// Entries moved aside to free a place, with the place they still logically have.
    staged: BTreeMap<FileId, (Option<FileId>, Name)>,
    seg_name: Option<ObjectName>,
    seg_prev: [u8; 32],
    dirty: BTreeSet<EntryId>,
    progress: bool,
    /// Files up to this size go through memory, larger ones through working files.
    inline: u64,
    /// Large uploads under way, by file and scanned hash.
    partial_up: BTreeMap<(FileId, [u8; 32]), Sending<D::Scratch>>,
    /// Large downloads under way, by blob: the ciphertext fetched so far.
    partial_down: BTreeMap<[u8; 32], D::Scratch>,
    /// When the hold of each replaced entry ends (ADR-003 §7). Kept in memory: after a restart a
    /// hold found in layer (b) runs again in full, which can only add a conflict copy.
    held_until: BTreeMap<EntryId, MonoTime>,
    /// Directories whose content the last scan could not read.
    unknown: BTreeSet<FileId>,
    /// What needs the user (each once): rejected batches, holds, files sync cannot read or
    /// place, leftover temp versions.
    pub findings: BTreeSet<String>,
}

impl<C: Channel, D: Disk> Member<C, D> {
    pub fn open(
        link: Link<C>,
        disk: D,
        device: DeviceId,
        kind: DeviceKind,
        store: &Store,
    ) -> Result<Self, RuntimeError> {
        let mut member = Self {
            link,
            disk,
            device,
            kind,
            replica: Canonical::new(),
            synced: BTreeMap::new(),
            file_of: BTreeMap::new(),
            entry_of: BTreeMap::new(),
            flying: BTreeMap::new(),
            view: BTreeMap::new(),
            places: BTreeMap::new(),
            hashes: BTreeMap::new(),
            staged: BTreeMap::new(),
            unknown: BTreeSet::new(),
            held_until: BTreeMap::new(),
            inline: MAX_INLINE,
            partial_up: BTreeMap::new(),
            partial_down: BTreeMap::new(),
            seg_name: None,
            seg_prev: [0; 32],
            dirty: BTreeSet::new(),
            progress: false,
            findings: BTreeSet::new(),
        };
        member.restore(store)?;
        Ok(member)
    }

    /// Everything that survives a restart, from the store. Also run after a failed round: the
    /// round's changes in memory (applied events, settled proposals, new mappings) were not
    /// committed and must not be taken as done (review of R3c, C1).
    fn restore(&mut self, store: &Store) -> Result<(), RuntimeError> {
        let item = self.item();
        let saved = store.load_member(item)?;
        let corrupt = RuntimeError::Store(StoreError::Corrupt);
        self.file_of.clear();
        self.entry_of.clear();
        for (entry, bytes) in &saved.file_ids {
            let id = FileId::from_bytes(bytes).ok_or(corrupt)?;
            self.file_of.insert(*entry, id);
            self.entry_of.insert(id, *entry);
        }
        self.seg_name = saved
            .marks
            .get(SEG_NAME)
            .map(|b| {
                std::str::from_utf8(b)
                    .ok()
                    .and_then(|s| ObjectName::parse(s).ok())
                    .ok_or(corrupt)
            })
            .transpose()?;
        self.seg_prev = match saved.marks.get(SEG_PREV) {
            None => [0; 32],
            Some(b) => b.as_slice().try_into().map_err(|_| corrupt)?,
        };
        self.replica = store.load(item)?;
        self.synced = saved.synced;
        self.flying = saved.outbox.into_iter().map(|(_, p)| (p.id, p)).collect();
        Ok(())
    }

    /// Lowers the size above which files stream through working files (never above
    /// `MAX_INLINE`): less memory per file, at the cost of disk writes.
    pub fn with_inline_limit(mut self, limit: u64) -> Self {
        self.inline = limit.min(MAX_INLINE);
        self
    }

    pub fn link_mut(&mut self) -> &mut Link<C> {
        &mut self.link
    }

    /// Proposals sent or queued whose result has not arrived.
    pub fn pending(&self) -> usize {
        self.flying.len()
    }

    /// Whether the last round changed or attempted something on the disk.
    pub fn progressed(&self) -> bool {
        self.progress
    }

    pub fn replica(&self) -> &Canonical {
        &self.replica
    }

    pub fn disk(&self) -> &D {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut D {
        &mut self.disk
    }

    /// The disk back, as after the process stopped (simulated crashes keep the disk).
    pub fn into_disk(self) -> D {
        self.disk
    }

    /// One round. Returns whether anything happened or is still waiting on the hub. After an
    /// error the member's memory is restored from the store, so the next round redoes what was
    /// not committed.
    pub async fn sync(
        &mut self,
        store: &mut Store,
        fleet: &Fleet,
        clock: &dyn Clock,
    ) -> Result<bool, RuntimeError> {
        let result = self.round(store, fleet, clock).await;
        if result.is_err() {
            self.restore(store)?;
        }
        result
    }

    async fn round(
        &mut self,
        store: &mut Store,
        fleet: &Fleet,
        clock: &dyn Clock,
    ) -> Result<bool, RuntimeError> {
        let now = clock
            .wall()
            .and_then(|w| w.to_local_civil())
            .map_err(|_| RuntimeError::Clock)?;
        let mono = clock.mono();
        let round = Round {
            fleet,
            clock,
            now,
            held_until: mono.checked_add(HOLD).unwrap_or(mono),
        };
        self.progress = false;
        self.dirty.clear();
        self.release_holds(mono, round.held_until);
        self.refresh()?;
        let (events, done) = self.pull(&round).await?;
        self.drop_stale_downloads();
        let mut proposals = self.reconcile_all(&round).await?;
        proposals.extend(self.new_items(&round).await?);
        for p in &proposals {
            self.flying.insert(p.id, p.clone());
        }
        let dirty: Vec<EntryId> = self.dirty.iter().copied().collect();
        let synced: Vec<_> = dirty
            .iter()
            .map(|e| (*e, self.synced.get(e).cloned()))
            .collect();
        let file_ids: Vec<_> = dirty
            .iter()
            .map(|e| (*e, self.file_of.get(e).map(|id| id.to_bytes())))
            .collect();
        let name = self.seg_name.as_ref().map(|n| n.as_str().as_bytes());
        let mut marks: Vec<(&str, &[u8])> = vec![(SEG_PREV, &self.seg_prev)];
        marks.extend(name.map(|n| (SEG_NAME, n)));
        store.commit_member(
            self.item(),
            &MemberWrite {
                events: &events,
                state: (!events.is_empty()).then_some(&self.replica),
                synced: &synced,
                file_ids: &file_ids,
                queued: &proposals,
                done: &done,
                marks: &marks,
                ..MemberWrite::default()
            },
        )?;
        // The whole outbox goes this round, one batch at a time.
        while self.link.push(store, fleet, self.replica.head()).await? > 0 {}
        Ok(!events.is_empty() || !proposals.is_empty() || self.progress || !self.flying.is_empty())
    }

    fn item(&self) -> SyncItemId {
        self.link.item()
    }

    /// Reads the disk again and hashes files whose size or mtime changed.
    fn refresh(&mut self) -> Result<(), RuntimeError> {
        let scan = self.disk.scan().map_err(disk_error)?;
        self.view = scan.nodes.clone();
        self.unknown = scan.unknown.clone();
        self.places.clear();
        for (id, n) in &self.view {
            self.places
                .entry(n.parent)
                .or_default()
                .insert(n.name.as_str().to_owned(), *id);
        }
        if scan.leftovers > 0 {
            self.findings.insert(format!(
                "{} version(s) left under a temp name",
                scan.leftovers
            ));
        }
        self.hashes.retain(|id, _| self.view.contains_key(id));
        let files: Vec<(FileId, u64, i128)> = self
            .view
            .iter()
            .filter(|(_, n)| !n.dir)
            .map(|(id, n)| (*id, n.size, n.mtime_ns))
            .collect();
        for (id, size, mtime) in files {
            if self
                .hashes
                .get(&id)
                .is_some_and(|(s, m, _)| (*s, *m) == (size, mtime))
            {
                continue;
            }
            // Hashed as a stream: memory does not grow with the file.
            let hashed = self.disk.reader(id).and_then(|mut r| {
                sha256_of(&mut r).map_err(|_| DiskError::Fs("fs.io", ErrorClass::Retryable))
            });
            match hashed {
                Ok(sha) => {
                    self.hashes.insert(id, (size, mtime, sha));
                }
                // Unreadable for now: the entry is unknown this round, never a delete (I9).
                Err(e) => {
                    self.hashes.remove(&id);
                    self.note(e);
                }
            }
        }
        self.staged.retain(|id, _| self.view.contains_key(id));
        self.drop_stale_uploads();
        self.rebind();
        // An entry still at a temporary name after a restart keeps the place layer (b) gives it.
        let aside: Vec<(FileId, EntryId)> = self
            .view
            .iter()
            .filter(|(id, n)| {
                n.name.as_str().starts_with(ASIDE_PREFIX) && !self.staged.contains_key(id)
            })
            .filter_map(|(id, _)| self.entry_of.get(id).map(|e| (*id, *e)))
            .collect();
        for (id, entry) in aside {
            if let Some(synced) = self.synced.get(&entry)
                && let Some(parent) = self.dir_file(synced.parent)
            {
                self.staged.insert(id, (parent, synced.name.clone()));
            }
        }
        Ok(())
    }

    /// ADR-003 §10 (fix #10b): a new file id at the very place an entry's file was (an editor
    /// saving through a temp file and a rename) is an edit of that entry, not a delete and a
    /// create. The place comes from layer (b), so this holds across a restart too.
    fn rebind(&mut self) {
        // Parents first, and again while anything moved: a recreated directory must be bound
        // before its children can be found in it (review of R3c, I2).
        loop {
            let mut lost: Vec<EntryId> = self
                .file_of
                .iter()
                .filter(|(_, id)| !self.view.contains_key(id))
                .map(|(e, _)| *e)
                .collect();
            lost.sort_by_key(|e| self.depth(*e));
            let before = lost.len();
            self.rebind_once(&lost);
            let after = self
                .file_of
                .values()
                .filter(|id| !self.view.contains_key(id))
                .count();
            if after == before {
                return;
            }
        }
    }

    fn rebind_once(&mut self, lost: &[EntryId]) {
        for entry in lost.iter().copied() {
            let Some(synced) = self.synced.get(&entry) else {
                continue;
            };
            let (Some(parent), name, dir) = (
                self.dir_file(synced.parent),
                synced.name.clone(),
                synced.kind == EntryKind::Dir,
            ) else {
                continue;
            };
            if let Some(id) = self.lookup(parent, name.as_str())
                && !self.entry_of.contains_key(&id)
                && self.view.get(&id).is_some_and(|n| n.dir == dir)
            {
                self.map(id, entry);
            }
        }
    }

    /// A disk step that did not happen. Only a step that may succeed by itself later counts as
    /// progress; anything else is told to the user once and does not keep the member busy.
    /// Ends the holds whose 10 minutes are over; a hold without a deadline (found after a
    /// restart) gets a full one from now.
    fn release_holds(&mut self, now: MonoTime, fresh: MonoTime) {
        let held: Vec<EntryId> = self
            .synced
            .iter()
            .filter(|(_, s)| s.held_base.is_some())
            .map(|(e, _)| *e)
            .collect();
        for entry in held {
            let until = *self.held_until.entry(entry).or_insert(fresh);
            if now.since(until).is_some()
                && let Some(s) = self.synced.get_mut(&entry)
            {
                s.held_base = None;
                self.held_until.remove(&entry);
                self.dirty.insert(entry);
            }
        }
        self.held_until
            .retain(|e, _| self.synced.get(e).is_some_and(|s| s.held_base.is_some()));
    }

    fn note(&mut self, e: DiskError) {
        if e.class() == ErrorClass::Retryable {
            self.progress = true;
        } else {
            self.findings.insert(e.code().to_owned());
        }
    }

    fn map(&mut self, id: FileId, entry: EntryId) {
        if let Some(old) = self.entry_of.insert(id, entry)
            && old != entry
        {
            self.file_of.remove(&old);
            self.dirty.insert(old);
        }
        if let Some(old) = self.file_of.insert(entry, id)
            && old != id
        {
            self.entry_of.remove(&old);
        }
        self.dirty.insert(entry);
    }

    fn unmap(&mut self, entry: EntryId) {
        if let Some(id) = self.file_of.remove(&entry) {
            self.entry_of.remove(&id);
        }
        self.dirty.insert(entry);
    }

    fn set_synced(&mut self, entry: EntryId, synced: Option<Synced>) {
        match synced {
            Some(s) => self.synced.insert(entry, s),
            None => self.synced.remove(&entry),
        };
        self.dirty.insert(entry);
    }

    fn take_content(&mut self, entry: EntryId, state: &EntryState) {
        if let Some(s) = self.synced.get_mut(&entry) {
            s.take_content(state);
            self.dirty.insert(entry);
        }
    }

    fn take_name(&mut self, entry: EntryId, state: &EntryState) {
        if let Some(s) = self.synced.get_mut(&entry) {
            s.take_name(state);
            self.dirty.insert(entry);
        }
    }

    /// The disk directory where entry `parent` sits; `Some(None)` is the root.
    fn dir_file(&self, parent: Option<EntryId>) -> Option<Option<FileId>> {
        match parent {
            None => Some(None),
            Some(entry) => self.file_of.get(&entry).map(|id| Some(*id)),
        }
    }

    fn lookup(&self, parent: Option<FileId>, name: &str) -> Option<FileId> {
        self.places.get(&parent).and_then(|m| m.get(name)).copied()
    }

    fn children_of(&self, parent: Option<FileId>) -> Vec<FileId> {
        self.places
            .get(&parent)
            .map(|m| m.values().copied().collect())
            .unwrap_or_default()
    }

    fn subtree(&self, top: FileId) -> Vec<FileId> {
        let mut out = vec![top];
        let mut at = 0;
        while let Some(dir) = out.get(at).copied() {
            out.extend(self.children_of(Some(dir)));
            at += 1;
        }
        out
    }

    /// The view and its index by place change together.
    fn view_insert(&mut self, id: FileId, node: Node) {
        self.places
            .entry(node.parent)
            .or_default()
            .insert(node.name.as_str().to_owned(), id);
        if let Some(old) = self.view.insert(id, node) {
            self.unplace(id, &old);
        }
    }

    fn view_remove(&mut self, id: FileId) -> Option<Node> {
        let node = self.view.remove(&id)?;
        self.unplace(id, &node);
        Some(node)
    }

    fn unplace(&mut self, id: FileId, node: &Node) {
        if let Some(m) = self.places.get_mut(&node.parent)
            && m.get(node.name.as_str()) == Some(&id)
        {
            m.remove(node.name.as_str());
        }
    }

    async fn pull(
        &mut self,
        round: &Round<'_>,
    ) -> Result<(Vec<Event>, Vec<ProposalId>), RuntimeError> {
        let pulled = match self
            .link
            .pull(
                round.fleet,
                self.seg_name.as_ref(),
                self.replica.head(),
                self.seg_prev,
            )
            .await
        {
            Ok(p) => p,
            // The next segment is not readable yet: nothing to apply this round.
            Err(RuntimeError::Gap) => Vec::new(),
            Err(e) => return Err(e),
        };
        let (mut events, mut done) = (Vec::new(), Vec::new());
        for segment in pulled {
            for event in &segment.events {
                self.replica.apply(event)?;
                if let Some(id) = self.own_result(event, round)? {
                    done.push(id);
                }
            }
            events.extend(segment.events);
            self.seg_name = Some(segment.name);
            self.seg_prev = segment.hash;
        }
        Ok((events, done))
    }

    /// Settles this device's own proposal named by `event`; returns its id when it was ours.
    fn own_result(
        &mut self,
        event: &Event,
        round: &Round<'_>,
    ) -> Result<Option<ProposalId>, RuntimeError> {
        match event {
            Event::Accept {
                proposal,
                state,
                requested_name,
                ..
            } => {
                let Some(p) = self.flying.remove(proposal) else {
                    return Ok(None);
                };
                let next = on_accept(
                    self.synced.get(&p.entry),
                    &p,
                    state,
                    requested_name.as_ref(),
                );
                self.set_synced(p.entry, Some(next));
                Ok(Some(p.id))
            }
            Event::Reject {
                proposal,
                code,
                existing,
                ..
            } => {
                let Some(p) = self.flying.remove(proposal) else {
                    return Ok(None);
                };
                let existing = existing
                    .and_then(|id| self.replica.entry(&id).cloned().map(|state| (id, state)));
                let after = on_reject(
                    self.synced.get(&p.entry),
                    &p,
                    *code,
                    existing.as_ref().map(|(id, state)| (*id, state)),
                );
                self.after_reject(&p, after, round);
                Ok(Some(p.id))
            }
            Event::BatchReject { device, code, .. } if *device == self.device => {
                self.findings
                    .insert(format!("batch reject {}", code.code()));
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn after_reject(&mut self, p: &Proposal, after: AfterReject, round: &Round<'_>) {
        match after {
            AfterReject::KeepAsConflict => {
                // The user may have deleted or moved the file away meanwhile: nothing to keep.
                if let Some(id) = self.file_of.get(&p.entry).copied()
                    && self.view.contains_key(&id)
                {
                    self.keep_as_conflict(id, round.now);
                }
                self.unmap(p.entry);
                self.set_synced(p.entry, None);
            }
            AfterReject::Refetch | AfterReject::Recreate => {
                self.unmap(p.entry);
                self.set_synced(p.entry, None);
            }
            AfterReject::Synced(next) => self.set_synced(p.entry, Some(next)),
            AfterReject::Join { entry, synced } => {
                let id = self.file_of.get(&p.entry).copied();
                self.unmap(p.entry);
                // Joined to an entry this disk already holds elsewhere: the local item goes out
                // again as a new one.
                if let Some(id) = id
                    && !self.file_of.contains_key(&entry)
                {
                    self.map(id, entry);
                    self.set_synced(entry, Some(synced));
                }
            }
            AfterReject::Rebuild => {
                self.findings.insert("rebuild".into());
            }
            AfterReject::Hold(code) => {
                self.findings.insert(format!("hold {}", code.code()));
            }
        }
    }

    /// ADR-003 §6: the losing local version moves to a conflict name and becomes a new item.
    fn keep_as_conflict(&mut self, id: FileId, now: CivilDateTime) {
        let Some(node) = self.view.get(&id).cloned() else {
            return;
        };
        let (parent, logical) = self
            .staged
            .get(&id)
            .cloned()
            .unwrap_or((node.parent, node.name.clone()));
        let taken: BTreeSet<String> = self
            .view
            .values()
            .filter(|n| n.parent == parent)
            .map(|n| NameKey::of(&n.name).as_str().to_owned())
            .collect();
        let Ok(name) = conflict_name(&logical, self.kind, now, |k| taken.contains(k.as_str()))
        else {
            self.findings.insert("conflict name".into());
            return;
        };
        if self.rename(id, parent, name) {
            self.staged.remove(&id);
        }
    }

    /// Renames on disk and in the view; `false` when the disk refused.
    fn rename(&mut self, id: FileId, parent: Option<FileId>, name: Name) -> bool {
        match self.disk.rename(id, parent, &name) {
            Ok(()) => {
                if let Some(mut n) = self.view_remove(id) {
                    n.parent = parent;
                    n.name = name;
                    self.view_insert(id, n);
                }
                true
            }
            Err(e) => {
                self.note(e);
                false
            }
        }
    }

    /// What the scanner sees for `entry`.
    fn observe(&mut self, entry: EntryId) -> Seen {
        let Some(id) = self.file_of.get(&entry).copied() else {
            return Seen::Absent;
        };
        let Some(node) = self.view.get(&id).cloned() else {
            if self.under_unknown(entry) {
                return Seen::Unknown;
            }
            self.unmap(entry);
            return Seen::Absent;
        };
        let (parent, name) = self
            .staged
            .get(&id)
            .cloned()
            .unwrap_or((node.parent, node.name));
        let parent = match parent {
            None => None,
            Some(p) => match self.entry_of.get(&p) {
                Some(e) => Some(*e),
                // Moved under a directory sync does not know yet: wait for that one.
                None => return Seen::Unknown,
            },
        };
        let (kind, sha256) = if node.dir {
            (EntryKind::Dir, None)
        } else {
            match self.hashes.get(&id) {
                Some((_, _, sha)) => (EntryKind::File, Some(*sha)),
                None => return Seen::Unknown,
            }
        };
        Seen::Present(Observed {
            kind,
            parent,
            name,
            sha256,
        })
    }

    /// Whether a directory above `entry` (by layer b) could not be read in this scan: then the
    /// entry is unknown, never absent (I9; review of R3c, I1).
    fn under_unknown(&self, entry: EntryId) -> bool {
        let mut at = self.synced.get(&entry).and_then(|s| s.parent);
        let mut steps = 0;
        while let Some(parent) = at {
            if self
                .file_of
                .get(&parent)
                .is_some_and(|id| self.unknown.contains(id))
            {
                return true;
            }
            at = self.synced.get(&parent).and_then(|s| s.parent);
            steps += 1;
            if steps > 255 {
                break;
            }
        }
        false
    }

    fn depth(&self, entry: EntryId) -> usize {
        let mut depth = 0;
        let mut at = self.replica.entry(&entry).and_then(|s| s.parent);
        while let Some(parent) = at {
            depth += 1;
            at = self.replica.entry(&parent).and_then(|s| s.parent);
            if depth > 255 {
                break;
            }
        }
        depth
    }

    async fn reconcile_all(&mut self, round: &Round<'_>) -> Result<Vec<Proposal>, RuntimeError> {
        let mut entries: BTreeSet<EntryId> = self.synced.keys().copied().collect();
        entries.extend(self.file_of.keys().copied());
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
        let flying: BTreeSet<EntryId> = self.flying.values().map(|p| p.entry).collect();
        for entry in order {
            let in_flight = flying.contains(&entry);
            let seen = self.observe(entry);
            let canonical = self.replica.entry(&entry).cloned();
            let plan = reconcile(
                canonical.as_ref(),
                self.synced.get(&entry),
                &seen,
                in_flight,
            );
            if let ContentStep::Remove { expect } = plan.content {
                removes.push((entry, expect));
            } else {
                self.content_step(
                    entry,
                    canonical.as_ref(),
                    plan.content,
                    round,
                    &mut proposals,
                )
                .await?;
            }
            self.name_step(entry, canonical.as_ref(), plan.name, &mut proposals)?;
        }
        // Children first: each file is checked against what it must hold; a directory goes only
        // once nothing is left in it (review of R3c, I4).
        for (entry, expect) in removes.into_iter().rev() {
            self.remove(entry, expect, round.now);
        }
        self.unstage();
        // A directory delete goes after its children's (ADR-003 §5.1).
        proposals.sort_by_key(|p| {
            std::cmp::Reverse(matches!(p.op, Op::Delete).then(|| self.depth(p.entry)))
        });
        Ok(self.order_moves(proposals))
    }

    /// A move into a name that another proposal of the same batch frees (a move away or a
    /// delete) goes after it, so a chain of renames (b→c, then a→b) arrives as the user made it.
    /// A cycle (a↔b) keeps its order: the hub steps each holder that moves later in the batch
    /// aside, so every name ends where the user put it (D49).
    fn order_moves(&self, proposals: Vec<Proposal>) -> Vec<Proposal> {
        let freeing: BTreeSet<EntryId> = proposals
            .iter()
            .filter(|p| matches!(p.op, Op::Move { .. } | Op::Delete))
            .map(|p| p.entry)
            .collect();
        let mut placed: Vec<Proposal> = Vec::new();
        let mut waiting = proposals;
        loop {
            let before = waiting.len();
            let mut rest = Vec::new();
            for p in waiting {
                let blocked = match &p.op {
                    Op::Move { parent, name } => self
                        .replica
                        .live_named(*parent, name)
                        .is_some_and(|occupant| {
                            occupant != p.entry
                                && freeing.contains(&occupant)
                                && !placed.iter().any(|q| q.entry == occupant)
                        }),
                    _ => false,
                };
                if blocked {
                    rest.push(p);
                } else {
                    placed.push(p);
                }
            }
            if rest.is_empty() || rest.len() == before {
                placed.extend(rest);
                return placed;
            }
            waiting = rest;
        }
    }

    fn proposal(
        &self,
        entry: EntryId,
        op: Op,
        bases: (u64, u64, u64),
    ) -> Result<Proposal, RuntimeError> {
        Ok(Proposal {
            id: ProposalId::from_bytes(random()?),
            entry,
            op,
            base_content: bases.0,
            base_exist: bases.1,
            base_name: bases.2,
        })
    }

    /// Uploads the content of file `id` if it still hashes to `expect`.
    async fn upload(
        &mut self,
        id: FileId,
        expect: Sha256,
        round: &Round<'_>,
    ) -> Result<Option<Content>, RuntimeError> {
        let size = self.view.get(&id).map_or(0, |n| n.size);
        if size > self.inline {
            return self.upload_stream(id, size, expect, round).await;
        }
        let data = match self.disk.read(id) {
            Ok(data) if sha256(&data) == expect => data,
            // Changed since the scan: the next round sees the new content.
            Ok(_) => {
                self.progress = true;
                return Ok(None);
            }
            Err(e) => {
                self.note(e);
                return Ok(None);
            }
        };
        let blob = BlobId::from_bytes(random()?);
        let (sha256, size) = self
            .link
            .upload_blob(round.fleet, round.clock, blob, &data)
            .await?;
        let mtime_ms = self
            .view
            .get(&id)
            .map_or(0, |n| i64::try_from(n.mtime_ns / 1_000_000).unwrap_or(0));
        Ok(Some(Content {
            blob,
            sha256,
            size,
            mtime_ms,
        }))
    }

    /// `upload` for a file above `MAX_INLINE`: through a working file, never whole in memory.
    async fn upload_stream(
        &mut self,
        id: FileId,
        size: u64,
        expect: Sha256,
        round: &Round<'_>,
    ) -> Result<Option<Content>, RuntimeError> {
        // An earlier attempt for this very content left its sealed copy and session: go on.
        let mut pending = match self.partial_up.remove(&(id, *expect.as_bytes())) {
            Some(p) => p,
            None => match self.seal_for_upload(id, size, expect, round)? {
                Some(p) => p,
                None => return Ok(None),
            },
        };
        let sent = self
            .link
            .send_sealed(
                round.clock,
                pending.blob,
                &mut pending.cipher,
                &mut pending.progress,
            )
            .await;
        match sent {
            Ok(()) => {
                let Sending { blob, cipher, .. } = pending;
                let (sha256, size) = (pending.sha256, pending.size);
                self.release(cipher);
                let mtime_ms = self
                    .view
                    .get(&id)
                    .map_or(0, |n| i64::try_from(n.mtime_ns / 1_000_000).unwrap_or(0));
                Ok(Some(Content {
                    blob,
                    sha256,
                    size,
                    mtime_ms,
                }))
            }
            // Kept for the next attempt, which resumes where this one stopped.
            Err(e) if e.class() == ErrorClass::Retryable => {
                self.partial_up.insert((id, *expect.as_bytes()), pending);
                Err(e)
            }
            Err(e) => {
                self.release(pending.cipher);
                Err(e)
            }
        }
    }

    /// Encrypts file `id` into a new working file; `None` when it no longer holds `expect`.
    fn seal_for_upload(
        &mut self,
        id: FileId,
        size: u64,
        expect: Sha256,
        round: &Round<'_>,
    ) -> Result<Option<Sending<D::Scratch>>, RuntimeError> {
        let (mut source, mut cipher) = match (self.disk.reader(id), self.disk.scratch()) {
            (Ok(r), Ok(c)) => (r, c),
            (Err(e), Ok(c)) => {
                self.release(c);
                self.note(e);
                return Ok(None);
            }
            (_, Err(e)) => {
                self.note(e);
                return Ok(None);
            }
        };
        let blob = BlobId::from_bytes(random()?);
        let sealed = self.link.seal_stream(
            round.fleet,
            Outgoing { blob, size, expect },
            &mut source,
            &mut cipher,
        );
        match sealed {
            Ok(Some((sha256, size))) => Ok(Some(Sending {
                blob,
                cipher,
                progress: Progress::default(),
                sha256,
                size,
            })),
            Ok(None) => {
                self.release(cipher);
                self.progress = true;
                Ok(None)
            }
            Err(e) => {
                self.release(cipher);
                Err(e)
            }
        }
    }

    /// Uploads under way that can no longer be used: the file changed or went.
    fn drop_stale_uploads(&mut self) {
        let stale_up: Vec<(FileId, [u8; 32])> = self
            .partial_up
            .keys()
            .filter(|(id, sha)| {
                self.hashes
                    .get(id)
                    .is_none_or(|(_, _, now)| now.as_bytes() != sha)
            })
            .copied()
            .collect();
        for key in stale_up {
            if let Some(p) = self.partial_up.remove(&key) {
                self.release(p.cipher);
            }
        }
    }

    /// Downloads under way of content nothing names any more. Run after the round's segments
    /// are applied: a failed round's events are read again first.
    fn drop_stale_downloads(&mut self) {
        let stale_down: Vec<[u8; 32]> = self
            .partial_down
            .keys()
            .filter(|blob| self.replica.blob_refs(&BlobId::from_bytes(**blob)) == 0)
            .copied()
            .collect();
        for blob in stale_down {
            if let Some(c) = self.partial_down.remove(&blob) {
                self.release(c);
            }
        }
    }

    /// Removes a working file; one that cannot be removed stays as a leftover the user is told
    /// about.
    fn release(&mut self, scratch: D::Scratch) {
        if let Err(e) = self.disk.drop_scratch(scratch) {
            self.findings.insert(e.code().to_owned());
        }
    }

    /// The content of `content`, uploaded by `owner`: in memory up to `MAX_INLINE`, else in a
    /// verified working file (the ciphertext file is released at once). `Ok(None)`: not exactly
    /// the signed content, never placed (A1).
    async fn fetch_content(
        &mut self,
        round: &Round<'_>,
        owner: DeviceId,
        content: &Content,
    ) -> Result<Option<Fetched<D::Scratch>>, RuntimeError> {
        let rejected = |e: &RuntimeError| e.class() == ErrorClass::Rejected;
        // A blob the hub freed after a newer version: the newer events come next round.
        let gone = |e: &RuntimeError| {
            *e == RuntimeError::Transfer(cpfs_transfer::TransferError::Channel(
                cpfs_channel::ChannelError::NotFound,
            ))
        };
        if content.size <= self.inline {
            return match self
                .link
                .fetch_blob(round.fleet, round.clock, owner, content)
                .await
            {
                Ok(data) => Ok(Some(Fetched::Memory(data))),
                Err(e) if gone(&e) => {
                    self.progress = true;
                    Ok(None)
                }
                Err(e) if rejected(&e) => {
                    self.findings.insert(e.code().to_owned());
                    Ok(None)
                }
                Err(e) => Err(e),
            };
        }
        // An earlier attempt may have fetched part of it: go on from there.
        let mut cipher = match self.partial_down.remove(content.blob.as_bytes()) {
            Some(c) => c,
            None => match self.disk.scratch() {
                Ok(c) => c,
                Err(e) => {
                    self.note(e);
                    return Ok(None);
                }
            },
        };
        let mut plain = match self.disk.scratch() {
            Ok(p) => p,
            Err(e) => {
                self.partial_down.insert(*content.blob.as_bytes(), cipher);
                self.note(e);
                return Ok(None);
            }
        };
        let fetched = self
            .link
            .fetch_stream(
                round.fleet,
                round.clock,
                owner,
                content,
                &mut cipher,
                &mut plain,
            )
            .await;
        match fetched {
            Ok(()) => {
                self.release(cipher);
                Ok(Some(Fetched::Scratch(plain)))
            }
            Err(e) => {
                self.release(plain);
                if gone(&e) {
                    self.release(cipher);
                    self.progress = true;
                    Ok(None)
                } else if rejected(&e) {
                    // Not the signed content: what was fetched is useless, start over later.
                    self.release(cipher);
                    self.findings.insert(e.code().to_owned());
                    Ok(None)
                } else {
                    self.partial_down.insert(*content.blob.as_bytes(), cipher);
                    Err(e)
                }
            }
        }
    }

    async fn content_step(
        &mut self,
        entry: EntryId,
        canonical: Option<&EntryState>,
        step: ContentStep,
        round: &Round<'_>,
        proposals: &mut Vec<Proposal>,
    ) -> Result<(), RuntimeError> {
        let name_seq = self.synced.get(&entry).map_or(0, |s| s.name_seq);
        self.progress |= !matches!(step, ContentStep::None | ContentStep::Wait);
        match step {
            ContentStep::None | ContentStep::Wait | ContentStep::Remove { .. } => {}
            ContentStep::ProposeEdit {
                sha256,
                base_content,
                base_exist,
            } => {
                let Some(id) = self.file_of.get(&entry).copied() else {
                    return Ok(());
                };
                if let Some(content) = self.upload(id, sha256, round).await? {
                    let op = Op::Edit { content };
                    proposals.push(self.proposal(
                        entry,
                        op,
                        (base_content, base_exist, name_seq),
                    )?);
                }
            }
            ContentStep::ProposeDelete {
                base_content,
                base_exist,
            } => {
                proposals.push(self.proposal(
                    entry,
                    Op::Delete,
                    (base_content, base_exist, name_seq),
                )?);
            }
            ContentStep::Fetch { content, expect } => {
                let Some(state) = canonical else {
                    return Ok(());
                };
                let Some(mut fetched) = self
                    .fetch_content(round, state.ver_content.by, &content)
                    .await?
                else {
                    return Ok(());
                };
                let size = content.size;
                match self.file_of.get(&entry).copied() {
                    Some(id) => {
                        let on_disk = self.hashes.get(&id).map(|(_, _, sha)| *sha);
                        if let (Some(expect), true) = (expect, on_disk == expect) {
                            let replaced =
                                self.disk
                                    .replace(id, expect, &mut fetched.reader(), round.now);
                            match replaced {
                                Ok(Some(new)) => {
                                    let node = self.view_remove(id);
                                    self.hashes.remove(&id);
                                    if let Some(mut node) = node {
                                        node.size = size;
                                        node.mtime_ns = -1;
                                        self.view_insert(new, node);
                                    }
                                    self.hashes.insert(new, (size, -1, content.sha256));
                                    self.map(new, entry);
                                    // ADR-003 §7: an editor may still hold the old text; for 10
                                    // minutes a save from it is based on the version before.
                                    if let Some(s) = self.synced.get_mut(&entry) {
                                        s.replaced(state);
                                        self.dirty.insert(entry);
                                    }
                                    self.held_until.insert(entry, round.held_until);
                                }
                                // The user's version stays; reconcile proposes it next round.
                                Ok(None) => self.progress = true,
                                Err(e) => self.note(e),
                            }
                        }
                    }
                    None => self.place(entry, state, Some((&mut fetched.reader(), size))),
                }
                if let Fetched::Scratch(plain) = fetched {
                    self.release(plain);
                }
            }
            ContentStep::MakeDir => {
                let Some(state) = canonical else {
                    return Ok(());
                };
                if !self.file_of.contains_key(&entry) {
                    self.place(entry, state, None);
                } else {
                    self.take_content(entry, state);
                }
            }
            ContentStep::Adopt => {
                if let Some(state) = canonical {
                    self.take_content(entry, state);
                }
            }
        }
        Ok(())
    }

    /// Creates the entry at its canonical place; waits while the parent is missing or the name
    /// is taken by something that is not moving away.
    fn place(
        &mut self,
        entry: EntryId,
        state: &EntryState,
        data: Option<(&mut dyn std::io::Read, u64)>,
    ) {
        let Some(parent) = self.dir_file(state.parent) else {
            return;
        };
        if self.lookup(parent, state.name.as_str()).is_some() {
            self.evict(parent, state.name.as_str());
        }
        let size = data.as_ref().map(|(_, size)| *size);
        let created = match data {
            None => self.disk.create_dir(parent, &state.name),
            Some((d, _)) => self.disk.create_file(parent, &state.name, d),
        };
        match created {
            Ok(id) => {
                self.view_insert(
                    id,
                    Node {
                        parent,
                        name: state.name.clone(),
                        dir: size.is_none(),
                        size: size.unwrap_or(0),
                        mtime_ns: -1,
                    },
                );
                if let (Some(size), Some(content)) = (size, state.content) {
                    self.hashes.insert(id, (size, -1, content.sha256));
                }
                self.map(id, entry);
                self.set_synced(entry, Some(Synced::of(state)));
            }
            Err(e) => self.note(e),
        }
    }

    /// Entries at a temporary name go back to their place once it is free.
    fn unstage(&mut self) {
        let staged: Vec<(FileId, (Option<FileId>, Name))> =
            self.staged.iter().map(|(i, p)| (*i, p.clone())).collect();
        for (id, (parent, name)) in staged {
            let gone = !self.view.contains_key(&id);
            let back = !gone
                && self.lookup(parent, name.as_str()).is_none()
                && self.rename(id, parent, name);
            if gone || back {
                self.staged.remove(&id);
            } else {
                self.progress = true;
            }
        }
    }

    /// Frees `parent/name` when an entry sits there that the canonical state moved elsewhere or
    /// deleted: it goes to a temporary name until its own step runs (ADR-003 §5.2).
    fn evict(&mut self, parent: Option<FileId>, name: &str) {
        let Some(occupant) = self.lookup(parent, name) else {
            return;
        };
        let Some(entry) = self.entry_of.get(&occupant).copied() else {
            return;
        };
        let moving = self.replica.entry(&entry).is_some_and(|state| {
            state.status != Status::Live
                || self.dir_file(state.parent) != Some(parent)
                || self.lookup(parent, state.name.as_str()) != Some(occupant)
        });
        if !moving || self.staged.contains_key(&occupant) {
            return;
        }
        let Some(node) = self.view.get(&occupant).cloned() else {
            return;
        };
        let suffix: [u8; 6] = random().unwrap_or([0; 6]);
        let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
        let Ok(aside) = Name::parse(&format!("{ASIDE_PREFIX}{hex}")) else {
            return;
        };
        if self.rename(occupant, parent, aside) {
            self.staged.insert(occupant, (node.parent, node.name));
        }
    }

    fn remove(&mut self, entry: EntryId, expect: Option<Sha256>, now: CivilDateTime) {
        let Some(id) = self.file_of.get(&entry).copied() else {
            return;
        };
        let Some(node) = self.view.get(&id).cloned() else {
            return;
        };
        let on_disk = if node.dir {
            None
        } else {
            self.hashes.get(&id).map(|(_, _, s)| *s)
        };
        if on_disk != expect {
            return;
        }
        // A directory goes only when everything in it is deleted canonically (ADR-003 §2).
        let inside = self.subtree(id);
        let all_deleted = inside.iter().skip(1).all(|i| {
            self.entry_of.get(i).is_some_and(|e| {
                self.replica
                    .entry(e)
                    .is_some_and(|s| s.status != Status::Live)
            })
        });
        if !all_deleted {
            return;
        }
        if let Err(e) = self.disk.trash(id, expect, now) {
            self.note(e);
            return;
        }
        self.progress = true;
        for gone in inside {
            self.view_remove(gone);
            self.hashes.remove(&gone);
            if let Some(gone_entry) = self.entry_of.get(&gone).copied() {
                self.unmap(gone_entry);
                if let Some(state) = self.replica.entry(&gone_entry).cloned() {
                    self.take_content(gone_entry, &state);
                }
            }
        }
    }

    fn name_step(
        &mut self,
        entry: EntryId,
        canonical: Option<&EntryState>,
        step: NameStep,
        proposals: &mut Vec<Proposal>,
    ) -> Result<(), RuntimeError> {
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
                proposals.push(self.proposal(
                    entry,
                    Op::Move { parent, name },
                    (c, e, base_name),
                )?);
            }
            NameStep::Relocate { parent, name } => {
                let (Some(id), Some(dir)) =
                    (self.file_of.get(&entry).copied(), self.dir_file(parent))
                else {
                    return Ok(());
                };
                if self.lookup(dir, name.as_str()).is_some_and(|o| o != id) {
                    self.evict(dir, name.as_str());
                }
                if self.rename(id, dir, name) {
                    self.staged.remove(&id);
                    if let Some(state) = canonical {
                        self.take_name(entry, state);
                    }
                }
            }
            NameStep::Adopt => {
                if let Some(state) = canonical {
                    self.take_name(entry, state);
                }
            }
        }
        Ok(())
    }

    /// Items on disk that no entry maps yet: `create`, parents first, once the parent's entry is
    /// known canonically or created in the same round.
    async fn new_items(&mut self, round: &Round<'_>) -> Result<Vec<Proposal>, RuntimeError> {
        let mut proposals = Vec::new();
        let mut queue: Vec<Option<FileId>> = vec![None];
        let mut round_dirs = BTreeSet::new();
        while let Some(dir) = queue.pop() {
            let children: Vec<(FileId, Node)> = self
                .children_of(dir)
                .into_iter()
                .filter_map(|id| self.view.get(&id).map(|n| (id, n.clone())))
                .collect();
            for (id, node) in children {
                if self.entry_of.contains_key(&id) {
                    if node.dir {
                        queue.push(Some(id));
                    }
                    continue;
                }
                // Only sync moves entries to such a name, and it knows them: an unknown one is a
                // leftover for the user, never a new item to send everywhere.
                if node.name.as_str().starts_with(ASIDE_PREFIX) {
                    self.findings
                        .insert("entry left at a temporary name".into());
                    continue;
                }
                let parent = match dir {
                    None => None,
                    Some(d) => match self.entry_of.get(&d).copied() {
                        Some(p) if self.replica.entry(&p).is_some() || round_dirs.contains(&p) => {
                            Some(p)
                        }
                        _ => continue,
                    },
                };
                let synced = &self.synced;
                let unseen = unseen(&self.replica, parent, &node.name, |e| synced.get(&e));
                let entry = EntryId::from_bytes(random()?);
                let (kind, content) = if node.dir {
                    (EntryKind::Dir, None)
                } else {
                    let Some((_, _, sha)) = self.hashes.get(&id).copied() else {
                        continue;
                    };
                    match self.upload(id, sha, round).await? {
                        Some(content) => (EntryKind::File, Some(content)),
                        None => continue,
                    }
                };
                let op = Op::Create {
                    parent,
                    name: node.name.clone(),
                    kind,
                    content,
                    unseen,
                };
                proposals.push(self.proposal(entry, op, (0, 0, 0))?);
                self.map(id, entry);
                if node.dir {
                    round_dirs.insert(entry);
                    queue.push(Some(id));
                }
            }
        }
        Ok(proposals)
    }
}

fn disk_error(e: DiskError) -> RuntimeError {
    RuntimeError::Disk(e)
}
