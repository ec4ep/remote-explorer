#![cfg(test)]
#![cfg(target_os = "linux")]
//! Shares and remote listings between two agents through the real depot on loopback (ADR-010
//! §1-§3): the root shares folders, the phone sees its summary, asks for listings and gets them;
//! every refusal leaves the disk untouched and every object of an operation leaves the depot.
use cpfs_browse::{EntryKind, OpId, OpKind, Perms, Stamp, op_name, xfer_name};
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

/// Rounds of both remote loops, phone first, until `op` is finished. Content is sealed on a
/// thread beside the rounds (D62): a few short pauses let it finish.
async fn until_finished(t: &mut Two, op: OpId) -> OpState {
    for _ in 0..400 {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        t.phone.remote_round().await.unwrap();
        t.root.remote_round().await.unwrap();
        t.phone.remote_round().await.unwrap();
        let state = t.phone.remote().unwrap().op(op).unwrap().state;
        if !matches!(
            state,
            OpState::Queued | OpState::Sent | OpState::Sending | OpState::Receiving { .. }
        ) {
            return state;
        }
    }
    panic!("no answer");
}

#[tokio::test(flavor = "current_thread")]
async fn the_phone_browses_what_the_root_shares() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let remote = t.root.remote().unwrap();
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
    let summaries = t.phone.remote().unwrap().summaries();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].0, root_device);
    let labels: Vec<_> = summaries[0]
        .1
        .shares
        .iter()
        .map(|s| (s.id, s.label.as_str()))
        .collect();
    assert_eq!(labels, [(docs_id, "Tài liệu"), (ITEM, "Sync")]);
    assert!(t.phone.remote().unwrap().status().following);

    // A listing: asked once even when asked twice, answered, cached; no marker in it.
    let phone = t.phone.remote().unwrap();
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
    t.root.remote().unwrap().unshare(docs_id).unwrap();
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
        t.root
            .remote()
            .unwrap()
            .share(&docs, "Docs", Perms::default()),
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
        .unwrap()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    let root_device = t.root_id.public().device_id();
    let phone = t.phone.remote().unwrap();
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
        .unwrap()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    t.root.remote_round().await.unwrap();
    let root_device = t.root_id.public().device_id();
    let phone = t.phone.remote().unwrap();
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
    assert_eq!(phone.remote().unwrap().op(op), None);
    // The root starts again: same shares, one summary on the depot.
    drop(t.root);
    let mut root = Agent::start_with(t.configs[0].clone(), route(t.port), shared)
        .await
        .unwrap();
    assert_eq!(root.remote().unwrap().shares()[0].id, docs_id);
    root.remote_round().await.unwrap();
    let summaries = control
        .list(&cpfs_browse::summary_prefix(root_device).unwrap(), None)
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    phone.remote_round().await.unwrap();
    assert_eq!(
        phone.remote().unwrap().summaries()[0].1.shares[0].id,
        docs_id
    );
}

#[tokio::test(flavor = "current_thread")]
async fn labels_and_permissions_change_and_reach_the_others() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let remote = t.root.remote().unwrap();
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
    let seen = &t.phone.remote().unwrap().summaries()[0].1.shares[0];
    assert_eq!((seen.label.as_str(), seen.perms), ("Giấy tờ", modify));
    // The local UI cannot queue without end, nor send a path no device takes.
    let phone = t.phone.remote().unwrap();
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
        .unwrap()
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
    assert_eq!(t.root.remote().unwrap().status().refused, 1);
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
        .unwrap()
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
        .unwrap()
        .update_share(docs_id, Some("Mới"), None)
        .unwrap();
    t.root.remote_round().await.unwrap();
    // The phone has not followed that list yet: the summary waits, the older one stays.
    t.phone.remote_round().await.unwrap();
    assert_eq!(
        t.phone.remote().unwrap().summaries()[0].1.shares[0].label,
        "Docs"
    );
    t.phone.round().await.unwrap();
    t.phone.remote_round().await.unwrap();
    assert_eq!(
        t.phone.remote().unwrap().summaries()[0].1.shares[0].label,
        "Mới"
    );
    assert_eq!(t.phone.remote().unwrap().status().refused, 0);
}

#[tokio::test(flavor = "current_thread")]
async fn answers_leave_the_depot_once_their_operation_can_never_run_again() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let docs_id = t
        .root
        .remote()
        .unwrap()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    let root_device = t.root_id.public().device_id();
    let (op, _) = t
        .phone
        .remote()
        .unwrap()
        .ask_list(root_device, docs_id, "")
        .unwrap();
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

