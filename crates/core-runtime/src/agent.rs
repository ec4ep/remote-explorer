//! One agent on Linux, Android or Windows (SPEC-core-runtime R5, D45, D51): its device key, its
//! link to the depot, the fleet it follows, the member of its sync item and, on the trust root,
//! the hub.
//! - The device key is created once in the state directory (0600) and never leaves it.
//! - A new device is admitted by hand: its public key is shown on it, the owner gives it to the
//!   root (`admit`), the root publishes the next trust list and wraps the item key to it.
//! - The trust root is the hub of every item (D5'); it creates the item key once and wraps it to
//!   itself too, so a restart takes it back from the depot like any member.
use crate::{
    AgentConfig, Fleet, GuardedDisk, HEAD_EVERY, Hub, Link, Member, Remote, RemoteSetup,
    RuntimeError, fetch_fleet_key, fetch_item_key, follow_heads, follow_trust, publish_fleet_key,
    publish_head, publish_item_key, publish_trust_list, remote::Round,
};
use cpfs_channel::{
    Connector, DepotClient, HttpClient,
    proto::{Signer, Verifier},
};
use cpfs_core_types::{Clock, DeviceId, DeviceKind, MonoTime, SyncItemId};
use cpfs_identity_crypto::{
    CryptoError, EpochKey, Identity, Member as TrustMember, MemberStatus, PublicIdentity, Scope,
    TrustFloor, TrustState,
};
use cpfs_index::{MemberWrite, Store};
use cpfs_platform_adapters::guarded_fs::GuardedRoot;
use cpfs_transfer::Keyring;
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
    sync::Arc,
};
#[cfg(unix)]
use std::{
    fs::OpenOptions,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
};

mod items;
pub use items::ItemStatus;

/// The path profile of this platform's disks: on Android the sync folders live in shared
/// storage, which ignores case and refuses FAT-style names (ADR-006 §3–4, D59).
#[cfg(target_os = "linux")]
pub(crate) type Here = cpfs_path_model::Linux;
#[cfg(target_os = "android")]
pub(crate) type Here = cpfs_path_model::Android;
#[cfg(windows)]
pub(crate) type Here = cpfs_path_model::Windows;

/// The device key in the state directory.
pub const DEVICE_KEY: &str = "device.key";
/// The epoch of an item's first key; each revocation moves to the next.
const FIRST_EPOCH: u64 = 1;
const TERM: u64 = 1;

/// The state directory, private to this user (0700): it holds the device key and the index.
#[cfg(unix)]
pub(crate) fn private_dir(dir: &Path) -> Result<(), String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("state_dir: {e}"))
}

/// The state directory, private to this user (owner and SYSTEM only, D51).
#[cfg(windows)]
pub(crate) fn private_dir(dir: &Path) -> Result<(), String> {
    cpfs_platform_adapters::private_files::create_private_dir(dir)
        .map_err(|e| format!("state_dir: {e} (it must be private to this user)"))
}

/// A key file others could read is refused, with what to do.
#[cfg(unix)]
fn check_private(file: &fs::File) -> Result<(), String> {
    let mode = file
        .metadata()
        .map_err(|e| format!("{DEVICE_KEY}: {e}"))?
        .permissions()
        .mode();
    if mode & 0o077 != 0 {
        return Err(format!(
            "{DEVICE_KEY}: readable by others (mode {:o}); chmod 600 it",
            mode & 0o777
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn check_private(path: &Path) -> Result<(), String> {
    match cpfs_platform_adapters::private_files::is_private(path) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "{DEVICE_KEY}: readable by other accounts; keep it where only you can read it"
        )),
        Err(e) => Err(format!("{DEVICE_KEY}: {e}")),
    }
}

/// Creates the key file, readable by this user only; never an existing one.
#[cfg(unix)]
fn create_key_file(path: &Path) -> Result<fs::File, String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options.open(path).map_err(|e| format!("{DEVICE_KEY}: {e}"))
}

#[cfg(windows)]
fn create_key_file(path: &Path) -> Result<fs::File, String> {
    cpfs_platform_adapters::private_files::create_private_file(path)
        .map_err(|e| format!("{DEVICE_KEY}: {e}"))
}

/// Makes a new name in `dir` survive a crash (Windows: NTFS journals its metadata).
#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

#[cfg(windows)]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Reads the device key, or creates it once (`create_new`: an existing file is never replaced).
/// A key others can read, or a file a crash left incomplete, is refused with what to do.
pub fn load_or_create_identity(dir: &Path) -> Result<Identity, String> {
    private_dir(dir)?;
    let path = dir.join(DEVICE_KEY);
    match fs::File::open(&path) {
        Ok(mut file) => {
            #[cfg(unix)]
            check_private(&file)?;
            #[cfg(windows)]
            check_private(&path)?;
            Identity::read_secrets(&mut file).map_err(|_| {
                format!(
                    "{DEVICE_KEY}: not a complete key (a crash while it was created?); \
                     if this device was never admitted, remove it to create a new one"
                )
            })
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let identity = Identity::generate().map_err(|e| format!("key: {e}"))?;
            let mut file = create_key_file(&path)?;
            file.write_all(&*identity.export_secrets())
                .and_then(|()| file.sync_all())
                // The new name must survive a crash too.
                .and_then(|()| sync_dir(dir))
                .map_err(|e| format!("{DEVICE_KEY}: {e}"))?;
            Ok(identity)
        }
        Err(e) => Err(format!("{DEVICE_KEY}: {e}")),
    }
}

/// The local UI's access token in the state directory (SPEC-control-api CA1).
pub const UI_TOKEN: &str = "ui.token";

