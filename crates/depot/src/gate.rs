//! Who may talk to the depot, and where they may write (ADR-009 §2, SPEC-channel CH4).
//! - Every request is signed by the pinned root or an active member of the current trust list,
//!   within the clock window, with a fresh nonce, under per-device and depot-wide budgets.
//! - A cheap check on the headers alone runs before any body byte is read (H6 review, H1).
//! - Each writer owns a namespace: `dev/<device>/…` for that device, `hub/…` and `trust/…` for
//!   the root; members post join tickets under `join/<invite>/ticket` (H6 review, M4).
use crate::store::Store;
use cpfs_channel::{
    ChannelError,
    proto::{Auth, CLOCK_WINDOW, Digest, ObjectName, Prefix, Signed},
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
/// Objects of one device, `dev/<DeviceId>/…`.
pub const DEVICE_PREFIX: &str = "dev/";
/// Objects of the hub (the trust root), `hub/…`.
pub const HUB_PREFIX: &str = "hub/";
/// A ticket is SHA-256 of the join token followed by the expiry, Unix ms big-endian.
pub const TICKET_LEN: usize = 40;
/// A ticket expires within this (H6 review, M2).
pub const MAX_TICKET_LIFETIME: Duration = Duration::from_secs(7 * 24 * 3600);
/// Outstanding tickets one member may hold.
pub const MAX_TICKETS_PER_MEMBER: u64 = 8;

/// Request budget: a steady rate and a burst, per device; the depot-wide budget is four times
/// that (SPEC-channel CH4).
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

/// Bucket keys that are not devices: the whole depot, and unauthenticated join attempts.
const ALL: DeviceId = DeviceId::from_bytes([0xff; 32]);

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

fn window_ms() -> u64 {
    u64::try_from(CLOCK_WINDOW.as_millis()).unwrap_or(u64::MAX)
}

/// What the request headers carry, checked before the body is read.
pub struct Claim {
    auth: Auth,
    key: PublicIdentity,
}

/// The request as signed: everything but the body digest, known before the body arrives.
pub struct Request<'a> {
    pub method: &'a str,
    pub target: &'a str,
    pub range: &'a str,
    pub sha256: &'a str,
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

    /// The depot name every signature binds, requests and replies.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Re-applies the stored trust lists in list order at start-up.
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

    /// The root, or an active member of the current trust list.
    pub fn is_active(&self, device: DeviceId) -> bool {
        self.key(device).is_some()
    }

    /// Members the current list marks revoked.
    pub fn revoked(&self) -> Vec<DeviceId> {
        lock(&self.trust)
            .members()
            .iter()
            .filter(|m| m.status == MemberStatus::Revoked)
            .map(|m| m.public.device_id())
            .collect()
    }

    /// From the headers alone: a well-formed claim, inside the clock window, by a known device.
    /// Outsiders are refused here, before the depot reads or hashes any body byte.
    pub fn claim(&self, header: Option<&str>, now_ms: i64) -> Result<Claim, ChannelError> {
        let auth = header
            .and_then(|h| Auth::parse(h).ok())
            .ok_or(ChannelError::Unauthorized)?;
        if now_ms.abs_diff(auth.ts_ms) > window_ms() {
            return Err(ChannelError::Unauthorized);
        }
        let key = self.key(auth.device).ok_or(ChannelError::Unauthorized)?;
        Ok(Claim { auth, key })
    }

    /// Completes a claim once the body digest is known: signature, budgets, then the nonce, so a
    /// request over budget or with a bad signature never costs a durable write.
    pub fn verify(
        &self,
        store: &Store,
        clock: &dyn Clock,
        claim: &Claim,
        request: &Request<'_>,
        body: &Digest,
    ) -> Result<DeviceId, ChannelError> {
        let Claim { auth, key } = claim;
        let message = Signed {
            host: &self.host,
            method: request.method,
            target: request.target,
            body,
            range: request.range,
            sha256: request.sha256,
            ts_ms: auth.ts_ms,
            nonce: &auth.nonce,
        }
        .bytes();
        key.verify(&message, &auth.sig)
            .map_err(|_| ChannelError::Unauthorized)?;
        let now = clock.mono();
        self.admit(auth.device, now, 1.0)?;
        self.admit(ALL, now, 4.0)?;
        if !store.remember_nonce(auth.device, &auth.nonce, auth.ts_ms, window_ms())? {
            return Err(ChannelError::Unauthorized);
        }
        Ok(auth.device)
    }

    /// Both steps at once (tests and the in-process path).
    pub fn authenticate(
        &self,
        store: &Store,
        clock: &dyn Clock,
        request: &Request<'_>,
        body: &Digest,
        header: Option<&str>,
    ) -> Result<DeviceId, ChannelError> {
        let now = clock.wall().map_err(|_| ChannelError::Server)?.unix_ms();
        let claim = self.claim(header, now)?;
        self.verify(store, clock, &claim, request, body)
    }

    /// Token bucket for `key`, `scale` times the configured budget.
    pub fn admit(&self, key: DeviceId, now: MonoTime, scale: f64) -> Result<(), ChannelError> {
        let (rate, burst) = (self.limits.per_second * scale, self.limits.burst * scale);
        let mut buckets = lock(&self.buckets);
        let bucket = buckets.entry(key).or_insert(Bucket {
            tokens: burst,
            at: now,
        });
        let elapsed = now.since(bucket.at).unwrap_or(Duration::ZERO);
        bucket.tokens = (bucket.tokens + elapsed.as_secs_f64() * rate).min(burst);
        bucket.at = now;
        if bucket.tokens < 1.0 {
            return Err(ChannelError::RateLimited);
        }
        bucket.tokens -= 1.0;
        Ok(())
    }

    /// Whether `device` may write `name` at all (creates and uploads).
    fn may_write(&self, device: DeviceId, name: &ObjectName) -> Result<(), ChannelError> {
        let text = name.as_str();
        let root = device == self.root.device_id();
        let allowed = if let Some(rest) = text.strip_prefix(DEVICE_PREFIX) {
            rest.split('/').next() == Some(device.to_string().as_str())
        } else {
            (root && (text.starts_with(HUB_PREFIX) || text.starts_with(TRUST_PREFIX)))
                || text.starts_with(JOIN_PREFIX)
        };
        if allowed {
            Ok(())
        } else {
            Err(ChannelError::Forbidden)
        }
    }

    /// Rules a create must pass before it reaches the store: the writer's namespace, the next
    /// valid trust list, the ticket shape and lifetime.
    pub fn check_create(
        &self,
        device: DeviceId,
        name: &ObjectName,
        bytes: &[u8],
        now_ms: i64,
    ) -> Result<(), ChannelError> {
        self.may_write(device, name)?;
        let text = name.as_str();
        if text.starts_with(TRUST_PREFIX) {
            let n = trust_number(name).ok_or(ChannelError::BadRequest)?;
            let mut next = lock(&self.trust).clone();
            if next.version().checked_add(1) != Some(n) {
                return Err(ChannelError::Conflict);
            }
            next.apply(bytes).map_err(|_| ChannelError::BadRequest)?;
        } else if text.starts_with(JOIN_PREFIX) {
            let parts: Vec<&str> = text.split('/').collect();
            let (_, expiry) = parse_ticket(bytes).ok_or(ChannelError::BadRequest)?;
            let longest = i64::try_from(MAX_TICKET_LIFETIME.as_millis()).unwrap_or(i64::MAX);
            if parts.len() != 3
                || parts[2] != "ticket"
                || expiry <= now_ms
                || expiry > now_ms.saturating_add(longest)
            {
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

    /// Upload sessions write only into the writer's own namespace, never `trust/` or `join/`.
    pub fn check_upload(&self, device: DeviceId, name: &ObjectName) -> Result<(), ChannelError> {
        let text = name.as_str();
        if text.starts_with(TRUST_PREFIX) || text.starts_with(JOIN_PREFIX) {
            return Err(ChannelError::Forbidden);
        }
        self.may_write(device, name)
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
