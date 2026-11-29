// SPDX-License-Identifier: Apache-2.0

//! The `obsidian` binary: command-line interface and wiring of all layers.

#![forbid(unsafe_code)]

mod control;
mod pipeline;
mod replay_control;
mod service;

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use obsidian_api::{
    Dropped, LiveState, ProbeInfo, ReplayControl, Services, Session, SourceInfo, SourceMode,
    UserNames,
};
use obsidian_collector::replay::{Recorder, Recording, Speed, open_recording};
use obsidian_collector::{BootClock, Collector, procfs};
use obsidian_core::ProcessTable;
use obsidian_core::redact::redact_snapshot;
use obsidian_store::{Retention, Store, WriterStats, spawn_writer};
use pipeline::Input;
use replay_control::{FileLoader, ReplayControls};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tracing_subscriber::EnvFilter;

/// Default port for the web interface.
const DEFAULT_PORT: u16 = 7878;
/// Where history is kept (ADR-0012).
const DEFAULT_DATA_DIR: &str = "/var/lib/obsidian";
/// How often old history is cleaned up.
const RETENTION_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Parser)]
#[command(
    name = "obsidian",
    version,
    about = "See what your Linux machine is doing."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Install Obsidian as a service that starts at boot (needs sudo).
    Install {
        /// Port for the web interface (localhost only).
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
    },
    /// Remove the service (needs sudo). Recorded data is kept unless --purge.
    Uninstall {
        /// Also delete all recorded data.
        #[arg(long)]
        purge: bool,
    },
    /// Print a link that signs a browser in to the service (needs sudo).
    Login,
    /// Show whether the service is running and what it's doing.
    Status,
    /// Run Obsidian in the foreground (development and quick trials).
    Run(RunArgs),
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Port for the web interface. It is only ever reachable from this
    /// machine: Obsidian listens on loopback addresses only.
    #[arg(long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// Print every process start and exit to the terminal.
    #[arg(long)]
    print_events: bool,

    /// Save all events to a recording file, for replaying later.
    #[arg(long, value_name = "FILE", conflicts_with = "replay")]
    record: Option<PathBuf>,

    /// Play back a recording instead of watching this machine. Needs no
    /// root.
    #[arg(long, value_name = "FILE")]
    replay: Option<PathBuf>,

    /// Playback speed: 1x, 10x, 0.5x or max.
    #[arg(long, default_value = "1x", requires = "replay")]
    speed: Speed,

    /// Start the recording over when it ends.
    #[arg(long = "loop", requires = "replay")]
    looping: bool,

    /// Where to keep the history database.
    #[arg(long, value_name = "DIR", default_value = DEFAULT_DATA_DIR)]
    data_dir: PathBuf,

    /// Hand out login links over this control socket (used by the installed
    /// service) instead of printing one.
    #[arg(long, value_name = "PATH")]
    control_socket: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Everything Obsidian creates (database, recordings) is private to its owner.
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    match Cli::parse().command {
        Command::Run(args) => run(args).await,
        Command::Install { port } => service::install(port).await,
        Command::Uninstall { purge } => service::uninstall(purge),
        Command::Login => {
            let link = control::login(&control::default_socket()).await?;
            println!("Open this link to sign in (it works once, for 5 minutes):\n\n  {link}\n");
            Ok(())
        }
        Command::Status => print_status().await,
    }
}

/// `obsidian status`
async fn print_status() -> Result<()> {
    let status = control::status_of(&control::default_socket()).await?;
    println!(
        "Obsidian {} is running at http://localhost:{}",
        status.version, status.port
    );
    match status.mode.as_str() {
        "live" if status.probes_failed.is_empty() => {
            println!(
                "  Watching:  yes, {} probes attached",
                status.probes_attached
            )
        }
        "live" => println!(
            "  Watching:  partly; these probes failed: {}",
            status.probes_failed.join(", ")
        ),
        "replay" => println!("  Watching:  no, playing back a recording"),
        _ => println!(
            "  Watching:  no, the probes couldn't be loaded (see `journalctl -u obsidian`)"
        ),
    }
    println!("  Processes: {} running", status.running_processes);
    println!("  Events:    {} since start", status.events_seen);
    match status.history {
        Some(h) => println!(
            "  History:   {} events, {:.1} MB",
            h.events,
            h.size_bytes as f64 / 1_000_000.0
        ),
        None => println!("  History:   not being saved"),
    }
    Ok(())
}

