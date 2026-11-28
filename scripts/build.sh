#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
#
# Builds the release binary with the web interface embedded in it.
# Result: target/release/obsidian (no Node.js needed to run it).

set -euo pipefail
cd "$(dirname "$0")/.."

echo "==> Building the web interface"
(cd web && npm ci && npm run build)

echo "==> Building obsidian (release)"
cargo build --release -p obsidian

echo "==> Done: target/release/obsidian"
