//! `cpfs-depot --config <file>`: runs the depot on `127.0.0.1:<port>` until Ctrl-C (D42,
//! ADR-009). `cloudflared` forwards the public name to that port.
use cpfs_channel::proto::hex;
use cpfs_core_types::{Clock, SystemClock};
use cpfs_depot::{Depot, Gate, Limits, LogLine, Store, load_or_create_key, parse_config, serve};
use std::{
    fs::{OpenOptions, TryLockError},
    io::Write,
    net::{Ipv4Addr, SocketAddr},
    process::ExitCode,
    sync::Arc,
};
use tokio::{net::TcpListener, sync::watch};

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let path = match (args.next().as_deref(), args.next(), args.next()) {
        (Some("--config"), Some(path), None) => path,
        _ => return Err("usage: cpfs-depot --config <file>".into()),
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("config: {e}"))?;
    let config = parse_config(&text)?;
    std::fs::create_dir_all(&config.data_dir).map_err(|e| format!("data_dir: {e}"))?;
    // One depot per data directory, for the life of the process.
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .open(config.data_dir.join("depot.lock"))
        .map_err(|e| format!("lock: {e}"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err("another depot uses this data_dir".into()),
        Err(TryLockError::Error(e)) => return Err(format!("lock: {e}")),
    }
    let store = Store::open(
        &config.data_dir.join("depot.db"),
        config.root.device_id(),
        config.max_bytes,
    )
    .map_err(|e| format!("store: {e}"))?;
    let store = Arc::new(store);
    let gate = Gate::new(config.host.as_str(), config.root, Limits::default());
    gate.load(&store).map_err(|e| format!("trust lists: {e}"))?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new(|_| Ok(0)));
    let log = |line: &LogLine<'_>| {
        // One line per request: route, status, sizes, time, short device id; never a name.
        let device = line.device.map_or_else(|| "-".to_owned(), |d| d.short());
        drop(writeln!(
            std::io::stdout(),
            "{} {} {} in={} out={} {}ms {}",
            line.route,
            line.status,
            line.code.unwrap_or("-"),
            line.bytes_in,
            line.bytes_out,
            line.millis,
            device
        ));
    };
    let key = load_or_create_key(&config.data_dir)?;
    let public = key.public();
    let mut pinned = public.signing_key().to_vec();
    pinned.extend_from_slice(public.exchange_key());
    drop(writeln!(
        std::io::stdout(),
        "cpfs-depot key (pin on every device): {}",
        hex(&pinned)
    ));
    let depot = Arc::new(Depot {
        store,
        gate,
        clock,
        log: Some(Box::new(log)),
        key,
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;
    runtime.block_on(async move {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, config.port)))
            .await
            .map_err(|e| format!("listen on 127.0.0.1:{}: {e}", config.port))?;
        drop(writeln!(
            std::io::stdout(),
            "cpfs-depot listening on 127.0.0.1:{}",
            config.port
        ));
        let (stop, shutdown) = watch::channel(false);
        let server = tokio::spawn(serve(listener, depot, shutdown));
        tokio::signal::ctrl_c()
            .await
            .map_err(|e| format!("signal: {e}"))?;
        stop.send_replace(true);
        server.await.map_err(|e| format!("server: {e}"))
    })?;
    drop(lock);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            drop(writeln!(std::io::stderr(), "cpfs-depot: {message}"));
            ExitCode::from(1)
        }
    }
}
