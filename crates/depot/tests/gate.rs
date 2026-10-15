#![cfg(test)]
//! After a restart the depot rebuilds membership from the stored trust lists, in order: members
//! still get in, a device revoked before the restart stays out.
use cpfs_channel::proto::{Auth, Digest, ObjectName, Signed};
use cpfs_core_types::{DeviceKind, FakeClock, MonoTime, WallTime};
use cpfs_depot::{Gate, Limits, Request, Store};
use cpfs_identity_crypto::{Identity, Member, MemberStatus, TrustState, sign_trust_list};
use std::time::Duration;

const HOST: &str = "depot.example.org";
const NOW: i64 = 1_760_000_000_000;

fn member(id: &Identity, kind: DeviceKind, status: MemberStatus) -> Member {
    Member {
        public: id.public(),
        kind,
        status,
    }
}

fn sorted(mut members: Vec<Member>) -> Vec<Member> {
    members.sort_by(|x, y| {
        x.public
            .device_id()
            .as_bytes()
            .cmp(y.public.device_id().as_bytes())
    });
    members
}

fn header(who: &Identity, nonce: u8) -> String {
    let message = Signed {
        host: HOST,
        method: "GET",
        target: "/v1/list",
        body: &Digest::of(b""),
        range: "",
        sha256: "",
        ts_ms: NOW,
        nonce: &[nonce; 16],
    }
    .bytes();
    Auth {
        device: who.public().device_id(),
        ts_ms: NOW,
        nonce: [nonce; 16],
        sig: who.sign(&message),
    }
    .header()
}

#[test]
fn membership_is_rebuilt_from_the_stored_lists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("depot.db");
    let (root, a, b) = (
        Identity::generate().unwrap(),
        Identity::generate().unwrap(),
        Identity::generate().unwrap(),
    );
    let clock = FakeClock::new(
        WallTime::new(NOW, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    );
    {
        let store = Store::open(&path, root.public().device_id(), u64::MAX).unwrap();
        let gate = Gate::new(HOST, root.public(), Limits::default());
        let mut trust = TrustState::for_root(&root);
        // Lists 1..=11, so name order (tl-10 < tl-2) differs from number order.
        for n in 1..=11u64 {
            let b_status = if n == 11 {
                MemberStatus::Revoked
            } else {
                MemberStatus::Active
            };
            let kind = DeviceKind::Windows;
            let list = sign_trust_list(
                &root,
                &trust,
                &sorted(vec![
                    member(&root, DeviceKind::Ubuntu, MemberStatus::Active),
                    member(&a, kind, MemberStatus::Active),
                    member(&b, DeviceKind::Android, b_status),
                ]),
            )
            .unwrap();
            trust.apply(&list).unwrap();
            let name = ObjectName::parse(&format!("trust/tl-{n}")).unwrap();
            gate.check_create(root.public().device_id(), &name, &list, NOW)
                .unwrap();
            store
                .create(root.public().device_id(), &name, &list)
                .unwrap();
            gate.accept_trust_list(&list).unwrap();
        }
    }
    let store = Store::open(&path, root.public().device_id(), u64::MAX).unwrap();
    let gate = Gate::new(HOST, root.public(), Limits::default());
    let auth = |who: &Identity, nonce| {
        let request = Request {
            method: "GET",
            target: "/v1/list",
            range: "",
            sha256: "",
        };
        gate.authenticate(
            &store,
            &clock,
            &request,
            &Digest::of(b""),
            Some(&header(who, nonce)),
        )
    };
    // Before loading, only the pinned root is known.
    assert!(auth(&a, 1).is_err());
    gate.load(&store).unwrap();
    assert_eq!(auth(&a, 2), Ok(a.public().device_id()));
    assert!(auth(&b, 3).is_err(), "revoked before the restart");
    assert_eq!(auth(&root, 4), Ok(root.public().device_id()));
    // The next list must follow the last one loaded.
    let stale = ObjectName::parse("trust/tl-11").unwrap();
    assert!(
        gate.check_create(root.public().device_id(), &stale, b"x", NOW)
            .is_err()
    );
}
