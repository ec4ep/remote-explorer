#!/usr/bin/env bash
# Builds the hand-run Ubuntu <-> Windows pilot bundle (test folder, fake files only): cpfs-agent.exe,
# cpfs-depot.exe, agent.conf and depot.conf templates and a Vietnamese guide, zipped to
# target/windows-pilot/cpfs-windows-pilot.zip.
set -euo pipefail
cpfs_repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$cpfs_repo"
source tools/platform-env.sh
target=x86_64-pc-windows-gnu
cargo build --release --locked --target "$target" -p cpfs-agent-desktop -p cpfs-depot
out=target/windows-pilot
stage="$out/cpfs-pilot"
rm -rf "$out"
mkdir -p "$stage"
cp "target/$target/release/cpfs-agent.exe" "target/$target/release/cpfs-depot.exe" "$stage/"
cat > "$stage/depot.conf" <<CONF
# depot cho lan chay thu dong bo (du lieu gia). Sua host va root.
host = replace-me.trycloudflare.com
port = 8787
data_dir = C:\\cpfs-pilot\\depot-data
root = replace-with-the-root-key
max_bytes = 5000000000
CONF
cp tools/windows-pilot/agent.conf tools/windows-pilot/HUONG-DAN.txt "$stage/"
sed -i 's/$/\r/' "$stage/depot.conf" "$stage/agent.conf" "$stage/HUONG-DAN.txt"
(cd "$stage" && sha256sum cpfs-agent.exe cpfs-depot.exe depot.conf agent.conf HUONG-DAN.txt > SHA256SUMS)
python3 -I - "$out" <<'PY'
import pathlib, sys, zipfile
out = pathlib.Path(sys.argv[1])
with zipfile.ZipFile(out / "cpfs-windows-pilot.zip", "w", zipfile.ZIP_DEFLATED) as z:
    for f in sorted((out / "cpfs-pilot").iterdir()):
        z.write(f, f"cpfs-pilot/{f.name}")
PY
ls -l "$out/cpfs-windows-pilot.zip"
sha256sum "$out/cpfs-windows-pilot.zip"
