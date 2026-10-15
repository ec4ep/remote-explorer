#![cfg(test)]
#![cfg(target_os = "linux")]
//! The whole stack on one machine: the real depot server on loopback (signed requests, signed
//! replies, its namespace rules), the trust root publishing the trust list and the item key,
//! a member joining through the depot, and both syncing real temporary directories. The depot
//! never refuses a write: the object layout fits its namespaces.
use cpfs_channel::{
    Connector, DepotClient, Host, HttpClient, NetConfig, NetProfile,
    proto::{Signer, Verifier},
};
use cpfs_core_runtime::{
    Fleet, Hub, Link, LinuxDisk, Member, fetch_item_key, follow_trust, publish_item_key,
    publish_trust_list,
};
use cpfs_core_types::{DeviceId, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_depot::{Depot, Gate, Limits, LogLine, Store as DepotStore, serve};
use cpfs_identity_crypto::{
    EpochKey, Identity, Member as TrustMember, MemberStatus, PublicIdentity, Scope, TrustState,
};
use cpfs_index::Store;
use cpfs_platform_adapters::guarded_fs::GuardedRoot;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch};

const HOST: &str = "depot.example.org";
const NOW: i64 = 1_760_000_000_000;
const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

fn identity(n: u8) -> Identity {
    Identity::from_secrets([n; 32], [n + 100; 32])
}

struct Device(Identity);
impl Signer for Device {
    fn device(&self) -> DeviceId {
        self.0.public().device_id()
    }
    fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message)
    }
}
struct Pinned(PublicIdentity);
impl Verifier for Pinned {
    fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        self.0.verify(message, signature).is_ok()
    }
}

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        WallTime::new(NOW, 25_200).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ))
}

struct Server {
    port: u16,
    depot_key: PublicIdentity,
    log: Arc<Mutex<Vec<(u16, String)>>>,
    _stop: watch::Sender<bool>,
}

async fn start(root: &Identity) -> Server {
    let log = Arc::new(Mutex::new(Vec::new()));
    let sink = log.clone();
    let key = identity(50);
    let depot_key = key.public();
    let depot = Arc::new(Depot {
        store: Arc::new(DepotStore::in_memory(root.public().device_id(), u64::MAX).unwrap()),
        // No rate limit here: the fake clock never refills a bucket.
        gate: Gate::new(
            HOST,
            root.public(),
            Limits {
                per_second: 1e9,
                burst: 1e9,
            },
        ),
        clock: clock(),
        log: Some(Box::new(move |line: &LogLine<'_>| {
            sink.lock()
                .unwrap()
                .push((line.status, line.route.to_owned()));
        })),
        key,
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, shutdown) = watch::channel(false);
    tokio::spawn(serve(listener, depot, shutdown));
    Server {
        port,
        depot_key,
        log,
        _stop: stop,
    }
}

impl Server {
    fn client(&self, who: &Identity) -> DepotClient<HttpClient> {
        let config = NetConfig::new(NetProfile::Open, None).unwrap();
        let http = HttpClient::new(Connector::loopback(&config, self.port).unwrap(), clock());
        let secrets = who.export_secrets();
        let copy = Identity::from_secrets(
            secrets[..32].try_into().unwrap(),
            secrets[32..].try_into().unwrap(),
        );
        DepotClient::new(
            http,
            Host::parse(HOST).unwrap(),
            Arc::new(Device(copy)),
            Arc::new(Pinned(self.depot_key.clone())),
            clock(),
        )
    }
}

