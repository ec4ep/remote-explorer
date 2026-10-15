use crate::{
    CryptoError, Domain, EpochKey, Identity, PublicIdentity, Scope, random,
    wire::{Reader, decode_domain, encode_domain},
};
use hpke::{Deserializable, Kem as KemTrait, OpModeR, OpModeS, Serializable};
use rand_chacha::{ChaCha20Rng, rand_core::SeedableRng};
use zeroize::Zeroizing;
type Kem = hpke::kem::X25519HkdfSha256;
type Aead = hpke::aead::ChaCha20Poly1305;
type Kdf = hpke::kdf::HkdfSha256;
const META: usize = 158;
const TOTAL: usize = META + 32 + 48 + 64;
fn purpose(scope: Scope) -> u8 {
    match scope {
        Scope::Fleet => 1,
        Scope::Item(_) => 2,
    }
}

/// Issuer must be pinned root (fleet) or active item hub (item) at the caller boundary.
pub fn wrap_key(
    issuer: &Identity,
    recipient: &PublicIdentity,
    key: &EpochKey,
    domain: &Domain,
) -> Result<Vec<u8>, CryptoError> {
    let public = issuer.public();
    if domain.scope == Scope::Fleet && public.device_id() != domain.root {
        return Err(CryptoError::Domain);
    }
    let mut metadata = b"CPW2".to_vec();
    metadata.push(purpose(domain.scope));
    encode_domain(domain, &mut metadata);
    metadata.extend(public.device_id().as_bytes());
    metadata.extend(recipient.device_id().as_bytes());
    let mut info = b"cpfs/v2/keywrap\0".to_vec();
    info.extend(&metadata);
    let pk = <Kem as KemTrait>::PublicKey::from_bytes(recipient.exchange_key())
        .map_err(|_| CryptoError::Key)?;
    let seed = random::<32>()?;
    let mut rng = ChaCha20Rng::from_seed(*seed);
    let (enc, ciphertext) = hpke::single_shot_seal_with_rng::<Aead, Kdf, Kem>(
        &OpModeS::Base,
        &pk,
        &info,
        key.for_domain(domain)?,
        &metadata,
        &mut rng,
    )
    .map_err(|_| CryptoError::Authentication)?;
    metadata.extend(enc.to_bytes());
    metadata.extend(ciphertext);
    metadata.extend(issuer.sign(&metadata));
    Ok(metadata)
}
pub fn unwrap_key(
    bytes: &[u8],
    recipient: &Identity,
    issuer: &PublicIdentity,
    expected: &Domain,
) -> Result<EpochKey, CryptoError> {
    if bytes.len() != TOTAL {
        return Err(CryptoError::Malformed);
    }
    issuer.verify(
        &bytes[..TOTAL - 64],
        &bytes[TOTAL - 64..]
            .try_into()
            .map_err(|_| CryptoError::Malformed)?,
    )?;
    let mut r = Reader { bytes, offset: 0 };
    if r.take(4)? != b"CPW2" {
        return Err(CryptoError::Malformed);
    }
    let key_purpose = r.byte()?;
    let domain = decode_domain(&mut r)?;
    let sender = cpfs_core_types::DeviceId::from_bytes(r.array()?);
    let target = cpfs_core_types::DeviceId::from_bytes(r.array()?);
    if &domain != expected
        || key_purpose != purpose(domain.scope)
        || sender != issuer.device_id()
        || target != recipient.public().device_id()
        || domain.scope == Scope::Fleet && sender != domain.root
    {
        return Err(CryptoError::Domain);
    }
    let enc =
        <Kem as KemTrait>::EncappedKey::from_bytes(r.take(32)?).map_err(|_| CryptoError::Key)?;
    let ct = r.take(48)?;
    let secret = recipient.export_secrets();
    let sk =
        <Kem as KemTrait>::PrivateKey::from_bytes(&secret[32..]).map_err(|_| CryptoError::Key)?;
    let mut info = b"cpfs/v2/keywrap\0".to_vec();
    info.extend(&bytes[..META]);
    let plain = hpke::single_shot_open::<Aead, Kdf, Kem>(
        &OpModeR::Base,
        &sk,
        &enc,
        &info,
        ct,
        &bytes[..META],
    )
    .map(Zeroizing::new)
    .map_err(|_| CryptoError::Authentication)?;
    let key = plain.as_slice().try_into().map_err(|_| CryptoError::Key)?;
    EpochKey::from_bytes(domain.root, domain.scope, domain.epoch, key)
}
