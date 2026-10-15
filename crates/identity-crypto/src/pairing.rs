use crate::{CryptoError, Identity, PublicIdentity, digest, random, wire::Reader};
use cpfs_core_types::{DeviceKind, PeerWallTime, Redacted, SyncItemId, WallTime};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{fmt, time::Duration};
use zeroize::Zeroizing;

pub struct PairCode {
    pub(crate) invitation: [u8; 16],
    secret: Zeroizing<[u8; 16]>,
}
impl PairCode {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            invitation: *random::<16>()?,
            secret: random()?,
        })
    }
    pub fn parse(text: &str) -> Result<Self, CryptoError> {
        if text.len() != 52 || !text.is_ascii() {
            return Err(CryptoError::Malformed);
        }
        let invitation = *SyncItemId::parse(&text[..26])
            .map_err(|_| CryptoError::Malformed)?
            .as_bytes();
        let secret = Zeroizing::new(
            *SyncItemId::parse(&text[26..])
                .map_err(|_| CryptoError::Malformed)?
                .as_bytes(),
        );
        Ok(Self { invitation, secret })
    }
    pub fn expose_code(&self) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "{}{}",
            SyncItemId::from_bytes(self.invitation),
            SyncItemId::from_bytes(*self.secret)
        ))
    }
    pub(crate) fn mac(&self, label: &[u8], message: &[u8]) -> Result<Hmac<Sha256>, CryptoError> {
        let mut key = Zeroizing::new([0; 32]);
        Hkdf::<Sha256>::new(None, &*self.secret)
            .expand(label, &mut *key)
            .map_err(|_| CryptoError::Key)?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&*key).map_err(|_| CryptoError::Key)?;
        mac.update(message);
        Ok(mac)
    }
}
impl fmt::Debug for PairCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Redacted::new(&self.secret[..]).fmt(f)
    }
}
impl fmt::Display for PairCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

/// Trust anchor obtainable only through the authenticated out-of-band pair code.
pub struct TrustedBootstrap {
    pub(crate) invitation: [u8; 16],
    pub(crate) root: PublicIdentity,
    pub(crate) inviter: PublicIdentity,
    drive_root: String,
    pub(crate) created: i64,
    pub(crate) expires: i64,
}
impl TrustedBootstrap {
    pub fn root(&self) -> &PublicIdentity {
        &self.root
    }
    pub fn inviter(&self) -> &PublicIdentity {
        &self.inviter
    }
    pub fn drive_root(&self) -> &str {
        &self.drive_root
    }
    pub(crate) fn fresh(&self, now: WallTime) -> Result<(), CryptoError> {
        fresh(self.created, self.expires, now)
    }
}
pub(crate) fn fresh(created: i64, expires: i64, now: WallTime) -> Result<(), CryptoError> {
    let ttl = i128::from(expires) - i128::from(created);
    if !(1..=86400000).contains(&ttl) {
        return Err(CryptoError::Expired);
    }
    match PeerWallTime::new(created).approx_age(now) {
        Some(age) if age.as_millis() <= ttl as u128 => Ok(()),
        None if i128::from(created) - i128::from(now.unix_ms()) <= 300000 => Ok(()),
        _ => Err(CryptoError::Expired),
    }
}
pub(crate) fn write_public(public: &PublicIdentity, out: &mut Vec<u8>) {
    out.extend(public.signing_key());
    out.extend(public.exchange_key());
}
pub(crate) fn read_public(reader: &mut Reader<'_>) -> Result<PublicIdentity, CryptoError> {
    PublicIdentity::new(reader.array()?, reader.array()?)
}
pub(crate) fn kind_byte(kind: DeviceKind) -> u8 {
    match kind {
        DeviceKind::Ubuntu => 1,
        DeviceKind::Windows => 2,
        DeviceKind::Android => 3,
    }
}
pub(crate) fn read_kind(code: u8) -> Result<DeviceKind, CryptoError> {
    match code {
        1 => Ok(DeviceKind::Ubuntu),
        2 => Ok(DeviceKind::Windows),
        3 => Ok(DeviceKind::Android),
        _ => Err(CryptoError::Malformed),
    }
}
pub fn create_invitation(
    code: &PairCode,
    inviter: &Identity,
    root: &PublicIdentity,
    drive_root: &str,
    now: WallTime,
    ttl: Duration,
) -> Result<Vec<u8>, CryptoError> {
    let lifetime = ttl.as_millis();
    if lifetime == 0
        || lifetime > 86400000
        || drive_root.is_empty()
        || drive_root.len() > 256
        || !drive_root
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err(CryptoError::Limit);
    }
    let expires = now
        .unix_ms()
        .checked_add(lifetime as i64)
        .ok_or(CryptoError::Expired)?;
    let mut bytes = b"CPI2".to_vec();
    bytes.extend(code.invitation);
    write_public(&inviter.public(), &mut bytes);
    write_public(root, &mut bytes);
    bytes.extend(now.unix_ms().to_be_bytes());
    bytes.extend(expires.to_be_bytes());
    bytes.extend((drive_root.len() as u16).to_be_bytes());
    bytes.extend(drive_root.as_bytes());
    bytes.extend(inviter.sign(&bytes));
    let mac = code.mac(b"cpfs/v2/invite", &bytes)?.finalize().into_bytes();
    bytes.extend(mac);
    Ok(bytes)
}
pub fn verify_invitation(
    code: &PairCode,
    bytes: &[u8],
    now: WallTime,
) -> Result<TrustedBootstrap, CryptoError> {
    if bytes.len() < 263 || bytes.len() > 518 {
        return Err(CryptoError::Limit);
    }
    let signed = bytes
        .get(..bytes.len() - 32)
        .ok_or(CryptoError::Malformed)?;
    code.mac(b"cpfs/v2/invite", signed)?
        .verify_slice(&bytes[bytes.len() - 32..])
        .map_err(|_| CryptoError::Authentication)?;
    let mut r = Reader {
        bytes: signed,
        offset: 0,
    };
    if r.take(4)? != b"CPI2" || r.array::<16>()? != code.invitation {
        return Err(CryptoError::Domain);
    }
    let inviter = read_public(&mut r)?;
    let root = read_public(&mut r)?;
    let created = i64::from_be_bytes(r.array()?);
    let expires = i64::from_be_bytes(r.array()?);
    let len = u16::from_be_bytes(r.array()?) as usize;
    let drive_root = std::str::from_utf8(r.take(len)?)
        .map_err(|_| CryptoError::Malformed)?
        .to_owned();
    let payload = &signed[..r.offset];
    let signature = r.array()?;
    if r.offset != signed.len()
        || drive_root.is_empty()
        || drive_root.len() > 256
        || !drive_root
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err(CryptoError::Malformed);
    }
    inviter.verify(payload, &signature)?;
    fresh(created, expires, now)?;
    Ok(TrustedBootstrap {
        invitation: code.invitation,
        root,
        inviter,
        drive_root,
        created,
        expires,
    })
}

