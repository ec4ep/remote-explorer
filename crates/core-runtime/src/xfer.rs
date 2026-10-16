//! File content moving between devices for remote operations (ADR-010 §3):
//! - a private working area, `state_dir/remote/xfer`: a root of its own with its marker, where
//!   every file is a scratch file of the bounded path layer (created `O_EXCL`, 0600, removed only
//!   while it is the very file created); what an earlier run left there goes at the start, since
//!   no transfer survives a restart;
//! - transfers that move a little every round, within a time budget, so one large file never
//!   holds up the sync rounds: an upload keeps its depot session, a download its partial file.
use crate::{
    DiskError, RuntimeError,
    agent::{Here, private_dir},
};
use cpfs_browse::{BlobRef, BrowseError, OpId, open_xfer, seal_xfer};
use cpfs_channel::{
    Channel, ChunkSizer,
    proto::{Digest, ObjectName},
};
use cpfs_core_types::{Classify, Clock, MonoTime, SyncItemId};
use cpfs_platform_adapters::guarded_fs::{GuardError, GuardedRoot, Scratch};
use cpfs_transfer::{
    Keyring, Progress, Upload, ciphertext_size, digest_of, fetch_blob_until, send_blob_until,
};
use std::{
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

/// The marker of the working area.
const AREA: SyncItemId = SyncItemId::from_bytes([0xfe; 16]);

fn fs(e: GuardError) -> RuntimeError {
    RuntimeError::Disk(DiskError::Fs(e.code(), e.class()))
}

fn local(_: std::io::Error) -> RuntimeError {
    RuntimeError::Disk(DiskError::Fs(
        "fs.io",
        cpfs_core_types::ErrorClass::Retryable,
    ))
}

/// The folder's marker for `id`: found, or written now when there is none. Another item's or
/// share's marker is never replaced (`fs.marker_mismatch`).
pub(crate) fn claim(root: &Path, id: SyncItemId) -> Result<(), &'static str> {
    let allow = [root.to_path_buf()];
    match GuardedRoot::<Here>::open(root, &allow, id) {
        Ok(_) => Ok(()),
        Err(GuardError::MarkerMissing) => GuardedRoot::<Here>::init(root, &allow, id)
            .map(drop)
            .map_err(|e| e.code()),
        Err(e) => Err(e.code()),
    }
}

/// The working area of the remote transfers.
pub(crate) struct Area {
    root: GuardedRoot<Here>,
}

impl Area {
    /// Opens (or makes) `dir` as the working area; working files of an earlier run go.
    pub(crate) fn open(dir: &Path) -> Result<Self, String> {
        private_dir(dir)?;
        let path = std::fs::canonicalize(dir).map_err(|e| format!("xfer: {e}"))?;
        claim(&path, AREA).map_err(|code| format!("xfer: {code}"))?;
        let root = GuardedRoot::<Here>::open(&path, std::slice::from_ref(&path), AREA)
            .map_err(|e| format!("xfer: {e}"))?;
        let listing = root.list(None).map_err(|e| format!("xfer: {e}"))?;
        for (name, meta) in listing.entries {
            // The marker and anything that is not a working file stay; a working file that
            // cannot go now goes at the next start.
            if let Ok(Some(left)) = root.reopen_scratch(&name, meta.ident) {
                drop(root.drop_scratch(left));
            }
        }
        Ok(Self { root })
    }

    pub(crate) fn scratch(&self) -> Result<Scratch, RuntimeError> {
        self.root.scratch().map_err(fs)
    }

    /// Removes a working file; one that cannot go now goes at the next start.
    pub(crate) fn release(&self, scratch: Scratch) {
        drop(self.root.drop_scratch(scratch));
    }
}

/// Content on its way to the depot, sealed already, as `name` (`xfer_name` of this device).
pub(crate) struct Outgoing {
    pub(crate) id: OpId,
    name: ObjectName,
    cipher: Scratch,
    size: u64,
    digest: Digest,
    progress: Progress,
    /// The plaintext's size and SHA-256, for the operation or result that names it.
    pub(crate) blob: BlobRef,
}

