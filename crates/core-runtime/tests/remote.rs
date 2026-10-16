#![cfg(test)]
#![cfg(target_os = "linux")]
//! Shares and remote listings between two agents through the real depot on loopback (ADR-010
//! §1-§3): the root shares folders, the phone sees its summary, asks for listings and gets them;
//! every refusal leaves the disk untouched and every object of an operation leaves the depot.
use cpfs_browse::{EntryKind, OpId, Perms, op_name};
use cpfs_channel::{
    Channel, ChannelError, Connector, DepotClient, Host, HttpClient, NetConfig, NetProfile,
    proto::{Signer, Verifier},
};
use cpfs_core_runtime::{
    Agent, LIST_LIFETIME_MS, OpState, init_root, load_or_create_identity, parse_agent_config,
    public_hex,
};
use cpfs_core_types::{Clock, DeviceId, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_depot::{Depot, Gate, Limits, Store as DepotStore, serve};
use cpfs_identity_crypto::Identity;
use std::{fs, io::Write, os::unix::fs::symlink, path::Path, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch};

const HOST: &str = "depot.example.org";
const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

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
    fn device(&self) -> DeviceId {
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

fn client(port: u16, who: &Identity, time: Arc<dyn Clock>) -> DepotClient<HttpClient> {
    DepotClient::new(
        HttpClient::new(route(port), time.clone()),
        Host::parse(HOST).unwrap(),
        Arc::new(Signs(who.duplicate())),
        Arc::new(Pins(Identity::from_secrets([9; 32], [10; 32]).public())),
        time,
    )
}

struct Two {
    base: tempfile::TempDir,
    port: u16,
    _stop: watch::Sender<bool>,
    root_id: Identity,
    root: Agent,
    phone: Agent,
    configs: Vec<cpfs_core_runtime::AgentConfig>,
    time: Arc<FakeClock>,
}

/// The root (ubuntu) and an admitted phone (android), sharing one clock.
async fn two() -> Two {
    let base = tempfile::tempdir().unwrap();
    let root_id = load_or_create_identity(&base.path().join("root/state")).unwrap();
    let root_hex = public_hex(&root_id.public());
    let depot_key = Identity::from_secrets([9; 32], [10; 32]);
    let time = fake();
    let shared: Arc<dyn Clock> = time.clone();
    let (port, stop) = server(&root_id, shared.clone()).await;
    let configs: Vec<_> = [("root", "ubuntu"), ("phone", "android")]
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
    let phone_id = load_or_create_identity(&configs[1].state_dir).unwrap();
    root.admit(phone_id.public(), DeviceKind::Android)
        .await
        .unwrap();
    let phone = Agent::start_with(configs[1].clone(), route(port), shared)
        .await
        .unwrap();
    Two {
        base,
        port,
        _stop: stop,
        root_id,
        root,
        phone,
        configs,
        time,
    }
}

fn put(path: &Path, text: &str) {
    fs::File::create_new(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

/// Folders and files the root shares: plain, nested, a symlink and another item's root.
fn docs(base: &Path) -> std::path::PathBuf {
    let docs = base.join("root/Docs");
    fs::create_dir_all(docs.join("sub")).unwrap();
    fs::create_dir_all(docs.join("inner")).unwrap();
    put(&docs.join("a.txt"), "aaa");
    put(&docs.join("sub/b.txt"), "bb");
    put(&docs.join("inner/.cpfs-root"), "another");
    symlink("/etc", docs.join("link")).unwrap();
    docs
}

/// Rounds of both remote loops, phone first, until `op` is finished.
async fn until_finished(t: &mut Two, op: OpId) -> OpState {
    for _ in 0..4 {
        t.phone.remote_round().await.unwrap();
        t.root.remote_round().await.unwrap();
        t.phone.remote_round().await.unwrap();
        let state = t.phone.remote().op(op).unwrap().state;
        if !matches!(state, OpState::Queued | OpState::Sent) {
            return state;
        }
    }
    panic!("no answer");
}

#[tokio::test(flavor = "current_thread")]
async fn the_phone_browses_what_the_root_shares() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let remote = t.root.remote();
    let docs_id = remote.share(&docs, " Tài liệu ", Perms::default()).unwrap();
    // The sync root is shared under its item's ID; nothing inside it, nor the state, can be.
    let sync = &t.configs[0].item_root;
    assert_eq!(remote.share(sync, "Sync", Perms::default()).unwrap(), ITEM);
    fs::create_dir_all(sync.join("deep")).unwrap();
    assert_eq!(
        remote.share(&sync.join("deep"), "x", Perms::default()),
        Err("share.inside_sync_root")
    );
    assert_eq!(
        remote.share(&t.configs[0].state_dir, "x", Perms::default()),
        Err("share.inside_state")
    );
    assert_eq!(
        remote.share(&t.base.path().join("nowhere"), "x", Perms::default()),
        Err("share.not_found")
    );
    assert_eq!(
        remote.share(&docs, "  ", Perms::default()),
        Err("share.label")
    );
    // Another item's root keeps its marker: never taken over.
    assert_eq!(
        remote.share(&docs.join("inner"), "x", Perms::default()),
        Err("fs.marker_mismatch")
    );
    assert_eq!(remote.shares().len(), 2);
    assert_eq!(remote.status().shared, 2);

    // The summary reaches the phone: labels and permissions, never paths.
    t.root.remote_round().await.unwrap();
    t.phone.remote_round().await.unwrap();
    let root_device = t.root_id.public().device_id();
    let summaries = t.phone.remote().summaries();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].0, root_device);
    let labels: Vec<_> = summaries[0]
        .1
        .shares
        .iter()
        .map(|s| (s.id, s.label.as_str()))
        .collect();
    assert_eq!(labels, [(docs_id, "Tài liệu"), (ITEM, "Sync")]);
    assert!(t.phone.remote().status().following);

    // A listing: asked once even when asked twice, answered, cached; no marker in it.
    let phone = t.phone.remote();
    let (op, cached) = phone.ask_list(root_device, docs_id, "").unwrap();
    assert_eq!(cached, None);
    assert_eq!(phone.ask_list(root_device, docs_id, "").unwrap().0, op);
    assert_eq!(phone.op(op).unwrap().state, OpState::Queued);
    assert_eq!(until_finished(&mut t, op).await, OpState::Listed);
    let listed = phone.cached(root_device, docs_id, "").unwrap().listed;
    let names: Vec<_> = listed
        .entries
        .iter()
        .map(|e| (e.name.as_str(), e.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("a.txt", EntryKind::File),
            ("inner", EntryKind::Dir),
            ("link", EntryKind::Link),
            ("sub", EntryKind::Dir),
        ]
    );
    assert_eq!(listed.entries[0].stamp.size, 3);
    assert!(!listed.truncated);
    // The operation left the depot once answered.
    let me = t.phone.device_id();
    let control = client(t.port, &t.root_id, t.time.clone());
    assert_eq!(
        control
            .get(&op_name(me, root_device, op).unwrap(), None)
            .await
            .unwrap_err(),
        ChannelError::NotFound
    );
    // The last answer shows at once while a new one is asked.
    let (_, cached) = phone.ask_list(root_device, docs_id, "").unwrap();
    assert_eq!(cached.unwrap().listed, listed);

    // A folder below; then what the root refuses, each with its reason.
    let (op, _) = phone.ask_list(root_device, docs_id, "sub").unwrap();
    assert_eq!(until_finished(&mut t, op).await, OpState::Listed);
    let sub = phone.cached(root_device, docs_id, "sub").unwrap().listed;
    assert_eq!(sub.entries.len(), 1);
    assert_eq!(sub.entries[0].name, "b.txt");
    for (dir, code) in [
        ("../root", "path.dot_segment"),
        (".cpfs-root", "path.reserved_app_name"),
        ("inner", "fs.nested_root"),
        ("link", "fs.symlink"),
        ("missing", "fs.not_found"),
    ] {
        let (op, _) = phone.ask_list(root_device, docs_id, dir).unwrap();
        assert_eq!(
            until_finished(&mut t, op).await,
            OpState::Refused(code.into()),
            "{dir}"
        );
    }
    // Unshared: the folder stays as it was, the summary changes, operations are refused.
    t.root.remote().unshare(docs_id).unwrap();
    assert!(docs.join(".cpfs-root").exists());
    let (op, _) = phone.ask_list(root_device, docs_id, "").unwrap();
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("op.no_share".into())
    );
    let summary = &phone.summaries()[0].1;
    assert_eq!(summary.shares.len(), 1);
    // Shared again: the same ID, from the record and the marker.
    assert_eq!(
        t.root.remote().share(&docs, "Docs", Perms::default()),
        Ok(docs_id)
    );
    assert_eq!(phone.ask_list(me, docs_id, ""), Err("op.to_self"));
}

