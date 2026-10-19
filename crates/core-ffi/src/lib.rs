//! The agent inside the Android app (D57), behind seven JNI methods of `vn.cpfs.app.Native`:
//!
//! - `showKey(config)`: this device's key lines, from a configuration that names at least its
//!   `state_dir` (the root's key is not known yet when the phone is first set up);
//! - `check(config)`: the configuration checked;
//! - `uiAddress(config)`: the address of the UI this process serves, with its token, once it
//!   listens (on a port the system picks at each start);
//! - `markRoot(config)`: the item's folder marked for the item, when it is not yet (the user
//!   chose it by saving the configuration);
//! - `run(config, rounds, ui)`: the agent's loop on the calling thread, `rounds` sync rounds or,
//!   when 0, until `stop`; with the local UI on 127.0.0.1 when `ui` is true. One run at a time;
//! - `stop()`: asks the running loop to stop;
//! - `logs()`: the log lines since the last call, for logcat (counts and codes, never a path).
//!
//! The loop, the UI and its pages are those of the desktop agent (`host.rs`, `ui.rs`), the same
//! files compiled here. Every error comes back to Kotlin as a `RuntimeException`.
use jni::{
    Env, EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JString},
};
use std::{
    collections::VecDeque,
    fmt,
    io::Write,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU16, Ordering},
    },
};

/// Log lines kept for `logs()` until Kotlin reads them; older ones go first.
const LOG_LINES: usize = 256;

static LOG: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// The running loop's shared state, while one runs.
static RUNNING: Mutex<Option<Arc<ui::Shared>>> = Mutex::new(None);

/// The port this process's UI listens on, 0 while it does not. The system picks it at each
/// start, and Kotlin learns it only from here: another app cannot sit on a known port and
/// take the token meant for the agent (security review of D58, H1).
static UI_PORT: AtomicU16 = AtomicU16::new(0);

/// One log line, kept when the writer goes (`say!`, `say_err!`).
pub struct Out {
    error: bool,
    line: Vec<u8>,
}

impl Out {
    pub fn new(error: bool) -> Self {
        Self {
            error,
            line: Vec::new(),
        }
    }
}

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.line.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        let line = format!(
            "{}{}",
            if self.error { "E " } else { "I " },
            text.trim_end()
        );
        let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
        if log.len() == LOG_LINES {
            log.pop_front();
        }
        log.push_back(line);
    }
}

/// Output of the agent, kept for logcat.
macro_rules! say {
    ($($arg:tt)*) => { drop(writeln!($crate::Out::new(false), $($arg)*)) };
}
macro_rules! say_err {
    ($($arg:tt)*) => { drop(writeln!($crate::Out::new(true), $($arg)*)) };
}

#[path = "../../agent-desktop/src/host.rs"]
mod host;
#[path = "../../agent-desktop/src/ui.rs"]
mod ui;

/// An error for Kotlin, as the message of a `RuntimeException`.
#[derive(Debug)]
struct Failed(String);

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

impl From<jni::errors::Error> for Failed {
    fn from(e: jni::errors::Error) -> Self {
        Self(format!("jni: {e}"))
    }
}

impl From<String> for Failed {
    fn from(e: String) -> Self {
        Self(e)
    }
}

fn text(env: &Env<'_>, s: &JString<'_>) -> Result<String, Failed> {
    Ok(s.try_to_string(env)?)
}

fn config(text: &str) -> Result<cpfs_core_runtime::AgentConfig, Failed> {
    let config = cpfs_core_runtime::parse_agent_config(text)?;
    if config.kind != cpfs_core_types::DeviceKind::Android {
        return Err(Failed("kind: android in the app".into()));
    }
    Ok(config)
}

