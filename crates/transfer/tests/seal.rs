#![cfg(test)]
//! Sealed batches and segments open only where they belong: under their own name, from their
//! author or the hub of their term, with a key and trust list the receiver holds.
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{EpochKey, Identity, PublicIdentity, Scope};
use cpfs_index::{Batch, BatchId, Event, ProposalId, Seq};
use cpfs_transfer::{
    Context, Keyring, Segment, SegmentPlace, TransferError, open_batch, open_segment, seal_batch,
    seal_segment,
};

const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

struct Ring {
    root: DeviceId,
    keys: Vec<(Scope, u64, EpochKey)>,
    trust_n: u64,
    members: Vec<PublicIdentity>,
    hub: (u64, PublicIdentity),
}

impl Keyring for Ring {
    fn root(&self) -> DeviceId {
        self.root
    }
    fn key(&self, scope: Scope, epoch: u64) -> Option<&EpochKey> {
        self.keys
            .iter()
            .find(|(s, e, _)| *s == scope && *e == epoch)
            .map(|(_, _, k)| k)
    }
    fn trust_n(&self) -> u64 {
        self.trust_n
    }
    fn member(&self, device: DeviceId) -> Option<PublicIdentity> {
        self.members
            .iter()
            .find(|m| m.device_id() == device)
            .cloned()
    }
    fn hub(&self, item: SyncItemId, term: u64) -> Option<PublicIdentity> {
        (item == ITEM && term == self.hub.0).then(|| self.hub.1.clone())
    }
}

struct Fleet {
    hub: Identity,
    member: Identity,
    outsider: Identity,
    ring: Ring,
    at: Context,
}

fn key(root: DeviceId, epoch: u64, byte: u8) -> EpochKey {
    EpochKey::from_bytes(root, Scope::Item(ITEM), epoch, [byte; 32]).unwrap()
}

fn fleet() -> Fleet {
    let hub = Identity::from_secrets([1; 32], [2; 32]);
    let member = Identity::from_secrets([3; 32], [4; 32]);
    let outsider = Identity::from_secrets([5; 32], [6; 32]);
    let root = hub.public().device_id();
    let ring = Ring {
        root,
        keys: vec![(Scope::Item(ITEM), 1, key(root, 1, 9))],
        trust_n: 3,
        members: vec![hub.public(), member.public()],
        hub: (2, hub.public()),
    };
    let at = Context {
        root,
        item: ITEM,
        epoch: 1,
        trust_n: 3,
    };
    Fleet {
        hub,
        member,
        outsider,
        ring,
        at,
    }
}

fn batch(device: DeviceId) -> Batch {
    Batch {
        id: BatchId::from_bytes([8; 16]),
        device,
        applied_seq: 41,
        proposals: vec![],
    }
}

fn verdicts(from: u64, count: u64) -> Vec<Event> {
    (from..from + count)
        .map(|n| Event::Verdict {
            seq: Seq::new(n).unwrap(),
            proposal: ProposalId::from_bytes([n as u8; 32]),
            of_seq: Seq::new(1).unwrap(),
        })
        .collect()
}

#[test]
fn a_batch_opens_only_under_its_own_name_from_its_author() {
    let f = fleet();
    let device = f.member.public().device_id();
    let sealed = seal_batch(&f.member, &key(f.at.root, 1, 9), &f.at, &batch(device)).unwrap();
    let id = BatchId::from_bytes([8; 16]);
    assert_eq!(
        open_batch(&sealed, &f.ring, ITEM, device, id),
        Ok(batch(device))
    );
    // Moved under another device, ID or item.
    let hub = f.hub.public().device_id();
    let other_id = BatchId::from_bytes([9; 16]);
    let other_item = SyncItemId::from_bytes([1; 16]);
    for (item, device, id) in [
        (ITEM, hub, id),
        (ITEM, device, other_id),
        (other_item, device, id),
    ] {
        assert_eq!(
            open_batch(&sealed, &f.ring, item, device, id),
            Err(TransferError::Mismatch)
        );
    }
    // A sender cannot seal a batch in another device's name.
    assert_eq!(
        seal_batch(&f.member, &key(f.at.root, 1, 9), &f.at, &batch(hub)),
        Err(TransferError::Mismatch)
    );
    // Not a member: refused by the trust list, even with the item key.
    let outsider = f.outsider.public().device_id();
    let sealed = seal_batch(&f.outsider, &key(f.at.root, 1, 9), &f.at, &batch(outsider)).unwrap();
    assert!(matches!(
        open_batch(&sealed, &f.ring, ITEM, outsider, id),
        Err(TransferError::Crypto(_))
    ));
}

