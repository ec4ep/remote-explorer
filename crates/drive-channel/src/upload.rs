//! Resumable upload of an already-encrypted temp file (ADR-004 §3 and §9, SPEC DC6).
//! Never re-encrypts: every retry reads the same ciphertext bytes from `ChunkSource`.
use crate::{
    DriveChannel, DriveError, NewObject, ObjectMeta, PublishOutcome, UPLOAD_GRANULARITY,
    UploadProgress, UploadSession,
    publish::{as_created, classify_digest},
};
use cpfs_core_types::Clock;
use std::{future::Future, io, time::Duration};

pub const MIN_CHUNK: u64 = 1024 * 1024;
pub const MAX_CHUNK: u64 = 16 * 1024 * 1024;
/// Chunks aim at this duration at the measured rate (ADR-004 §1).
const TARGET_CHUNK_SECS: f64 = 4.0;
const RATE_WEIGHT: f64 = 0.3;
/// Consecutive chunk replies that accept nothing before the upload is reported as failing.
const MAX_STALLS: u32 = 3;
/// Google's guidance: wait `2^n s + random ms`, at most 64 s.
/// Source: https://developers.google.com/workspace/drive/api/guides/limits
pub const MAX_BACKOFF: Duration = Duration::from_secs(64);

/// Pure backoff; `jitter_ms` (0..1000) comes from the caller's random source.
pub fn backoff(attempt: u32, jitter_ms: u16) -> Duration {
    let base = 1u64.checked_shl(attempt).unwrap_or(u64::MAX).min(64);
    let jitter = Duration::from_millis(u64::from(jitter_ms.min(999)));
    (Duration::from_secs(base) + jitter).min(MAX_BACKOFF)
}

/// Chunk size from an EWMA of measured throughput, a multiple of 256 KiB in 1..=16 MiB,
/// growing at most twofold per chunk.
#[derive(Clone, Debug)]
pub struct ChunkSizer {
    size: u64,
    rate: Option<f64>,
}

impl Default for ChunkSizer {
    fn default() -> Self {
        Self {
            size: MIN_CHUNK,
            rate: None,
        }
    }
}

impl ChunkSizer {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn observe(&mut self, bytes: u64, elapsed: Duration) {
        let limit = self.size.saturating_mul(2).min(MAX_CHUNK);
        if elapsed.is_zero() {
            self.size = limit;
            return;
        }
        let sample = bytes as f64 / elapsed.as_secs_f64();
        let rate = self
            .rate
            .map_or(sample, |rate| rate + RATE_WEIGHT * (sample - rate));
        self.rate = Some(rate);
        let target = (rate * TARGET_CHUNK_SECS) as u64;
        self.size = (target / UPLOAD_GRANULARITY * UPLOAD_GRANULARITY).clamp(MIN_CHUNK, limit);
    }
}

/// The local ciphertext file. Implemented by `transfer`; reads only.
pub trait ChunkSource: Send + Sync {
    /// Reads at `offset`; a short count only at end of file.
    fn read_at(
        &self,
        offset: u64,
        buf: &mut [u8],
    ) -> impl Future<Output = io::Result<usize>> + Send;
}

/// Persisted by the caller (index) after every change, so a restart resumes the session.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UploadState {
    pub session: Option<UploadSession>,
    pub received: u64,
}

/// What is uploaded: the object, and size and MD5 of its ciphertext.
pub struct UploadTarget<'a> {
    pub new: &'a NewObject,
    pub total: u64,
    pub md5: [u8; 16],
}

async fn read_exact(
    source: &impl ChunkSource,
    offset: u64,
    buf: &mut [u8],
) -> Result<(), DriveError> {
    let mut filled = 0;
    while filled < buf.len() {
        let at = offset + filled as u64;
        let n = source
            .read_at(at, &mut buf[filled..])
            .await
            .map_err(|_| DriveError::LocalIo)?;
        if n == 0 {
            return Err(DriveError::LocalIo);
        }
        filled += n;
    }
    Ok(())
}

pub struct Uploader<'a, D, S> {
    pub drive: &'a D,
    pub source: &'a S,
    pub clock: &'a dyn Clock,
    pub sizer: ChunkSizer,
}