/// The agent's loop; "busy" when one runs already, "stopped" or "done" after it.
pub fn run(text: &str, rounds: usize, with_ui: bool) -> Result<&'static str, String> {
    let mut config = config(text).map_err(|e| e.0)?;
    config.ui_port = 0;
    let shared = Arc::new(ui::Shared::default());
    {
        let mut running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
        if running.is_some() {
            return Ok("busy");
        }
        *running = Some(shared.clone());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"));
    let result = runtime.and_then(|runtime| {
        runtime.block_on(async {
            if with_ui && let Some(port) = host::start_ui(&config, &shared).await {
                UI_PORT.store(port, Ordering::SeqCst);
            }
            let interval = config.interval;
            let limit = (rounds > 0).then_some(rounds);
            let start = || cpfs_core_runtime::Agent::start(config.clone(), host::clock());
            tokio::select! {
                result = host::serve(start, interval, limit, &shared) => result.map(|()| "done"),
                () = shared.stopped() => Ok("stopped"),
            }
        })
    });
    UI_PORT.store(0, Ordering::SeqCst);
    *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) = None;
    result
}

/// The address of the UI this process serves, with its token; `ui.not_ready` while none
/// listens.
pub fn ui_address(text: &str) -> Result<String, String> {
    let config = config(text).map_err(|e| e.0)?;
    match UI_PORT.load(Ordering::SeqCst) {
        0 => Err("ui.not_ready".into()),
        port => host::ui_address(&config, port),
    }
}

/// Asks the running loop, if any, to stop.
pub fn stop() {
    if let Some(shared) = RUNNING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        shared.request_stop();
    }
}

/// The log lines kept since the last call, one per line.
pub fn logs() -> String {
    let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    let lines: Vec<String> = log.drain(..).collect();
    lines.join("\n")
}

/// A native method's answer: its string, or a `RuntimeException` with the error's message.
fn answer<'local>(
    mut unowned: EnvUnowned<'local>,
    f: impl FnOnce(&mut Env<'local>) -> Result<String, Failed>,
) -> JString<'local> {
    unowned
        .with_env(|env| -> Result<JString<'local>, Failed> {
            let value = f(env)?;
            Ok(JString::from_str(env, value)?)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(unsafe_code, reason = "JNI entry point, named for the JVM (D57)")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_vn_cpfs_app_Native_showKey<'local>(
    unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    config: JString<'local>,
) -> JString<'local> {
    answer(unowned, |env| Ok(host::show_key(&text(env, &config)?)?))
}

#[allow(unsafe_code, reason = "JNI entry point, named for the JVM (D57)")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_vn_cpfs_app_Native_uiAddress<'local>(
    unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    config_text: JString<'local>,
) -> JString<'local> {
    answer(unowned, |env| Ok(ui_address(&text(env, &config_text)?)?))
}

#[allow(unsafe_code, reason = "JNI entry point, named for the JVM (D57)")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_vn_cpfs_app_Native_check<'local>(
    unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    config_text: JString<'local>,
) -> JString<'local> {
    answer(unowned, |env| {
        config(&text(env, &config_text)?)?;
        Ok(String::new())
    })
}

#[allow(unsafe_code, reason = "JNI entry point, named for the JVM (D57)")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_vn_cpfs_app_Native_markRoot<'local>(
    unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    config_text: JString<'local>,
) -> JString<'local> {
    answer(unowned, |env| {
        let config = config(&text(env, &config_text)?)?;
        cpfs_core_runtime::claim_item_root(&config)?;
        Ok(String::new())
    })
}

#[allow(unsafe_code, reason = "JNI entry point, named for the JVM (D57)")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_vn_cpfs_app_Native_run<'local>(
    unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
    config_text: JString<'local>,
    rounds: jni::sys::jint,
    with_ui: jni::sys::jboolean,
) -> JString<'local> {
    answer(unowned, |env| {
        let rounds = usize::try_from(rounds).map_err(|_| Failed("rounds: 0 or more".into()))?;
        Ok(run(&text(env, &config_text)?, rounds, with_ui)?.to_owned())
    })
}

#[allow(unsafe_code, reason = "JNI entry point, named for the JVM (D57)")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_vn_cpfs_app_Native_stop<'local>(
    _unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) {
    stop();
}

