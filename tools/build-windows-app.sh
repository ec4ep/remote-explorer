#!/usr/bin/env bash
# Builds the Windows app bundle (D53, SPEC-control-api CA4): cpfs.exe (the WinForms + WebView2
# shell), cpfs-agent.exe and cpfs-depot.exe, and a Vietnamese guide, zipped to
# target/windows-app/cpfs-windows-app.zip. The shell is published with the user-local .NET SDK.
set -euo pipefail
cpfs_repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$cpfs_repo"
source tools/platform-env.sh
target=x86_64-pc-windows-gnu
cargo build --release --locked --target "$target" -p cpfs-agent-desktop -p cpfs-depot
dotnet_root=${DOTNET_ROOT:-$HOME/.dotnet}
out=target/windows-app
stage="$out/cpfs-app"
rm -rf "$out"
mkdir -p "$stage"
env DOTNET_ROOT="$dotnet_root" PATH="$dotnet_root:$PATH" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 \
  HTTPS_PROXY="${CPFS_DEV_PROXY:-http://proxy.hcm.fpt.vn:80}" bash -c '
    cd apps/windows-shell &&
    dotnet restore --locked-mode >/dev/null &&
    dotnet publish -c Release --no-restore -warnaserror -nologo -v q -o "$1"' _ "$cpfs_repo/$out/shell"
cp "$out/shell/cpfs.exe" "$stage/"
cp "target/$target/release/cpfs-agent.exe" "target/$target/release/cpfs-depot.exe" "$stage/"
sed 's/$/\r/' tools/windows-app/HUONG-DAN.txt > "$stage/HUONG-DAN.txt"
(cd "$stage" && sha256sum cpfs.exe cpfs-agent.exe cpfs-depot.exe HUONG-DAN.txt > SHA256SUMS)
python3 -I - "$out" <<'PY'
import pathlib, sys, zipfile
out = pathlib.Path(sys.argv[1])
with zipfile.ZipFile(out / "cpfs-windows-app.zip", "w", zipfile.ZIP_DEFLATED) as z:
    for f in sorted((out / "cpfs-app").iterdir()):
        z.write(f, f"cpfs-app/{f.name}")
PY
ls -l "$stage"
sha256sum "$out/cpfs-windows-app.zip"
