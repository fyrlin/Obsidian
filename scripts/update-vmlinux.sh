#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Updates the kernel type definitions (vmlinux.h) the eBPF programs are
# compiled against. They come from the libbpf project, which generates them
# from recent kernels. Thanks to CO-RE, the exact kernel version they were
# generated from doesn't need to match the kernel Obsidian later runs on.
#
# Usage: scripts/update-vmlinux.sh [commit]   (default: latest)

set -euo pipefail
cd "$(dirname "$0")/.."

repo=https://github.com/libbpf/vmlinux.h
commit=${1:-main}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

git clone --quiet --filter=blob:none "$repo" "$tmp"
git -C "$tmp" checkout --quiet "$commit"

for arch in x86_64; do
    mkdir -p "crates/obsidian-collector/src/bpf/vmlinux/$arch"
    cp -L "$tmp/include/$arch/vmlinux.h" "crates/obsidian-collector/src/bpf/vmlinux/$arch/vmlinux.h"
done
echo "Updated vmlinux.h from $repo at $(git -C "$tmp" rev-parse --short HEAD)"
