#!/usr/bin/env bash
# Builds the hand-run H8 depot bundle: cpfs-depot.exe, a depot.conf naming the H8 test root key
# (a public key; the private keys stay in ~/.local/state/cpfs-h8 on this machine), a Vietnamese
# guide and SHA256SUMS, zipped to target/depot-bundle/cpfs-depot-test.zip.
set -euo pipefail
cpfs_repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$cpfs_repo"
source tools/platform-env.sh
target=x86_64-pc-windows-gnu
cargo build --release --locked --target "$target" -p cpfs-depot
keys="$HOME/.local/state/cpfs-h8"
root_line=$(cargo run -q -p cpfs-depot --example h8_probe -- init "$keys" | head -1)
out=target/depot-bundle
stage="$out/cpfs-depot-test"
rm -rf "$out"
mkdir -p "$stage"
cp "target/$target/release/cpfs-depot.exe" "$stage/"
cp tools/depot-bundle/HUONG-DAN.txt "$stage/"
cat > "$stage/depot.conf" <<CONF
# H8 test depot: fake data only. Set host to the trycloudflare name (step 3 of HUONG-DAN.txt).
host = replace-me.trycloudflare.com
port = 8787
data_dir = C:\\cpfs-depot-test\\data
$root_line
max_bytes = 2000000000
CONF
# Windows tools read text without BOM as ANSI; these are ASCII, CRLF for Notepad.
sed -i 's/$/\r/' "$stage/depot.conf" "$stage/HUONG-DAN.txt"
(cd "$stage" && sha256sum cpfs-depot.exe depot.conf HUONG-DAN.txt > SHA256SUMS)
python3 -I - "$out" <<'PY'
import pathlib, sys, zipfile
out = pathlib.Path(sys.argv[1])
with zipfile.ZipFile(out / "cpfs-depot-test.zip", "w", zipfile.ZIP_DEFLATED) as z:
    for f in sorted((out / "cpfs-depot-test").iterdir()):
        z.write(f, f"cpfs-depot-test/{f.name}")
PY
ls -l "$out/cpfs-depot-test.zip"
sha256sum "$out/cpfs-depot-test.zip"
