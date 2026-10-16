#!/usr/bin/env bash
# Builds the Windows test bundle of the bounded path layer (D51): the cross-compiled test
# executables of cpfs-platform-adapters, run.cmd and a Vietnamese guide, zipped to
# target/windows-tests/cpfs-windows-tests.zip. The tests work only in fresh %TEMP% directories.
set -euo pipefail
cpfs_repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$cpfs_repo"
source tools/platform-env.sh
target=x86_64-pc-windows-gnu
out=target/windows-tests
stage="$out/cpfs-windows-tests"
rm -rf "$out"
mkdir -p "$stage"
# The Windows tests only: the library's unit tests and tests/guarded_fs_windows.rs.
cargo test --locked --no-run --target "$target" -p cpfs-platform-adapters --message-format=json \
  | python3 -I -c '
import json, sys
wanted = {"cpfs_platform_adapters", "guarded_fs_windows"}
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if m.get("reason") == "compiler-artifact" and m.get("executable") and m["target"]["name"] in wanted:
        print(m["target"]["name"], m["executable"])
' > "$out/exes.txt"
while read -r name exe; do
  cp "$exe" "$stage/$name.exe"
done < "$out/exes.txt"
test "$(wc -l < "$out/exes.txt")" -eq 2
sed 's/$/\r/' tools/windows-tests/run.cmd > "$stage/run.cmd"
sed 's/$/\r/' tools/windows-tests/HUONG-DAN.txt > "$stage/HUONG-DAN.txt"
(cd "$stage" && sha256sum ./*.exe run.cmd HUONG-DAN.txt | sed 's/$/\r/' > SHA256SUMS)
python3 -I - "$out" <<'PY'
import pathlib, sys, zipfile
out = pathlib.Path(sys.argv[1])
with zipfile.ZipFile(out / "cpfs-windows-tests.zip", "w", zipfile.ZIP_DEFLATED) as z:
    for f in sorted((out / "cpfs-windows-tests").iterdir()):
        z.write(f, f"cpfs-windows-tests/{f.name}")
PY
ls "$stage"
ls -l "$out/cpfs-windows-tests.zip"
sha256sum "$out/cpfs-windows-tests.zip"
