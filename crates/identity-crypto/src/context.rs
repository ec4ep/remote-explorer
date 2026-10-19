use crate::{CryptoError, random};
use cpfs_core_types::{DeviceId, SyncItemId};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Fleet,
    Item(SyncItemId),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Domain {
    pub root: DeviceId,
    pub scope: Scope,
    pub object: [u8; 16],
    pub epoch: u64,
    pub term: u64,
    pub trust_n: u64,
}
impl Domain {
    pub(crate) fn validate(&self) -> Result<(), CryptoError> {
        if self.epoch == 0
            || self.scope == Scope::Fleet && self.term != 0
            || [self.epoch, self.term, self.trust_n]
                .iter()
                .any(|n| *n >= 1 << 53)
        {
            Err(CryptoError::Domain)
        } else {
            Ok(())
        }
    }
}
/// Key bound to its trust root, namespace and epoch. No formatting or serialization.
pub struct EpochKey {
    root: DeviceId,
    scope: Scope,
    epoch: u64,
    bytes: Zeroizing<[u8; 32]>,
}
impl EpochKey {
    pub fn generate(root: DeviceId, scope: Scope, epoch: u64) -> Result<Self, CryptoError> {
        Self::from_bytes(root, scope, epoch, *random::<32>()?)
    }
    pub fn from_bytes(
        root: DeviceId,
        scope: Scope,
        epoch: u64,
        bytes: [u8; 32],
    ) -> Result<Self, CryptoError> {
        if epoch == 0 || epoch >= 1 << 53 {
            return Err(CryptoError::Domain);
        }
        Ok(Self {
            root,
            scope,
            epoch,
            bytes: Zeroizing::new(bytes),
        })
    }
    /// A second handle on the same key, for work done beside its owner (sealing on another
    /// thread, D62); the copy is zeroized when dropped like the first.
    pub fn duplicate(&self) -> Self {
        Self {
            root: self.root,
            scope: self.scope,
            epoch: self.epoch,
            bytes: Zeroizing::new(*self.bytes),
        }
    }
    pub(crate) fn for_domain(&self, domain: &Domain) -> Result<&[u8; 32], CryptoError> {
        domain.validate()?;
        if self.root != domain.root || self.scope != domain.scope || self.epoch != domain.epoch {
            Err(CryptoError::Domain)
        } else {
            Ok(&self.bytes)
        }
    }
}
