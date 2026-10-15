#![cfg(test)]
use cpfs_core_types::SyncItemId;
use cpfs_identity_crypto::{
    CryptoError, Domain, EpochKey, Identity, ObjectKind, Scope, seal_object, unwrap_key,
    verify_object, wrap_key,
};
use hpke::{Deserializable, Kem as KemTrait, Serializable};
#[test]
fn recipient_domain_issuer_and_ciphertext_are_bound() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let recipient = Identity::from_secrets([3; 32], [4; 32]);
    let domain = Domain {
        root: root.public().device_id(),
        scope: Scope::Item(SyncItemId::from_bytes([5; 16])),
        object: [6; 16],
        epoch: 1,
        term: 1,
        trust_n: 1,
    };
    let key = EpochKey::generate(domain.root, domain.scope, 1).unwrap();
    let packet = wrap_key(&root, &recipient.public(), &key, &domain).unwrap();
    let opened = unwrap_key(&packet, &recipient, &root.public(), &domain).unwrap();
    let object = seal_object(&root, &key, ObjectKind::Batch, &domain, b"secret").unwrap();
    assert_eq!(
        &**verify_object(&object, ObjectKind::Batch, &domain, |_, _, _| Ok(
            root.public()
        ))
        .unwrap()
        .open(&opened)
        .unwrap(),
        b"secret"
    );
    for offset in [0, 20, 120, 158, 190, packet.len() - 1] {
        let mut bad = packet.clone();
        bad[offset] ^= 1;
        assert!(unwrap_key(&bad, &recipient, &root.public(), &domain).is_err());
    }
    assert!(unwrap_key(&packet, &root, &root.public(), &domain).is_err());
    let mut wrong = domain.clone();
    wrong.epoch = 2;
    assert!(unwrap_key(&packet, &recipient, &root.public(), &wrong).is_err());
    wrong = domain.clone();
    wrong.scope = Scope::Fleet;
    assert!(unwrap_key(&packet, &recipient, &root.public(), &wrong).is_err());
    let attacker = Identity::from_secrets([7; 32], [8; 32]);
    assert!(unwrap_key(&packet, &recipient, &attacker.public(), &domain).is_err());
    assert_eq!(
        EpochKey::generate(domain.root, domain.scope, 0).err(),
        Some(CryptoError::Domain)
    );
}
#[test]
fn hpke_and_dalek_share_the_same_raw_x25519_key() {
    type Kem = hpke::kem::X25519HkdfSha256;
    let identity = Identity::from_secrets([1; 32], [2; 32]);
    let exported = identity.export_secrets();
    let sk = <Kem as KemTrait>::PrivateKey::from_bytes(&exported[32..]).unwrap();
    assert_eq!(
        Kem::sk_to_pk(&sk).to_bytes().as_slice(),
        identity.public().exchange_key()
    );
}
