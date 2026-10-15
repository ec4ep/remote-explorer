#![cfg(test)]
use cpfs_core_types::{Clock, FakeClock, MonoTime, WallTime};
use cpfs_drive_channel::{
    AppProperties, DriveChannel, DriveError, FakeDrive, Fault, FileId, NewObject, ObjectName, Op,
    PublishOutcome, publish_small,
};
use std::{sync::Arc, time::Duration};

fn fake() -> FakeDrive {
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ));
    FakeDrive::new(clock)
}

async fn pending(drive: &FakeDrive, parent: Option<FileId>) -> NewObject {
    NewObject {
        id: drive.generate_ids(1).await.unwrap().remove(0),
        parent,
        name: ObjectName::parse("b-0001").unwrap(),
        app_properties: AppProperties::new(),
    }
}

async fn folder(drive: &FakeDrive) -> FileId {
    let mut new = pending(drive, None).await;
    new.name = ObjectName::parse("i-item").unwrap();
    drive.create_folder(&new).await.unwrap().id
}

const BODY: &[u8] = b"signed batch bytes";

#[tokio::test]
async fn creates_once_and_reports_presence_on_retry() {
    let drive = fake();
    let new = pending(&drive, Some(folder(&drive).await)).await;
    let created = publish_small(&drive, &new, BODY).await.unwrap();
    let PublishOutcome::Created(meta) = created else {
        panic!("{created:?}");
    };
    assert_eq!(
        publish_small(&drive, &new, BODY).await,
        Ok(PublishOutcome::AlreadyPresent(meta))
    );
    assert_eq!(drive.calls(Op::CreateSmall), 1);
}

#[tokio::test]
async fn lost_create_response_is_recovered_without_a_duplicate() {
    let drive = fake();
    let new = pending(&drive, None).await;
    drive.fail_next(Op::CreateSmall, Fault::LoseResponse(DriveError::Network));
    assert_eq!(
        publish_small(&drive, &new, BODY).await,
        Err(DriveError::Network)
    );
    let again = publish_small(&drive, &new, BODY).await.unwrap();
    assert!(
        matches!(again, PublishOutcome::AlreadyPresent(_)),
        "{again:?}"
    );
    assert_eq!(drive.download(&new.id, None).await.unwrap(), BODY);
    assert_eq!(drive.calls(Op::CreateSmall), 1);
}

