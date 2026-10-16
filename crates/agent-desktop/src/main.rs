//! `cpfs-agent --config <file> <command>` (SPEC-core-runtime R5, D45):
//!
//! - `show-key`: this device's public key (128 hex) and device id, to give to the root;
//! - `init-root`: marks `item_root` as the root of the item (once, a user action);
//! - `once`: one round; `run`: rounds every `interval_secs` until Ctrl-C;
//! - `admit <key hex> <ubuntu|windows|android>`, `revoke <device id>`: on the root only.
//!
//! The configuration comes only from the file named on the command line (proxy included, D17);
//! nothing is read from the environment. Each round logs one line: no file name, no path.
use std::{io::Write, process::ExitCode};

/// Output of the agent, through the standard streams; a closed terminal does not stop it.
macro_rules! say {
    ($($arg:tt)*) => { drop(writeln!(std::io::stdout(), $($arg)*)) };
}
macro_rules! say_err {
    ($($arg:tt)*) => { drop(writeln!(std::io::stderr(), $($arg)*)) };
}

const USAGE: &str = "usage: cpfs-agent --config <file> \
    show-key | init-root | once | run | admit <key hex> <ubuntu|windows|android> | revoke <device id>";

#[cfg(any(target_os = "linux", target_os = "android"))]
mod agent {
    use cpfs_core_runtime::{
        Agent, AgentConfig, RuntimeError, init_root, load_or_create_identity, parse_agent_config,
        parse_state_dir, public_hex,
    };
    use cpfs_core_types::{Classify, Clock, DeviceId, DeviceKind, ErrorClass, SystemClock};
    use std::{io::Write, sync::Arc, time::Duration};

    /// A command line, checked before anything starts.
    pub enum Command {
        ShowKey,
        InitRoot,
        Once,
        Run,
        Admit(String, DeviceKind),
        Revoke(DeviceId),
    }

    pub fn parse(args: &[String]) -> Result<(String, Command), String> {
        let (path, rest) = match args {
            [flag, path, rest @ ..] if flag == "--config" => (path.clone(), rest),
            _ => return Err(super::USAGE.into()),
        };
        let kind = |k: &str| match k {
            "ubuntu" => Ok(DeviceKind::Ubuntu),
            "windows" => Ok(DeviceKind::Windows),
            "android" => Ok(DeviceKind::Android),
            _ => Err("kind: ubuntu, windows or android".to_owned()),
        };
        let command = match rest {
            [c] if c == "show-key" => Command::ShowKey,
            [c] if c == "init-root" => Command::InitRoot,
            [c] if c == "once" => Command::Once,
            [c] if c == "run" => Command::Run,
            [c, key, k] if c == "admit" => Command::Admit(key.clone(), kind(k)?),
            [c, id] if c == "revoke" => Command::Revoke(
                DeviceId::parse(id).map_err(|_| "device id: 52 base32 characters".to_owned())?,
            ),
            _ => return Err(super::USAGE.into()),
        };
        Ok((path, command))
    }

