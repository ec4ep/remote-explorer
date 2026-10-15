//! One attempt at creating a small immutable object without ever duplicating, overwriting or
//! deleting anything (ADR-004 §3, SPEC-drive-channel DC3).
use crate::{DriveChannel, DriveError, NewObject, ObjectKind, ObjectMeta};
use md5::{Digest, Md5};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PublishOutcome {
    /// This attempt created the object.
    Created(ObjectMeta),
    /// An earlier attempt had already created it; its response was lost.
    AlreadyPresent(ObjectMeta),
    /// The ID can no longer hold this object (deleted, trashed or unreadable). The caller
    /// allocates a new ID for the same logical name, persists it, and tries again.
    IdBurned,
    /// Same content but moved or renamed outside the app (ADR-004 §4); recreate it in place
    /// with a new ID. Never a reason to delete anything.
    Misplaced(ObjectMeta),
    /// Different content under our ID: `drive.tampered`, raise an alarm, overwrite nothing.
    Tampered(ObjectMeta),
}

fn classify(
    found: ObjectMeta,
    new: &NewObject,
    bytes: &[u8],
) -> Result<PublishOutcome, DriveError> {
    classify_digest(found, new, bytes.len() as u64, Md5::digest(bytes).into())
}

/// Same rules from size and MD5, for uploads whose bytes are not in memory. A reply about
/// another ID is a broken server or channel, never a statement about our object.
pub(crate) fn classify_digest(
    found: ObjectMeta,
    new: &NewObject,
    size: u64,
    md5: [u8; 16],
) -> Result<PublishOutcome, DriveError> {
    Ok(if found.id != new.id {
        return Err(DriveError::Malformed);
    } else if found.trashed {
        PublishOutcome::IdBurned
    } else if found.kind != ObjectKind::File || found.size != size || found.md5 != Some(md5) {
        PublishOutcome::Tampered(found)
    } else if found.parent != new.parent || found.name != new.name {
        PublishOutcome::Misplaced(found)
    } else {
        PublishOutcome::AlreadyPresent(found)
    })
}

/// What Drive returned for our own create: matching means we created it.
pub(crate) fn as_created(outcome: PublishOutcome) -> PublishOutcome {
    match outcome {
        PublishOutcome::AlreadyPresent(meta) => PublishOutcome::Created(meta),
        other => other,
    }
}

/// `new` and `bytes` must already be stored durably in the caller's outbox, so every retry
/// sends the same ID and the same bytes. Errors other than the outcomes above are returned
/// unchanged for the caller's backoff.
pub async fn publish_small<D: DriveChannel>(
    drive: &D,
    new: &NewObject,
    bytes: &[u8],
) -> Result<PublishOutcome, DriveError> {
    match drive.get(&new.id).await {
        Ok(found) => return classify(found, new, bytes),
        Err(DriveError::NoAccess) => return Ok(PublishOutcome::IdBurned),
        Err(DriveError::NotFound) => {}
        Err(other) => return Err(other),
    }
    match drive.create_small(new, bytes).await {
        Ok(created) => classify(created, new, bytes).map(as_created),
        // 409 then 404 is not proof of delivery: the object existed and vanished (C2).
        Err(DriveError::AlreadyExists) => match drive.get(&new.id).await {
            Ok(found) => classify(found, new, bytes),
            Err(DriveError::NotFound | DriveError::NoAccess) => Ok(PublishOutcome::IdBurned),
            Err(other) => Err(other),
        },
        Err(other) => Err(other),
    }
}