/// The local UI's access token: 32 random bytes as hex, created once in a file private to this
/// user like the device key; one others can read is refused.
pub fn load_or_create_ui_token(dir: &Path) -> Result<String, String> {
    private_dir(dir)?;
    let path = dir.join(UI_TOKEN);
    let valid = |t: &str| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit());
    match fs::File::open(&path) {
        Ok(mut file) => {
            #[cfg(unix)]
            check_private(&file).map_err(|e| e.replace(DEVICE_KEY, UI_TOKEN))?;
            #[cfg(windows)]
            check_private(&path).map_err(|e| e.replace(DEVICE_KEY, UI_TOKEN))?;
            let mut text = String::new();
            std::io::Read::read_to_string(&mut file, &mut text)
                .map_err(|e| format!("{UI_TOKEN}: {e}"))?;
            let token = text.trim();
            if valid(token) {
                Ok(token.to_owned())
            } else {
                Err(format!(
                    "{UI_TOKEN}: not a token; remove it to create a new one"
                ))
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|_| format!("{UI_TOKEN}: no randomness"))?;
            let token = cpfs_channel::proto::hex(&bytes);
            let mut file = create_key_file(&path).map_err(|e| e.replace(DEVICE_KEY, UI_TOKEN))?;
            file.write_all(token.as_bytes())
                .and_then(|()| file.sync_all())
                .and_then(|()| sync_dir(dir))
                .map_err(|e| format!("{UI_TOKEN}: {e}"))?;
            Ok(token)
        }
        Err(e) => Err(format!("{UI_TOKEN}: {e}")),
    }
}

/// The file the agent holds locked while its local UI listens (D60): a client that finds it
/// locked knows the UI on the configured port is this agent's, not another program's.
pub const UI_LIVE: &str = "ui.live";

/// The lock on [`UI_LIVE`], held as long as this value lives (the file is only kept open).
#[derive(Debug)]
pub struct UiLive {
    _locked: fs::File,
}

fn open_ui_live(dir: &Path) -> Result<fs::File, String> {
    let path = dir.join(UI_LIVE);
    match fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => Ok(file),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            create_key_file(&path).map_err(|e| e.replace(DEVICE_KEY, UI_LIVE))
        }
        Err(e) => Err(format!("{UI_LIVE}: {e}")),
    }
}

/// Takes the lock on [`UI_LIVE`] once the UI listens; refused while another process holds it.
pub fn hold_ui_live(dir: &Path) -> Result<UiLive, String> {
    let file = open_ui_live(dir)?;
    match file.try_lock() {
        Ok(()) => Ok(UiLive { _locked: file }),
        Err(fs::TryLockError::WouldBlock) => Err(format!("{UI_LIVE}: held by another agent")),
        Err(fs::TryLockError::Error(e)) => Err(format!("{UI_LIVE}: {e}")),
    }
}

/// Whether an agent of this state folder holds [`UI_LIVE`], that is, serves its UI now.
pub fn ui_is_live(dir: &Path) -> Result<bool, String> {
    let file = match fs::File::open(dir.join(UI_LIVE)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{UI_LIVE}: {e}")),
    };
    match file.try_lock_shared() {
        // Nobody holds it: no UI of ours (the lock goes with `file`).
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(e)) => Err(format!("{UI_LIVE}: {e}")),
    }
}

/// The local UI's answer to `challenge`: HMAC-SHA256 under its token, as hex. Only a server
/// that holds the token gives it, so a client checks it before handing the token over (D60).
pub fn ui_proof(token: &str, challenge: &[u8]) -> String {
    let mut message = b"cpfs-ui-proof/1\n".to_vec();
    message.extend_from_slice(challenge);
    cpfs_channel::proto::hex(&cpfs_identity_crypto::hmac_sha256(
        token.as_bytes(),
        &message,
    ))
}

/// A member of the trust list, as the local UI shows it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemberView {
    pub device: DeviceId,
    pub kind: DeviceKind,
    pub active: bool,
}

/// What the local UI shows about this agent; taken after each round (SPEC-control-api CA2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentStatus {
    pub device: DeviceId,
    pub kind: DeviceKind,
    pub root: bool,
    pub trust_version: u64,
    pub members: Vec<MemberView>,
    pub depot_host: String,
    pub item: SyncItemId,
    pub item_root: std::path::PathBuf,
    pub pending: usize,
    pub findings: Vec<String>,
    /// The sync items besides the configured one (ADR-010 §6).
    pub extras: Vec<ItemStatus>,
    /// Why the last sweep of the app's trash failed (Android, D15), if it did.
    pub trash_error: Option<String>,
}

/// This device's public identity as 128 hex digits: what the owner gives the root to admit it.
pub fn public_hex(public: &PublicIdentity) -> String {
    let mut keys = public.signing_key().to_vec();
    keys.extend_from_slice(public.exchange_key());
    cpfs_channel::proto::hex(&keys)
}

fn copy(id: &Identity) -> Identity {
    id.duplicate()
}

/// Mark in the member's index holding the newest trust list this device applied: a restart
/// starts from it, so the depot can never take the device back to an older list (review of
/// R4/R5, H1).
const TRUST_MARK: &str = "trust.list";

/// Mark holding the newest trust head this device accepted.
const HEAD_MARK: &str = "trust.head";
/// Mark holding the highest head counter seen: kept even when the head itself has expired, so
/// an older head is never taken again and the root never reuses a counter (review of R7a,
/// HIGH-1, LOW-4).
const COUNTER_MARK: &str = "trust.k";
/// Mark holding the epoch new content is sealed under: it only grows, so a depot that hides
/// the newest wraps cannot take a device back to a key a revoked device holds (review of R7a,
/// HIGH-2).
const EPOCH_MARK: &str = "item.epoch";

/// Mark holding the newest fleet key epoch this device holds (ADR-010 §4); it only grows, like
/// `item.epoch`.
const FLEET_EPOCH_MARK: &str = "fleet.epoch";
/// Mark the root sets once it created the fleet key: a later start that finds no wrap of its own
/// fails rather than make a second key (as for the item key, review of R4/R5, M1).
const FLEET_CREATED_MARK: &str = "fleet.created";

