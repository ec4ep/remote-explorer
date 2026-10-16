//! H8 (SPEC-channel): the real depot on the home Windows machine, reached through Cloudflare
//! Tunnel and, from the company network, through the official proxy. Fake data only; run it only
//! with the owner's consent for that session (CLAUDE.md).
//!
//! ```text
//! h8_probe init <dir>
//!     creates three test identities in <dir> (a test trust root and two members) and prints the
//!     root key to put as `root` in depot.conf
//! h8_probe run <dir> <depot host> <depot key hex> [http://proxy:port]
//!     admits the two members, runs the channel contract suite under a fresh prefix, measures
//!     small-request latency and a 64 MiB upload and download, and deletes what it wrote
//! ```
//! The keys stay in <dir> (0600) and never leave the machine; they are not the fleet's keys.
//! Unix only (the keys are written 0600).

#[cfg(unix)]
mod probe {
    use cpfs_channel::{
        Channel, ChannelError, Connector, DepotClient, Host, HttpClient, NetConfig, NetProfile,
        Opened, ProxyAddr, TlsRoots, contract,
        proto::{ByteRange, Digest, ObjectName, Prefix, Signer, Verifier, hex, hex_array},
    };
    use cpfs_core_types::{Clock, DeviceId, DeviceKind, SystemClock};
    use cpfs_identity_crypto::{
        Identity, Member, MemberStatus, PublicIdentity, TrustState, sign_trust_list,
    };
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::Path,
        process::ExitCode,
        sync::Arc,
        time::Duration,
    };

    macro_rules! say {
        ($($arg:tt)*) => { drop(writeln!(std::io::stdout(), $($arg)*)) };
    }

    const NAMES: [&str; 3] = ["root", "a", "b"];
    const BIG: usize = 64 * 1024 * 1024;
    const CHUNK: usize = 8 * 1024 * 1024;
    /// Download ranges: small enough for a slow way back (each request has its own timeout).
    const RANGE: usize = 1024 * 1024;
    const MIB: f64 = 1024.0 * 1024.0;

    /// Deletes what earlier H8 runs left under `dev/<device>/h8-…` (fake data only), each by the
    /// device that wrote it. Returns how many objects went.
    async fn sweep<C: Channel>(clients: &[(&C, DeviceId)]) -> Result<usize, String> {
        let mut gone = 0;
        for (client, id) in clients {
            let prefix = Prefix::parse(&format!("dev/{id}/h8-")).map_err(|e| e.to_string())?;
            let mut after: Option<ObjectName> = None;
            loop {
                let page = client
                    .list(&prefix, after.as_ref())
                    .await
                    .map_err(|e| format!("list: {e}"))?;
                let Some(last) = page.last() else { break };
                after = Some(last.name.clone());
                for entry in &page {
                    match client.delete(&entry.name, entry.digest).await {
                        Ok(()) | Err(ChannelError::NotFound) => gone += 1,
                        Err(e) => say!("  could not delete one object: {e}"),
                    }
                }
            }
        }
        Ok(gone)
    }

    fn key(dir: &Path, name: &str) -> Result<Identity, String> {
        let path = dir.join(format!("{name}.key"));
        match fs::File::open(&path) {
            Ok(mut f) => Identity::read_secrets(&mut f).map_err(|e| format!("{name}.key: {e}")),
            Err(_) => {
                let id = Identity::generate().map_err(|e| e.to_string())?;
                let mut f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                    .map_err(|e| format!("{name}.key: {e}"))?;
                f.write_all(&*id.export_secrets())
                    .and_then(|()| f.sync_all())
                    .map_err(|e| format!("{name}.key: {e}"))?;
                Ok(id)
            }
        }
    }

    fn public_hex(public: &PublicIdentity) -> String {
        let mut keys = public.signing_key().to_vec();
        keys.extend_from_slice(public.exchange_key());
        hex(&keys)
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

    struct Pins(PublicIdentity);
    impl Verifier for Pins {
        fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
            self.0.verify(message, signature).is_ok()
        }
    }

    fn ms(d: Duration) -> f64 {
        d.as_secs_f64() * 1000.0
    }

    fn init(dir: &Path) -> Result<(), String> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| e.to_string())?;
        let ids: Vec<Identity> = NAMES
            .iter()
            .map(|n| key(dir, n))
            .collect::<Result<_, _>>()?;
        say!("root = {}", public_hex(&ids[0].public()));
        say!("(put this line in depot.conf on the Windows machine)");
        Ok(())
    }

    async fn run(
        dir: &Path,
        host: &str,
        depot_key: &str,
        proxy: Option<&str>,
    ) -> Result<(), String> {
        let ids: Vec<Identity> = NAMES
            .iter()
            .map(|n| key(dir, n))
            .collect::<Result<_, _>>()?;
        let pinned: [u8; 64] = hex_array(depot_key).map_err(|_| "depot key: 128 hex digits")?;
        let depot = PublicIdentity::new(
            pinned[..32].try_into().map_err(|_| "depot key")?,
            pinned[32..].try_into().map_err(|_| "depot key")?,
        )
        .map_err(|_| "depot key: not a public identity")?;
        let proxy = proxy
            .map(|p| ProxyAddr::parse(p).map_err(|_| "proxy: http://host:port"))
            .transpose()?;
        let profile = if proxy.is_some() {
            NetProfile::CompanyProxy
        } else {
            NetProfile::Open
        };
        let net = NetConfig::new(profile, proxy).map_err(|e| e.to_string())?;
        let roots = TlsRoots::webpki().map_err(|e| e.to_string())?;
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new(|_| Ok(0)));
        let host = Host::parse(host).map_err(|_| "host: a lowercase DNS name")?;
        let client = |id: &Identity| {
            DepotClient::new(
                HttpClient::new(Connector::new(net.clone(), &roots), clock.clone()),
                host.clone(),
                Arc::new(Signs(id.duplicate())),
                Arc::new(Pins(depot.clone())),
                clock.clone(),
            )
        };
        let (root, a, b) = (client(&ids[0]), client(&ids[1]), client(&ids[2]));
        let device_ids: Vec<DeviceId> = ids.iter().map(|i| i.public().device_id()).collect();
        let everyone = [
            (&root, device_ids[0]),
            (&a, device_ids[1]),
            (&b, device_ids[2]),
        ];

        // The two members are admitted by the test root (the same bytes on a second run).
        let mut members: Vec<Member> = ids
            .iter()
            .zip([DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android])
            .map(|(id, kind)| Member {
                public: id.public(),
                kind,
                status: MemberStatus::Active,
            })
            .collect();
        members.sort_by_key(|m| *m.public.device_id().as_bytes());
        let list = sign_trust_list(&ids[0], &TrustState::for_root(&ids[0]), &members)
            .map_err(|e| e.to_string())?;
        let first = ObjectName::parse("trust/tl-1").map_err(|e| e.to_string())?;
        let t = clock.mono();
        match root.create(&first, &list).await {
            Ok(_) => say!(
                "trust list: ok ({:.0} ms)",
                ms(clock.mono().since(t).unwrap_or_default())
            ),
            // A second run: the list is there already.
            Err(ChannelError::Conflict | ChannelError::AlreadyExists) => {
                say!("trust list: already there");
            }
            Err(e) => {
                return Err(format!(
                    "trust list: {e} (is depot.conf's root the key from init?)"
                ));
            }
        }

        // The contract suite, under a prefix of its own (names are never reused on the depot).
        let mut run_id = [0u8; 4];
        getrandom::fill(&mut run_id).map_err(|e| e.to_string())?;
        let run_id = hex(&run_id);
        match sweep(&everyone).await {
            Ok(n) => say!("left from earlier runs, deleted: {n} object(s)"),
            Err(e) => say!("sweep of earlier runs: {e}"),
        }
        let names = |who: contract::Who, suffix: &str| {
            let id = match who {
                contract::Who::Root => device_ids[0],
                contract::Who::A => device_ids[1],
                contract::Who::B => device_ids[2],
            };
            format!("dev/{id}/h8-{run_id}/{suffix}")
        };
        let t = clock.mono();
        let verdict = contract::run_all(&root, &a, &b, &names).await;
        say!(
            "contract suite: {} ({:.1} s)",
            verdict
                .as_ref()
                .map_or_else(|e| format!("FAILED: {e}"), |()| "PASS".into()),
            clock.mono().since(t).unwrap_or_default().as_secs_f64()
        );

        // Small requests: 20 creates and gets of 1 KiB.
        let mut times = Vec::new();
        for i in 0..20 {
            let name = ObjectName::parse(&format!("dev/{}/h8-{run_id}/small-{i}", device_ids[1]))
                .map_err(|e| e.to_string())?;
            let t = clock.mono();
            a.create(&name, &[i as u8; 1024])
                .await
                .map_err(|e| e.to_string())?;
            b.get(&name, None).await.map_err(|e| e.to_string())?;
            times.push(ms(clock.mono().since(t).unwrap_or_default()) / 2.0);
            let digest = Digest::of(&[i as u8; 1024]);
            a.delete(&name, digest).await.map_err(|e| e.to_string())?;
        }
        times.sort_by(f64::total_cmp);
        say!(
            "one small request: median {:.0} ms, p95 {:.0} ms",
            times[times.len() / 2],
            times[(times.len() * 95 / 100).min(times.len() - 1)]
        );

        // 64 MiB of pseudo-random bytes up and down, in 8 MiB chunks and ranges.
        let mut data = vec![0u8; BIG];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for chunk in data.chunks_mut(8) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
        }
        let digest = Digest::of(&data);
        let name = ObjectName::parse(&format!("dev/{}/h8-{run_id}/big", device_ids[1]))
            .map_err(|e| e.to_string())?;
        let t = clock.mono();
        let session = match a
            .open_upload(&name, BIG as u64, digest)
            .await
            .map_err(|e| e.to_string())?
        {
            Opened::Session(s) => s,
            Opened::Present(_) => return Err("big: already there".into()),
        };
        for (i, chunk) in data.chunks(CHUNK).enumerate() {
            let c = clock.mono();
            a.put_chunk(session, (i * CHUNK) as u64, chunk)
                .await
                .map_err(|e| format!("chunk {i}: {e}"))?;
            let s = clock.mono().since(c).unwrap_or_default().as_secs_f64();
            say!(
                "  up {} MiB: {:.1} s ({:.0} KiB/s)",
                ((i + 1) * CHUNK) >> 20,
                s,
                CHUNK as f64 / 1024.0 / s
            );
        }
        a.commit_upload(session).await.map_err(|e| e.to_string())?;
        let up = clock.mono().since(t).unwrap_or_default();
        say!(
            "64 MiB up: {:.1} s ({:.2} MiB/s)",
            up.as_secs_f64(),
            BIG as f64 / MIB / up.as_secs_f64()
        );
        let fetched = download(&b, &name, clock.as_ref()).await;
        match &fetched {
            Ok((back, down)) => say!(
                "64 MiB down: {:.1} s ({:.2} MiB/s), same bytes: {}",
                down.as_secs_f64(),
                BIG as f64 / MIB / down.as_secs_f64(),
                *back == data
            ),
            Err(e) => say!("64 MiB down: stopped: {e}"),
        }
        match sweep(&everyone).await {
            Ok(n) => say!("cleaned up: {n} object(s) of this run"),
            Err(e) => say!("clean-up: {e}"),
        }
        fetched.map(drop).and(verdict)
    }

    /// Ranges of `RANGE` bytes, each tried up to 3 times; progress every 8 MiB.
    async fn download<C: Channel>(
        b: &C,
        name: &ObjectName,
        clock: &dyn Clock,
    ) -> Result<(Vec<u8>, Duration), String> {
        let t = clock.mono();
        let mut lap = clock.mono();
        let mut back = Vec::with_capacity(BIG);
        while back.len() < BIG {
            let start = back.len() as u64;
            let end = (start + RANGE as u64).min(BIG as u64) - 1;
            let range = ByteRange::new(start, end).map_err(|e| e.to_string())?;
            let mut tries = 0;
            let bytes = loop {
                match b.get(name, Some(range)).await {
                    Ok(f) => break f.bytes,
                    Err(e) if tries < 3 => {
                        tries += 1;
                        say!("  range at {} MiB: {e}, again", start >> 20);
                    }
                    Err(e) => return Err(format!("range at {} MiB: {e}", start >> 20)),
                }
            };
            back.extend(bytes);
            if back.len() % CHUNK == 0 {
                let s = clock.mono().since(lap).unwrap_or_default().as_secs_f64();
                lap = clock.mono();
                say!(
                    "  down {} MiB: {:.1} s ({:.0} KiB/s)",
                    back.len() >> 20,
                    s,
                    CHUNK as f64 / 1024.0 / s
                );
            }
        }
        Ok((back, clock.mono().since(t).unwrap_or_default()))
    }

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let result = match args
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["init", dir] => init(Path::new(dir)),
            ["run", dir, host, key, rest @ ..] if rest.len() <= 1 => {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(run(Path::new(dir), host, key, rest.first().copied())),
                    Err(e) => Err(e.to_string()),
                }
            }
            _ => Err(
                "usage: h8_probe init <dir> | run <dir> <host> <depot key hex> [http://proxy:port]"
                    .into(),
            ),
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                drop(writeln!(std::io::stderr(), "h8_probe: {e}"));
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    probe::main()
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
