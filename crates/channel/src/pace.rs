//! Pacing of transfers: retry backoff and chunk sizes from measured throughput (ADR-004 §1, §8).
use std::time::Duration;

/// Chunks other than the last are multiples of this: it bounds the number of chunk sizes, and the
/// depot accepts any multiple.
pub const CHUNK_GRANULARITY: u64 = 256 * 1024;
pub const MIN_CHUNK: u64 = 1024 * 1024;
pub const MAX_CHUNK: u64 = 16 * 1024 * 1024;
/// Chunks aim at this duration at the measured rate (ADR-004 §1).
const TARGET_CHUNK_SECS: f64 = 4.0;
const RATE_WEIGHT: f64 = 0.3;
/// Wait `2^n s + random ms`, at most 64 s.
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
        self.size = (target / CHUNK_GRANULARITY * CHUNK_GRANULARITY).clamp(MIN_CHUNK, limit);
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
        assert_eq!(sizer.size() % CHUNK_GRANULARITY, 0);
        sizer.observe(MIN_CHUNK, Duration::ZERO);
        assert_eq!(sizer.size(), 12 * MIN_CHUNK);
    }
}
