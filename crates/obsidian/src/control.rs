// SPDX-License-Identifier: Apache-2.0

//! The control socket: how `sudo obsidian login` and `obsidian status` talk to
//! the running service.
//!
//! One JSON request per connection, one JSON reply:
//!
//! ```text
//! → {"command":"login"}     ← {"link":"http://localhost:7878/login#code=…"}
//! → {"command":"status"}    ← {"status":{…}}
//! ```
//!
//! Only root may ask. The kernel tells us who's connecting (`SO_PEERCRED`),
//! so this can't be faked by the client.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use obsidian_api::{Auth, LiveState};
use obsidian_store::{HistoryStats, Store};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;

/// Where the service listens.
pub const DEFAULT_SOCKET: &str = "/run/obsidian/control.sock";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "lowercase")]
enum Request {
    Login,
    Status,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reply {
    Link(String),
    Status(Status),
    Error(String),
}

/// What `obsidian status` shows.
#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub port: u16,
    pub mode: String,
    pub probes_attached: usize,
    pub probes_failed: Vec<String>,
    pub running_processes: usize,
    pub events_seen: u64,
    pub history: Option<HistoryStats>,
}

/// What the control socket needs from the running service.
pub struct ControlContext {
    pub auth: Arc<Auth>,
    pub live: Arc<LiveState>,
    pub store: Option<Store>,
    pub port: u16,
    /// Which user may connect. Root, except in tests.
    pub allowed_uid: u32,
}

/// Listens on `path` until `shutdown` fires. Replaces a stale socket file
/// left by a crash.
pub async fn serve(
    path: &Path,
    context: ControlContext,
    mut shutdown: watch::Receiver<()>,
) -> anyhow::Result<()> {
    if path.exists() {
        std::fs::remove_file(path)
            .with_context(|| format!("couldn't remove the old {}", path.display()))?;
    }
    let listener = UnixListener::bind(path)
        .with_context(|| format!("couldn't listen on {}", path.display()))?;
    let context = Arc::new(context);
    tracing::info!("control socket at {}", path.display());
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let context = Arc::clone(&context);
                tokio::spawn(async move {
                    if let Err(err) = handle(stream, &context).await {
                        tracing::debug!("control connection failed: {err:#}");
                    }
                });
            }
            _ = shutdown.changed() => break,
        }
    }
    let _ = std::fs::remove_file(path);
    Ok(())
}

async fn handle(stream: UnixStream, context: &ControlContext) -> anyhow::Result<()> {
    let peer = rustix::net::sockopt::socket_peercred(&stream)?;
    let (read, mut write) = stream.into_split();
    let reply = if peer.uid.as_raw() != context.allowed_uid {
        tracing::warn!(
            "refused a control connection from uid {}",
            peer.uid.as_raw()
        );
        Reply::Error("only root may control Obsidian: use sudo".into())
    } else {
        let mut line = String::new();
        // Requests are tiny; don't let a client make us buffer a lot.
        BufReader::new(read.take(4096)).read_line(&mut line).await?;
        match serde_json::from_str::<Request>(&line) {
            Ok(Request::Login) => {
                tracing::info!(
                    "handing out a login link (asked by pid {})",
                    peer.pid.as_raw_nonzero()
                );
                Reply::Link(context.auth.login_link(context.port))
            }
            Ok(Request::Status) => Reply::Status(status(context).await),
            Err(_) => Reply::Error("unknown request".into()),
        }
    };
    let mut bytes = serde_json::to_vec(&reply)?;
    bytes.push(b'\n');
    write.write_all(&bytes).await?;
    Ok(())
}

async fn status(context: &ControlContext) -> Status {
    let source = context.live.source();
    let history = match &context.store {
        Some(store) => store.stats().await.ok(),
        None => None,
    };
    Status {
        version: env!("CARGO_PKG_VERSION").into(),
        port: context.port,
        mode: format!("{:?}", source.mode).to_lowercase(),
        probes_attached: source.probes.iter().filter(|p| p.error.is_none()).count(),
        probes_failed: source
            .probes
            .iter()
            .filter(|p| p.error.is_some())
            .map(|p| p.name.clone())
            .collect(),
        running_processes: context.live.live_count(),
        events_seen: context.live.event_count(),
        history,
    }
}

