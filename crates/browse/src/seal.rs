//! Operations, results and share summaries in signed envelopes under the fleet key (ADR-010
//! §3–§4).
//! - The name says who wrote an object, for whom, and which operation or summary it is; the
//!   envelope and the body must say the same, so the depot cannot move an object elsewhere.
//! - The author must be the root or an active member of the trust list this device holds now:
//!   a revoked device is refused even with a fleet key it kept.
//! - Epoch and trust list number come from the envelope, are checked against what this device
//!   holds, then `verify_object` checks every field again under the signature.
use crate::{
    BlobRef, BrowseError, OpId, OpResult, RemoteOp, Summary, decode_op, decode_result,
    decode_summary, encode_op, encode_result, encode_summary,
};
use cpfs_core_types::DeviceId;
use cpfs_identity_crypto::{
    BLOB_CLAIM_LEN, CryptoError, Domain, Identity, ObjectKind, Scope, claimed_blob_domain,
    claimed_domain, decrypt_blob, encrypt_blob, seal_object, verify_object,
};
use cpfs_transfer::Keyring;
use std::io::{Read, Write};

/// Trust lists an object may claim beyond the newest one this device applied and still be
/// waited for (`TrustBehind`); beyond that it is refused at once.
const MAX_TRUST_AHEAD: u64 = 16;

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
    // A list or two ahead is a sender that heard of it first; far ahead is no list there is.
    if claimed.trust_n > keyring.trust_n().saturating_add(MAX_TRUST_AHEAD) {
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

/// A file's content for operation `id`: encrypted under the fleet key of `epoch` into `output`.
/// The blob itself is not signed; the operation or result that names its size and SHA-256 is.
pub fn seal_xfer(
    input: &mut impl Read,
    output: &mut impl Write,
    keyring: &impl Keyring,
    epoch: u64,
    id: OpId,
    size: u64,
) -> Result<BlobRef, BrowseError> {
    let key = keyring
        .key(Scope::Fleet, epoch)
        .ok_or(BrowseError::MissingKey)?;
    let digest = encrypt_blob(
        input,
        output,
        key,
        &domain(keyring.root(), *id.as_bytes(), epoch, 0),
        size,
    )?;
    Ok(BlobRef {
        size: digest.size,
        sha256: digest.hash,
    })
}

/// Bytes at the start of a sealed file content that say its epoch (`open_xfer` reads them).
pub const fn xfer_claim_len() -> usize {
    BLOB_CLAIM_LEN
}

/// Decrypts the content of operation `id` into `quarantine`; fails unless it is exactly `blob`.
pub fn open_xfer(
    input: &mut impl Read,
    quarantine: &mut impl Write,
    keyring: &impl Keyring,
    id: OpId,
    blob: BlobRef,
) -> Result<(), BrowseError> {
    let mut prefix = [0; BLOB_CLAIM_LEN];
    input
        .read_exact(&mut prefix)
        .map_err(|_| BrowseError::Malformed)?;
    let claimed = claimed_blob_domain(&prefix)?;
    let expected = domain(keyring.root(), *id.as_bytes(), claimed.epoch, 0);
    if claimed != expected {
        return Err(BrowseError::Mismatch);
    }
    let key = keyring
        .key(Scope::Fleet, claimed.epoch)
        .ok_or(BrowseError::MissingKey)?;
    decrypt_blob(
        &mut prefix.chain(input),
        quarantine,
        key,
        &expected,
        blob.size,
        blob.sha256,
    )?;
    Ok(())
}
