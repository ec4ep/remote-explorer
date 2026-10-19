//! A member's link to the depot for one item: reads the hub's segments in order, checking that
//! each continues the log it has, and sends the outbox in batches.
//! - `pull` commits nothing: the caller applies the events, settles its own proposals and commits
//!   all of it with the segment name and hash (`seg_name`, `seg_prev`) in one transaction.
//! - `push` reserves the batch position before the upload, so a crash after the upload never
//!   reuses it (the hub reads names in order); a batch sent twice is harmless, the hub answers
//!   repeated proposals with verdicts. A store without a position (a new device, or one that
//!   lost its index) takes the one after its last batch on the depot, so a new name never sorts
//!   before one the hub has read (R3).
use crate::{Fleet, RuntimeError};
use cpfs_channel::{
    Channel, ChunkSizer,
    proto::{Digest, Hasher, ObjectName},
};
use cpfs_core_types::{Clock, DeviceId, SyncItemId};
use cpfs_identity_crypto::{CryptoError, Identity, Scope};
use cpfs_index::{Batch, BatchId, BlobId, Content, Event, MemberWrite, Sha256, Store};
use cpfs_transfer::{
    Context, Keyring, Progress, TransferError, Upload, batch_name, batch_prefix, blob_name,
    ciphertext_size, digest_of, fetch_blob, open_blob, open_segment, parse_batch_name,
    parse_segment_name, seal_batch, seal_blob, segment_prefix, send_blob,
};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};

/// Proposals per batch at most; fewer when they do not fit one envelope.
pub const BATCH_PROPOSALS: usize = 256;

/// Cursor: outbox position of the last proposal uploaded.
pub const SENT: &str = "sent";
/// Cursor: position of the next batch name.
pub const BATCH_POS: &str = "batch_pos";
/// Mark: name of the last segment applied.
pub const SEG_NAME: &str = "seg_name";
/// Mark: hash of the last segment applied.
pub const SEG_PREV: &str = "seg_prev";

/// Content about to leave this device: its new blob, its size and the hash it was scanned with.
#[derive(Clone, Copy, Debug)]
pub struct Outgoing {
    pub blob: BlobId,
    pub size: u64,
    pub expect: Sha256,
}

/// A segment read from the depot, verified to continue the log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pulled {
    pub name: ObjectName,
    pub events: Vec<Event>,
    pub hash: [u8; 32],
}

/// A blob sealed into a working file: the plaintext hash and size it holds, and the length and
/// digest of the ciphertext written (what the depot checks), under `epoch`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Sealed {
    pub sha256: Sha256,
    pub size: u64,
    pub cipher_len: u64,
    pub cipher_digest: Digest,
    pub epoch: u64,
}

/// Counts and hashes what goes through to the working file.
struct Counted<'a, W> {
    inner: &'a mut W,
    hasher: Hasher,
    len: u64,
}

impl<W: Write> Write for Counted<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        let written = buf.get(..n).unwrap_or_default();
        self.hasher.update(written);
        self.len += written.len() as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

pub struct Link<C> {
    channel: C,
    identity: Identity,
    item: SyncItemId,
    epoch: u64,
}

impl<C: Channel> Link<C> {
    pub fn new(channel: C, identity: Identity, item: SyncItemId, epoch: u64) -> Self {
        Self {
            channel,
            identity,
            item,
            epoch,
        }
    }

    /// Batches and blobs are sealed under this epoch's key from now on (after a key rotation);
    /// what was sealed before stays readable with the older keys.
    pub fn set_epoch(&mut self, epoch: u64) {
        self.epoch = epoch;
    }

    pub fn item(&self) -> SyncItemId {
        self.item
    }

    fn device(&self) -> DeviceId {
        self.identity.public().device_id()
    }

    /// Segments after `after` (the last applied), continuing `head` and `prev`, at most one
    /// listing page. A missing next segment with a later one present is `Gap` when nothing could
    /// be read; anything that does not continue the log is `Fork`.
    pub async fn pull(
        &self,
        fleet: &Fleet,
        after: Option<&ObjectName>,
        mut head: u64,
        mut prev: [u8; 32],
    ) -> Result<Vec<Pulled>, RuntimeError> {
        let page = self
            .channel
            .list(&segment_prefix(self.item)?, after)
            .await?;
        let mut pulled = Vec::new();
        for entry in page {
            let Some(place) = parse_segment_name(&entry.name, self.item) else {
                continue;
            };
            if place.from <= head {
                return Err(RuntimeError::Fork);
            }
            if place.from != head + 1 {
                return if pulled.is_empty() {
                    Err(RuntimeError::Gap)
                } else {
                    Ok(pulled)
                };
            }
            let bytes = self.channel.get(&entry.name, None).await?.bytes;
            let (segment, hash) = open_segment(&bytes, fleet, self.item, place)?;
            if segment.prev != prev {
                return Err(RuntimeError::Fork);
            }
            (head, prev) = (place.to, hash);
            pulled.push(Pulled {
                name: entry.name,
                events: segment.events,
                hash,
            });
        }
        Ok(pulled)
    }

