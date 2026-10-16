//! Operations, results and share summaries in signed envelopes under the fleet key (ADR-010
//! §3–§4).
//! - The name says who wrote an object, for whom, and which operation or summary it is; the
//!   envelope and the body must say the same, so the depot cannot move an object elsewhere.
//! - The author must be the root or an active member of the trust list this device holds now:
//!   a revoked device is refused even with a fleet key it kept.
//! - Epoch and trust list number come from the envelope, are checked against what this device
//!   holds, then `verify_object` checks every field again under the signature.
use crate::{
    BrowseError, OpId, OpResult, RemoteOp, Summary, decode_op, decode_result, decode_summary,
    encode_op, encode_result, encode_summary,
};
use cpfs_core_types::DeviceId;
use cpfs_identity_crypto::{
    CryptoError, Domain, Identity, ObjectKind, Scope, claimed_domain, seal_object, verify_object,
};
use cpfs_transfer::Keyring;

fn domain(root: DeviceId, object: [u8; 16], epoch: u64, trust_n: u64) -> Domain {
    Domain {
        root,
        scope: Scope::Fleet,
        object,
        epoch,
        term: 0,
        trust_n,
    }
}

fn summary_object(n: u64) -> [u8; 16] {
    let mut object = [0; 16];
    object[8..].copy_from_slice(&n.to_be_bytes());
    object
}

fn seal(
    identity: &Identity,
    keyring: &impl Keyring,
    epoch: u64,
    kind: ObjectKind,
    object: [u8; 16],
    body: &[u8],
) -> Result<Vec<u8>, BrowseError> {
    let key = keyring
        .key(Scope::Fleet, epoch)
        .ok_or(BrowseError::MissingKey)?;
    let at = domain(keyring.root(), object, epoch, keyring.trust_n());
    Ok(seal_object(identity, key, kind, &at, body)?)
}

/// The body of an object found under `author`'s name for `object`, once everything holds.
fn open(
    bytes: &[u8],
    keyring: &impl Keyring,
    kind: ObjectKind,
    object: [u8; 16],
    author: DeviceId,
) -> Result<Vec<u8>, BrowseError> {
    let (claimed_kind, claimed_author, claimed) = claimed_domain(bytes)?;
    let expected = domain(keyring.root(), object, claimed.epoch, claimed.trust_n);
    if claimed_kind != kind || claimed_author != author || claimed != expected {
        return Err(BrowseError::Mismatch);
    }
    if claimed.trust_n > keyring.trust_n() {
        return Err(BrowseError::TrustBehind);
    }
    let key = keyring
        .key(Scope::Fleet, claimed.epoch)
        .ok_or(BrowseError::MissingKey)?;
    let envelope = verify_object(bytes, kind, &expected, |author, _, _| {
        keyring.member(author).ok_or(CryptoError::Domain)
    })?;
    Ok(envelope.open(key)?.to_vec())
}

/// Seals an operation of this device under the fleet key of `epoch`.
pub fn seal_op(
    identity: &Identity,
    keyring: &impl Keyring,
    epoch: u64,
    op: &RemoteOp,
) -> Result<Vec<u8>, BrowseError> {
    if op.from != identity.public().device_id() {
        return Err(BrowseError::Mismatch);
    }
    let body = encode_op(op)?;
    seal(
        identity,
        keyring,
        epoch,
        ObjectKind::RemoteOp,
        *op.id.as_bytes(),
        &body,
    )
}

/// An operation found at `dev/<from>/ops/<to>/<id>`: sealed by `from`, saying the same.
pub fn open_op(
    bytes: &[u8],
    keyring: &impl Keyring,
    from: DeviceId,
    to: DeviceId,
    id: OpId,
) -> Result<RemoteOp, BrowseError> {
    let body = open(bytes, keyring, ObjectKind::RemoteOp, *id.as_bytes(), from)?;
    let op = decode_op(&body)?;
    if op.id != id || op.from != from || op.to != to {
        return Err(BrowseError::Mismatch);
    }
    Ok(op)
}

/// Seals the result of an operation this device carried out.
pub fn seal_result(
    identity: &Identity,
    keyring: &impl Keyring,
    epoch: u64,
    result: &OpResult,
) -> Result<Vec<u8>, BrowseError> {
    let body = encode_result(result)?;
    seal(
        identity,
        keyring,
        epoch,
        ObjectKind::RemoteOpResult,
        *result.id.as_bytes(),
        &body,
    )
}

/// A result found at `dev/<target>/opres/<asker>/<id>`: sealed by `target`, saying the same.
pub fn open_result(
    bytes: &[u8],
    keyring: &impl Keyring,
    target: DeviceId,
    asker: DeviceId,
    id: OpId,
) -> Result<OpResult, BrowseError> {
    let body = open(
        bytes,
        keyring,
        ObjectKind::RemoteOpResult,
        *id.as_bytes(),
        target,
    )?;
    let result = decode_result(&body)?;
    if result.id != id || result.asker != asker {
        return Err(BrowseError::Mismatch);
    }
    Ok(result)
}

/// Seals this device's summary number `n` (a `Snapshot` of its shares).
pub fn seal_summary(
    identity: &Identity,
    keyring: &impl Keyring,
    epoch: u64,
    n: u64,
    summary: &Summary,
) -> Result<Vec<u8>, BrowseError> {
    let body = encode_summary(summary)?;
    seal(
        identity,
        keyring,
        epoch,
        ObjectKind::Snapshot,
        summary_object(n),
        &body,
    )
}

/// The summary found at `dev/<device>/browse/s-<n>`, sealed by `device`.
pub fn open_summary(
    bytes: &[u8],
    keyring: &impl Keyring,
    device: DeviceId,
    n: u64,
) -> Result<Summary, BrowseError> {
    let body = open(
        bytes,
        keyring,
        ObjectKind::Snapshot,
        summary_object(n),
        device,
    )?;
    decode_summary(&body)
}
