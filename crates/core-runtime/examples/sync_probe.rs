//! `cargo run --release -p cpfs-core-runtime --example sync_probe -- <files> <runs> [<big MiB>]`
//!
//! PERF.md "Quét ban đầu" / "Quét lại khi không thay đổi": one device holds `<files>` small
//! files (50 per directory) in a temporary directory; a second device and the hub run on the
//! in-memory depot. Prints, per run, the time until both disks agree and the time of one idle
//! round of both members, then median and p95. With `<big MiB>`, the files are instead one file
//! of that size (pseudo-random bytes): PERF.md "Truyền file lớn". Fake data only, nothing leaves
//! the machine.
//! Linux only: it runs on the Linux disk of the bounded path layer.

#[cfg(target_os = "linux")]
mod probe {
    use cpfs_channel::memory::{MemoryChannel, MemoryDepot};
    use cpfs_core_runtime::{Fleet, Hub, Link, LinuxDisk, Member};
    use cpfs_core_types::{Clock, DeviceKind, MonoTime, SyncItemId, SystemClock};
    use cpfs_identity_crypto::{
        EpochKey, Identity, Member as TrustMember, MemberStatus, Scope, TrustState, sign_trust_list,
    };
    use cpfs_index::Store;
    use cpfs_platform_adapters::guarded_fs::GuardedRoot;
    use std::{fs, io::Write, path::Path, process::ExitCode, time::Duration};

    /// Output of a measuring tool, through the standard streams (the print lints are for library
    /// code; a failed write to a closed terminal is not worth stopping the measurement for).
    macro_rules! say {
        ($($arg:tt)*) => { drop(writeln!(std::io::stdout(), $($arg)*)) };
    }
    macro_rules! say_err {
        ($($arg:tt)*) => { drop(writeln!(std::io::stderr(), $($arg)*)) };
    }