#[test]
fn newer_trust_lists_and_unknown_epochs_wait() {
    let f = fleet();
    let device = f.member.public().device_id();
    let id = BatchId::from_bytes([8; 16]);
    let ahead = Context { trust_n: 4, ..f.at };
    let sealed = seal_batch(&f.member, &key(f.at.root, 1, 9), &ahead, &batch(device)).unwrap();
    assert_eq!(
        open_batch(&sealed, &f.ring, ITEM, device, id),
        Err(TransferError::TrustBehind)
    );
    let next = Context { epoch: 2, ..f.at };
    let sealed = seal_batch(&f.member, &key(f.at.root, 2, 9), &next, &batch(device)).unwrap();
    assert_eq!(
        open_batch(&sealed, &f.ring, ITEM, device, id),
        Err(TransferError::MissingKey)
    );
    // Same epoch number, different key bytes: authentication fails.
    let sealed = seal_batch(&f.member, &key(f.at.root, 1, 10), &f.at, &batch(device)).unwrap();
    assert!(matches!(
        open_batch(&sealed, &f.ring, ITEM, device, id),
        Err(TransferError::Crypto(_))
    ));
}

#[test]
fn segments_open_from_the_hub_of_their_term_and_chain() {
    let f = fleet();
    let k = key(f.at.root, 1, 9);
    let first = Segment {
        prev: [0; 32],
        events: verdicts(1, 3),
    };
    let (place, sealed, hash) = seal_segment(&f.hub, &k, &f.at, 2, &first).unwrap();
    assert_eq!(
        place,
        SegmentPlace {
            term: 2,
            from: 1,
            to: 3
        }
    );
    assert_eq!(
        open_segment(&sealed, &f.ring, ITEM, place),
        Ok((first, hash))
    );
    let second = Segment {
        prev: hash,
        events: verdicts(4, 2),
    };
    let (place2, sealed2, hash2) = seal_segment(&f.hub, &k, &f.at, 2, &second).unwrap();
    let (opened, _) = open_segment(&sealed2, &f.ring, ITEM, place2).unwrap();
    assert_eq!(opened.prev, hash);
    assert_ne!(hash, hash2);
    // Another place, term or item: refused.
    for wrong in [
        SegmentPlace { to: 4, ..place },
        SegmentPlace { from: 2, ..place },
        SegmentPlace { term: 3, ..place },
        place2,
    ] {
        assert_eq!(
            open_segment(&sealed, &f.ring, ITEM, wrong),
            Err(TransferError::Mismatch),
            "{wrong:?}"
        );
    }
    // A member that is not the hub of the term.
    let (place, sealed, _) = seal_segment(&f.member, &k, &f.at, 2, &second).unwrap();
    assert!(matches!(
        open_segment(&sealed, &f.ring, ITEM, place),
        Err(TransferError::Crypto(_))
    ));
    // An empty segment has no place.
    let empty = Segment {
        prev: [0; 32],
        events: vec![],
    };
    assert_eq!(
        seal_segment(&f.hub, &k, &f.at, 2, &empty),
        Err(TransferError::Mismatch)
    );
}