/// A running event source. Dropping it stops it.
enum Source {
    Probes(Collector),
    Replay(Arc<ReplayControls>),
    None,
}

async fn run(args: RunArgs) -> Result<()> {
    let listeners = bind_loopback(args.port).await?;
    let (inputs_tx, inputs_rx) = mpsc::channel(pipeline::EVENT_CHANNEL_CAPACITY);
    let mut users = UserNames::load();

    let mut options = pipeline::Options {
        print_events: args.print_events,
        ..Default::default()
    };
    let (source, table, info) = match &args.replay {
        Some(path) => {
            let recording = open_recording(path)?;
            if !recording.users.is_empty() {
                users = recording.users.clone().into_iter().collect();
            }
            let (replay, info) =
                start_replay(path, recording, args.speed, args.looping, inputs_tx)?;
            (Source::Replay(replay), ProcessTable::default(), info)
        }
        None => {
            // Probes go in before /proc is scanned, so a process that starts
            // during the scan is still caught. Its events wait in the channel.
            let collector =
                Collector::start(move |event| inputs_tx.try_send(Input::Event(event)).is_ok());
            let mut snapshot = tokio::task::spawn_blocking(|| procfs::scan(&BootClock::new()))
                .await
                .context("scanning /proc failed")?;
            snapshot.iter_mut().for_each(redact_snapshot);
            if let Some(path) = &args.record {
                options.recorder = Some(Recorder::create(path, &snapshot, users.to_map())?);
                tracing::info!("recording events to {}", path.display());
            }
            let mut table = ProcessTable::default();
            table.load_snapshot(snapshot);
            tracing::info!("found {} running processes", table.live_count());

            match collector {
                Ok(collector) => {
                    options.stats = Some(Arc::clone(collector.stats()));
                    let info = probe_info(&collector);
                    (Source::Probes(collector), table, info)
                }
                Err(err) => {
                    tracing::warn!("{err:#}");
                    tracing::warn!("continuing without live events");
                    let reason = format!("{err:#}")
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    (Source::None, table, SourceInfo::unavailable(reason))
                }
            }
        }
    };

    // History: on disk normally, in memory for replays (so demo events never
    // mix with real ones).
    let (store, history_note) = open_store(&args).await;
    let writer = store.as_ref().map(|store| {
        let (tx, rx) = mpsc::channel(pipeline::STORE_CHANNEL_CAPACITY);
        let stats = Arc::new(WriterStats::default());
        let task = spawn_writer(store.clone(), rx, Arc::clone(&stats));
        options.store = Some(tx);
        (task, stats)
    });
    let retention = match (&store, &args.replay) {
        (Some(store), None) => {
            Some(store.spawn_retention(Retention::default(), RETENTION_INTERVAL))
        }
        _ => None,
    };

    let loader = FileLoader {
        users: users.clone(),
    };
    let live = Arc::new(LiveState::new(table, users, info));
    let pipeline = tokio::spawn(pipeline::run(Arc::clone(&live), inputs_rx, options));

    let (shutdown_tx, shutdown_rx) = watch::channel(());
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(());
    });

    let main = Session {
        live,
        store,
        history_note,
        replay: match &source {
            Source::Replay(controls) => Some(Arc::clone(controls) as Arc<dyn ReplayControl>),
            _ => None,
        },
    };
    let mut services = Services::new(main);
    services.loader = Some(Arc::new(loader));
    let auth = Arc::clone(&services.auth);

    let control = match &args.control_socket {
        Some(path) => {
            let context = control::ControlContext {
                auth: Arc::clone(&auth),
                live: Arc::clone(&services.main.live),
                store: services.main.store.clone(),
                port: args.port,
                allowed_uid: 0,
            };
            let path = path.clone();
            let shutdown = shutdown_rx.clone();
            Some(tokio::spawn(async move {
                if let Err(err) = control::serve(&path, context, shutdown).await {
                    tracing::error!("control socket failed: {err:#}");
                }
            }))
        }
        None => None,
    };

    tracing::info!("Obsidian is running at http://localhost:{}", args.port);
    if args.control_socket.is_none() {
        // Whoever started this in a terminal already controls it (ADR-0013).
        println!(
            "\n  Open Obsidian: {}\n  (The link works once, for 5 minutes. Restart for a new one.)\n",
            auth.login_link(args.port)
        );
    }
    let served = obsidian_api::serve(listeners, services, shutdown_rx)
        .await
        .context("web server failed");
    if let Some(control) = control {
        let _ = control.await;
    }

    // Stopping the source closes the input channel, which ends the pipeline,
    // which closes the store channel, which ends the writer after a last write.
    tokio::task::spawn_blocking(move || match source {
        Source::Probes(collector) => collector.stop(),
        Source::Replay(controls) => {
            controls.replay.request_stop();
            drop(controls);
        }
        Source::None => {}
    })
    .await?;
    pipeline.await?;
    if let Some((task, stats)) = writer {
        task.await?;
        tracing::debug!(
            "saved {} events",
            stats.written.load(std::sync::atomic::Ordering::Relaxed)
        );
    }
    if let Some(retention) = retention {
        retention.abort();
    }
    served
}

