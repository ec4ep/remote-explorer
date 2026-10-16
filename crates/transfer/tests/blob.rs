#![cfg(test)]
//! Blobs: encrypted once, sent in resumable chunks through lost responses and restarts, fetched
//! by ranges into a partial file, and decrypted only when they are exactly the signed content.
use cpfs_channel::{
    ChangePage, Channel, ChannelError, Created, Fetched, Opened, SessionId,
    memory::{Fault, MemoryChannel, MemoryDepot, Op},
    proto::{ByteRange, Digest, Entry, ObjectName, Prefix},
};
use cpfs_core_types::{DeviceId, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_identity_crypto::{EpochKey, MAX_PLAINTEXT, PublicIdentity, Scope};
use cpfs_index::{BlobId, Content, Sha256};
use cpfs_transfer::{
    Context, Keyring, Progress, TransferError, Upload, blob_name, ciphertext_size, digest_of,
    fetch_blob, fetch_blob_until, open_blob, seal_blob, send_blob, send_blob_until,
};
use std::{
    io::Cursor,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);
const ROOT: DeviceId = DeviceId::from_bytes([1; 32]);
const DEVICE: DeviceId = DeviceId::from_bytes([2; 32]);
const BLOB: BlobId = BlobId::from_bytes([3; 32]);

struct Ring(Vec<EpochKey>);

impl Keyring for Ring {
    fn root(&self) -> DeviceId {
        ROOT
    }
    fn key(&self, scope: Scope, epoch: u64) -> Option<&EpochKey> {
        (scope == Scope::Item(ITEM))
            .then(|| self.0.get(usize::try_from(epoch).ok()?.checked_sub(1)?))
            .flatten()
    }
    fn trust_n(&self) -> u64 {
        1
    }
    fn member(&self, _: DeviceId) -> Option<PublicIdentity> {
        None
    }
    fn hub(&self, _: SyncItemId, _: u64) -> Option<PublicIdentity> {
        None
    }
}

fn key() -> EpochKey {
    EpochKey::from_bytes(ROOT, Scope::Item(ITEM), 1, [9; 32]).unwrap()
}

fn at() -> Context {
    Context {
        root: ROOT,
        item: ITEM,
        epoch: 1,
        trust_n: 1,
    }
}

fn clock() -> FakeClock {
    FakeClock::new(
        WallTime::new(1_760_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    )
}

fn plaintext(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i * 31 % 251) as u8).collect()
}

/// Ciphertext of `plain` and the content a proposal would name.
fn sealed(plain: &[u8]) -> (Vec<u8>, Content) {
    let mut out = Vec::new();
    let digest = seal_blob(
        &mut &plain[..],
        &mut out,
        &key(),
        &at(),
        BLOB,
        plain.len() as u64,
    )
    .unwrap();
    let content = Content {
        blob: BLOB,
        sha256: Sha256::from_bytes(digest.hash),
        size: digest.size,
        mtime_ms: 0,
    };
    (out, content)
}

fn make_upload<'a>(
    name: &'a ObjectName,
    source: &'a mut Cursor<Vec<u8>>,
    size: u64,
    digest: Digest,
) -> Upload<'a, Cursor<Vec<u8>>> {
    Upload {
        name,
        source,
        size,
        digest,
    }
}

