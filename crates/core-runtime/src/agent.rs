//! One agent on Linux (SPEC-core-runtime R5, D45): its device key, its link to the depot, the
//! fleet it follows, the member of its sync item and, on the trust root, the hub.
//! - The device key is created once in the state directory (0600) and never leaves it.
//! - A new device is admitted by hand: its public key is shown on it, the owner gives it to the
//!   root (`admit`), the root publishes the next trust list and wraps the item key to it.
//! - The trust root is the hub of every item (D5'); it creates the item key once and wraps it to
//!   itself too, so a restart takes it back from the depot like any member.
use crate::{
    AgentConfig, Fleet, Hub, Link, LinuxDisk, Member, RuntimeError, fetch_item_key, follow_trust,
    publish_item_key, publish_trust_list,
};
use cpfs_channel::{
    Connector, DepotClient, HttpClient,
    proto::{Signer, Verifier},
};
use cpfs_core_types::{Clock, DeviceId, DeviceKind};
use cpfs_identity_crypto::{
    EpochKey, Identity, Member as TrustMember, MemberStatus, PublicIdentity, Scope, TrustState,
};
use cpfs_index::Store;
use cpfs_path_model::Linux;
use cpfs_platform_adapters::guarded_fs::GuardedRoot;
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::Path,
    sync::Arc,
};

/// The device key in the state directory.
pub const DEVICE_KEY: &str = "device.key";
const EPOCH: u64 = 1;
const TERM: u64 = 1;

/// Reads the device key, or creates it once (`create_new`: an existing file is never replaced).
pub fn load_or_create_identity(dir: &Path) -> Result<Identity, String> {
    fs::create_dir_all(dir).map_err(|e| format!("state_dir: {e}"))?;
    let path = dir.join(DEVICE_KEY);
    match fs::File::open(&path) {
        Ok(mut file) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)
                .map_err(|e| format!("{DEVICE_KEY}: {e}"))?;
            let bytes: [u8; 64] = bytes
                .try_into()
                .map_err(|_| format!("{DEVICE_KEY}: not 64 bytes"))?;
            let (signing, exchange) = bytes.split_at(32);
            Ok(Identity::from_secrets(
                signing.try_into().map_err(|_| DEVICE_KEY.to_owned())?,
                exchange.try_into().map_err(|_| DEVICE_KEY.to_owned())?,
            ))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let identity = Identity::generate().map_err(|e| format!("key: {e}"))?;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options
                .open(&path)
                .map_err(|e| format!("{DEVICE_KEY}: {e}"))?;
            file.write_all(&*identity.export_secrets())
                .and_then(|()| file.sync_all())
                .map_err(|e| format!("{DEVICE_KEY}: {e}"))?;
            Ok(identity)
        }
        Err(e) => Err(format!("{DEVICE_KEY}: {e}")),
    }
}

/// This device's public identity as 128 hex digits: what the owner gives the root to admit it.
pub fn public_hex(public: &PublicIdentity) -> String {
    let mut keys = public.signing_key().to_vec();
    keys.extend_from_slice(public.exchange_key());
    cpfs_channel::proto::hex(&keys)
}

fn copy(id: &Identity) -> Identity {
    let secrets = id.export_secrets();
    let (signing, exchange) = secrets.split_at(32);
    let mut s = [0; 32];
    let mut x = [0; 32];
    s.copy_from_slice(signing);
    x.copy_from_slice(exchange);
    Identity::from_secrets(s, x)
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
    GuardedRoot::<Linux>::init(
        &config.item_root,
        std::slice::from_ref(&config.item_root),
        config.item,
    )
    .map(drop)
    .map_err(|e| format!("item_root: {e}"))
}

pub struct Agent {
    config: AgentConfig,
    connector: Connector,
    identity: Identity,
    clock: Arc<dyn Clock>,
    fleet: Fleet,
    control: Client,
    member: Member<Client, LinuxDisk>,
    store: Store,
    hub: Option<(Hub<Client>, Store)>,
    /// The trust list the hub was built for and the keys were wrapped under.
    hub_trust: u64,
}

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
        let trust = if is_root {
            TrustState::for_root(&identity)
        } else {
            TrustState::for_public_root(config.root.clone())
        };
        let mut fleet = Fleet::new(config.root.clone(), trust);
        fleet.set_hub(config.item, TERM, config.root.device_id());
        let failed = |what: &str, e: RuntimeError| format!("{what}: {e}");
        follow_trust(&control, &mut fleet)
            .await
            .map_err(|e| failed("trust lists", e))?;
        if is_root && fleet.trust().version() == 0 {
            let me = TrustMember {
                public: identity.public(),
                kind: config.kind,
                status: MemberStatus::Active,
            };
            publish_trust_list(&control, &identity, &mut fleet, &[me])
                .await
                .map_err(|e| failed("first trust list", e))?;
        }
        let have = fetch_item_key(&control, &identity, &mut fleet, config.item, EPOCH, TERM)
            .await
            .map_err(|e| failed("item key", e))?;
        if !have {
            if !is_root {
                return Err(
                    "item key: not wrapped for this device yet (admit it on the root)".into(),
                );
            }
            let key = EpochKey::generate(config.root.device_id(), Scope::Item(config.item), EPOCH)
                .map_err(|e| format!("item key: {e}"))?;
            fleet.add_key(Scope::Item(config.item), EPOCH, key);
            publish_item_key(
                &control,
                &identity,
                &fleet,
                config.item,
                EPOCH,
                &identity.public(),
            )
            .await
            .map_err(|e| failed("item key", e))?;
        }
        let item_dir = config.state_dir.join(config.item.to_string());
        let member_dir = item_dir.join("member");
        fs::create_dir_all(&member_dir).map_err(|e| format!("state_dir: {e}"))?;
        let store = Store::open(&member_dir).map_err(|e| format!("index: {e}"))?;
        let guarded = GuardedRoot::<Linux>::open(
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
            EPOCH,
        );
        let member = Member::open(
            link,
            LinuxDisk::new(guarded, bin, config.kind),
            identity.public().device_id(),
            config.kind,
            &store,
        )
        .map_err(|e| failed("member", e))?;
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
        };
        if agent.is_root() {
            agent.refresh_hub().await.map_err(|e| failed("hub", e))?;
        }
        Ok(agent)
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
        for (public, _) in &members {
            publish_item_key(
                &self.control,
                &self.identity,
                &self.fleet,
                self.config.item,
                EPOCH,
                public,
            )
            .await?;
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
            EPOCH,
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
        let n =
            publish_trust_list(&self.control, &self.identity, &mut self.fleet, &members).await?;
        self.refresh_hub().await?;
        Ok(n)
    }

    /// One round: follow the trust lists, sync the member, and on the root run the hub. Returns
    /// whether anything happened or is still waiting.
    pub async fn round(&mut self) -> Result<bool, RuntimeError> {
        follow_trust(&self.control, &mut self.fleet).await?;
        if self.is_root() {
            self.refresh_hub().await?;
        }
        let clock = self.clock.clone();
        let mut busy = self
            .member
            .sync(&mut self.store, &self.fleet, &*clock)
            .await?;
        if let Some((hub, store)) = &mut self.hub {
            busy |= hub.round(store, &self.fleet, &*clock).await?.events > 0;
        }
        Ok(busy)
    }
}
