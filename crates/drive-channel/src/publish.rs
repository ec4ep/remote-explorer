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

fn classify(found: ObjectMeta, new: &NewObject, bytes: &[u8]) -> PublishOutcome {
    classify_digest(found, new, bytes.len() as u64, Md5::digest(bytes).into())
}

/// Same rules from size and MD5, for uploads whose bytes are not in memory.
pub(crate) fn classify_digest(
    found: ObjectMeta,
    new: &NewObject,
    size: u64,
    md5: [u8; 16],
) -> PublishOutcome {
    if found.trashed {
        PublishOutcome::IdBurned
    } else if found.kind != ObjectKind::File || found.size != size || found.md5 != Some(md5) {
        PublishOutcome::Tampered(found)
    } else if found.parent != new.parent || found.name != new.name {
        PublishOutcome::Misplaced(found)
    } else {
        PublishOutcome::AlreadyPresent(found)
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
        Ok(found) => return Ok(classify(found, new, bytes)),
        Err(DriveError::NoAccess) => return Ok(PublishOutcome::IdBurned),
        Err(DriveError::NotFound) => {}
        Err(other) => return Err(other),
    }
    match drive.create_small(new, bytes).await {
        Ok(created) => Ok(PublishOutcome::Created(created)),
        // 409 then 404 is not proof of delivery: the object existed and vanished (C2).
        Err(DriveError::AlreadyExists) => match drive.get(&new.id).await {
            Ok(found) => Ok(classify(found, new, bytes)),
            Err(DriveError::NotFound | DriveError::NoAccess) => Ok(PublishOutcome::IdBurned),
            Err(other) => Err(other),
        },
        Err(other) => Err(other),
    }
}
