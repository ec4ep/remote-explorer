use crate::{
    CryptoError, Domain, EpochKey, Identity, PublicIdentity, random,
    wire::{Reader, decode_domain, encode_domain},
};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use cpfs_core_types::DeviceId;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ObjectKind {
    Batch = 1,
    Segment = 2,
    Checkpoint = 3,
    ItemConfig = 4,
    Keywrap = 5,
    TrustList = 6,
    JoinRequest = 7,
    Vouch = 8,
    Snapshot = 9,
    DownloadRequest = 10,
    DownloadResponse = 11,
    Presence = 12,
    Invitation = 13,
    TrustHead = 14,
    HubTakeover = 15,
    /// A signed request of one device to another (ADR-010 §3).
    RemoteOp = 16,
    /// The answer of the device a `RemoteOp` was for.
    RemoteOpResult = 17,
}
impl ObjectKind {
    fn decode(code: u8) -> Result<Self, CryptoError> {
        Ok(match code {
            1 => Self::Batch,
            2 => Self::Segment,
            3 => Self::Checkpoint,
            4 => Self::ItemConfig,
            5 => Self::Keywrap,
            6 => Self::TrustList,
            7 => Self::JoinRequest,
            8 => Self::Vouch,
            9 => Self::Snapshot,
            10 => Self::DownloadRequest,
            11 => Self::DownloadResponse,
            12 => Self::Presence,
            13 => Self::Invitation,
            14 => Self::TrustHead,
            15 => Self::HubTakeover,
            16 => Self::RemoteOp,
            17 => Self::RemoteOpResult,
            _ => return Err(CryptoError::Malformed),
        })
    }
    pub const fn body_limit(self) -> usize {
        match self {
            Self::Snapshot | Self::Checkpoint | Self::RemoteOpResult => 8 * 1024 * 1024,
            _ => 1024 * 1024,
        }
    }
}
const HEADER_SIZE: usize = 147;
pub fn seal_object(
    identity: &Identity,
    key: &EpochKey,
    kind: ObjectKind,
    domain: &Domain,
    body: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if body.len() > kind.body_limit() {
        return Err(CryptoError::Limit);
    }
    let nonce = random::<24>()?;
    let mut header = vec![2, kind as u8];
    encode_domain(domain, &mut header);
    header.extend(identity.public().device_id().as_bytes());
    header.extend(*nonce);
    let mut prefix = b"CPF2".to_vec();
    prefix.push(kind as u8);
    prefix.extend((HEADER_SIZE as u32).to_be_bytes());
    prefix.extend(header);
    prefix.extend(((body.len() + 16) as u32).to_be_bytes());
    let aead = XChaCha20Poly1305::new(key.for_domain(domain)?.into());
    let encrypted = aead
        .encrypt(
            (&*nonce).into(),
            Payload {
                msg: body,
                aad: &prefix,
            },
        )
        .map_err(|_| CryptoError::Authentication)?;
    prefix.extend(encrypted);
    prefix.extend(identity.sign(&prefix));
    Ok(prefix)
}

/// Private constructor: opening cannot skip signature and caller authorization.
pub struct VerifiedEnvelope<'a> {
    domain: Domain,
    body: &'a [u8],
    prefix: &'a [u8],
    nonce: [u8; 24],
}
impl VerifiedEnvelope<'_> {
    pub fn domain(&self) -> &Domain {
        &self.domain
    }
    pub fn open(&self, key: &EpochKey) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        let aead = XChaCha20Poly1305::new(key.for_domain(&self.domain)?.into());
        aead.decrypt(
            (&self.nonce).into(),
            Payload {
                msg: self.body,
                aad: self.prefix,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| CryptoError::Authentication)
    }
}
/// What an envelope says about itself, unchecked: kind, author and domain. Only for choosing what
/// `verify_object` expects (epoch key, trust list); it checks every field again.
pub fn claimed_domain(bytes: &[u8]) -> Result<(ObjectKind, DeviceId, Domain), CryptoError> {
    let mut r = Reader { bytes, offset: 0 };
    if r.take(4)? != b"CPF2" {
        return Err(CryptoError::Malformed);
    }
    let kind = ObjectKind::decode(r.byte()?)?;
    if u32::from_be_bytes(r.array()?) as usize != HEADER_SIZE
        || r.byte()? != 2
        || ObjectKind::decode(r.byte()?)? != kind
    {
        return Err(CryptoError::Malformed);
    }
    let domain = decode_domain(&mut r)?;
    let author = DeviceId::from_bytes(r.array()?);
    Ok((kind, author, domain))
}
/// Authorizer must resolve the pinned active signer/current hub from the trust state.
/// It receives the signed domain, never untrusted Drive metadata.
pub fn verify_object<'a>(
    bytes: &'a [u8],
    expected_kind: ObjectKind,
    expected: &Domain,
    authorize: impl FnOnce(DeviceId, ObjectKind, &Domain) -> Result<PublicIdentity, CryptoError>,
) -> Result<VerifiedEnvelope<'a>, CryptoError> {
    if bytes.len() > expected_kind.body_limit() + HEADER_SIZE + 93 {
        return Err(CryptoError::Limit);
    }
    let mut r = Reader { bytes, offset: 0 };
    if r.take(4)? != b"CPF2" {
        return Err(CryptoError::Malformed);
    }
    let kind = ObjectKind::decode(r.byte()?)?;
    let header_len = u32::from_be_bytes(r.array()?) as usize;
    if header_len != HEADER_SIZE {
        return Err(CryptoError::Malformed);
    }
    let mut h = Reader {
        bytes: r.take(header_len)?,
        offset: 0,
    };
    if h.byte()? != 2 || ObjectKind::decode(h.byte()?)? != kind {
        return Err(CryptoError::Malformed);
    }
    let domain = decode_domain(&mut h)?;
    let author = DeviceId::from_bytes(h.array()?);
    let nonce = h.array()?;
    let body_len = u32::from_be_bytes(r.array()?) as usize;
    if body_len < 16 || body_len > kind.body_limit() + 16 {
        return Err(CryptoError::Limit);
    }
    let prefix = &bytes[..r.offset];
    let body = r.take(body_len)?;
    let signed = &bytes[..r.offset];
    let signature = r.array()?;
    if r.offset != bytes.len() {
        return Err(CryptoError::Malformed);
    }
    let public = authorize(author, kind, &domain)?;
    if public.device_id() != author {
        return Err(CryptoError::Domain);
    }
    public.verify(signed, &signature)?;
    if kind != expected_kind || &domain != expected {
        return Err(CryptoError::Domain);
    }
    Ok(VerifiedEnvelope {
        domain,
        body,
        prefix,
        nonce,
    })
}
