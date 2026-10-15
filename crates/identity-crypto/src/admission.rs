use crate::{
    CryptoError, Identity, PublicIdentity, TrustState, TrustedBootstrap, VerifiedJoin,
    pairing::{fresh, parse_join},
    wire::Reader,
};
use cpfs_core_types::{Clock, DeviceId, DeviceKind};

pub struct InviteSession {
    invitation: [u8; 16],
    root: DeviceId,
    inviter: DeviceId,
    created: i64,
    expires: i64,
    frozen: Option<([u8; 32], Vec<u8>)>,
}
impl InviteSession {
    pub fn new(bootstrap: &TrustedBootstrap) -> Self {
        Self {
            invitation: bootstrap.invitation,
            root: bootstrap.root.device_id(),
            inviter: bootstrap.inviter.device_id(),
            created: bootstrap.created,
            expires: bootstrap.expires,
            frozen: None,
        }
    }
    /// Persist the returned signed vouch before upload. Its hash/device lock survives restart.
    pub fn vouch(
        &mut self,
        inviter: &Identity,
        join: &VerifiedJoin,
        now: cpfs_core_types::WallTime,
    ) -> Result<Vec<u8>, CryptoError> {
        fresh(self.created, self.expires, now)?;
        if join.invitation != self.invitation
            || join.root != self.root
            || inviter.public().device_id() != self.inviter
        {
            return Err(CryptoError::Domain);
        }
        if let Some((hash, bytes)) = &self.frozen {
            return if hash == &join.hash {
                Ok(bytes.clone())
            } else {
                Err(CryptoError::Replay)
            };
        }
        let mut bytes = b"CPV2".to_vec();
        bytes.extend(self.invitation);
        bytes.extend(join.hash);
        bytes.extend(join.public.device_id().as_bytes());
        bytes.extend(self.root.as_bytes());
        bytes.extend(self.inviter.as_bytes());
        bytes.extend(self.created.to_be_bytes());
        bytes.extend(self.expires.to_be_bytes());
        bytes.extend(inviter.sign(&bytes));
        self.frozen = Some((join.hash, bytes.clone()));
        Ok(bytes)
    }
    pub fn restore(bootstrap: &TrustedBootstrap, vouch: &[u8]) -> Result<Self, CryptoError> {
        let (id, hash, _, root, by, created, expires) = parse_vouch(vouch, &bootstrap.inviter)?;
        if id != bootstrap.invitation
            || root != bootstrap.root.device_id()
            || by != bootstrap.inviter.device_id()
            || created != bootstrap.created
            || expires != bootstrap.expires
        {
            return Err(CryptoError::Domain);
        }
        let mut session = Self::new(bootstrap);
        session.frozen = Some((hash, vouch.to_vec()));
        Ok(session)
    }
}
pub struct Admission {
    invitation: [u8; 16],
    join_hash: [u8; 32],
    device: PublicIdentity,
    kind: DeviceKind,
    root: DeviceId,
    inviter: DeviceId,
}
impl Admission {
    pub fn invitation_id(&self) -> &[u8; 16] {
        &self.invitation
    }
    pub fn join_hash(&self) -> &[u8; 32] {
        &self.join_hash
    }
    pub fn device(&self) -> &PublicIdentity {
        &self.device
    }
    pub fn kind(&self) -> DeviceKind {
        self.kind
    }
    pub fn root(&self) -> DeviceId {
        self.root
    }
    pub fn inviter(&self) -> DeviceId {
        self.inviter
    }
}
type VouchParts = ([u8; 16], [u8; 32], DeviceId, DeviceId, DeviceId, i64, i64);
const VOUCH_LEN: usize = 228;
/// Offset of the inviter DeviceId: magic 4, invitation 16, join hash 32, device 32, root 32.
const VOUCH_BY: usize = 116;
fn parse_vouch(bytes: &[u8], inviter: &PublicIdentity) -> Result<VouchParts, CryptoError> {
    if bytes.len() != VOUCH_LEN {
        return Err(CryptoError::Malformed);
    }
    inviter.verify(
        &bytes[..164],
        &bytes[164..]
            .try_into()
            .map_err(|_| CryptoError::Malformed)?,
    )?;
    let mut r = Reader { bytes, offset: 0 };
    if r.take(4)? != b"CPV2" {
        return Err(CryptoError::Malformed);
    }
    let invitation = r.array()?;
    let hash = r.array()?;
    let device = DeviceId::from_bytes(r.array()?);
    let root = DeviceId::from_bytes(r.array()?);
    let by = DeviceId::from_bytes(r.array()?);
    let created = i64::from_be_bytes(r.array()?);
    let expires = i64::from_be_bytes(r.array()?);
    Ok((invitation, hash, device, root, by, created, expires))
}
/// Root side. The inviter is resolved from the root's fresh trust state, never supplied by
/// the caller. A device that was ever a member (active or revoked) cannot be admitted again,
/// and only the root is an Ubuntu device. The caller then consumes invitation_id/join_hash/
/// device in its durable index atomically with the trust mutation and outbox.
pub fn verify_admission(
    vouch: &[u8],
    join_bytes: &[u8],
    trust: &TrustState,
    clock: &impl Clock,
) -> Result<Admission, CryptoError> {
    let by: [u8; 32] = vouch
        .get(VOUCH_BY..VOUCH_BY + 32)
        .ok_or(CryptoError::Malformed)?
        .try_into()
        .map_err(|_| CryptoError::Malformed)?;
    let active_inviter = trust.active(DeviceId::from_bytes(by), clock)?;
    let (invitation, hash, device, root, by, created, expires) =
        parse_vouch(vouch, &active_inviter)?;
    fresh(
        created,
        expires,
        clock.wall().map_err(|_| CryptoError::Stale)?,
    )?;
    let join = parse_join(join_bytes)?;
    if root != trust.root_id()
        || join.root != root
        || by != active_inviter.device_id()
        || invitation != join.invitation
        || hash != join.hash
        || device != join.public.device_id()
        || join.kind == DeviceKind::Ubuntu
    {
        return Err(CryptoError::Domain);
    }
    if trust.known(device) {
        return Err(CryptoError::Replay);
    }
    Ok(Admission {
        invitation,
        join_hash: hash,
        device: join.public,
        kind: join.kind,
        root,
        inviter: by,
    })
}