/// The stamp of `name` in the root of `share` on the root device, as a listing shows it.
async fn stamp_of(t: &mut Two, share: SyncItemId, dir: &str, name: &str) -> Stamp {
    let root_device = t.root_id.public().device_id();
    let (op, _) = t
        .phone
        .remote()
        .unwrap()
        .ask_list(root_device, share, dir)
        .unwrap();
    assert_eq!(until_finished(t, op).await, OpState::Listed);
    t.phone
        .remote()
        .unwrap()
        .cached(root_device, share, dir)
        .unwrap()
        .listed
        .entries
        .into_iter()
        .find(|e| e.name == name)
        .unwrap()
        .stamp
}

#[tokio::test(flavor = "current_thread")]
async fn the_phone_changes_a_share_it_may_change() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let modify = Perms {
        modify: true,
        attach: false,
    };
    let share = t
        .root
        .remote()
        .unwrap()
        .share(&docs, "Docs", modify)
        .unwrap();
    let root_device = t.root_id.public().device_id();
    let phone = t.phone.remote().unwrap();
    let ask = |kind| phone.ask(root_device, share, kind).unwrap();

    let op = ask(OpKind::Mkdir {
        dir: String::new(),
        name: "Mới".into(),
    });
    let OpState::Done(Some(made)) = until_finished(&mut t, op).await else {
        panic!("folder not made");
    };
    assert_eq!((made.name.as_str(), made.kind), ("Mới", EntryKind::Dir));
    assert!(docs.join("Mới").is_dir());
    let op = ask(OpKind::Mkdir {
        dir: String::new(),
        name: "Mới".into(),
    });
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("fs.exists".into())
    );

    // A rename only of the version the phone saw; never over an existing entry.
    let seen = stamp_of(&mut t, share, "", "a.txt").await;
    let stale = Stamp {
        mtime_ns: seen.mtime_ns - 1,
        ..seen
    };
    let rename = |expect, to_name: &str| OpKind::Rename {
        path: "a.txt".into(),
        expect,
        to_dir: "Mới".into(),
        to_name: to_name.into(),
    };
    let op = ask(rename(stale, "b.txt"));
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("op.changed".into())
    );
    let op = ask(rename(seen, "b.txt"));
    let OpState::Done(Some(moved)) = until_finished(&mut t, op).await else {
        panic!("not renamed");
    };
    assert!(!docs.join("a.txt").exists());
    assert_eq!(fs::read_to_string(docs.join("Mới/b.txt")).unwrap(), "aaa");

    // A delete moves to the root's trash; the share's root itself stays.
    let op = ask(OpKind::Delete {
        path: "Mới/b.txt".into(),
        expect: moved.stamp,
    });
    assert_eq!(until_finished(&mut t, op).await, OpState::Done(None));
    assert!(!docs.join("Mới/b.txt").exists());
    let trash = &t.configs[0].home_trash;
    assert_eq!(
        fs::read_to_string(trash.join("files/b.txt")).unwrap(),
        "aaa"
    );
    let op = ask(OpKind::Delete {
        path: String::new(),
        expect: Stamp::default(),
    });
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("op.share_root".into())
    );

    // The root keeps a log of what was done to it, listings left out.
    let audit = t.root.remote().unwrap().audit();
    let kinds: Vec<_> = audit
        .iter()
        .map(|a| (a.op.kind.code(), a.outcome.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("mkdir", "done"),
            ("mkdir", "fs.exists"),
            ("rename", "op.changed"),
            ("rename", "done"),
            ("delete", "done"),
            ("delete", "op.share_root"),
        ]
    );
    assert!(audit.iter().all(|a| a.op.from == t.phone.device_id()));
    // Kept across a restart.
    drop(phone);
    drop(t.root);
    let shared: Arc<dyn Clock> = t.time.clone();
    let root = Agent::start_with(t.configs[0].clone(), route(t.port), shared)
        .await
        .unwrap();
    assert_eq!(root.remote().unwrap().audit(), audit);
}

