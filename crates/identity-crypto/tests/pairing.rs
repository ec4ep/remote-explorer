#![cfg(test)]
use cpfs_core_types::{Clock, DeviceKind, FakeClock, MonoTime, WallTime};
use cpfs_identity_crypto::{
    CryptoError, Identity, InviteSession, Member, MemberStatus, PairCode, TrustState,
    create_invitation, create_join, sign_trust_head, sign_trust_list, verify_admission,
    verify_invitation, verify_join,
};
use std::time::Duration;

fn member(identity: &Identity, kind: DeviceKind, status: MemberStatus) -> Member {
    Member {
        public: identity.public(),
        kind,
        status,
    }
}

/// Root's fresh trust state with the given members after the root itself.
fn root_state(root: &Identity, others: &[Member], clock: &FakeClock) -> TrustState {
    let mut members = vec![member(root, DeviceKind::Ubuntu, MemberStatus::Active)];
    members.extend_from_slice(others);
    let mut state = TrustState::for_root(root);
    let list = sign_trust_list(root, &state, &members).unwrap();
    state.apply(&list).unwrap();
    let head = sign_trust_head(root, 1, 1, state.hash(), clock.wall().unwrap()).unwrap();
    state.accept_head(&head, clock).unwrap();
    state
}
#[test]
fn invitation_authenticates_bootstrap_and_expires_without_secret_leak() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let inviter = Identity::from_secrets([3; 32], [4; 32]);
    let code = PairCode::generate().unwrap();
    let text = code.expose_code();
    assert_eq!(text.len(), 52);
    assert_eq!(format!("{code:?}"), "«redacted»");
    let parsed = PairCode::parse(&text).unwrap();
    let now = WallTime::new(1_790_000_000_000, 25200).unwrap();
    let invitation = create_invitation(
        &code,
        &inviter,
        &root.public(),
        "fake_drive_root",
        now,
        Duration::from_secs(600),
    )
    .unwrap();
    let bootstrap = verify_invitation(&parsed, &invitation, now).unwrap();
    assert_eq!(bootstrap.root(), &root.public());
    assert_eq!(bootstrap.inviter(), &inviter.public());
    assert_eq!(bootstrap.drive_root(), "fake_drive_root");
    for pos in [0, 20, 70, invitation.len() - 1] {
        let mut bad = invitation.clone();
        bad[pos] ^= 1;
        assert!(verify_invitation(&parsed, &bad, now).is_err());
    }
    assert!(verify_invitation(&PairCode::generate().unwrap(), &invitation, now).is_err());
    let later = WallTime::new(now.unix_ms() + 601_000, 25200).unwrap();
    assert!(matches!(
        verify_invitation(&parsed, &invitation, later),
        Err(CryptoError::Expired)
    ));
    assert!(PairCode::parse("short").is_err());
    assert!(
        create_invitation(
            &code,
            &inviter,
            &root.public(),
            "bad/root",
            now,
            Duration::from_secs(60)
        )
        .is_err()
    );
    assert!(
        create_invitation(
            &code,
            &inviter,
            &root.public(),
            "x",
            now,
            Duration::from_secs(86401)
        )
        .is_err()
    );
}
#[test]
fn join_vouch_bind_full_request_and_session_cannot_switch_devices() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let inviter = Identity::from_secrets([3; 32], [4; 32]);
    let new = Identity::from_secrets([5; 32], [6; 32]);
    let code = PairCode::generate().unwrap();
    let clock = FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    );
    let now = clock.wall().unwrap();
    let invitation = create_invitation(
        &code,
        &inviter,
        &root.public(),
        "x",
        now,
        Duration::from_secs(600),
    )
    .unwrap();
    let bootstrap = verify_invitation(&code, &invitation, now).unwrap();
    let join = create_join(&code, &bootstrap, &new, DeviceKind::Windows, now).unwrap();
    let verified = verify_join(&code, &bootstrap, &join, now).unwrap();
    let mut session = InviteSession::new(&bootstrap);
    let vouch = session.vouch(&inviter, &verified, now).unwrap();
    let mut restored = InviteSession::restore(&bootstrap, &vouch).unwrap();
    assert_eq!(restored.vouch(&inviter, &verified, now).unwrap(), vouch);
    assert_eq!(session.vouch(&inviter, &verified, now).unwrap(), vouch);
    let active_inviter = member(&inviter, DeviceKind::Android, MemberStatus::Active);
    let trust = root_state(&root, std::slice::from_ref(&active_inviter), &clock);
    let admission = verify_admission(&vouch, &join, &trust, &clock).unwrap();
    assert_eq!(admission.device().device_id(), new.public().device_id());
    assert_eq!(admission.kind(), DeviceKind::Windows);
    let other = Identity::from_secrets([7; 32], [8; 32]);
    let other_join = create_join(&code, &bootstrap, &other, DeviceKind::Android, now).unwrap();
    let other_verified = verify_join(&code, &bootstrap, &other_join, now).unwrap();
    assert_eq!(
        session.vouch(&inviter, &other_verified, now),
        Err(CryptoError::Replay)
    );
    assert_eq!(
        restored.vouch(&inviter, &other_verified, now),
        Err(CryptoError::Replay)
    );
    assert!(verify_admission(&vouch, &other_join, &trust, &clock).is_err());
    let mut tampered = join.clone();
    tampered[70] ^= 1;
    assert!(verify_join(&code, &bootstrap, &tampered, now).is_err());
}