/// Mark holding the latest wall-clock time this device has seen (Unix ms).
const CLOCK_MARK: &str = "clock.max";
/// How far the clock may go back (a correction) before the device stops: a clock set back by
/// hand could otherwise keep an old trust head alive (review of R7a, LOW-5).
const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;

fn number_mark(bytes: Option<&Vec<u8>>) -> Result<Option<u64>, String> {
    bytes
        .map(|b| {
            <[u8; 8]>::try_from(b.as_slice())
                .map(u64::from_be_bytes)
                .map_err(|_| "index: a corrupt mark".to_owned())
        })
        .transpose()
}

fn save_epoch(store: &mut Store, item: SyncItemId, epoch: u64) -> Result<(), RuntimeError> {
    store.commit_member(
        item,
        &MemberWrite {
            marks: &[(EPOCH_MARK, &epoch.to_be_bytes())],
            ..MemberWrite::default()
        },
    )?;
    Ok(())
}

fn save_trust(store: &mut Store, item: SyncItemId, fleet: &Fleet) -> Result<(), RuntimeError> {
    let trust = fleet.trust();
    let counter = trust.max_head_counter().to_be_bytes();
    let mut marks = vec![
        (TRUST_MARK, trust.signed_list()),
        (COUNTER_MARK, &counter[..]),
    ];
    marks.extend(trust.signed_head().map(|h| (HEAD_MARK, h)));
    store.commit_member(
        item,
        &MemberWrite {
            marks: &marks,
            ..MemberWrite::default()
        },
    )?;
    Ok(())
}

fn save_fleet(
    store: &mut Store,
    item: SyncItemId,
    epoch: u64,
    created: bool,
) -> Result<(), RuntimeError> {
    let epoch_bytes = epoch.to_be_bytes();
    let mut marks: Vec<(&str, &[u8])> = vec![(FLEET_EPOCH_MARK, &epoch_bytes)];
    if created {
        marks.push((FLEET_CREATED_MARK, &[1]));
    }
    store.commit_member(
        item,
        &MemberWrite {
            marks: &marks,
            ..MemberWrite::default()
        },
    )?;
    Ok(())
}

/// The fleet epoch the device may use: the newest it holds, but never one below its floor (a
/// depot that hides the newest wraps leaves the remote features off, it cannot roll them back).
fn usable_fleet_epoch(newest: u64, floor: u64, fleet: &Fleet) -> u64 {
    if newest > floor || floor > 0 && fleet.key(Scope::Fleet, floor).is_some() {
        newest
    } else {
        0
    }
}

/// The newest epoch whose fleet key this device holds or can take from the depot.
async fn newest_fleet_epoch(
    control: &Client,
    identity: &Identity,
    fleet: &mut Fleet,
    from: u64,
) -> Result<u64, RuntimeError> {
    let mut epoch = from;
    while fetch_fleet_key(control, identity, fleet, epoch + 1).await? {
        epoch += 1;
    }
    Ok(epoch)
}

/// The fleet keys of every epoch up to `floor`, then the newest one beyond it.
async fn take_fleet_keys(
    control: &Client,
    identity: &Identity,
    fleet: &mut Fleet,
    floor: u64,
) -> Result<u64, RuntimeError> {
    for older in 1..=floor {
        fetch_fleet_key(control, identity, fleet, older).await?;
    }
    newest_fleet_epoch(control, identity, fleet, floor).await
}

/// The newest epoch whose item key this device holds or can take from the depot.
async fn newest_epoch(
    control: &Client,
    identity: &Identity,
    fleet: &mut Fleet,
    item: SyncItemId,
    from: u64,
) -> Result<u64, RuntimeError> {
    let mut epoch = from;
    while fetch_item_key(control, identity, fleet, item, epoch + 1, TERM).await? {
        epoch += 1;
    }
    Ok(epoch)
}

/// The wall clock now, unless it is more than the slack behind the latest time seen.
fn check_clock(clock: &dyn Clock, latest: i64) -> Result<i64, RuntimeError> {
    let now = clock.wall().map_err(|_| RuntimeError::Clock)?.unix_ms();
    if now.saturating_add(CLOCK_SLACK_MS) < latest {
        return Err(RuntimeError::Clock);
    }
    Ok(now)
}

struct DeviceSigner(Identity);
impl Signer for DeviceSigner {
    fn device(&self) -> DeviceId {
        self.0.public().device_id()
    }
    fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message)
    }
}

struct PinnedDepot(PublicIdentity);
impl Verifier for PinnedDepot {
    fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        self.0.verify(message, signature).is_ok()
    }
}

type Client = DepotClient<HttpClient>;

/// Marks `item_root` as the root of the configured item: a user action, once per device.
pub fn init_root(config: &AgentConfig) -> Result<(), String> {
    GuardedRoot::<Here>::init(
        &config.item_root,
        std::slice::from_ref(&config.item_root),
        config.item,
    )
    .map(drop)
    .map_err(|e| format!("item_root: {e}"))
}

/// The item's folder, marked for the item when it is not yet: in the Android app, saving the
/// configuration is the user's choice of that folder (D57). Another item's or share's marker is
/// never replaced (`fs.marker_mismatch`).
pub fn claim_item_root(config: &AgentConfig) -> Result<(), String> {
    crate::xfer::claim(&config.item_root, config.item).map_err(|code| format!("item_root: {code}"))
}

