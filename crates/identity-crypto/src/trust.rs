use crate::{
    CryptoError, Domain, Identity, ObjectKind, PublicIdentity, Scope, TrustedBootstrap, digest,
    pairing::{kind_byte, read_kind, read_public, write_public},
    wire::Reader,
};
use cpfs_core_types::{Clock, DeviceId, DeviceKind, MonoTime, PeerWallTime, WallTime};
use std::time::Duration;
const MAX_MEMBERS: usize = 64;
const FRESH: Duration = Duration::from_secs(72 * 3600);
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemberStatus {
    Active,
    Revoked,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    pub public: PublicIdentity,
    pub kind: DeviceKind,
    pub status: MemberStatus,
}
fn shared_keys(members: &[Member]) -> bool {
    members.iter().enumerate().any(|(i, a)| {
        members[..i].iter().any(|b| {
            a.public.signing_key() == b.public.signing_key()
                || a.public.exchange_key() == b.public.exchange_key()
        })
    })
}
/// Signs the successor of `prior` and proves it with the same checks every peer runs, so the
/// root can never publish a list that wedges the fleet (rollback, reactivation, dropped
/// member). Use `TrustState::for_root` as `prior` for the first list.
pub fn sign_trust_list(
    root: &Identity,
    prior: &TrustState,
    members: &[Member],
) -> Result<Vec<u8>, CryptoError> {
    if prior.root != root.public() {
        return Err(CryptoError::Domain);
    }
    let n = prior.n.checked_add(1).ok_or(CryptoError::Limit)?;
    let bytes = encode_trust_list(root, n, prior.hash, members)?;
    prior.clone().apply(&bytes)?;
    Ok(bytes)
}
/// Unchecked signer for hostile-input tests only.
#[cfg(feature = "testing")]
pub fn sign_raw_trust_list(
    root: &Identity,
    n: u64,
    prev: [u8; 32],
    members: &[Member],
) -> Result<Vec<u8>, CryptoError> {
    encode_trust_list(root, n, prev, members)
}
fn encode_trust_list(
    root: &Identity,
    n: u64,
    prev: [u8; 32],
    members: &[Member],
) -> Result<Vec<u8>, CryptoError> {
    if n == 0 || n >= 1 << 53 || members.is_empty() || members.len() > MAX_MEMBERS {
        return Err(CryptoError::Limit);
    }
    let mut members = members.to_vec();
    members.sort_by_key(|m| *m.public.device_id().as_bytes());
    if shared_keys(&members) {
        return Err(CryptoError::Domain);
    }
    if !members.iter().any(|m| {
        m.public == root.public()
            && m.kind == DeviceKind::Ubuntu
            && m.status == MemberStatus::Active
    }) {
        return Err(CryptoError::Domain);
    }
    let mut bytes = b"CPT2".to_vec();
    bytes.extend(root.public().device_id().as_bytes());
    bytes.extend(n.to_be_bytes());
    bytes.extend(prev);
    bytes.extend((members.len() as u16).to_be_bytes());
    for member in members {
        write_public(&member.public, &mut bytes);
        bytes.push(kind_byte(member.kind));
        bytes.push(match member.status {
            MemberStatus::Active => 1,
            MemberStatus::Revoked => 2,
        });
    }
    bytes.extend(root.sign(&bytes));
    Ok(bytes)
}
pub fn sign_trust_head(
    root: &Identity,
    n: u64,
    k: u64,
    hash: [u8; 32],
    issued: WallTime,
) -> Result<Vec<u8>, CryptoError> {
    if n == 0 || k == 0 || n >= 1 << 53 || k >= 1 << 53 {
        return Err(CryptoError::Limit);
    }
    let mut bytes = b"CPH2".to_vec();
    bytes.extend(root.public().device_id().as_bytes());
    bytes.extend(n.to_be_bytes());
    bytes.extend(k.to_be_bytes());
    bytes.extend(issued.unix_ms().to_be_bytes());
    bytes.extend(hash);
    bytes.extend(root.sign(&bytes));
    Ok(bytes)
}
#[derive(Clone)]
struct Head {
    n: u64,
    k: u64,
    hash: [u8; 32],
    issued: i64,
    /// `None` after a restore: monotonic time does not survive a restart.
    receipt: Option<MonoTime>,
    bytes: Vec<u8>,
}
/// Highest trust values this device has accepted. Persist it atomically with the signed list
/// and head; `restore` refuses anything below it (ADR-004 §6, ADR-005).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TrustFloor {
    pub n: u64,
    pub hash: [u8; 32],
    pub k: u64,
}
#[derive(Clone)]
pub struct TrustState {
    root: PublicIdentity,
    n: u64,
    hash: [u8; 32],
    members: Vec<Member>,
    list: Vec<u8>,
    head: Option<Head>,
    max_k: u64,
}
impl TrustState {
    pub fn for_root(root: &Identity) -> Self {
        Self::pinned(root.public())
    }
    pub fn from_bootstrap(bootstrap: &TrustedBootstrap) -> Self {
        Self::pinned(bootstrap.root().clone())
    }
    /// Pinned to a root known only by its public identity (the depot, ADR-009 §2): it holds no
    /// member until a list signed by that root is applied.
    pub fn for_public_root(root: PublicIdentity) -> Self {
        Self::pinned(root)
    }
    fn pinned(root: PublicIdentity) -> Self {
        Self {
            root,
            n: 0,
            hash: [0; 32],
            members: Vec::new(),
            list: Vec::new(),
            head: None,
            max_k: 0,
        }
    }
    pub fn root_id(&self) -> DeviceId {
        self.root.device_id()
    }
    pub fn version(&self) -> u64 {
        self.n
    }
    pub fn hash(&self) -> [u8; 32] {
        self.hash
    }
    pub fn max_head_counter(&self) -> u64 {
        self.max_k
    }
    pub fn floor(&self) -> TrustFloor {
        TrustFloor {
            n: self.n,
            hash: self.hash,
            k: self.max_k,
        }
    }
    pub fn signed_list(&self) -> &[u8] {
        &self.list
    }
    pub fn signed_head(&self) -> Option<&[u8]> {
        self.head.as_ref().map(|h| h.bytes.as_slice())
    }
    pub fn members(&self) -> &[Member] {
        &self.members
    }
    /// Rebuilds the state from this device's own persisted list, head and floor; bytes served
    /// by Drive are applied afterwards with `apply`/`accept_head`, never passed here. The state
    /// authorizes nothing until a head is fresh again: re-accepting the persisted head works
    /// only while its `issued_at` is within 72 h.
    pub fn restore(
        pinned_root: &PublicIdentity,
        list: &[u8],
        head: Option<&[u8]>,
        floor: TrustFloor,
    ) -> Result<Self, CryptoError> {
        let mut state = Self::pinned(pinned_root.clone());
        state.apply(list)?;
        if state.n < floor.n {
            return Err(CryptoError::Replay);
        }
        if state.n != floor.n || state.hash != floor.hash {
            return Err(CryptoError::Domain);
        }
        state.max_k = floor.k;
        if let Some(bytes) = head {
            let head = state.parse_head(bytes)?;
            if head.k < floor.k {
                return Err(CryptoError::Replay);
            }
            if head.k != floor.k || head.n != state.n || head.hash != state.hash {
                return Err(CryptoError::Domain);
            }
            state.head = Some(head);
        }
        Ok(state)
    }
    pub fn apply(&mut self, bytes: &[u8]) -> Result<bool, CryptoError> {
        if bytes.len() < 208 || bytes.len() > 78 + 66 * MAX_MEMBERS + 64 {
            return Err(CryptoError::Limit);
        }
        let signed_len = bytes.len() - 64;
        self.root.verify(
            &bytes[..signed_len],
            &bytes[signed_len..]
                .try_into()
                .map_err(|_| CryptoError::Malformed)?,
        )?;
        let mut r = Reader {
            bytes: &bytes[..signed_len],
            offset: 0,
        };
        if r.take(4)? != b"CPT2" {
            return Err(CryptoError::Malformed);
        }
        if DeviceId::from_bytes(r.array()?) != self.root.device_id() {
            return Err(CryptoError::Domain);
        }
        let n = r.u64()?;
        let prev = r.array::<32>()?;
        let count = u16::from_be_bytes(r.array()?) as usize;
        if n == 0
            || n >= 1 << 53
            || count == 0
            || count > MAX_MEMBERS
            || signed_len != 78 + 66 * count
        {
            return Err(CryptoError::Malformed);
        }
        let hash = digest(&bytes[..signed_len]);
        if n == self.n && hash == self.hash {
            return Ok(false);
        }
        if n <= self.n {
            return Err(CryptoError::Replay);
        }
        if self.n != 0 && (n != self.n + 1 || prev != self.hash) {
            return Err(CryptoError::Stale);
        }
        let mut members = Vec::with_capacity(count);
        for _ in 0..count {
            let public = read_public(&mut r)?;
            let kind = read_kind(r.byte()?)?;
            let status = match r.byte()? {
                1 => MemberStatus::Active,
                2 => MemberStatus::Revoked,
                _ => return Err(CryptoError::Malformed),
            };
            members.push(Member {
                public,
                kind,
                status,
            });
        }
        if members
            .windows(2)
            .any(|m| m[0].public.device_id().as_bytes() >= m[1].public.device_id().as_bytes())
            || shared_keys(&members)
        {
            return Err(CryptoError::Malformed);
        }
        if !members.iter().any(|m| {
            m.public == self.root
                && m.kind == DeviceKind::Ubuntu
                && m.status == MemberStatus::Active
        }) {
            return Err(CryptoError::Domain);
        }
        for old in &self.members {
            let next = members
                .iter()
                .find(|m| m.public.device_id() == old.public.device_id());
            if next.is_none_or(|m| {
                m.public != old.public
                    || m.kind != old.kind
                    || old.status == MemberStatus::Revoked && m.status != MemberStatus::Revoked
            }) {
                return Err(CryptoError::Replay);
            }
        }
        self.n = n;
        self.hash = hash;
        self.members = members;
        self.list = bytes.to_vec();
        Ok(true)
    }
    fn issued_fresh(issued: i64, now: WallTime) -> bool {
        match PeerWallTime::new(issued).approx_age(now) {
            Some(age) => age <= FRESH,
            None => i128::from(issued) - i128::from(now.unix_ms()) <= 300000,
        }
    }
    fn parse_head(&self, bytes: &[u8]) -> Result<Head, CryptoError> {
        if bytes.len() != 156 {
            return Err(CryptoError::Malformed);
        }
        self.root.verify(
            &bytes[..92],
            &bytes[92..].try_into().map_err(|_| CryptoError::Malformed)?,
        )?;
        let mut r = Reader { bytes, offset: 0 };
        if r.take(4)? != b"CPH2" {
            return Err(CryptoError::Malformed);
        }
        if DeviceId::from_bytes(r.array()?) != self.root.device_id() {
            return Err(CryptoError::Domain);
        }
        let n = r.u64()?;
        let k = r.u64()?;
        let issued = i64::from_be_bytes(r.array()?);
        let hash = r.array()?;
        if n == 0 || k == 0 || n >= 1 << 53 || k >= 1 << 53 {
            return Err(CryptoError::Malformed);
        }
        Ok(Head {
            n,
            k,
            hash,
            issued,
            receipt: None,
            bytes: bytes.to_vec(),
        })
    }
    pub fn accept_head(&mut self, bytes: &[u8], clock: &impl Clock) -> Result<(), CryptoError> {
        let mut head = self.parse_head(bytes)?;
        let now = clock.wall().map_err(|_| CryptoError::Stale)?;
        if let Some(current) = self.head.as_mut().filter(|h| h.bytes == bytes) {
            if current.receipt.is_none() {
                if !Self::issued_fresh(current.issued, now) {
                    return Err(CryptoError::Stale);
                }
                current.receipt = Some(clock.mono());
            }
            return self.ensure_fresh(clock);
        }
        if head.n < self.n || head.k <= self.max_k {
            return Err(CryptoError::Replay);
        }
        if !Self::issued_fresh(head.issued, now) {
            return Err(CryptoError::Stale);
        }
        if head.n == self.n && head.hash != self.hash {
            return Err(CryptoError::Domain);
        }
        head.receipt = Some(clock.mono());
        self.max_k = head.k;
        self.head = Some(head);
        Ok(())
    }
    pub fn ensure_fresh(&self, clock: &impl Clock) -> Result<(), CryptoError> {
        let head = self.head.as_ref().ok_or(CryptoError::Stale)?;
        if head.n != self.n
            || head.hash != self.hash
            || !Self::issued_fresh(head.issued, clock.wall().map_err(|_| CryptoError::Stale)?)
            || head
                .receipt
                .and_then(|receipt| clock.mono().since(receipt))
                .is_none_or(|d| d > FRESH)
        {
            Err(CryptoError::Stale)
        } else {
            Ok(())
        }
    }
    /// Joining device, after its first list: the inviter is still active and this device was
    /// admitted with exactly its own keys (ADR-005 §3 step 3).
    pub fn confirm_admitted(
        &self,
        bootstrap: &TrustedBootstrap,
        me: &PublicIdentity,
        clock: &impl Clock,
    ) -> Result<(), CryptoError> {
        if bootstrap.root() != &self.root {
            return Err(CryptoError::Domain);
        }
        self.active(bootstrap.inviter().device_id(), clock)?;
        if &self.active(me.device_id(), clock)? != me {
            return Err(CryptoError::Domain);
        }
        Ok(())
    }
    /// Any record of this device, active or revoked.
    pub fn known(&self, device: DeviceId) -> bool {
        self.members.iter().any(|m| m.public.device_id() == device)
    }
    fn lookup(&self, author: DeviceId) -> Result<&Member, CryptoError> {
        self.members
            .iter()
            .find(|m| m.public.device_id() == author && m.status == MemberStatus::Active)
            .ok_or(CryptoError::Domain)
    }
    pub fn active(
        &self,
        author: DeviceId,
        clock: &impl Clock,
    ) -> Result<PublicIdentity, CryptoError> {
        self.ensure_fresh(clock)?;
        Ok(self.lookup(author)?.public.clone())
    }
    pub fn resolve_key_issuer(
        &self,
        domain: &Domain,
        current_hub: Option<DeviceId>,
        clock: &impl Clock,
    ) -> Result<PublicIdentity, CryptoError> {
        self.ensure_fresh(clock)?;
        domain.validate()?;
        if domain.root != self.root.device_id() || domain.trust_n > self.n {
            return Err(CryptoError::Domain);
        }
        let id = match domain.scope {
            Scope::Fleet => self.root.device_id(),
            Scope::Item(_) => current_hub.ok_or(CryptoError::Domain)?,
        };
        let member = self.lookup(id)?;
        if member.kind != DeviceKind::Ubuntu {
            return Err(CryptoError::Domain);
        }
        Ok(member.public.clone())
    }
    /// Policy inputs come exclusively from an authenticated item config. No IO/side effects
    /// occur while resolving the unverified header author; verify_object verifies next.
    pub fn authorize(
        &self,
        author: DeviceId,
        kind: ObjectKind,
        domain: &Domain,
        current_hub: Option<DeviceId>,
        item_members: &[DeviceId],
        clock: &impl Clock,
    ) -> Result<PublicIdentity, CryptoError> {
        self.ensure_fresh(clock)?;
        domain.validate()?;
        if domain.root != self.root.device_id() || domain.trust_n > self.n {
            return Err(CryptoError::Domain);
        }
        let member = self.lookup(author)?;
        match domain.scope {
            Scope::Fleet => {
                if matches!(
                    kind,
                    ObjectKind::Batch
                        | ObjectKind::Segment
                        | ObjectKind::Checkpoint
                        | ObjectKind::ItemConfig
                        | ObjectKind::Invitation
                        | ObjectKind::JoinRequest
                ) {
                    return Err(CryptoError::Domain);
                }
                if matches!(
                    kind,
                    ObjectKind::TrustList
                        | ObjectKind::TrustHead
                        | ObjectKind::HubTakeover
                        | ObjectKind::Keywrap
                ) && author != self.root.device_id()
                {
                    return Err(CryptoError::Domain);
                }
            }
            Scope::Item(_) => {
                if !item_members.contains(&author)
                    || !matches!(
                        kind,
                        ObjectKind::Batch
                            | ObjectKind::Segment
                            | ObjectKind::Checkpoint
                            | ObjectKind::ItemConfig
                            | ObjectKind::Keywrap
                            | ObjectKind::Presence
                    )
                {
                    return Err(CryptoError::Domain);
                }
                if matches!(
                    kind,
                    ObjectKind::Segment
                        | ObjectKind::Checkpoint
                        | ObjectKind::ItemConfig
                        | ObjectKind::Keywrap
                ) && self
                    .resolve_key_issuer(domain, current_hub, clock)?
                    .device_id()
                    != author
                {
                    return Err(CryptoError::Domain);
                }
            }
        }
        Ok(member.public.clone())
    }
}