/// Sends one request to the service and returns its reply.
async fn ask(path: &Path, request: &Request) -> anyhow::Result<Reply> {
    let mut stream = match UnixStream::connect(path).await {
        Ok(stream) => stream,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => bail!(
            "Obsidian isn't running as a service ({} doesn't exist).\n\
             Install it with `sudo obsidian install`, or use `obsidian run`, which prints a login link itself.",
            path.display()
        ),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            bail!("permission denied: run this with sudo")
        }
        Err(err) => {
            return Err(err).with_context(|| format!("couldn't connect to {}", path.display()));
        }
    };
    let mut bytes = serde_json::to_vec(request)?;
    bytes.push(b'\n');
    stream.write_all(&bytes).await?;
    let mut line = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        BufReader::new(stream).read_line(&mut line),
    )
    .await
    .context("the service didn't answer")??;
    serde_json::from_str(&line).context("the service sent a reply this version doesn't understand")
}

/// `obsidian login`: asks the service for a login link.
pub async fn login(path: &Path) -> anyhow::Result<String> {
    match ask(path, &Request::Login).await? {
        Reply::Link(link) => Ok(link),
        Reply::Error(error) => bail!(error),
        Reply::Status(_) => bail!("unexpected reply"),
    }
}

/// `obsidian status`: asks the service how it's doing.
pub async fn status_of(path: &Path) -> anyhow::Result<Status> {
    match ask(path, &Request::Status).await? {
        Reply::Status(status) => Ok(status),
        Reply::Error(error) => bail!(error),
        Reply::Link(_) => bail!("unexpected reply"),
    }
}

/// The default socket path.
pub fn default_socket() -> PathBuf {
    PathBuf::from(DEFAULT_SOCKET)
}

#[cfg(test)]
mod tests {
    use obsidian_api::{SourceInfo, UserNames};
    use obsidian_core::ProcessTable;

    use super::*;

    fn context(allowed_uid: u32) -> ControlContext {
        ControlContext {
            auth: Arc::new(Auth::new(None)),
            live: Arc::new(LiveState::new(
                ProcessTable::default(),
                UserNames::default(),
                SourceInfo::unavailable("test"),
            )),
            store: None,
            port: 7878,
            allowed_uid,
        }
    }

    async fn with_server<T>(allowed_uid: u32, f: impl AsyncFnOnce(&Path) -> T) -> T {
        let dir = std::env::temp_dir().join(format!(
            "obsidian-control-{}-{allowed_uid}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("control.sock");
        let (tx, rx) = watch::channel(());
        let server = tokio::spawn({
            let path = path.clone();
            async move { serve(&path, context(allowed_uid), rx).await }
        });
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let result = f(&path).await;
        tx.send(()).unwrap();
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        result
    }

    #[tokio::test]
    async fn hands_out_links_to_the_allowed_user() {
        let me = rustix::process::getuid().as_raw();
        let (link, status) = with_server(me, async |path| {
            (login(path).await.unwrap(), status_of(path).await.unwrap())
        })
        .await;
        assert!(link.starts_with("http://localhost:7878/login#code="));
        assert_eq!(status.port, 7878);
        assert_eq!(status.mode, "unavailable");
    }

    #[tokio::test]
    async fn refuses_everyone_else() {
        // The kernel reports our real uid, which isn't the allowed one here.
        let someone_else = rustix::process::getuid().as_raw() + 1;
        let error = with_server(someone_else, async |path| login(path).await.unwrap_err()).await;
        assert!(error.to_string().contains("only root"), "{error}");
    }

    #[tokio::test]
    async fn explains_when_the_service_isnt_running() {
        let error = login(Path::new("/nonexistent/control.sock"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("isn't running as a service"));
    }
}