pub struct Agent {
    config: AgentConfig,
    connector: Connector,
    identity: Identity,
    clock: Arc<dyn Clock>,
    fleet: Fleet,
    control: Client,
    member: Member<Client, GuardedDisk<Here>>,
    store: Store,
    hub: Option<(Hub<Client>, Store)>,
    /// The trust list the hub was built for and the keys were wrapped under.
    hub_trust: u64,
    /// The epoch new content is sealed under.
    epoch: u64,
    /// On the root: when it last signed a trust head.
    head_at: Option<MonoTime>,
    /// The newest fleet key epoch held (0: none usable yet, the remote features wait for it).
    fleet_epoch: u64,
    /// The newest fleet epoch this device ever held: never used below it.
    fleet_floor: u64,
    /// The trust list the fleet keys were last taken for.
    fleet_trust: u64,
    /// The latest wall-clock time seen, Unix ms (saved when it moves on by a minute).
    clock_max: i64,
    /// Shares and remote operations (ADR-010), shared with the local UI; `None` when their
    /// state could not be opened (`remote_error`), the device syncs all the same.
    remote: Option<Arc<Remote>>,
    remote_error: Option<String>,
    /// Why the last attempt to take the newest fleet key failed, if it did.
    fleet_error: Option<&'static str>,
    /// The sync items besides the configured one (ADR-010 §6).
    extras: Vec<items::Extra>,
    /// When the app's trash was last swept of entries past their 30 days (Android, D15).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    trash_at: Option<MonoTime>,
    /// Why the last sweep of the app's trash failed, or how many entries it had to leave.
    trash_error: Option<String>,
}

/// How often the app's trash is swept of entries past their 30 days.
#[cfg(any(target_os = "linux", target_os = "android"))]
const TRASH_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

impl Agent {
    fn client(
        config: &AgentConfig,
        connector: &Connector,
        identity: &Identity,
        clock: &Arc<dyn Clock>,
    ) -> Client {
        let http = HttpClient::new(connector.clone(), clock.clone());
        DepotClient::new(
            http,
            config.depot_host.clone(),
            Arc::new(DeviceSigner(copy(identity))),
            Arc::new(PinnedDepot(config.depot_key.clone())),
            clock.clone(),
        )
    }

    fn is_root(&self) -> bool {
        self.identity.public() == self.config.root
    }

    /// Starts the agent: follows the trust lists, takes the item key (the root creates it the
    /// first time), opens the member and, on the root, the hub.
    pub async fn start(config: AgentConfig, clock: Arc<dyn Clock>) -> Result<Self, String> {
        let connector = config.connector()?;
        Self::start_with(config, connector, clock).await
    }

