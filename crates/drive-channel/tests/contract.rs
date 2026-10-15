#![cfg(test)]
//! Contract suite: the `contract_*` functions use only the trait, so the same assertions can
//! later run against the Google client and a real Drive (SPEC-drive-channel, Kiểm).
use cpfs_core_types::{Clock, FakeClock, MonoTime, WallTime};
use cpfs_drive_channel::{
    AppProperties, ByteRange, ChangeCursor, DriveChannel, DriveError, FakeDrive, Fault, FileId,
    MAX_SMALL_OBJECT, NewObject, ObjectKind, ObjectName, Op, PageToken, UPLOAD_GRANULARITY,
    UploadProgress,
};
use md5::{Digest, Md5};
use std::{collections::BTreeMap, sync::Arc, time::Duration};

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ))
}

fn fake() -> (FakeDrive, Arc<FakeClock>) {
    let clock = clock();
    let shared: Arc<dyn Clock> = clock.clone();
    (FakeDrive::new(shared), clock)
}

fn name(s: &str) -> ObjectName {
    ObjectName::parse(s).unwrap()
}

async fn new_object<D: DriveChannel>(drive: &D, parent: Option<&FileId>, n: &str) -> NewObject {
    let mut app_properties = AppProperties::new();
    app_properties.insert("cpfs", "1").unwrap();
    NewObject {
        id: drive.generate_ids(1).await.unwrap().remove(0),
        parent: parent.cloned(),
        name: name(n),
        app_properties,
    }
}

async fn app_root<D: DriveChannel>(drive: &D) -> FileId {
    let new = new_object(drive, None, "cpfs-contract").await;
    let meta = drive.create_folder(&new).await.unwrap();
    assert_eq!(meta.kind, ObjectKind::Folder);
    meta.id
}

/// Follows `More` cursors until caught up; returns the latest state per file and the token.
async fn drain<D: DriveChannel>(
    drive: &D,
    token: &PageToken,
) -> (BTreeMap<FileId, Option<bool>>, PageToken) {
    let mut seen = BTreeMap::new();
    let mut token = token.clone();
    loop {
        let page = drive.changes(&token).await.unwrap();
        for change in page.changes {
            let state = (!change.removed).then(|| change.object.unwrap().trashed);
            seen.insert(change.file_id, state);
        }
        match page.cursor {
            ChangeCursor::More(next) => token = next,
            ChangeCursor::UpToDate(next) => return (seen, next),
        }
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

async fn contract_ids_are_unique_and_single_use<D: DriveChannel>(drive: &D) {
    let ids = drive.generate_ids(3).await.unwrap();
    assert_eq!(ids.len(), 3);
    assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2]);
    let root = app_root(drive).await;
    let new = new_object(drive, Some(&root), "b-1").await;
    let first = drive.create_small(&new, b"one").await.unwrap();
    // Retrying the same create never makes a duplicate (ADR-004 G4).
    assert_eq!(
        drive.create_small(&new, b"one").await,
        Err(DriveError::AlreadyExists)
    );
    assert_eq!(drive.get(&new.id).await.unwrap(), first);
    assert_eq!(
        drive
            .list_children(Some(&root), None)
            .await
            .unwrap()
            .objects
            .len(),
        1
    );
}

async fn contract_metadata_listing_and_ranges<D: DriveChannel>(drive: &D) {
    let root = app_root(drive).await;
    let body = pattern(1000);
    let new = new_object(drive, Some(&root), "seg-7").await;
    let meta = drive.create_small(&new, &body).await.unwrap();
    assert_eq!(
        (meta.name.as_str(), meta.size, meta.trashed),
        ("seg-7", 1000, false)
    );
    assert_eq!(meta.parent.as_ref(), Some(&root));
    assert_eq!(meta.md5, Some(<[u8; 16]>::from(Md5::digest(&body))));
    assert_eq!(meta.app_properties.get("cpfs"), Some("1"));
    assert_eq!(drive.get(&new.id).await.unwrap(), meta);
    let listed = drive.list_children(Some(&root), None).await.unwrap();
    assert_eq!((listed.objects, listed.next), (vec![meta.clone()], None));
    assert_eq!(drive.download(&new.id, None).await.unwrap(), body);
    let range = ByteRange::new(10, 19).unwrap();
    assert_eq!(
        drive.download(&new.id, Some(range)).await.unwrap(),
        body[10..20]
    );
    let tail = ByteRange::new(990, 5000).unwrap();
    assert_eq!(
        drive.download(&new.id, Some(tail)).await.unwrap(),
        body[990..]
    );
    let past = ByteRange::new(1000, 1000).unwrap();
    assert_eq!(
        drive.download(&new.id, Some(past)).await,
        Err(DriveError::RangeNotSatisfiable)
    );
    let empty = new_object(drive, Some(&root), "empty").await;
    assert_eq!(drive.create_small(&empty, b"").await.unwrap().size, 0);
}

