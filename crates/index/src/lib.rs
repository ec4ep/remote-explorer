//! Local state of each device. This slice holds the canonical model used by the hub log,
//! members and `sync-engine` (D29); SQLite storage follows (ADR-008).
#![forbid(unsafe_code)]

mod canonical;
mod model;

pub use canonical::Canonical;
pub use model::{
    Batch, BatchId, BlobId, Content, ContentChange, EntryId, EntryKind, EntryState, Event,
    ExistChange, Group, History, MAX_SEQ, Mark, ModelError, NameChange, Op, Proposal, ProposalId,
    RejectCode, Seq, Sha256, Status,
};
