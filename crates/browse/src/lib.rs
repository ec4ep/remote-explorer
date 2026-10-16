//! Shared folders, browsing and remote operations between the devices of one fleet (ADR-010,
//! CAPABILITY-MAP `browse`):
//! - what a device publishes about its shares (`Summary`) and keeps for itself (`Share`);
//! - what one device asks of another (`RemoteOp`) and what it gets back (`OpResult`);
//! - their bodies, their names on the depot and their envelopes under the fleet key;
//! - the rules a target applies before it does anything (`admit`, `Seen`, `local_path`).
//!
//! No IO here: the runtime moves the objects and does the work through its bounded path layer.
mod codec;
mod error;
mod model;
mod names;
mod rules;
mod seal;

pub use codec::{
    MAX_CODE, MAX_ENTRIES, MAX_ITEMS, MAX_LABEL, MAX_LISTING_BYTES, MAX_LOCAL_PATH, MAX_NAME,
    MAX_PATH, MAX_SHARES, decode_op, decode_result, decode_seen, decode_shares, decode_summary,
    encode_op, encode_result, encode_seen, encode_shares, encode_summary, fit_listing,
};
pub use error::BrowseError;
pub use model::{
    BlobRef, Entry, EntryKind, ItemInfo, Listed, OpId, OpKind, OpResult, Outcome, Perms, RemoteOp,
    Share, ShareId, ShareInfo, Stamp, Summary,
};
pub use names::{
    Place, answered_prefix, op_name, op_prefix, place, result_name, result_prefix, sent_prefix,
    summary_name, summary_prefix, xfer_name, xfer_prefix,
};
pub use rules::{
    CLOCK_SLACK_MS, MAX_LIFETIME_MS, MAX_SEEN, MAX_SEEN_PER_DEVICE, MAX_TRANSFER, Seen, admit,
    local_child, local_path, timely,
};
pub use seal::{
    open_op, open_result, open_summary, open_xfer, seal_op, seal_result, seal_summary, seal_xfer,
    xfer_claim_len,
};