async fn contract_missing_objects_and_parents<D: DriveChannel>(drive: &D) {
    let ghost = drive.generate_ids(1).await.unwrap().remove(0);
    assert_eq!(drive.get(&ghost).await, Err(DriveError::NotFound));
    assert_eq!(
        drive.download(&ghost, None).await,
        Err(DriveError::NotFound)
    );
    assert_eq!(drive.delete(&ghost).await, Err(DriveError::NotFound));
    let orphan = new_object(drive, Some(&ghost), "orphan").await;
    assert_eq!(
        drive.create_small(&orphan, b"x").await,
        Err(DriveError::NotFound)
    );
    let oversized = vec![0; MAX_SMALL_OBJECT + 1];
    assert_eq!(
        drive.create_small(&orphan, &oversized).await,
        Err(DriveError::Limit)
    );
}

async fn contract_changes_are_coalesced_and_tokens_stay_valid<D: DriveChannel>(drive: &D) {
    let start = drive.start_page_token().await.unwrap();
    let root = app_root(drive).await;
    let kept = new_object(drive, Some(&root), "kept").await;
    drive.create_small(&kept, b"k").await.unwrap();
    let gone = new_object(drive, Some(&root), "gone").await;
    drive.create_small(&gone, b"g").await.unwrap();
    drive.delete(&gone.id).await.unwrap();
    let (seen, caught_up) = drain(drive, &start).await;
    assert_eq!(seen.get(&kept.id), Some(&Some(false)));
    // Created then deleted before the poll: one entry carrying the final state (G2).
    assert_eq!(seen.get(&gone.id), Some(&None));
    assert_eq!(drive.changes(&caught_up).await.unwrap().changes, vec![]);
    // Page tokens do not expire; re-reading from the start gives the same final states (G3).
    assert_eq!(drain(drive, &start).await.0, seen);
}

async fn contract_deleting_a_folder_removes_descendants<D: DriveChannel>(drive: &D) {
    let root = app_root(drive).await;
    let inner = new_object(drive, Some(&root), "i-item").await;
    drive.create_folder(&inner).await.unwrap();
    let leaf = new_object(drive, Some(&inner.id), "blob").await;
    drive.create_small(&leaf, b"x").await.unwrap();
    let token = drive.start_page_token().await.unwrap();
    drive.delete(&root).await.unwrap();
    assert_eq!(drive.get(&leaf.id).await, Err(DriveError::NotFound));
    let (seen, _) = drain(drive, &token).await;
    for id in [&root, &inner.id, &leaf.id] {
        assert_eq!(seen.get(id), Some(&None));
    }
    // A deleted ID stays burned: recreating with it never resurrects the object.
    assert_eq!(
        drive.create_folder(&inner).await,
        Err(DriveError::AlreadyExists)
    );
}

