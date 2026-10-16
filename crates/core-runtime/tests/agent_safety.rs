#![cfg(test)]
#![cfg(target_os = "linux")]
//! What the security review of R4/R5 asked for, with agents against real depots on loopback:
//! a device never goes back to an older trust list, the root never creates a second item key,
//! a key file others can read or a crash left incomplete is refused, and a device runs only as
//! the kind the root admitted.
use cpfs_channel::{
    Channel, Connector, DepotClient, Host, HttpClient, NetConfig, NetProfile,
    proto::{ObjectName, Signer, Verifier},
};
use cpfs_core_runtime::{
    Agent, DEVICE_KEY, Fleet, UI_TOKEN, fetch_item_key, follow_trust, init_root,
    load_or_create_identity, load_or_create_ui_token, parse_agent_config, public_hex,
    publish_item_key,
};
use cpfs_core_types::{Clock, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_depot::{Depot, Gate, Limits, Store as DepotStore, serve};
use cpfs_identity_crypto::{Identity, Member, MemberStatus, TrustState, sign_trust_list};
use cpfs_transfer::keywrap_name;
use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch};

const HOST: &str = "depot.example.org";
const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

fn clock() -> Arc<dyn Clock> {
    Arc::new(FakeClock::new(
        WallTime::new(1_760_000_000_000, 25_200).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ))
}

fn route(port: u16) -> Connector {
    let open = NetConfig::new(NetProfile::Open, None).unwrap();
    Connector::loopback(&open, port).unwrap()
}

/// The config file of one device. The ubuntu one names its proxy; the test hands every agent a
/// loopback route to the depot instead.
fn config(base: &Path, name: &str, kind: &str, depot: &Identity, root: &str) -> String {
    let dir = base.join(name);
    fs::create_dir_all(dir.join("Sync")).unwrap();
    fs::create_dir_all(dir.join("home/.local/share")).unwrap();
    format!(
        "kind = {kind}\nstate_dir = {}\ndepot_host = {HOST}\ndepot_key = {}\n{net}\n\
         root = {root}\nitem = {ITEM}\nitem_root = {}\nhome_trash = {}\n",
        dir.join("state").display(),
        public_hex(&depot.public()),
        dir.join("Sync").display(),
        dir.join("home/.local/share/Trash").display(),
        net = if kind == "ubuntu" {
            "proxy = http://proxy.invalid:3128"
        } else {
            ""
        },
    )
}

/// A depot server on loopback that pins `root`; the port to reach it.
async fn server(root: &Identity) -> (u16, watch::Sender<bool>) {
    let depot = Arc::new(Depot {
        store: Arc::new(DepotStore::in_memory(root.public().device_id(), u64::MAX).unwrap()),
        gate: Gate::new(
            HOST,
            root.public(),
            Limits {
                per_second: 1e9,
                burst: 1e9,
            },
        ),
        clock: clock(),
        log: None,
        key: Identity::from_secrets([9; 32], [10; 32]),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, shutdown) = watch::channel(false);
    tokio::spawn(serve(listener, depot, shutdown));
    (port, stop)
}

struct Signs(Identity);
impl Signer for Signs {
    fn device(&self) -> cpfs_core_types::DeviceId {
        self.0.public().device_id()
    }
    fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message)
    }
}
struct Pins(cpfs_identity_crypto::PublicIdentity);
impl Verifier for Pins {
    fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        self.0.verify(message, signature).is_ok()
    }
}

