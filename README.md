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
- To build: Rust (stable), clang, Node.js 22+ with npm

## Building

```sh
scripts/build.sh
./target/release/obsidian run
```

Then open http://localhost:7878.

## Development

Run the backend and the frontend dev server side by side:

```sh
cargo run -p obsidian -- run        # backend on :7878
cd web && npm install && npm run dev  # frontend on :5173, with hot reload
```

Open http://localhost:5173.

Tests and checks:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cd web && npm run lint && npm run typecheck && npm test
```

## License

[Apache-2.0](LICENSE). The eBPF programs are licensed `Dual MIT/GPL`, as the
Linux kernel requires.
