//! Local state of each device: the canonical model used by the hub log, members and
//! `sync-engine` (D29), and its SQLite storage (ADR-008).
#![forbid(unsafe_code)]

mod canonical;
mod codec;
mod local;
mod model;
mod store;

pub use canonical::{Canonical, CanonicalParts};
pub use codec::{
    MAX_PROPOSALS, MAX_SEGMENT_EVENTS, MAX_UNSEEN, decode_batch, decode_proposal, decode_segment,
    encode_batch, encode_proposal, encode_segment,
};
pub use local::Synced;
pub use model::{
    Batch, BatchId, BlobId, Content, ContentChange, EntryId, EntryKind, EntryState, Event,
    ExistChange, Group, History, MAX_SEQ, Mark, ModelError, NameChange, Op, Proposal, ProposalId,
    RejectCode, Seq, Sha256, Status,
};
pub use store::{
    DB_FILE, Intent, LOCK_FILE, MemberState, MemberWrite, OUTBOX_LAST, Store, StoreError,
};
