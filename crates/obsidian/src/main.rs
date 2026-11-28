// SPDX-License-Identifier: Apache-2.0

//! The `obsidian` binary: command-line interface and wiring of all layers.

#![forbid(unsafe_code)]

mod pipeline;

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use obsidian_api::{Dropped, LiveState, ProbeInfo, SourceInfo, SourceMode, UserNames};
use obsidian_collector::replay::{Recorder, Recording, Replay, ReplayItem, Speed};
use obsidian_collector::{BootClock, Collector, procfs};
use obsidian_core::ProcessTable;
use pipeline::Input;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tracing_subscriber::EnvFilter;

/// Default port for the web interface.
const DEFAULT_PORT: u16 = 7878;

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
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    match Cli::parse().command {
        Command::Run(args) => run(args).await,
    }
}

/// A running event source. Dropping it stops it.
enum Source {
    Probes(Collector),
    Replay(Replay),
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
            let recording = Recording::open(path)?;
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
            let snapshot = tokio::task::spawn_blocking(|| procfs::scan(&BootClock::new()))
                .await
                .context("scanning /proc failed")?;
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

    let live = Arc::new(LiveState::new(table, users, info));
    let pipeline = tokio::spawn(pipeline::run(Arc::clone(&live), inputs_rx, options));

    let (shutdown_tx, shutdown_rx) = watch::channel(());
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(());
    });

    tracing::info!("Obsidian is running at http://localhost:{}", args.port);
    let served = obsidian_api::serve(listeners, live, shutdown_rx)
        .await
        .context("web server failed");

    // Stopping the source closes the input channel, which ends the pipeline.
    tokio::task::spawn_blocking(move || match source {
        Source::Probes(collector) => collector.stop(),
        Source::Replay(replay) => replay.stop(),
        Source::None => {}
    })
    .await?;
    pipeline.await?;
    served
}

fn start_replay(
    path: &std::path::Path,
    recording: Recording,
    speed: Speed,
    looping: bool,
    inputs: mpsc::Sender<Input>,
) -> Result<(Replay, SourceInfo)> {
    tracing::info!(
        "replaying {} ({} events over {:.0?}, speed {speed:?}{})",
        path.display(),
        recording.events.len(),
        recording.duration(),
        if looping { ", looping" } else { "" },
    );
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let replay = Replay::start(recording, speed, looping, move |item| {
        let input = match item {
            ReplayItem::Restart(snapshot) => Input::Reset(snapshot),
            ReplayItem::Event(event) => Input::Event(event),
        };
        // Waits if the pipeline is busy: a recording has no reason to drop events.
        inputs.blocking_send(input).is_ok()
    })?;
    let info = SourceInfo {
        mode: SourceMode::Replay,
        detail: name,
        probes: Vec::new(),
        dropped: None,
    };
    Ok((replay, info))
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
