#![cfg(test)]
use cpfs_core_types::{Clock, DeviceKind, FakeClock, MonoTime, WallTime};
use cpfs_identity_crypto::{
    CryptoError, Domain, Identity, Member, MemberStatus, ObjectKind, Scope, TrustFloor, TrustState,
    sign_raw_trust_list, sign_trust_head, sign_trust_list,
};
use std::time::Duration;
fn clock() -> FakeClock {
    FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    )
}
#[test]
fn signed_lists_cannot_rollback_fork_or_reactivate_revoked_members() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let peer = Identity::from_secrets([3; 32], [4; 32]);
    let mut members = vec![
        Member {
            public: root.public(),
            kind: DeviceKind::Ubuntu,
            status: MemberStatus::Active,
        },
        Member {
            public: peer.public(),
            kind: DeviceKind::Windows,
            status: MemberStatus::Active,
        },
    ];
    let first = sign_raw_trust_list(&root, 1, [0; 32], &members).unwrap();
    let mut trust = TrustState::for_root(&root);
    assert!(trust.apply(&first).unwrap());
    assert!(!trust.apply(&first).unwrap());
    let clock = clock();
    let head = sign_trust_head(&root, 1, 1, trust.hash(), clock.wall().unwrap()).unwrap();
    trust.accept_head(&head, &clock).unwrap();
    let domain = Domain {
        root: root.public().device_id(),
        scope: Scope::Fleet,
        object: [0; 16],
        epoch: 1,
        term: 0,
        trust_n: 1,
    };
    assert!(
        trust
            .authorize(
                peer.public().device_id(),
                ObjectKind::Snapshot,
                &domain,
                None,
                &[],
                &clock
            )
            .is_ok()
    );
    assert!(
        trust
            .authorize(
                peer.public().device_id(),
                ObjectKind::TrustList,
                &domain,
                None,
                &[],
                &clock
            )
            .is_err()
    );
    let saved = trust.hash();
    members[1].status = MemberStatus::Revoked;
    let second = sign_raw_trust_list(&root, 2, saved, &members).unwrap();
    trust.apply(&second).unwrap();
    let dropped = sign_raw_trust_list(&root, 3, trust.hash(), &members[..1]).unwrap();
    assert_eq!(trust.apply(&dropped), Err(CryptoError::Replay));
    assert!(trust.apply(&first).is_err());
    assert!(trust.active(peer.public().device_id(), &clock).is_err());
    members[1].status = MemberStatus::Active;
    let forged = sign_raw_trust_list(&root, 3, trust.hash(), &members).unwrap();
    assert_eq!(trust.apply(&forged), Err(CryptoError::Replay));
    let mut bad = second;
    bad[50] ^= 1;
    assert!(trust.apply(&bad).is_err());
}
#[test]
fn increasing_counters_on_old_heads_do_not_extend_freshness() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let clock = clock();
    let list = sign_raw_trust_list(
        &root,
        1,
        [0; 32],
        &[Member {
            public: root.public(),
            kind: DeviceKind::Ubuntu,
            status: MemberStatus::Active,
        }],
    )
    .unwrap();
    let mut trust = TrustState::for_root(&root);
    trust.apply(&list).unwrap();
    let issued = clock.wall().unwrap();
    let first = sign_trust_head(&root, 1, 1, trust.hash(), issued).unwrap();
    trust.accept_head(&first, &clock).unwrap();
    assert!(trust.accept_head(&first, &clock).is_ok());
    clock.advance(Duration::from_secs(72 * 3600 + 1)).unwrap();
    assert_eq!(trust.ensure_fresh(&clock), Err(CryptoError::Stale));
    assert_eq!(trust.accept_head(&first, &clock), Err(CryptoError::Stale));
    for counter in 2..22 {
        let old = sign_trust_head(&root, 1, counter, trust.hash(), issued).unwrap();
        assert_eq!(trust.accept_head(&old, &clock), Err(CryptoError::Stale));
    }
    let fresh = sign_trust_head(&root, 1, 22, trust.hash(), clock.wall().unwrap()).unwrap();
    trust.accept_head(&fresh, &clock).unwrap();
    assert!(trust.ensure_fresh(&clock).is_ok());
    assert_eq!(trust.accept_head(&first, &clock), Err(CryptoError::Replay));
    let mut restored =
        TrustState::restore(&root.public(), &list, Some(&fresh), trust.floor()).unwrap();
    assert_eq!(restored.max_head_counter(), 22);
    restored.accept_head(&fresh, &clock).unwrap();
    assert!(restored.ensure_fresh(&clock).is_ok());
}
#[test]
fn hub_is_resolved_from_pinned_policy_and_keywrap_requires_it() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let peer = Identity::from_secrets([3; 32], [4; 32]);
    let clock = clock();
    let members = [
        Member {
            public: root.public(),
            kind: DeviceKind::Ubuntu,
            status: MemberStatus::Active,
        },
        Member {
            public: peer.public(),
            kind: DeviceKind::Windows,
            status: MemberStatus::Active,
        },
    ];
    let list = sign_raw_trust_list(&root, 1, [0; 32], &members).unwrap();
    let mut trust = TrustState::for_root(&root);
    trust.apply(&list).unwrap();
    trust
        .accept_head(
            &sign_trust_head(&root, 1, 1, trust.hash(), clock.wall().unwrap()).unwrap(),
            &clock,
        )
        .unwrap();
    let item = cpfs_core_types::SyncItemId::from_bytes([1; 16]);
    let domain = Domain {
        root: root.public().device_id(),
        scope: Scope::Item(item),
        object: [0; 16],
        epoch: 1,
        term: 1,
        trust_n: 1,
    };
    let allowed = [root.public().device_id(), peer.public().device_id()];
    assert!(
        trust
            .authorize(
                peer.public().device_id(),
                ObjectKind::Batch,
                &domain,
                Some(root.public().device_id()),
                &allowed,
                &clock
            )
            .is_ok()
    );
    assert!(
        trust
            .authorize(
                peer.public().device_id(),
                ObjectKind::Segment,
                &domain,
                Some(root.public().device_id()),
                &allowed,
                &clock
            )
            .is_err()
    );
    assert_eq!(
        trust
            .resolve_key_issuer(&domain, Some(root.public().device_id()), &clock)
            .unwrap(),
        root.public()
    );
    assert!(
        trust
            .authorize(
                peer.public().device_id(),
                ObjectKind::Batch,
                &domain,
                Some(root.public().device_id()),
                &[],
                &clock
            )
            .is_err()
    );
}