#[allow(unsafe_code, reason = "JNI entry point, named for the JVM (D57)")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_vn_cpfs_app_Native_logs<'local>(
    unowned: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    answer(unowned, |_| Ok(logs()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpfs_core_types::SyncItemId;
    use std::{path::Path, time::Duration};

    /// The log and the running slot are the process's own: one test at a time uses them.
    pub(super) static SERIAL: Mutex<()> = Mutex::new(());

    /// A phone's configuration whose depot is a closed port on 127.0.0.1: the agent never
    /// starts, and its loop tries again until stopped.
    pub(super) fn phone(base: &Path, kind: &str) -> String {
        let identity = cpfs_core_runtime::load_or_create_identity(&base.join("other")).unwrap();
        let key = cpfs_core_runtime::public_hex(&identity.public());
        std::fs::create_dir_all(base.join("Sync")).unwrap();
        format!(
            "kind = {kind}\nstate_dir = {}\ndepot_host = depot.example.org\ndepot_key = {key}\n\
             loopback_port = 9\nroot = {key}\nitem = {}\nitem_root = {}\n\
             home_trash = {}\ninterval_secs = 5\nui_port = 1\n",
            base.join("state").display(),
            SyncItemId::from_bytes([7; 16]),
            base.join("Sync").display(),
            base.join(".cpfs-trash").display(),
        )
    }

    #[test]
    fn the_app_runs_android_agents_only() {
        let base = tempfile::tempdir().unwrap();
        let refused = run(&phone(base.path(), "windows"), 1, false).unwrap_err();
        assert!(refused.contains("android"), "{refused}");
        assert!(run("kind = android\n", 1, false).is_err());
    }

    #[test]
    fn one_run_at_a_time_and_stop_ends_it() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let base = tempfile::tempdir().unwrap();
        let text = phone(base.path(), "android");
        let first = {
            let text = text.clone();
            std::thread::spawn(move || run(&text, 0, false))
        };
        for _ in 0..500 {
            if RUNNING.lock().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(run(&text, 1, false), Ok("busy"));
        stop();
        assert_eq!(first.join().unwrap(), Ok("stopped"));
        // The slot is free again; with nothing running, stop does nothing.
        assert!(RUNNING.lock().unwrap().is_none());
        stop();
        // The failed starts were logged, as codes only.
        let lines = logs();
        assert!(lines.lines().any(|l| l.starts_with("E start: ")), "{lines}");
        assert!(
            !lines.contains(&base.path().display().to_string()),
            "{lines}"
        );
    }

    #[test]
    fn the_ui_listens_on_a_port_the_system_picks_and_only_while_it_runs() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let base = tempfile::tempdir().unwrap();
        let text = phone(base.path(), "android");
        assert_eq!(ui_address(&text).err().as_deref(), Some("ui.not_ready"));
        let running = {
            let text = text.clone();
            std::thread::spawn(move || run(&text, 0, true))
        };
        let mut address = Err(String::new());
        for _ in 0..500 {
            address = ui_address(&text);
            if address.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let address = address.unwrap();
        // Not the configured port (1): the one the system gave.
        let port: u16 = address
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.split('/').next())
            .and_then(|p| p.parse().ok())
            .unwrap();
        assert!(port > 1);
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err());
        stop();
        assert_eq!(running.join().unwrap(), Ok("stopped"));
        assert_eq!(ui_address(&text).err().as_deref(), Some("ui.not_ready"));
    }

    #[test]
    fn the_log_keeps_the_newest_lines() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        for i in 0..LOG_LINES + 10 {
            drop(writeln!(Out::new(i % 2 == 0), "line {i}"));
        }
        let kept = logs();
        let lines: Vec<&str> = kept.lines().collect();
        assert!(lines.len() <= LOG_LINES);
        assert_eq!(
            lines.last(),
            Some(&format!("I line {}", LOG_LINES + 9).as_str())
        );
        assert!(!kept.contains("line 0\n"));
    }
}

/// The entry points as the JVM calls them, in a JVM started for the test (`invocation`).
#[cfg(test)]
mod jvm {
    use super::*;
    use cpfs_core_types::SyncItemId;
    use jni::{InitArgsBuilder, JNIVersion, JavaVM, jni_str};
    use std::sync::OnceLock;