#[tokio::test]
async fn conflict_after_a_stale_not_found_reads_the_object_back() {
    let drive = fake();
    let new = pending(&drive, None).await;
    drive.create_small(&new, BODY).await.unwrap();
    // get lags behind the create (eventual consistency), then create answers 409.
    drive.fail_next(Op::Get, Fault::Fail(DriveError::NotFound));
    let outcome = publish_small(&drive, &new, BODY).await.unwrap();
    assert!(
        matches!(outcome, PublishOutcome::AlreadyPresent(_)),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn deleted_trashed_or_unreadable_ids_are_burned_not_reused() {
    let drive = fake();
    let deleted = pending(&drive, None).await;
    drive.create_small(&deleted, BODY).await.unwrap();
    drive.external_delete(&deleted.id).unwrap();
    assert_eq!(
        publish_small(&drive, &deleted, BODY).await,
        Ok(PublishOutcome::IdBurned)
    );
    let trashed = pending(&drive, None).await;
    drive.create_small(&trashed, BODY).await.unwrap();
    drive.external_trash(&trashed.id).unwrap();
    assert_eq!(
        publish_small(&drive, &trashed, BODY).await,
        Ok(PublishOutcome::IdBurned)
    );
    let hidden = pending(&drive, None).await;
    drive.fail_next(Op::Get, Fault::Fail(DriveError::NoAccess));
    assert_eq!(
        publish_small(&drive, &hidden, BODY).await,
        Ok(PublishOutcome::IdBurned)
    );
    // 409 followed by a 403 on read: still burned, never treated as delivered.
    drive.create_small(&hidden, BODY).await.unwrap();
    drive.fail_next(Op::Get, Fault::Fail(DriveError::NotFound));
    drive.fail_next(Op::Get, Fault::Fail(DriveError::NoAccess));
    assert_eq!(
        publish_small(&drive, &hidden, BODY).await,
        Ok(PublishOutcome::IdBurned)
    );
    assert_eq!(drive.calls(Op::Delete), 0);
}

#[tokio::test]
async fn changed_content_is_tampering_and_is_never_overwritten() {
    let drive = fake();
    let new = pending(&drive, None).await;
    drive.create_small(&new, BODY).await.unwrap();
    drive
        .external_replace(&new.id, b"edited in the drive ui")
        .unwrap();
    let outcome = publish_small(&drive, &new, BODY).await.unwrap();
    assert!(
        matches!(outcome, PublishOutcome::Tampered(_)),
        "{outcome:?}"
    );
    let same_size = pending(&drive, None).await;
    drive.create_small(&same_size, BODY).await.unwrap();
    drive
        .external_replace(&same_size.id, &vec![b'x'; BODY.len()])
        .unwrap();
    let outcome = publish_small(&drive, &same_size, BODY).await.unwrap();
    assert!(
        matches!(outcome, PublishOutcome::Tampered(_)),
        "{outcome:?}"
    );
    assert_eq!(
        drive.download(&new.id, None).await.unwrap(),
        b"edited in the drive ui"
    );
    assert_eq!(
        (drive.calls(Op::CreateSmall), drive.calls(Op::Delete)),
        (2, 0)
    );
}

#[tokio::test]
async fn folder_under_our_id_is_tampering() {
    let drive = fake();
    let new = pending(&drive, None).await;
    drive.create_folder(&new).await.unwrap();
    let outcome = publish_small(&drive, &new, BODY).await.unwrap();
    assert!(
        matches!(outcome, PublishOutcome::Tampered(_)),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn moved_or_renamed_objects_are_misplaced_not_tampered() {
    let drive = fake();
    let parent = folder(&drive).await;
    let moved = pending(&drive, Some(parent.clone())).await;
    drive.create_small(&moved, BODY).await.unwrap();
    drive.external_move(&moved.id, None).unwrap();
    let outcome = publish_small(&drive, &moved, BODY).await.unwrap();
    assert!(matches!(outcome, PublishOutcome::Misplaced(m) if m.parent.is_none()));
    let renamed = pending(&drive, Some(parent)).await;
    drive.create_small(&renamed, BODY).await.unwrap();
    drive
        .external_rename(&renamed.id, ObjectName::parse("other").unwrap())
        .unwrap();
    let outcome = publish_small(&drive, &renamed, BODY).await.unwrap();
    assert!(matches!(outcome, PublishOutcome::Misplaced(m) if m.name.as_str() == "other"));
}

#[tokio::test]
async fn transient_errors_are_returned_for_backoff() {
    let drive = fake();
    let new = pending(&drive, None).await;
    drive.fail_next(Op::Get, Fault::Fail(DriveError::RateLimited));
    assert_eq!(
        publish_small(&drive, &new, BODY).await,
        Err(DriveError::RateLimited)
    );
    assert_eq!(drive.calls(Op::CreateSmall), 0);
    drive.fail_next(Op::CreateSmall, Fault::Fail(DriveError::Server));
    assert_eq!(
        publish_small(&drive, &new, BODY).await,
        Err(DriveError::Server)
    );
    drive.fail_next(Op::CreateSmall, Fault::Fail(DriveError::AlreadyExists));
    drive.fail_next(Op::Get, Fault::Fail(DriveError::NotFound));
    drive.fail_next(Op::Get, Fault::Fail(DriveError::Network));
    assert_eq!(
        publish_small(&drive, &new, BODY).await,
        Err(DriveError::Network)
    );
}

/// Every sequence of up to three faults on get/create, retried until a final outcome, ends
/// with exactly one object holding the right bytes and nothing deleted (I4).
#[tokio::test]
async fn any_fault_sequence_converges_to_exactly_one_object() {
    let faults = [
        (Op::Get, Fault::Fail(DriveError::Network)),
        (Op::Get, Fault::Fail(DriveError::NotFound)),
        (Op::Get, Fault::LoseResponse(DriveError::Server)),
        (Op::CreateSmall, Fault::Fail(DriveError::RateLimited)),
        (Op::CreateSmall, Fault::LoseResponse(DriveError::Network)),
        (Op::CreateSmall, Fault::LoseResponse(DriveError::Server)),
    ];
    let mut sequences: Vec<Vec<usize>> = vec![vec![]];
    for _ in 0..3 {
        let longer: Vec<Vec<usize>> = sequences
            .iter()
            .filter(|s| s.len() == sequences.last().map_or(0, Vec::len))
            .flat_map(|s| (0..faults.len()).map(move |f| [s.clone(), vec![f]].concat()))
            .collect();
        sequences.extend(longer);
    }
    assert_eq!(sequences.len(), 1 + 6 + 36 + 216);
    for sequence in sequences {
        let drive = fake();
        let parent = folder(&drive).await;
        let new = pending(&drive, Some(parent.clone())).await;
        for &f in &sequence {
            drive.fail_next(faults[f].0, faults[f].1);
        }
        let mut attempts = 0;
        let outcome = loop {
            attempts += 1;
            assert!(attempts <= 10, "{sequence:?} does not converge");
            if let Ok(outcome) = publish_small(&drive, &new, BODY).await {
                break outcome;
            }
        };
        // A stale 404 on both reads around a 409 legitimately burns the ID (ADR-004 §3 step 5);
        // the duplicate logical name is resolved by plaintext comparison (§5).
        let stale_reads = sequence.iter().filter(|&&f| f == 1).count();
        match outcome {
            PublishOutcome::Created(_) | PublishOutcome::AlreadyPresent(_) => {}
            PublishOutcome::IdBurned => assert!(stale_reads >= 2, "{sequence:?}"),
            other => panic!("{sequence:?}: {other:?}"),
        }
        let children = drive.list_children(Some(&parent), None).await.unwrap();
        assert_eq!(children.objects.len(), 1, "{sequence:?}");
        assert_eq!(drive.download(&new.id, None).await.unwrap(), BODY);
        assert_eq!(drive.calls(Op::Delete), 0);
    }
}
