# Obsidian

A Linux runtime activity monitor. Obsidian uses eBPF to record process,
network and file activity at the kernel level, and shows it in a live web
interface served locally from a single binary.

> **Status:** early development. Not usable yet.

## Features

- Live process tree with full parent/child ancestry
- Network connections attributed to the process that made them
- Changes to sensitive files (`/etc`, `~/.ssh`, cron, systemd units)
- Searchable event history with a timeline
- Detection rules and alerts
- Runs as a sandboxed systemd service, not as root
- Fully offline: listens on localhost only, no outbound connections

## Requirements

- Linux 5.8 or newer with BTF (`/sys/kernel/btf/vmlinux` exists)
- To build: Rust (stable), clang, libelf and zlib headers, pkg-config,
  Node.js 22+ with npm

| Distribution | Build packages |
|---|---|
| Arch / CachyOS | `sudo pacman -S clang libelf zlib pkgconf nodejs npm` |
| Ubuntu / Debian | `sudo apt install clang libelf-dev zlib1g-dev pkg-config nodejs npm` |
| Fedora | `sudo dnf install clang elfutils-libelf-devel zlib-devel pkgconf nodejs npm` |

## Install

```sh
scripts/build.sh
sudo ./target/release/obsidian install
```

This installs Obsidian as a service that starts at boot, and prints a
one-time link that signs your browser in. Later:

```sh
sudo obsidian login       # a sign-in link for another browser
sudo obsidian status      # is it running, what is it seeing
sudo obsidian uninstall   # remove it (add --purge to delete recorded data)
```

The service runs as its own unprivileged user with only the two kernel
permissions eBPF needs (`CAP_BPF`, `CAP_PERFMON`), inside a systemd sandbox,
and accepts connections from this machine only. Signing in requires `sudo`,
and Settings lists every signed-in browser.

### Without installing

```sh
sudo ./target/release/obsidian run --print-events
```

This runs in the terminal and prints its own sign-in link. Without root it
still works, but shows no live activity.

History is saved to `/var/lib/obsidian/obsidian.db` (readable only by
Obsidian) and kept for 30 days or up to 1 GB, whichever comes first. Use
`--data-dir DIR` to keep it somewhere else. Command-line arguments that look
like passwords or tokens are replaced with `[REDACTED]` before anything is
shown or saved.

### Recording and replay

```sh
sudo ./target/release/obsidian run --record activity.jsonl   # save everything to a file
./target/release/obsidian run --replay activity.jsonl         # play it back, no root needed
./target/release/obsidian run --replay fixtures/demo.jsonl --loop --speed 2x
```

`fixtures/demo.jsonl` is a short made-up scenario: a web server's PHP worker
gets exploited and starts a reverse shell, while normal desktop activity goes on.

You can also open a replay file from the web interface (**Open replay file**
in the top bar). It plays next to live monitoring, which keeps running, until
you click **Back to live**. While replaying, a player bar can pause, change
speed, loop and jump to any point. The Events page can export any time range
as a replay file. Replays never touch the saved history.

Recordings contain command lines, which can include secrets. Check them before
sharing.

## Development

Run the backend and the frontend dev server side by side:

```sh
cargo run -p obsidian -- run --replay fixtures/demo.jsonl --loop   # backend on :7878, no root needed
cd web && npm install && npm run dev                                  # frontend on :5173, with hot reload
```

Open http://localhost:5173.

Tests and checks:

```sh
cargo test --workspace
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="sudo -E" \
    cargo test -p obsidian-collector --test probes -- --ignored   # probe tests, as root
cargo clippy --workspace --all-targets -- -D warnings
cd web && npm run lint && npm run typecheck && npm test
```

## License

[Apache-2.0](LICENSE). The eBPF programs are licensed `Dual MIT/GPL`, as the
Linux kernel requires.
