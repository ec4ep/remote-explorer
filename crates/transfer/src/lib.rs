//! Moves sealed objects and encrypted blobs between a device and the depot (CAPABILITY-MAP
//! `transfer`, D42): where each object lives, how it is sealed and opened, and resumable chunked
//! uploads and ranged downloads. Files on disk stay with the caller: this crate reads and writes
//! only the streams it is handed.
#![forbid(unsafe_code)]

mod blob;
mod error;
mod layout;
mod seal;

pub use blob::{
    Progress, Upload, ciphertext_size, digest_of, fetch_blob, fetch_blob_until, open_blob,
    seal_blob, send_blob, send_blob_until,
};
pub use error::TransferError;
pub use layout::{
    SegmentPlace, batch_name, batch_prefix, blob_name, fleet_keywrap_name, keywrap_name,
    parse_batch_name, parse_segment_name, segment_name, segment_prefix,
};
pub use seal::{Context, Keyring, Segment, open_batch, open_segment, seal_batch, seal_segment};
