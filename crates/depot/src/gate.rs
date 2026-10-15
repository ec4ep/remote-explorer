//! Who may talk to the depot (ADR-009 §2, SPEC-channel CH4): every request is signed by a member
//! of the current trust list (or the pinned root), within the clock window, with a fresh nonce,
//! under a per-device rate limit. Trust lists are themselves objects of the depot, accepted only
//! from the root and only as the next valid list.
use crate::store::Store;
use cpfs_channel::{
    ChannelError,
    proto::{Auth, CLOCK_WINDOW, Digest, ObjectName, Prefix, signing_string},
};
use cpfs_core_types::{Clock, DeviceId, MonoTime};
use cpfs_identity_crypto::{MemberStatus, PublicIdentity, TrustState};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

/// Trust lists live under this prefix, `trust/tl-<n>`.
pub const TRUST_PREFIX: &str = "trust/";
/// Join tickets and requests, `join/<invite>/ticket` and `join/<invite>/request`.
pub const JOIN_PREFIX: &str = "join/";
/// A ticket is SHA-256 of the join token followed by the expiry, Unix ms big-endian.
pub const TICKET_LEN: usize = 40;

/// Request budget per device: a steady rate and a burst (SPEC-channel CH4).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub per_second: f64,
    pub burst: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_second: 50.0,
            burst: 100.0,
        }
    }
}

struct Bucket {
    tokens: f64,
    at: MonoTime,
}