impl<D: DriveChannel, S: ChunkSource> Uploader<'_, D, S> {
    /// Drives the upload to an outcome or returns the error for the caller's backoff; `state`
    /// is updated and passed to `persist` on every change. A session that expired is
    /// reopened once per call, from byte 0 of the same ciphertext (G8).
    pub async fn run(
        &mut self,
        target: &UploadTarget<'_>,
        state: &mut UploadState,
        mut persist: impl FnMut(&UploadState) + Send,
    ) -> Result<PublishOutcome, DriveError> {
        let mut reopened = false;
        loop {
            match self.attempt(target, state, &mut persist).await {
                Err(DriveError::UploadSessionExpired) if !reopened => {
                    reopened = true;
                    *state = UploadState::default();
                    persist(state);
                }
                Err(DriveError::UploadSessionExpired) => {
                    *state = UploadState::default();
                    persist(state);
                    return Err(DriveError::UploadSessionExpired);
                }
                other => return other,
            }
        }
    }

    fn finish(
        target: &UploadTarget<'_>,
        meta: ObjectMeta,
        state: &mut UploadState,
        persist: &mut (impl FnMut(&UploadState) + Send),
    ) -> Result<PublishOutcome, DriveError> {
        *state = UploadState::default();
        persist(state);
        classify_digest(meta, target.new, target.total, target.md5).map(as_created)
    }

    /// ADR-004 §9: look for the finished object before opening any session.
    async fn open(
        &self,
        target: &UploadTarget<'_>,
        state: &mut UploadState,
        persist: &mut (impl FnMut(&UploadState) + Send),
    ) -> Result<Result<UploadSession, PublishOutcome>, DriveError> {
        let new = target.new;
        let existing = match self.drive.get(&new.id).await {
            Err(DriveError::NotFound) => match self.drive.start_upload(new, target.total).await {
                Ok(session) => {
                    *state = UploadState {
                        session: Some(session.clone()),
                        received: 0,
                    };
                    persist(state);
                    return Ok(Ok(session));
                }
                Err(DriveError::AlreadyExists) => self.drive.get(&new.id).await,
                Err(other) => return Err(other),
            },
            found => found,
        };
        match existing {
            Ok(found) => Ok(Err(classify_digest(found, new, target.total, target.md5)?)),
            Err(DriveError::NotFound | DriveError::NoAccess) => Ok(Err(PublishOutcome::IdBurned)),
            Err(other) => Err(other),
        }
    }

    async fn attempt(
        &mut self,
        target: &UploadTarget<'_>,
        state: &mut UploadState,
        persist: &mut (impl FnMut(&UploadState) + Send),
    ) -> Result<PublishOutcome, DriveError> {
        let total = target.total;
        let session = match state.session.clone() {
            Some(session) => {
                // Resuming: the server's offset wins over what was persisted.
                match self.drive.upload_status(&session, total).await? {
                    UploadProgress::Complete(meta) => {
                        return Self::finish(target, meta, state, persist);
                    }
                    UploadProgress::Incomplete { received } => {
                        state.received = received;
                        persist(state);
                    }
                }
                session
            }
            None => match self.open(target, state, persist).await? {
                Ok(session) => session,
                Err(outcome) => return Ok(outcome),
            },
        };
        let mut stalls = 0;
        loop {
            let offset = state.received;
            let remaining = total.checked_sub(offset).ok_or(DriveError::Malformed)?;
            let len = self.sizer.size().min(remaining);
            let mut chunk = vec![0; usize::try_from(len).map_err(|_| DriveError::Limit)?];
            read_exact(self.source, offset, &mut chunk).await?;
            let started = self.clock.mono();
            let reply = self
                .drive
                .upload_chunk(&session, offset, &chunk, total)
                .await;
            match reply {
                Ok(UploadProgress::Complete(meta)) => {
                    return Self::finish(target, meta, state, persist);
                }
                Ok(UploadProgress::Incomplete { received }) => {
                    // Never accept an acknowledgement for bytes that were not sent.
                    if received < offset || received > offset + len {
                        return Err(DriveError::Malformed);
                    }
                    stalls = if received == offset { stalls + 1 } else { 0 };
                    if stalls >= MAX_STALLS {
                        return Err(DriveError::Server);
                    }
                    if let Some(elapsed) = self.clock.mono().since(started) {
                        self.sizer.observe(received - offset, elapsed);
                    }
                    state.received = received;
                    persist(state);
                }
                Err(DriveError::UploadSessionExpired) => {
                    return Err(DriveError::UploadSessionExpired);
                }
                Err(error) => {
                    // Ask once where the server stands, so the next call resends at most
                    // this chunk (V9), then hand the error to the caller's backoff.
                    return match self.drive.upload_status(&session, total).await {
                        Ok(UploadProgress::Complete(meta)) => {
                            Self::finish(target, meta, state, persist)
                        }
                        Ok(UploadProgress::Incomplete { received }) => {
                            state.received = received;
                            persist(state);
                            Err(error)
                        }
                        Err(DriveError::UploadSessionExpired) => {
                            *state = UploadState::default();
                            persist(state);
                            Err(error)
                        }
                        // Status unknown: the next call asks again before sending anything.
                        Err(_) => Err(error),
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_with_jitter_up_to_64_seconds() {
        assert_eq!(backoff(0, 0), Duration::from_secs(1));
        assert_eq!(backoff(3, 250), Duration::from_millis(8250));
        assert_eq!(backoff(5, 999), Duration::from_millis(32_999));
        assert_eq!(backoff(6, 999), MAX_BACKOFF);
        assert_eq!(backoff(64, 5000), MAX_BACKOFF);
        assert_eq!(backoff(u32::MAX, 0), MAX_BACKOFF);
    }

    #[test]
    fn chunks_follow_measured_rate_within_bounds() {
        let mut sizer = ChunkSizer::default();
        assert_eq!(sizer.size(), MIN_CHUNK);
        // 1 MiB in 0.1 s = 10 MiB/s, 4 s target = 40 MiB, but growth is at most 2x.
        sizer.observe(MIN_CHUNK, Duration::from_millis(100));
        assert_eq!(sizer.size(), 2 * MIN_CHUNK);
        for _ in 0..5 {
            sizer.observe(sizer.size(), Duration::from_millis(100));
        }
        assert_eq!(sizer.size(), MAX_CHUNK);
        // A slow link pulls the EWMA down, never below 1 MiB.
        for _ in 0..30 {
            sizer.observe(MIN_CHUNK, Duration::from_secs(20));
        }
        assert_eq!(sizer.size(), MIN_CHUNK);
        // ~1.5 MiB/s settles on 6 MiB, a multiple of 256 KiB.
        let mut sizer = ChunkSizer::default();
        for _ in 0..40 {
            sizer.observe(3 * MIN_CHUNK, Duration::from_secs(2));
        }
        assert_eq!(sizer.size(), 6 * MIN_CHUNK);
        assert_eq!(sizer.size() % UPLOAD_GRANULARITY, 0);
        sizer.observe(MIN_CHUNK, Duration::ZERO);
        assert_eq!(sizer.size(), 12 * MIN_CHUNK);
    }
}
