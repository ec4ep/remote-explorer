//! The host loop of an agent (SPEC-control-api, D53, D57): rounds of sync and of the remote
//! features, the local UI on 127.0.0.1, and the key and address a user needs. The desktop
//! binary and the Android library (`core-ffi`, through JNI) run this same code.
use crate::ui::{self, Shared, Ui};
use cpfs_core_runtime::{
    Agent, AgentConfig, RuntimeError, hold_ui_live, load_or_create_identity,
    load_or_create_ui_token, parse_state_dir, public_hex,
};
use cpfs_core_types::{Classify, Clock, ErrorClass, SystemClock};
use std::{io::Write, sync::Arc, time::Duration};

/// Wall clock in UTC: conflict names carry UTC time (no time zone source is read).
pub fn clock() -> Arc<dyn Clock> {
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

/// The local UI's address on `port` with its access token, for a browser on this machine.
pub fn ui_address(config: &AgentConfig, port: u16) -> Result<String, String> {
    let token = load_or_create_ui_token(&config.state_dir)?;
    Ok(format!("http://127.0.0.1:{port}/#token={token}"))
}

/// The local UI on 127.0.0.1; without it (port taken, no token) the agent still syncs. The port
/// it listens on (`ui_port`, or one the system picks when that is 0), or `None` when it is off.
pub async fn start_ui(config: &AgentConfig, shared: &Arc<Shared>) -> Option<u16> {
    let token = match load_or_create_ui_token(&config.state_dir) {
        Ok(t) => t,
        Err(e) => {
            say_err!("ui: {e}; the local UI is off");
            return None;
        }
    };
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", config.ui_port)).await {
        Ok(l) => l,
        Err(e) => {
            say_err!("ui: 127.0.0.1:{} {e}; the local UI is off", config.ui_port);
            return None;
        }
    };
    let port = match listener.local_addr() {
        Ok(address) => address.port(),
        Err(e) => {
            say_err!("ui: {e}; the local UI is off");
            return None;
        }
    };
    // Held while the UI listens: `cpfs-agent ui` opens it only then (D60).
    let live = match hold_ui_live(&config.state_dir) {
        Ok(live) => Some(live),
        Err(e) => {
            say_err!("ui: {e}");
            None
        }
    };
    let ui = Arc::new(Ui { token, port });
    say!("ui: http://127.0.0.1:{port}/");
    let shared = shared.clone();
    tokio::spawn(async move {
        let _live = live;
        ui::serve(ui, shared, listener).await;
    });
    Some(port)
}

/// How often the remote features come back while something is going on (ADR-010 §2).
const REMOTE_EVERY: Duration = Duration::from_secs(3);