    fn config(path: &str) -> Result<AgentConfig, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("config: {e}"))?;
        parse_agent_config(&text)
    }

    /// Wall clock in UTC: conflict names carry UTC time (no time zone source is read).
    fn clock() -> Arc<dyn Clock> {
        Arc::new(SystemClock::new(|_| Ok(0)))
    }

    /// The key lines, from a configuration file that may not be complete yet: the root's own key
    /// is not known until it is shown here.
    pub fn show_key(text: &str) -> Result<String, String> {
        let identity = load_or_create_identity(&parse_state_dir(text)?)?;
        Ok(format!(
            "key {}\ndevice {}",
            public_hex(&identity.public()),
            identity.public().device_id()
        ))
    }

    pub fn main(path: &str, command: Command) -> Result<(), String> {
        match command {
            Command::ShowKey => {
                let text = std::fs::read_to_string(path).map_err(|e| format!("config: {e}"))?;
                say!("{}", show_key(&text)?);
                Ok(())
            }
            Command::InitRoot => init_root(&config(path)?),
            command => {
                let config = config(path)?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| format!("runtime: {e}"))?;
                runtime.block_on(run(config, command))
            }
        }
    }

    async fn run(config: AgentConfig, command: Command) -> Result<(), String> {
        if let Command::Run = command {
            let interval = config.interval;
            let start = || Agent::start(config.clone(), clock());
            return tokio::select! {
                result = serve(start, interval, None) => result,
                _ = tokio::signal::ctrl_c() => {
                    say!("stopped");
                    Ok(())
                }
            };
        }
        let mut agent = Agent::start(config, clock()).await?;
        say!("{}", execute(&mut agent, &command).await?);
        Ok(())
    }

    /// One-shot commands on a started agent; the line to show.
    pub async fn execute(agent: &mut Agent, command: &Command) -> Result<String, String> {
        match command {
            Command::Once => {
                let round = agent.round().await;
                let line = report(agent, &round);
                round.map(|_| line).map_err(|e| e.to_string())
            }
            Command::Admit(key, kind) => Ok(format!(
                "admitted: trust list {}",
                agent.admit_hex(key, *kind).await?
            )),
            Command::Revoke(device) => Ok(format!(
                "revoked: trust list {}",
                agent.revoke(*device).await.map_err(|e| e.to_string())?
            )),
            Command::ShowKey | Command::InitRoot | Command::Run => Err(super::USAGE.into()),
        }
    }

    /// Starts (again after a failure that may clear by itself) and runs rounds every `interval`;
    /// `limit` rounds at most (tests), forever otherwise.
    pub async fn serve<F, Fut>(
        mut start: F,
        interval: Duration,
        limit: Option<usize>,
    ) -> Result<(), String>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<Agent, String>>,
    {
        let mut rounds = 0;
        while limit.is_none_or(|l| rounds < l) {
            let mut agent = match start().await {
                Ok(a) => a,
                Err(e) => {
                    say_err!("start: {e}");
                    rounds += 1;
                    tokio::time::sleep(interval).await;
                    continue;
                }
            };
            say!("started: device {}", agent.device_id().short());
            while limit.is_none_or(|l| rounds < l) {
                let round = agent.round().await;
                rounds += 1;
                // Anything but a passing network problem: start again from the index.
                let restart = round
                    .as_ref()
                    .is_err_and(|e| e.class() != ErrorClass::Retryable);
                let line = report(&agent, &round);
                if round.is_ok() {
                    say!("{line}");
                } else {
                    say_err!("{line}");
                }
                tokio::time::sleep(interval).await;
                if restart {
                    break;
                }
            }
        }
        Ok(())
    }

    /// One line per round: counts and error codes, never a name or a path.
    fn report(agent: &Agent, round: &Result<bool, RuntimeError>) -> String {
        match round {
            Ok(busy) => format!(
                "round busy={busy} pending={} findings={}",
                agent.pending(),
                agent.findings().len()
            ),
            Err(e) => format!("round error={} class={:?}", e.code(), e.class()),
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let result = agent::parse(&args).and_then(|(path, command)| agent::main(&path, command));
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                say_err!("{e}");
                ExitCode::FAILURE
            }
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        // The Windows disk layer waits for the windows-probe results (D30).
        drop(args);
        say_err!("{USAGE}\nnot available on this platform yet");
        ExitCode::FAILURE
    }
}

