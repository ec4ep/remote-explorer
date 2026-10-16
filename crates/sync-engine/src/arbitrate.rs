//! The hub as a function `(canonical state, batch, hub time) -> events` (ADR-003 §5).
//! Every event is applied as it is produced, so later proposals of the batch see it.
use crate::{EngineError, Members, wins};
use cpfs_core_types::{CivilDateTime, DeviceId, DeviceKind};
use cpfs_index::{
    Batch, Canonical, Content, EntryId, EntryKind, EntryState, Event, Group, Mark, Op, Proposal,
    RejectCode, Seq, Status,
};
use cpfs_path_model::{Name, NameKey, conflict_name};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Applies `batch` to `state` and returns the events, already applied. On `Err` the state
/// is partially updated and must be discarded (the caller works inside a transaction).
pub fn arbitrate(
    state: &mut Canonical,
    batch: &Batch,
    members: &Members,
    hub_time: CivilDateTime,
) -> Result<Vec<Event>, EngineError> {
    let mut hub = Hub {
        state,
        members,
        time: hub_time,
        events: Vec::new(),
        joined: BTreeSet::new(),
        leaving: BTreeMap::new(),
    };
    if members.kind(&batch.device).is_none() {
        let (id, device) = (batch.id, batch.device);
        hub.emit(|seq| Event::BatchReject {
            seq,
            batch: id,
            device,
            code: RejectCode::BatchUnknownDevice,
        })?;
        return Ok(hub.events);
    }
    // Moves still to come; a proposal already processed only gets its verdict again.
    for proposal in &batch.proposals {
        if matches!(proposal.op, Op::Move { .. }) && hub.state.processed(&proposal.id).is_none() {
            *hub.leaving.entry(proposal.entry).or_default() += 1;
        }
    }
    for proposal in &batch.proposals {
        if matches!(proposal.op, Op::Move { .. })
            && hub.state.processed(&proposal.id).is_none()
            && let Some(left) = hub.leaving.get_mut(&proposal.entry)
        {
            *left = left.saturating_sub(1);
        }
        hub.proposal(batch, proposal)?;
    }
    Ok(hub.events)
}

struct Hub<'a> {
    state: &'a mut Canonical,
    members: &'a Members,
    time: CivilDateTime,
    events: Vec<Event>,
    /// Entries this batch's sender was merged or joined into: from then on it knows them.
    joined: BTreeSet<EntryId>,
    /// Moves of each entry still to come in this batch.
    leaving: BTreeMap<EntryId, usize>,
}