fn put(path: &Path, text: &str) {
    fs::File::create_new(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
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

struct Side {
    root: PathBuf,
    store: Store,
    fleet: Fleet,
    member: Member<DepotClient<HttpClient>, LinuxDisk>,
}

fn side(
    base: &Path,
    name: &str,
    server: &Server,
    who: &Identity,
    kind: DeviceKind,
    fleet: Fleet,
) -> Side {
    let root = base.join(name).join("root");
    let state = base.join(name).join("state");
    let trash = base.join(name).join("home/.local/share/Trash");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(trash.parent().unwrap()).unwrap();
    let guarded = GuardedRoot::init(&root, std::slice::from_ref(&root), ITEM).unwrap();
    let bin = guarded.open_trash(&trash).unwrap();
    let store = Store::open(&state).unwrap();
    let secrets = who.export_secrets();
    let copy = Identity::from_secrets(
        secrets[..32].try_into().unwrap(),
        secrets[32..].try_into().unwrap(),
    );
    let link = Link::new(server.client(who), copy, ITEM, 1);
    let member = Member::open(
        link,
        LinuxDisk::new(guarded, bin, kind),
        who.public().device_id(),
        kind,
        &store,
    )
    .unwrap();
    Side {
        root,
        store,
        fleet,
        member,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn two_devices_sync_through_the_real_depot() {
    let base = tempfile::tempdir().unwrap();
    let (root, windows) = (identity(1), identity(2));
    let server = start(&root).await;
    let root_client = server.client(&root);
    let (ubuntu_kind, windows_kind) = (DeviceKind::Ubuntu, DeviceKind::Windows);

    // The trust root admits both devices and creates the item key.
    let mut root_fleet = Fleet::new(root.public(), TrustState::for_root(&root));
    root_fleet.set_hub(ITEM, 1, root.public().device_id());
    let mut members: Vec<TrustMember> = [(&root, ubuntu_kind), (&windows, windows_kind)]
        .iter()
        .map(|(id, kind)| TrustMember {
            public: id.public(),
            kind: *kind,
            status: MemberStatus::Active,
        })
        .collect();
    members.sort_by(|x, y| {
        x.public
            .device_id()
            .as_bytes()
            .cmp(y.public.device_id().as_bytes())
    });
    publish_trust_list(&root_client, &root, &mut root_fleet, &members)
        .await
        .unwrap();
    let key = EpochKey::generate(root.public().device_id(), Scope::Item(ITEM), 1).unwrap();
    root_fleet.add_key(Scope::Item(ITEM), 1, key);
    publish_item_key(&root_client, &root, &root_fleet, ITEM, 1, &windows.public())
        .await
        .unwrap();

    // The other device joins through the depot.
    let windows_client = server.client(&windows);
    let mut windows_fleet = Fleet::new(root.public(), TrustState::for_public_root(root.public()));
    windows_fleet.set_hub(ITEM, 1, root.public().device_id());
    assert_eq!(
        follow_trust(&windows_client, &mut windows_fleet).await,
        Ok(1)
    );
    assert_eq!(
        fetch_item_key(&windows_client, &windows, &mut windows_fleet, ITEM, 1, 1).await,
        Ok(true)
    );

    let hub_state = base.path().join("hub");
    fs::create_dir(&hub_state).unwrap();
    let mut hub_store = Store::open(&hub_state).unwrap();
    let devices = [
        (root.public().device_id(), ubuntu_kind),
        (windows.public().device_id(), windows_kind),
    ];
    let mut hub = Hub::new(
        server.client(&root),
        identity(1),
        ITEM,
        1,
        1,
        &devices,
        &hub_store,
    )
    .unwrap();
    let mut sides = [
        side(
            base.path(),
            "ubuntu",
            &server,
            &root,
            ubuntu_kind,
            root_fleet,
        ),
        side(
            base.path(),
            "windows",
            &server,
            &windows,
            windows_kind,
            windows_fleet,
        ),
    ];
    let clock = clock();
    fs::create_dir(sides[0].root.join("Tài liệu")).unwrap();
    put(&sides[0].root.join("Tài liệu/báo cáo.txt"), "nội dung");
    put(&sides[1].root.join("from windows.txt"), "hello");
    let mut settled = false;
    for _ in 0..20 {
        let mut busy = false;
        for n in 0..sides.len() {
            let s = &mut sides[n];
            busy |= s
                .member
                .sync(&mut s.store, &s.fleet, &*clock)
                .await
                .unwrap();
            // The hub reads with the root's view of the fleet.
            let round = hub.round(&mut hub_store, &sides[0].fleet, &*clock).await;
            busy |= round.unwrap().events > 0;
        }
        if !busy {
            settled = true;
            break;
        }
    }
    assert!(settled, "no convergence");
    assert_eq!(tree(&sides[0].root), tree(&sides[1].root));
    assert_eq!(
        tree(&sides[1].root).get("Tài liệu/báo cáo.txt"),
        Some(&Some("nội dung".to_owned()))
    );
    let refused: Vec<_> = server
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|(status, _)| *status == 401 || *status == 403)
        .cloned()
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
}
