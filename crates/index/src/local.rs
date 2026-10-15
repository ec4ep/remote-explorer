//! Layer (b) of ADR-003 §2: what this device last made its disk agree with, per attribute group.
use crate::{EntryId, EntryKind, EntryState, Sha256, Status};
use cpfs_path_model::Name;

/// For each attribute group: the canonical `seq` this device's disk was last brought to, and the
/// value that `seq` stands for. A `seq` of 0 means "never synced". These are the bases of the
/// device's proposals (ADR-003 §3).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Synced {
    pub kind: EntryKind,
    pub content_seq: u64,
    pub exist_seq: u64,
    /// Whether the entry was on this disk at `exist_seq`.
    pub live: bool,
    /// Content at `content_seq`; `None` for a directory.
    pub sha256: Option<Sha256>,
    pub name_seq: u64,
    pub parent: Option<EntryId>,
    pub name: Name,
    /// Content bases from before sync last replaced the file. The runtime sets them with
    /// [`Synced::replaced`] and clears them 10 minutes later: an editor that kept the old text
    /// in memory and saves it over the new version then conflicts instead of silently
    /// overwriting it (ADR-003 §7, in-memory editors).
    pub held_base: Option<(u64, u64)>,
}

impl Synced {
    /// Layer (b) once the disk holds exactly `state`, both groups.
    pub fn of(state: &EntryState) -> Self {
        let mut synced = Self {
            kind: state.kind,
            content_seq: 0,
            exist_seq: 0,
            live: false,
            sha256: None,
            name_seq: 0,
            parent: state.parent,
            name: state.name.clone(),
            held_base: None,
        };
        synced.take_content(state);
        synced.take_name(state);
        synced
    }

    /// The content–exist group now matches `state`.
    pub fn take_content(&mut self, state: &EntryState) {
        self.content_seq = state.ver_content.seq.get();
        self.exist_seq = state.ver_exist.seq.get();
        self.live = state.status == Status::Live;
        self.sha256 = state.content.map(|content| content.sha256);
        self.held_base = None;
    }

    /// Sync replaced the content with `state`'s: keep the bases from before, for 10 minutes.
    pub fn replaced(&mut self, state: &EntryState) {
        let before = (self.content_seq, self.exist_seq);
        self.take_content(state);
        self.held_base = Some(before);
    }

    /// The name–parent group now matches `state`.
    pub fn take_name(&mut self, state: &EntryState) {
        self.name_seq = state.ver_name.seq.get();
        self.parent = state.parent;
        self.name = state.name.clone();
    }
}