#[test]
fn ciphertext_size_is_exact_and_blobs_open_only_as_signed() {
    for size in [0, 1, 65_535, 65_536, 65_537, 3 * 65_536 + 5] {
        let plain = plaintext(size);
        let (cipher, content) = sealed(&plain);
        assert_eq!(cipher.len() as u64, ciphertext_size(size as u64), "{size}");
        let mut out = Vec::new();
        open_blob(
            &mut &cipher[..],
            &mut out,
            &Ring(vec![key()]),
            ITEM,
            &content,
        )
        .unwrap();
        assert_eq!(out, plain);
    }
    let (cipher, content) = sealed(b"report");
    let ring = Ring(vec![key()]);
    let open = |cipher: &[u8], content: &Content, ring: &Ring| {
        open_blob(&mut &cipher[..], &mut Vec::new(), ring, ITEM, content)
    };
    // Another blob ID, or another item.
    let moved = Content {
        blob: BlobId::from_bytes([4; 32]),
        ..content
    };
    assert_eq!(open(&cipher, &moved, &ring), Err(TransferError::Mismatch));
    assert_eq!(
        open_blob(
            &mut &cipher[..],
            &mut Vec::new(),
            &ring,
            SyncItemId::from_bytes([8; 16]),
            &content
        ),
        Err(TransferError::Mismatch)
    );
    // Not the signed hash or size.
    let edited = Content {
        sha256: Sha256::from_bytes([0; 32]),
        ..content
    };
    assert!(matches!(
        open(&cipher, &edited, &ring),
        Err(TransferError::Crypto(_))
    ));
    let longer = Content { size: 7, ..content };
    assert!(matches!(
        open(&cipher, &longer, &ring),
        Err(TransferError::Crypto(_))
    ));
    assert_eq!(
        open(&cipher, &content, &Ring(vec![])),
        Err(TransferError::MissingKey)
    );
    assert_eq!(
        open(&cipher[..20], &content, &ring),
        Err(TransferError::Mismatch)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn uploads_resume_through_lost_responses() {
    let depot = MemoryDepot::new(ROOT);
    let channel = depot.handle(DEVICE);
    let clock = clock();
    let (cipher, _) = sealed(&plaintext(3 * 1024 * 1024 + 7));
    let digest = digest_of(&mut &cipher[..]).unwrap();
    let name = blob_name(DEVICE, ITEM, BLOB).unwrap();
    let mut source = Cursor::new(cipher.clone());
    let mut progress = Progress::default();
    let size = cipher.len() as u64;
    // The first chunk is stored but its response is lost: the session is kept, and the next
    // attempt resumes after the stored bytes.
    depot.inject(DEVICE, Op::PutChunk, Fault::After(ChannelError::Network));
    assert_eq!(
        send_blob(
            &channel,
            &clock,
            make_upload(&name, &mut source, size, digest),
            &mut progress
        )
        .await,
        Err(TransferError::Channel(ChannelError::Network))
    );
    assert!(progress.session.is_some());
    // The commit takes effect, its response is lost; the session is gone, and the next attempt
    // finds the published blob.
    depot.inject(
        DEVICE,
        Op::CommitUpload,
        Fault::After(ChannelError::Network),
    );
    assert!(
        send_blob(
            &channel,
            &clock,
            make_upload(&name, &mut source, size, digest),
            &mut progress
        )
        .await
        .is_err()
    );
    assert_eq!(
        send_blob(
            &channel,
            &clock,
            make_upload(&name, &mut source, size, digest),
            &mut progress
        )
        .await,
        Err(TransferError::Channel(ChannelError::NotFound))
    );
    assert_eq!(progress.session, None);
    let again = send_blob(
        &channel,
        &clock,
        make_upload(&name, &mut source, size, digest),
        &mut progress,
    )
    .await
    .unwrap();
    assert!(matches!(again, Created { fresh: false, .. }));
    assert_eq!(depot.stored_bytes(), cipher.len() as u64);
    // Chunks grew with the measured rate.
    assert!(progress.sizer.size() > 1024 * 1024);
}

#[tokio::test(flavor = "current_thread")]
async fn downloads_continue_a_partial_file_and_check_the_whole() {
    let depot = MemoryDepot::new(ROOT);
    let channel = depot.handle(DEVICE);
    let clock = clock();
    let plain = plaintext(2 * 1024 * 1024 + 3);
    let (cipher, content) = sealed(&plain);
    let size = ciphertext_size(content.size);
    let name = blob_name(DEVICE, ITEM, BLOB).unwrap();
    let digest = digest_of(&mut &cipher[..]).unwrap();
    let mut progress = Progress::default();
    send_blob(
        &channel,
        &clock,
        Upload {
            name: &name,
            source: &mut Cursor::new(cipher.clone()),
            size,
            digest,
        },
        &mut progress,
    )
    .await
    .unwrap();
    let mut sizer = progress.sizer;
    // A third already on disk from an earlier attempt.
    let third = cipher.len() / 3;
    let mut partial = Cursor::new(cipher[..third].to_vec());
    assert_eq!(
        fetch_blob(&channel, &clock, &name, &mut partial, size, &mut sizer).await,
        Ok(digest)
    );
    assert_eq!(partial.get_ref(), &cipher);
    let mut out = Vec::new();
    partial.set_position(0);
    open_blob(&mut partial, &mut out, &Ring(vec![key()]), ITEM, &content).unwrap();
    assert_eq!(out, plain);
    // Already complete: one ranged read learns the digest.
    let mut done = Cursor::new(cipher.clone());
    assert_eq!(
        fetch_blob(&channel, &clock, &name, &mut done, size, &mut sizer).await,
        Ok(digest)
    );
    // Bad local bytes, a size the content does not imply, a file longer than the blob.
    let mut corrupt = cipher[..third].to_vec();
    corrupt[10] ^= 1;
    for (start, size) in [
        (corrupt, size),
        (vec![], size + 1),
        (cipher.clone(), size - 1),
    ] {
        let mut dest = Cursor::new(start);
        assert_eq!(
            fetch_blob(&channel, &clock, &name, &mut dest, size, &mut sizer).await,
            Err(TransferError::Mismatch)
        );
    }
    assert_eq!(
        fetch_blob(
            &channel,
            &clock,
            &name,
            &mut Cursor::new(vec![]),
            0,
            &mut sizer
        )
        .await,
        Err(TransferError::Mismatch)
    );
    // A lost response leaves what was written; the next attempt continues from there.
    depot.inject(DEVICE, Op::Get, Fault::Before(ChannelError::Network));
    let mut fresh = Cursor::new(vec![]);
    assert_eq!(
        fetch_blob(&channel, &clock, &name, &mut fresh, size, &mut sizer).await,
        Err(TransferError::Channel(ChannelError::Network))
    );
    assert_eq!(
        fetch_blob(&channel, &clock, &name, &mut fresh, size, &mut sizer).await,
        Ok(digest)
    );
}

/// A depot that answers every other chunk with a fixed offset (the others honestly), and offset
/// queries with a fixed offset when one is set. More than 100 chunks means the upload would never
/// stop.
struct Rewind {
    inner: MemoryChannel,
    chunk: u64,
    offset: Option<u64>,
    calls: AtomicU64,
}

impl Channel for Rewind {
    async fn create(&self, name: &ObjectName, bytes: &[u8]) -> Result<Created, ChannelError> {
        self.inner.create(name, bytes).await
    }
    async fn open_upload(
        &self,
        name: &ObjectName,
        size: u64,
        digest: Digest,
    ) -> Result<Opened, ChannelError> {
        self.inner.open_upload(name, size, digest).await
    }
    async fn put_chunk(
        &self,
        session: SessionId,
        offset: u64,
        chunk: &[u8],
    ) -> Result<u64, ChannelError> {
        let honest = self.inner.put_chunk(session, offset, chunk).await?;
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        assert!(n < 100, "the upload does not stop");
        Ok(if n.is_multiple_of(2) {
            honest
        } else {
            self.chunk
        })
    }
    async fn upload_offset(&self, session: SessionId) -> Result<u64, ChannelError> {
        match self.offset {
            Some(offset) => Ok(offset),
            None => self.inner.upload_offset(session).await,
        }
    }
    async fn commit_upload(&self, session: SessionId) -> Result<Created, ChannelError> {
        self.inner.commit_upload(session).await
    }
    async fn get(
        &self,
        name: &ObjectName,
        range: Option<ByteRange>,
    ) -> Result<Fetched, ChannelError> {
        self.inner.get(name, range).await
    }
    async fn list(
        &self,
        prefix: &Prefix,
        after: Option<&ObjectName>,
    ) -> Result<Vec<Entry>, ChannelError> {
        self.inner.list(prefix, after).await
    }
    async fn changes(&self, after: u64, limit: usize) -> Result<ChangePage, ChannelError> {
        self.inner.changes(after, limit).await
    }
    async fn delete(&self, name: &ObjectName, digest: Digest) -> Result<(), ChannelError> {
        self.inner.delete(name, digest).await
    }
}

/// A depot that rewinds or runs ahead cannot keep an upload sending (transfer review, M1), and
/// no download larger than the largest blob starts.
#[tokio::test(flavor = "current_thread")]
async fn a_lying_depot_cannot_keep_a_transfer_going() {
    let depot = MemoryDepot::new(ROOT);
    let clock = clock();
    let (cipher, _) = sealed(&plaintext(3 * 1024 * 1024));
    let digest = digest_of(&mut &cipher[..]).unwrap();
    let size = cipher.len() as u64;
    let name = blob_name(DEVICE, ITEM, BLOB).unwrap();
    // Back to the start after progress, stuck, past the end, an offset query past the end. Each
    // case has a blob of its own: asking again for the same upload resumes its session.
    let first = 1024 * 1024;
    for (n, (chunk, offset)) in [
        (0, None),
        (first, None),
        (size + 1, None),
        (0, Some(size + 1)),
    ]
    .into_iter()
    .enumerate()
    {
        let name = blob_name(DEVICE, ITEM, BlobId::from_bytes([10 + n as u8; 32])).unwrap();
        let channel = Rewind {
            inner: depot.handle(DEVICE),
            chunk,
            offset,
            calls: AtomicU64::new(0),
        };
        let mut source = Cursor::new(cipher.clone());
        let mut progress = Progress::default();
        assert_eq!(
            send_blob(
                &channel,
                &clock,
                make_upload(&name, &mut source, size, digest),
                &mut progress
            )
            .await,
            Err(TransferError::Mismatch),
            "{chunk} {offset:?}"
        );
    }
    let channel = depot.handle(DEVICE);
    let huge = ciphertext_size(MAX_PLAINTEXT) + 1;
    assert_eq!(
        fetch_blob(
            &channel,
            &clock,
            &name,
            &mut Cursor::new(vec![]),
            huge,
            &mut Default::default()
        )
        .await,
        Err(TransferError::Mismatch)
    );
}

/// A transfer with a deadline already passed moves one chunk per call and goes on where it
/// stopped: an upload keeps its session, a download its partial file.
#[tokio::test(flavor = "current_thread")]
async fn bounded_transfers_go_on_where_they_stopped() {
    let depot = MemoryDepot::new(ROOT);
    let channel = depot.handle(DEVICE);
    let clock = clock();
    let past = Some(MonoTime::from_elapsed(Duration::ZERO));
    let plain = plaintext(3 * 1024 * 1024 + 11);
    let (cipher, _) = sealed(&plain);
    let size = cipher.len() as u64;
    let digest = digest_of(&mut &cipher[..]).unwrap();
    let name = blob_name(DEVICE, ITEM, BLOB).unwrap();
    let mut source = Cursor::new(cipher.clone());
    let mut progress = Progress::default();
    let mut calls = 0;
    let created = loop {
        calls += 1;
        let step = send_blob_until(
            &channel,
            &clock,
            make_upload(&name, &mut source, size, digest),
            &mut progress,
            past,
        )
        .await
        .unwrap();
        match step {
            Some(created) => break created,
            None => assert!(progress.session.is_some()),
        }
        assert!(calls < 16, "every call moves the upload on");
    };
    assert!(calls > 1);
    assert!(created.fresh);
    assert_eq!(progress.session, None);
    let mut sizer = cpfs_channel::ChunkSizer::default();
    let mut dest = Cursor::new(Vec::new());
    let mut calls = 0;
    let fetched = loop {
        calls += 1;
        let step = fetch_blob_until(&channel, &clock, &name, &mut dest, size, &mut sizer, past)
            .await
            .unwrap();
        if let Some(digest) = step {
            break digest;
        }
        assert!(calls < 16, "every call moves the download on");
    };
    assert!(calls > 1);
    assert_eq!(fetched, digest);
    assert_eq!(dest.get_ref(), &cipher);
    // Without a deadline both finish in one call.
    let mut whole = Cursor::new(Vec::new());
    assert_eq!(
        fetch_blob_until(&channel, &clock, &name, &mut whole, size, &mut sizer, None).await,
        Ok(Some(digest))
    );
}