#[tokio::test(flavor = "current_thread")]
async fn changes_need_the_modify_permission() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    let share = t
        .root
        .remote()
        .unwrap()
        .share(&docs, "Docs", Perms::default())
        .unwrap();
    let root_device = t.root_id.public().device_id();
    let op = t
        .phone
        .remote()
        .unwrap()
        .ask(
            root_device,
            share,
            OpKind::Mkdir {
                dir: String::new(),
                name: "x".into(),
            },
        )
        .unwrap();
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("op.not_permitted".into())
    );
    assert!(!docs.join("x").exists());
    // Reading needs no more than sharing.
    let op = t
        .phone
        .remote()
        .unwrap()
        .ask(
            root_device,
            share,
            OpKind::Download {
                path: "a.txt".into(),
                expect: None,
            },
        )
        .unwrap();
    assert_eq!(until_finished(&mut t, op).await, OpState::Ready { size: 3 });
    assert_eq!(
        t.phone.remote().unwrap().ask(
            root_device,
            share,
            OpKind::Upload {
                dir: String::new(),
                name: "x".into(),
                blob: cpfs_browse::BlobRef {
                    size: 1,
                    sha256: [0; 32]
                }
            }
        ),
        Err("op.kind")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn files_move_both_ways_through_the_depot() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    // Larger than one part of the UI and one chunk of a transfer.
    let big: Vec<u8> = (0..5 * 1024 * 1024 + 17)
        .map(|i| (i * 7 % 251) as u8)
        .collect();
    fs::File::create_new(docs.join("big.bin"))
        .unwrap()
        .write_all(&big)
        .unwrap();
    let modify = Perms {
        modify: true,
        attach: false,
    };
    let share = t
        .root
        .remote()
        .unwrap()
        .share(&docs, "Docs", modify)
        .unwrap();
    let root_device = t.root_id.public().device_id();
    let phone = t.phone.remote().unwrap();

    // A download, read back by the UI part after part.
    let seen = stamp_of(&mut t, share, "", "big.bin").await;
    let op = phone
        .ask(
            root_device,
            share,
            OpKind::Download {
                path: "big.bin".into(),
                expect: Some(seen),
            },
        )
        .unwrap();
    let size = big.len() as u64;
    assert_eq!(until_finished(&mut t, op).await, OpState::Ready { size });
    let mut got = Vec::new();
    for part in 0.. {
        let (bytes, whole) = phone.file_part(op, part).unwrap();
        assert_eq!(whole, size);
        got.extend(bytes);
        if got.len() as u64 == size {
            break;
        }
    }
    assert_eq!(got, big);
    assert_eq!(phone.file_part(op, 9), Err("op.part"));
    assert!(phone.release_file(op));
    assert_eq!(phone.file_part(op, 0), Err("op.no_file"));
    // A folder is no file.
    let op = phone
        .ask(
            root_device,
            share,
            OpKind::Download {
                path: "sub".into(),
                expect: None,
            },
        )
        .unwrap();
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("fs.not_a_file".into())
    );

    // An upload, from the UI part after part, written as a new file on the root.
    let op = phone
        .begin_upload(root_device, share, "sub", "lên.txt", 11)
        .unwrap();
    assert_eq!(
        phone.op(op).unwrap().state,
        OpState::Preparing {
            received: 0,
            size: 11
        }
    );
    assert_eq!(phone.upload_part(op, 0, b"hello"), Ok(5));
    assert_eq!(phone.upload_part(op, 0, b"again"), Err("op.offset"));
    assert_eq!(phone.upload_part(op, 5, b" world!"), Err("op.too_large"));
    assert_eq!(phone.upload_part(op, 5, b" world"), Ok(11));
    let OpState::Done(Some(placed)) = until_finished(&mut t, op).await else {
        panic!("not uploaded");
    };
    assert_eq!(placed.name, "lên.txt");
    assert_eq!(
        fs::read_to_string(docs.join("sub/lên.txt")).unwrap(),
        "hello world"
    );
    // The phone's content left the depot with the answer; never over an existing file.
    let control = client(t.port, &t.root_id, t.time.clone());
    let me = t.phone.device_id();
    assert_eq!(
        control
            .get(&xfer_name(me, op).unwrap(), None)
            .await
            .unwrap_err(),
        ChannelError::NotFound
    );
    let op = phone
        .begin_upload(root_device, share, "sub", "lên.txt", 2)
        .unwrap();
    phone.upload_part(op, 0, b"no").unwrap();
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("fs.exists".into())
    );
    assert_eq!(
        fs::read_to_string(docs.join("sub/lên.txt")).unwrap(),
        "hello world"
    );
    assert_eq!(
        phone.begin_upload(root_device, share, "", "x", cpfs_browse::MAX_TRANSFER + 1),
        Err("op.too_large")
    );
    // The root's served content leaves the depot once the download can never run again.
    let late =
        u64::try_from(cpfs_core_runtime::TRANSFER_LIFETIME_MS + 2 * cpfs_browse::CLOCK_SLACK_MS)
            .unwrap();
    t.time.advance(Duration::from_millis(late)).unwrap();
    t.root.remote_round().await.unwrap();
    let left = control
        .list(&cpfs_browse::xfer_prefix(root_device).unwrap(), None)
        .await
        .unwrap();
    assert!(left.is_empty());
    assert_eq!(t.root.remote().unwrap().status().transfers, 0);
}

