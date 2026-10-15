#![cfg(test)]
use cpfs_core_types::{Clock, FakeClock, MonoTime, WallTime};
use cpfs_drive_channel::{
    AppProperties, ByteRange, ChangePage, ChunkSizer, ChunkSource, DriveChannel, DriveError,
    FakeDrive, Fault, FileId, ListPage, MIN_CHUNK, NewObject, ObjectMeta, ObjectName, Op,
    PageToken, PublishOutcome, UPLOAD_GRANULARITY, UploadProgress, UploadSession, UploadState,
    UploadTarget, Uploader,
};
use md5::{Digest, Md5};
use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Ciphertext temp file stand-in; can be made to fail once.
struct Memory {
    bytes: Vec<u8>,
    fail_once: AtomicBool,
}

impl ChunkSource for Memory {
    async fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if self.fail_once.swap(false, Ordering::SeqCst) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let start = usize::try_from(offset).unwrap().min(self.bytes.len());
        let n = buf.len().min(self.bytes.len() - start);
        buf[..n].copy_from_slice(&self.bytes[start..start + n]);
        Ok(n)
    }
}

struct Setup {
    drive: FakeDrive,
    clock: Arc<FakeClock>,
    source: Memory,
    new: NewObject,
    md5: [u8; 16],
}

async fn setup(len: usize) -> Setup {
    let clock = Arc::new(FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ));
    let shared: Arc<dyn Clock> = clock.clone();
    let drive = FakeDrive::new(shared);
    let bytes: Vec<u8> = (0..len).map(|i| (i * 7 % 251) as u8).collect();
    let new = NewObject {
        id: drive.generate_ids(1).await.unwrap().remove(0),
        parent: None,
        name: ObjectName::parse("blob-1").unwrap(),
        app_properties: AppProperties::new(),
    };
    Setup {
        md5: Md5::digest(&bytes).into(),
        drive,
        clock,
        source: Memory {
            bytes,
            fail_once: AtomicBool::new(false),
        },
        new,
    }
}

impl Setup {
    fn target(&self) -> UploadTarget<'_> {
        UploadTarget {
            new: &self.new,
            total: self.source.bytes.len() as u64,
            md5: self.md5,
        }
    }
    fn uploader(&self) -> Uploader<'_, FakeDrive, Memory> {
        Uploader {
            drive: &self.drive,
            source: &self.source,
            clock: &*self.clock,
            sizer: ChunkSizer::default(),
        }
    }
    async fn stored(&self) -> Vec<u8> {
        self.drive.download(&self.new.id, None).await.unwrap()
    }
}

const MIB: usize = 1024 * 1024;

#[tokio::test]
async fn uploads_in_growing_256_kib_aligned_chunks_and_clears_state() {
    let s = setup(40 * MIB + 123).await;
    let mut state = UploadState::default();
    let mut offsets = Vec::new();
    let outcome = s
        .uploader()
        .run(&s.target(), &mut state, |st| offsets.push(st.received))
        .await
        .unwrap();
    assert!(matches!(outcome, PublishOutcome::Created(m) if m.size == 40 * MIB as u64 + 123));
    assert_eq!(state, UploadState::default());
    // Session opened at 0, then 1, 2, 4, 8, 16 MiB chunks (the fake clock shows no time).
    let mib = MIB as u64;
    assert_eq!(offsets, [0, mib, 3 * mib, 7 * mib, 15 * mib, 31 * mib, 0]);
    assert!(offsets.iter().all(|o| o % UPLOAD_GRANULARITY == 0));
    assert_eq!(s.drive.calls(Op::UploadChunk), 6);
    assert_eq!(s.stored().await, s.source.bytes);
}

#[tokio::test]
async fn a_lost_chunk_response_is_never_resent() {
    let s = setup(5 * MIB).await;
    let mut state = UploadState::default();
    s.drive
        .fail_next(Op::UploadChunk, Fault::LoseResponse(DriveError::Network));
    let first = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert_eq!(first, Err(DriveError::Network));
    assert_eq!(state.received, MIN_CHUNK);
    assert!(state.session.is_some());
    let done = s
        .uploader()
        .run(&s.target(), &mut state, |_| {})
        .await
        .unwrap();
    assert!(matches!(done, PublishOutcome::Created(_)));
    // The lost 1 MiB chunk was stored; a fresh sizer then sends 1, 2 and 1 MiB. Resending
    // offset 0 would be refused by the fake, which only accepts the next unreceived byte.
    assert_eq!(s.drive.calls(Op::UploadChunk), 4);
    assert_eq!(s.stored().await, s.source.bytes);
}

