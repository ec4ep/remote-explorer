#![cfg(test)]
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{
    BLOB_CLAIM_LEN, CryptoError, Domain, EpochKey, Identity, ObjectKind, Scope,
    claimed_blob_domain, claimed_domain, encrypt_blob, seal_object, verify_object,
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
#[test]
fn claims_read_the_domain_without_trusting_it() {
    let identity = Identity::from_secrets([4; 32], [5; 32]);
    let domain = context();
    let key = EpochKey::from_bytes(domain.root, domain.scope, domain.epoch, [6; 32]).unwrap();
    let bytes = seal_object(&identity, &key, ObjectKind::Batch, &domain, b"body").unwrap();
    assert_eq!(
        claimed_domain(&bytes),
        Ok((
            ObjectKind::Batch,
            identity.public().device_id(),
            domain.clone()
        ))
    );
    // A forged claim reads back, but verification against it fails.
    let mut forged = bytes.clone();
    // Header: magic 4, kind 1, length 4, v 1, kind 1, then the domain; trust_n is its last field.
    forged[11 + 89 - 1] ^= 1;
    let (_, _, claimed) = claimed_domain(&forged).unwrap();
    assert_eq!(claimed.trust_n, domain.trust_n ^ 1);
    let auth = |_, _, _: &Domain| Ok(identity.public());
    assert!(verify_object(&forged, ObjectKind::Batch, &claimed, auth).is_err());
    let mut kinds = bytes.clone();
    kinds[4] = ObjectKind::Segment as u8;
    for bad in [&bytes[..40], &kinds[..], b"CPF1"] {
        assert!(claimed_domain(bad).is_err());
    }
    let mut blob = Vec::new();
    let blob_domain = Domain {
        term: 0,
        trust_n: 0,
        ..domain
    };
    encrypt_blob(&mut &b"plain"[..], &mut blob, &key, &blob_domain, 5).unwrap();
    assert_eq!(
        claimed_blob_domain(&blob[..BLOB_CLAIM_LEN]),
        Ok(blob_domain)
    );
    assert!(claimed_blob_domain(&blob[..BLOB_CLAIM_LEN - 1]).is_err());
    assert!(claimed_blob_domain(&bytes).is_err());
}
proptest! {
    #[test]
    fn hostile_framing_is_total(input in proptest::collection::vec(any::<u8>(),0..1200)) {
        let result=verify_object(&input,ObjectKind::Batch,&context(),|_,_,_|Err(CryptoError::Domain));
        prop_assert!(result.is_err());
        prop_assert!(claimed_domain(&input).is_err() || input.starts_with(b"CPF2"));
        prop_assert!(claimed_blob_domain(&input).is_err() || input.starts_with(b"CPB2"));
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

/// Remote operations (ADR-010 §3) under the fleet key: a request and its result open only as
/// what they were sealed as; a result may carry a large listing, a request may not.
#[test]
fn remote_operations_seal_under_the_fleet_key() {
    let identity = Identity::from_secrets([4; 32], [5; 32]);
    let public = identity.public();
    let domain = Domain {
        root: DeviceId::from_bytes([1; 32]),
        scope: Scope::Fleet,
        object: [8; 16],
        epoch: 1,
        term: 0,
        trust_n: 3,
    };
    let key = EpochKey::generate(domain.root, Scope::Fleet, 1).unwrap();
    let auth = |_, _, _: &Domain| Ok(public.clone());
    for kind in [ObjectKind::RemoteOp, ObjectKind::RemoteOpResult] {
        let bytes = seal_object(&identity, &key, kind, &domain, b"op").unwrap();
        assert_eq!(claimed_domain(&bytes).unwrap().0, kind);
        let opened = verify_object(&bytes, kind, &domain, auth).unwrap();
        assert_eq!(&**opened.open(&key).unwrap(), b"op");
        let other = if kind == ObjectKind::RemoteOp {
            ObjectKind::RemoteOpResult
        } else {
            ObjectKind::RemoteOp
        };
        assert!(verify_object(&bytes, other, &domain, auth).is_err());
    }
    assert_eq!(ObjectKind::RemoteOpResult.body_limit(), 8 * 1024 * 1024);
    assert_eq!(ObjectKind::RemoteOp.body_limit(), 1024 * 1024);
}