impl Hub<'_> {
    fn emit(&mut self, make: impl FnOnce(Seq) -> Event) -> Result<Seq, EngineError> {
        let seq = self.state.next_seq()?;
        let event = make(seq);
        self.state.apply(&event)?;
        self.events.push(event);
        Ok(seq)
    }

    fn reject(
        &mut self,
        p: &Proposal,
        code: RejectCode,
        existing: Option<EntryId>,
    ) -> Result<(), EngineError> {
        let (proposal, entry) = (p.id, p.entry);
        if matches!(
            code,
            RejectCode::CreateMergedDir | RejectCode::CreateDuplicate
        ) {
            self.joined.extend(existing);
        }
        self.emit(|seq| Event::Reject {
            seq,
            proposal,
            entry,
            code,
            existing,
        })
        .map(drop)
    }

    /// Label for conflict names; an author no longer configured gets the lowest role.
    fn kind(&self, device: DeviceId) -> DeviceKind {
        self.members.kind(&device).unwrap_or(DeviceKind::Android)
    }

    fn free_name(
        &self,
        parent: Option<EntryId>,
        name: &Name,
        label: DeviceKind,
    ) -> Result<Name, EngineError> {
        conflict_name(name, label, self.time, |key: &NameKey| {
            self.state.key_taken(parent, key)
        })
        .map_err(|_| EngineError::ConflictName)
    }

    fn p_wins(&self, p: DeviceId, rivals: &[DeviceId]) -> bool {
        rivals.iter().all(|q| wins(p, *q, self.members))
    }

    /// `S` of ADR-003 §4 for the content-existence group: other authors after the bases.
    fn content_rivals(&self, p: DeviceId, prop: &Proposal) -> Vec<DeviceId> {
        let Some(history) = self.state.history(&prop.entry) else {
            return Vec::new();
        };
        let content = history
            .content
            .iter()
            .filter(|c| c.seq.get() > prop.base_content)
            .map(|c| c.by);
        let exist = history
            .exist
            .iter()
            .filter(|c| c.seq.get() > prop.base_exist)
            .map(|c| c.by);
        content.chain(exist).filter(|by| *by != p).collect()
    }

    /// Renames by the hub for a collision are nobody's choice: they never compete with a user's
    /// move, also after a later move of the entry (D49).
    fn name_rivals(&self, p: DeviceId, prop: &Proposal) -> Vec<DeviceId> {
        self.state.history(&prop.entry).map_or_else(Vec::new, |h| {
            h.name
                .iter()
                .filter(|c| c.seq.get() > prop.base_name && !c.forced && c.by != p)
                .map(|c| c.by)
                .collect()
        })
    }

    /// A base older than this device's own accepted change of the group can only come from
    /// a proposal the hub has forgotten (ADR-004 §8).
    fn stale(&self, p: DeviceId, prop: &Proposal, group: Group) -> bool {
        let base = match group {
            Group::ContentExist => prop.base_content.max(prop.base_exist),
            Group::Name => prop.base_name,
        };
        base < self.state.last_by(&p, prop.entry, group)
    }

    fn is_ancestor_or_self(&self, ancestor: EntryId, of: Option<EntryId>) -> bool {
        let mut current = of;
        let mut steps = 0;
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            steps += 1;
            if steps > MAX_DEPTH {
                return true;
            }
            current = self.state.entry(&id).and_then(|s| s.parent);
        }
        false
    }

    /// Undeletes a deleted entry, renaming it when its name was taken meanwhile (§5.2.3).
    fn revive(&mut self, id: EntryId, by: DeviceId) -> Result<(), EngineError> {
        let old = self
            .state
            .entry(&id)
            .cloned()
            .ok_or(EngineError::Model(cpfs_index::ModelError::Invariant))?;
        let taken = self.state.key_taken(old.parent, &NameKey::of(&old.name));
        let name = if taken {
            Some(self.free_name(old.parent, &old.name, self.kind(by))?)
        } else {
            None
        };
        self.emit(|seq| {
            let mark = Mark { seq, by };
            let mut state = old;
            state.status = Status::Live;
            state.ver_exist = mark;
            if let Some(name) = name {
                state.name = name;
                state.ver_name = mark;
            }
            Event::Undelete {
                seq,
                entry: id,
                state,
            }
        })
        .map(drop)
    }

    /// A directory merged into another (`create.merged_dir`) is addressed through its alias, so
    /// creates and moves into it in the same or a later batch land in the surviving directory.
    fn resolve(&self, parent: Option<EntryId>) -> Option<EntryId> {
        let mut current = parent?;
        for _ in 0..MAX_DEPTH {
            match self.state.alias(&current) {
                Some(next) => current = next,
                None => break,
            }
        }
        Some(current)
    }

    /// Makes `parent` live by undeleting deleted ancestors top-down (§5.1, "create into a
    /// deleted directory restores it"). Purged, missing or non-directory parents fail.
    fn revive_parents(
        &mut self,
        parent: Option<EntryId>,
        by: DeviceId,
    ) -> Result<Result<(), RejectCode>, EngineError> {
        let mut chain = Vec::new();
        let mut current = parent;
        while let Some(id) = current {
            let Some(state) = self.state.entry(&id) else {
                return Ok(Err(RejectCode::CreateParent));
            };
            if state.kind != EntryKind::Dir || chain.len() > MAX_DEPTH {
                return Ok(Err(RejectCode::CreateParent));
            }
            match state.status {
                Status::Live => break,
                Status::Purged => return Ok(Err(RejectCode::CreateParent)),
                Status::Deleted => {
                    chain.push(id);
                    current = state.parent;
                }
            }
        }
        for id in chain.into_iter().rev() {
            self.revive(id, by)?;
        }
        Ok(Ok(()))
    }

    /// Hub-made conflict copy of the other side's current content (§6): a new live entry
    /// next to the original, sharing its blob, labelled with that content's author.
    fn conflict_copy(&mut self, p: &Proposal, from: &EntryState) -> Result<(), EngineError> {
        let loser = from.ver_content.by;
        let name = self.free_name(from.parent, &from.name, self.kind(loser))?;
        let digest = Sha256::new()
            .chain_update(b"cpfs/conflict")
            .chain_update(p.id.as_bytes())
            .finalize();
        let mut id = [0; 16];
        id.copy_from_slice(&digest[..16]);
        let (entry, from_entry, from) = (EntryId::from_bytes(id), p.entry, from.clone());
        self.emit(|seq| {
            let mark = Mark { seq, by: loser };
            Event::ConflictCopy {
                seq,
                entry,
                from_entry,
                loser,
                state: EntryState {
                    name,
                    status: Status::Live,
                    ver_content: mark,
                    ver_name: mark,
                    ver_exist: mark,
                    ..from
                },
            }
        })
        .map(drop)
    }

    fn accept(
        &mut self,
        p: &Proposal,
        by: DeviceId,
        renamed: bool,
        build: impl FnOnce(Mark) -> EntryState,
    ) -> Result<(), EngineError> {
        let requested = match (&p.op, renamed) {
            (Op::Create { name, .. }, true) => Some(name.clone()),
            _ => None,
        };
        let (proposal, entry) = (p.id, p.entry);
        self.emit(|seq| Event::Accept {
            seq,
            proposal,
            entry,
            by,
            state: build(Mark { seq, by }),
            renamed_for_collision: renamed,
            requested_name: requested,
        })
        .map(drop)
    }

    fn proposal(&mut self, batch: &Batch, p: &Proposal) -> Result<(), EngineError> {
        if let Some(of_seq) = self.state.processed(&p.id) {
            let proposal = p.id;
            return self
                .emit(|seq| Event::Verdict {
                    seq,
                    proposal,
                    of_seq,
                })
                .map(drop);
        }
        let by = batch.device;
        match &p.op {
            Op::Edit { content } => self.edit(by, p, *content),
            Op::Delete => self.delete(by, p),
            Op::Purge => self.purge(by, p),
            Op::Move { parent, name } => {
                let parent = self.resolve(*parent);
                self.move_entry(by, p, parent, name)
            }
            Op::Create { .. } => self.create(by, batch.applied_seq, p),
        }
    }

    /// §5.1: the winner by `wins` decides whether the file exists; the loser's content is
    /// always kept as a conflict copy.
    fn edit(&mut self, by: DeviceId, p: &Proposal, content: Content) -> Result<(), EngineError> {
        let Some(e) = self.state.entry(&p.entry).cloned() else {
            return self.reject(p, RejectCode::EntryUnknown, None);
        };
        if e.status == Status::Purged {
            return self.reject(p, RejectCode::EntryPurged, None);
        }
        if e.kind == EntryKind::Dir {
            return self.reject(p, RejectCode::BatchInvalid, None);
        }
        if self.stale(by, p, Group::ContentExist) {
            return self.reject(p, RejectCode::ProposalStale, None);
        }
        let rivals = self.content_rivals(by, p);
        if !self.p_wins(by, &rivals) {
            return self.reject(p, RejectCode::ConflictLost, None);
        }
        let deleted = e.status == Status::Deleted;
        let mut renamed = None;
        if deleted {
            if let Err(code) = self.revive_parents(e.parent, by)? {
                let code = if code == RejectCode::CreateParent {
                    RejectCode::EntryPurged
                } else {
                    code
                };
                return self.reject(p, code, None);
            }
            if self.state.key_taken(e.parent, &NameKey::of(&e.name)) {
                renamed = Some(self.free_name(e.parent, &e.name, self.kind(by))?);
            }
        } else if e.ver_content.seq.get() > p.base_content && e.ver_content.by != by {
            self.conflict_copy(p, &e)?;
        }
        let is_renamed = renamed.is_some();
        self.accept(p, by, is_renamed, |mark| {
            let mut state = e;
            state.content = Some(content);
            state.ver_content = mark;
            if deleted {
                state.status = Status::Live;
                state.ver_exist = mark;
            }
            if let Some(name) = renamed {
                state.name = name;
                state.ver_name = mark;
            }
            state
        })
    }

    fn delete(&mut self, by: DeviceId, p: &Proposal) -> Result<(), EngineError> {
        let Some(e) = self.state.entry(&p.entry).cloned() else {
            return self.reject(p, RejectCode::EntryUnknown, None);
        };
        if e.status == Status::Purged {
            return Ok(());
        }
        if self.stale(by, p, Group::ContentExist) {
            return self.reject(p, RejectCode::ProposalStale, None);
        }
        if e.status == Status::Deleted {
            // A delete that saw the deletion adds nothing. A concurrent one is still recorded,
            // or a lower-ranked concurrent edit arriving later would beat only the first
            // deleter and resurrect the file (found by the E4 arrival-order model, 2026-10-15).
            if p.base_exist >= e.ver_exist.seq.get() {
                return Ok(());
            }
            return self.accept(p, by, false, |mark| EntryState {
                ver_exist: mark,
                ..e
            });
        }
        if e.kind == EntryKind::Dir && !self.state.live_children(p.entry).is_empty() {
            return self.reject(p, RejectCode::DeleteNotEmpty, None);
        }
        let rivals = self.content_rivals(by, p);
        if !self.p_wins(by, &rivals) {
            return self.reject(p, RejectCode::DeleteEditedConcurrently, None);
        }
        if e.kind == EntryKind::File
            && e.ver_content.seq.get() > p.base_content
            && e.ver_content.by != by
        {
            self.conflict_copy(p, &e)?;
        }
        self.accept(p, by, false, |mark| EntryState {
            status: Status::Deleted,
            ver_exist: mark,
            ..e
        })
    }

    /// I5: destroys exactly the confirmed version, never a newer one.
    fn purge(&mut self, by: DeviceId, p: &Proposal) -> Result<(), EngineError> {
        let Some(e) = self.state.entry(&p.entry).cloned() else {
            return self.reject(p, RejectCode::EntryUnknown, None);
        };
        if e.status == Status::Purged {
            return Ok(());
        }
        if e.kind == EntryKind::Dir && !self.state.live_children(p.entry).is_empty() {
            return self.reject(p, RejectCode::DeleteNotEmpty, None);
        }
        if e.ver_content.seq.get() != p.base_content {
            return self.reject(p, RejectCode::PurgeNewerVersion, None);
        }
        let entry = p.entry;
        self.emit(|seq| Event::Purge {
            seq,
            entry,
            state: EntryState {
                status: Status::Purged,
                ver_exist: Mark { seq, by },
                ..e
            },
        })
        .map(drop)
    }

    /// §5.2 `move`: name conflicts follow `wins`; a deleted entry stays deleted.
    fn move_entry(
        &mut self,
        by: DeviceId,
        p: &Proposal,
        parent: Option<EntryId>,
        name: &Name,
    ) -> Result<(), EngineError> {
        let Some(e) = self.state.entry(&p.entry).cloned() else {
            return self.reject(p, RejectCode::EntryUnknown, None);
        };
        match e.status {
            Status::Purged => return self.reject(p, RejectCode::EntryPurged, None),
            Status::Deleted => return self.reject(p, RejectCode::MoveDeleted, None),
            Status::Live => {}
        }
        if self.stale(by, p, Group::Name) {
            return self.reject(p, RejectCode::ProposalStale, None);
        }
        let rivals = self.name_rivals(by, p);
        if !self.p_wins(by, &rivals) {
            return self.reject(p, RejectCode::NameLost, None);
        }
        if let Some(target) = parent {
            let usable = self
                .state
                .entry(&target)
                .is_some_and(|t| t.kind == EntryKind::Dir && t.status == Status::Live);
            if !usable {
                return self.reject(p, RejectCode::MoveParent, None);
            }
        }
        if self.is_ancestor_or_self(p.entry, parent) {
            return self.reject(p, RejectCode::MoveCycle, None);
        }
        let holder = self
            .state
            .live_named(parent, name)
            .filter(|h| *h != p.entry);
        let mut renamed = holder.is_some();
        // The holder moves away later in this batch (names that trade places, a↔b or a cycle):
        // it steps aside under a conflict name, keeping its name version, and its own move then
        // gives it the name the sender chose. Should that move fail, the holder keeps the conflict
        // name, as the mover would have.
        if let Some(h) = holder
            && self.leaving.get(&h).is_some_and(|n| *n > 0)
        {
            let existing = self
                .state
                .entry(&h)
                .cloned()
                .ok_or(EngineError::Model(cpfs_index::ModelError::Invariant))?;
            let aside = self.free_name(
                existing.parent,
                &existing.name,
                self.kind(existing.ver_name.by),
            )?;
            self.emit(|seq| Event::RenameForCollision {
                seq,
                entry: h,
                state: EntryState {
                    name: aside,
                    ..existing
                },
            })?;
            renamed = false;
        }
        let name = if renamed {
            self.free_name(parent, name, self.kind(by))?
        } else {
            name.clone()
        };
        self.accept(p, by, renamed, |mark| EntryState {
            parent,
            name,
            ver_name: mark,
            ..e
        })
    }

    /// Live entry in `parent`, created after `applied_seq` (or listed in `unseen`), whose name
    /// at creation had the same key, with the same kind and, for files, the same hash.
    fn concurrent_twin(
        &self,
        parent: Option<EntryId>,
        name: &Name,
        kind: EntryKind,
        content: Option<Content>,
        is_concurrent: &dyn Fn(EntryId, Option<(u64, DeviceId)>) -> bool,
    ) -> Option<EntryId> {
        let key = NameKey::of(name);
        self.state.live_in(parent).into_iter().find(|id| {
            let (Some(state), Some(history)) = (self.state.entry(id), self.state.history(id))
            else {
                return false;
            };
            let created = history.exist.first().map(|c| (c.seq.get(), c.by));
            let original = history
                .created_as
                .as_ref()
                .or(history.name.first().map(|n| &n.name))
                .map(NameKey::of);
            let same_content = match (state.content, content) {
                (Some(a), Some(b)) => a.sha256 == b.sha256,
                (None, None) => true,
                _ => false,
            };
            is_concurrent(*id, created)
                && original.as_ref() == Some(&key)
                && state.kind == kind
                && same_content
        })
    }

    /// §5.2 `create`, with the concurrent-create rules for an existing same-key entry.
    fn create(&mut self, by: DeviceId, applied_seq: u64, p: &Proposal) -> Result<(), EngineError> {
        let Op::Create {
            parent,
            name,
            kind,
            content,
            unseen,
        } = &p.op
        else {
            return self.reject(p, RejectCode::BatchInvalid, None);
        };
        let (kind, content) = (*kind, *content);
        // The sender's own directory was merged into this one: it never saw this directory's
        // entries next to its file, so every same-key entry here counts as concurrent.
        let resolved = self.resolve(*parent);
        let applied_seq = if resolved == *parent { applied_seq } else { 0 };
        let parent = resolved;
        let joined = self.joined.clone();
        let is_concurrent = |id: EntryId, created: Option<(u64, DeviceId)>| {
            !joined.contains(&id) && concurrent(created, applied_seq, by, unseen.contains(&id))
        };
        if self.state.entry(&p.entry).is_some() {
            return self.reject(p, RejectCode::EntryExists, None);
        }
        if (kind == EntryKind::File) != content.is_some() {
            return self.reject(p, RejectCode::BatchInvalid, None);
        }
        if let Err(code) = self.revive_parents(parent, by)? {
            return self.reject(p, code, None);
        }
        // A concurrent twin created under the same original name (same kind, and same hash
        // for files) is the same thing, even if a collision has renamed it meanwhile;
        // otherwise the number of copies would depend on arrival order (E4b, 2026-10-15).
        if let Some(twin) = self.concurrent_twin(parent, name, kind, content, &is_concurrent) {
            let code = if kind == EntryKind::Dir {
                RejectCode::CreateMergedDir
            } else {
                RejectCode::CreateDuplicate
            };
            return self.reject(p, code, Some(twin));
        }
        let mut final_name = name.clone();
        let mut renamed = false;
        if let Some(x) = self.state.live_named(parent, name) {
            let existing = self
                .state
                .entry(&x)
                .cloned()
                .ok_or(EngineError::Model(cpfs_index::ModelError::Invariant))?;
            let created = self
                .state
                .history(&x)
                .and_then(|h| h.exist.first())
                .map(|c| (c.seq.get(), c.by));
            let concurrent = is_concurrent(x, created);
            let same_content = matches!(
                (existing.content, content),
                (Some(a), Some(b)) if a.sha256 == b.sha256
            );
            let author = existing.ver_name.by;
            if concurrent && existing.kind == EntryKind::Dir && kind == EntryKind::Dir {
                return self.reject(p, RejectCode::CreateMergedDir, Some(x));
            }
            if concurrent
                && kind == EntryKind::File
                && existing.kind == EntryKind::File
                && same_content
            {
                return self.reject(p, RejectCode::CreateDuplicate, Some(x));
            }
            if concurrent && wins(by, author, self.members) {
                let new_name =
                    self.free_name(existing.parent, &existing.name, self.kind(author))?;
                self.emit(|seq| Event::RenameForCollision {
                    seq,
                    entry: x,
                    state: EntryState {
                        name: new_name,
                        ..existing
                    },
                })?;
            } else {
                final_name = self.free_name(parent, name, self.kind(by))?;
                renamed = true;
            }
        }
        self.accept(p, by, renamed, |mark| EntryState {
            parent,
            name: final_name,
            kind,
            status: Status::Live,
            content,
            ver_content: mark,
            ver_name: mark,
            ver_exist: mark,
        })
    }
}

/// Deeper chains than this are treated as corrupt rather than walked forever.
const MAX_DEPTH: usize = 4096;

/// ADR-003 §5.2 step 1: an existing entry is a concurrent create when the sender could not have
/// seen it: created after the batch's `applied_seq` by another device, or listed in `unseen`.
/// The sender's own creations (same batch or an earlier one) are never concurrent: it made them
/// itself, so a same-key name next to one is step 2 (Ubuntu holding `a.txt` and `A.txt`).
fn concurrent(
    created: Option<(u64, DeviceId)>,
    applied_seq: u64,
    by: DeviceId,
    unseen: bool,
) -> bool {
    unseen || created.is_some_and(|(seq, creator)| seq > applied_seq && creator != by)
}
