//! Canonical data model shared by the hub log, members and `sync-engine` (SPEC-sync-engine SE1,
//! ADR-003 §1, PROTOCOL §5). Pure values; no IO.
use cpfs_core_types::{Classify, DeviceId, ErrorClass};
use cpfs_path_model::Name;
use std::fmt;

/// Every integer on the wire stays below 2^53 (PROTOCOL §5).
pub const MAX_SEQ: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelError {
    /// A sequence number outside 1..=2^53-1, or an event out of order.
    Sequence,
    /// An event that would break a canonical invariant (two live names, unknown entry...).
    Invariant,
}

impl Classify for ModelError {
    fn class(&self) -> ErrorClass {
        ErrorClass::Invariant
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Sequence => "index.sequence",
            Self::Invariant => "index.invariant",
        }
    }
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for ModelError {}

macro_rules! bytes_id {
    ($name:ident, $len:expr, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
        pub struct $name([u8; $len]);

        impl $name {
            pub const fn from_bytes(bytes: [u8; $len]) -> Self {
                Self(bytes)
            }
            pub const fn as_bytes(&self) -> &[u8; $len] {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            /// Short hex prefix: identities, never content.
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "("))?;
                for byte in &self.0[..4] {
                    write!(f, "{byte:02x}")?;
                }
                f.write_str(")")
            }
        }
    };
}

bytes_id!(
    EntryId,
    16,
    "Lifetime identity of a file or directory (ADR-003 §1)."
);
bytes_id!(
    ProposalId,
    32,
    "Idempotency key of a proposal (ADR-004 §8)."
);
bytes_id!(
    BlobId,
    32,
    "Encrypted blob on Drive; shared by conflict copies."
);
bytes_id!(Sha256, 32, "SHA-256 of the plaintext content.");
bytes_id!(
    BatchId,
    16,
    "Random identity of a member's batch (ADR-004 §8)."
);

/// Position in the canonical log of an item, 1..=2^53-1.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Seq(u64);

impl Seq {
    pub fn new(value: u64) -> Result<Self, ModelError> {
        if (1..=MAX_SEQ).contains(&value) {
            Ok(Self(value))
        } else {
            Err(ModelError::Sequence)
        }
    }
    pub fn get(self) -> u64 {
        self.0
    }
    pub fn next(self) -> Result<Self, ModelError> {
        Self::new(self.0 + 1)
    }
}

/// Who last changed one attribute group, and at which `seq`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mark {
    pub seq: Seq,
    pub by: DeviceId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Live,
    Deleted,
    Purged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Content {
    pub blob: BlobId,
    pub sha256: Sha256,
    pub size: u64,
    pub mtime_ms: i64,
}

/// Full state of an entry after an event (PROTOCOL §5.2 `state`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntryState {
    /// `None` is the root of the sync item.
    pub parent: Option<EntryId>,
    /// Exact code points; comparison keys are derived, never stored instead (ADR-003 §9).
    pub name: Name,
    pub kind: EntryKind,
    pub status: Status,
    /// Files only.
    pub content: Option<Content>,
    pub ver_content: Mark,
    pub ver_name: Mark,
    pub ver_exist: Mark,
}