#[tokio::test(flavor = "current_thread")]
async fn an_operation_nobody_answers_fails_and_leaves_the_depot() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let docs_id = t
        .root
        .remote()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    let root_device = t.root_id.public().device_id();
    let phone = t.phone.remote();
    let (op, _) = phone.ask_list(root_device, docs_id, "").unwrap();
    assert!(t.phone.remote_round().await.unwrap());
    assert_eq!(phone.op(op).unwrap().state, OpState::Sent);
    assert_eq!(phone.status().waiting, 1);
    // The root is away past the operation's lifetime and the clocks' slack.
    let late = u64::try_from(LIST_LIFETIME_MS + cpfs_browse::CLOCK_SLACK_MS).unwrap();
    t.time.advance(Duration::from_millis(late)).unwrap();
    t.phone.remote_round().await.unwrap();
    assert_eq!(
        phone.op(op).unwrap().state,
        OpState::Failed("op.no_answer".into())
    );
    let me = t.phone.device_id();
    let control = client(t.port, &t.root_id, t.time.clone());
    assert_eq!(
        control
            .get(&op_name(me, root_device, op).unwrap(), None)
            .await
            .unwrap_err(),
        ChannelError::NotFound
    );
    // Back now, the root finds nothing left to do.
    t.root.remote_round().await.unwrap();
    assert_eq!(phone.status().waiting, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn a_restarted_agent_keeps_its_shares_and_cleans_up_after_itself() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let docs_id = t
        .root
        .remote()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    t.root.remote_round().await.unwrap();
    let root_device = t.root_id.public().device_id();
    let phone = t.phone.remote();
    let (op, _) = phone.ask_list(root_device, docs_id, "").unwrap();
    t.phone.remote_round().await.unwrap();
    // The phone stops before the answer; the root answers.
    drop(phone);
    drop(t.phone);
    t.root.remote_round().await.unwrap();
    let shared: Arc<dyn Clock> = t.time.clone();
    let mut phone = Agent::start_with(t.configs[1].clone(), route(t.port), shared.clone())
        .await
        .unwrap();
    phone.remote_round().await.unwrap();
    // Its operation from before nobody waits for: gone from the depot.
    let control = client(t.port, &t.root_id, t.time.clone());
    let me = phone.device_id();
    assert_eq!(
        control
            .get(&op_name(me, root_device, op).unwrap(), None)
            .await
            .unwrap_err(),
        ChannelError::NotFound
    );
    assert_eq!(phone.remote().op(op), None);
    // The root starts again: same shares, one summary on the depot.
    drop(t.root);
    let mut root = Agent::start_with(t.configs[0].clone(), route(t.port), shared)
        .await
        .unwrap();
    assert_eq!(root.remote().shares()[0].id, docs_id);
    root.remote_round().await.unwrap();
    let summaries = control
        .list(&cpfs_browse::summary_prefix(root_device).unwrap(), None)
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    phone.remote_round().await.unwrap();
    assert_eq!(phone.remote().summaries()[0].1.shares[0].id, docs_id);
}

