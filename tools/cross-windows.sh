#!/usr/bin/env bash
set -euo pipefail
cpfs_repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$cpfs_repo"
source tools/platform-env.sh
case "${1:-check}" in
  check) cargo check --workspace --all-targets --all-features --target x86_64-pc-windows-gnu ;;
  build) cargo build --workspace --release --target x86_64-pc-windows-gnu ;;
  *) echo 'usage: tools/cross-windows.sh check|build' >&2; exit 2 ;;
esac
