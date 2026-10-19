#![cfg(test)]
#![cfg(target_os = "linux")]
//! Two members on real temporary directories (Linux disks through the bounded path layer), the
//! hub, and the in-memory depot: what one user does on one disk reaches the other, versions
//! that lose are kept, nothing leaves a trash of its own, and a restart resumes.
use cpfs_channel::{
    Channel, ChannelError,
    memory::{Fault, MemoryChannel, MemoryDepot, Op},
};
use cpfs_core_runtime::{Fleet, Hub, Link, LinuxDisk, Member};
use cpfs_core_types::{DeviceId, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_identity_crypto::{
    EpochKey, Identity, Member as TrustMember, MemberStatus, Scope, TrustState, sign_trust_list,
};
use cpfs_index::Store;
use cpfs_platform_adapters::guarded_fs::GuardedRoot;
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

fn ids() -> [Identity; 2] {
    [
        Identity::from_secrets([1; 32], [2; 32]),
        Identity::from_secrets([3; 32], [4; 32]),
    ]
}
const KINDS: [DeviceKind; 2] = [DeviceKind::Ubuntu, DeviceKind::Windows];

fn fleet() -> Fleet {
    let [root, other] = ids();
    let mut members: Vec<TrustMember> = [&root, &other]
        .iter()
        .zip(KINDS)
        .map(|(id, kind)| TrustMember {
            public: id.public(),
            kind,
            status: MemberStatus::Active,
        })
        .collect();
    members.sort_by(|x, y| {
        x.public
            .device_id()
            .as_bytes()
            .cmp(y.public.device_id().as_bytes())
    });
    let mut trust = TrustState::for_root(&root);
    let list = sign_trust_list(&root, &trust, &members).unwrap();
    trust.apply(&list).unwrap();
    let mut fleet = Fleet::new(root.public(), trust);
    let device = root.public().device_id();
    let key = EpochKey::from_bytes(device, Scope::Item(ITEM), 1, [9; 32]).unwrap();
    fleet.add_key(Scope::Item(ITEM), 1, key);
    fleet.set_hub(ITEM, 1, device);
    fleet
}

fn clock() -> FakeClock {
    FakeClock::new(
        WallTime::new(1_760_000_000_000, 25_200).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    )
}

struct Device {
    root: PathBuf,
    trash: PathBuf,
    state: PathBuf,
    store: Store,
    member: Member<MemoryChannel, LinuxDisk>,
}

fn open_member(
    depot: &MemoryDepot,
    n: usize,
    root: &Path,
    trash: &Path,
    store: &Store,
) -> Member<MemoryChannel, LinuxDisk> {
    let id = &ids()[n];
    let device = id.public().device_id();
    let guarded = GuardedRoot::open(root, &[root.to_path_buf()], ITEM).unwrap();
    let bin = guarded.open_trash(trash).unwrap();
    let link = Link::new(depot.handle(device), identity(n), ITEM, 1);
    Member::open(
        link,
        LinuxDisk::new(guarded, bin, KINDS[n]),
        device,
        KINDS[n],
        store,
    )
    .unwrap()
}

struct World {
    _base: tempfile::TempDir,
    depot: MemoryDepot,
    fleet: Fleet,
    hub: Hub<MemoryChannel>,
    hub_store: Store,
    devices: Vec<Device>,
    /// The clock every `settle` runs on; tests move it forward.
    clock: FakeClock,
}

/// Test identities come from fixed secrets: each call gives the same identity again.
fn identity(n: usize) -> Identity {
    ids().into_iter().nth(n).unwrap()
}

fn world() -> World {
    let base = tempfile::tempdir().unwrap();
    let depot = MemoryDepot::new(ids()[0].public().device_id());
    let hub_dir = base.path().join("hub-state");
    fs::create_dir(&hub_dir).unwrap();
    let hub_store = Store::open(&hub_dir).unwrap();
    let members: Vec<(DeviceId, DeviceKind)> = ids()
        .iter()
        .zip(KINDS)
        .map(|(i, k)| (i.public().device_id(), k))
        .collect();
    let hub = Hub::new(
        depot.handle(members[0].0),
        identity(0),
        ITEM,
        1,
        1,
        &members,
        &hub_store,
    )
    .unwrap();
    let mut devices = Vec::new();
    for n in 0..2 {
        let dir = base.path().join(format!("device-{n}"));
        let (root, state) = (dir.join("root"), dir.join("state"));
        let trash = dir.join("home/.local/share/Trash");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(trash.parent().unwrap()).unwrap();
        GuardedRoot::<cpfs_path_model::Linux>::init(&root, std::slice::from_ref(&root), ITEM)
            .unwrap();
        let store = Store::open(&state).unwrap();
        let member = open_member(&depot, n, &root, &trash, &store);
        devices.push(Device {
            root,
            trash,
            state,
            store,
            member,
        });
    }
    World {
        _base: base,
        depot,
        fleet: fleet(),
        hub,
        hub_store,
        devices,
        clock: clock(),
    }
}

/// Opens a store just closed. Other tests of this binary spawn `mv` or `chmod`: a child between
/// its fork and its exec briefly holds a copy of every descriptor, the writer lock included.
fn reopen_store(dir: &Path) -> Store {
    for _ in 0..200 {
        match Store::open(dir) {
            Err(cpfs_index::StoreError::Locked) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            other => return other.unwrap(),
        }
    }
    panic!("the writer lock was never released");
}

/// User-side changes, outside the crate.
fn put(path: &Path, text: &str) {
    fs::File::create_new(path)
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}
fn sh(args: &[&str]) {
    assert!(
        Command::new(args[0])
            .args(&args[1..])
            .status()
            .unwrap()
            .success(),
        "{args:?}"
    );
}
fn edit(path: &Path, text: &str) {
    // Like an editor: a new file renamed over the old one.
    let temp = path.with_extension("swp-user");
    put(&temp, text);
    sh(&["mv", "-f", temp.to_str().unwrap(), path.to_str().unwrap()]);
}

/// Path → content (`None` for a directory), `.cpfs` names left out.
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
fn trashed(trash: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(trash.join("files"))
        .map(|d| {
            d.map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

impl World {
    /// Rounds of every member and the hub until nothing moves; the number of rounds.
    async fn settle(&mut self) -> usize {
        let clock = &self.clock;
        for round in 1..=30 {
            let mut busy = false;
            for d in &mut self.devices {
                busy |= d
                    .member
                    .sync(&mut d.store, &self.fleet, clock)
                    .await
                    .unwrap();
                let hub = self
                    .hub
                    .round(&mut self.hub_store, &self.fleet, clock)
                    .await
                    .unwrap();
                busy |= hub.events > 0;
            }
            if !busy {
                return round;
            }
        }
        for (n, d) in self.devices.iter().enumerate() {
            eprintln!(
                "device {n}: tree {:?} pending {} progress {} findings {:?}",
                tree(&d.root),
                d.member.pending(),
                d.member.progressed(),
                d.member.findings
            );
        }
        panic!("no convergence");
    }
    fn tree(&self, n: usize) -> BTreeMap<String, Option<String>> {
        tree(&self.devices[n].root)
    }
    fn same(&self) {
        assert_eq!(self.tree(0), self.tree(1));
        for d in &self.devices {
            assert!(d.member.findings.is_empty(), "{:?}", d.member.findings);
        }
    }
    /// Drops the member and its store (releasing the writer lock), then opens both again.
    fn reopen(&mut self, n: usize) {
        let Device {
            root,
            trash,
            state,
            store,
            member,
        } = self.devices.remove(n);
        drop(member);
        drop(store);
        let store = reopen_store(&state);
        let member = open_member(&self.depot, n, &root, &trash, &store);
        self.devices.insert(
            n,
            Device {
                root,
                trash,
                state,
                store,
                member,
            },
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn changes_on_one_disk_reach_the_other() {
    let mut w = world();
    fs::create_dir(w.devices[0].root.join("Docs")).unwrap();
    put(&w.devices[0].root.join("Docs/a.txt"), "hello");
    put(&w.devices[0].root.join("Tài liệu.txt"), "xin chào");
    w.settle().await;
    w.same();
    assert_eq!(w.tree(1).get("Docs/a.txt"), Some(&Some("hello".to_owned())));
    // An edit on the other side; the replaced version goes to the first device's trash.
    edit(&w.devices[1].root.join("Docs/a.txt"), "hello again");
    w.settle().await;
    w.same();
    assert_eq!(
        w.tree(0).get("Docs/a.txt"),
        Some(&Some("hello again".to_owned()))
    );
    assert_eq!(trashed(&w.devices[0].trash), ["a.txt"]);
    // A rename, then a delete.
    sh(&[
        "mv",
        w.devices[0].root.join("Docs").to_str().unwrap(),
        w.devices[0].root.join("Papers").to_str().unwrap(),
    ]);
    w.settle().await;
    w.same();
    assert!(w.tree(1).contains_key("Papers/a.txt"));
    sh(&[
        "rm",
        w.devices[1].root.join("Papers/a.txt").to_str().unwrap(),
    ]);
    w.settle().await;
    w.same();
    assert!(!w.tree(0).contains_key("Papers/a.txt"));
    assert_eq!(trashed(&w.devices[0].trash), ["a.txt", "a.txt.2"]);
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_edits_keep_both_versions() {
    let mut w = world();
    put(&w.devices[0].root.join("a.txt"), "base");
    w.settle().await;
    edit(&w.devices[0].root.join("a.txt"), "from ubuntu");
    edit(&w.devices[1].root.join("a.txt"), "from windows");
    w.settle().await;
    w.same();
    let tree = w.tree(0);
    let mut versions: Vec<&str> = tree.values().flatten().map(String::as_str).collect();
    versions.sort();
    assert_eq!(versions, ["from ubuntu", "from windows"], "{tree:?}");
    assert!(
        tree.keys().any(|k| k.starts_with("a.conflict-")),
        "{tree:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_restarted_member_resumes_without_repeating() {
    let mut w = world();
    put(&w.devices[0].root.join("a.txt"), "one");
    w.settle().await;
    w.reopen(0);
    w.reopen(1);
    assert_eq!(w.settle().await, 1, "nothing left to do after a restart");
    put(&w.devices[1].root.join("b.txt"), "two");
    w.settle().await;
    w.same();
    assert_eq!(w.tree(0).len(), 2);
}

/// P3: a restart hashes only files whose identity, size or modification time changed. An edit
/// that keeps all three (written in place, the time set back) is not read again: the hash
/// taken before the restart is trusted, as within one process.
#[tokio::test(flavor = "current_thread")]
async fn a_restart_reads_again_only_what_changed() {
    let mut w = world();
    let a = w.devices[0].root.join("a.txt");
    put(&a, "one");
    put(&w.devices[0].root.join("b.txt"), "bee");
    w.settle().await;
    let stamp = w.devices[0].root.with_file_name("stamp");
    put(&stamp, "");
    sh(&["touch", "-r", a.to_str().unwrap(), stamp.to_str().unwrap()]);
    w.reopen(0);
    fs::OpenOptions::new()
        .write(true)
        .open(&a)
        .unwrap()
        .write_all(b"two")
        .unwrap();
    sh(&["touch", "-r", stamp.to_str().unwrap(), a.to_str().unwrap()]);
    // b.txt changes the usual way: read again and sent.
    edit(&w.devices[0].root.join("b.txt"), "bees");
    w.settle().await;
    assert_eq!(w.tree(1).get("a.txt"), Some(&Some("one".to_owned())));
    assert_eq!(w.tree(1).get("b.txt"), Some(&Some("bees".to_owned())));
}

#[tokio::test(flavor = "current_thread")]
async fn a_directory_delete_and_a_name_swap() {
    let mut w = world();
    let root0 = w.devices[0].root.clone();
    fs::create_dir(root0.join("Old")).unwrap();
    put(&root0.join("Old/x.txt"), "x");
    put(&root0.join("a.txt"), "A");
    put(&root0.join("b.txt"), "B");
    w.settle().await;
    w.same();
    // A chain of renames in one scan (b→c, then a→b) arrives as made.
    let p = |n: &str| root0.join(n).to_str().unwrap().to_owned();
    sh(&["mv", &p("b.txt"), &p("c.txt")]);
    sh(&["mv", &p("a.txt"), &p("b.txt")]);
    // And a whole directory goes on the other side.
    sh(&["rm", "-r", w.devices[1].root.join("Old").to_str().unwrap()]);
    w.settle().await;
    w.same();
    let tree = w.tree(1);
    assert_eq!(tree.get("b.txt"), Some(&Some("A".to_owned())), "{tree:?}");
    assert_eq!(tree.get("c.txt"), Some(&Some("B".to_owned())), "{tree:?}");
    assert!(!tree.contains_key("Old"), "{tree:?}");
    // A swap (a cycle) keeps both versions; one of them under a conflict name.
    sh(&["mv", &p("b.txt"), &p("t.txt")]);
    sh(&["mv", &p("c.txt"), &p("b.txt")]);
    sh(&["mv", &p("t.txt"), &p("c.txt")]);
    w.settle().await;
    w.same();
    let mut versions: Vec<String> = w.tree(1).into_values().flatten().collect();
    versions.sort();
    assert_eq!(versions, ["A", "B"]);
    // Each file checked on its own, then the empty directory.
    assert_eq!(trashed(&w.devices[0].trash), ["Old", "x.txt"]);
}

#[tokio::test(flavor = "current_thread")]
async fn the_same_new_name_on_both_sides_and_an_edit_against_a_delete() {
    let mut w = world();
    put(&w.devices[0].root.join("keep.txt"), "v1");
    w.settle().await;
    put(&w.devices[0].root.join("note.txt"), "from ubuntu");
    put(&w.devices[1].root.join("note.txt"), "from windows");
    edit(&w.devices[0].root.join("keep.txt"), "v2");
    sh(&["rm", w.devices[1].root.join("keep.txt").to_str().unwrap()]);
    w.settle().await;
    w.same();
    let tree = w.tree(0);
    let notes: Vec<&String> = tree
        .iter()
        .filter(|(k, _)| k.starts_with("note"))
        .filter_map(|(_, v)| v.as_ref())
        .collect();
    assert_eq!(notes.len(), 2, "{tree:?}");
    // The edit wins over the delete: no version is lost.
    assert_eq!(
        tree.get("keep.txt"),
        Some(&Some("v2".to_owned())),
        "{tree:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_edit_inside_a_directory_deleted_elsewhere_survives() {
    let mut w = world();
    let root0 = w.devices[0].root.clone();
    fs::create_dir(root0.join("Old")).unwrap();
    put(&root0.join("Old/x.txt"), "x");
    put(&root0.join("Old/y.txt"), "y");
    w.settle().await;
    edit(&root0.join("Old/x.txt"), "x edited");
    sh(&["rm", "-r", w.devices[1].root.join("Old").to_str().unwrap()]);
    w.settle().await;
    w.same();
    let tree = w.tree(1);
    assert_eq!(
        tree.get("Old/x.txt"),
        Some(&Some("x edited".to_owned())),
        "{tree:?}"
    );
}

/// A round that fails half-way (an upload, a fetch) commits nothing and leaves nothing stuck:
/// the next rounds redo it (review of R3c, C1).
#[tokio::test(flavor = "current_thread")]
async fn a_failed_round_is_redone_not_lost() {
    let mut w = world();
    let clock = clock();
    let [a, b] = ids().map(|i| i.public().device_id());
    put(&w.devices[0].root.join("one.txt"), "1");
    put(&w.devices[0].root.join("two.txt"), "2");
    w.depot
        .inject(a, Op::OpenUpload, Fault::Before(ChannelError::Network));
    let d = &mut w.devices[0];
    assert!(d.member.sync(&mut d.store, &w.fleet, &clock).await.is_err());
    assert_eq!(d.member.pending(), 0);
    w.settle().await;
    w.same();
    // On the other side the round fails after the hub's segment was applied in memory (the
    // upload of a new local file): none of it may count as done.
    edit(&w.devices[0].root.join("one.txt"), "1b");
    let d = &mut w.devices[0];
    d.member.sync(&mut d.store, &w.fleet, &clock).await.unwrap();
    w.hub
        .round(&mut w.hub_store, &w.fleet, &clock)
        .await
        .unwrap();
    put(&w.devices[1].root.join("three.txt"), "3");
    w.depot
        .inject(b, Op::OpenUpload, Fault::Before(ChannelError::Network));
    let d = &mut w.devices[1];
    let first = d.member.sync(&mut d.store, &w.fleet, &clock).await;
    assert!(first.is_err(), "{first:?}");
    w.settle().await;
    w.same();
    assert_eq!(w.tree(1).get("one.txt"), Some(&Some("1b".to_owned())));
    assert!(w.devices.iter().all(|d| d.member.pending() == 0));
    // What the failed round had read but not committed was read again and committed: after a
    // restart the replica is the hub's.
    w.reopen(1);
    w.settle().await;
    assert!(w.devices[1].member.replica() == w.hub.state());
}

/// A directory recreated with the same content (a checkout, a copy back) is the same entries,
/// bound again by place, parents first: nothing is deleted anywhere (review of R3c, I2).
#[tokio::test(flavor = "current_thread")]
async fn a_recreated_directory_is_not_a_delete() {
    let mut w = world();
    let root0 = w.devices[0].root.clone();
    fs::create_dir_all(root0.join("Docs/Sub")).unwrap();
    put(&root0.join("Docs/Sub/a.txt"), "a");
    put(&root0.join("Docs/b.txt"), "b");
    w.settle().await;
    let p = |n: &str| root0.join(n).to_str().unwrap().to_owned();
    sh(&["mv", &p("Docs"), &p("Docs.old")]);
    sh(&["cp", "-r", &p("Docs.old"), &p("Docs")]);
    sh(&["rm", "-r", &p("Docs.old")]);
    w.settle().await;
    w.same();
    assert_eq!(w.tree(1).len(), 4, "{:?}", w.tree(1));
    assert!(trashed(&w.devices[1].trash).is_empty());
}

/// After a restart, an entry left at a temporary name keeps its real place and goes back there;
/// the temporary name never reaches another device (review of R3c, I3).
#[tokio::test(flavor = "current_thread")]
async fn an_entry_left_aside_by_a_crash_goes_back() {
    let mut w = world();
    put(&w.devices[0].root.join("a.txt"), "a");
    w.settle().await;
    let root1 = w.devices[1].root.clone();
    sh(&[
        "mv",
        root1.join("a.txt").to_str().unwrap(),
        root1.join("~cpfs-aside-0a0b").to_str().unwrap(),
    ]);
    w.reopen(1);
    w.settle().await;
    w.same();
    assert_eq!(w.tree(0).keys().collect::<Vec<_>>(), ["a.txt"]);
}

/// A directory that cannot be read hides its content for a while; that is never a delete
/// (I9; review of R3c, I1).
#[tokio::test(flavor = "current_thread")]
async fn an_unreadable_directory_is_not_a_delete() {
    let mut w = world();
    fs::create_dir(w.devices[0].root.join("Docs")).unwrap();
    put(&w.devices[0].root.join("Docs/a.txt"), "a");
    w.settle().await;
    let docs = w.devices[1].root.join("Docs");
    sh(&["chmod", "000", docs.to_str().unwrap()]);
    w.settle().await;
    sh(&["chmod", "755", docs.to_str().unwrap()]);
    assert_eq!(w.tree(0).get("Docs/a.txt"), Some(&Some("a".to_owned())));
    w.settle().await;
    w.same();
    assert!(trashed(&w.devices[0].trash).is_empty());
}

/// ADR-003 §7: within 10 minutes of sync replacing a file, a save from an editor that still holds
/// the old text conflicts instead of silently overwriting the newer version; after that, an edit
/// is an ordinary follow-up.
#[tokio::test(flavor = "current_thread")]
async fn an_editor_saving_old_text_soon_after_a_replace_conflicts() {
    let mut w = world();
    put(&w.devices[0].root.join("a.txt"), "v1");
    w.settle().await;
    edit(&w.devices[1].root.join("a.txt"), "v2 from windows");
    w.settle().await;
    // The ubuntu editor still had "v1" open and saves its own change on top of it.
    edit(&w.devices[0].root.join("a.txt"), "v1 + ubuntu edit");
    w.settle().await;
    w.same();
    let mut versions: Vec<String> = w.tree(0).into_values().flatten().collect();
    versions.sort();
    assert_eq!(versions, ["v1 + ubuntu edit", "v2 from windows"]);
    // Ten minutes later, an edit of what is on disk is a plain edit: no new conflict copy.
    edit(&w.devices[1].root.join("a.txt"), "v3");
    w.settle().await;
    w.clock.advance(Duration::from_secs(11 * 60)).unwrap();
    w.settle().await;
    let before = w.tree(0).len();
    edit(&w.devices[0].root.join("a.txt"), "v4");
    w.settle().await;
    w.same();
    assert_eq!(w.tree(0).len(), before, "{:?}", w.tree(0));
    assert_eq!(w.tree(1).get("a.txt"), Some(&Some("v4".to_owned())));
}

/// Bytes of a file, for files too large to compare as text.
fn sha_file(path: &Path) -> Vec<u8> {
    let out = Command::new("sha256sum").arg(path).output().unwrap();
    assert!(out.status.success());
    out.stdout[..64].to_vec()
}

fn leftovers(root: &Path) -> Vec<String> {
    fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with(".cpfs-tmp-"))
        .collect()
}

/// Files above the in-memory limit (lowered to 1 MiB here) go through working files both ways
/// (upload, fetch, replace) and arrive byte for byte; no working file is left behind.
#[tokio::test(flavor = "current_thread")]
async fn large_files_stream_both_ways() {
    let mut w = world();
    let devices = std::mem::take(&mut w.devices);
    w.devices = devices
        .into_iter()
        .map(|d| Device {
            member: d.member.with_inline_limit(1 << 20),
            ..d
        })
        .collect();
    let big = w.devices[0].root.join("big.bin");
    sh(&[
        "sh",
        "-c",
        &format!("head -c 3000000 /dev/urandom > '{}'", big.display()),
    ]);
    w.settle().await;
    let other = w.devices[1].root.join("big.bin");
    assert_eq!(sha_file(&other), sha_file(&big));
    // Rewritten on the other side (an editor saves a new file over it): the first side takes it
    // through a working file and trashes its old version.
    let fresh = w.devices[1].root.join("big.new");
    sh(&[
        "sh",
        "-c",
        &format!("head -c 2500000 /dev/urandom > '{}'", fresh.display()),
    ]);
    sh(&["mv", "-f", fresh.to_str().unwrap(), other.to_str().unwrap()]);
    w.settle().await;
    assert_eq!(sha_file(&big), sha_file(&other));
    assert_eq!(fs::metadata(&big).unwrap().len(), 2_500_000);
    assert_eq!(trashed(&w.devices[0].trash), ["big.bin"]);
    for d in &w.devices {
        assert!(leftovers(&d.root).is_empty(), "{:?}", leftovers(&d.root));
        assert!(d.member.findings.is_empty(), "{:?}", d.member.findings);
    }
}

/// A large transfer cut in the middle goes on from where it stopped in the next round, both
/// ways: about one copy of the blob crosses, not two.
#[tokio::test(flavor = "current_thread")]
async fn a_cut_large_transfer_resumes_instead_of_starting_over() {
    let mut w = world();
    let devices = std::mem::take(&mut w.devices);
    w.devices = devices
        .into_iter()
        .map(|d| Device {
            member: d.member.with_inline_limit(1 << 20),
            ..d
        })
        .collect();
    let [a, b] = ids().map(|i| i.public().device_id());
    let big = w.devices[0].root.join("big.bin");
    sh(&[
        "sh",
        "-c",
        &format!("head -c 3500000 /dev/urandom > '{}'", big.display()),
    ]);
    let cipher = cpfs_transfer::ciphertext_size(3_500_000);
    let clock = clock();
    // The upload stops after its first chunk.
    w.depot
        .inject_nth(a, Op::PutChunk, 1, Fault::Before(ChannelError::Network));
    let d = &mut w.devices[0];
    assert!(d.member.sync(&mut d.store, &w.fleet, &clock).await.is_err());
    // The download stops after its first range (the segment is read first).
    w.depot
        .inject_nth(b, Op::Get, 2, Fault::Before(ChannelError::Network));
    let d = &mut w.devices[0];
    d.member.sync(&mut d.store, &w.fleet, &clock).await.unwrap();
    w.hub
        .round(&mut w.hub_store, &w.fleet, &clock)
        .await
        .unwrap();
    let d = &mut w.devices[1];
    assert!(d.member.sync(&mut d.store, &w.fleet, &clock).await.is_err());
    w.settle().await;
    assert_eq!(sha_file(&w.devices[1].root.join("big.bin")), sha_file(&big));
    assert!(
        w.depot.received(a) <= cipher + 64 * 1024,
        "sent {} for {cipher}",
        w.depot.received(a)
    );
    assert!(
        w.depot.served(b) <= cipher + 64 * 1024,
        "fetched {} for {cipher}",
        w.depot.served(b)
    );
    for d in &w.devices {
        assert!(leftovers(&d.root).is_empty(), "{:?}", leftovers(&d.root));
        assert!(d.member.findings.is_empty(), "{:?}", d.member.findings);
    }
}

impl World {
    /// Streams files above 1 MiB through working files on every device.
    fn streaming(mut self) -> Self {
        let devices = std::mem::take(&mut self.devices);
        self.devices = devices
            .into_iter()
            .map(|d| Device {
                member: d.member.with_inline_limit(1 << 20),
                ..d
            })
            .collect();
        self
    }

    /// The process of device `n` stops (its working files stay on disk) and starts again.
    fn restart_streaming(&mut self, n: usize) {
        self.reopen(n);
        let d = self.devices.remove(n);
        let d = Device {
            member: d.member.with_inline_limit(1 << 20),
            ..d
        };
        self.devices.insert(n, d);
    }
}

/// A large transfer cut by the process stopping goes on after the restart, both ways: the
/// working files are found again through the store, the depot session is the same one, about one
/// copy crosses, and nothing is left in the root (GF9).
#[tokio::test(flavor = "current_thread")]
async fn a_large_transfer_cut_by_a_restart_goes_on() {
    let mut w = world().streaming();
    let [a, b] = ids().map(|i| i.public().device_id());
    let big = w.devices[0].root.join("big.bin");
    sh(&[
        "sh",
        "-c",
        &format!("head -c 3500000 /dev/urandom > '{}'", big.display()),
    ]);
    let cipher = cpfs_transfer::ciphertext_size(3_500_000);
    let clock = clock();
    w.depot
        .inject_nth(a, Op::PutChunk, 1, Fault::Before(ChannelError::Network));
    let d = &mut w.devices[0];
    assert!(d.member.sync(&mut d.store, &w.fleet, &clock).await.is_err());
    assert_eq!(leftovers(&w.devices[0].root).len(), 1, "the sealed copy");
    w.restart_streaming(0);
    let d = &mut w.devices[0];
    d.member.sync(&mut d.store, &w.fleet, &clock).await.unwrap();
    assert_eq!(w.depot.open_sessions(a), 0, "the same session was finished");
    assert!(
        w.depot.received(a) <= cipher + 64 * 1024,
        "sent {} for {cipher}",
        w.depot.received(a)
    );
    w.hub
        .round(&mut w.hub_store, &w.fleet, &clock)
        .await
        .unwrap();
    // The download stops after its first range (the segment is read first).
    w.depot
        .inject_nth(b, Op::Get, 2, Fault::Before(ChannelError::Network));
    let d = &mut w.devices[1];
    assert!(d.member.sync(&mut d.store, &w.fleet, &clock).await.is_err());
    assert_eq!(
        leftovers(&w.devices[1].root).len(),
        1,
        "the ciphertext so far"
    );
    w.restart_streaming(1);
    w.settle().await;
    assert_eq!(sha_file(&w.devices[1].root.join("big.bin")), sha_file(&big));
    assert!(
        w.depot.served(b) <= cipher + 64 * 1024,
        "fetched {} for {cipher}",
        w.depot.served(b)
    );
    for d in &w.devices {
        assert!(leftovers(&d.root).is_empty(), "{:?}", leftovers(&d.root));
        assert!(d.member.findings.is_empty(), "{:?}", d.member.findings);
    }
}

/// A sealed working file that changed while the process was down (a crash before it reached
/// the disk, another program) is not sent as it is: it is sealed again, and the version arrives
/// whole (security review of D50, M).
#[tokio::test(flavor = "current_thread")]
async fn a_sealed_copy_changed_while_stopped_is_sealed_again() {
    let mut w = world().streaming();
    let [a, b] = ids().map(|i| i.public().device_id());
    let big = w.devices[0].root.join("big.bin");
    sh(&[
        "sh",
        "-c",
        &format!("head -c 3500000 /dev/urandom > '{}'", big.display()),
    ]);
    let clock = clock();
    // Sealed, then the upload could not even open: no session on record.
    w.depot
        .inject(a, Op::OpenUpload, Fault::Before(ChannelError::Network));
    let d = &mut w.devices[0];
    assert!(d.member.sync(&mut d.store, &w.fleet, &clock).await.is_err());
    let left = leftovers(&w.devices[0].root);
    assert_eq!(left.len(), 1);
    let sealed = w.devices[0].root.join(&left[0]);
    sh(&[
        "sh",
        "-c",
        &format!(
            "printf 'garbage!' | dd of='{}' bs=1 seek=100000 conv=notrunc status=none",
            sealed.display()
        ),
    ]);
    w.restart_streaming(0);
    w.settle().await;
    assert_eq!(sha_file(&w.devices[1].root.join("big.bin")), sha_file(&big));
    let cipher = cpfs_transfer::ciphertext_size(3_500_000);
    assert!(
        w.depot.served(b) <= cipher + 64 * 1024,
        "fetched {} for {cipher}",
        w.depot.served(b)
    );
    for d in &w.devices {
        assert!(leftovers(&d.root).is_empty(), "{:?}", leftovers(&d.root));
        assert!(d.member.findings.is_empty(), "{:?}", d.member.findings);
    }
}

/// Records of working files as the runtime writes them (mark `kept`, version 2): files being
/// written when the process stopped.
fn kept_temp(store: &mut Store, root: &Path, names: &[&str]) {
    use std::os::unix::fs::MetadataExt;
    let mut bytes = vec![2];
    for name in names {
        let meta = fs::symlink_metadata(root.join(name)).unwrap();
        let mut tag = name.as_bytes().to_vec();
        tag.extend_from_slice(&meta.dev().to_be_bytes());
        tag.extend_from_slice(&meta.ino().to_be_bytes());
        bytes.extend_from_slice(&u16::try_from(tag.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(&tag);
        bytes.push(0);
    }
    store
        .commit_member(
            ITEM,
            &cpfs_index::MemberWrite {
                marks: &[("kept", &bytes)],
                ..cpfs_index::MemberWrite::default()
            },
        )
        .unwrap();
}

/// At start-up a recorded working file that was being written is removed, but only while its
/// name still holds that very file; temp files nobody recorded are never touched.
#[tokio::test(flavor = "current_thread")]
async fn working_files_of_a_stopped_process_are_removed_at_start() {
    let mut w = world();
    let root = w.devices[0].root.clone();
    let ours = ".cpfs-tmp-00000000000000000000000000000001";
    let swapped = ".cpfs-tmp-00000000000000000000000000000002";
    let unknown = ".cpfs-tmp-00000000000000000000000000000003";
    for n in [ours, swapped, unknown] {
        put(&root.join(n), "partial");
    }
    kept_temp(&mut w.devices[0].store, &root, &[ours, swapped]);
    // Someone else's file under the second recorded name now.
    put(&root.join("other"), "not ours");
    sh(&[
        "mv",
        "-f",
        root.join("other").to_str().unwrap(),
        root.join(swapped).to_str().unwrap(),
    ]);
    w.reopen(0);
    let mut left = leftovers(&root);
    left.sort();
    assert_eq!(left, [swapped, unknown]);
    assert_eq!(fs::read_to_string(root.join(swapped)).unwrap(), "not ours");
    w.settle().await;
    assert_eq!(leftovers(&root).len(), 2);
}

/// Blobs of replaced versions leave the depot a day after they were replaced; the current one
/// stays, and so do the blobs of deleted files (the depot is their trash) (R7b).
#[tokio::test(flavor = "current_thread")]
async fn replaced_versions_leave_the_depot_after_a_day() {
    let mut w = world();
    let [a, _] = ids().map(|i| i.public().device_id());
    let blobs = |w: &World| {
        let depot = w.depot.clone();
        async move {
            let prefix =
                cpfs_channel::proto::Prefix::parse(&format!("dev/{a}/i/{ITEM}/blob/")).unwrap();
            depot.handle(a).list(&prefix, None).await.unwrap().len()
        }
    };
    put(&w.devices[0].root.join("a.txt"), "v1");
    put(&w.devices[0].root.join("gone.txt"), "deleted later");
    w.settle().await;
    edit(&w.devices[0].root.join("a.txt"), "v2");
    w.settle().await;
    edit(&w.devices[0].root.join("a.txt"), "v3");
    w.settle().await;
    sh(&["rm", w.devices[0].root.join("gone.txt").to_str().unwrap()]);
    w.settle().await;
    assert_eq!(blobs(&w).await, 4);
    // A restarted hub still knows what it freed.
    let members: Vec<(DeviceId, DeviceKind)> = ids()
        .iter()
        .zip(KINDS)
        .map(|(i, k)| (i.public().device_id(), k))
        .collect();
    w.hub = Hub::new(
        w.depot.handle(members[0].0),
        identity(0),
        ITEM,
        1,
        1,
        &members,
        &w.hub_store,
    )
    .unwrap();
    // Not before the day is over.
    w.clock.advance(Duration::from_secs(23 * 3600)).unwrap();
    w.settle().await;
    assert_eq!(blobs(&w).await, 4);
    w.clock.advance(Duration::from_secs(2 * 3600)).unwrap();
    w.settle().await;
    assert_eq!(blobs(&w).await, 2, "v3 and the deleted file's blob stay");
    w.same();
    assert_eq!(w.tree(1).get("a.txt"), Some(&Some("v3".to_owned())));
    // A blob gone from the depot before a member fetched it (it was behind): the member waits
    // for newer events instead of reporting it.
    edit(&w.devices[0].root.join("a.txt"), "v4");
    let clock = &w.clock;
    let d = &mut w.devices[0];
    d.member.sync(&mut d.store, &w.fleet, clock).await.unwrap();
    w.hub
        .round(&mut w.hub_store, &w.fleet, clock)
        .await
        .unwrap();
    let prefix = cpfs_channel::proto::Prefix::parse(&format!("dev/{a}/i/{ITEM}/blob/")).unwrap();
    let root = w.depot.handle(a);
    for entry in root.list(&prefix, None).await.unwrap() {
        root.delete(&entry.name, entry.digest).await.unwrap();
    }
    let d = &mut w.devices[1];
    assert!(d.member.sync(&mut d.store, &w.fleet, clock).await.unwrap());
    assert!(d.member.findings.is_empty(), "{:?}", d.member.findings);
    edit(&w.devices[0].root.join("a.txt"), "v5");
    w.settle().await;
    w.same();
}