#[cfg(test)]
#[cfg(any(target_os = "linux", target_os = "android"))]
mod tests {
    use super::agent::{Command, parse};

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn command_lines_are_checked_before_anything_starts() {
        assert!(matches!(
            parse(&args("--config a.conf run")),
            Ok((p, Command::Run)) if p == "a.conf"
        ));
        assert!(matches!(
            parse(&args("--config a.conf show-key")),
            Ok((_, Command::ShowKey))
        ));
        assert!(matches!(
            parse(&args("--config a.conf init-root")),
            Ok((_, Command::InitRoot))
        ));
        assert!(matches!(
            parse(&args("--config a.conf once")),
            Ok((_, Command::Once))
        ));
        assert!(matches!(
            parse(&args("--config a.conf admit 00 android")),
            Ok((_, Command::Admit(_, cpfs_core_types::DeviceKind::Android)))
        ));
        let device = cpfs_core_types::DeviceId::from_bytes([1; 32]).to_string();
        assert!(matches!(
            parse(&args(&format!("--config a.conf revoke {device}"))),
            Ok((_, Command::Revoke(_)))
        ));
        for bad in [
            "run",
            "--config a.conf",
            "--config a.conf start",
            "--config a.conf admit 00 macos",
            "--config a.conf revoke nope",
            "--config a.conf run extra",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    use super::agent::{execute, serve, show_key};
    use cpfs_core_runtime::{
        Agent, init_root, load_or_create_identity, loopback_route, parse_agent_config, public_hex,
    };
    use cpfs_core_types::{Clock, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
    use cpfs_depot::{Depot, Gate, Limits, Store, serve as serve_depot};
    use std::{fs, io::Write, path::Path, sync::Arc, time::Duration};
    use tokio::{net::TcpListener, sync::watch};

    const HOST: &str = "depot.example.org";

    fn clock() -> Arc<dyn Clock> {
        Arc::new(FakeClock::new(
            WallTime::new(1_760_000_000_000, 0).unwrap(),
            MonoTime::from_elapsed(Duration::ZERO),
        ))
    }

    /// A configuration file for `name`; the ubuntu one names its proxy, though the tests hand
    /// every agent a loopback route to the depot.
    fn config_text(base: &Path, name: &str, kind: &str, depot: &str, root: &str) -> String {
        let dir = base.join(name);
        fs::create_dir_all(dir.join("Sync")).unwrap();
        fs::create_dir_all(dir.join("home/.local/share")).unwrap();
        let proxy = if kind == "ubuntu" {
            "proxy = http://proxy.invalid:3128\n"
        } else {
            ""
        };
        format!(
            "kind = {kind}\nstate_dir = {}\ndepot_host = {HOST}\ndepot_key = {depot}\n{proxy}\
             root = {root}\nitem = {}\nitem_root = {}\nhome_trash = {}\n",
            dir.join("state").display(),
            SyncItemId::from_bytes([7; 16]),
            dir.join("Sync").display(),
            dir.join("home/.local/share/Trash").display(),
        )
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_commands_drive_real_agents() {
        let base = tempfile::tempdir().unwrap();
        // Keys first, from files that do not name the root yet.
        let partial = |name: &str| {
            format!(
                "state_dir = {}\n",
                base.path().join(name).join("state").display()
            )
        };
        let root_key = show_key(&partial("root")).unwrap();
        let root_hex = root_key
            .lines()
            .next()
            .unwrap()
            .strip_prefix("key ")
            .unwrap()
            .to_owned();
        let phone_hex = show_key(&partial("phone"))
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .strip_prefix("key ")
            .unwrap()
            .to_owned();
        assert_eq!(root_hex.len(), 128);
        // The same key again: created once.
        assert_eq!(show_key(&partial("root")).unwrap(), root_key);
        assert!(show_key("kind = ubuntu\n").is_err());

        let root_id = load_or_create_identity(&base.path().join("root/state")).unwrap();
        let depot_id = load_or_create_identity(&base.path().join("depot")).unwrap();
        let depot = Arc::new(Depot {
            store: Arc::new(Store::in_memory(root_id.public().device_id(), u64::MAX).unwrap()),
            gate: Gate::new(
                HOST,
                root_id.public(),
                Limits {
                    per_second: 1e9,
                    burst: 1e9,
                },
            ),
            clock: clock(),
            log: None,
            key: load_or_create_identity(&base.path().join("depot")).unwrap(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (_stop, shutdown) = watch::channel(false);
        tokio::spawn(serve_depot(listener, depot, shutdown));
        let depot_hex = public_hex(&depot_id.public());

        let root_config = parse_agent_config(&config_text(
            base.path(),
            "root",
            "ubuntu",
            &depot_hex,
            &root_hex,
        ))
        .unwrap();
        let phone_config = parse_agent_config(&config_text(
            base.path(),
            "phone",
            "android",
            &depot_hex,
            &root_hex,
        ))
        .unwrap();
        init_root(&root_config).unwrap();
        init_root(&phone_config).unwrap();
        let route = || loopback_route(port).unwrap();
        let mut root = Agent::start_with(root_config.clone(), route(), clock())
            .await
            .unwrap();
        let line = execute(&mut root, &super::agent::Command::Once)
            .await
            .unwrap();
        assert!(line.starts_with("round busy="), "{line}");
        assert_eq!(
            execute(
                &mut root,
                &super::agent::Command::Admit(phone_hex.clone(), DeviceKind::Android)
            )
            .await,
            Ok("admitted: trust list 2".to_owned())
        );
        assert!(
            execute(
                &mut root,
                &super::agent::Command::Admit("00".into(), DeviceKind::Android)
            )
            .await
            .is_err()
        );
        assert!(
            execute(&mut root, &super::agent::Command::Run)
                .await
                .is_err()
        );

        // The phone runs a few rounds through `serve`; a file on the root reaches it.
        fs::File::create_new(root_config.item_root.join("note.txt"))
            .unwrap()
            .write_all(b"hello")
            .unwrap();
        execute(&mut root, &super::agent::Command::Once)
            .await
            .unwrap();
        let phone_start = || Agent::start_with(phone_config.clone(), route(), clock());
        serve(phone_start, Duration::ZERO, Some(3)).await.unwrap();
        execute(&mut root, &super::agent::Command::Once)
            .await
            .unwrap();
        serve(phone_start, Duration::ZERO, Some(3)).await.unwrap();
        assert_eq!(
            fs::read_to_string(phone_config.item_root.join("note.txt")).unwrap(),
            "hello"
        );
        // A start that fails is retried, counted as a round.
        let bad = || async { Err::<Agent, String>("not yet".into()) };
        serve(bad, Duration::ZERO, Some(2)).await.unwrap();

        let phone = Agent::start_with(phone_config, route(), clock())
            .await
            .unwrap();
        let line = execute(&mut root, &super::agent::Command::Revoke(phone.device_id()))
            .await
            .unwrap();
        assert_eq!(line, "revoked: trust list 3");
    }
}
