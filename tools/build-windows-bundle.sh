#!/usr/bin/env bash
# Builds the hand-run Windows test bundle (D30, D41): windows-probe.exe, fs-oracle.exe, run.ps1,
# run.cmd and a Vietnamese README, zipped to target/windows-bundle/cpfs-windows-test.zip.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
source tools/platform-env.sh
target=x86_64-pc-windows-gnu
cargo build --release --locked --target "$target" --manifest-path tools/fs-oracle/Cargo.toml
cargo build --release --locked --target "$target" --manifest-path spikes/windows-probe/Cargo.toml
out=target/windows-bundle
stage="$out/cpfs-windows-test"
rm -rf "$out"
mkdir -p "$stage"
cp "tools/fs-oracle/target/$target/release/fs-oracle.exe" "spikes/windows-probe/target/$target/release/windows-probe.exe" "$stage/"
# Windows PowerShell 5.1 reads a script without BOM as ANSI: the BOM keeps the Vietnamese text.
{ printf '\xef\xbb\xbf'; sed 's/$/\r/' tools/windows-bundle/run.ps1; } > "$stage/run.ps1"
cp tools/windows-bundle/run.cmd "$stage/run.cmd"
{ printf '\xef\xbb\xbf'; sed 's/$/\r/' tools/windows-bundle/README.txt; } > "$stage/README.txt"
(cd "$stage" && sha256sum fs-oracle.exe windows-probe.exe run.ps1 run.cmd README.txt | sed 's/$/\r/' > SHA256SUMS.txt)
python3 -I - "$out" <<'PY'
import pathlib, sys, zipfile
out = pathlib.Path(sys.argv[1])
with zipfile.ZipFile(out / "cpfs-windows-test.zip", "w", zipfile.ZIP_DEFLATED) as z:
    for f in sorted((out / "cpfs-windows-test").iterdir()):
        z.write(f, f"cpfs-windows-test/{f.name}")
PY
ls -l "$out/cpfs-windows-test.zip"
# The zip's own hash goes to the owner through another channel (chat), so a swapped zip shows.
sha256sum "$out/cpfs-windows-test.zip"
