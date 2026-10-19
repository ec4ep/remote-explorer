//! `cpfs-agent --config <file> <command>` (SPEC-core-runtime R5, D45):
//!
//! - `show-key`: this device's public key (128 hex) and device id, to give to the root;
//! - `init-root`: marks `item_root` as the root of the item (once, a user action);
//! - `once`: one round; `run`: rounds every `interval_secs` until Ctrl-C;
//! - `admit <key hex> <ubuntu|windows|android>`, `revoke <device id>`: on the root only;
//! - `ui`: the address of the local UI with its access token (SPEC-control-api CA1); `run`
//!   serves that UI on 127.0.0.1 next to its rounds.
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
    show-key | init-root | once | run | ui | admit <key hex> <ubuntu|windows|android> | revoke <device id>";

#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod host;
#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod ui;

#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod agent {
    use super::host::{clock, report, serve, show_key, start_ui, ui_address};
    use super::ui::Shared;
    use cpfs_core_runtime::{Agent, AgentConfig, init_root, parse_agent_config, ui_is_live};
    use cpfs_core_types::{DeviceId, DeviceKind};
    use std::{io::Write, sync::Arc};

    /// A command line, checked before anything starts.
    pub enum Command {
        ShowKey,
        InitRoot,
        Once,
        Run,
        Ui,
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
            [c] if c == "ui" => Command::Ui,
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

    pub fn main(path: &str, command: Command) -> Result<(), String> {
        match command {
            Command::ShowKey => {
                let text = std::fs::read_to_string(path).map_err(|e| format!("config: {e}"))?;
                say!("{}", show_key(&text)?);
                Ok(())
            }
            Command::InitRoot => init_root(&config(path)?),
            Command::Ui => {
                let config = config(path)?;
                // Only the address of a UI this agent serves now: another program on the same
                // port would get the token with it (D60).
                if !ui_is_live(&config.state_dir)? {
                    return Err(format!(
                        "the local UI is off: start the agent (run), or free port {}",
                        config.ui_port
                    ));
                }
                say!("{}", ui_address(&config, config.ui_port)?);
                Ok(())
            }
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

    /// Returns when the system asks the process to end (SIGTERM, as `systemctl stop` sends);
    /// never elsewhere, where Ctrl-C and the UI's stop request remain.
    async fn terminated() {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            if let Ok(mut term) = signal(SignalKind::terminate()) {
                term.recv().await;
                return;
            }
        }
        std::future::pending::<()>().await;
    }

    async fn run(config: AgentConfig, command: Command) -> Result<(), String> {
        if let Command::Run = command {
            let interval = config.interval;
            let shared = Arc::new(Shared::default());
            // The configured port, already known to the shell and the browser.
            let _ui: Option<u16> = start_ui(&config, &shared).await;
            let start = || Agent::start(config.clone(), clock());
            return tokio::select! {
                result = serve(start, interval, None, &shared) => result,
                _ = tokio::signal::ctrl_c() => {
                    say!("stopped");
                    Ok(())
                }
                () = terminated() => {
                    say!("stopped");
                    Ok(())
                }
                () = shared.stopped() => {
                    say!("stopped by the local UI");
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
            Command::ShowKey | Command::InitRoot | Command::Run | Command::Ui => {
                Err(super::USAGE.into())
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(any(target_os = "linux", target_os = "android", windows))]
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
    #[cfg(not(any(target_os = "linux", target_os = "android", windows)))]
    {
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
            parse(&args("--config a.conf ui")),
            Ok((_, Command::Ui))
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
            "--config a.conf ui now",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    use super::agent::execute;
    use super::host::{serve, show_key, ui_address};
    use super::ui::Shared;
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

    #[test]
    fn the_ui_command_gives_the_address_only_while_this_agent_serves_it() {
        let base = tempfile::tempdir().unwrap();
        let key = public_hex(
            &load_or_create_identity(&base.path().join("k"))
                .unwrap()
                .public(),
        );
        let path = base.path().join("agent.conf");
        fs::File::create_new(&path)
            .unwrap()
            .write_all(config_text(base.path(), "pc", "windows", &key, &key).as_bytes())
            .unwrap();
        let path = path.to_str().unwrap();
        let off = super::agent::main(path, Command::Ui).unwrap_err();
        assert!(off.starts_with("the local UI is off"), "{off}");
        let state = base.path().join("pc/state");
        fs::create_dir_all(&state).unwrap();
        let live = cpfs_core_runtime::hold_ui_live(&state).unwrap();
        // Held once: a second agent of the same state cannot claim it.
        assert!(cpfs_core_runtime::hold_ui_live(&state).is_err());
        assert!(super::agent::main(path, Command::Ui).is_ok());
        drop(live);
        assert!(super::agent::main(path, Command::Ui).is_err());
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
        // The local UI's address: this port, and the same private token every time.
        let address = ui_address(&root_config, root_config.ui_port).unwrap();
        let token = address
            .strip_prefix(&format!("http://127.0.0.1:{}/#token=", root_config.ui_port))
            .unwrap()
            .to_owned();
        assert_eq!(token.len(), 64);
        assert_eq!(
            ui_address(&root_config, root_config.ui_port).unwrap(),
            address
        );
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
        let shared = Shared::default();
        serve(phone_start, Duration::ZERO, Some(3), &shared)
            .await
            .unwrap();
        execute(&mut root, &super::agent::Command::Once)
            .await
            .unwrap();
        serve(phone_start, Duration::ZERO, Some(3), &shared)
            .await
            .unwrap();
        // The local UI sees what the rounds left: this device, admitted next to the root.
        let status = shared.status().unwrap();
        assert_eq!(status.kind, DeviceKind::Android);
        assert!(!status.root);
        assert_eq!(status.members.len(), 2);
        assert_eq!(status.pending, 0);
        assert_eq!(
            fs::read_to_string(phone_config.item_root.join("note.txt")).unwrap(),
            "hello"
        );
        // A start that fails is retried, counted as a round.
        let bad = || async { Err::<Agent, String>("not yet".into()) };
        let failing = Shared::default();
        serve(bad, Duration::ZERO, Some(2), &failing).await.unwrap();
        assert_eq!(failing.start_error().as_deref(), Some("not yet"));
        assert!(failing.status().is_none());

        let phone = Agent::start_with(phone_config, route(), clock())
            .await
            .unwrap();
        let line = execute(&mut root, &super::agent::Command::Revoke(phone.device_id()))
            .await
            .unwrap();
        assert_eq!(line, "revoked: trust list 3");
    }

    /// The local UI of one device browses a folder another device shares, through two real
    /// agents and the depot on loopback (SPEC-control-api CA2, S2).
    #[tokio::test(flavor = "current_thread")]
    async fn the_ui_lists_a_folder_another_device_shares() {
        use super::ui::Ui;
        use hyper::{HeaderMap, Method, StatusCode, header::HeaderValue};
        use serde_json::Value;

        let base = tempfile::tempdir().unwrap();
        let root_id = load_or_create_identity(&base.path().join("root/state")).unwrap();
        let phone_id = load_or_create_identity(&base.path().join("phone/state")).unwrap();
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
            key: depot_id.duplicate(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (_stop, shutdown) = watch::channel(false);
        tokio::spawn(serve_depot(listener, depot, shutdown));
        let depot_hex = public_hex(&depot_id.public());
        let root_hex = public_hex(&root_id.public());
        let config = |name: &str, kind: &str| {
            parse_agent_config(&config_text(base.path(), name, kind, &depot_hex, &root_hex))
                .unwrap()
        };
        let (root_config, phone_config) = (config("root", "ubuntu"), config("phone", "android"));
        init_root(&root_config).unwrap();
        init_root(&phone_config).unwrap();
        let route = || loopback_route(port).unwrap();
        let mut root = Agent::start_with(root_config, route(), clock())
            .await
            .unwrap();
        root.admit(phone_id.public(), DeviceKind::Android)
            .await
            .unwrap();
        let mut phone = Agent::start_with(phone_config, route(), clock())
            .await
            .unwrap();

        let ui = Ui {
            token: "cd".repeat(32),
            port: 47390,
        };
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("127.0.0.1:47390"));
        let bearer = format!("Bearer {}", "cd".repeat(32));
        headers.insert("authorization", HeaderValue::from_str(&bearer).unwrap());
        let call = |shared: &Shared, method: Method, target: &str, body: &str| {
            let reply = ui.respond(&method, target, &headers, body.as_bytes(), shared);
            let status = reply.status();
            let bytes = futures_lite_body(reply);
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        };
        let (at_root, at_phone) = (Shared::default(), Shared::default());
        at_root.attach(root.remote().unwrap());
        at_phone.attach(phone.remote().unwrap());

        let docs = base.path().join("root/Docs");
        fs::create_dir_all(docs.join("sub")).unwrap();
        fs::File::create_new(docs.join("a.txt"))
            .unwrap()
            .write_all(b"abc")
            .unwrap();
        let body = serde_json::json!({ "path": docs.to_str().unwrap() }).to_string();
        let (status, shared) = call(&at_root, Method::POST, "/api/v1/shares", &body);
        assert_eq!(status, StatusCode::CREATED);
        let share = shared["id"].as_str().unwrap().to_owned();
        root.remote_round().await.unwrap();
        phone.remote_round().await.unwrap();

        let device = root_id.public().device_id();
        let (_, summary) = call(
            &at_phone,
            Method::GET,
            &format!("/api/v1/remote/{device}/summary"),
            "",
        );
        assert_eq!(summary["summary"]["shares"][0]["id"], share.as_str());
        assert_eq!(summary["summary"]["shares"][0]["label"], "Docs");
        assert_eq!(summary["summary"]["shares"][0]["modify"], false);

        let mut ask = async |dir: &str| {
            let (status, asked) = call(
                &at_phone,
                Method::POST,
                &format!("/api/v1/remote/{device}/{share}/list"),
                &serde_json::json!({ "dir": dir }).to_string(),
            );
            assert_eq!(status, StatusCode::OK);
            let op = asked["op"].as_str().unwrap().to_owned();
            phone.remote_round().await.unwrap();
            root.remote_round().await.unwrap();
            phone.remote_round().await.unwrap();
            call(&at_phone, Method::GET, &format!("/api/v1/ops/{op}"), "").1
        };
        let listed = ask("").await;
        assert_eq!(listed["state"], "listed");
        let entries = &listed["listing"]["entries"];
        assert_eq!(entries[0]["name"], "a.txt");
        assert_eq!(entries[0]["kind"], "file");
        assert_eq!(entries[0]["size"], 3);
        let stamp = entries[0]["stamp"].as_str().unwrap();
        assert_eq!(stamp.split(':').count(), 4);
        assert_eq!(entries[1]["kind"], "dir");
        assert_eq!(listed["listing"]["truncated"], false);
        let refused = ask("missing").await;
        assert_eq!(
            (&refused["state"], &refused["code"]),
            (&Value::from("refused"), &Value::from("fs.not_found"))
        );
        assert_eq!(refused["listing"], Value::Null);

        // Changes and files through the same API, once the root allows them.
        let patch = format!("/api/v1/shares/{share}");
        call(&at_root, Method::PATCH, &patch, r#"{"modify": true}"#);
        let mut run = async |op: &str| {
            for _ in 0..4 {
                phone.remote_round().await.unwrap();
                root.remote_round().await.unwrap();
                phone.remote_round().await.unwrap();
                let view = call(&at_phone, Method::GET, &format!("/api/v1/ops/{op}"), "").1;
                if !matches!(
                    view["state"].as_str(),
                    Some("queued" | "sent" | "sending" | "receiving")
                ) {
                    return view;
                }
            }
            panic!("no answer");
        };
        let ops = format!("/api/v1/remote/{device}/{share}/ops");
        let (_, asked) = call(
            &at_phone,
            Method::POST,
            &ops,
            r#"{"op": "mkdir", "name": "Mới"}"#,
        );
        let made = run(asked["op"].as_str().unwrap()).await;
        assert_eq!(made["state"], "done");
        assert_eq!(made["progress"]["entry"]["kind"], "dir");
        assert!(docs.join("Mới").is_dir());
        // Upload in two parts, then download it back in parts.
        let (_, begun) = call(
            &at_phone,
            Method::POST,
            &format!("/api/v1/remote/{device}/{share}/upload"),
            r#"{"dir": "Mới", "name": "x.txt", "size": 6}"#,
        );
        let op = begun["op"].as_str().unwrap().to_owned();
        for (offset, bytes) in [(0, "abc"), (3, "def")] {
            let target = format!("/api/v1/ops/{op}/part?offset={offset}");
            assert_eq!(
                call(&at_phone, Method::PUT, &target, bytes).0,
                StatusCode::OK
            );
        }
        assert_eq!(run(&op).await["state"], "done");
        assert_eq!(
            fs::read_to_string(docs.join("Mới/x.txt")).unwrap(),
            "abcdef"
        );
        let (_, asked) = call(
            &at_phone,
            Method::POST,
            &ops,
            r#"{"op": "download", "path": "Mới/x.txt"}"#,
        );
        let op = asked["op"].as_str().unwrap().to_owned();
        let ready = run(&op).await;
        assert_eq!(
            (&ready["state"], &ready["progress"]["size"]),
            (&Value::from("ready"), &Value::from(6))
        );
        let reply = ui.respond(
            &Method::GET,
            &format!("/api/v1/ops/{op}/file?part=0"),
            &headers,
            &[],
            &at_phone,
        );
        assert_eq!(reply.headers()["x-cpfs-size"], "6");
        assert_eq!(futures_lite_body(reply), b"abcdef");
        let released = call(
            &at_phone,
            Method::DELETE,
            &format!("/api/v1/ops/{op}/file"),
            "",
        )
        .1;
        assert_eq!(released["released"], true);
        // The root's log shows what the phone did there.
        let log = call(&at_root, Method::GET, "/api/v1/audit", "").1;
        let entries: Vec<(&str, &str)> = log["audit"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| (a["op"].as_str().unwrap(), a["path"].as_str().unwrap()))
            .collect();
        assert_eq!(
            entries,
            [
                ("download", "Mới/x.txt"),
                ("upload", "Mới/x.txt"),
                ("mkdir", "Mới")
            ]
        );
    }

    /// The whole body of a reply, read without a runtime of its own.
    fn futures_lite_body(
        reply: hyper::Response<http_body_util::Full<hyper::body::Bytes>>,
    ) -> Vec<u8> {
        use http_body_util::BodyExt;
        use std::{
            future::Future,
            pin::pin,
            task::{Context, Poll, Waker},
        };
        let mut collect = pin!(reply.into_body().collect());
        match collect
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(body) => body.unwrap().to_bytes().to_vec(),
            Poll::Pending => panic!("a full body is ready at once"),
        }
    }
}
