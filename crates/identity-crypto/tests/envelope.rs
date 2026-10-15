#![cfg(test)]
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{
    CryptoError, Domain, EpochKey, Identity, ObjectKind, Scope, seal_object, verify_object,
};
use proptest::prelude::*;

fn context() -> Domain {
    Domain {
        root: DeviceId::from_bytes([1; 32]),
        scope: Scope::Item(SyncItemId::from_bytes([2; 16])),
        object: [3; 16],
        epoch: 1,
        term: 1,
        trust_n: 1,
    }
}
#[test]
fn names_and_content_are_encrypted_authenticated_and_bound() {
    let identity = Identity::from_secrets([4; 32], [5; 32]);
    let public = identity.public();
    let domain = context();
    let key = EpochKey::from_bytes(domain.root, domain.scope, domain.epoch, [6; 32]).unwrap();
    let bytes = seal_object(
        &identity,
        &key,
        ObjectKind::Segment,
        &domain,
        b"private-folder/report.txt:private contents",
    )
    .unwrap();
    assert!(!bytes.windows(14).any(|w| w == b"private-folder"));
    let auth = |author, _, _: &Domain| {
        if author == public.device_id() {
            Ok(public.clone())
        } else {
            Err(CryptoError::Domain)
        }
    };
    assert_eq!(
        &**verify_object(&bytes, ObjectKind::Segment, &domain, auth)
            .unwrap()
            .open(&key)
            .unwrap(),
        b"private-folder/report.txt:private contents"
    );
    for position in [0, 6, 30, 160, bytes.len() - 1] {
        let mut bad = bytes.clone();
        bad[position] ^= 1;
        assert!(verify_object(&bad, ObjectKind::Segment, &domain, auth).is_err());
    }
    let mut changed = domain.clone();
    changed.epoch = 2;
    assert!(verify_object(&bytes, ObjectKind::Segment, &changed, auth).is_err());
    assert!(verify_object(&bytes, ObjectKind::Batch, &domain, auth).is_err());
    assert!(
        verify_object(&bytes, ObjectKind::Segment, &domain, |_, _, _| Err(
            CryptoError::Domain
        ))
        .is_err()
    );
    let wrong = EpochKey::from_bytes(domain.root, domain.scope, 1, [7; 32]).unwrap();
    assert!(
        verify_object(&bytes, ObjectKind::Segment, &domain, auth)
            .unwrap()
            .open(&wrong)
            .is_err()
    );
    let mut trailing = bytes;
    trailing.push(0);
    assert!(verify_object(&trailing, ObjectKind::Segment, &domain, auth).is_err());
}
proptest! {
    #[test]
    fn hostile_framing_is_total(input in proptest::collection::vec(any::<u8>(),0..1200)) {
        let result=verify_object(&input,ObjectKind::Batch,&context(),|_,_,_|Err(CryptoError::Domain));
        prop_assert!(result.is_err());
    }
}

#[test]
fn boundary_sizes_and_every_truncated_prefix_are_rejected() {
    let identity = Identity::from_secrets([4; 32], [5; 32]);
    let public = identity.public();
    let d = context();
    let key = EpochKey::generate(d.root, d.scope, 1).unwrap();
    let auth = |_, _, _: &Domain| Ok(public.clone());
    let full = seal_object(
        &identity,
        &key,
        ObjectKind::Batch,
        &d,
        &vec![9; ObjectKind::Batch.body_limit()],
    )
    .unwrap();
    assert_eq!(
        verify_object(&full, ObjectKind::Batch, &d, auth)
            .unwrap()
            .open(&key)
            .unwrap()
            .len(),
        ObjectKind::Batch.body_limit()
    );
    assert_eq!(
        seal_object(
            &identity,
            &key,
            ObjectKind::Batch,
            &d,
            &vec![9; ObjectKind::Batch.body_limit() + 1]
        ),
        Err(CryptoError::Limit)
    );
    let small = seal_object(&identity, &key, ObjectKind::Batch, &d, b"x").unwrap();
    for len in 0..small.len() {
        assert!(verify_object(&small[..len], ObjectKind::Batch, &d, auth).is_err());
    }
    let mut header = small.clone();
    header[5..9].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(verify_object(&header, ObjectKind::Batch, &d, auth).is_err());
    let mut body = small;
    body[156..160].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(verify_object(&body, ObjectKind::Batch, &d, auth).is_err());
}