    /// Sends outbox proposals not sent yet, in one batch of at most `BATCH_PROPOSALS`, fewer
    /// when they do not fit one envelope. `applied_seq` is the head of this device's replica.
    /// Returns how many were sent.
    pub async fn push(
        &self,
        store: &mut Store,
        fleet: &Fleet,
        applied_seq: u64,
    ) -> Result<usize, RuntimeError> {
        let saved = store.load_member(self.item)?;
        let sent = saved.cursors.get(SENT).copied().unwrap_or(0);
        let known = saved.cursors.get(BATCH_POS).copied();
        let mut pending: Vec<_> = saved
            .outbox
            .into_iter()
            .filter(|(p, _)| *p > sent)
            .take(BATCH_PROPOSALS)
            .collect();
        if pending.is_empty() {
            return Ok(0);
        }
        let pos = match known {
            Some(pos) => pos,
            None => self.next_pos().await?,
        };
        let key = fleet
            .key(Scope::Item(self.item), self.epoch)
            .ok_or(RuntimeError::MissingKey)?;
        let at = Context {
            root: fleet.root(),
            item: self.item,
            epoch: self.epoch,
            trust_n: fleet.trust_n(),
        };
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(|_| RuntimeError::Random)?;
        let (batch, sealed) = loop {
            let batch = Batch {
                id: BatchId::from_bytes(id),
                device: self.device(),
                applied_seq,
                proposals: pending.iter().map(|(_, p)| p.clone()).collect(),
            };
            match seal_batch(&self.identity, key, &at, &batch) {
                // Too large for one envelope: send the first half now, the rest next time.
                Err(TransferError::Crypto(CryptoError::Limit)) if pending.len() > 1 => {
                    pending.truncate(pending.len() / 2);
                }
                sealed => break (batch, sealed?),
            }
        };
        let last = pending.last().map_or(sent, |(p, _)| *p);
        store.commit_member(
            self.item,
            &MemberWrite {
                cursors: &[(BATCH_POS, pos + 1)],
                ..MemberWrite::default()
            },
        )?;
        let name = batch_name(self.device(), self.item, pos, batch.id)?;
        self.channel.create(&name, &sealed).await?;
        store.commit_member(
            self.item,
            &MemberWrite {
                cursors: &[(SENT, last)],
                ..MemberWrite::default()
            },
        )?;
        Ok(batch.proposals.len())
    }

    /// The position after this device's last batch of the item on the depot (0 when none):
    /// for a store that has no position of its own.
    async fn next_pos(&self) -> Result<u64, RuntimeError> {
        let prefix = batch_prefix(self.device(), self.item)?;
        let mut after: Option<ObjectName> = None;
        let mut next = 0;
        loop {
            let page = self.channel.list(&prefix, after.as_ref()).await?;
            let Some(last) = page.last() else {
                return Ok(next);
            };
            for entry in &page {
                if let Some((pos, _)) = parse_batch_name(&entry.name, self.device(), self.item) {
                    next = next.max(pos.saturating_add(1));
                }
            }
            after = Some(last.name.clone());
        }
    }

    /// Encrypts `data` as blob `blob` of this device and uploads it (in chunks, resuming within
    /// the call). Returns its plaintext hash and size for the proposal's content.
    pub async fn upload_blob(
        &self,
        fleet: &Fleet,
        clock: &dyn Clock,
        blob: BlobId,
        data: &[u8],
    ) -> Result<(Sha256, u64), RuntimeError> {
        let key = fleet
            .key(Scope::Item(self.item), self.epoch)
            .ok_or(RuntimeError::MissingKey)?;
        let at = Context {
            root: fleet.root(),
            item: self.item,
            epoch: self.epoch,
            trust_n: fleet.trust_n(),
        };
        let mut sealed = Vec::new();
        let digest = seal_blob(
            &mut &data[..],
            &mut sealed,
            key,
            &at,
            blob,
            data.len() as u64,
        )?;
        let name = blob_name(self.device(), self.item, blob)?;
        let upload = Upload {
            name: &name,
            size: sealed.len() as u64,
            digest: digest_of(&mut &sealed[..])?,
            source: &mut Cursor::new(sealed),
        };
        send_blob(&self.channel, clock, upload, &mut Progress::default()).await?;
        Ok((Sha256::from_bytes(digest.hash), digest.size))
    }