pub struct VerifiedJoin {
    pub(crate) invitation: [u8; 16],
    pub(crate) root: cpfs_core_types::DeviceId,
    pub(crate) public: PublicIdentity,
    pub(crate) kind: DeviceKind,
    pub(crate) hash: [u8; 32],
}
pub fn create_join(
    code: &PairCode,
    bootstrap: &TrustedBootstrap,
    identity: &Identity,
    kind: DeviceKind,
    now: WallTime,
) -> Result<Vec<u8>, CryptoError> {
    bootstrap.fresh(now)?;
    if code.invitation != bootstrap.invitation {
        return Err(CryptoError::Domain);
    }
    let mut bytes = b"CPJ2".to_vec();
    bytes.extend(code.invitation);
    bytes.extend(bootstrap.root.device_id().as_bytes());
    write_public(&identity.public(), &mut bytes);
    bytes.push(kind_byte(kind));
    bytes.extend(identity.sign(&bytes));
    let mac = code.mac(b"cpfs/v2/join", &bytes)?.finalize().into_bytes();
    bytes.extend(mac);
    Ok(bytes)
}
pub(crate) fn parse_join(bytes: &[u8]) -> Result<VerifiedJoin, CryptoError> {
    if bytes.len() != 213 {
        return Err(CryptoError::Malformed);
    }
    let mut r = Reader { bytes, offset: 0 };
    if r.take(4)? != b"CPJ2" {
        return Err(CryptoError::Malformed);
    }
    let invitation = r.array()?;
    let root = cpfs_core_types::DeviceId::from_bytes(r.array()?);
    let public = read_public(&mut r)?;
    let kind = read_kind(r.byte()?)?;
    let signed = &bytes[..r.offset];
    let signature = r.array()?;
    public.verify(signed, &signature)?;
    Ok(VerifiedJoin {
        invitation,
        root,
        public,
        kind,
        hash: digest(bytes),
    })
}
pub fn verify_join(
    code: &PairCode,
    bootstrap: &TrustedBootstrap,
    bytes: &[u8],
    now: WallTime,
) -> Result<VerifiedJoin, CryptoError> {
    bootstrap.fresh(now)?;
    if bytes.len() != 213 {
        return Err(CryptoError::Malformed);
    }
    code.mac(b"cpfs/v2/join", &bytes[..181])?
        .verify_slice(&bytes[181..])
        .map_err(|_| CryptoError::Authentication)?;
    let join = parse_join(bytes)?;
    if code.invitation != bootstrap.invitation
        || join.invitation != code.invitation
        || join.root != bootstrap.root.device_id()
    {
        return Err(CryptoError::Domain);
    }
    Ok(join)
}
