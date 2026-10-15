#!/usr/bin/env bash
# Installs the native Rust verification tools after explicit installation approval.
set -euo pipefail

case "${1:---plan}" in
  --plan|--help)
    printf '%s\n' \
      'Install Rust 1.99.0 with rustfmt, clippy and llvm-tools.' \
      'Install cargo-deny 0.20.2 and cargo-llvm-cov 0.9.1 in the user Cargo directory.' \
      'Preserve the migrated venv in /tmp, then create tools/.venv with diff-cover 10.6.0.' \
      'Use the configured proxy and leave shell startup files untouched.' \
      'Run with --install only after installation approval.'
    exit 0
    ;;
  --install) ;;
  *) printf 'usage: tools/bootstrap-dev.sh [--plan|--install]\n' >&2; exit 2 ;;
esac

cpfs_repo_root=$(git rev-parse --show-toplevel)
cd "$cpfs_repo_root"
cpfs_proxy=${HTTPS_PROXY:-${https_proxy:-}}
cpfs_cargo_dir=${CARGO_HOME:-"$HOME/.cargo"}
export PATH="$cpfs_cargo_dir/bin:$PATH"
if [ -n "$cpfs_proxy" ]; then
  export HTTPS_PROXY="$cpfs_proxy" https_proxy="$cpfs_proxy" CARGO_HTTP_PROXY="$cpfs_proxy"
fi

if ! command -v rustup >/dev/null 2>&1; then
  cpfs_install_tmp=$(mktemp -d /tmp/cpfs-rustup.XXXXXX)
  trap 'rm -f -- "$cpfs_install_tmp/rustup-init.sh"; rmdir -- "$cpfs_install_tmp"' EXIT
  cpfs_curl_args=(--proto '=https' --tlsv1.2 --fail --silent --show-error)
  if [ -n "$cpfs_proxy" ]; then cpfs_curl_args+=(--proxy "$cpfs_proxy"); fi
  curl "${cpfs_curl_args[@]}" https://sh.rustup.rs -o "$cpfs_install_tmp/rustup-init.sh"
  sh "$cpfs_install_tmp/rustup-init.sh" -y --no-modify-path --profile minimal --default-toolchain 1.99.0
fi

rustup toolchain install 1.99.0 --profile minimal --component rustfmt --component clippy --component llvm-tools
cargo +1.99.0 install --locked --root "$cpfs_cargo_dir" cargo-deny@0.20.2 cargo-llvm-cov@0.9.1

if [ -e tools/.venv ] || [ -L tools/.venv ]; then
  cpfs_venv_backup=$(mktemp -d /tmp/cpfs-migrated-venv.XXXXXX)
  mv -- tools/.venv "$cpfs_venv_backup/venv"
  printf 'Preserved migrated venv: %s\n' "$cpfs_venv_backup/venv"
fi
python3 -m venv tools/.venv
cpfs_pip_args=(--disable-pip-version-check)
if [ -n "$cpfs_proxy" ]; then cpfs_pip_args+=(--proxy "$cpfs_proxy"); fi
tools/.venv/bin/python -m pip install "${cpfs_pip_args[@]}" diff-cover==10.6.0

rustup run 1.99.0 rustc --version
cargo deny --version
cargo llvm-cov --version
tools/.venv/bin/diff-cover --version
printf 'Native verification tools installed.\n'