    fn vm() -> &'static JavaVM {
        static VM: OnceLock<JavaVM> = OnceLock::new();
        VM.get_or_init(|| {
            let args = InitArgsBuilder::new()
                .version(JNIVersion::V1_8)
                .option("-Xcheck:jni")
                .build()
                .unwrap();
            JavaVM::new(args).unwrap()
        })
    }

    /// What the JVM hands a native method: this attached thread's env, not owned.
    #[allow(unsafe_code, reason = "the test stands in for the JVM")]
    fn unowned<'local>(env: &Env<'local>) -> EnvUnowned<'local> {
        // SAFETY: the pointer is this attached thread's JNIEnv, valid while `env` is.
        unsafe { EnvUnowned::from_raw(env.get_raw()) }
    }

    /// Calls a native method the way the JVM does: its own `EnvUnowned`, a class.
    fn call<'local>(
        env: &mut Env<'local>,
        native: impl FnOnce(EnvUnowned<'local>, JClass<'local>) -> JString<'local>,
    ) -> Result<String, String> {
        let class = env.find_class(jni_str!("java/lang/Object")).unwrap();
        let out = native(unowned(env), class);
        if env.exception_check() {
            env.exception_clear();
            return Err("exception".into());
        }
        Ok(out.try_to_string(env).unwrap())
    }

    #[test]
    fn the_entry_points_answer_through_jni() {
        let _serial = tests::SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let base = tempfile::tempdir().unwrap();
        let state = format!("state_dir = {}\n", base.path().join("state").display());
        let phone = tests::phone(base.path(), "android");
        vm().attach_current_thread(|env| -> jni::errors::Result<()> {
            let input = JString::from_str(env, &state)?;
            let key = call(env, |u, c| Java_vn_cpfs_app_Native_showKey(u, c, input)).unwrap();
            assert!(
                key.starts_with("key ") && key.contains("\ndevice "),
                "{key}"
            );

            let input = JString::from_str(env, "kind = android\n")?;
            assert!(call(env, |u, c| Java_vn_cpfs_app_Native_showKey(u, c, input)).is_err());

            let input = JString::from_str(env, &phone)?;
            let checked = call(env, |u, c| Java_vn_cpfs_app_Native_check(u, c, input));
            assert_eq!(checked.as_deref(), Ok(""));
            let input = JString::from_str(env, "kind = android\n")?;
            assert!(call(env, |u, c| Java_vn_cpfs_app_Native_check(u, c, input)).is_err());
            // No UI listens in this process yet: no address to give.
            let input = JString::from_str(env, &phone)?;
            let address = call(env, |u, c| Java_vn_cpfs_app_Native_uiAddress(u, c, input));
            assert!(address.is_err());

            // The folder is marked once, then found marked; another item's folder is refused.
            for _ in 0..2 {
                let input = JString::from_str(env, &phone)?;
                let marked = call(env, |u, c| Java_vn_cpfs_app_Native_markRoot(u, c, input));
                assert_eq!(marked.as_deref(), Ok(""));
            }
            let other = phone.replace(
                &SyncItemId::from_bytes([7; 16]).to_string(),
                &SyncItemId::from_bytes([8; 16]).to_string(),
            );
            let input = JString::from_str(env, &other)?;
            assert!(call(env, |u, c| Java_vn_cpfs_app_Native_markRoot(u, c, input)).is_err());

            let input = JString::from_str(env, &phone)?;
            let refused = call(env, |u, c| {
                Java_vn_cpfs_app_Native_run(u, c, input, -1, false)
            });
            assert!(refused.is_err(), "negative rounds");

            // A run that is told to stop before it starts ends at once.
            let shared = Arc::new(ui::Shared::default());
            *RUNNING.lock().unwrap() = Some(shared.clone());
            let input = JString::from_str(env, &phone)?;
            let busy = call(env, |u, c| {
                Java_vn_cpfs_app_Native_run(u, c, input, 1, false)
            });
            assert_eq!(busy.as_deref(), Ok("busy"));
            *RUNNING.lock().unwrap() = None;

            let class = env.find_class(jni_str!("java/lang/Object"))?;
            Java_vn_cpfs_app_Native_stop(unowned(env), class);

            drop(logs());
            drop(writeln!(Out::new(true), "round error=net.io"));
            let lines = call(env, |u, c| Java_vn_cpfs_app_Native_logs(u, c)).unwrap();
            assert_eq!(lines, "E round error=net.io");
            Ok(())
        })
        .unwrap();
    }
}
