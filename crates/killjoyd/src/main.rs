//! `killjoyd`: the Killjoy service for Unix desktops. It opens the device node
//! with the desktop platform, serves the local API on a Unix socket, and runs
//! until SIGTERM or SIGINT. See `docs/linux.md`.

mod config;
mod dashboard;
mod platform;

use std::fs::File;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use clap::Parser;
#[cfg(not(target_os = "macos"))]
use killjoy_linux::{BackendKind, LinuxPlatform};
use killjoy_node::{Node, NodeConfig};
use killjoy_platform::Platform;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::watch;

use config::{Args, Config, Environment, PlatformChoice};

fn main() -> ExitCode {
    let args = Args::parse();
    init_logging(&args);
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("killjoyd: can't start: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(run(args));
    runtime.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Logs go to stderr (the journal under systemd). Quiet by default: warnings
/// and errors only, or also what is enforced in a dry run. `-v` adds info,
/// `-vv` debug, and `$KILLJOY_LOG` takes a full tracing filter.
fn init_logging(args: &Args) {
    let level = match (args.verbose, args.dry_run) {
        (0, false) => "warn",
        (0, true) | (1, _) => "info",
        (2, _) => "debug",
        _ => "trace",
    };
    let filter = std::env::var("KILLJOY_LOG")
        .ok()
        .and_then(|f| tracing_subscriber::EnvFilter::try_new(f).ok())
        .unwrap_or_else(|| {
            tracing_subscriber::EnvFilter::new(format!(
                "warn,killjoyd={level},killjoy_linux={level}"
            ))
        });
    // Under systemd the journal adds its own timestamps.
    let journal = std::env::var_os("JOURNAL_STREAM").is_some();
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .with_ansi(!journal && std::io::IsTerminal::is_terminal(&std::io::stderr()));
    if journal {
        builder.without_time().init();
    } else {
        builder.init();
    }
}

async fn run(args: Args) -> Result<()> {
    let config = Config::resolve(&args, &Environment::current())?;
    if let Some(file) = &config.file {
        tracing::info!("settings from {}", file.display());
    }
    std::fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("creating {}", config.data_dir.display()))?;
    let _lock = lock_data_dir(&config.data_dir)?;

    #[cfg(target_os = "macos")]
    let mut changes = None;
    let platform = open_platform(
        &config.platform,
        config.guard_socket.as_deref(),
        #[cfg(target_os = "macos")]
        &mut changes,
    )
    .await?;
    let zone = match &config.zone {
        Some(zone) => zone.clone(),
        None => {
            tracing::warn!(
                "can't tell the system's time zone; rules that follow the device's zone apply \
                 as plain blocks until one is set with --zone or `zone` in the config file"
            );
            String::new()
        }
    };
    let node = Node::open(
        NodeConfig::new(
            &config.data_dir,
            &config.device_name,
            zone,
            Arc::new(platform::Supervised::new(platform)),
        )
        .with_accounts_url(&config.accounts_url),
    )
    .with_context(|| format!("opening the node in {}", config.data_dir.display()))?;

    // The server binds the socket at once, and refuses if another server
    // answers there; that ends the service below.
    let (stop_tx, stop) = watch::channel(false);
    #[cfg(target_os = "macos")]
    if let Some(mut changes) = changes {
        // The observer starts asynchronously. Don't leave a freshly started
        // or recovered daemon without enforcement until the next 15 s tick.
        let node = node.clone();
        let mut stopping = stop.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stopping.changed() => break,
                    result = changes.changed() => if result.is_err() { break; },
                }
                if let Err(error) = node.refresh_capabilities().await {
                    tracing::warn!("couldn't refresh desktop capabilities: {error}");
                }
            }
        });
    }
    let server = tokio::spawn(dashboard::serve(
        config.socket.clone(),
        config.dashboard_port,
        Arc::new(node.clone()),
        wait_for(stop.clone()),
    ));
    let runner = tokio::spawn({
        let node = node.clone();
        async move { node.run().await }
    });
    let status = node.status().await?;
    tracing::info!(
        device = %status.device,
        name = %status.device_name,
        socket = %config.socket.display(),
        data = %config.data_dir.display(),
        enforces = %status.capabilities.enforce.join(","),
        "killjoyd {} running",
        status.version
    );
    tokio::spawn(log_relay_state(node.clone(), stop.clone()));

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut server = server;
    let mut runner = runner;
    let early = tokio::select! {
        _ = terminate.recv() => None,
        _ = interrupt.recv() => None,
        result = &mut server => Some(anyhow!("the local API server stopped: {}", describe(result))),
        result = &mut runner => Some(anyhow!("the node stopped: {}", describe(result))),
    };
    tracing::info!("shutting down");
    node.shutdown();
    let _ = stop_tx.send(true);
    // The node flushes the tracker and the outbox on its way out.
    if !runner.is_finished() {
        match tokio::time::timeout(Duration::from_secs(10), &mut runner).await {
            Ok(Ok(Err(error))) => tracing::warn!("the node stopped with an error: {error}"),
            Ok(_) => {}
            Err(_) => tracing::warn!("the node took too long to stop"),
        }
    }
    if !server.is_finished() {
        let _ = tokio::time::timeout(Duration::from_secs(5), &mut server).await;
    }
    match early {
        Some(error) => Err(error),
        None => {
            tracing::info!("stopped");
            Ok(())
        }
    }
}