    /// `start` with the route to the depot given (tests reach a depot on loopback).
    pub async fn start_with(
        config: AgentConfig,
        connector: Connector,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, String> {
        let identity = load_or_create_identity(&config.state_dir)?;
        let is_root = identity.public() == config.root;
        if is_root && config.kind != DeviceKind::Ubuntu {
            return Err("root: the trust root is the Ubuntu machine (D5')".into());
        }
        let control = Self::client(&config, &connector, &identity, &clock);
        let mono_now = clock.mono();
        let member_dir = config
            .state_dir
            .join(config.item.to_string())
            .join("member");
        private_dir(&member_dir)?;
        let mut store = Store::open(&member_dir).map_err(|e| format!("index: {e}"))?;
        let mut trust = if is_root {
            TrustState::for_root(&identity)
        } else {
            TrustState::for_public_root(config.root.clone())
        };
        let saved = store
            .load_member(config.item)
            .map_err(|e| format!("index: {e}"))?;
        if let Some(list) = saved.marks.get(TRUST_MARK) {
            let mut probe = TrustState::for_public_root(config.root.clone());
            probe
                .apply(list)
                .map_err(|e| format!("saved trust list: {e}"))?;
            let k = number_mark(saved.marks.get(COUNTER_MARK))?.unwrap_or(0);
            let floor = || TrustFloor {
                n: probe.version(),
                hash: probe.hash(),
                k,
            };
            // The saved head comes back only if it is the one the counter names; otherwise the
            // list and the counter alone (an expired head is never taken again either way).
            let head = saved.marks.get(HEAD_MARK).map(Vec::as_slice);
            trust = TrustState::restore(&config.root, list, head, floor())
                .or_else(|_| TrustState::restore(&config.root, list, None, floor()))
                .map_err(|e| format!("saved trust list: {e}"))?;
            if let Some(head) = trust.signed_head().map(<[u8]>::to_vec) {
                // Received again now, but only while it was issued within 72 hours.
                if let Err(e) = trust.accept_head(&head, &crate::bootstrap::ClockRef(&*clock))
                    && e != CryptoError::Stale
                {
                    return Err(format!("saved trust head: {e}"));
                }
            }
        }
        let saved_epoch = number_mark(saved.marks.get(EPOCH_MARK))?;
        let clock_max = number_mark(saved.marks.get(CLOCK_MARK))?
            .and_then(|ms| i64::try_from(ms).ok())
            .unwrap_or(i64::MIN);
        check_clock(&*clock, clock_max)
            .map_err(|e| format!("clock: {e}; check the date and time"))?;
        let mut fleet = Fleet::new(config.root.clone(), trust);
        fleet.set_hub(config.item, TERM, config.root.device_id());
        let failed = |what: &str, e: RuntimeError| format!("{what}: {e}");
        follow_trust(&control, &mut fleet)
            .await
            .map_err(|e| failed("trust lists", e))?;
        // The very first start of the root: no list anywhere yet.
        let first = is_root && fleet.trust().version() == 0;
        if first {
            let me = TrustMember {
                public: identity.public(),
                kind: config.kind,
                status: MemberStatus::Active,
            };
            publish_trust_list(&control, &identity, &mut fleet, &[me])
                .await
                .map_err(|e| failed("first trust list", e))?;
        }
        // The root vouches for its newest list at once; any other device must have a fresh head
        // from it (ADR-005 §2).
        if is_root {
            publish_head(&control, &identity, &mut fleet, &*clock)
                .await
                .map_err(|e| failed("trust head", e))?;
        } else if !follow_heads(&control, &mut fleet, &*clock)
            .await
            .map_err(|e| failed("trust head", e))?
        {
            return Err(failed("trust head", RuntimeError::TrustStale));
        }
        save_trust(&mut store, config.item, &fleet).map_err(|e| failed("index", e))?;
        // The kind decides the network profile (D17): it must be the one the root admitted.
        if let Some(admitted) = fleet
            .trust()
            .members()
            .iter()
            .find(|m| m.public == identity.public())
            && admitted.kind != config.kind
        {
            return Err(format!(
                "kind: this device was admitted as {}",
                admitted.kind.label()
            ));
        }
        // Older keys too: content sealed before a rotation stays readable.
        let target = saved_epoch.unwrap_or(FIRST_EPOCH);
        for older in FIRST_EPOCH..target {
            fetch_item_key(&control, &identity, &mut fleet, config.item, older, TERM)
                .await
                .map_err(|e| failed("item key", e))?;
        }
        let have = fetch_item_key(&control, &identity, &mut fleet, config.item, target, TERM)
            .await
            .map_err(|e| failed("item key", e))?;
        if !have && saved_epoch.is_some() {
            return Err(format!(
                "item key: the wrap of epoch {target} for this device is missing from the depot"
            ));
        }
        if !have {
            if !is_root {
                return Err(
                    "item key: not wrapped for this device yet (admit it on the root)".into(),
                );
            }
            // Only the first start may create the key: later, a missing wrap means the depot
            // lost or hides it, and a second key would split the fleet (review of R4/R5, M1).
            if !first {
                return Err("item key: the root's own wrap is missing from the depot".into());
            }
            let key = EpochKey::generate(
                config.root.device_id(),
                Scope::Item(config.item),
                FIRST_EPOCH,
            )
            .map_err(|e| format!("item key: {e}"))?;
            fleet.add_key(Scope::Item(config.item), FIRST_EPOCH, key);
            publish_item_key(
                &control,
                &identity,
                &fleet,
                config.item,
                FIRST_EPOCH,
                &identity.public(),
            )
            .await
            .map_err(|e| failed("item key", e))?;
        }
        // After a revocation the key changed: new content goes under the newest one.
        let epoch = newest_epoch(&control, &identity, &mut fleet, config.item, target)
            .await
            .map_err(|e| failed("item key", e))?;
        save_epoch(&mut store, config.item, epoch).map_err(|e| failed("index", e))?;
        // The fleet key (ADR-010 §4) serves only the remote features: without it, or when its
        // wraps do not open, the device still syncs and the remote features wait. It never uses
        // an epoch below the one it held (the floor), and the root never makes a second key for
        // an epoch.
        let fleet_floor = number_mark(saved.marks.get(FLEET_EPOCH_MARK))?.unwrap_or(0);
        let mut fleet_epoch =
            match take_fleet_keys(&control, &identity, &mut fleet, fleet_floor).await {
                Ok(newest) => usable_fleet_epoch(newest, fleet_floor, &fleet),
                Err(_) => 0,
            };
        if is_root && fleet_epoch == 0 && !saved.marks.contains_key(FLEET_CREATED_MARK) {
            let key = EpochKey::generate(config.root.device_id(), Scope::Fleet, 1)
                .map_err(|e| format!("fleet key: {e}"))?;
            fleet.add_key(Scope::Fleet, 1, key);
            // A wrap of epoch 1 already there, unreadable to the root: never a second key.
            match publish_fleet_key(&control, &identity, &fleet, 1, &identity.public()).await {
                Ok(true) => {
                    fleet_epoch = 1;
                    save_fleet(&mut store, config.item, 1, true).map_err(|e| failed("index", e))?;
                }
                Ok(false) | Err(_) => fleet.remove_key(Scope::Fleet, 1),
            }
        } else if fleet_epoch > fleet_floor {
            save_fleet(&mut store, config.item, fleet_epoch, false)
                .map_err(|e| failed("index", e))?;
        }
        let fleet_trust = fleet.trust().version();
        let guarded = GuardedRoot::<Here>::open(
            &config.item_root,
            std::slice::from_ref(&config.item_root),
            config.item,
        )
        .map_err(|e| format!("item_root: {e}"))?;
        let bin = guarded
            .open_trash(&config.home_trash)
            .map_err(|e| format!("home_trash: {e}"))?;
        let link = Link::new(
            Self::client(&config, &connector, &identity, &clock),
            copy(&identity),
            config.item,
            epoch,
        );
        let member = Member::open(
            link,
            GuardedDisk::<Here>::new(guarded, bin, config.kind),
            identity.public().device_id(),
            config.kind,
            &store,
        )
        .map_err(|e| failed("member", e))?;
        // The remote features never keep the device from syncing: without their state they
        // are off, and the status says why.
        let remote = Remote::open(RemoteSetup {
            state_dir: &config.state_dir,
            me: identity.public().device_id(),
            root: config.root.device_id(),
            primary: (&config.item_root, config.item),
            trash: &config.home_trash,
            // The app's own trash only in the Android app: elsewhere `home_trash` is the
            // system's, which the app never empties (security review of D58, L5).
            app_trash: cfg!(target_os = "android") && config.kind == DeviceKind::Android,
            clock: clock.clone(),
        });
        let mut agent = Self {
            config,
            connector,
            identity,
            clock,
            fleet,
            control,
            member,
            store,
            hub: None,
            hub_trust: 0,
            epoch,
            head_at: is_root.then_some(mono_now),
            fleet_epoch,
            fleet_floor: fleet_floor.max(fleet_epoch),
            fleet_trust,
            clock_max,
            remote_error: remote.as_ref().err().cloned(),
            remote: remote.ok().map(Arc::new),
            fleet_error: None,
            extras: Vec::new(),
            #[cfg(any(target_os = "linux", target_os = "android"))]
            trash_at: None,
            trash_error: None,
        };
        agent.note_clock().map_err(|e| failed("clock", e))?;
        if agent.is_root() {
            agent.refresh_hub().await.map_err(|e| failed("hub", e))?;
        }
        Ok(agent)
    }

    /// A member takes the newest fleet key once the root wrapped it, and again after the trust
    /// list changed (an admission, or a revocation that rotated it).
    async fn refresh_fleet_key(&mut self) -> Result<(), RuntimeError> {
        let version = self.fleet.trust().version();
        if self.fleet_epoch > 0 && version == self.fleet_trust {
            return Ok(());
        }
        if self.fleet_floor > 0 {
            fetch_fleet_key(
                &self.control,
                &self.identity,
                &mut self.fleet,
                self.fleet_floor,
            )
            .await?;
        }
        let newest = newest_fleet_epoch(
            &self.control,
            &self.identity,
            &mut self.fleet,
            self.fleet_floor,
        )
        .await?;
        let usable = usable_fleet_epoch(newest, self.fleet_floor, &self.fleet);
        if usable > self.fleet_floor {
            save_fleet(&mut self.store, self.config.item, usable, false)?;
            self.fleet_floor = usable;
        }
        self.fleet_epoch = usable;
        if usable > 0 {
            self.fleet_trust = version;
        }
        Ok(())
    }

    /// The newest fleet key epoch this device holds (0: none yet).
    pub fn fleet_epoch(&self) -> u64 {
        self.fleet_epoch
    }

    /// Shares and remote operations, for the local UI to read and queue; `None` when they are
    /// off (`remote_error`).
    pub fn remote(&self) -> Option<Arc<Remote>> {
        self.remote.clone()
    }

    /// Why the remote features are off or waiting, when they are: their state could not be
    /// opened, or the newest fleet key could not be taken.
    pub fn remote_error(&self) -> Option<&str> {
        self.remote_error.as_deref().or(self.fleet_error)
    }

    /// One round of the remote features (ADR-010), apart from the sync round and more often
    /// while something is going on. Nothing happens before this device holds a fleet key, or
    /// while its trust list is not fresh (a revocation may be withheld, ADR-005 §2). Returns
    /// whether to come back soon.
    pub async fn remote_round(&mut self) -> Result<bool, RuntimeError> {
        let Some(remote) = self.remote.clone() else {
            return Ok(false);
        };
        let clock = self.clock.clone();
        let me = self.device_id();
        // What waits to be sent fails at once, with the reason, rather than wait unseen.
        if self.fleet_epoch == 0 {
            remote.idle("op.no_fleet_key");
            return Ok(false);
        }
        if self
            .fleet
            .trust()
            .active(me, &crate::bootstrap::ClockRef(&*clock))
            .is_err()
        {
            remote.idle("runtime.trust_stale");
            return Ok(false);
        }
        let others = self
            .fleet
            .trust()
            .members()
            .iter()
            .filter(|m| m.status == MemberStatus::Active && m.public.device_id() != me)
            .map(|m| m.public.device_id())
            .collect();
        let revoked = self
            .fleet
            .trust()
            .members()
            .iter()
            .filter(|m| m.status == MemberStatus::Revoked)
            .map(|m| m.public.device_id())
            .collect();
        let wall = clock.wall().map_err(|_| RuntimeError::Clock)?;
        let at = Round {
            channel: &self.control,
            identity: &self.identity,
            keyring: &self.fleet,
            clock: &*clock,
            epoch: self.fleet_epoch,
            others,
            revoked,
            now_ms: wall.unix_ms(),
            mono: clock.mono(),
            civil: wall.to_local_civil().map_err(|_| RuntimeError::Clock)?,
        };
        remote.round(&at).await
    }

    /// What the local UI shows; cheap, nothing is read from disk or the depot.
    pub fn status(&self) -> AgentStatus {
        AgentStatus {
            device: self.device_id(),
            kind: self.config.kind,
            root: self.is_root(),
            trust_version: self.fleet.trust().version(),
            members: self
                .fleet
                .trust()
                .members()
                .iter()
                .map(|m| MemberView {
                    device: m.public.device_id(),
                    kind: m.kind,
                    active: m.status == MemberStatus::Active,
                })
                .collect(),
            depot_host: self.config.depot_host.as_str().to_owned(),
            item: self.config.item,
            item_root: self.config.item_root.clone(),
            pending: self.member.pending(),
            findings: self.member.findings.iter().cloned().collect(),
            extras: self.extra_status(),
            trash_error: self.trash_error.clone(),
        }
    }

    /// The newest trust list this device applied.
    pub fn trust_version(&self) -> u64 {
        self.fleet.trust().version()
    }

    pub fn device_id(&self) -> DeviceId {
        self.identity.public().device_id()
    }

    /// `admit` with the device's public key as `public_hex` shows it on that device.
    pub async fn admit_hex(&mut self, hex: &str, kind: DeviceKind) -> Result<u64, String> {
        let public = crate::config::public(hex, "device key")?;
        self.admit(public, kind).await.map_err(|e| e.to_string())
    }

    pub fn device(&self) -> PublicIdentity {
        self.identity.public()
    }

    pub fn findings(&self) -> &std::collections::BTreeSet<String> {
        &self.member.findings
    }

    /// Proposals of this device the hub has not answered yet.
    pub fn pending(&self) -> usize {
        self.member.pending()
    }

    /// On the root, after the trust list changed: wrap the item key to every active member and
    /// rebuild the hub with the new members.
    async fn refresh_hub(&mut self) -> Result<(), RuntimeError> {
        let version = self.fleet.trust().version();
        if self.hub.is_some() && version == self.hub_trust {
            return Ok(());
        }
        let members: Vec<(PublicIdentity, DeviceKind)> = self
            .fleet
            .trust()
            .members()
            .iter()
            .filter(|m| m.status == MemberStatus::Active)
            .map(|m| (m.public.clone(), m.kind))
            .collect();
        // Every epoch the root holds, to every active member: one admitted after a rotation
        // reads what was sealed before it too.
        for (public, _) in &members {
            for epoch in FIRST_EPOCH..=self.epoch {
                if self
                    .fleet
                    .key(Scope::Item(self.config.item), epoch)
                    .is_some()
                {
                    publish_item_key(
                        &self.control,
                        &self.identity,
                        &self.fleet,
                        self.config.item,
                        epoch,
                        public,
                    )
                    .await?;
                }
            }
        }
        // The fleet key too, every epoch held (ADR-010 §4).
        for (public, _) in &members {
            for epoch in 1..=self.fleet_epoch {
                if self.fleet.key(Scope::Fleet, epoch).is_some() {
                    publish_fleet_key(&self.control, &self.identity, &self.fleet, epoch, public)
                        .await?;
                }
            }
        }
        let devices: Vec<(DeviceId, DeviceKind)> =
            members.iter().map(|(p, k)| (p.device_id(), *k)).collect();
        let hub_dir = self
            .config
            .state_dir
            .join(self.config.item.to_string())
            .join("hub");
        fs::create_dir_all(&hub_dir)
            .map_err(|_| RuntimeError::Store(cpfs_index::StoreError::Io))?;
        // The previous hub's store is closed before the new one opens it.
        self.hub = None;
        let store = Store::open(&hub_dir)?;
        let hub = Hub::new(
            Self::client(&self.config, &self.connector, &self.identity, &self.clock),
            copy(&self.identity),
            self.config.item,
            self.epoch,
            TERM,
            &devices,
            &store,
        )?;
        self.hub = Some((hub, store));
        self.hub_trust = version;
        Ok(())
    }

    /// The root admits a device: the next trust list holds every current member and `public`.
    pub async fn admit(
        &mut self,
        public: PublicIdentity,
        kind: DeviceKind,
    ) -> Result<u64, RuntimeError> {
        if !self.is_root() {
            return Err(RuntimeError::NotRoot);
        }
        let mut members: Vec<TrustMember> = self
            .fleet
            .trust()
            .members()
            .iter()
            .filter(|m| m.public != public)
            .cloned()
            .collect();
        members.push(TrustMember {
            public,
            kind,
            status: MemberStatus::Active,
        });
        members.sort_by(|x, y| {
            x.public
                .device_id()
                .as_bytes()
                .cmp(y.public.device_id().as_bytes())
        });
        follow_trust(&self.control, &mut self.fleet).await?;
        let n =
            publish_trust_list(&self.control, &self.identity, &mut self.fleet, &members).await?;
        self.vouch().await?;
        self.refresh_hub().await?;
        Ok(n)
    }

    /// At a revocation the fleet key rotates too, in the same order as the item key (ADR-010 §4):
    /// the revoked device keeps only what was sealed before. It goes on from the newest epoch
    /// this device ever held. It fails closed (security review of S3, F4): a wrap of the next
    /// epoch already there is taken over when it opens, and otherwise the revocation stops
    /// before the trust list, rather than leave the fleet on a key the revoked device holds or
    /// make a second key for an epoch.
    async fn rotate_fleet_key(&mut self, keep: &[PublicIdentity]) -> Result<(), RuntimeError> {
        let floor = self.fleet_floor;
        if floor > 0 && self.fleet.key(Scope::Fleet, floor).is_none() {
            return Err(RuntimeError::MissingKey);
        }
        let current =
            newest_fleet_epoch(&self.control, &self.identity, &mut self.fleet, floor).await?;
        let next = current.checked_add(1).ok_or(RuntimeError::MissingKey)?;
        let key = EpochKey::generate(self.config.root.device_id(), Scope::Fleet, next)?;
        self.fleet.add_key(Scope::Fleet, next, key);
        let me = self.identity.public();
        if !publish_fleet_key(&self.control, &self.identity, &self.fleet, next, &me).await? {
            // Another key of this epoch is there already: an earlier attempt's, taken over when
            // it opens for this device; one that does not open stops the revocation.
            self.fleet.remove_key(Scope::Fleet, next);
            if !fetch_fleet_key(&self.control, &self.identity, &mut self.fleet, next).await? {
                return Err(RuntimeError::MissingKey);
            }
        }
        self.fleet_epoch = next;
        self.fleet_floor = next;
        save_fleet(&mut self.store, self.config.item, next, true)?;
        for public in keep {
            publish_fleet_key(&self.control, &self.identity, &self.fleet, next, public).await?;
        }
        Ok(())
    }

    /// The root signs a head for its newest list now, and keeps both.
    async fn vouch(&mut self) -> Result<(), RuntimeError> {
        publish_head(&self.control, &self.identity, &mut self.fleet, &*self.clock).await?;
        self.head_at = Some(self.clock.mono());
        save_trust(&mut self.store, self.config.item, &self.fleet)
    }

    /// The root revokes a device (ADR-005 §5): the next trust list marks it revoked (the depot
    /// refuses it from then on), a head goes out at once, and the item key moves to a new epoch
    /// wrapped only to the devices still active. What was sealed before stays readable to them
    /// with the older keys; the revoked device keeps only what it already had (Q2).
    pub async fn revoke(&mut self, device: DeviceId) -> Result<u64, RuntimeError> {
        if !self.is_root() || device == self.identity.public().device_id() {
            return Err(RuntimeError::NotRoot);
        }
        follow_trust(&self.control, &mut self.fleet).await?;
        // Nothing changes when the fleet key could not move on with the rest (see
        // `rotate_fleet_key`).
        if self.fleet_floor > 0 && self.fleet.key(Scope::Fleet, self.fleet_floor).is_none() {
            return Err(RuntimeError::MissingKey);
        }
        // The new key first, in an order a crash cannot split (review of R7a, MEDIUM-3): a
        // rotation an earlier attempt already published is taken over, never made twice; the
        // root's own wrap and the epoch mark come before any other wrap, the list and the head.
        let current = newest_epoch(
            &self.control,
            &self.identity,
            &mut self.fleet,
            self.config.item,
            self.epoch,
        )
        .await?;
        let next = current + 1;
        let key = EpochKey::generate(
            self.config.root.device_id(),
            Scope::Item(self.config.item),
            next,
        )?;
        self.fleet.add_key(Scope::Item(self.config.item), next, key);
        let me = self.identity.public();
        publish_item_key(
            &self.control,
            &self.identity,
            &self.fleet,
            self.config.item,
            next,
            &me,
        )
        .await?;
        self.epoch = next;
        save_epoch(&mut self.store, self.config.item, next)?;
        self.member.link_mut().set_epoch(next);
        let keep: Vec<PublicIdentity> = self
            .fleet
            .trust()
            .members()
            .iter()
            .filter(|m| m.status == MemberStatus::Active && m.public.device_id() != device)
            .map(|m| m.public.clone())
            .collect();
        for public in &keep {
            publish_item_key(
                &self.control,
                &self.identity,
                &self.fleet,
                self.config.item,
                next,
                public,
            )
            .await?;
        }
        self.rotate_extra_keys(&keep).await?;
        self.rotate_fleet_key(&keep).await?;
        let members: Vec<TrustMember> = self
            .fleet
            .trust()
            .members()
            .iter()
            .map(|m| TrustMember {
                status: if m.public.device_id() == device {
                    MemberStatus::Revoked
                } else {
                    m.status
                },
                ..m.clone()
            })
            .collect();
        let n =
            publish_trust_list(&self.control, &self.identity, &mut self.fleet, &members).await?;
        self.vouch().await?;
        // Rebuilt with the active members only.
        self.hub = None;
        self.refresh_hub().await?;
        Ok(n)
    }

    /// One round: follow the trust lists, sync the member, and on the root run the hub. Returns
    /// whether anything happened or is still waiting.
    /// Keeps the latest wall-clock time seen; refuses a clock that went back.
    fn note_clock(&mut self) -> Result<(), RuntimeError> {
        let now = check_clock(&*self.clock, self.clock_max)?;
        if now > self.clock_max.saturating_add(60_000) {
            let bytes = u64::try_from(now).unwrap_or(0).to_be_bytes();
            self.store.commit_member(
                self.config.item,
                &MemberWrite {
                    marks: &[(CLOCK_MARK, &bytes)],
                    ..MemberWrite::default()
                },
            )?;
            self.clock_max = now;
        }
        Ok(())
    }

    pub async fn round(&mut self) -> Result<bool, RuntimeError> {
        self.note_clock()?;
        let before = (
            self.fleet.trust().version(),
            self.fleet.trust().max_head_counter(),
        );
        follow_trust(&self.control, &mut self.fleet).await?;
        if self.is_root() {
            let due = self
                .head_at
                .is_none_or(|at| self.clock.mono().since(at).is_none_or(|d| d >= HEAD_EVERY));
            if due || self.fleet.trust().version() != before.0 {
                self.vouch().await?;
            }
            self.refresh_hub().await?;
        } else {
            // No fresh word from the root for 72 hours: stop before syncing anything (Q5).
            if !follow_heads(&self.control, &mut self.fleet, &*self.clock).await? {
                return Err(RuntimeError::TrustStale);
            }
            let epoch = newest_epoch(
                &self.control,
                &self.identity,
                &mut self.fleet,
                self.config.item,
                self.epoch,
            )
            .await?;
            if epoch != self.epoch {
                self.epoch = epoch;
                save_epoch(&mut self.store, self.config.item, epoch)?;
                self.member.link_mut().set_epoch(epoch);
            }
            // A fleet key that cannot be taken now only keeps the remote features on the key
            // they have (or waiting); the next round tries again.
            self.fleet_error = self
                .refresh_fleet_key()
                .await
                .err()
                .map(|e| cpfs_core_types::Classify::code(&e));
        }
        let after = (
            self.fleet.trust().version(),
            self.fleet.trust().max_head_counter(),
        );
        if after != before {
            save_trust(&mut self.store, self.config.item, &self.fleet)?;
        }
        let clock = self.clock.clone();
        let mut busy = self
            .member
            .sync(&mut self.store, &self.fleet, &*clock)
            .await?;
        if let Some((hub, store)) = &mut self.hub {
            busy |= hub.round(store, &self.fleet, &*clock).await?.events > 0;
        }
        busy |= self.round_extras().await?;
        self.sweep_trash();
        Ok(busy)
    }

    /// On Android, once an hour: what sync trashed 30 days ago or more goes for good (D15).
    /// A failure never stops sync; the status says what went wrong.
    fn sweep_trash(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // Only the Android app owns its trash (security review of D58, L5).
            if !cfg!(target_os = "android") || self.config.kind != DeviceKind::Android {
                return;
            }
            let now = self.clock.mono();
            if self
                .trash_at
                .is_some_and(|at| now.since(at).is_some_and(|d| d < TRASH_EVERY))
            {
                return;
            }
            self.trash_at = Some(now);
            let place = crate::app_trash::Place {
                primary: (&self.config.item_root, self.config.item),
                trash: &self.config.home_trash,
            };
            self.trash_error = match self.clock.wall() {
                Err(_) => Some("runtime.clock".to_owned()),
                Ok(wall) => match place.expire(wall) {
                    Ok(swept) if swept.left == 0 => None,
                    Ok(swept) => Some(format!("trash.left={}", swept.left)),
                    Err(code) => Some(code.to_owned()),
                },
            };
        }
    }
}