#[tokio::test(flavor = "current_thread")]
async fn labels_and_permissions_change_and_reach_the_others() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let remote = t.root.remote();
    let docs_id = remote.share(&docs, "Docs", Perms::default()).unwrap();
    let modify = Perms {
        modify: true,
        attach: false,
    };
    remote
        .update_share(docs_id, Some("Giấy tờ"), Some(modify))
        .unwrap();
    assert_eq!(
        remote.update_share(SyncItemId::from_bytes([1; 16]), None, None),
        Err("share.unknown")
    );
    assert_eq!(
        remote.update_share(docs_id, Some("a\nb"), None),
        Err("share.label")
    );
    assert_eq!(
        remote.unshare(SyncItemId::from_bytes([1; 16])),
        Err("share.unknown")
    );
    t.root.remote_round().await.unwrap();
    t.phone.remote_round().await.unwrap();
    let seen = &t.phone.remote().summaries()[0].1.shares[0];
    assert_eq!((seen.label.as_str(), seen.perms), ("Giấy tờ", modify));
    // The local UI cannot queue without end, nor send a path no device takes.
    let phone = t.phone.remote();
    let root_device = t.root_id.public().device_id();
    for n in 0..64 {
        phone
            .ask_list(root_device, docs_id, &n.to_string())
            .unwrap();
    }
    assert_eq!(phone.ask_list(root_device, docs_id, "x"), Err("op.busy"));
    assert_eq!(
        phone.ask_list(root_device, docs_id, &"a".repeat(32_769)),
        Err("path.path_too_long")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn objects_that_do_not_open_are_refused_and_counted() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    t.root
        .remote()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    t.root.remote_round().await.unwrap();
    let root_device = t.root_id.public().device_id();
    // A member writes under its own name what is no operation at all.
    let phone_id = load_or_create_identity(&t.configs[1].state_dir).unwrap();
    let as_phone = client(t.port, &phone_id, t.time.clone());
    let me = phone_id.public().device_id();
    let junk = op_name(me, root_device, OpId::from_bytes([5; 16])).unwrap();
    as_phone.create(&junk, b"not an envelope").await.unwrap();
    t.root.remote_round().await.unwrap();
    assert_eq!(t.root.remote().status().refused, 1);
    // Nothing answered it.
    let control = client(t.port, &t.root_id, t.time.clone());
    let answers = control
        .list(&cpfs_browse::answered_prefix(root_device).unwrap(), None)
        .await
        .unwrap();
    assert!(answers.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn a_summary_under_a_newer_trust_list_waits_until_the_list_is_followed() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let docs_id = t
        .root
        .remote()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    t.root.remote_round().await.unwrap();
    t.phone.remote_round().await.unwrap();
    // The root admits a third device, then shares under the new list.
    let laptop = Identity::from_secrets([21; 32], [22; 32]);
    t.root
        .admit(laptop.public(), DeviceKind::Windows)
        .await
        .unwrap();
    t.root
        .remote()
        .update_share(docs_id, Some("Mới"), None)
        .unwrap();
    t.root.remote_round().await.unwrap();
    // The phone has not followed that list yet: the summary waits, the older one stays.
    t.phone.remote_round().await.unwrap();
    assert_eq!(t.phone.remote().summaries()[0].1.shares[0].label, "Docs");
    t.phone.round().await.unwrap();
    t.phone.remote_round().await.unwrap();
    assert_eq!(t.phone.remote().summaries()[0].1.shares[0].label, "Mới");
    assert_eq!(t.phone.remote().status().refused, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn answers_leave_the_depot_once_their_operation_can_never_run_again() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let docs_id = t
        .root
        .remote()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    let root_device = t.root_id.public().device_id();
    let (op, _) = t.phone.remote().ask_list(root_device, docs_id, "").unwrap();
    assert_eq!(until_finished(&mut t, op).await, OpState::Listed);
    let control = client(t.port, &t.root_id, t.time.clone());
    let answer = cpfs_browse::result_name(root_device, t.phone.device_id(), op).unwrap();
    assert!(control.get(&answer, None).await.is_ok());
    let late = u64::try_from(LIST_LIFETIME_MS + cpfs_browse::CLOCK_SLACK_MS).unwrap();
    t.time.advance(Duration::from_millis(late)).unwrap();
    t.root.remote_round().await.unwrap();
    assert_eq!(
        control.get(&answer, None).await.unwrap_err(),
        ChannelError::NotFound
    );
}

#[test]
fn remote_errors_keep_their_code_and_class() {
    use cpfs_browse::BrowseError;
    use cpfs_core_runtime::RuntimeError;
    use cpfs_core_types::{Classify, ErrorClass};
    let e = RuntimeError::from(BrowseError::Mismatch);
    assert_eq!(
        (e.code(), e.class()),
        ("browse.mismatch", ErrorClass::Rejected)
    );
    let e = RuntimeError::from(BrowseError::TrustBehind);
    assert_eq!(e.class(), ErrorClass::Retryable);
}