#[test]
fn public_key_reuse_cannot_create_another_role_or_fleet_root() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let shared_signing = Identity::from_secrets([1; 32], [3; 32]);
    let shared_exchange = Identity::from_secrets([4; 32], [2; 32]);
    let owner = Member {
        public: root.public(),
        kind: DeviceKind::Ubuntu,
        status: MemberStatus::Active,
    };
    for peer in [shared_signing.public(), shared_exchange.public()] {
        assert_eq!(
            sign_raw_trust_list(
                &root,
                1,
                [0; 32],
                &[
                    owner.clone(),
                    Member {
                        public: peer,
                        kind: DeviceKind::Windows,
                        status: MemberStatus::Active
                    }
                ]
            ),
            Err(CryptoError::Domain)
        );
    }
    let list = sign_raw_trust_list(&root, 1, [0; 32], &[owner]).unwrap();
    let mut state = TrustState::for_root(&root);
    state.apply(&list).unwrap();
    let head = sign_trust_head(&root, 1, 1, state.hash(), clock().wall().unwrap()).unwrap();
    let mut other_fleet = TrustState::for_root(&shared_signing);
    assert!(other_fleet.accept_head(&head, &clock()).is_err());
}

fn member(identity: &Identity, kind: DeviceKind, status: MemberStatus) -> Member {
    Member {
        public: identity.public(),
        kind,
        status,
    }
}

#[test]
fn checked_signer_chains_lists_and_refuses_lists_peers_would_reject() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let peer = Identity::from_secrets([3; 32], [4; 32]);
    let owner = member(&root, DeviceKind::Ubuntu, MemberStatus::Active);
    let mut state = TrustState::for_root(&root);
    let first = sign_trust_list(
        &root,
        &state,
        &[
            owner.clone(),
            member(&peer, DeviceKind::Windows, MemberStatus::Active),
        ],
    )
    .unwrap();
    state.apply(&first).unwrap();
    assert_eq!(state.version(), 1);
    let revoked = [
        owner.clone(),
        member(&peer, DeviceKind::Windows, MemberStatus::Revoked),
    ];
    let second = sign_trust_list(&root, &state, &revoked).unwrap();
    state.apply(&second).unwrap();
    assert_eq!(state.version(), 2);
    let reactivated = [
        owner.clone(),
        member(&peer, DeviceKind::Windows, MemberStatus::Active),
    ];
    assert_eq!(
        sign_trust_list(&root, &state, &reactivated),
        Err(CryptoError::Replay)
    );
    assert_eq!(
        sign_trust_list(&root, &state, std::slice::from_ref(&owner)),
        Err(CryptoError::Replay)
    );
    let other_root = Identity::from_secrets([9; 32], [8; 32]);
    assert_eq!(
        sign_trust_list(&other_root, &state, &revoked),
        Err(CryptoError::Domain)
    );
    assert_eq!(state.version(), 2);
}

