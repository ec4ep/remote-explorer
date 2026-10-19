//! The agent's configuration (CAPABILITY-MAP `core-runtime`: configuration model, explicit
//! proxy; D17). `key = value` lines; a line whose first character is `#` is a comment; every key
//! at most once, nothing unknown. The proxy comes only from here, never from the environment.
//!
//! ```text
//! kind = ubuntu
//! state_dir = /home/me/.local/state/cpfs
//! depot_host = depot.example.org
//! # the depot's reply key, pinned (128 hex)
//! depot_key = <128 hex>
//! # mandatory on ubuntu (the company proxy), refused with loopback_port
//! proxy = http://proxy.example.com:80
//! # only on the machine that runs the depot: reach it on 127.0.0.1
//! loopback_port = 8787
//! root = <128 hex>
//! item = <26 base32>
//! item_root = /home/me/Sync
//! # the trash on the item's own mount: the freedesktop one on Ubuntu, the app's on Android
//! # (`/storage/emulated/0/.cpfs-trash`, ADR-007, D57); Windows keeps its trash in the root
//! home_trash = /home/me/.local/share/Trash
//! interval_secs = 30
//! # the local UI and its API, on 127.0.0.1 only (SPEC-control-api CA1)
//! ui_port = 47390
//! ```
use cpfs_channel::{
    Connector, Host, NetConfig, NetProfile, ProxyAddr, TlsRoots,
    proto::{hex_array, number},
};
use cpfs_core_types::{DeviceKind, SyncItemId};
use cpfs_identity_crypto::PublicIdentity;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub kind: DeviceKind,
    pub state_dir: PathBuf,
    pub depot_host: Host,
    pub depot_key: PublicIdentity,
    pub proxy: Option<ProxyAddr>,
    pub loopback_port: Option<u16>,
    pub root: PublicIdentity,
    pub item: SyncItemId,
    pub item_root: PathBuf,
    pub home_trash: PathBuf,
    pub interval: Duration,
    /// Port of the local UI and its API, on 127.0.0.1 only.
    pub ui_port: u16,
}

/// The local UI's port when the configuration names none.
pub const UI_PORT: u16 = 47390;

const KEYS: [&str; 12] = [
    "kind",
    "state_dir",
    "depot_host",
    "depot_key",
    "proxy",
    "loopback_port",
    "root",
    "item",
    "item_root",
    "home_trash",
    "interval_secs",
    "ui_port",
];

pub(crate) fn public(text: &str, key: &str) -> Result<PublicIdentity, String> {
    let bytes: [u8; 64] =
        hex_array(text).map_err(|_| format!("{key}: 128 lowercase hex digits"))?;
    let (signing, exchange) = bytes.split_at(32);
    PublicIdentity::new(
        signing.try_into().map_err(|_| key.to_owned())?,
        exchange.try_into().map_err(|_| key.to_owned())?,
    )
    .map_err(|_| format!("{key}: not a valid public identity"))
}

/// Only `state_dir`, from a file that may not be complete yet: a new device shows its key before
/// the root's key is known (the root itself first of all).
pub fn parse_state_dir(text: &str) -> Result<PathBuf, String> {
    let mut found = None;
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "state_dir"
        {
            if found.is_some() {
                return Err(format!("line {}: state_dir given twice", i + 1));
            }
            found = Some(PathBuf::from(value.trim()));
        }
    }
    found.ok_or("missing state_dir".to_owned())
}

pub fn parse_agent_config(text: &str) -> Result<AgentConfig, String> {
    let mut values = HashMap::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .ok_or(format!("line {}: expected key = value", i + 1))?;
        if !KEYS.contains(&key) {
            return Err(format!("line {}: unknown key {key}", i + 1));
        }
        if values.insert(key, value).is_some() {
            return Err(format!("line {}: {key} given twice", i + 1));
        }
    }
    let get = |key: &str| values.get(key).copied().ok_or(format!("missing {key}"));
    let kind = match get("kind")? {
        "ubuntu" => DeviceKind::Ubuntu,
        "windows" => DeviceKind::Windows,
        "android" => DeviceKind::Android,
        _ => return Err("kind: ubuntu, windows or android".into()),
    };
    let proxy = values
        .get("proxy")
        .map(|p| ProxyAddr::parse(p).map_err(|_| "proxy: http://host:port".to_owned()))
        .transpose()?;
    let loopback_port = values
        .get("loopback_port")
        .map(|p| {
            number(p)
                .ok()
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p != 0)
                .ok_or("loopback_port: 1-65535".to_owned())
        })
        .transpose()?;
    let interval = values
        .get("interval_secs")
        .map(|s| {
            number(s)
                .ok()
                .filter(|s| (5..=3600).contains(s))
                .ok_or("interval_secs: 5-3600".to_owned())
        })
        .transpose()?
        .unwrap_or(30);
    let ui_port = values
        .get("ui_port")
        .map(|p| {
            number(p)
                .ok()
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p != 0)
                .ok_or("ui_port: 1-65535".to_owned())
        })
        .transpose()?
        .unwrap_or(UI_PORT);
    let config = AgentConfig {
        kind,
        state_dir: PathBuf::from(get("state_dir")?),
        depot_host: Host::parse(get("depot_host")?)
            .map_err(|_| "depot_host: a lowercase DNS name".to_owned())?,
        depot_key: public(get("depot_key")?, "depot_key")?,
        proxy,
        loopback_port,
        root: public(get("root")?, "root")?,
        item: SyncItemId::parse(get("item")?).map_err(|_| "item: 26 base32 characters")?,
        item_root: PathBuf::from(get("item_root")?),
        // The freedesktop trash of Linux, the app's trash on Android (D57); Windows keeps its
        // own in the root.
        home_trash: match (values.get("home_trash"), kind) {
            (Some(path), _) => PathBuf::from(path),
            (None, DeviceKind::Ubuntu | DeviceKind::Android) => {
                return Err("missing home_trash".into());
            }
            (None, DeviceKind::Windows) => PathBuf::new(),
        },
        interval: Duration::from_secs(interval),
        ui_port,
    };
    // Checked now, before anything starts: a company machine without its proxy, or one that
    // tries the loopback route, is a configuration error (D17).
    config.connector_checked()?;
    if config.kind == DeviceKind::Android
        && let Some(why) = android_root_refused(&config.item_root)
    {
        return Err(format!("item_root: {why}"));
    }
    Ok(config)
}

