#![cfg(test)]
//! A target carries out an operation only when every rule of ADR-010 §3 holds.
use cpfs_browse::{
    CLOCK_SLACK_MS, MAX_LIFETIME_MS, MAX_SEEN, OpId, OpKind, Perms, RemoteOp, Seen, Share, admit,
    local_path,
};
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_path_model::{Linux, Windows};

const ME: DeviceId = DeviceId::from_bytes([2; 32]);
const NOW: i64 = 1_800_000_000_000;

fn shares() -> Vec<Share> {
    let share = |n: u8, shared: bool| Share {
        id: SyncItemId::from_bytes([n; 16]),
        label: format!("s{n}"),
        path: format!("/data/s{n}"),
        perms: Perms::default(),
        shared,
    };
    vec![share(1, true), share(2, false)]
}

fn op() -> RemoteOp {
    RemoteOp {
        id: OpId::from_bytes([9; 16]),
        from: DeviceId::from_bytes([1; 32]),
        to: ME,
        share: SyncItemId::from_bytes([1; 16]),
        issued_ms: NOW - 1_000,
        expires_ms: NOW + 60_000,
        kind: OpKind::List { dir: String::new() },
    }
}

#[test]
fn a_fresh_operation_on_a_shared_folder_is_admitted() {
    let shares = shares();
    let share = admit(&op(), ME, NOW, &Seen::default(), &shares).unwrap();
    assert_eq!(share.id, SyncItemId::from_bytes([1; 16]));
    // A sender's clock a little ahead is fine.
    let mut ahead = op();
    ahead.issued_ms = NOW + CLOCK_SLACK_MS;
    ahead.expires_ms = ahead.issued_ms + 60_000;
    assert!(admit(&ahead, ME, NOW, &Seen::default(), &shares).is_ok());
}

#[test]
fn each_rule_refuses_on_its_own() {
    let shares = shares();
    let seen = Seen::default();
    let refused = |change: &dyn Fn(&mut RemoteOp)| {
        let mut op = op();
        change(&mut op);
        admit(&op, ME, NOW, &seen, &shares).unwrap_err()
    };
    assert_eq!(
        refused(&|op| op.to = DeviceId::from_bytes([3; 32])),
        "op.misrouted"
    );
    assert_eq!(refused(&|op| op.expires_ms = op.issued_ms), "op.lifetime");
    assert_eq!(
        refused(&|op| op.expires_ms = op.issued_ms + MAX_LIFETIME_MS + 1),
        "op.lifetime"
    );
    assert_eq!(
        refused(&|op| {
            op.issued_ms = i64::MIN;
            op.expires_ms = i64::MAX;
        }),
        "op.lifetime"
    );
    assert_eq!(
        refused(&|op| {
            op.issued_ms = NOW + CLOCK_SLACK_MS + 1;
            op.expires_ms = op.issued_ms + 1_000;
        }),
        "op.from_future"
    );
    assert_eq!(refused(&|op| op.expires_ms = NOW), "op.expired");
    assert_eq!(
        refused(&|op| op.share = SyncItemId::from_bytes([7; 16])),
        "op.no_share"
    );
    // Unshared: the record stays, operations do not reach it.
    assert_eq!(
        refused(&|op| op.share = SyncItemId::from_bytes([2; 16])),
        "op.no_share"
    );
    let mut seen = Seen::default();
    seen.insert(op().id, op().expires_ms).unwrap();
    assert_eq!(
        admit(&op(), ME, NOW, &seen, &shares).unwrap_err(),
        "op.replayed"
    );
}

#[test]
fn seen_operations_are_kept_until_they_cannot_run_any_more() {
    let mut seen = Seen::default();
    let id = OpId::from_bytes([1; 16]);
    seen.insert(id, NOW).unwrap();
    assert!(seen.contains(id));
    // Expired, but a clock that goes back by the slack would still take it: kept.
    seen.prune(NOW + CLOCK_SLACK_MS - 1);
    assert!(seen.contains(id));
    seen.prune(NOW + CLOCK_SLACK_MS);
    assert!(!seen.contains(id));
    assert!(seen.is_empty());

    // Full: new operations wait, none is forgotten early.
    for n in 0..MAX_SEEN {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
        seen.insert(OpId::from_bytes(bytes), NOW).unwrap();
    }
    assert_eq!(seen.len(), MAX_SEEN);
    assert_eq!(
        seen.insert(OpId::from_bytes([0xff; 16]), NOW),
        Err("op.busy")
    );
    // The same ID again changes nothing and is not refused.
    assert_eq!(seen.insert(OpId::from_bytes([0; 16]), NOW + 5), Ok(()));
    assert_eq!(seen.iter().len(), MAX_SEEN);
}

#[test]
fn paths_follow_this_devices_name_rules() {
    assert!(local_path::<Linux>("").unwrap().is_none());
    assert_eq!(
        local_path::<Linux>("Ảnh/2026").unwrap().unwrap().as_str(),
        "Ảnh/2026"
    );
    for (bad, code) in [
        ("/etc", "path.separator"),
        ("a/../b", "path.dot_segment"),
        ("a//b", "path.empty_name"),
        (".cpfs-root", "path.reserved_app_name"),
        (".cpfs-trash/x", "path.reserved_app_name"),
    ] {
        assert_eq!(local_path::<Linux>(bad).unwrap_err(), code, "{bad}");
    }
    // What Linux allows, Windows may not.
    assert!(local_path::<Linux>("a:b").is_ok());
    assert_eq!(
        local_path::<Windows>("a:b").unwrap_err(),
        "path.forbidden_character"
    );
    assert_eq!(
        local_path::<Windows>("CON").unwrap_err(),
        "path.windows_device"
    );
}

#[test]
fn what_others_see_of_a_share_is_never_its_path() {
    let share = &shares()[0];
    let info = share.info();
    assert_eq!(
        (info.id, info.label.as_str(), info.perms),
        (share.id, "s1", share.perms)
    );
    assert_eq!(op().kind.code(), "list");
}

#[test]
fn errors_have_stable_codes_and_classes() {
    use cpfs_browse::BrowseError;
    use cpfs_channel::ChannelError;
    use cpfs_core_types::{Classify, ErrorClass};
    use cpfs_identity_crypto::CryptoError;
    let all = [
        (
            BrowseError::Malformed,
            "browse.malformed",
            ErrorClass::Rejected,
        ),
        (BrowseError::Limit, "browse.limit", ErrorClass::Rejected),
        (
            BrowseError::Mismatch,
            "browse.mismatch",
            ErrorClass::Rejected,
        ),
        (
            BrowseError::MissingKey,
            "browse.missing_key",
            ErrorClass::Retryable,
        ),
        (
            BrowseError::TrustBehind,
            "browse.trust_behind",
            ErrorClass::Retryable,
        ),
    ];
    for (error, code, class) in all {
        assert_eq!((error.code(), error.class()), (code, class));
        assert_eq!(error.to_string(), code);
    }
    let crypto = BrowseError::from(CryptoError::Domain);
    assert_eq!(
        (crypto.code(), crypto.class()),
        (CryptoError::Domain.code(), CryptoError::Domain.class())
    );
    let channel = BrowseError::from(ChannelError::Malformed);
    assert_eq!(
        (channel.code(), channel.class()),
        (
            ChannelError::Malformed.code(),
            ChannelError::Malformed.class()
        )
    );
}
