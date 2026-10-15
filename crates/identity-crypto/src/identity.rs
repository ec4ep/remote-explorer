use crate::{CryptoError, digest, random};
use cpfs_core_types::DeviceId;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// Public keys are validated together, then domain-hashed into the full DeviceId.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicIdentity {
    signing: [u8; 32],
    exchange: [u8; 32],
    device: DeviceId,
}
impl PublicIdentity {
    pub fn new(signing: [u8; 32], exchange: [u8; 32]) -> Result<Self, CryptoError> {
        let key = VerifyingKey::from_bytes(&signing).map_err(|_| CryptoError::Key)?;
        if key.is_weak() || exchange == [0; 32] {
            return Err(CryptoError::Key);
        }
        let mut input = b"cpfs/v1/device".to_vec();
        input.extend(signing);
        input.extend(exchange);
        Ok(Self {
            signing,
            exchange,
            device: DeviceId::from_bytes(digest(&input)),
        })
    }
    pub fn device_id(&self) -> DeviceId {
        self.device
    }
    pub fn signing_key(&self) -> &[u8; 32] {
        &self.signing
    }
    pub fn exchange_key(&self) -> &[u8; 32] {
        &self.exchange
    }
    pub fn verify(&self, message: &[u8], signature: &[u8; 64]) -> Result<(), CryptoError> {
        VerifyingKey::from_bytes(&self.signing)
            .map_err(|_| CryptoError::Key)?
            .verify_strict(message, &Signature::from_bytes(signature))
            .map_err(|_| CryptoError::Signature)
    }
}

/// No Debug/Display/serde; secret-bearing library types zeroize on drop.
pub struct Identity {
    signing: SigningKey,
    exchange: StaticSecret,
}
impl Identity {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self::from_secrets(*random::<32>()?, *random::<32>()?))
    }
    pub fn from_secrets(signing: [u8; 32], exchange: [u8; 32]) -> Self {
        let signing = Zeroizing::new(signing);
        let exchange = Zeroizing::new(exchange);
        Self {
            signing: SigningKey::from_bytes(&signing),
            exchange: StaticSecret::from(*exchange),
        }
    }
    pub fn public(&self) -> PublicIdentity {
        let signing = self.signing.verifying_key().to_bytes();
        let exchange = PublicKey::from(&self.exchange).to_bytes();
        let mut input = b"cpfs/v1/device".to_vec();
        input.extend(signing);
        input.extend(exchange);
        PublicIdentity {
            signing,
            exchange,
            device: DeviceId::from_bytes(digest(&input)),
        }
    }
    pub fn sign(&self, bytes: &[u8]) -> [u8; 64] {
        self.signing.sign(bytes).to_bytes()
    }
    /// A second handle on the same keys (one per connection that signs); the copy passes only
    /// through zeroized buffers.
    pub fn duplicate(&self) -> Self {
        let secrets = self.export_secrets();
        Self::from_secret_bytes(&secrets)
    }
    /// The 64 bytes of `export_secrets` read back from `input` (exactly 64: anything shorter or
    /// longer is `Malformed`), through zeroized buffers only.
    pub fn read_secrets(input: &mut impl std::io::Read) -> Result<Self, CryptoError> {
        let mut bytes = Zeroizing::new([0; 64]);
        input
            .read_exact(&mut *bytes)
            .map_err(|_| CryptoError::Malformed)?;
        let mut extra = [0; 1];
        match input.read(&mut extra) {
            Ok(0) => Ok(Self::from_secret_bytes(&bytes)),
            _ => Err(CryptoError::Malformed),
        }
    }
    fn from_secret_bytes(bytes: &Zeroizing<[u8; 64]>) -> Self {
        let mut signing = Zeroizing::new([0; 32]);
        let mut exchange = Zeroizing::new([0; 32]);
        signing.copy_from_slice(&bytes[..32]);
        exchange.copy_from_slice(&bytes[32..]);
        Self {
            signing: SigningKey::from_bytes(&signing),
            exchange: StaticSecret::from(*exchange),
        }
    }
    /// Only for the encrypted platform credential store; never persist in index/config/logs.
    pub fn export_secrets(&self) -> Zeroizing<[u8; 64]> {
        let mut bytes = Zeroizing::new([0; 64]);
        bytes[..32].copy_from_slice(self.signing.as_bytes());
        bytes[32..].copy_from_slice(&self.exchange.to_bytes());
        bytes
    }
}