    /// Downloads and decrypts `content`, uploaded by `owner`; only exactly the signed content
    /// comes back.
    pub async fn fetch_blob(
        &self,
        fleet: &Fleet,
        clock: &dyn Clock,
        owner: DeviceId,
        content: &Content,
    ) -> Result<Vec<u8>, RuntimeError> {
        let name = blob_name(owner, self.item, content.blob)?;
        let mut sealed = Cursor::new(Vec::new());
        fetch_blob(
            &self.channel,
            clock,
            &name,
            &mut sealed,
            ciphertext_size(content.size),
            &mut ChunkSizer::default(),
        )
        .await?;
        sealed.set_position(0);
        let mut plain = Vec::new();
        open_blob(&mut sealed, &mut plain, fleet, self.item, content)?;
        Ok(plain)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Encrypts `source` (`outgoing.size` bytes) into the working file `cipher` as blob
    /// `outgoing.blob`. `Ok(None)` when the content read is not `outgoing.expect` (the file
    /// changed meanwhile): nothing is to be sent.
    pub fn seal_stream<S: Write>(
        &self,
        fleet: &Fleet,
        outgoing: Outgoing,
        source: &mut impl Read,
        cipher: &mut S,
    ) -> Result<Option<Sealed>, RuntimeError> {
        let key = fleet
            .key(Scope::Item(self.item), self.epoch)
            .ok_or(RuntimeError::MissingKey)?;
        let at = Context {
            root: fleet.root(),
            item: self.item,
            epoch: self.epoch,
            trust_n: fleet.trust_n(),
        };
        let Outgoing { blob, size, expect } = outgoing;
        let mut out = Counted {
            inner: cipher,
            hasher: Hasher::default(),
            len: 0,
        };
        match seal_blob(source, &mut out, key, &at, blob, size) {
            Ok(d) if d.hash == *expect.as_bytes() => Ok(Some(Sealed {
                sha256: Sha256::from_bytes(d.hash),
                size: d.size,
                cipher_len: out.len,
                cipher_digest: out.hasher.finish(),
                epoch: self.epoch,
            })),
            // Shorter, longer or other than scanned: the next round sees it again.
            Ok(_) | Err(TransferError::Crypto(CryptoError::Io)) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Uploads the sealed blob `blob` held in `cipher`, resuming `progress` (the open session
    /// and chunk size) after an earlier attempt that failed. With `check`, the working file is
    /// read back first: `Ok(false)`, sending nothing, when it no longer holds the ciphertext
    /// sealed (`sealed`: its length and digest), e.g. after a crash before it reached the disk;
    /// it is to be sealed again. Without, only its length is checked (a file this process
    /// already checked or wrote); the depot still checks the digest of what arrives.
    pub async fn send_sealed<S: Read + Seek>(
        &self,
        clock: &dyn Clock,
        blob: BlobId,
        cipher: &mut S,
        sealed: (u64, Digest),
        check: bool,
        progress: &mut Progress,
    ) -> Result<bool, RuntimeError> {
        let local = |_| RuntimeError::Transfer(TransferError::LocalIo);
        let length = cipher.seek(SeekFrom::End(0)).map_err(local)?;
        cipher.seek(SeekFrom::Start(0)).map_err(local)?;
        let whole = if check { digest_of(cipher)? } else { sealed.1 };
        if (length, whole) != sealed {
            return Ok(false);
        }
        let name = blob_name(self.device(), self.item, blob)?;
        let upload = Upload {
            name: &name,
            size: length,
            digest: whole,
            source: cipher,
        };
        send_blob(&self.channel, clock, upload, progress).await?;
        Ok(true)
    }

    /// Like `fetch_blob` for content of any size: the ciphertext goes to `cipher` by ranges,
    /// the verified plaintext to `plain`. Nothing in `plain` may be used unless this is `Ok`.
    pub async fn fetch_stream<S: Read + Write + Seek>(
        &self,
        fleet: &Fleet,
        clock: &dyn Clock,
        owner: DeviceId,
        content: &Content,
        cipher: &mut S,
        plain: &mut S,
    ) -> Result<(), RuntimeError> {
        let name = blob_name(owner, self.item, content.blob)?;
        fetch_blob(
            &self.channel,
            clock,
            &name,
            cipher,
            ciphertext_size(content.size),
            &mut ChunkSizer::default(),
        )
        .await?;
        cipher
            .seek(SeekFrom::Start(0))
            .map_err(|_| RuntimeError::Transfer(TransferError::LocalIo))?;
        open_blob(cipher, plain, fleet, self.item, content)?;
        plain
            .seek(SeekFrom::Start(0))
            .map_err(|_| RuntimeError::Transfer(TransferError::LocalIo))?;
        Ok(())
    }
}
