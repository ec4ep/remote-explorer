//! Canonical state of one item: what applying the log up to `head` gives (ADR-003 §1-§2).
//! Changed only through `apply`, which validates the whole event before touching anything.
use crate::model::{
    BlobId, ContentChange, EntryId, EntryKind, EntryState, Event, ExistChange, Group, History,
    Mark, ModelError, NameChange, ProposalId, RejectCode, Seq, Status,
};
use cpfs_core_types::DeviceId;
use cpfs_path_model::{Name, NameKey};
use std::collections::BTreeMap;

type DeviceKey = [u8; 32];

/// Everything that is stored; derived indexes are rebuilt by [`Canonical::restore`].
#[derive(Clone, Debug, Default)]
pub struct CanonicalParts {
    pub head: u64,
    pub entries: Vec<(EntryId, EntryState)>,
    pub history: Vec<(EntryId, History)>,
    pub processed: Vec<(ProposalId, Seq)>,
    pub last_by: Vec<(DeviceId, EntryId, Group, Seq)>,
    pub aliases: Vec<(EntryId, EntryId)>,
}

#[derive(Clone, Default, Eq, PartialEq)]
pub struct Canonical {
    head: u64,
    entries: BTreeMap<EntryId, EntryState>,
    history: BTreeMap<EntryId, History>,
    /// Live entries only: no two share a key in one directory (ADR-003 §5.2).
    names: BTreeMap<(Option<EntryId>, NameKey), EntryId>,
    processed: BTreeMap<ProposalId, Seq>,
    last_by_device: BTreeMap<(DeviceKey, EntryId, Group), Seq>,
    blob_refs: BTreeMap<BlobId, u32>,
    aliases: BTreeMap<EntryId, EntryId>,
}

fn mark_ok(new: Mark, old: Option<Mark>, seq: Seq) -> bool {
    old == Some(new) || new.seq == seq
}

impl Canonical {
    pub fn new() -> Self {
        Self::default()
    }

    /// Last applied `seq`; 0 before the first event.
    pub fn head(&self) -> u64 {
        self.head
    }

    pub fn next_seq(&self) -> Result<Seq, ModelError> {
        Seq::new(self.head + 1)
    }

    pub fn entry(&self, id: &EntryId) -> Option<&EntryState> {
        self.entries.get(id)
    }

    pub fn entries(&self) -> impl Iterator<Item = (&EntryId, &EntryState)> {
        self.entries.iter()
    }

    pub fn history(&self, id: &EntryId) -> Option<&History> {
        self.history.get(id)
    }

    /// The live entry holding this name's key in `parent`, if any.
    pub fn live_named(&self, parent: Option<EntryId>, name: &Name) -> Option<EntryId> {
        self.names.get(&(parent, NameKey::of(name))).copied()
    }

    /// Whether a live entry in `parent` already holds this comparison key.
    pub fn key_taken(&self, parent: Option<EntryId>, key: &NameKey) -> bool {
        self.names.contains_key(&(parent, key.clone()))
    }

    /// Live direct children of a directory, in a deterministic order.
    pub fn live_children(&self, dir: EntryId) -> Vec<EntryId> {
        self.live_in(Some(dir))
    }

    /// Live entries directly in `parent` (`None`: the item root), in a deterministic order.
    pub fn live_in(&self, parent: Option<EntryId>) -> Vec<EntryId> {
        self.names
            .iter()
            .filter(|((p, _), _)| *p == parent)
            .map(|(_, id)| *id)
            .collect()
    }

    pub fn processed(&self, proposal: &ProposalId) -> Option<Seq> {
        self.processed.get(proposal).copied()
    }

    /// Last `seq` at which a proposal of `device` changed `group` of `entry`; 0 if never.
    pub fn last_by(&self, device: &DeviceId, entry: EntryId, group: Group) -> u64 {
        self.last_by_device
            .get(&(*device.as_bytes(), entry, group))
            .map_or(0, |s| s.get())
    }

    pub fn blob_refs(&self, blob: &BlobId) -> u32 {
        self.blob_refs.get(blob).copied().unwrap_or(0)
    }

    /// Directory merged into another by `create.merged_dir`.
    pub fn alias(&self, id: &EntryId) -> Option<EntryId> {
        self.aliases.get(id).copied()
    }