    const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);
    const KINDS: [DeviceKind; 2] = [DeviceKind::Ubuntu, DeviceKind::Windows];

    fn identity(n: usize) -> Identity {
        let b = u8::try_from(n + 1).unwrap_or(1);
        Identity::from_secrets([b; 32], [b + 100; 32])
    }

    fn fleet() -> Result<Fleet, String> {
        let root = identity(0);
        let mut members: Vec<TrustMember> = (0..2)
            .map(|n| TrustMember {
                public: identity(n).public(),
                kind: KINDS[n],
                status: MemberStatus::Active,
            })
            .collect();
        members.sort_by_key(|m| *m.public.device_id().as_bytes());
        let mut trust = TrustState::for_root(&root);
        let list = sign_trust_list(&root, &trust, &members).map_err(|e| e.to_string())?;
        trust.apply(&list).map_err(|e| e.to_string())?;
        let mut fleet = Fleet::new(root.public(), trust);
        let device = root.public().device_id();
        let key = EpochKey::from_bytes(device, Scope::Item(ITEM), 1, [9; 32])
            .map_err(|e| e.to_string())?;
        fleet.add_key(Scope::Item(ITEM), 1, key);
        fleet.set_hub(ITEM, 1, device);
        Ok(fleet)
    }

    struct Side {
        store: Store,
        member: Member<MemoryChannel, LinuxDisk>,
    }

    fn side(depot: &MemoryDepot, base: &Path, n: usize) -> Result<Side, String> {
        let dir = base.join(format!("device-{n}"));
        let (root, state) = (dir.join("root"), dir.join("state"));
        let trash = dir.join("home/.local/share/Trash");
        for d in [&root, &state, &dir.join("home/.local/share")] {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let guarded = GuardedRoot::init(&root, std::slice::from_ref(&root), ITEM)
            .map_err(|e| e.to_string())?;
        let bin = guarded.open_trash(&trash).map_err(|e| e.to_string())?;
        let store = Store::open(&state).map_err(|e| e.to_string())?;
        let device = identity(n).public().device_id();
        let link = Link::new(depot.handle(device), identity(n), ITEM, 1);
        let member = Member::open(
            link,
            LinuxDisk::new(guarded, bin, KINDS[n]),
            device,
            KINDS[n],
            &store,
        )
        .map_err(|e| e.to_string())?;
        Ok(Side { store, member })
    }

    fn ms(d: Duration) -> f64 {
        d.as_secs_f64() * 1000.0
    }

    fn since(clock: &SystemClock, start: MonoTime) -> Duration {
        clock.mono().since(start).unwrap_or(Duration::ZERO)
    }

    /// Pseudo-random bytes (xorshift), written in 1 MiB pieces: no memory in proportion to the file.
    fn big_file(path: &Path, mib: usize) -> Result<(), String> {
        let mut file = fs::File::create_new(path).map_err(|e| e.to_string())?;
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut piece = vec![0u8; 1 << 20];
        for _ in 0..mib {
            for chunk in piece.chunks_mut(8) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
            }
            file.write_all(&piece).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    async fn run(
        files: usize,
        big: Option<usize>,
        clock: &SystemClock,
    ) -> Result<(Duration, Duration, usize), String> {
        let base = tempfile::tempdir().map_err(|e| e.to_string())?;
        let depot = MemoryDepot::new(identity(0).public().device_id());
        let fleet = fleet()?;
        let mut sides = vec![side(&depot, base.path(), 0)?, side(&depot, base.path(), 1)?];
        let hub_dir = base.path().join("hub");
        fs::create_dir(&hub_dir).map_err(|e| e.to_string())?;
        let mut hub_store = Store::open(&hub_dir).map_err(|e| e.to_string())?;
        let devices: Vec<_> = (0..2)
            .map(|n| (identity(n).public().device_id(), KINDS[n]))
            .collect();
        let mut hub = Hub::new(
            depot.handle(devices[0].0),
            identity(0),
            ITEM,
            1,
            1,
            &devices,
            &hub_store,
        )
        .map_err(|e| e.to_string())?;
        let root0 = base.path().join("device-0/root");
        if let Some(mib) = big {
            big_file(&root0.join("big.bin"), mib)?;
        }
        for d in 0..files.div_ceil(50) {
            let dir = root0.join(format!("d{d}"));
            fs::create_dir(&dir).map_err(|e| e.to_string())?;
            for f in 0..50.min(files - d * 50) {
                fs::File::create_new(dir.join(format!("f{f}.txt")))
                    .and_then(|mut file| file.write_all(format!("{d}-{f}").as_bytes()))
                    .map_err(|e| e.to_string())?;
            }
        }
        let start = clock.mono();
        let mut rounds = 0;
        loop {
            rounds += 1;
            let mut busy = false;
            for s in &mut sides {
                busy |= s
                    .member
                    .sync(&mut s.store, &fleet, clock)
                    .await
                    .map_err(|e| e.to_string())?;
                busy |= hub
                    .round(&mut hub_store, &fleet, clock)
                    .await
                    .map_err(|e| e.to_string())?
                    .events
                    > 0;
            }
            if !busy || rounds > 50 {
                break;
            }
        }
        let settle = since(clock, start);
        let start = clock.mono();
        for s in &mut sides {
            s.member
                .sync(&mut s.store, &fleet, clock)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok((settle, since(clock, start), rounds))
    }

    fn summary(label: &str, mut values: Vec<f64>) {
        values.sort_by(f64::total_cmp);
        let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
        say!(
            "{label}: median {:.1} ms, p95 {:.1} ms, min {:.1}, max {:.1}",
            at(0.5),
            at(0.95),
            at(0.0),
            at(1.0)
        );
    }

    pub fn main() -> ExitCode {
        let args: Vec<usize> = std::env::args()
            .skip(1)
            .filter_map(|a| a.parse().ok())
            .collect();
        let (files, runs, big) = match args.as_slice() {
            [f, r] if *f > 0 && *r > 0 => (*f, *r, None),
            [f, r, b] if *r > 0 && *b > 0 => (*f, *r, Some(*b)),
            _ => {
                say_err!("usage: sync_probe <files> <runs> [<big MiB>]");
                return ExitCode::from(2);
            }
        };
        let clock = SystemClock::new(|_| Ok(0));
        let runtime = match tokio::runtime::Builder::new_current_thread().build() {
            Ok(r) => r,
            Err(e) => {
                say_err!("runtime: {e}");
                return ExitCode::FAILURE;
            }
        };
        let (mut settle, mut idle) = (Vec::new(), Vec::new());
        for i in 0..runs {
            match runtime.block_on(run(files, big, &clock)) {
                Ok((s, d, rounds)) => {
                    say!(
                        "run {i}: settle {:.1} ms in {rounds} rounds, idle round {:.1} ms",
                        ms(s),
                        ms(d)
                    );
                    settle.push(ms(s));
                    idle.push(ms(d));
                }
                Err(e) => {
                    say_err!("run {i}: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
        say!("files {files}, big {big:?} MiB, runs {runs}");
        summary("settle", settle);
        summary("idle round (both members)", idle);
        ExitCode::SUCCESS
    }
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    probe::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