/// Starts (again after a failure that may clear by itself) and runs rounds every `interval`;
/// `limit` rounds at most (tests), forever otherwise. Between two sync rounds run the rounds
/// of the remote features: every `REMOTE_EVERY` while busy, at once when the UI queued
/// something.
pub async fn serve<F, Fut>(
    mut start: F,
    interval: Duration,
    limit: Option<usize>,
    shared: &Shared,
) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Agent, String>>,
{
    let clock = clock();
    let mut remote_error: Option<String> = None;
    let mut rounds = 0;
    while limit.is_none_or(|l| rounds < l) {
        let mut agent = match start().await {
            Ok(a) => a,
            Err(e) => {
                say_err!("start: {e}");
                shared.start_failed(e);
                rounds += 1;
                tokio::time::sleep(interval).await;
                continue;
            }
        };
        say!("started: device {}", agent.device_id().short());
        match agent.remote() {
            Some(remote) => shared.attach(remote),
            None => say_err!(
                "remote features off: {}",
                agent.remote_error().unwrap_or("unknown")
            ),
        }
        while limit.is_none_or(|l| rounds < l) {
            let round = agent.round().await;
            rounds += 1;
            // Anything but a passing network problem: start again from the index.
            let restart = round
                .as_ref()
                .is_err_and(|e| e.class() != ErrorClass::Retryable);
            let line = report(&agent, &round);
            shared.round(
                agent.status(),
                round.as_ref().err().map(|e| e.code().to_owned()),
            );
            if round.is_ok() {
                say!("{line}");
            } else {
                say_err!("{line}");
            }
            if restart {
                tokio::time::sleep(interval).await;
                break;
            }
            let next = clock.mono().checked_add(interval);
            loop {
                let remote = agent.remote_round().await;
                let code = remote
                    .as_ref()
                    .err()
                    .map(|e| e.code().to_owned())
                    .or_else(|| agent.remote_error().map(str::to_owned));
                // One line when the remote features start failing or recover, not each try.
                if code != remote_error {
                    match &code {
                        Some(c) => say_err!("remote error={c}"),
                        None => say!("remote ok"),
                    }
                    remote_error.clone_from(&code);
                }
                shared.remote_round(code);
                let left = next
                    .and_then(|n| n.since(clock.mono()))
                    .unwrap_or(Duration::ZERO);
                let wait = if remote.unwrap_or(false) {
                    REMOTE_EVERY.min(left)
                } else {
                    left
                };
                if wait.is_zero() {
                    break;
                }
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = shared.woken() => {}
                }
            }
        }
        shared.detach();
    }
    Ok(())
}

/// One line per round: counts and error codes, never a name or a path.
pub fn report(agent: &Agent, round: &Result<bool, RuntimeError>) -> String {
    match round {
        Ok(busy) => format!(
            "round busy={busy} pending={} findings={}",
            agent.pending(),
            agent.findings().len()
        ),
        Err(e) => format!("round error={} class={:?}", e.code(), e.class()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_core_runtime::parse_agent_config;
    use cpfs_core_types::SyncItemId;
    use std::path::Path;

    fn windows(base: &Path, state: &Path, port: u16) -> AgentConfig {
        let identity = load_or_create_identity(&base.join("other")).unwrap();
        let key = public_hex(&identity.public());
        parse_agent_config(&format!(
            "kind = windows\nstate_dir = {}\ndepot_host = depot.example.org\ndepot_key = {key}\n\
             root = {key}\nitem = {}\nitem_root = {}\nui_port = {port}\n",
            state.display(),
            SyncItemId::from_bytes([7; 16]),
            base.join("Sync").display(),
        ))
        .unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_ui_listens_on_its_port_or_stays_off() {
        let base = tempfile::tempdir().unwrap();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let shared = Arc::new(Shared::default());
        let config = windows(base.path(), &base.path().join("state"), port);
        assert_eq!(start_ui(&config, &shared).await, Some(port));
        // The UI holds the port now, and its lock says so.
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err());
        assert_eq!(
            cpfs_core_runtime::ui_is_live(&base.path().join("state")),
            Ok(true)
        );
        assert!(
            ui_address(&config, port)
                .unwrap()
                .starts_with(&format!("http://127.0.0.1:{port}/#token="))
        );
        // The port is taken now: a second UI stays off, and nothing fails.
        assert_eq!(start_ui(&config, &shared).await, None);
        // Port 0: the system picks one, and that is the one reported.
        let mut any = config.clone();
        any.ui_port = 0;
        let picked = start_ui(&any, &shared).await.unwrap();
        assert!(picked != 0 && std::net::TcpListener::bind(("127.0.0.1", picked)).is_err());
        assert_eq!(
            ui_address(&config, picked).unwrap(),
            ui_address(&config, port)
                .unwrap()
                .replace(&port.to_string(), &picked.to_string())
        );
        // No token without a state folder (a file stands in its place): the UI stays off.
        std::fs::File::create_new(base.path().join("file")).unwrap();
        let broken = windows(base.path(), &base.path().join("file"), port);
        assert_eq!(start_ui(&broken, &shared).await, None);
        assert!(ui_address(&broken, port).is_err());
    }
}
