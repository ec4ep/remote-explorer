#![cfg(test)]
//! A target carries out an operation only when every rule of ADR-010 §3 holds.
use cpfs_browse::{
    BlobRef, CLOCK_SLACK_MS, MAX_LIFETIME_MS, MAX_SEEN, MAX_SEEN_PER_DEVICE, MAX_TRANSFER, OpId,
    OpKind, Perms, RemoteOp, Seen, Share, Stamp, admit, local_child, local_path, timely,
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
    let share = admit(&op(), ME, NOW, &Seen::default(), &shares)
        .unwrap()
        .unwrap();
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
    seen.insert(op().from, op().id, op().expires_ms, NOW)
        .unwrap();
    assert_eq!(
        admit(&op(), ME, NOW, &seen, &shares).unwrap_err(),
        "op.replayed"
    );
    // The same ID from another device is that device's own operation.
    let copied = RemoteOp {
        from: DeviceId::from_bytes([9; 32]),
        ..op()
    };
    assert!(admit(&copied, ME, NOW, &seen, &shares).is_ok());
}

#[test]
fn time_and_address_are_checked_before_anything_is_remembered() {
    assert_eq!(timely(&op(), ME, NOW), Ok(()));
    let mut late = op();
    late.expires_ms = NOW;
    assert_eq!(timely(&late, ME, NOW), Err("op.expired"));
    let mut elsewhere = op();
    elsewhere.to = DeviceId::from_bytes([3; 32]);
    assert_eq!(timely(&elsewhere, ME, NOW), Err("op.misrouted"));
}

fn numbered(n: usize) -> OpId {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
    OpId::from_bytes(bytes)
}