async fn contract_resumable_upload<D: DriveChannel>(drive: &D) {
    let root = app_root(drive).await;
    let granule = UPLOAD_GRANULARITY as usize;
    let body = pattern(2 * granule + 100);
    let total = body.len() as u64;
    let new = new_object(drive, Some(&root), "blob-1").await;
    let session = drive.start_upload(&new, total).await.unwrap();
    let first = drive
        .upload_chunk(&session, 0, &body[..granule], total)
        .await;
    assert_eq!(
        first,
        Ok(UploadProgress::Incomplete {
            received: granule as u64
        })
    );
    assert_eq!(drive.upload_status(&session, total).await, first);
    // Non-final chunks must be 256 KiB multiples (05 §1 fact 9).
    let ragged = drive.upload_chunk(
        &session,
        granule as u64,
        &body[granule..granule + 100],
        total,
    );
    assert_eq!(ragged.await, Err(DriveError::BadRequest));
    let rest = drive
        .upload_chunk(&session, granule as u64, &body[granule..], total)
        .await;
    let Ok(UploadProgress::Complete(meta)) = rest else {
        panic!("final chunk must complete the upload: {rest:?}");
    };
    assert_eq!(
        (meta.size, meta.md5),
        (total, Some(Md5::digest(&body).into()))
    );
    // A lost final response is recovered by asking for the status (ADR-004 §9).
    assert_eq!(
        drive.upload_status(&session, total).await,
        Ok(UploadProgress::Complete(meta))
    );
    assert_eq!(drive.download(&new.id, None).await.unwrap(), body);
    assert_eq!(
        drive.start_upload(&new, total).await,
        Err(DriveError::AlreadyExists)
    );
    let empty = new_object(drive, Some(&root), "blob-0").await;
    let session = drive.start_upload(&empty, 0).await.unwrap();
    let done = drive.upload_chunk(&session, 0, b"", 0).await.unwrap();
    assert!(matches!(done, UploadProgress::Complete(m) if m.size == 0));
}

pub async fn run_contract<D: DriveChannel>(drive: &D) {
    contract_ids_are_unique_and_single_use(drive).await;
    contract_metadata_listing_and_ranges(drive).await;
    contract_missing_objects_and_parents(drive).await;
    contract_changes_are_coalesced_and_tokens_stay_valid(drive).await;
    contract_deleting_a_folder_removes_descendants(drive).await;
    contract_resumable_upload(drive).await;
}

#[tokio::test]
async fn fake_drive_passes_the_contract_suite() {
    run_contract(&fake().0).await;
}

#[tokio::test]
async fn fake_drive_passes_the_contract_suite_with_one_item_pages() {
    let (drive, _) = fake();
    drive.set_page_size(1);
    run_contract(&drive).await;
}

#[tokio::test]
async fn ids_not_generated_by_drive_are_rejected() {
    let (drive, _) = fake();
    let made_up = NewObject {
        id: FileId::parse("not-from-drive").unwrap(),
        parent: None,
        name: name("x"),
        app_properties: AppProperties::new(),
    };
    assert_eq!(
        drive.create_small(&made_up, b"x").await,
        Err(DriveError::BadRequest)
    );
    assert_eq!(drive.generate_ids(0).await, Err(DriveError::Limit));
    assert_eq!(drive.generate_ids(1001).await, Err(DriveError::Limit));
}

#[tokio::test]
async fn faults_fire_in_order_and_lost_responses_still_commit() {
    let (drive, _) = fake();
    let new = new_object(&drive, None, "b-2").await;
    drive.fail_next(Op::CreateSmall, Fault::Fail(DriveError::RateLimited));
    drive.fail_next(Op::CreateSmall, Fault::LoseResponse(DriveError::Network));
    assert_eq!(
        drive.create_small(&new, b"v").await,
        Err(DriveError::RateLimited)
    );
    assert_eq!(drive.get(&new.id).await, Err(DriveError::NotFound));
    assert_eq!(
        drive.create_small(&new, b"v").await,
        Err(DriveError::Network)
    );
    assert_eq!(drive.get(&new.id).await.unwrap().size, 1);
    assert_eq!(
        drive.create_small(&new, b"v").await,
        Err(DriveError::AlreadyExists)
    );
    assert_eq!(drive.calls(Op::CreateSmall), 3);
    assert_eq!(drive.calls(Op::Delete), 0);
}

#[tokio::test]
async fn upload_sessions_expire_after_one_week() {
    let (drive, clock) = fake();
    let new = new_object(&drive, None, "blob").await;
    let session = drive.start_upload(&new, 10).await.unwrap();
    clock
        .advance(Duration::from_secs(7 * 24 * 3600 - 1))
        .unwrap();
    assert_eq!(
        drive.upload_status(&session, 10).await,
        Ok(UploadProgress::Incomplete { received: 0 })
    );
    assert_eq!(
        drive.upload_status(&session, 11).await,
        Err(DriveError::BadRequest)
    );
    clock.advance(Duration::from_secs(1)).unwrap();
    assert_eq!(
        drive.upload_chunk(&session, 0, &[0; 10], 10).await,
        Err(DriveError::UploadSessionExpired)
    );
    // The ID was never used, so a new session can still create the object.
    let session = drive.start_upload(&new, 10).await.unwrap();
    assert!(matches!(
        drive.upload_chunk(&session, 0, &[0; 10], 10).await,
        Ok(UploadProgress::Complete(_))
    ));
}