    /// `start` and its ancestors up to the item root; stops on a cycle in corrupt state.
    fn ancestors(&self, start: Option<EntryId>) -> impl Iterator<Item = EntryId> + '_ {
        let limit = self.entries.len() + 1;
        std::iter::successors(start, |id| self.entries.get(id).and_then(|s| s.parent)).take(limit)
    }

    /// Rebuilds a state from stored parts and refuses anything `verify` would refuse.
    pub fn restore(parts: CanonicalParts) -> Result<Self, ModelError> {
        let mut state = Self {
            head: parts.head,
            entries: parts.entries.into_iter().collect(),
            history: parts.history.into_iter().collect(),
            processed: parts.processed.into_iter().collect(),
            last_by_device: parts
                .last_by
                .into_iter()
                .map(|(d, e, g, s)| ((*d.as_bytes(), e, g), s))
                .collect(),
            aliases: parts.aliases.into_iter().collect(),
            ..Self::default()
        };
        for (id, entry) in &state.entries {
            if entry.status == Status::Live {
                state
                    .names
                    .insert((entry.parent, NameKey::of(&entry.name)), *id);
            }
            if let (true, Some(content)) = (entry.status != Status::Purged, entry.content) {
                *state.blob_refs.entry(content.blob).or_default() += 1;
            }
        }
        state.verify()?;
        Ok(state)
    }

    pub fn processed_all(&self) -> impl Iterator<Item = (ProposalId, Seq)> + '_ {
        self.processed.iter().map(|(p, s)| (*p, *s))
    }

    /// `last_by` rows of one entry.
    /// Jumps from device to device (there are a few) instead of reading every row: saving an
    /// entry must not cost the size of the whole item.
    pub fn last_by_of(&self, entry: EntryId) -> Vec<(DeviceId, Group, Seq)> {
        use std::ops::Bound::{Excluded, Unbounded};
        let mut out = Vec::new();
        let mut next = self.last_by_device.keys().next().map(|(d, _, _)| *d);
        while let Some(device) = next {
            for group in [Group::ContentExist, Group::Name] {
                if let Some(s) = self.last_by_device.get(&(device, entry, group)) {
                    out.push((DeviceId::from_bytes(device), group, *s));
                }
            }
            let last = (device, EntryId::from_bytes([0xff; 16]), Group::Name);
            next = self
                .last_by_device
                .range((Excluded(last), Unbounded))
                .next()
                .map(|((d, _, _), _)| *d);
        }
        out
    }

    pub fn aliases_all(&self) -> impl Iterator<Item = (EntryId, EntryId)> + '_ {
        self.aliases.iter().map(|(a, b)| (*a, *b))
    }

    /// Recomputes every derived structure from the entries and compares. For property tests,
    /// and for state loaded from a checkpoint or the database, which is not trusted as is.
    pub fn verify(&self) -> Result<(), ModelError> {
        let mut names = BTreeMap::new();
        let mut blobs: BTreeMap<BlobId, u32> = BTreeMap::new();
        let within = |seq: Seq| seq.get() <= self.head;
        let marks_ok = self.entries.values().all(|s| {
            within(s.ver_content.seq) && within(s.ver_name.seq) && within(s.ver_exist.seq)
        });
        if !marks_ok
            || !self.processed.values().all(|s| within(*s))
            || !self.last_by_device.values().all(|s| within(*s))
            || self.history.keys().any(|id| !self.entries.contains_key(id))
        {
            return Err(ModelError::Invariant);
        }
        for (id, state) in &self.entries {
            if self.ancestors(state.parent).any(|a| a == *id) {
                return Err(ModelError::Invariant);
            }
            if let Some(parent) = state.parent {
                let parent_state = self.entries.get(&parent).ok_or(ModelError::Invariant)?;
                if parent_state.kind != EntryKind::Dir
                    || (state.status == Status::Live && parent_state.status != Status::Live)
                {
                    return Err(ModelError::Invariant);
                }
            }
            if state.status == Status::Live
                && names
                    .insert((state.parent, NameKey::of(&state.name)), *id)
                    .is_some()
            {
                return Err(ModelError::Invariant);
            }
            if let (true, Some(content)) = (state.status != Status::Purged, state.content) {
                *blobs.entry(content.blob).or_default() += 1;
            }
        }
        if names != self.names || blobs != self.blob_refs {
            return Err(ModelError::Invariant);
        }
        Ok(())
    }

    pub fn apply(&mut self, event: &Event) -> Result<(), ModelError> {
        let seq = event.seq();
        if seq.get() != self.head + 1 {
            return Err(ModelError::Sequence);
        }
        match event {
            Event::Accept {
                proposal,
                entry,
                by,
                state,
                requested_name,
                ..
            } => {
                let created = !self.entries.contains_key(entry);
                if requested_name.is_some() && !created {
                    return Err(ModelError::Invariant);
                }
                self.put(*entry, state, seq, false)?;
                if let (Some(name), Some(history)) = (requested_name, self.history.get_mut(entry)) {
                    history.created_as = Some(name.clone());
                }
                self.processed.insert(*proposal, seq);
                let device = *by.as_bytes();
                if state.ver_content.seq == seq || state.ver_exist.seq == seq {
                    self.last_by_device
                        .insert((device, *entry, Group::ContentExist), seq);
                }
                if state.ver_name.seq == seq {
                    self.last_by_device
                        .insert((device, *entry, Group::Name), seq);
                }
            }
            Event::Reject {
                proposal,
                entry,
                code,
                existing,
                ..
            } => {
                if *code == RejectCode::CreateMergedDir {
                    let target = existing.ok_or(ModelError::Invariant)?;
                    self.aliases.insert(*entry, target);
                }
                self.processed.insert(*proposal, seq);
            }
            Event::BatchReject { .. } | Event::Verdict { .. } => {}
            Event::ConflictCopy { entry, state, .. } => {
                if self.entries.contains_key(entry) || state.status != Status::Live {
                    return Err(ModelError::Invariant);
                }
                self.put(*entry, state, seq, false)?;
            }
            Event::RenameForCollision { entry, state, .. } => {
                let old = self.entries.get(entry).ok_or(ModelError::Invariant)?;
                if old.ver_name != state.ver_name || old.status != Status::Live {
                    return Err(ModelError::Invariant);
                }
                self.put(*entry, state, seq, true)?;
            }
            Event::Undelete { entry, state, .. } => {
                let old = self.entries.get(entry).ok_or(ModelError::Invariant)?;
                if old.status != Status::Deleted || state.status != Status::Live {
                    return Err(ModelError::Invariant);
                }
                self.put(*entry, state, seq, false)?;
            }
            Event::Purge { entry, state, .. } => {
                let old = self.entries.get(entry).ok_or(ModelError::Invariant)?;
                if old.status == Status::Purged || state.status != Status::Purged {
                    return Err(ModelError::Invariant);
                }
                self.put(*entry, state, seq, false)?;
            }
        }
        self.head = seq.get();
        Ok(())
    }

    /// Validates `new` against the current state, then updates entry, name index, history
    /// and blob counts together. `rename` records a name change whose author is unchanged.
    fn put(
        &mut self,
        id: EntryId,
        new: &EntryState,
        seq: Seq,
        rename: bool,
    ) -> Result<(), ModelError> {
        let old = self.entries.get(&id);
        let marks_ok = mark_ok(new.ver_content, old.map(|o| o.ver_content), seq)
            && mark_ok(new.ver_name, old.map(|o| o.ver_name), seq)
            && mark_ok(new.ver_exist, old.map(|o| o.ver_exist), seq);
        let shape_ok = match new.kind {
            EntryKind::File => new.content.is_some(),
            EntryKind::Dir => new.content.is_none(),
        };
        if !marks_ok || !shape_ok || old.is_some_and(|o| o.kind != new.kind) {
            return Err(ModelError::Invariant);
        }
        if let Some(parent) = new.parent {
            let parent_state = self.entries.get(&parent).ok_or(ModelError::Invariant)?;
            let parent_live = parent_state.status == Status::Live;
            if parent == id
                || parent_state.kind != EntryKind::Dir
                || (new.status == Status::Live && !parent_live)
            {
                return Err(ModelError::Invariant);
            }
        }
        // A directory leaves `Live` only when empty, and never moves under itself.
        let was_live = old.is_some_and(|o| o.status == Status::Live);
        if was_live && new.status != Status::Live && !self.live_children(id).is_empty() {
            return Err(ModelError::Invariant);
        }
        if self.ancestors(new.parent).any(|a| a == id) {
            return Err(ModelError::Invariant);
        }
        let new_key = (new.parent, NameKey::of(&new.name));
        if new.status == Status::Live
            && self.names.get(&new_key).is_some_and(|holder| *holder != id)
        {
            return Err(ModelError::Invariant);
        }
        let counted = |s: &EntryState| s.status != Status::Purged;
        let old_blob = old
            .filter(|o| counted(o))
            .and_then(|o| o.content.map(|c| c.blob));
        if old_blob.is_some_and(|b| self.blob_refs(&b) == 0) {
            return Err(ModelError::Invariant);
        }
        let content_changed = old.is_none_or(|o| o.ver_content != new.ver_content);
        let name_changed = old.is_none_or(|o| {
            o.ver_name != new.ver_name || (rename && (o.name != new.name || o.parent != new.parent))
        });
        let exist_changed = old.is_none_or(|o| o.ver_exist != new.ver_exist);
        let old_key = old
            .filter(|o| o.status == Status::Live)
            .map(|o| (o.parent, NameKey::of(&o.name)));

        // Validated: mutate.
        if let Some(key) = old_key {
            self.names.remove(&key);
        }
        if new.status == Status::Live {
            self.names.insert(new_key, id);
        }
        let history = self.history.entry(id).or_default();
        if let (true, Some(content)) = (content_changed, new.content) {
            history.content.push(ContentChange {
                seq: new.ver_content.seq,
                sha256: content.sha256,
                by: new.ver_content.by,
            });
        }
        if name_changed {
            history.name.push(NameChange {
                seq,
                name: new.name.clone(),
                parent: new.parent,
                by: new.ver_name.by,
                forced: old.is_some_and(|o| o.ver_name == new.ver_name),
            });
        }
        if exist_changed {
            history.exist.push(ExistChange {
                seq,
                status: new.status,
                by: new.ver_exist.by,
            });
        }
        // Presence was checked above, so the count is at least 1 here.
        if let Some(blob) = old_blob
            && let Some(count) = self.blob_refs.get_mut(&blob)
        {
            *count -= 1;
            if *count == 0 {
                self.blob_refs.remove(&blob);
            }
        }
        if let (true, Some(content)) = (counted(new), new.content) {
            *self.blob_refs.entry(content.blob).or_default() += 1;
        }
        self.entries.insert(id, new.clone());
        Ok(())
    }
}
