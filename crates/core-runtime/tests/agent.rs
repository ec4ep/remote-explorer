#![cfg(test)]
#![cfg(target_os = "linux")]
//! Two agents from their configuration files against the real depot on loopback: the root
//! starts the fleet and the item, a new device is refused until the root admits it by its
//! public key, then both sync.
use cpfs_channel::{Connector, NetConfig, NetProfile};
use cpfs_core_runtime::{
    Agent, init_root, load_or_create_identity, parse_agent_config, public_hex,
};
use cpfs_core_types::{Clock, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_depot::{Depot, Gate, Limits, Store as DepotStore, serve};
use cpfs_identity_crypto::Identity;
use std::{collections::BTreeMap, fs, io::Write, path::Path, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch};

const HOST: &str = "depot.example.org";
const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

fn clock() -> Arc<dyn Clock> {
    Arc::new(FakeClock::new(
        WallTime::new(1_760_000_000_000, 25_200).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ))
}

fn tree(root: &Path) -> BTreeMap<String, Option<String>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().into_string().unwrap();
            if name.starts_with(".cpfs") {
                continue;
            }
            let path = format!("{prefix}{name}");
            if e.file_type().unwrap().is_dir() {
                out.insert(path.clone(), None);
                stack.push((e.path(), format!("{path}/")));
            } else {
                out.insert(path, Some(fs::read_to_string(e.path()).unwrap()));
            }
        }
    }
    out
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

#[tokio::test(flavor = "current_thread")]
async fn a_device_joins_when_the_root_admits_it_and_then_syncs() {
    let base = tempfile::tempdir().unwrap();
    // The root's key exists before its config: the owner reads its public half first.
    let root_state = base.path().join("root/state");
    let root_id = load_or_create_identity(&root_state).unwrap();
    let root_hex = public_hex(&root_id.public());
    let depot_key = Identity::from_secrets([9; 32], [10; 32]);
    let depot = Arc::new(Depot {
        store: Arc::new(DepotStore::in_memory(root_id.public().device_id(), u64::MAX).unwrap()),
        gate: Gate::new(
            HOST,
            root_id.public(),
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
    let (_stop, shutdown) = watch::channel(false);
    tokio::spawn(serve(listener, depot, shutdown));

    let root_config_text = config(base.path(), "root", "ubuntu", &depot_key, &root_hex);
    let root_config = parse_agent_config(&root_config_text).unwrap();
    let phone_config = parse_agent_config(&config(
        base.path(),
        "phone",
        "android",
        &depot_key,
        &root_hex,
    ))
    .unwrap();
    init_root(&root_config).unwrap();
    init_root(&phone_config).unwrap();
    let mut root = Agent::start_with(root_config.clone(), route(port), clock())
        .await
        .unwrap();
    // Not admitted yet: the depot does not know this device.
    let refused = Agent::start_with(phone_config.clone(), route(port), clock())
        .await
        .err()
        .unwrap();
    assert!(refused.contains("trust lists"), "{refused}");
    let phone_id = load_or_create_identity(&phone_config.state_dir).unwrap();
    assert_eq!(
        root.admit(phone_id.public(), DeviceKind::Android).await,
        Ok(2)
    );
    let mut phone = Agent::start_with(phone_config.clone(), route(port), clock())
        .await
        .unwrap();
    assert_eq!(phone.device(), phone_id.public());

    fs::File::create_new(root_config.item_root.join("ghi chú.txt"))
        .unwrap()
        .write_all(b"from the root")
        .unwrap();
    fs::create_dir(phone_config.item_root.join("Ảnh")).unwrap();
    let mut settled = false;
    for _ in 0..20 {
        let busy = phone.round().await.unwrap() | root.round().await.unwrap();
        if !busy {
            settled = true;
            break;
        }
    }
    assert!(settled, "no convergence");
    assert_eq!(tree(&root_config.item_root), tree(&phone_config.item_root));
    assert_eq!(tree(&phone_config.item_root).len(), 2);
    assert!(root.findings().is_empty() && phone.findings().is_empty());
    assert_eq!((root.pending(), phone.pending()), (0, 0));
    // Only the root admits.
    assert!(
        phone
            .admit(root_id.public(), DeviceKind::Windows)
            .await
            .is_err()
    );
    // A root configured as anything but the Ubuntu machine does not start.
    let windows_root = root_config_text
        .replace("kind = ubuntu", "kind = windows")
        .replace("proxy = http://proxy.invalid:3128", "");
    let refused = Agent::start_with(
        parse_agent_config(&windows_root).unwrap(),
        route(port),
        clock(),
    )
    .await
    .err()
    .unwrap();
    assert!(refused.contains("Ubuntu"), "{refused}");
    // A restarted root takes its item key back from the depot.
    drop(root);
    let mut root = Agent::start_with(root_config, route(port), clock())
        .await
        .unwrap();
    assert!(!root.round().await.unwrap());
}