/// Why `path` cannot be a sync folder on Android (ADR-006 §13): inside `Android/data` or
/// `Android/obb` (other apps' private folders, removed with them), or a whole storage volume.
/// Shared storage ignores case, and so does this check.
pub fn android_root_refused(path: &Path) -> Option<&'static str> {
    let names: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(n) => Some(n.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();
    if names
        .windows(2)
        .any(|w| w[0] == "android" && (w[1] == "data" || w[1] == "obb"))
    {
        return Some("not inside Android/data or Android/obb");
    }
    let volume = match names.as_slice() {
        [storage, emulated, _user] => storage == "storage" && emulated == "emulated",
        [storage, _id] => storage == "storage",
        [one] => one == "sdcard" || one == "storage",
        [] => true,
        _ => false,
    };
    volume.then_some("a folder inside the storage, not the whole storage")
}

/// The route to a depot on `127.0.0.1:port`, for the machine that runs it and for tests that hand
/// it to `Agent::start_with`.
pub fn loopback_route(port: u16) -> Result<Connector, String> {
    let open = NetConfig::new(NetProfile::Open, None).map_err(|e| format!("route: {e}"))?;
    Connector::loopback(&open, port).map_err(|e| format!("route: {e}"))
}

impl AgentConfig {
    /// The Ubuntu machine always goes through the company proxy; the others may use one.
    pub fn net(&self) -> Result<NetConfig, String> {
        let profile = match self.kind {
            DeviceKind::Ubuntu => NetProfile::CompanyProxy,
            DeviceKind::Windows | DeviceKind::Android => NetProfile::Open,
        };
        NetConfig::new(profile, self.proxy.clone())
            .map_err(|_| "proxy: mandatory on ubuntu (the company proxy, D17)".to_owned())
    }

    fn connector_checked(&self) -> Result<(), String> {
        let net = self.net()?;
        if let Some(port) = self.loopback_port {
            if self.proxy.is_some() {
                return Err("loopback_port: not with a proxy".into());
            }
            Connector::loopback(&net, port)
                .map_err(|_| "loopback_port: only where the depot runs, never on ubuntu")?;
        }
        Ok(())
    }