#[tokio::test]
async fn upload_rejects_gaps_overruns_and_ids_taken_meanwhile() {
    let (drive, _) = fake();
    let new = new_object(&drive, None, "blob").await;
    let session = drive.start_upload(&new, 5).await.unwrap();
    assert_eq!(
        drive.upload_chunk(&session, 1, &[0; 4], 5).await,
        Err(DriveError::BadRequest)
    );
    assert_eq!(
        drive.upload_chunk(&session, 0, &[0; 6], 5).await,
        Err(DriveError::BadRequest)
    );
    drive.create_small(&new, b"raced").await.unwrap();
    assert_eq!(
        drive.upload_chunk(&session, 0, &[0; 5], 5).await,
        Err(DriveError::AlreadyExists)
    );
    assert_eq!(drive.download(&new.id, None).await.unwrap(), b"raced");
}

#[tokio::test]
async fn owner_actions_in_the_drive_ui_show_up_as_changes() {
    let (drive, _) = fake();
    let root = app_root(&drive).await;
    let a = new_object(&drive, Some(&root), "a").await;
    drive.create_small(&a, b"aaa").await.unwrap();
    let b = new_object(&drive, Some(&root), "b").await;
    drive.create_small(&b, b"bbb").await.unwrap();
    let token = drive.start_page_token().await.unwrap();
    drive.external_rename(&a.id, name("renamed")).unwrap();
    drive.external_move(&a.id, None).unwrap();
    drive.external_replace(&b.id, b"changed").unwrap();
    let page = drive.changes(&token).await.unwrap();
    let a_meta = page.changes[0].object.clone().unwrap();
    assert_eq!((a_meta.name.as_str(), a_meta.parent), ("renamed", None));
    let b_meta = page.changes[1].object.clone().unwrap();
    assert_eq!((b_meta.id.clone(), b_meta.size), (b.id.clone(), 7));
    assert_eq!(drive.download(&b.id, None).await.unwrap(), b"changed");
    // Trashing a folder trashes descendants; listing hides them, get still shows them (G3).
    drive.external_trash(&root).unwrap();
    assert!(drive.get(&b.id).await.unwrap().trashed);
    assert!(
        drive
            .list_children(None, None)
            .await
            .unwrap()
            .objects
            .iter()
            .all(|o| o.id != root)
    );
    drive.external_delete(&root).unwrap();
    assert_eq!(drive.get(&b.id).await, Err(DriveError::NotFound));
    let ghost = FileId::parse("missing").unwrap();
    assert_eq!(drive.external_trash(&ghost), Err(DriveError::NotFound));
    assert_eq!(
        drive.external_move(&a.id, Some(ghost)),
        Err(DriveError::NotFound)
    );
    assert_eq!(
        drive.external_move(&a.id, Some(b.id.clone())),
        Err(DriveError::NotFound)
    );
}

#[tokio::test]
async fn invalid_tokens_and_folder_downloads_are_rejected() {
    let (drive, _) = fake();
    let root = app_root(&drive).await;
    for bad in ["0", "999", "abc"] {
        let token = PageToken::parse(bad).unwrap();
        assert_eq!(
            drive.changes(&token).await,
            Err(DriveError::InvalidPageToken),
            "{bad}"
        );
    }
    let page = PageToken::parse("x").unwrap();
    assert_eq!(
        drive.list_children(None, Some(&page)).await,
        Err(DriveError::BadRequest)
    );
    assert_eq!(
        drive.download(&root, None).await,
        Err(DriveError::BadRequest)
    );
    let file = new_object(&drive, Some(&root), "f").await;
    drive.create_small(&file, b"x").await.unwrap();
    let child = new_object(&drive, Some(&file.id), "child").await;
    assert_eq!(
        drive.create_folder(&child).await,
        Err(DriveError::BadRequest)
    );
}

#[tokio::test]
async fn clones_share_one_store_like_a_restarted_agent() {
    let (drive, _) = fake();
    let new = new_object(&drive, None, "cfg-1").await;
    {
        let before_restart = drive.clone();
        before_restart.create_small(&new, b"state").await.unwrap();
    }
    assert_eq!(drive.download(&new.id, None).await.unwrap(), b"state");
}
