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

## Building

```sh
scripts/build.sh
sudo ./target/release/obsidian run --print-events
```

Then open http://localhost:7878.

Loading the eBPF probes needs root. Without it, Obsidian still serves the
web interface, but shows no live activity.

### Recording and replay

```sh
sudo ./target/release/obsidian run --record activity.jsonl   # save everything to a file
./target/release/obsidian run --replay activity.jsonl         # play it back, no root needed
./target/release/obsidian run --replay fixtures/demo.jsonl --loop --speed 2x
```

`fixtures/demo.jsonl` is a short made-up scenario: a web server's PHP worker
gets exploited and starts a reverse shell, while normal desktop activity goes on.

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