    /// How this device reaches the depot: on 127.0.0.1 where it runs, else HTTPS (through the
    /// proxy when one is set) with the Mozilla roots.
    pub fn connector(&self) -> Result<Connector, String> {
        let net = self.net()?;
        match self.loopback_port {
            Some(port) => Connector::loopback(&net, port).map_err(|e| format!("depot: {e}")),
            None => Ok(Connector::new(
                net,
                &TlsRoots::webpki().map_err(|e| format!("tls: {e}"))?,
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_identity_crypto::Identity;

    fn hex_of(id: &Identity) -> String {
        let public = id.public();
        let mut keys = public.signing_key().to_vec();
        keys.extend_from_slice(public.exchange_key());
        cpfs_channel::proto::hex(&keys)
    }

    fn text(kind: &str, net: &str) -> String {
        let depot = Identity::from_secrets([1; 32], [2; 32]);
        let root = Identity::from_secrets([3; 32], [4; 32]);
        format!(
            "# agent\nkind = {kind}\nstate_dir = /var/x#1\ndepot_host = depot.example.org\n\
             depot_key = {}\nroot = {}\nitem = {}\nitem_root = /home/me/Sync\n\
             home_trash = /home/me/.local/share/Trash\n{net}",
            hex_of(&depot),
            hex_of(&root),
            SyncItemId::from_bytes([7; 16])
        )
    }

    #[test]
    fn a_complete_config_parses() {
        let c =
            parse_agent_config(&text("ubuntu", "proxy = http://proxy.example.com:80\n")).unwrap();
        assert_eq!(c.kind, DeviceKind::Ubuntu);
        assert_eq!(c.interval, Duration::from_secs(30));
        assert_eq!(c.ui_port, UI_PORT);
        assert_eq!(c.state_dir, PathBuf::from("/var/x#1"));
        assert_eq!(c.root, Identity::from_secrets([3; 32], [4; 32]).public());
        assert!(c.connector().is_ok());
        let w = parse_agent_config(&text(
            "windows",
            "loopback_port = 8787\ninterval_secs = 5\n",
        ))
        .unwrap();
        assert_eq!(
            (w.loopback_port, w.interval),
            (Some(8787), Duration::from_secs(5))
        );
        assert!(w.connector().is_ok());
        // Windows keeps its trash in the root: no home trash needed there, but on Ubuntu and
        // Android.
        let no_trash = |kind: &str, net: &str| {
            text(kind, net).replace("home_trash = /home/me/.local/share/Trash\n", "")
        };
        let w = parse_agent_config(&no_trash("windows", "loopback_port = 8787\n")).unwrap();
        assert_eq!(w.home_trash, PathBuf::new());
        assert!(
            parse_agent_config(&no_trash("ubuntu", "proxy = http://p.example.com:80\n"))
                .err()
                .unwrap_or_default()
                .contains("missing home_trash")
        );
        assert!(
            parse_agent_config(&no_trash("android", ""))
                .err()
                .unwrap_or_default()
                .contains("missing home_trash")
        );
        assert!(
            parse_agent_config(&text("android", ""))
                .unwrap()
                .connector()
                .is_ok()
        );
    }

    #[test]
    fn android_sync_folders_stay_out_of_app_folders_and_whole_volumes() {
        for bad in [
            "/storage/emulated/0/Android/data/x",
            "/storage/emulated/0/android/OBB",
            "/storage/emulated/0/Android/data",
            "/storage/emulated/0",
            "/storage/emulated/0/",
            "/storage/1234-ABCD",
            "/sdcard",
            "/",
        ] {
            assert!(android_root_refused(Path::new(bad)).is_some(), "{bad}");
        }
        for good in [
            "/storage/emulated/0/CPFS",
            "/storage/emulated/0/Music",
            "/storage/1234-ABCD/Sync",
            "/storage/emulated/0/Android/media/x",
            "/storage/emulated/0/Documents/data",
        ] {
            assert_eq!(android_root_refused(Path::new(good)), None, "{good}");
        }
        let phone = text("android", "").replace(
            "item_root = /home/me/Sync",
            "item_root = /storage/emulated/0/Android/data/vn.cpfs.app/files",
        );
        assert!(
            parse_agent_config(&phone)
                .err()
                .unwrap_or_default()
                .starts_with("item_root: not inside Android/data")
        );
        // Only the Android kind is held to it.
        let desk = text("windows", "loopback_port = 8787\n").replace(
            "item_root = /home/me/Sync",
            "item_root = /storage/emulated/0",
        );
        assert!(parse_agent_config(&desk).is_ok());
    }

    #[test]
    fn a_loopback_route_needs_a_port() {
        assert!(loopback_route(8787).is_ok());
        assert!(loopback_route(0).is_err());
    }

    #[test]
    fn the_state_dir_alone_is_enough_to_show_a_key() {
        assert_eq!(
            parse_state_dir("kind = ubuntu\n# no root yet\nstate_dir = /var/x\n"),
            Ok(PathBuf::from("/var/x"))
        );
        assert!(parse_state_dir("kind = ubuntu\n").is_err());
        assert!(parse_state_dir("state_dir = /a\nstate_dir = /b\n").is_err());
    }

    #[test]
    fn anything_unexpected_is_refused() {
        for (bad, why) in [
            (text("ubuntu", ""), "mandatory on ubuntu"),
            (
                text(
                    "ubuntu",
                    "proxy = http://p.example.com:80\nloopback_port = 1\n",
                ),
                "not with a proxy",
            ),
            (
                text(
                    "windows",
                    "proxy = http://p.example.com:80\nloopback_port = 1\n",
                ),
                "not with a proxy",
            ),
            (text("macos", ""), "kind"),
            (text("windows", "loopback_port = 0\n"), "loopback_port"),
            (text("windows", "interval_secs = 1\n"), "interval_secs"),
            (text("windows", "ui_port = 0\n"), "ui_port"),
            (text("windows", "ui_port = 70000\n"), "ui_port"),
            (text("windows", "proxy = proxy.example.com:80\n"), "proxy"),
            (text("windows", "kind = windows\n"), "twice"),
            (text("windows", "token = x\n"), "unknown"),
            (text("windows", "garbage\n"), "key = value"),
            (text("windows", "").replace("item = ", "item = X"), "item"),
            (
                text("windows", "").replace("depot_key = ", "depot_key = 0"),
                "depot_key",
            ),
            (
                text("windows", "").replace("\nroot = ", "\n#"),
                "missing root",
            ),
            (
                text("windows", "").replace("depot.example.org", "Depot.example.org"),
                "depot_host",
            ),
        ] {
            let error = parse_agent_config(&bad).err().unwrap_or_default();
            assert!(error.contains(why), "{why}: {error}");
        }
    }
}