pub struct Gate {
    host: String,
    root: PublicIdentity,
    trust: Mutex<TrustState>,
    limits: Limits,
    buckets: Mutex<HashMap<DeviceId, Bucket>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn window_ms() -> i64 {
    i64::try_from(CLOCK_WINDOW.as_millis()).unwrap_or(i64::MAX)
}

impl Gate {
    /// `host` is the depot name every signature binds (the public hostname, also used over
    /// loopback); `root` is pinned at install time.
    pub fn new(host: &str, root: PublicIdentity, limits: Limits) -> Self {
        Self {
            host: host.to_owned(),
            trust: Mutex::new(TrustState::for_public_root(root.clone())),
            root,
            limits,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn root(&self) -> DeviceId {
        self.root.device_id()
    }

    /// Re-applies the stored trust lists in order at start-up.
    pub fn load(&self, store: &Store) -> Result<(), ChannelError> {
        let prefix = Prefix::parse(TRUST_PREFIX)?;
        let mut lists = Vec::new();
        let mut after = None;
        loop {
            let page = store.list(&prefix, after.as_ref())?;
            let Some(last) = page.last() else { break };
            after = Some(last.name.clone());
            for entry in page {
                if let Some(n) = trust_number(&entry.name) {
                    lists.push((n, entry.name));
                }
            }
        }
        lists.sort();
        let mut trust = lock(&self.trust);
        for (_, name) in lists {
            let bytes = store.get(&name, None)?.bytes;
            trust.apply(&bytes).map_err(|_| ChannelError::Server)?;
        }
        Ok(())
    }

    fn key(&self, device: DeviceId) -> Option<PublicIdentity> {
        if device == self.root.device_id() {
            return Some(self.root.clone());
        }
        lock(&self.trust)
            .members()
            .iter()
            .find(|m| m.public.device_id() == device && m.status == MemberStatus::Active)
            .map(|m| m.public.clone())
    }

    /// The signed device, or `Unauthorized` for anything wrong: no reason is given, so the answer
    /// does not tell an outsider which devices exist.
    pub fn authenticate(
        &self,
        store: &Store,
        clock: &dyn Clock,
        method: &str,
        target: &str,
        body: &Digest,
        header: Option<&str>,
    ) -> Result<DeviceId, ChannelError> {
        let auth = header
            .and_then(|h| Auth::parse(h).ok())
            .ok_or(ChannelError::Unauthorized)?;
        let now = clock.wall().map_err(|_| ChannelError::Server)?.unix_ms();
        if now.abs_diff(auth.ts_ms) > CLOCK_WINDOW.as_millis() as u64 {
            return Err(ChannelError::Unauthorized);
        }
        let key = self.key(auth.device).ok_or(ChannelError::Unauthorized)?;
        let message = signing_string(&self.host, method, target, body, auth.ts_ms, &auth.nonce);
        key.verify(&message, &auth.sig)
            .map_err(|_| ChannelError::Unauthorized)?;
        // The nonce is recorded only for a valid signature, so outsiders cannot fill the table.
        let fresh = store.remember_nonce(
            auth.device,
            &auth.nonce,
            auth.ts_ms,
            now.saturating_sub(2 * window_ms()),
        )?;
        if !fresh {
            return Err(ChannelError::Unauthorized);
        }
        self.admit(auth.device, clock.mono())?;
        Ok(auth.device)
    }

    /// Token bucket per device; `RateLimited` when empty.
    pub fn admit(&self, device: DeviceId, now: MonoTime) -> Result<(), ChannelError> {
        let mut buckets = lock(&self.buckets);
        let bucket = buckets.entry(device).or_insert(Bucket {
            tokens: self.limits.burst,
            at: now,
        });
        let elapsed = now.since(bucket.at).unwrap_or(Duration::ZERO);
        bucket.tokens =
            (bucket.tokens + elapsed.as_secs_f64() * self.limits.per_second).min(self.limits.burst);
        bucket.at = now;
        if bucket.tokens < 1.0 {
            return Err(ChannelError::RateLimited);
        }
        bucket.tokens -= 1.0;
        Ok(())
    }

    /// Writes under `trust/` and `join/` follow their own rules before they reach the store.
    pub fn check_create(
        &self,
        device: DeviceId,
        name: &ObjectName,
        bytes: &[u8],
    ) -> Result<(), ChannelError> {
        let text = name.as_str();
        if text.starts_with(TRUST_PREFIX) {
            if device != self.root.device_id() {
                return Err(ChannelError::Forbidden);
            }
            let n = trust_number(name).ok_or(ChannelError::BadRequest)?;
            let mut next = lock(&self.trust).clone();
            if next.version().checked_add(1) != Some(n) {
                return Err(ChannelError::Conflict);
            }
            next.apply(bytes).map_err(|_| ChannelError::BadRequest)?;
        } else if text.starts_with(JOIN_PREFIX) {
            // Members publish tickets; requests arrive only through the join endpoint.
            let parts: Vec<&str> = text.split('/').collect();
            if parts.len() != 3 || parts[2] != "ticket" || bytes.len() != TICKET_LEN {
                return Err(ChannelError::BadRequest);
            }
        }
        Ok(())
    }

    /// After a trust list was stored, members follow it at once (a revoked device is out).
    pub fn accept_trust_list(&self, bytes: &[u8]) -> Result<(), ChannelError> {
        lock(&self.trust)
            .apply(bytes)
            .map(drop)
            .map_err(|_| ChannelError::Server)
    }

    /// Upload sessions never write under the guarded prefixes.
    pub fn check_upload(&self, name: &ObjectName) -> Result<(), ChannelError> {
        let text = name.as_str();
        if text.starts_with(TRUST_PREFIX) || text.starts_with(JOIN_PREFIX) {
            return Err(ChannelError::Forbidden);
        }
        Ok(())
    }
}

/// `trust/tl-<n>` with a canonical decimal `n ≥ 1`.
pub fn trust_number(name: &ObjectName) -> Option<u64> {
    let n = name.as_str().strip_prefix("trust/tl-")?;
    if n.starts_with('0') {
        return None;
    }
    cpfs_channel::proto::number(n).ok().filter(|n| *n > 0)
}

/// A join ticket: the digest of the token and its expiry.
pub fn parse_ticket(bytes: &[u8]) -> Option<(Digest, i64)> {
    let digest: [u8; 32] = bytes.get(..32)?.try_into().ok()?;
    let expiry: [u8; 8] = bytes.get(32..TICKET_LEN)?.try_into().ok()?;
    (bytes.len() == TICKET_LEN).then(|| (Digest::from_bytes(digest), i64::from_be_bytes(expiry)))
}
