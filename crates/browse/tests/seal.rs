#![cfg(test)]
//! Operations, results and summaries open only where they belong: under their own name, from
//! their author, an active member, with a fleet key and trust list the receiver holds.
use cpfs_browse::{
    BlobRef, BrowseError, Listed, OpId, OpKind, OpResult, Outcome, Perms, Place, RemoteOp,
    ShareInfo, Summary, answered_prefix, op_name, op_prefix, open_op, open_result, open_summary,
    open_xfer, place, result_name, result_prefix, seal_op, seal_result, seal_summary, seal_xfer,
    sent_prefix, summary_name, summary_prefix, xfer_claim_len, xfer_name, xfer_prefix,
};
use cpfs_channel::proto::ObjectName;
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{CryptoError, EpochKey, Identity, PublicIdentity, Scope};
use cpfs_transfer::Keyring;

struct Ring {
    root: DeviceId,
    keys: Vec<(u64, EpochKey)>,
    trust_n: u64,
    members: Vec<PublicIdentity>,
}

impl Keyring for Ring {
    fn root(&self) -> DeviceId {
        self.root
    }
    fn key(&self, scope: Scope, epoch: u64) -> Option<&EpochKey> {
        self.keys
            .iter()
            .find(|(e, _)| scope == Scope::Fleet && *e == epoch)
            .map(|(_, k)| k)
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
    fn hub(&self, _: SyncItemId, _: u64) -> Option<PublicIdentity> {
        None
    }
}

struct Fleet {
    asker: Identity,
    target: Identity,
    outsider: Identity,
    ring: Ring,
}

fn fleet() -> Fleet {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let asker = Identity::from_secrets([3; 32], [4; 32]);
    let target = Identity::from_secrets([5; 32], [6; 32]);
    let outsider = Identity::from_secrets([7; 32], [8; 32]);
    let root_id = root.public().device_id();
    let ring = Ring {
        root: root_id,
        keys: vec![
            (
                1,
                EpochKey::from_bytes(root_id, Scope::Fleet, 1, [9; 32]).unwrap(),
            ),
            (
                2,
                EpochKey::from_bytes(root_id, Scope::Fleet, 2, [10; 32]).unwrap(),
            ),
        ],
        trust_n: 3,
        members: vec![root.public(), asker.public(), target.public()],
    };
    Fleet {
        asker,
        target,
        outsider,
        ring,
    }
}

fn op(f: &Fleet) -> RemoteOp {
    RemoteOp {
        id: OpId::from_bytes([42; 16]),
        from: f.asker.public().device_id(),
        to: f.target.public().device_id(),
        share: SyncItemId::from_bytes([3; 16]),
        issued_ms: 1_000,
        expires_ms: 61_000,
        kind: OpKind::List {
            dir: "Ảnh/2026".into(),
        },
    }
}

#[test]
fn an_operation_opens_only_where_it_was_sent() {
    let f = fleet();
    let op = op(&f);
    let bytes = seal_op(&f.asker, &f.ring, 2, &op).unwrap();
    assert_eq!(open_op(&bytes, &f.ring, op.from, op.to, op.id).unwrap(), op);
    // Another sender, recipient or ID in the name: the depot moved it.
    let outsider = f.outsider.public().device_id();
    assert_eq!(
        open_op(&bytes, &f.ring, op.to, op.to, op.id),
        Err(BrowseError::Mismatch)
    );
    assert_eq!(
        open_op(&bytes, &f.ring, op.from, outsider, op.id),
        Err(BrowseError::Mismatch)
    );
    assert_eq!(
        open_op(&bytes, &f.ring, op.from, op.to, OpId::from_bytes([1; 16])),
        Err(BrowseError::Mismatch)
    );
    // A result is not an operation, even with the same ID.
    assert_eq!(
        open_result(&bytes, &f.ring, op.from, op.to, op.id),
        Err(BrowseError::Mismatch)
    );
    // Nobody seals for another device.
    let mut forged = op.clone();
    forged.from = f.target.public().device_id();
    assert_eq!(
        seal_op(&f.asker, &f.ring, 2, &forged),
        Err(BrowseError::Mismatch)
    );
}

#[test]
fn only_active_members_with_known_keys_are_heard() {
    let mut f = fleet();
    let mut sent = op(&f);
    // A device that is not (or no longer) an active member: refused even with the key.
    sent.from = f.outsider.public().device_id();
    let bytes = seal_op(&f.outsider, &f.ring, 1, &sent).unwrap();
    assert_eq!(
        open_op(&bytes, &f.ring, sent.from, sent.to, sent.id),
        Err(BrowseError::Crypto(CryptoError::Domain))
    );

    let sent = op(&f);
    let bytes = seal_op(&f.asker, &f.ring, 2, &sent).unwrap();
    // The receiver's trust list is older than the sender's: it follows the lists first. A
    // claim far beyond any list there could be is refused outright.
    f.ring.trust_n = 2;
    assert_eq!(
        open_op(&bytes, &f.ring, sent.from, sent.to, sent.id),
        Err(BrowseError::TrustBehind)
    );
    let mut far = fleet();
    far.ring.trust_n = 100;
    let ahead = seal_op(&far.asker, &far.ring, 2, &sent).unwrap();
    assert_eq!(
        open_op(&ahead, &f.ring, sent.from, sent.to, sent.id),
        Err(BrowseError::Mismatch)
    );
    f.ring.trust_n = 3;
    // An epoch whose key the receiver does not hold yet.
    let newer = f.ring.keys.pop().unwrap();
    assert_eq!(
        open_op(&bytes, &f.ring, sent.from, sent.to, sent.id),
        Err(BrowseError::MissingKey)
    );
    assert_eq!(
        seal_op(&f.asker, &f.ring, 2, &sent),
        Err(BrowseError::MissingKey)
    );
    f.ring.keys.push(newer);
    // A key of the same epoch that is not the fleet's: the envelope does not open.
    let mut other = fleet();
    other.ring.keys = vec![(
        2,
        EpochKey::from_bytes(other.ring.root, Scope::Fleet, 2, [77; 32]).unwrap(),
    )];
    assert!(matches!(
        open_op(&bytes, &other.ring, sent.from, sent.to, sent.id),
        Err(BrowseError::Crypto(_))
    ));
}

#[test]
fn a_result_answers_one_operation_of_one_device() {
    let f = fleet();
    let sent = op(&f);
    let result = OpResult {
        id: sent.id,
        asker: sent.from,
        done_ms: 2_000,
        outcome: Outcome::Listed(Listed::default()),
    };
    let bytes = seal_result(&f.target, &f.ring, 1, &result).unwrap();
    assert_eq!(
        open_result(&bytes, &f.ring, sent.to, sent.from, sent.id).unwrap(),
        result
    );
    // Written by another device than the target, or for another asker.
    assert_eq!(
        open_result(&bytes, &f.ring, sent.from, sent.from, sent.id),
        Err(BrowseError::Mismatch)
    );
    assert_eq!(
        open_result(&bytes, &f.ring, sent.to, sent.to, sent.id),
        Err(BrowseError::Mismatch)
    );
    assert_eq!(
        open_op(&bytes, &f.ring, sent.to, sent.from, sent.id),
        Err(BrowseError::Mismatch)
    );
}

#[test]
fn a_summary_belongs_to_its_device_and_number() {
    let f = fleet();
    let summary = Summary {
        at_ms: 123,
        shares: vec![ShareInfo {
            id: SyncItemId::from_bytes([5; 16]),
            label: "Tài liệu".into(),
            perms: Perms {
                modify: true,
                attach: false,
            },
        }],
        items: vec![cpfs_browse::ItemInfo {
            id: SyncItemId::from_bytes([6; 16]),
            label: "Ảnh".into(),
        }],
        attached: vec![SyncItemId::from_bytes([6; 16])],
    };
    let me = f.target.public().device_id();
    let bytes = seal_summary(&f.target, &f.ring, 2, 7, &summary).unwrap();
    assert_eq!(open_summary(&bytes, &f.ring, me, 7).unwrap(), summary);
    assert_eq!(
        open_summary(&bytes, &f.ring, me, 8),
        Err(BrowseError::Mismatch)
    );
    assert_eq!(
        open_summary(&bytes, &f.ring, f.asker.public().device_id(), 7),
        Err(BrowseError::Mismatch)
    );
}

#[test]
fn names_say_who_wrote_what_for_whom() {
    let a = DeviceId::from_bytes([1; 32]);
    let b = DeviceId::from_bytes([2; 32]);
    let id = OpId::from_bytes([0xab; 16]);
    let sent = op_name(a, b, id).unwrap();
    assert!(sent.starts_with(&op_prefix(a, b).unwrap()));
    assert!(sent.starts_with(&sent_prefix(a).unwrap()));
    assert!(!sent.starts_with(&op_prefix(b, a).unwrap()));
    assert_eq!(place(&sent), Some(Place::Op { from: a, to: b, id }));
    let answer = result_name(b, a, id).unwrap();
    assert!(answer.starts_with(&result_prefix(b, a).unwrap()));
    assert!(answer.starts_with(&answered_prefix(b).unwrap()));
    assert!(!answer.starts_with(&answered_prefix(a).unwrap()));
    assert_eq!(
        place(&answer),
        Some(Place::Result {
            target: b,
            asker: a,
            id
        })
    );
    let summary = summary_name(a, 0x1f).unwrap();
    assert!(summary.starts_with(&summary_prefix(a).unwrap()));
    assert_eq!(
        summary.as_str().rsplit('/').next(),
        Some("s-000000000000001f")
    );
    assert_eq!(place(&summary), Some(Place::Summary { device: a, n: 0x1f }));
    // Other names of the depot are none of these.
    for other in [
        format!(
            "dev/{a}/i/{}/b/0000000000000001-00",
            SyncItemId::from_bytes([1; 16])
        ),
        format!("dev/{a}/ops/{b}"),
        format!("dev/{a}/ops/{b}/{}/x", id.hex()),
        format!("dev/{a}/ops/{b}/abc"),
        format!("dev/{a}/browse/s-1"),
        format!("dev/{a}/browse/x-000000000000001f"),
        format!("hub/ops/{b}/{}", id.hex()),
        "dev/notadevice/ops/x/y".to_owned(),
    ] {
        let name = ObjectName::parse(&other).unwrap();
        assert_eq!(place(&name), None, "{other}");
    }
    assert_eq!(OpId::parse_hex(&id.hex()), Some(id));
    assert_eq!(format!("{id:?}"), format!("OpId({})", id.hex()));
}

#[test]
fn file_content_opens_only_for_its_operation_and_signed_digest() {
    let f = fleet();
    let id = OpId::from_bytes([3; 16]);
    let content = vec![7u8; 100_000];
    let mut sealed = Vec::new();
    let blob = seal_xfer(
        &mut content.as_slice(),
        &mut sealed,
        &f.ring,
        2,
        id,
        100_000,
    )
    .unwrap();
    assert_eq!(blob.size, 100_000);
    assert!(sealed.len() > xfer_claim_len());
    let mut out = Vec::new();
    open_xfer(&mut sealed.as_slice(), &mut out, &f.ring, id, blob).unwrap();
    assert_eq!(out, content);
    // Another operation, or a digest the signed operation does not name: refused.
    assert_eq!(
        open_xfer(
            &mut sealed.as_slice(),
            &mut Vec::new(),
            &f.ring,
            OpId::from_bytes([4; 16]),
            blob
        ),
        Err(BrowseError::Mismatch)
    );
    let other = BlobRef {
        sha256: [0; 32],
        ..blob
    };
    assert!(matches!(
        open_xfer(&mut sealed.as_slice(), &mut Vec::new(), &f.ring, id, other),
        Err(BrowseError::Crypto(_))
    ));
    // Truncated before its header ends.
    assert_eq!(
        open_xfer(&mut &sealed[..10], &mut Vec::new(), &f.ring, id, blob),
        Err(BrowseError::Malformed)
    );
    // A key this device does not hold.
    let mut stranger = fleet();
    stranger.ring.keys.clear();
    assert_eq!(
        seal_xfer(
            &mut content.as_slice(),
            &mut Vec::new(),
            &stranger.ring,
            2,
            id,
            100_000
        ),
        Err(BrowseError::MissingKey)
    );
    assert_eq!(
        open_xfer(
            &mut sealed.as_slice(),
            &mut Vec::new(),
            &stranger.ring,
            id,
            blob
        ),
        Err(BrowseError::MissingKey)
    );
    let device = DeviceId::from_bytes([1; 32]);
    let name = xfer_name(device, id).unwrap();
    assert!(name.starts_with(&xfer_prefix(device).unwrap()));
    assert_eq!(
        place(&name),
        Some(Place::Xfer {
            creator: device,
            id
        })
    );
}