#[tokio::test]
async fn a_failed_chunk_is_the_only_one_resent() {
    let s = setup(3 * MIB).await;
    let mut state = UploadState::default();
    let mut uploader = s.uploader();
    s.drive
        .fail_next(Op::UploadChunk, Fault::Fail(DriveError::RateLimited));
    let first = uploader.run(&s.target(), &mut state, |_| {}).await;
    assert_eq!(first, Err(DriveError::RateLimited));
    assert_eq!(state.received, 0);
    let result = uploader.run(&s.target(), &mut state, |_| {}).await;
    assert!(matches!(result, Ok(PublishOutcome::Created(_))));
    // The failed 1 MiB chunk, then 1 MiB and 2 MiB: one chunk resent.
    assert_eq!(s.drive.calls(Op::UploadChunk), 3);
    assert_eq!(s.stored().await, s.source.bytes);
}

#[tokio::test]
async fn an_expired_session_restarts_from_byte_zero_with_the_same_bytes() {
    let s = setup(4 * MIB).await;
    let mut state = UploadState::default();
    let mut calls = 0;
    s.drive
        .fail_next(Op::UploadChunk, Fault::Fail(DriveError::Server));
    s.drive
        .fail_next(Op::UploadChunk, Fault::Fail(DriveError::Server));
    assert!(
        s.uploader()
            .run(&s.target(), &mut state, |_| {})
            .await
            .is_err()
    );
    // A week later the session is gone: reopen once, then the second fault hits chunk one.
    s.clock.advance(Duration::from_secs(7 * 24 * 3600)).unwrap();
    let outcome = s
        .uploader()
        .run(&s.target(), &mut state, |_| calls += 1)
        .await;
    assert_eq!(outcome, Err(DriveError::Server));
    assert_eq!(s.drive.calls(Op::StartUpload), 2);
    let done = s
        .uploader()
        .run(&s.target(), &mut state, |_| {})
        .await
        .unwrap();
    assert!(matches!(done, PublishOutcome::Created(_)));
    assert_eq!(s.stored().await, s.source.bytes);
    assert!(calls >= 2);
}

#[tokio::test]
async fn an_object_finished_before_a_crash_is_found_without_a_new_session() {
    let s = setup(1000).await;
    s.drive.create_small(&s.new, &s.source.bytes).await.unwrap();
    let mut state = UploadState::default();
    let outcome = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert!(matches!(outcome, Ok(PublishOutcome::AlreadyPresent(_))));
    assert_eq!(s.drive.calls(Op::StartUpload), 0);
}

#[tokio::test]
async fn foreign_content_trash_and_vanished_ids_are_reported_not_overwritten() {
    let s = setup(1000).await;
    s.drive.create_small(&s.new, b"someone else").await.unwrap();
    let mut state = UploadState::default();
    let outcome = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert!(matches!(outcome, Ok(PublishOutcome::Tampered(_))));
    s.drive.external_trash(&s.new.id).unwrap();
    let outcome = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert_eq!(outcome, Ok(PublishOutcome::IdBurned));
    // 409 on start and nothing readable afterwards: the id is burned.
    let t = setup(10).await;
    t.drive
        .fail_next(Op::StartUpload, Fault::Fail(DriveError::AlreadyExists));
    let outcome = t.uploader().run(&t.target(), &mut state, |_| {}).await;
    assert_eq!(outcome, Ok(PublishOutcome::IdBurned));
    assert_eq!(
        s.drive.calls(Op::UploadChunk) + t.drive.calls(Op::UploadChunk),
        0
    );
}

#[tokio::test]
async fn a_completed_session_with_other_bytes_is_tampering() {
    let s = setup(10).await;
    let mut state = UploadState::default();
    let wrong = UploadTarget {
        md5: [0; 16],
        ..s.target()
    };
    let outcome = s.uploader().run(&wrong, &mut state, |_| {}).await;
    assert!(matches!(outcome, Ok(PublishOutcome::Tampered(_))));
}

