//! Batches and log segments in signed, encrypted envelopes (PROTOCOL §3.1, ADR-005).
//! - The name says where an object belongs (item, author or term, object ID); the envelope must
//!   say the same, so the depot cannot move an object to another name.
//! - Epoch and trust list number are read from the envelope, then checked against what this
//!   device holds before `verify_object` checks every field again under the signature.
use crate::{SegmentPlace, TransferError};
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{
    CryptoError, Domain, EpochKey, Identity, ObjectKind, PublicIdentity, Scope, claimed_domain,
    digest, seal_object, verify_object,
};
use cpfs_index::{
    Batch, BatchId, Event, decode_batch, decode_segment, encode_batch, encode_segment,
};

/// What a receiver knows about the fleet and its items.
pub trait Keyring {
    /// The pinned trust root.
    fn root(&self) -> DeviceId;
    fn key(&self, scope: Scope, epoch: u64) -> Option<&EpochKey>;
    /// Number of the newest trust list applied.
    fn trust_n(&self) -> u64;
    /// An active member of the current trust list, or the root.
    fn member(&self, device: DeviceId) -> Option<PublicIdentity>;
    /// The hub of `item` in `term`.
    fn hub(&self, item: SyncItemId, term: u64) -> Option<PublicIdentity>;
}

/// Where the sender stands when it seals: trust root, item, key epoch, newest trust list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Context {
    pub root: DeviceId,
    pub item: SyncItemId,
    pub epoch: u64,
    pub trust_n: u64,
}

impl Context {
    fn domain(&self, object: [u8; 16], term: u64) -> Domain {
        Domain {
            root: self.root,
            scope: Scope::Item(self.item),
            object,
            epoch: self.epoch,
            term,
            trust_n: self.trust_n,
        }
    }
}

fn segment_object(place: SegmentPlace) -> [u8; 16] {
    let mut object = [0; 16];
    object[..8].copy_from_slice(&place.from.to_be_bytes());
    object[8..].copy_from_slice(&place.to.to_be_bytes());
    object
}

/// The domain to expect for an object found at a place, and the key to open it with.
fn expect<'k>(
    bytes: &[u8],
    keyring: &'k impl Keyring,
    kind: ObjectKind,
    item: SyncItemId,
    object: [u8; 16],
    term: u64,
) -> Result<(DeviceId, Domain, &'k EpochKey), TransferError> {
    let (claimed_kind, author, claimed) = claimed_domain(bytes)?;
    let expected = Domain {
        root: keyring.root(),
        scope: Scope::Item(item),
        object,
        epoch: claimed.epoch,
        term,
        trust_n: claimed.trust_n,
    };
    if claimed_kind != kind || claimed != expected {
        return Err(TransferError::Mismatch);
    }
    if claimed.trust_n > keyring.trust_n() {
        return Err(TransferError::TrustBehind);
    }
    let key = keyring
        .key(expected.scope, expected.epoch)
        .ok_or(TransferError::MissingKey)?;
    Ok((author, expected, key))
}

pub fn seal_batch(
    identity: &Identity,
    key: &EpochKey,
    at: &Context,
    batch: &Batch,
) -> Result<Vec<u8>, TransferError> {
    if batch.device != identity.public().device_id() {
        return Err(TransferError::Mismatch);
    }
    let body = encode_batch(batch)?;
    let domain = at.domain(*batch.id.as_bytes(), 0);
    Ok(seal_object(
        identity,
        key,
        ObjectKind::Batch,
        &domain,
        &body,
    )?)
}

/// A batch found under `dev/<device>/…/b/<pos>-<id>`: sealed by that device, an active member.
/// `pos` is not signed: the depot can reorder a device's batches, as it could delay them; the hub
/// does not rely on it beyond listing order (batches are independent, PROTOCOL §6).
pub fn open_batch(
    bytes: &[u8],
    keyring: &impl Keyring,
    item: SyncItemId,
    device: DeviceId,
    id: BatchId,
) -> Result<Batch, TransferError> {
    let (author, expected, key) =
        expect(bytes, keyring, ObjectKind::Batch, item, *id.as_bytes(), 0)?;
    if author != device {
        return Err(TransferError::Mismatch);
    }
    let envelope = verify_object(bytes, ObjectKind::Batch, &expected, |author, _, _| {
        keyring.member(author).ok_or(CryptoError::Domain)
    })?;
    let batch = decode_batch(&envelope.open(key)?)?;
    if batch.id != id || batch.device != device {
        return Err(TransferError::Mismatch);
    }
    Ok(batch)
}

/// Consecutive events of the log, and the hash of the segment before them (zero for the first),
/// so a member notices a segment that was dropped or replaced.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Segment {
    pub prev: [u8; 32],
    pub events: Vec<Event>,
}

/// Seals a segment of the hub of `term`; returns where it goes, the sealed bytes, and the hash
/// the next segment names as `prev`.
pub fn seal_segment(
    identity: &Identity,
    key: &EpochKey,
    at: &Context,
    term: u64,
    segment: &Segment,
) -> Result<(SegmentPlace, Vec<u8>, [u8; 32]), TransferError> {
    let (Some(first), Some(last)) = (segment.events.first(), segment.events.last()) else {
        return Err(TransferError::Mismatch);
    };
    let place = SegmentPlace {
        term,
        from: first.seq().get(),
        to: last.seq().get(),
    };
    let mut body = segment.prev.to_vec();
    body.extend(encode_segment(&segment.events)?);
    let domain = at.domain(segment_object(place), term);
    let sealed = seal_object(identity, key, ObjectKind::Segment, &domain, &body)?;
    Ok((place, sealed, digest(&body)))
}

/// A segment found at `place`: sealed by the hub of its term, holding exactly the events the name
/// promises. Returns it with its hash. The caller checks `prev` against the hash of the segment
/// it applied before (a dropped or forked segment, PROTOCOL §6); this function cannot.
pub fn open_segment(
    bytes: &[u8],
    keyring: &impl Keyring,
    item: SyncItemId,
    place: SegmentPlace,
) -> Result<(Segment, [u8; 32]), TransferError> {
    let (_, expected, key) = expect(
        bytes,
        keyring,
        ObjectKind::Segment,
        item,
        segment_object(place),
        place.term,
    )?;
    let envelope = verify_object(bytes, ObjectKind::Segment, &expected, |author, _, _| {
        keyring
            .hub(item, place.term)
            .filter(|hub| hub.device_id() == author)
            .ok_or(CryptoError::Domain)
    })?;
    let body = envelope.open(key)?;
    let (prev, events) = body
        .split_first_chunk::<32>()
        .ok_or(TransferError::Mismatch)?;
    let events = decode_segment(events)?;
    let bounds = (
        events.first().map(|e| e.seq().get()),
        events.last().map(|e| e.seq().get()),
    );
    if bounds != (Some(place.from), Some(place.to)) {
        return Err(TransferError::Mismatch);
    }
    Ok((
        Segment {
            prev: *prev,
            events,
        },
        digest(&body),
    ))
}
