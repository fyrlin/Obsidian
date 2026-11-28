// SPDX-License-Identifier: Apache-2.0

//! The `obsidian` binary: command-line interface and wiring of all layers.

#![forbid(unsafe_code)]

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tokio::{net::TcpListener, sync::watch};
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
    Run {
        /// Port for the web interface. It is only ever reachable from this
        /// machine: Obsidian listens on loopback addresses only.
        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    match Cli::parse().command {
        Command::Run { port } => run(port).await,
    }
}

async fn run(port: u16) -> Result<()> {
    let listeners = bind_loopback(port).await?;
    tracing::info!("Obsidian is running at http://localhost:{port}");

    let (shutdown_tx, shutdown_rx) = watch::channel(());
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(());
    });

    obsidian_api::serve(listeners, shutdown_rx)
        .await
        .context("web server failed")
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
