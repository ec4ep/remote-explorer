#![cfg(test)]
//! Blobs: encrypted once, sent in resumable chunks through lost responses and restarts, fetched
//! by ranges into a partial file, and decrypted only when they are exactly the signed content.
use cpfs_channel::{
    ChannelError, Created,
    memory::{Fault, MemoryDepot, Op},
    proto::{Digest, ObjectName},
};
use cpfs_core_types::{DeviceId, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_identity_crypto::{EpochKey, PublicIdentity, Scope};
use cpfs_index::{BlobId, Content, Sha256};
use cpfs_transfer::{
    Context, Keyring, Progress, TransferError, Upload, blob_name, ciphertext_size, digest_of,
    fetch_blob, open_blob, seal_blob, send_blob,
};
use std::{io::Cursor, time::Duration};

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
