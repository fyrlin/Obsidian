// SPDX-License-Identifier: Apache-2.0

//! Installing Obsidian as a systemd service (ADR-0002, ADR-0013).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::control;

/// Where `install` puts the binary.
pub const BIN_PATH: &str = "/usr/local/bin/obsidian";
/// The unit file.
pub const UNIT_PATH: &str = "/etc/systemd/system/obsidian.service";
/// The service's name.
pub const UNIT: &str = "obsidian.service";
/// Where the service keeps its data (systemd's `StateDirectory`).
pub const DATA_DIR: &str = "/var/lib/obsidian";

/// The systemd unit. Every line in `[Service]` after `ExecStart` takes away
/// something Obsidian doesn't need, so a bug in it can do as little as
/// possible.
pub fn unit_file(binary: &Path, port: u16) -> String {
    format!(
        "\
# Installed by `obsidian install`. Remove with `sudo obsidian uninstall`.
[Unit]
Description=Obsidian: see what your Linux machine is doing
Documentation=https://github.com/fyrlin/Obsidian

[Service]
ExecStart={binary} run --port {port} --data-dir {DATA_DIR} --control-socket {socket}
Restart=on-failure
RestartSec=2s

# A user that exists only while the service runs, owning only its data.
DynamicUser=yes
StateDirectory=obsidian
StateDirectoryMode=0700
RuntimeDirectory=obsidian
RuntimeDirectoryMode=0700
UMask=0077

# Exactly the two kernel permissions the probes need, and no way to gain more.
AmbientCapabilities=CAP_BPF CAP_PERFMON
CapabilityBoundingSet=CAP_BPF CAP_PERFMON
NoNewPrivileges=yes
# Older kernels (before 5.11) count eBPF memory against this limit.
LimitMEMLOCK=infinity

# A read-only system, no home directories, private /tmp and /dev.
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
DevicePolicy=closed
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectKernelTunables=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
MemoryDenyWriteExecute=yes

# Only the system calls and socket types it uses.
SystemCallArchitectures=native
SystemCallFilter=@system-service bpf perf_event_open
SystemCallErrorNumber=EPERM
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK

# Enforced by the kernel: no network traffic except to this machine.
IPAddressDeny=any
IPAddressAllow=localhost

[Install]
WantedBy=multi-user.target
",
        binary = binary.display(),
        socket = control::DEFAULT_SOCKET,
    )
}

fn require_root() -> anyhow::Result<()> {
    if !rustix::process::geteuid().is_root() {
        bail!("this needs root: run it with sudo");
    }
    Ok(())
}

fn systemctl(args: &[&str]) -> anyhow::Result<()> {
    let status = Command::new("systemctl")
        .args(args)
        .status()
        .context("couldn't run systemctl")?;
    if !status.success() {
        bail!("`systemctl {}` failed", args.join(" "));
    }
    Ok(())
}

/// Writes `contents` to `path` with `mode`, replacing it atomically (a
/// running service keeps using the old file until it restarts).
fn write_file(path: &Path, contents: &[u8], mode: u32) -> anyhow::Result<()> {
    let temporary = path.with_extension("new");
    fs::write(&temporary, contents)
        .with_context(|| format!("couldn't write {}", temporary.display()))?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(mode))?;
    fs::rename(&temporary, path).with_context(|| format!("couldn't replace {}", path.display()))?;
    Ok(())
}