/// Attribute groups that conflict together (ADR-003 §4).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Group {
    ContentExist,
    Name,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContentChange {
    pub seq: Seq,
    pub sha256: Sha256,
    pub by: DeviceId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameChange {
    pub seq: Seq,
    pub name: Name,
    pub parent: Option<EntryId>,
    pub by: DeviceId,
    /// Renamed by the hub for a collision (`rename_for_collision`): `by` is still the author
    /// of the name it replaced, and nobody chose this one (D49).
    pub forced: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExistChange {
    pub seq: Seq,
    pub status: Status,
    pub by: DeviceId,
}

/// Per-attribute history, kept forever (ADR-003 §1, §9, §11).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct History {
    /// The name the creator asked for, when the hub had to give a conflict name instead.
    pub created_as: Option<Name>,
    pub content: Vec<ContentChange>,
    pub name: Vec<NameChange>,
    pub exist: Vec<ExistChange>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Op {
    /// `unseen`: same-key entries the sender knew of but did not have on disk (ADR-003 §3).
    Create {
        parent: Option<EntryId>,
        name: Name,
        kind: EntryKind,
        content: Option<Content>,
        unseen: Vec<EntryId>,
    },
    Edit {
        content: Content,
    },
    Move {
        parent: Option<EntryId>,
        name: Name,
    },
    Delete,
    /// Destroys exactly the confirmed version `base_content` (I5).
    Purge,
}

/// Bases are the `seq` the sender had synced for each attribute; 0 means "never seen".
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proposal {
    pub id: ProposalId,
    pub entry: EntryId,
    pub op: Op,
    pub base_content: u64,
    pub base_exist: u64,
    pub base_name: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Batch {
    pub id: BatchId,
    pub device: DeviceId,
    /// What the sender had applied when it built the batch; creates are judged against it.
    pub applied_seq: u64,
    pub proposals: Vec<Proposal>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RejectCode {
    EntryUnknown,
    EntryPurged,
    EntryExists,
    ConflictLost,
    DeleteEditedConcurrently,
    DeleteNotEmpty,
    NameLost,
    MoveDeleted,
    MoveCycle,
    MoveParent,
    CreateParent,
    CreateDuplicate,
    CreateMergedDir,
    PurgeNewerVersion,
    ProposalStale,
    BatchUnknownDevice,
    BatchInvalid,
}

impl RejectCode {
    /// Stable wire codes (PROTOCOL §7).
    pub fn code(self) -> &'static str {
        match self {
            Self::EntryUnknown => "entry.unknown",
            Self::EntryPurged => "entry.purged",
            Self::EntryExists => "entry.exists",
            Self::ConflictLost => "conflict.lost",
            Self::DeleteEditedConcurrently => "delete.edited_concurrently",
            Self::DeleteNotEmpty => "delete.not_empty",
            Self::NameLost => "name.lost",
            Self::MoveDeleted => "move.deleted",
            Self::MoveCycle => "move.cycle",
            Self::MoveParent => "move.parent",
            Self::CreateParent => "create.parent",
            Self::CreateDuplicate => "create.duplicate",
            Self::CreateMergedDir => "create.merged_dir",
            Self::PurgeNewerVersion => "purge.newer_version",
            Self::ProposalStale => "proposal.stale",
            Self::BatchUnknownDevice => "batch.unknown_device",
            Self::BatchInvalid => "batch.invalid",
        }
    }
}

/// Canonical log events (PROTOCOL §5.2). Each carries the full resulting state, so members
/// apply it without re-deriving anything.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    Accept {
        seq: Seq,
        proposal: ProposalId,
        entry: EntryId,
        by: DeviceId,
        state: EntryState,
        renamed_for_collision: bool,
        /// For a create renamed for a collision: the name the sender asked for.
        requested_name: Option<Name>,
    },
    Reject {
        seq: Seq,
        proposal: ProposalId,
        entry: EntryId,
        code: RejectCode,
        existing: Option<EntryId>,
    },
    BatchReject {
        seq: Seq,
        batch: BatchId,
        device: DeviceId,
        code: RejectCode,
    },
    ConflictCopy {
        seq: Seq,
        entry: EntryId,
        from_entry: EntryId,
        loser: DeviceId,
        state: EntryState,
    },
    RenameForCollision {
        seq: Seq,
        entry: EntryId,
        state: EntryState,
    },
    Undelete {
        seq: Seq,
        entry: EntryId,
        state: EntryState,
    },
    Purge {
        seq: Seq,
        entry: EntryId,
        state: EntryState,
    },
    Verdict {
        seq: Seq,
        proposal: ProposalId,
        of_seq: Seq,
    },
}

impl Event {
    pub fn seq(&self) -> Seq {
        match self {
            Self::Accept { seq, .. }
            | Self::Reject { seq, .. }
            | Self::BatchReject { seq, .. }
            | Self::ConflictCopy { seq, .. }
            | Self::RenameForCollision { seq, .. }
            | Self::Undelete { seq, .. }
            | Self::Purge { seq, .. }
            | Self::Verdict { seq, .. } => *seq,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_numbers_stay_inside_the_wire_range() {
        assert_eq!(Seq::new(0), Err(ModelError::Sequence));
        assert_eq!(Seq::new(MAX_SEQ + 1), Err(ModelError::Sequence));
        let last = Seq::new(MAX_SEQ).unwrap();
        assert_eq!(last.next(), Err(ModelError::Sequence));
        assert_eq!(Seq::new(1).unwrap().next().unwrap().get(), 2);
    }

    #[test]
    fn ids_print_a_short_prefix_only() {
        let id = EntryId::from_bytes([0xab; 16]);
        assert_eq!(format!("{id:?}"), "EntryId(abababab)");
        assert_eq!(id.as_bytes(), &[0xab; 16]);
        assert!(EntryId::from_bytes([1; 16]) < EntryId::from_bytes([2; 16]));
    }

    #[test]
    fn codes_are_stable_and_unique() {
        use RejectCode::*;
        let all = [
            EntryUnknown,
            EntryPurged,
            EntryExists,
            ConflictLost,
            DeleteEditedConcurrently,
            DeleteNotEmpty,
            NameLost,
            MoveDeleted,
            MoveCycle,
            MoveParent,
            CreateParent,
            CreateDuplicate,
            CreateMergedDir,
            PurgeNewerVersion,
            ProposalStale,
            BatchUnknownDevice,
            BatchInvalid,
        ];
        let codes: std::collections::BTreeSet<_> = all.iter().map(|c| c.code()).collect();
        assert_eq!(codes.len(), all.len());
        assert_eq!(ConflictLost.code(), "conflict.lost");
        assert_eq!(ModelError::Invariant.class(), ErrorClass::Invariant);
        assert_eq!(ModelError::Sequence.to_string(), "index.sequence");
    }
}