/// Opens the history database. Without it Obsidian still works, just without
/// history, so a failure is logged rather than fatal.
async fn open_store(args: &RunArgs) -> (Option<Store>, Option<String>) {
    let result = if args.replay.is_some() {
        Store::in_memory().await
    } else {
        Store::open(&args.data_dir).await
    };
    match result {
        Ok(store) => {
            if args.replay.is_none() {
                tracing::info!("saving history to {}", args.data_dir.display());
            }
            (Some(store), None)
        }
        Err(err) => {
            tracing::warn!("{err:#}");
            tracing::warn!("continuing without history (try sudo, or --data-dir)");
            (
                None,
                Some(
                    format!("{err:#}")
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                ),
            )
        }
    }
}

fn start_replay(
    path: &std::path::Path,
    recording: Recording,
    speed: Speed,
    looping: bool,
    inputs: mpsc::Sender<Input>,
) -> Result<(Arc<ReplayControls>, SourceInfo)> {
    tracing::info!(
        "replaying {} ({} events over {:.0?}, speed {speed:?}{})",
        path.display(),
        recording.events.len(),
        recording.duration(),
        if looping { ", looping" } else { "" },
    );
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let controls = replay_control::play(recording, speed, looping, name.clone(), inputs)?;
    let info = SourceInfo {
        mode: SourceMode::Replay,
        detail: name,
        probes: Vec::new(),
        dropped: None,
    };
    Ok((controls, info))
}

/// Logs and describes which probes are attached.
fn probe_info(collector: &Collector) -> SourceInfo {
    let probes = collector
        .probes()
        .iter()
        .map(|probe| {
            match &probe.error {
                None => tracing::debug!("probe {} attached", probe.name),
                Some(err) => tracing::warn!("probe {} could not be attached: {err}", probe.name),
            }
            ProbeInfo {
                name: probe.name.to_owned(),
                error: probe.error.clone(),
            }
        })
        .collect();
    tracing::info!("watching process activity");
    let stats = Arc::clone(collector.stats());
    SourceInfo {
        mode: SourceMode::Live,
        detail: None,
        probes,
        dropped: Some(Arc::new(move || {
            let s = stats.snapshot();
            Dropped {
                kernel: s.kernel_dropped,
                pipeline: s.channel_dropped,
            }
        })),
    }
}

/// Binds the IPv4 and IPv6 loopback addresses only. IPv6 is optional
/// because some systems disable it.
async fn bind_loopback(port: u16) -> Result<Vec<TcpListener>> {
    let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut listeners = vec![
        TcpListener::bind(v4)
            .await
            .with_context(|| format!("could not listen on {v4} (is Obsidian already running?)"))?,
    ];

    let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, port));
    match TcpListener::bind(v6).await {
        Ok(listener) => listeners.push(listener),
        Err(err) => tracing::warn!("IPv6 loopback unavailable, serving on IPv4 only: {err}"),
    }
    Ok(listeners)
}

/// Resolves on Ctrl+C or SIGTERM (what systemd sends on `systemctl stop`).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    tracing::info!("shutting down");
}