/// `sudo obsidian install`
pub async fn install(port: u16) -> anyhow::Result<()> {
    require_root()?;
    if !Path::new("/run/systemd/system").exists() {
        bail!(
            "this system doesn't use systemd, which the service needs. You can still use `sudo obsidian run`."
        );
    }
    if !Path::new("/sys/kernel/btf/vmlinux").exists() {
        println!(
            "Warning: this kernel has no BTF type information, so the probes will probably fail to load."
        );
    }

    // 1. The binary, at a fixed place: rebuilding or moving the original never breaks the service.
    let current = std::env::current_exe().context("couldn't find this program")?;
    let target = PathBuf::from(BIN_PATH);
    if fs::canonicalize(&current).ok() != fs::canonicalize(&target).ok() {
        write_file(&target, &fs::read(&current)?, 0o755)?;
        println!("Copied the program to {BIN_PATH}");
    }

    // 2. The service.
    write_file(
        Path::new(UNIT_PATH),
        unit_file(&target, port).as_bytes(),
        0o644,
    )?;
    println!("Wrote {UNIT_PATH}");
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--quiet", UNIT])?;
    systemctl(&["restart", UNIT])?;
    println!("Started the service; it will also start at every boot.");

    // 3. The first login link.
    let socket = control::default_socket();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !socket.exists() {
        if Instant::now() > deadline {
            bail!("the service didn't start. See `journalctl -u obsidian` for why.");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let link = control::login(&socket).await?;
    println!(
        "\nObsidian is installed. Open this link to sign in (it works once, for 5 minutes):\n\n  {link}\n"
    );
    println!("For another browser later, run `sudo obsidian login`.");
    Ok(())
}

/// `sudo obsidian uninstall [--purge]`
pub fn uninstall(purge: bool) -> anyhow::Result<()> {
    require_root()?;
    if Path::new(UNIT_PATH).exists() {
        // Stopping may fail if it already stopped; that's fine.
        let _ = systemctl(&["disable", "--now", "--quiet", UNIT]);
        fs::remove_file(UNIT_PATH)?;
        systemctl(&["daemon-reload"])?;
        println!("Stopped and removed the service.");
    } else {
        println!("The service isn't installed.");
    }
    if Path::new(BIN_PATH).exists() {
        fs::remove_file(BIN_PATH)?;
        println!("Removed {BIN_PATH}");
    }
    if purge {
        // With DynamicUser, systemd keeps the data in /var/lib/private and links it.
        for dir in [DATA_DIR, "/var/lib/private/obsidian"] {
            let path = Path::new(dir);
            if path.is_symlink() {
                fs::remove_file(path)?;
            } else if path.exists() {
                fs::remove_dir_all(path)?;
                println!("Deleted all recorded data in {dir}");
            }
        }
    } else if Path::new(DATA_DIR).exists() {
        println!("Recorded data is kept in {DATA_DIR}. Add --purge to delete it.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_runs_the_installed_binary_with_two_capabilities() {
        let unit = unit_file(Path::new(BIN_PATH), 7878);
        assert!(unit.contains(
            "ExecStart=/usr/local/bin/obsidian run --port 7878 --data-dir /var/lib/obsidian --control-socket /run/obsidian/control.sock"
        ));
        assert!(unit.contains("\nCapabilityBoundingSet=CAP_BPF CAP_PERFMON\n"));
        assert!(unit.contains("\nDynamicUser=yes\n"));
        assert!(unit.contains("\nIPAddressDeny=any\n"));
        // Hiding other processes would blind the startup scan.
        assert!(!unit.contains("ProtectProc="));
    }

    /// Checks the unit with systemd's own tools, where they're available.
    #[test]
    fn systemd_accepts_the_unit_and_rates_it() {
        let Ok(output) = Command::new("systemd-analyze").arg("--version").output() else {
            eprintln!("systemd-analyze not found; skipping");
            return;
        };
        assert!(output.status.success());
        let dir = std::env::temp_dir().join(format!("obsidian-unit-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(UNIT);
        // Point at a binary that exists here, so `verify` can check it.
        fs::write(&path, unit_file(&std::env::current_exe().unwrap(), 7878)).unwrap();

        let verify = Command::new("systemd-analyze")
            .args(["verify", "--man=no"])
            .arg(&path)
            .output()
            .unwrap();
        let complaints = String::from_utf8_lossy(&verify.stderr);
        assert!(
            verify.status.success(),
            "systemd rejected the unit:\n{complaints}"
        );

        let security = Command::new("systemd-analyze")
            .args(["security", "--offline=yes", "--no-pager"])
            .arg(&path)
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&security.stdout);
        let score: f64 = report
            .lines()
            .find_map(|line| line.split("exposure level for").nth(1))
            .and_then(|rest| rest.split(':').nth(1))
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("no score in:\n{report}"));
        eprintln!("systemd-analyze security score: {score} (0 = most locked down, 10 = least)");
        assert!(
            score <= 2.0,
            "the service is less locked down than expected ({score}):\n{report}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