#[test]
fn seen_operations_are_kept_until_they_cannot_run_any_more() {
    let mut seen = Seen::default();
    let a = DeviceId::from_bytes([1; 32]);
    let id = OpId::from_bytes([1; 16]);
    seen.insert(a, id, NOW, NOW).unwrap();
    assert!(seen.contains(a, id));
    assert!(seen.contains_id(id));
    assert!(!seen.contains(DeviceId::from_bytes([2; 32]), id));
    // Expired, but a clock that goes back by the slack would still take it: kept.
    seen.prune(NOW + CLOCK_SLACK_MS - 1);
    assert!(seen.contains(a, id));
    seen.prune(NOW + CLOCK_SLACK_MS);
    assert!(!seen.contains(a, id));
    assert!(!seen.contains_id(id));
    assert!(seen.is_empty());

    // An expiry far ahead is kept no longer than an operation may live.
    seen.insert(a, id, i64::MAX, NOW).unwrap();
    seen.prune(NOW + MAX_LIFETIME_MS + 2 * CLOCK_SLACK_MS);
    assert!(seen.is_empty());

    // One device that floods waits alone; the others go on.
    for n in 0..MAX_SEEN_PER_DEVICE {
        seen.insert(a, numbered(n), NOW, NOW).unwrap();
    }
    assert_eq!(
        seen.insert(a, OpId::from_bytes([0xff; 16]), NOW, NOW),
        Err("op.busy")
    );
    // The same operation again changes nothing and is not refused.
    assert_eq!(seen.insert(a, numbered(0), NOW + 5, NOW), Ok(()));
    let b = DeviceId::from_bytes([2; 32]);
    assert_eq!(seen.insert(b, numbered(0), NOW, NOW), Ok(()));
    // Full altogether: everyone waits.
    let mut device = 3u8;
    while seen.len() < MAX_SEEN {
        let sender = DeviceId::from_bytes([device; 32]);
        for n in 0..MAX_SEEN_PER_DEVICE.min(MAX_SEEN - seen.len()) {
            seen.insert(sender, numbered(n), NOW, NOW).unwrap();
        }
        device += 1;
    }
    assert_eq!(seen.iter().len(), MAX_SEEN);
    assert_eq!(
        seen.insert(DeviceId::from_bytes([0xee; 32]), numbered(1), NOW, NOW),
        Err("op.busy")
    );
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
    // A short-name alias could open the marker or the app trash on Windows.
    for alias in ["CPFS-R~1", "a/CPFS-T~1", "PROGRA~1/x"] {
        assert_eq!(
            local_path::<Windows>(alias).unwrap_err(),
            "path.short_name",
            "{alias}"
        );
    }
    assert!(local_path::<Windows>("Ảnh ~ cũ").is_ok());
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

#[test]
fn changes_need_the_modify_permission_and_a_size_that_fits() {
    let mut shares = shares();
    let seen = Seen::default();
    let with = |kind: OpKind| RemoteOp { kind, ..op() };
    let delete = with(OpKind::Delete {
        path: "a".into(),
        expect: Stamp::default(),
    });
    assert_eq!(
        admit(&delete, ME, NOW, &seen, &shares).unwrap_err(),
        "op.not_permitted"
    );
    // Reading never needs it.
    let download = with(OpKind::Download {
        path: "a".into(),
        expect: None,
    });
    assert!(admit(&download, ME, NOW, &seen, &shares).is_ok());
    shares[0].perms.modify = true;
    assert!(admit(&delete, ME, NOW, &seen, &shares).is_ok());
    let upload = |size| {
        with(OpKind::Upload {
            dir: String::new(),
            name: "a".into(),
            blob: BlobRef {
                size,
                sha256: [0; 32],
            },
        })
    };
    assert!(admit(&upload(MAX_TRANSFER), ME, NOW, &seen, &shares).is_ok());
    assert_eq!(
        admit(&upload(MAX_TRANSFER + 1), ME, NOW, &seen, &shares).unwrap_err(),
        "op.too_large"
    );
}

#[test]
fn a_new_entry_is_one_name_in_a_valid_folder() {
    assert_eq!(local_child::<Linux>("", "a.txt").unwrap().as_str(), "a.txt");
    assert_eq!(
        local_child::<Linux>("Ảnh/2026", "b").unwrap().as_str(),
        "Ảnh/2026/b"
    );
    for (dir, name, code) in [
        ("", "a/b", "path.separator"),
        ("", "", "path.empty_name"),
        ("", "..", "path.dot_segment"),
        ("", ".cpfs-trash", "path.reserved_app_name"),
        ("../x", "a", "path.dot_segment"),
    ] {
        assert_eq!(
            local_child::<Linux>(dir, name).unwrap_err(),
            code,
            "{dir} {name}"
        );
    }
    assert_eq!(
        local_child::<Windows>("", "a?").unwrap_err(),
        "path.forbidden_character"
    );
}

#[test]
fn a_new_item_needs_no_share_and_attaching_needs_its_permission() {
    let mut shares = shares();
    let seen = Seen::default();
    let with = |kind: OpKind| RemoteOp { kind, ..op() };
    let create = with(OpKind::CreateItem {
        label: "Ảnh".into(),
    });
    assert_eq!(admit(&create, ME, NOW, &seen, &[]), Ok(None));
    let attach = with(OpKind::Attach {
        item: SyncItemId::from_bytes([8; 16]),
        path: "a".into(),
    });
    assert_eq!(
        admit(&attach, ME, NOW, &seen, &shares).unwrap_err(),
        "op.not_permitted"
    );
    // Modify does not give attach, attach does not give modify.
    shares[0].perms.modify = true;
    assert_eq!(
        admit(&attach, ME, NOW, &seen, &shares).unwrap_err(),
        "op.not_permitted"
    );
    shares[0].perms = Perms {
        modify: false,
        attach: true,
    };
    assert!(admit(&attach, ME, NOW, &seen, &shares).unwrap().is_some());
    let mkdir = with(OpKind::Mkdir {
        dir: String::new(),
        name: "x".into(),
    });
    assert_eq!(
        admit(&mkdir, ME, NOW, &seen, &shares).unwrap_err(),
        "op.not_permitted"
    );
    assert_eq!(create.kind.code(), "create_item");
    assert_eq!(attach.kind.code(), "attach");
    assert!(!create.kind.modifies() && !attach.kind.modifies());
}
