//! Where objects live on the depot (ADR-009 §2). Names hold only opaque IDs and fixed-width hex
//! numbers, so listing order is send order:
//! - `dev/<device>/i/<item>/b/<pos>-<batch>`: a member's batches, `pos` counting up per item;
//! - `dev/<device>/i/<item>/blob/<blob>`: blobs, under the device whose proposal brought them
//!   (`ver_content.by` of the state that names the blob);
//! - `hub/i/<item>/s/<term>-<from>-<to>`: log segments of the hub;
//! - `hub/i/<item>/kw/<epoch>/<recipient>`: the item key of an epoch, wrapped to one member;
//! - `hub/fleet/kw/<epoch>/<recipient>`: the fleet key of an epoch (ADR-010 §4), likewise.
use cpfs_channel::{
    ChannelError,
    proto::{ObjectName, Prefix, hex, hex_array},
};
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_index::{BatchId, BlobId};

fn number(text: &str) -> Option<u64> {
    hex_array::<8>(text).ok().map(u64::from_be_bytes)
}

pub fn batch_prefix(device: DeviceId, item: SyncItemId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("dev/{device}/i/{item}/b/"))
}

pub fn batch_name(
    device: DeviceId,
    item: SyncItemId,
    pos: u64,
    batch: BatchId,
) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!(
        "dev/{device}/i/{item}/b/{pos:016x}-{}",
        hex(batch.as_bytes())
    ))
}

/// `pos` and batch ID of a name under `batch_prefix(device, item)`.
pub fn parse_batch_name(
    name: &ObjectName,
    device: DeviceId,
    item: SyncItemId,
) -> Option<(u64, BatchId)> {
    let rest = name
        .as_str()
        .strip_prefix(batch_prefix(device, item).ok()?.as_str())?;
    let (pos, id) = rest.split_once('-')?;
    Some((number(pos)?, BatchId::from_bytes(hex_array(id).ok()?)))
}

pub fn blob_name(
    owner: DeviceId,
    item: SyncItemId,
    blob: BlobId,
) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!(
        "dev/{owner}/i/{item}/blob/{}",
        hex(blob.as_bytes())
    ))
}

pub fn segment_prefix(item: SyncItemId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("hub/i/{item}/s/"))
}

/// Term of the hub that wrote a segment, and its first and last seq.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SegmentPlace {
    pub term: u64,
    pub from: u64,
    pub to: u64,
}

pub fn segment_name(item: SyncItemId, place: SegmentPlace) -> Result<ObjectName, ChannelError> {
    let SegmentPlace { term, from, to } = place;
    ObjectName::parse(&format!("hub/i/{item}/s/{term:016x}-{from:016x}-{to:016x}"))
}

pub fn parse_segment_name(name: &ObjectName, item: SyncItemId) -> Option<SegmentPlace> {
    let rest = name
        .as_str()
        .strip_prefix(segment_prefix(item).ok()?.as_str())?;
    let mut parts = rest.split('-');
    let place = SegmentPlace {
        term: number(parts.next()?)?,
        from: number(parts.next()?)?,
        to: number(parts.next()?)?,
    };
    (parts.next().is_none() && place.from <= place.to).then_some(place)
}

/// The fleet key of `epoch` wrapped to `recipient`, written by the trust root.
pub fn fleet_keywrap_name(epoch: u64, recipient: DeviceId) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!("hub/fleet/kw/{epoch:016x}/{recipient}"))
}

/// The item key of `epoch` wrapped to `recipient`, written by the hub.
pub fn keywrap_name(
    item: SyncItemId,
    epoch: u64,
    recipient: DeviceId,
) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!("hub/i/{item}/kw/{epoch:016x}/{recipient}"))
}