#[tokio::test]
async fn local_read_errors_keep_the_session_for_later() {
    let s = setup(2 * MIB).await;
    let mut state = UploadState::default();
    s.source.fail_once.store(true, Ordering::SeqCst);
    let first = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert_eq!(first, Err(DriveError::LocalIo));
    assert!(state.session.is_some());
    let short = Memory {
        bytes: s.source.bytes[..MIB].to_vec(),
        fail_once: AtomicBool::new(false),
    };
    let mut truncated = Uploader {
        drive: &s.drive,
        source: &short,
        clock: &*s.clock,
        sizer: ChunkSizer::default(),
    };
    // The file shrank under us: report it, never upload a short object.
    assert_eq!(
        truncated.run(&s.target(), &mut state, |_| {}).await,
        Err(DriveError::LocalIo)
    );
    let done = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert!(matches!(done, Ok(PublishOutcome::Created(_))));
}

#[tokio::test]
async fn empty_files_upload_in_one_empty_final_chunk() {
    let s = setup(0).await;
    let mut state = UploadState::default();
    let outcome = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert!(matches!(outcome, Ok(PublishOutcome::Created(m)) if m.size == 0));
    assert_eq!(s.drive.calls(Op::UploadChunk), 1);
    let ghost = FileId::parse("never-issued").unwrap();
    assert_eq!(s.drive.get(&ghost).await, Err(DriveError::NotFound));
}

/// Delegates to the fake but answers `upload_chunk` from a script, to reach replies the fake
/// never produces.
struct Scripted {
    inner: FakeDrive,
    chunk_replies: Mutex<VecDeque<Result<UploadProgress, DriveError>>>,
}

impl DriveChannel for Scripted {
    async fn generate_ids(&self, count: u16) -> Result<Vec<FileId>, DriveError> {
        self.inner.generate_ids(count).await
    }
    async fn create_folder(&self, new: &NewObject) -> Result<ObjectMeta, DriveError> {
        self.inner.create_folder(new).await
    }
    async fn create_small(&self, new: &NewObject, bytes: &[u8]) -> Result<ObjectMeta, DriveError> {
        self.inner.create_small(new, bytes).await
    }
    async fn get(&self, id: &FileId) -> Result<ObjectMeta, DriveError> {
        self.inner.get(id).await
    }
    async fn list_children(
        &self,
        parent: Option<&FileId>,
        page: Option<&PageToken>,
    ) -> Result<ListPage, DriveError> {
        self.inner.list_children(parent, page).await
    }
    async fn download(&self, id: &FileId, range: Option<ByteRange>) -> Result<Vec<u8>, DriveError> {
        self.inner.download(id, range).await
    }
    async fn start_page_token(&self) -> Result<PageToken, DriveError> {
        self.inner.start_page_token().await
    }
    async fn changes(&self, token: &PageToken) -> Result<ChangePage, DriveError> {
        self.inner.changes(token).await
    }
    async fn start_upload(&self, new: &NewObject, total: u64) -> Result<UploadSession, DriveError> {
        self.inner.start_upload(new, total).await
    }
    async fn upload_chunk(
        &self,
        session: &UploadSession,
        offset: u64,
        chunk: &[u8],
        total: u64,
    ) -> Result<UploadProgress, DriveError> {
        let scripted = self.chunk_replies.lock().unwrap().pop_front();
        match scripted {
            Some(reply) => reply,
            None => self.inner.upload_chunk(session, offset, chunk, total).await,
        }
    }
    async fn upload_status(
        &self,
        session: &UploadSession,
        total: u64,
    ) -> Result<UploadProgress, DriveError> {
        self.inner.upload_status(session, total).await
    }
    async fn delete(&self, id: &FileId) -> Result<(), DriveError> {
        self.inner.delete(id).await
    }
}

async fn scripted_run(
    replies: Vec<Result<UploadProgress, DriveError>>,
) -> (Result<PublishOutcome, DriveError>, Setup, UploadState) {
    let s = setup(3 * MIB).await;
    let drive = Scripted {
        inner: s.drive.clone(),
        chunk_replies: Mutex::new(replies.into()),
    };
    let mut state = UploadState::default();
    let mut uploader = Uploader {
        drive: &drive,
        source: &s.source,
        clock: &*s.clock,
        sizer: ChunkSizer::default(),
    };
    let result = uploader.run(&s.target(), &mut state, |_| {}).await;
    (result, s, state)
}

#[tokio::test]
async fn a_server_that_accepts_nothing_three_times_is_an_error() {
    let stalled = || Ok(UploadProgress::Incomplete { received: 0 });
    let (result, _, state) = scripted_run(vec![stalled(), stalled(), stalled()]).await;
    assert_eq!(result, Err(DriveError::Server));
    assert_eq!(state.received, 0);
    // Two stalls then progress is fine.
    let (result, _, _) = scripted_run(vec![stalled(), stalled()]).await;
    assert!(matches!(result, Ok(PublishOutcome::Created(_))));
}

