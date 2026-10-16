//! What this device knows about the fleet: the pinned root, the current trust list, the item
//! keys it holds, and the hub of each item and term.
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{EpochKey, MemberStatus, PublicIdentity, Scope, TrustState};
use cpfs_transfer::Keyring;
use std::collections::BTreeMap;

pub struct Fleet {
    root: PublicIdentity,
    trust: TrustState,
    keys: Vec<(Scope, u64, EpochKey)>,
    hubs: BTreeMap<([u8; 16], u64), DeviceId>,
}

impl Fleet {
    /// `trust` must be rooted at `root` (pinned at pairing).
    pub fn new(root: PublicIdentity, trust: TrustState) -> Self {
        Self {
            root,
            trust,
            keys: Vec::new(),
            hubs: BTreeMap::new(),
        }
    }

    pub fn trust(&self) -> &TrustState {
        &self.trust
    }

    pub fn trust_mut(&mut self) -> &mut TrustState {
        &mut self.trust
    }

    /// A key unwrapped for this device; a second key for the same scope and epoch replaces it.
    pub fn add_key(&mut self, scope: Scope, epoch: u64, key: EpochKey) {
        self.keys.retain(|(s, e, _)| (*s, *e) != (scope, epoch));
        self.keys.push((scope, epoch, key));
    }

    /// Forgets a key this device made but could not publish: nothing may use it.
    pub fn remove_key(&mut self, scope: Scope, epoch: u64) {
        self.keys.retain(|(s, e, _)| (*s, *e) != (scope, epoch));
    }

    /// The hub of `item` from term `term` on (from the authenticated item config).
    pub fn set_hub(&mut self, item: SyncItemId, term: u64, hub: DeviceId) {
        self.hubs.insert((*item.as_bytes(), term), hub);
    }
}

impl Keyring for Fleet {
    fn root(&self) -> DeviceId {
        self.root.device_id()
    }
    fn key(&self, scope: Scope, epoch: u64) -> Option<&EpochKey> {
        self.keys
            .iter()
            .find(|(s, e, _)| (*s, *e) == (scope, epoch))
            .map(|(_, _, k)| k)
    }
    fn trust_n(&self) -> u64 {
        self.trust.version()
    }
    fn member(&self, device: DeviceId) -> Option<PublicIdentity> {
        if device == self.root.device_id() {
            return Some(self.root.clone());
        }
        self.trust
            .members()
            .iter()
            .find(|m| m.public.device_id() == device && m.status == MemberStatus::Active)
            .map(|m| m.public.clone())
    }
    fn hub(&self, item: SyncItemId, term: u64) -> Option<PublicIdentity> {
        let hub = *self.hubs.get(&(*item.as_bytes(), term))?;
        self.member(hub)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_identity_crypto::Identity;

    #[test]
    fn a_key_that_could_not_be_published_is_forgotten() {
        let root = Identity::from_secrets([1; 32], [2; 32]);
        let mut fleet = Fleet::new(root.public(), TrustState::for_root(&root));
        let key =
            EpochKey::from_bytes(root.public().device_id(), Scope::Fleet, 1, [3; 32]).unwrap();
        fleet.add_key(Scope::Fleet, 1, key);
        assert!(fleet.key(Scope::Fleet, 1).is_some());
        fleet.remove_key(Scope::Fleet, 2);
        assert!(fleet.key(Scope::Fleet, 1).is_some());
        fleet.remove_key(Scope::Fleet, 1);
        assert!(fleet.key(Scope::Fleet, 1).is_none());
    }
}