fn describe<T: std::fmt::Debug, E: std::fmt::Display>(
    result: Result<Result<T, E>, tokio::task::JoinError>,
) -> String {
    match result {
        Ok(Ok(value)) => format!("{value:?}"),
        Ok(Err(error)) => error.to_string(),
        Err(error) => error.to_string(),
    }
}

async fn wait_for(mut stop: watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopping| *stopping).await;
}

/// Holds an exclusive lock on `<data_dir>/killjoyd.lock` for as long as the
/// returned file lives, so two services never share one database.
fn lock_data_dir(dir: &Path) -> Result<File> {
    let path = dir.join("killjoyd.lock");
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(anyhow!(
            "another killjoyd is already running on {}",
            dir.display()
        )),
        Err(std::fs::TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("locking {}", path.display()))
        }
    }
}

async fn open_platform(
    choice: &PlatformChoice,
    guard_socket: Option<&Path>,
    #[cfg(target_os = "macos")] changes: &mut Option<watch::Receiver<()>>,
) -> Result<Arc<dyn Platform>> {
    Ok(match choice {
        PlatformChoice::Scripted(dir) => {
            tracing::info!("using the scripted test platform in {}", dir.display());
            Arc::new(platform::Scripted::new(dir.clone())?)
        }
        #[cfg(target_os = "macos")]
        PlatformChoice::Desktop | PlatformChoice::DryRun => {
            if guard_socket.is_some() {
                anyhow::bail!("killjoy-guard is available only on Linux");
            }
            let mac = killjoy_macos::MacPlatform::new(*choice == PlatformChoice::DryRun)?;
            *changes = Some(mac.changes());
            Arc::new(mac)
        }
        #[cfg(not(target_os = "macos"))]
        PlatformChoice::Desktop | PlatformChoice::DryRun => {
            let mut linux = detect_linux_platform(guard_socket).await?;
            if *choice == PlatformChoice::DryRun {
                linux = linux.into_dry_run().0;
                tracing::info!("dry run: enforcement is logged, not carried out");
            }
            tracing::info!("desktop: {}", linux.backend_summary());
            if let Some(socket) = guard_socket {
                if linux.session_probe().guard_available {
                    tracing::info!(socket = %socket.display(), "killjoy-guard connected");
                } else {
                    tracing::warn!(
                        socket = %socket.display(),
                        "killjoy-guard configured but unreachable at startup"
                    );
                }
            }
            for gap in linux.capability_gaps() {
                tracing::warn!(code = %gap.code, "{}", gap.detail);
            }
            if linux.capabilities().enforce.is_empty() {
                tracing::warn!(
                    "this desktop ({}) lets Killjoy enforce nothing; rules are recorded as unenforced",
                    linux.backend_summary()
                );
            }
            Arc::new(linux)
        }
    })
}

#[cfg(not(target_os = "macos"))]
async fn detect_linux_platform(guard_socket: Option<&Path>) -> Result<LinuxPlatform> {
    let linux = LinuxPlatform::detect_with_guard(guard_socket.map(Path::to_path_buf)).await;
    if *linux.backend() != BackendKind::None {
        return Ok(linux);
    }

    // When launched by systemd (e.g. via default.target on a compositor that
    // does not activate graphical-session.target), wait cleanly until the
    // compositor exports its environment or creates its runtime socket instead
    // of failing and burning restart cycles.
    if std::env::var_os("INVOCATION_ID").is_none() {
        anyhow::bail!(
            "no graphical session: neither WAYLAND_DISPLAY nor DISPLAY is set. \
             Run killjoyd from the desktop session, or have the compositor run \
             `systemctl --user import-environment WAYLAND_DISPLAY DISPLAY \
             HYPRLAND_INSTANCE_SIGNATURE XDG_CURRENT_DESKTOP`"
        );
    }

    tracing::info!(
        "waiting for a graphical session environment (WAYLAND_DISPLAY, DISPLAY, or compositor socket)"
    );
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    loop {
        tokio::select! {
            _ = terminate.recv() => anyhow::bail!("stopped while waiting for a graphical session"),
            _ = interrupt.recv() => anyhow::bail!("stopped while waiting for a graphical session"),
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        let linux = LinuxPlatform::detect_with_guard(guard_socket.map(Path::to_path_buf)).await;
        if *linux.backend() != BackendKind::None {
            tracing::info!("graphical session detected: {}", linux.backend_summary());
            return Ok(linux);
        }
    }
}

/// Logs changes in the relay connection, which otherwise only show in
/// `killjoy status`.
async fn log_relay_state(node: Node, mut stop: watch::Receiver<bool>) {
    let mut last: Option<(bool, Option<String>)> = None;
    loop {
        if let Ok(status) = node.status().await {
            if let Some(account) = &status.account {
                let now = (account.connected, status.relay_error.clone());
                if last.as_ref() != Some(&now) {
                    match &now {
                        (_, Some(error)) => {
                            tracing::warn!(relay = %account.relay, "relay: {error}")
                        }
                        (true, None) => tracing::info!(relay = %account.relay, "relay connected"),
                        (false, None) => {
                            tracing::info!(relay = %account.relay, "relay not connected")
                        }
                    }
                    last = Some(now);
                }
            }
        }
        tokio::select! {
            _ = stop.wait_for(|stopping| *stopping) => return,
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
        }
    }
}
