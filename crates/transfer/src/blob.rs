//! Blobs (PROTOCOL §3.2, ADR-004 §3):
//! - content is encrypted once into a local ciphertext file; every retry sends those same bytes;
//! - uploads go in chunks sized from measured throughput and resume from the depot's offset;
//! - downloads fetch ranges into the caller's partial file, bounded by the size the signed
//!   content implies, and the whole file must match the depot's digest before it is decrypted;
//! - plaintext reaches the caller's quarantine only through `decrypt_blob`, which checks the
//!   signed size and hash.
use crate::{Context, Keyring, TransferError};
use cpfs_channel::{
    Channel, ChannelError, ChunkSizer, Created, Opened, SessionId,
    proto::{ByteRange, Digest, Hasher, ObjectName},
};
use cpfs_core_types::{Clock, DeviceId, MonoTime, SyncItemId};
use cpfs_identity_crypto::{
    BLOB_CLAIM_LEN, BlobDigest, CHUNK_SIZE, Domain, EpochKey, MAX_PLAINTEXT, Scope,
    claimed_blob_domain, decrypt_blob, encrypt_blob,
};
use cpfs_index::{BlobId, Content};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    time::Duration,
};

/// `CPB2`, header length, header.
const PREFIX: u64 = 4 + 4 + 153;
/// Last flag, length, tag.
const FRAME_OVERHEAD: u64 = 1 + 4 + 16;
const READ_BUFFER: usize = 64 * 1024;

/// Exact ciphertext size of a blob of `plain` bytes: the most a download may fetch.
pub fn ciphertext_size(plain: u64) -> u64 {
    let frames = plain.div_ceil(CHUNK_SIZE as u64).max(1);
    PREFIX
        .saturating_add(frames.saturating_mul(FRAME_OVERHEAD))
        .saturating_add(plain)
}

fn blob_domain(root: DeviceId, item: SyncItemId, epoch: u64, blob: BlobId) -> Domain {
    let mut object = [0; 16];
    object.copy_from_slice(&blob.as_bytes()[..16]);
    Domain {
        root,
        scope: Scope::Item(item),
        object,
        epoch,
        term: 0,
        trust_n: 0,
    }
}

/// Encrypts `size` bytes of `input` into `output`; the returned hash and size go into the
/// proposal's content.
pub fn seal_blob(
    input: &mut impl Read,
    output: &mut impl Write,
    key: &EpochKey,
    at: &Context,
    blob: BlobId,
    size: u64,
) -> Result<BlobDigest, TransferError> {
    let domain = blob_domain(at.root, at.item, at.epoch, blob);
    Ok(encrypt_blob(input, output, key, &domain, size)?)
}

/// Decrypts a fetched blob into `quarantine`; fails unless it is exactly `content`.
pub fn open_blob(
    input: &mut impl Read,
    quarantine: &mut impl Write,
    keyring: &impl Keyring,
    item: SyncItemId,
    content: &Content,
) -> Result<(), TransferError> {
    let mut prefix = [0; BLOB_CLAIM_LEN];
    input
        .read_exact(&mut prefix)
        .map_err(|_| TransferError::Mismatch)?;
    let claimed = claimed_blob_domain(&prefix)?;
    let expected = blob_domain(keyring.root(), item, claimed.epoch, content.blob);
    if claimed != expected {
        return Err(TransferError::Mismatch);
    }
    let key = keyring
        .key(expected.scope, expected.epoch)
        .ok_or(TransferError::MissingKey)?;
    decrypt_blob(
        &mut prefix.chain(input),
        quarantine,
        key,
        &expected,
        content.size,
        *content.sha256.as_bytes(),
    )?;
    Ok(())
}

/// SHA-256 of everything `source` yields: the digest the depot checks at commit.
pub fn digest_of(source: &mut impl Read) -> Result<Digest, TransferError> {
    let mut hasher = Hasher::default();
    let mut buffer = vec![0; READ_BUFFER];
    loop {
        let n = source
            .read(&mut buffer)
            .map_err(|_| TransferError::LocalIo)?;
        if n == 0 {
            return Ok(hasher.finish());
        }
        hasher.update(&buffer[..n]);
    }
}

fn elapsed(clock: &dyn Clock, start: MonoTime) -> Duration {
    clock.mono().since(start).unwrap_or(Duration::ZERO)
}

/// A blob to upload: the local ciphertext file and what the depot checks at commit.
pub struct Upload<'a, R> {
    pub name: &'a ObjectName,
    pub source: &'a mut R,
    pub size: u64,
    pub digest: Digest,
}

/// What a transfer keeps between attempts: the open upload session (kept across restarts by the
/// caller) and the chunk size learned so far.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub session: Option<SessionId>,
    pub sizer: ChunkSizer,
}

/// Uploads `upload`, resuming `progress.session` when there is one. Afterwards the session is the
/// one still open, or `None` once the blob is published or the depot no longer knows it (the
/// next attempt opens a new one).
pub async fn send_blob<C: Channel, R: Read + Seek>(
    channel: &C,
    clock: &dyn Clock,
    upload: Upload<'_, R>,
    progress: &mut Progress,
) -> Result<Created, TransferError> {
    // Without a deadline the upload only ends published or failed.
    send_blob_until(channel, clock, upload, progress, None)
        .await?
        .ok_or(TransferError::LocalIo)
}