#[tokio::test]
async fn impossible_offsets_from_the_server_are_malformed() {
    let past_end = Ok(UploadProgress::Incomplete {
        received: 4 * MIB as u64,
    });
    assert_eq!(
        scripted_run(vec![past_end]).await.0,
        Err(DriveError::Malformed)
    );
    // Within the file but beyond the 1 MiB just sent: an acknowledgement for unsent bytes.
    let unsent = Ok(UploadProgress::Incomplete {
        received: 2 * MIB as u64,
    });
    assert_eq!(
        scripted_run(vec![unsent]).await.0,
        Err(DriveError::Malformed)
    );
    let partial = Ok(UploadProgress::Incomplete {
        received: 512 * 1024,
    });
    let backwards = Ok(UploadProgress::Incomplete { received: 0 });
    let (result, _, state) = scripted_run(vec![partial, backwards]).await;
    assert_eq!(result, Err(DriveError::Malformed));
    assert_eq!(state.received, 512 * 1024);
}

#[tokio::test]
async fn a_session_lost_mid_upload_is_reopened_once_per_call() {
    let gone = || Err(DriveError::UploadSessionExpired);
    let (result, s, _) = scripted_run(vec![gone()]).await;
    assert!(matches!(result, Ok(PublishOutcome::Created(_))));
    assert_eq!(s.drive.calls(Op::StartUpload), 2);
    let (result, s, state) = scripted_run(vec![gone(), gone()]).await;
    assert_eq!(result, Err(DriveError::UploadSessionExpired));
    assert_eq!(state, UploadState::default());
    assert_eq!(s.drive.calls(Op::StartUpload), 2);
}

#[tokio::test]
async fn transient_errors_before_a_session_are_returned() {
    let s = setup(10).await;
    let mut state = UploadState::default();
    s.drive.fail_next(Op::Get, Fault::Fail(DriveError::Network));
    assert_eq!(
        s.uploader().run(&s.target(), &mut state, |_| {}).await,
        Err(DriveError::Network)
    );
    s.drive
        .fail_next(Op::StartUpload, Fault::Fail(DriveError::RateLimited));
    assert_eq!(
        s.uploader().run(&s.target(), &mut state, |_| {}).await,
        Err(DriveError::RateLimited)
    );
    assert_eq!(state, UploadState::default());
}

#[tokio::test]
async fn a_lost_final_response_is_completed_from_the_session_status() {
    let s = setup(MIB).await;
    let mut state = UploadState::default();
    s.drive
        .fail_next(Op::UploadChunk, Fault::LoseResponse(DriveError::Network));
    let outcome = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert!(matches!(outcome, Ok(PublishOutcome::Created(_))));
    assert_eq!(state, UploadState::default());
    // Same, but the status query also fails: the next call finds the finished upload.
    let t = setup(MIB).await;
    let mut state = UploadState::default();
    t.drive
        .fail_next(Op::UploadChunk, Fault::LoseResponse(DriveError::Network));
    t.drive
        .fail_next(Op::UploadStatus, Fault::Fail(DriveError::Network));
    let first = t.uploader().run(&t.target(), &mut state, |_| {}).await;
    assert_eq!(first, Err(DriveError::Network));
    assert!(state.session.is_some());
    let second = t.uploader().run(&t.target(), &mut state, |_| {}).await;
    assert!(matches!(second, Ok(PublishOutcome::Created(_))));
    assert_eq!(t.drive.calls(Op::UploadChunk), 1);
}

#[tokio::test]
async fn an_expired_session_seen_after_a_chunk_error_is_forgotten() {
    let s = setup(2 * MIB).await;
    let mut state = UploadState::default();
    s.drive
        .fail_next(Op::UploadChunk, Fault::Fail(DriveError::Server));
    s.drive.fail_next(
        Op::UploadStatus,
        Fault::Fail(DriveError::UploadSessionExpired),
    );
    let first = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert_eq!(first, Err(DriveError::Server));
    assert_eq!(state, UploadState::default());
    let done = s.uploader().run(&s.target(), &mut state, |_| {}).await;
    assert!(matches!(done, Ok(PublishOutcome::Created(_))));
    assert_eq!(s.drive.calls(Op::StartUpload), 2);
}
