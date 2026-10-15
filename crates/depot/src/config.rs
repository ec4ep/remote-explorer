//! The depot's config file: `key = value` lines; a line whose first character is `#` is a
//! comment (a `#` inside a value is kept: paths may hold one); every key once, nothing unknown.
//!
//! ```text
//! # the public name every signature binds
//! host = depot.example.org
//! # loopback port cloudflared forwards to
//! port = 8787
//! # holds depot.db and depot.lock
//! data_dir = D:\cpfs-depot
//! # public identity of the trust root (signing + exchange keys)
//! root = <128 hex>
//! # quota for objects, open uploads and their bookkeeping
//! max_bytes = 500000000000
//! ```
use cpfs_channel::{
    Host,
    proto::{hex_array, number},
};
use cpfs_identity_crypto::PublicIdentity;
use std::{collections::HashMap, path::PathBuf};

pub struct Config {
    pub host: Host,
    pub port: u16,
    pub data_dir: PathBuf,
    pub root: PublicIdentity,
    pub max_bytes: u64,
}

const KEYS: [&str; 5] = ["host", "port", "data_dir", "root", "max_bytes"];

pub fn parse_config(text: &str) -> Result<Config, String> {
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
    let host =
        Host::parse(get("host")?).map_err(|_| "host: not a lowercase DNS name".to_owned())?;
    let port = number(get("port")?)
        .ok()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0)
        .ok_or("port: 1-65535")?;
    let data_dir = PathBuf::from(get("data_dir")?);
    let keys: [u8; 64] =
        hex_array(get("root")?).map_err(|_| "root: 128 lowercase hex digits".to_owned())?;
    let (signing, exchange) = keys.split_at(32);
    let root = PublicIdentity::new(
        signing.try_into().map_err(|_| "root")?,
        exchange.try_into().map_err(|_| "root")?,
    )
    .map_err(|_| "root: not a valid public identity".to_owned())?;
    let max_bytes =
        number(get("max_bytes")?).map_err(|_| "max_bytes: a whole number".to_owned())?;
    Ok(Config {
        host,
        port,
        data_dir,
        root,
        max_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_identity_crypto::Identity;

    fn root_hex() -> String {
        let public = Identity::from_secrets([1; 32], [2; 32]).public();
        let mut keys = public.signing_key().to_vec();
        keys.extend_from_slice(public.exchange_key());
        cpfs_channel::proto::hex(&keys)
    }

    fn text(extra: &str) -> String {
        format!(
            "# depot\nhost = depot.example.org\nport = 8787\ndata_dir = /srv/depot#1\nroot = {}\nmax_bytes = 1000\n{extra}",
            root_hex()
        )
    }

    #[test]
    fn a_complete_config_parses() {
        let config = parse_config(&text("")).unwrap();
        assert_eq!(
            (config.host.as_str(), config.port, config.max_bytes),
            ("depot.example.org", 8787, 1000)
        );
        assert_eq!(
            config.root,
            Identity::from_secrets([1; 32], [2; 32]).public()
        );
        // A `#` inside a value is kept (H6 review, L9).
        assert_eq!(config.data_dir, PathBuf::from("/srv/depot#1"));
    }

    #[test]
    fn anything_unexpected_is_refused() {
        for (bad, why) in [
            (text("port = 1"), "twice"),
            (text("proxy = http://x:1"), "unknown"),
            (text("garbage"), "key = value"),
            (text("").replace("port = 8787", "port = 0"), "port"),
            (text("").replace("port = 8787", "port = 70000"), "port"),
            (text("").replace("depot.example.org", "1.2.3.4"), "host"),
            (
                text("").replace("max_bytes = 1000", "max_bytes = 1e9"),
                "max_bytes",
            ),
            (
                text("").replace(&root_hex(), &root_hex().to_uppercase()),
                "root",
            ),
            (
                text("").replace("data_dir = /srv/depot#1\n", ""),
                "missing data_dir",
            ),
            (
                text("").replace("port = 8787", "port = 8787 # local"),
                "port",
            ),
        ] {
            let error = parse_config(&bad).err().unwrap_or_default();
            assert!(error.contains(why), "{why}: {error}");
        }
    }
}