/// A summary name that does not open never sets this device's count: one made up at the top of
/// the range would otherwise overflow it (review of S2, finding 4).
#[tokio::test(flavor = "current_thread")]
async fn a_made_up_summary_never_sets_the_count() {
    let t = two().await;
    let root_device = t.root_id.public().device_id();
    let control = client(t.port, &t.root_id, t.time.clone());
    let junk = cpfs_browse::summary_name(root_device, u64::MAX).unwrap();
    control.create(&junk, b"not a summary").await.unwrap();
    drop(t.root);
    let shared: Arc<dyn Clock> = t.time.clone();
    let mut root = Agent::start_with(t.configs[0].clone(), route(t.port), shared)
        .await
        .unwrap();
    root.remote_round().await.unwrap();
    let mine = control
        .list(&cpfs_browse::summary_prefix(root_device).unwrap(), None)
        .await
        .unwrap();
    // The junk is gone with the earlier summaries; the new one has a small number.
    assert_eq!(mine.len(), 1);
    assert_ne!(mine[0].name, junk);
    assert!(root.remote_error().is_none());
}

/// Rounds of both agents, sync and remote, until neither has anything left to do.
async fn settle(t: &mut Two) {
    for _ in 0..30 {
        let mut busy = false;
        busy |= t.root.round().await.unwrap();
        t.root.remote_round().await.unwrap();
        busy |= t.phone.round().await.unwrap();
        t.phone.remote_round().await.unwrap();
        let pending = t.root.extra_status().iter().any(|s| s.pending > 0)
            || t.phone.extra_status().iter().any(|s| s.pending > 0);
        if !busy && !pending {
            return;
        }
    }
    panic!("no convergence");
}