/// `send_blob` that stops once `deadline` (on `clock`) has passed, after at least one chunk:
/// `Ok(None)` while the upload is still open. `progress` keeps its session, so the next call
/// goes on from where the depot stands; one long upload never holds up its caller's loop.
pub async fn send_blob_until<C: Channel, R: Read + Seek>(
    channel: &C,
    clock: &dyn Clock,
    upload: Upload<'_, R>,
    progress: &mut Progress,
    deadline: Option<MonoTime>,
) -> Result<Option<Created>, TransferError> {
    let result = send(channel, clock, upload, progress, deadline).await;
    if matches!(result, Err(TransferError::Channel(ChannelError::NotFound))) {
        progress.session = None;
    }
    result
}

/// Whether `deadline` has passed.
fn passed(clock: &dyn Clock, deadline: Option<MonoTime>) -> bool {
    deadline.is_some_and(|d| clock.mono().since(d).is_some())
}

async fn send<C: Channel, R: Read + Seek>(
    channel: &C,
    clock: &dyn Clock,
    upload: Upload<'_, R>,
    progress: &mut Progress,
    deadline: Option<MonoTime>,
) -> Result<Option<Created>, TransferError> {
    let Upload {
        name,
        source,
        size,
        digest,
    } = upload;
    let session = match progress.session {
        Some(session) => session,
        None => match channel.open_upload(name, size, digest).await? {
            Opened::Present(created) => return Ok(Some(created)),
            Opened::Session(session) => {
                progress.session = Some(session);
                session
            }
        },
    };
    let mut offset = channel.upload_offset(session).await?;
    if offset > size {
        return Err(TransferError::Mismatch);
    }
    let mut buffer = Vec::new();
    while offset < size {
        let len = progress.sizer.size().min(size - offset);
        buffer.resize(usize::try_from(len).map_err(|_| TransferError::LocalIo)?, 0);
        source
            .seek(SeekFrom::Start(offset))
            .and_then(|_| source.read_exact(&mut buffer))
            .map_err(|_| TransferError::LocalIo)?;
        let start = clock.mono();
        let next = channel.put_chunk(session, offset, &buffer).await?;
        if next == offset + len {
            progress.sizer.observe(len, elapsed(clock, start));
        } else if next <= offset || next > size {
            // No progress, a rewind or past the end: the depot and this file disagree. Every
            // step moves forward, so a depot cannot keep this loop sending (transfer review, M1).
            return Err(TransferError::Mismatch);
        }
        offset = next;
        if offset < size && passed(clock, deadline) {
            return Ok(None);
        }
    }
    let created = channel.commit_upload(session).await?;
    progress.session = None;
    Ok(Some(created))
}

/// Downloads `name` into `dest`, continuing after the bytes it already holds. `size` is the
/// ciphertext size the signed content implies (`ciphertext_size`): a depot cannot make this
/// fetch more, and no size above the largest blob is fetched at all. Returns the digest of the
/// whole file once it matches the depot's. On `Mismatch` the bytes in `dest` cannot be trusted:
/// the caller discards the partial file before the next attempt, or it would fail again.
pub async fn fetch_blob<C: Channel, F: Read + Write + Seek>(
    channel: &C,
    clock: &dyn Clock,
    name: &ObjectName,
    dest: &mut F,
    size: u64,
    sizer: &mut ChunkSizer,
) -> Result<Digest, TransferError> {
    // Without a deadline the download only ends whole or failed.
    fetch_blob_until(channel, clock, name, dest, size, sizer, None)
        .await?
        .ok_or(TransferError::LocalIo)
}

/// `fetch_blob` that stops once `deadline` (on `clock`) has passed, after at least one range:
/// `Ok(None)` while bytes are missing. What arrived stays in `dest`, so the next call goes on
/// after it.
pub async fn fetch_blob_until<C: Channel, F: Read + Write + Seek>(
    channel: &C,
    clock: &dyn Clock,
    name: &ObjectName,
    dest: &mut F,
    size: u64,
    sizer: &mut ChunkSizer,
    deadline: Option<MonoTime>,
) -> Result<Option<Digest>, TransferError> {
    let local = |_: std::io::Error| TransferError::LocalIo;
    let mut at = dest.seek(SeekFrom::End(0)).map_err(local)?;
    if size == 0 || size > ciphertext_size(MAX_PLAINTEXT) || at > size {
        return Err(TransferError::Mismatch);
    }
    let mut whole: Option<Digest> = None;
    loop {
        // A complete file still asks for its last byte, to learn the depot's digest.
        let start = at.min(size - 1);
        let end = start.saturating_add(sizer.size()).min(size) - 1;
        let begun = clock.mono();
        let fetched = channel.get(name, Some(ByteRange::new(start, end)?)).await?;
        if fetched.size != size
            || whole.is_some_and(|d| d != fetched.digest)
            || fetched.bytes.len() as u64 != end - start + 1
        {
            return Err(TransferError::Mismatch);
        }
        whole = Some(fetched.digest);
        let fresh = fetched
            .bytes
            .get(usize::try_from(at - start).map_err(|_| TransferError::Mismatch)?..)
            .ok_or(TransferError::Mismatch)?;
        dest.write_all(fresh).map_err(local)?;
        sizer.observe(fresh.len() as u64, elapsed(clock, begun));
        at += fresh.len() as u64;
        if at == size {
            break;
        }
        if passed(clock, deadline) {
            return Ok(None);
        }
    }
    dest.seek(SeekFrom::Start(0)).map_err(local)?;
    let actual = digest_of(dest)?;
    if Some(actual) == whole {
        Ok(Some(actual))
    } else {
        Err(TransferError::Mismatch)
    }
}