#[test]
fn admission_resolves_the_inviter_from_trust_and_refuses_known_or_ubuntu_devices() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let inviter = Identity::from_secrets([3; 32], [4; 32]);
    let new = Identity::from_secrets([5; 32], [6; 32]);
    let code = PairCode::generate().unwrap();
    let clock = FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    );
    let now = clock.wall().unwrap();
    let invitation = create_invitation(
        &code,
        &inviter,
        &root.public(),
        "x",
        now,
        Duration::from_secs(600),
    )
    .unwrap();
    let bootstrap = verify_invitation(&code, &invitation, now).unwrap();
    let vouched = |identity: &Identity, kind| {
        let join = create_join(&code, &bootstrap, identity, kind, now).unwrap();
        let verified = verify_join(&code, &bootstrap, &join, now).unwrap();
        let vouch = InviteSession::new(&bootstrap)
            .vouch(&inviter, &verified, now)
            .unwrap();
        (join, vouch)
    };
    let (join, vouch) = vouched(&new, DeviceKind::Android);
    let active = member(&inviter, DeviceKind::Windows, MemberStatus::Active);
    let revoked = member(&inviter, DeviceKind::Windows, MemberStatus::Revoked);
    // A revoked inviter, or one the root never admitted, cannot vouch.
    let with_revoked = root_state(&root, std::slice::from_ref(&revoked), &clock);
    assert_eq!(
        verify_admission(&vouch, &join, &with_revoked, &clock).err(),
        Some(CryptoError::Domain)
    );
    let without = root_state(&root, &[], &clock);
    assert!(verify_admission(&vouch, &join, &without, &clock).is_err());
    // A device that was ever a member is not admitted again.
    let known = root_state(
        &root,
        &[
            active.clone(),
            member(&new, DeviceKind::Android, MemberStatus::Revoked),
        ],
        &clock,
    );
    assert_eq!(
        verify_admission(&vouch, &join, &known, &clock).err(),
        Some(CryptoError::Replay)
    );
    // Only the root is an Ubuntu device.
    let trust = root_state(&root, std::slice::from_ref(&active), &clock);
    let (ubuntu_join, ubuntu_vouch) = vouched(&new, DeviceKind::Ubuntu);
    assert_eq!(
        verify_admission(&ubuntu_vouch, &ubuntu_join, &trust, &clock).err(),
        Some(CryptoError::Domain)
    );
    // The trust state must be fresh; a stale root admits nobody.
    clock.advance(Duration::from_secs(73 * 3600)).unwrap();
    assert_eq!(
        verify_admission(&vouch, &join, &trust, &clock).err(),
        Some(CryptoError::Stale)
    );
    assert_eq!(
        verify_admission(&vouch[..10], &join, &trust, &clock).err(),
        Some(CryptoError::Malformed)
    );
}

#[test]
fn joining_device_confirms_its_own_admission_and_an_active_inviter() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let inviter = Identity::from_secrets([3; 32], [4; 32]);
    let new = Identity::from_secrets([5; 32], [6; 32]);
    let code = PairCode::generate().unwrap();
    let clock = FakeClock::new(
        WallTime::new(1_790_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    );
    let now = clock.wall().unwrap();
    let invitation = create_invitation(
        &code,
        &inviter,
        &root.public(),
        "x",
        now,
        Duration::from_secs(600),
    )
    .unwrap();
    let bootstrap = verify_invitation(&code, &invitation, now).unwrap();
    let active = member(&inviter, DeviceKind::Windows, MemberStatus::Active);
    let admitted = root_state(
        &root,
        &[
            active.clone(),
            member(&new, DeviceKind::Android, MemberStatus::Active),
        ],
        &clock,
    );
    admitted
        .confirm_admitted(&bootstrap, &new.public(), &clock)
        .unwrap();
    let missing = root_state(&root, std::slice::from_ref(&active), &clock);
    assert!(
        missing
            .confirm_admitted(&bootstrap, &new.public(), &clock)
            .is_err()
    );
    let inviter_revoked = root_state(
        &root,
        &[
            member(&inviter, DeviceKind::Windows, MemberStatus::Revoked),
            member(&new, DeviceKind::Android, MemberStatus::Active),
        ],
        &clock,
    );
    assert!(
        inviter_revoked
            .confirm_admitted(&bootstrap, &new.public(), &clock)
            .is_err()
    );
    let other_root = Identity::from_secrets([9; 32], [8; 32]);
    let foreign = root_state(&other_root, &[], &clock);
    assert_eq!(
        foreign.confirm_admitted(&bootstrap, &new.public(), &clock),
        Err(CryptoError::Domain)
    );
}
