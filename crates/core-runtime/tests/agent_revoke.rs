#![cfg(test)]
#![cfg(target_os = "linux")]
//! Revocation and the trust heartbeat (ADR-005 §2, §5), with three agents against the real depot
//! on loopback: a revoked device is shut out and the item key moves on without it; a device that
//! hears nothing from the root for 72 hours stops, and resumes once the root vouches again.
use cpfs_channel::{
    Channel, Connector, DepotClient, Host, HttpClient, NetConfig, NetProfile,
    proto::{Signer, Verifier},
};
use cpfs_core_runtime::{
    Agent, RuntimeError, init_root, load_or_create_identity, parse_agent_config, public_hex,
};
use cpfs_core_types::{Clock, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_depot::{Depot, Gate, Limits, Store as DepotStore, serve};
use cpfs_identity_crypto::Identity;
use cpfs_transfer::keywrap_name;
use std::{fs, io::Write, path::Path, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch};

const HOST: &str = "depot.example.org";
const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

fn clock() -> Arc<dyn Clock> {
    fake()
}

fn fake() -> Arc<FakeClock> {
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
async fn server(root: &Identity, time: Arc<dyn Clock>) -> (u16, watch::Sender<bool>) {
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
        clock: time,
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

struct Fleet3 {
    _base: tempfile::TempDir,
    port: u16,
    _stop: watch::Sender<bool>,
    root_id: Identity,
    root: Agent,
    phone: Agent,
    configs: Vec<cpfs_core_runtime::AgentConfig>,
    time: Arc<FakeClock>,
}

/// Root (ubuntu), phone (android) and laptop (windows), all admitted, sharing one clock.
async fn three() -> (Fleet3, Agent) {
    let base = tempfile::tempdir().unwrap();
    let root_id = load_or_create_identity(&base.path().join("root/state")).unwrap();
    let root_hex = public_hex(&root_id.public());
    let depot_key = Identity::from_secrets([9; 32], [10; 32]);
    let time = fake();
    let shared: Arc<dyn Clock> = time.clone();
    let (port, stop) = server(&root_id, shared.clone()).await;
    let configs: Vec<_> = [
        ("root", "ubuntu"),
        ("phone", "android"),
        ("laptop", "windows"),
    ]
    .iter()
    .map(|(name, kind)| {
        parse_agent_config(&config(base.path(), name, kind, &depot_key, &root_hex)).unwrap()
    })
    .collect();
    for c in &configs {
        init_root(c).unwrap();
    }
    let mut root = Agent::start_with(configs[0].clone(), route(port), shared.clone())
        .await
        .unwrap();
    for (c, kind) in configs[1..]
        .iter()
        .zip([DeviceKind::Android, DeviceKind::Windows])
    {
        let id = load_or_create_identity(&c.state_dir).unwrap();
        root.admit(id.public(), kind).await.unwrap();
    }
    let phone = Agent::start_with(configs[1].clone(), route(port), shared.clone())
        .await
        .unwrap();
    let laptop = Agent::start_with(configs[2].clone(), route(port), shared)
        .await
        .unwrap();
    (
        Fleet3 {
            _base: base,
            port,
            _stop: stop,
            root_id,
            root,
            phone,
            configs,
            time,
        },
        laptop,
    )
}

async fn settle(agents: &mut [&mut Agent]) {
    for _ in 0..20 {
        let mut busy = false;
        for a in agents.iter_mut() {
            busy |= a.round().await.unwrap();
        }
        if !busy {
            return;
        }
    }
    panic!("no convergence");
}

fn put(dir: &Path, name: &str, text: &str) {
    fs::File::create_new(dir.join(name))
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn a_revoked_device_is_shut_out_and_the_key_moves_on() {
    let (mut f, mut laptop) = three().await;
    put(&f.configs[2].item_root, "from laptop.txt", "old content");
    settle(&mut [&mut f.root, &mut f.phone, &mut laptop]).await;
    let laptop_id = laptop.device().device_id();
    // Only the root revokes, and never itself.
    assert!(f.phone.revoke(laptop_id).await.is_err());
    assert!(f.root.revoke(f.root_id.public().device_id()).await.is_err());
    f.root.revoke(laptop_id).await.unwrap();
    // The depot refuses the laptop from now on.
    assert!(laptop.round().await.is_err());
    // The key of epoch 2 is wrapped to the phone and the root, never to the laptop.
    let control = client(f.port, &f.root_id);
    let wrapped = |device| keywrap_name(ITEM, 2, device).unwrap();
    assert!(control.get(&wrapped(laptop_id), None).await.is_err());
    assert!(
        control
            .get(&wrapped(f.phone.device().device_id()), None)
            .await
            .is_ok()
    );
    // The others go on: old content stays, new content flows under the new key.
    put(&f.configs[1].item_root, "after.txt", "new content");
    settle(&mut [&mut f.root, &mut f.phone]).await;
    let root_tree = fs::read_to_string(f.configs[0].item_root.join("after.txt")).unwrap();
    assert_eq!(root_tree, "new content");
    assert!(f.configs[1].item_root.join("from laptop.txt").exists());
    assert!(f.root.findings().is_empty() && f.phone.findings().is_empty());
    // A restarted phone starts on the newest key.
    drop(f.phone);
    let shared: Arc<dyn Clock> = f.time.clone();
    let mut phone = Agent::start_with(f.configs[1].clone(), route(f.port), shared)
        .await
        .unwrap();
    put(&f.configs[1].item_root, "later.txt", "later");
    settle(&mut [&mut f.root, &mut phone]).await;
    assert!(f.configs[0].item_root.join("later.txt").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn without_the_root_for_72_hours_devices_stop_until_it_vouches_again() {
    let (mut f, _laptop) = three().await;
    assert!(f.phone.round().await.is_ok());
    // Six hours on, the root signs a new head; the phone takes it.
    f.time.advance(Duration::from_secs(7 * 3600)).unwrap();
    f.root.round().await.unwrap();
    assert!(f.phone.round().await.is_ok());
    // Then the root is silent for 73 hours.
    f.time.advance(Duration::from_secs(73 * 3600)).unwrap();
    assert_eq!(f.phone.round().await, Err(RuntimeError::TrustStale));
    // Once it runs again, it vouches and the phone resumes.
    f.root.round().await.unwrap();
    assert!(f.phone.round().await.is_ok());
}