#[test]
fn restore_uses_the_persisted_floor_and_rejects_rollback_served_by_drive() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let peer = Identity::from_secrets([3; 32], [4; 32]);
    let clock = clock();
    let owner = member(&root, DeviceKind::Ubuntu, MemberStatus::Active);
    let mut device = TrustState::for_root(&root);
    let l1 = sign_trust_list(
        &root,
        &device,
        &[
            owner.clone(),
            member(&peer, DeviceKind::Windows, MemberStatus::Active),
        ],
    )
    .unwrap();
    device.apply(&l1).unwrap();
    let h1 = sign_trust_head(&root, 1, 1, device.hash(), clock.wall().unwrap()).unwrap();
    device.accept_head(&h1, &clock).unwrap();
    clock.advance(Duration::from_secs(10 * 3600)).unwrap();
    let l2 = sign_trust_list(
        &root,
        &device,
        &[
            owner,
            member(&peer, DeviceKind::Windows, MemberStatus::Revoked),
        ],
    )
    .unwrap();
    device.apply(&l2).unwrap();
    let h2 = sign_trust_head(&root, 2, 2, device.hash(), clock.wall().unwrap()).unwrap();
    device.accept_head(&h2, &clock).unwrap();
    let floor = device.floor();
    assert_eq!((floor.n, floor.k), (2, 2));

    // After a restart Drive serves the older, still-fresh pair: refused against the floor.
    assert_eq!(
        TrustState::restore(&root.public(), &l1, Some(&h1), floor).err(),
        Some(CryptoError::Replay)
    );
    let wrong_hash = TrustFloor {
        hash: [7; 32],
        ..floor
    };
    assert_eq!(
        TrustState::restore(&root.public(), &l2, Some(&h2), wrong_hash).err(),
        Some(CryptoError::Domain)
    );
    let ahead = TrustFloor { k: 3, ..floor };
    assert_eq!(
        TrustState::restore(&root.public(), &l2, Some(&h2), ahead).err(),
        Some(CryptoError::Replay)
    );
    assert_eq!(
        TrustState::restore(&root.public(), &l2, Some(&h1), floor).err(),
        Some(CryptoError::Replay)
    );

    // Restored from local bytes: nothing is authorized until a head is fresh again.
    let restart = TrustState::restore(&root.public(), &l2, Some(&h2), floor).unwrap();
    assert_eq!(restart.ensure_fresh(&clock), Err(CryptoError::Stale));
    let mut within = restart.clone();
    within.accept_head(&h2, &clock).unwrap();
    assert!(within.active(root.public().device_id(), &clock).is_ok());
    assert!(within.active(peer.public().device_id(), &clock).is_err());
    assert!(within.apply(&l1).is_err());
    assert_eq!(within.accept_head(&h1, &clock), Err(CryptoError::Replay));

    // Restarted after 80 h: the persisted head is stale, a newer fresh head catches up.
    clock.advance(Duration::from_secs(80 * 3600)).unwrap();
    let mut late = restart.clone();
    assert_eq!(late.accept_head(&h2, &clock), Err(CryptoError::Stale));
    let h3 = sign_trust_head(&root, 2, 3, late.hash(), clock.wall().unwrap()).unwrap();
    late.accept_head(&h3, &clock).unwrap();
    assert!(late.ensure_fresh(&clock).is_ok());
    assert_eq!(late.floor().k, 3);

    // A device that never received a head restores without one.
    let headless = TrustFloor { k: 0, ..floor };
    let mut fresh_start = TrustState::restore(&root.public(), &l2, None, headless).unwrap();
    assert_eq!(fresh_start.ensure_fresh(&clock), Err(CryptoError::Stale));
    fresh_start.accept_head(&h3, &clock).unwrap();
    assert!(fresh_start.ensure_fresh(&clock).is_ok());
}

/// The depot knows the root only by its public identity: lists signed by that root apply, lists
/// signed by anyone else do not.
#[test]
fn a_public_root_pin_applies_only_that_roots_lists() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let other = Identity::from_secrets([5; 32], [6; 32]);
    let members = [Member {
        public: root.public(),
        kind: DeviceKind::Ubuntu,
        status: MemberStatus::Active,
    }];
    let list = sign_trust_list(&root, &TrustState::for_root(&root), &members).unwrap();
    let mut pinned = TrustState::for_public_root(root.public());
    assert_eq!(pinned.members().len(), 0);
    assert!(pinned.apply(&list).unwrap());
    assert_eq!(pinned.members(), &members);
    let impostor = [Member {
        public: other.public(),
        kind: DeviceKind::Ubuntu,
        status: MemberStatus::Active,
    }];
    let forged = sign_trust_list(&other, &TrustState::for_root(&other), &impostor).unwrap();
    let mut pinned = TrustState::for_public_root(root.public());
    assert!(pinned.apply(&forged).is_err());
    assert_eq!(pinned.version(), 0);
}