#[tokio::test(flavor = "current_thread")]
async fn the_root_makes_an_item_and_both_devices_sync_it() {
    let mut t = two().await;
    let root_remote = t.root.remote().unwrap();
    let (item, op) = root_remote.create_item("Ảnh").unwrap();
    assert_eq!(op, None);
    assert!(
        root_remote
            .items()
            .iter()
            .any(|i| i.id == item && i.label == "Ảnh")
    );
    // The configured item is listed too, under its folder's name.
    assert_eq!(root_remote.items()[0].id, ITEM);
    // A folder on each side; the root's has a photo already.
    let here = t.base.path().join("root/Anh");
    let there = t.base.path().join("phone/Anh");
    fs::create_dir_all(&here).unwrap();
    fs::create_dir_all(&there).unwrap();
    put(&here.join("x.jpg"), "photo");
    root_remote.attach(item, &here).unwrap();
    assert_eq!(root_remote.attach(item, &here), Err("item.attached"));
    settle(&mut t).await;
    // The phone learned the item from the root's summary, and attaches its folder.
    let phone_remote = t.phone.remote().unwrap();
    assert!(phone_remote.items().iter().any(|i| i.id == item));
    assert_eq!(
        phone_remote.attach(item, &t.configs[1].item_root),
        Err("item.overlaps_sync_root")
    );
    phone_remote.attach(item, &there).unwrap();
    settle(&mut t).await;
    assert_eq!(fs::read_to_string(there.join("x.jpg")).unwrap(), "photo");
    put(&there.join("y.jpg"), "from phone");
    settle(&mut t).await;
    assert_eq!(
        fs::read_to_string(here.join("y.jpg")).unwrap(),
        "from phone"
    );
    // Both summaries say who syncs the item.
    let holders = phone_remote.holders(item);
    assert!(holders.contains(&t.phone.device_id()) && holders.contains(&t.root.device_id()));
    assert!(t.phone.extra_status().iter().all(|s| s.findings.is_empty()));
    // The configured item still syncs as before.
    put(&t.configs[0].item_root.join("main.txt"), "main");
    settle(&mut t).await;
    assert_eq!(
        fs::read_to_string(t.configs[1].item_root.join("main.txt")).unwrap(),
        "main"
    );
    // Detached on the phone: its folder stays as it is and no longer follows.
    phone_remote.detach(item).unwrap();
    assert_eq!(phone_remote.detach(item), Err("item.not_attached"));
    put(&here.join("z.jpg"), "late");
    settle(&mut t).await;
    assert!(!there.join("z.jpg").exists());
    assert!(there.join("x.jpg").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn a_member_asks_the_root_for_an_item_and_attaches_a_folder_there() {
    let mut t = two().await;
    let phone_remote = t.phone.remote().unwrap();
    let (item, op) = phone_remote.create_item("Tài liệu").unwrap();
    let op = op.unwrap();
    assert_eq!(until_finished(&mut t, op).await, OpState::Done(None));
    let root_remote = t.root.remote().unwrap();
    assert!(
        root_remote
            .items()
            .iter()
            .any(|i| i.id == item && i.label == "Tài liệu")
    );
    // The root shares a folder that others may attach items in.
    let docs = docs(t.base.path());
    let attach = Perms {
        modify: false,
        attach: true,
    };
    let share = root_remote.share(&docs, "Docs", attach).unwrap();
    let root_device = t.root_id.public().device_id();
    let ask = |path: &str| {
        phone_remote
            .ask(
                root_device,
                share,
                OpKind::Attach {
                    item,
                    path: path.into(),
                },
            )
            .unwrap()
    };
    let op = ask("a.txt");
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("fs.not_a_directory".into())
    );
    let op = ask("");
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("op.share_root".into())
    );
    let op = ask("sub");
    assert_eq!(until_finished(&mut t, op).await, OpState::Done(None));
    assert_eq!(root_remote.attached()[0].0, item);
    // The phone's own folder of it; the root's file reaches it.
    let mine = t.base.path().join("phone/Docs");
    fs::create_dir_all(&mine).unwrap();
    phone_remote.attach(item, &mine).unwrap();
    settle(&mut t).await;
    assert_eq!(fs::read_to_string(mine.join("b.txt")).unwrap(), "bb");
    // The attached folder is now a root of its own inside the share: seen, never entered.
    let (op, _) = phone_remote.ask_list(root_device, share, "sub").unwrap();
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("fs.nested_root".into())
    );
    // Only the root makes items.
    let op = root_remote.ask(
        t.phone.device_id(),
        share,
        OpKind::CreateItem { label: "x".into() },
    );
    let op = op.unwrap();
    for _ in 0..3 {
        t.root.remote_round().await.unwrap();
        t.phone.remote_round().await.unwrap();
    }
    t.root.remote_round().await.unwrap();
    assert_eq!(
        root_remote.op(op).unwrap().state,
        OpState::Refused("op.not_root".into())
    );
}