fn client(port: u16, who: &Identity) -> DepotClient<HttpClient> {
    DepotClient::new(
        HttpClient::new(route(port), clock()),
        Host::parse(HOST).unwrap(),
        Arc::new(Signs(who.duplicate())),
        Arc::new(Pins(Identity::from_secrets([9; 32], [10; 32]).public())),
        clock(),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn trust_never_goes_back_and_the_item_key_is_never_made_twice() {
    let base = tempfile::tempdir().unwrap();
    let root_state = base.path().join("root/state");
    let root_id = load_or_create_identity(&root_state).unwrap();
    let root_hex = public_hex(&root_id.public());
    let depot_key = Identity::from_secrets([9; 32], [10; 32]);
    let (port, _stop) = server(&root_id).await;
    let root_config = parse_agent_config(&config(
        base.path(),
        "root",
        "ubuntu",
        &depot_key,
        &root_hex,
    ))
    .unwrap();
    let phone_text = config(base.path(), "phone", "android", &depot_key, &root_hex);
    let phone_config = parse_agent_config(&phone_text).unwrap();
    init_root(&root_config).unwrap();
    init_root(&phone_config).unwrap();
    let mut root = Agent::start_with(root_config.clone(), route(port), clock())
        .await
        .unwrap();
    let phone_id = load_or_create_identity(&phone_config.state_dir).unwrap();
    root.admit(phone_id.public(), DeviceKind::Android)
        .await
        .unwrap();
    let phone = Agent::start_with(phone_config.clone(), route(port), clock())
        .await
        .unwrap();
    assert_eq!(phone.trust_version(), 2);
    drop(phone);

    // A second depot shows only a first list (and the phone's item key): the phone keeps the
    // newer list it already applied.
    let (port2, _stop2) = server(&root_id).await;
    // An older list, validly signed, that already lets the phone in (so this depot serves it).
    let mut older = vec![
        Member {
            public: root_id.public(),
            kind: DeviceKind::Ubuntu,
            status: MemberStatus::Active,
        },
        Member {
            public: phone_id.public(),
            kind: DeviceKind::Android,
            status: MemberStatus::Active,
        },
    ];
    older.sort_by_key(|m| *m.public.device_id().as_bytes());
    let first = sign_trust_list(&root_id, &TrustState::for_root(&root_id), &older).unwrap();
    client(port2, &root_id)
        .create(&ObjectName::parse("trust/tl-1").unwrap(), &first)
        .await
        .unwrap();
    let mut keys = Fleet::new(root_id.public(), TrustState::for_root(&root_id));
    keys.set_hub(ITEM, 1, root_id.public().device_id());
    follow_trust(&client(port, &root_id), &mut keys)
        .await
        .unwrap();
    assert!(
        fetch_item_key(&client(port, &root_id), &root_id, &mut keys, ITEM, 1, 1)
            .await
            .unwrap()
    );
    publish_item_key(
        &client(port2, &root_id),
        &root_id,
        &keys,
        ITEM,
        1,
        &phone_id.public(),
    )
    .await
    .unwrap();
    let phone = Agent::start_with(phone_config.clone(), route(port2), clock())
        .await
        .unwrap();
    assert_eq!(phone.trust_version(), 2, "rolled back to the depot's list");
    // That depot has no fleet key for it: it syncs, the remote features stay off, never on an
    // older key (ADR-010 §4).
    assert_eq!(phone.fleet_epoch(), 0);
    drop(phone);

    // The phone runs only as what it was admitted as.
    let as_windows =
        parse_agent_config(&phone_text.replace("kind = android", "kind = windows")).unwrap();
    let refused = Agent::start_with(as_windows, route(port), clock())
        .await
        .err()
        .unwrap();
    assert!(refused.contains("admitted as android"), "{refused}");

    // The root's own wrap disappears from the depot: the root refuses to make a second key.
    drop(root);
    let wrap = keywrap_name(ITEM, 1, root_id.public().device_id()).unwrap();
    let control = client(port, &root_id);
    let digest = control.get(&wrap, None).await.unwrap().digest;
    control.delete(&wrap, digest).await.unwrap();
    let refused = Agent::start_with(root_config, route(port), clock())
        .await
        .err()
        .unwrap();
    assert!(refused.contains("missing from the depot"), "{refused}");
}

#[test]
fn device_keys_others_can_read_or_cut_short_are_refused() {
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("state");
    let id = load_or_create_identity(&dir).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join(DEVICE_KEY)), 0o600);
    assert_eq!(load_or_create_identity(&dir).unwrap().public(), id.public());
    fs::set_permissions(dir.join(DEVICE_KEY), fs::Permissions::from_mode(0o644)).unwrap();
    let error = load_or_create_identity(&dir).err().unwrap();
    assert!(error.contains("readable by others"), "{error}");
    let short = base.path().join("short");
    fs::create_dir(&short).unwrap();
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options
        .open(short.join(DEVICE_KEY))
        .unwrap()
        .write_all(&[1; 10])
        .unwrap();
    let error = load_or_create_identity(&short).err().unwrap();
    assert!(error.contains("not a complete key"), "{error}");
}

/// The local UI's token: created once, private like the device key, the same on every start;
/// one others can read, or one that is not a token, is refused (SPEC-control-api CA1).
#[test]
fn the_ui_token_is_private_and_stable() {
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("state");
    let token = load_or_create_ui_token(&dir).unwrap();
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join(UI_TOKEN)), 0o600);
    assert_eq!(load_or_create_ui_token(&dir).unwrap(), token);
    assert_ne!(
        load_or_create_ui_token(&base.path().join("other")).unwrap(),
        token
    );
    fs::set_permissions(dir.join(UI_TOKEN), fs::Permissions::from_mode(0o640)).unwrap();
    let error = load_or_create_ui_token(&dir).err().unwrap();
    assert!(
        error.contains("readable by others") && error.contains(UI_TOKEN),
        "{error}"
    );
    let bad = base.path().join("bad");
    fs::create_dir(&bad).unwrap();
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options
        .open(bad.join(UI_TOKEN))
        .unwrap()
        .write_all(b"not hex")
        .unwrap();
    let error = load_or_create_ui_token(&bad).err().unwrap();
    assert!(error.contains("not a token"), "{error}");
}