impl Outgoing {
    /// Seals `size` bytes of `plain` for operation `id` under the fleet key of `epoch`.
    pub(crate) fn seal(
        area: &Area,
        plain: &mut impl Read,
        size: u64,
        keyring: &impl Keyring,
        epoch: u64,
        id: OpId,
        name: ObjectName,
    ) -> Result<Self, RuntimeError> {
        let mut cipher = area.scratch()?;
        let sealed = seal_xfer(plain, cipher.file(), keyring, epoch, id, size).and_then(|blob| {
            let file = cipher.file();
            file.flush().map_err(|_| BrowseError::Malformed)?;
            let length = file
                .seek(SeekFrom::End(0))
                .map_err(|_| BrowseError::Malformed)?;
            file.seek(SeekFrom::Start(0))
                .map_err(|_| BrowseError::Malformed)?;
            Ok((blob, length))
        });
        let (blob, length) = match sealed {
            Ok(sealed) => sealed,
            Err(e) => {
                area.release(cipher);
                return Err(e.into());
            }
        };
        let digest = match digest_of(cipher.file()) {
            Ok(digest) => digest,
            Err(e) => {
                area.release(cipher);
                return Err(e.into());
            }
        };
        Ok(Self {
            id,
            name,
            cipher,
            size: length,
            digest,
            progress: Progress::default(),
            blob,
        })
    }

    /// Moves the upload on until `deadline`; true once the depot holds all of it.
    pub(crate) async fn step<C: Channel>(
        &mut self,
        channel: &C,
        clock: &dyn Clock,
        deadline: MonoTime,
    ) -> Result<bool, RuntimeError> {
        let upload = Upload {
            name: &self.name,
            source: self.cipher.file(),
            size: self.size,
            digest: self.digest,
        };
        let sent = send_blob_until(channel, clock, upload, &mut self.progress, Some(deadline))
            .await?
            .is_some();
        Ok(sent)
    }

    pub(crate) fn name(&self) -> &ObjectName {
        &self.name
    }

    /// The ciphertext it holds in the working area.
    pub(crate) fn bytes(&self) -> u64 {
        self.size
    }

    pub(crate) fn digest(&self) -> Digest {
        self.digest
    }

    /// Gives its working file back to the area.
    pub(crate) fn finish(self, area: &Area) {
        area.release(self.cipher);
    }
}

/// Content on its way from the depot (`name`), into a working file.
pub(crate) struct Incoming {
    pub(crate) id: OpId,
    name: ObjectName,
    cipher: Scratch,
    size: u64,
    sizer: ChunkSizer,
    pub(crate) blob: BlobRef,
    /// Bytes fetched so far, for the UI.
    pub(crate) done: u64,
}

impl Incoming {
    pub(crate) fn new(
        area: &Area,
        id: OpId,
        name: ObjectName,
        blob: BlobRef,
    ) -> Result<Self, RuntimeError> {
        Ok(Self {
            id,
            name,
            cipher: area.scratch()?,
            size: ciphertext_size(blob.size),
            sizer: ChunkSizer::default(),
            blob,
            done: 0,
        })
    }

    /// The ciphertext size: what the whole download takes.
    pub(crate) fn total(&self) -> u64 {
        self.size
    }

    /// Moves the download on until `deadline`; true once all of it is here and matches the
    /// depot's digest.
    pub(crate) async fn step<C: Channel>(
        &mut self,
        channel: &C,
        clock: &dyn Clock,
        deadline: MonoTime,
    ) -> Result<bool, RuntimeError> {
        let file = self.cipher.file();
        let fetched = fetch_blob_until(
            channel,
            clock,
            &self.name,
            file,
            self.size,
            &mut self.sizer,
            Some(deadline),
        )
        .await?;
        self.done = file.seek(SeekFrom::End(0)).map_err(local)?;
        Ok(fetched.is_some())
    }

    /// The whole content decrypted into a new working file, read from its start; fails unless
    /// it is exactly what the signed operation or result names. The ciphertext goes either way.
    pub(crate) fn open(
        mut self,
        area: &Area,
        keyring: &impl Keyring,
    ) -> Result<Scratch, RuntimeError> {
        let mut plain = match area.scratch() {
            Ok(plain) => plain,
            Err(e) => {
                area.release(self.cipher);
                return Err(e);
            }
        };
        let opened = self
            .cipher
            .file()
            .seek(SeekFrom::Start(0))
            .map_err(local)
            .and_then(|_| {
                open_xfer(
                    self.cipher.file(),
                    plain.file(),
                    keyring,
                    self.id,
                    self.blob,
                )
                .map_err(RuntimeError::from)
            })
            .and_then(|()| {
                let file = plain.file();
                file.flush().map_err(local)?;
                file.seek(SeekFrom::Start(0)).map_err(local)
            });
        area.release(self.cipher);
        match opened {
            Ok(_) => Ok(plain),
            Err(e) => {
                area.release(plain);
                Err(e)
            }
        }
    }

    /// Gives its working file back to the area.
    pub(crate) fn finish(self, area: &Area) {
        area.release(self.cipher);
    }
}