#[tokio::test(flavor = "current_thread")]
async fn extra_items_survive_a_restart_and_their_keys_move_on_at_a_revocation() {
    let mut t = two().await;
    let root_remote = t.root.remote().unwrap();
    let (item, _) = root_remote.create_item("Nhạc").unwrap();
    let here = t.base.path().join("root/Nhac");
    fs::create_dir_all(&here).unwrap();
    put(&here.join("a.mp3"), "la la");
    root_remote.attach(item, &here).unwrap();
    settle(&mut t).await;
    let there = t.base.path().join("phone/Nhac");
    fs::create_dir_all(&there).unwrap();
    t.phone.remote().unwrap().attach(item, &there).unwrap();
    settle(&mut t).await;
    assert!(there.join("a.mp3").exists());
    // Both start again: same items, same folders.
    drop(root_remote);
    drop(t.root);
    drop(t.phone);
    let shared: Arc<dyn Clock> = t.time.clone();
    t.root = Agent::start_with(t.configs[0].clone(), route(t.port), shared.clone())
        .await
        .unwrap();
    t.phone = Agent::start_with(t.configs[1].clone(), route(t.port), shared)
        .await
        .unwrap();
    put(&here.join("b.mp3"), "after restart");
    settle(&mut t).await;
    assert_eq!(
        fs::read_to_string(there.join("b.mp3")).unwrap(),
        "after restart"
    );
    // Revoking the phone moves the item's key on, wrapped only to the root.
    let phone_device = t.phone.device_id();
    t.root.revoke(phone_device).await.unwrap();
    let control = client(t.port, &t.root_id, t.time.clone());
    let wrap = |epoch, device| cpfs_transfer::keywrap_name(item, epoch, device).unwrap();
    assert!(
        control
            .get(&wrap(2, t.root.device_id()), None)
            .await
            .is_ok()
    );
    assert!(control.get(&wrap(2, phone_device), None).await.is_err());
    t.root.round().await.unwrap();
    assert!(t.root.extra_status().iter().all(|s| s.findings.is_empty()));
    // What the phone left of the remote features goes from the depot with the root's next
    // rounds; nothing of sync is touched (D61).
    let summaries =
        cpfs_channel::proto::Prefix::parse(&format!("dev/{phone_device}/browse/")).unwrap();
    let all = cpfs_channel::proto::Prefix::parse(&format!("dev/{phone_device}/")).unwrap();
    let before = control.list(&all, None).await.unwrap();
    assert!(!control.list(&summaries, None).await.unwrap().is_empty());
    for _ in 0..3 {
        t.root.remote_round().await.unwrap();
    }
    assert!(control.list(&summaries, None).await.unwrap().is_empty());
    let after = control.list(&all, None).await.unwrap();
    let remote_parts = ["/browse/", "/ops/", "/opres/", "/xfer/"];
    assert!(
        after
            .iter()
            .all(|e| !remote_parts.iter().any(|p| e.name.as_str().contains(p)))
    );
    // Sync objects of the phone stay as they were.
    let sync = |list: &Vec<cpfs_channel::proto::Entry>| {
        list.iter()
            .filter(|e| e.name.as_str().contains("/i/"))
            .map(|e| e.name.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(sync(&after), sync(&before));
}

/// What the security review of S3 found, each refused now.
#[tokio::test(flavor = "current_thread")]
async fn what_the_security_review_found_is_refused() {
    let mut t = two().await;
    let docs = docs(t.base.path());
    // A folder holding another root never moves with it (F2).
    fs::create_dir_all(docs.join("box/nest")).unwrap();
    put(&docs.join("box/nest/.cpfs-root"), "someone else");
    let modify = Perms {
        modify: true,
        attach: false,
    };
    let root_remote = t.root.remote().unwrap();
    let share = root_remote.share(&docs, "Docs", modify).unwrap();
    let seen = stamp_of(&mut t, share, "", "box").await;
    let root_device = t.root_id.public().device_id();
    let phone = t.phone.remote().unwrap();
    let op = phone
        .ask(
            root_device,
            share,
            OpKind::Rename {
                path: "box".into(),
                expect: seen,
                to_dir: String::new(),
                to_name: "moved".into(),
            },
        )
        .unwrap();
    assert_eq!(
        until_finished(&mut t, op).await,
        OpState::Refused("fs.nested_root".into())
    );
    assert!(docs.join("box/nest").exists());
    // A folder holding the agent's state is never changed from elsewhere (F2).
    let home = t.base.path().join("root");
    assert_eq!(
        root_remote.share(&home, "Home", modify),
        Err("share.holds_state")
    );
    let home_id = root_remote.share(&home, "Home", Perms::default()).unwrap();
    assert_eq!(
        root_remote.update_share(home_id, None, Some(modify)),
        Err("share.holds_state")
    );
    // Nothing that cannot be sealed is queued (F6).
    assert_eq!(
        phone.ask(
            root_device,
            share,
            OpKind::List {
                dir: "a".repeat(40_000)
            }
        ),
        Err("path.path_too_long")
    );
    // One device's downloads wait in a short queue; beyond it they are refused, the rest
    // all come (F1).
    for n in 0..9 {
        put(&docs.join(format!("f{n}.txt")), &format!("file {n}"));
    }
    let ops: Vec<OpId> = (0..9)
        .map(|n| {
            phone
                .ask(
                    root_device,
                    share,
                    OpKind::Download {
                        path: format!("f{n}.txt"),
                        expect: None,
                    },
                )
                .unwrap()
        })
        .collect();
    let mut states = Vec::new();
    for op in &ops {
        states.push(until_finished(&mut t, *op).await);
    }
    let busy = states
        .iter()
        .filter(|s| **s == OpState::Refused("op.busy".into()))
        .count();
    let ready = states
        .iter()
        .filter(|s| matches!(s, OpState::Ready { .. }))
        .count();
    assert_eq!((busy, ready), (1, 8), "{states:?}");
}
