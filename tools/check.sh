#!/usr/bin/env bash
# check.sh: the checks of CONSTRAINTS.md, by stage. CONSTRAINTS.md is the source of truth. This
# script mirrors its table (§2, §4); where the two differ, the file wins.
#
#   tools/check.sh fast        after each edit (CONSTRAINTS.md §4: "khi edit")
#   tools/check.sh task        before a task is handed back or committed ("cuối task")
#   tools/check.sh checkpoint  at each checkpoint, and as CI until CI exists ("CI", Q4)
#
# Every check of the stage runs, then the script exits 1 if any failed. A check that cannot run
# here prints SKIP and its reason. A skip never covers a change that needs the check: a change
# under android/ on a machine without the Android SDK fails.
#
# Base of the diff: merge-base of $CHECK_BASE (default main) and HEAD, as in tools/floor-guard.mjs.
set -uo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
root=$(git rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2

stage=${1:-}
case "$stage" in fast|task|checkpoint) ;; *) echo "usage: tools/check.sh fast|task|checkpoint" >&2; exit 2 ;; esac
base=$(git merge-base "${CHECK_BASE:-main}" HEAD) || { echo "check.sh: no merge base against ${CHECK_BASE:-main}" >&2; exit 2; }
diff_cover="$root/tools/.venv/bin/diff-cover"
failed=()

step() { printf '\n== %s\n' "$1"; }
skip() { printf 'SKIP: %s\n' "$1"; }
run() { # run <label> <command...>: the label is what the summary reports
  local label=$1; shift
  if ! "$@"; then failed+=("$label"); fi
}
changed() { { git diff --name-only "$base" --; git ls-files --others --exclude-standard; } | sort -u; }
touches() { changed | grep -Eq "$1"; }

# C10 first: secrets in the change (unstaged, staged, untracked, commits since the base). When it
# finds one, nothing else runs: rustfmt, clippy and test output quote source lines, and would put
# the value into the log that gitleaks just redacted (found by tools/selftest-constraints.sh).
step "C10 secrets in the change (gitleaks, redacted)"
secrets_change() {
  gitleaks git --pre-commit --redact -v --no-color --no-banner --log-level warn . || return 1
  gitleaks git --pre-commit --staged --redact -v --no-color --no-banner --log-level warn . || return 1
  if [ "$base" != "$(git rev-parse HEAD)" ]; then
    gitleaks git --redact -v --no-color --no-banner --log-level warn --log-opts="$base..HEAD" . || return 1
  fi
  # Untracked files: copied into one private temp dir and scanned once (one gitleaks start costs
  # about 0.7 s). Findings show the temp path; the part after it is the path in the repo.
  local tmp rc
  tmp=$(mktemp -d) || return 1
  git ls-files -z --others --exclude-standard | xargs -0 -r cp --parents -t "$tmp" -- || { rm -rf "$tmp"; return 1; }
  gitleaks dir --redact -v --no-color --no-banner --log-level warn "$tmp"; rc=$?
  rm -rf "$tmp"
  return $rc
}
if ! secrets_change; then
  printf '\ncheck.sh %s: FAILED C10. Remove the secret first; the other checks quote source lines, so they did not run.\n' "$stage"
  exit 1
fi

step "C1 floor guard"
run C1 node tools/floor-guard.mjs

# Rust: C2 format, C3/C4 clippy (compiler-enforced hard rules come from crates/clippy.toml).
if [ -f Cargo.toml ]; then
  step "C2 rustfmt"
  run C2 cargo fmt --all --check
  if [ "$stage" = fast ] && ! touches '^(Cargo\.(toml|lock)|rust-toolchain\.toml|crates/clippy\.toml)$'; then
    pkgs=()
    for dir in $(changed | sed -n 's#^crates/\([^/]*\)/.*#\1#p' | sort -u); do
      [ -f "crates/$dir/Cargo.toml" ] && pkgs+=(-p "$(sed -n 's/^name *= *"\(.*\)"/\1/p' "crates/$dir/Cargo.toml" | head -n1)")
    done
    if [ ${#pkgs[@]} -gt 0 ]; then
      step "C3 clippy on changed crates: ${pkgs[*]}"
      run C3 cargo clippy "${pkgs[@]}" --all-targets --all-features -- -D warnings
    else
      skip "C3: no crate changed"
    fi
  else
    step "C3 clippy, whole workspace"
    run C3 cargo clippy --workspace --all-targets --all-features -- -D warnings
  fi
else
  skip "C2-C9, C13-C14: no Cargo workspace yet (it starts at S0)"
fi

# tools/fs-oracle sits outside the workspace (D41): format, lint and test it on its own manifest.
if [ -f tools/fs-oracle/Cargo.toml ] && { [ "$stage" = checkpoint ] || touches '^(tools/fs-oracle/|crates/path-model/)'; }; then
  step "C2-C5 tools/fs-oracle (outside the workspace)"
  oracle=(--manifest-path tools/fs-oracle/Cargo.toml)
  run C2 cargo fmt "${oracle[@]}" --check
  run C3 cargo clippy "${oracle[@]}" --locked --all-targets -- -D warnings
  [ "$stage" = fast ] || run C5 cargo test "${oracle[@]}" --locked
fi

if [ "$stage" != fast ] && [ -f Cargo.toml ]; then
  # C5 tests and C6 changed-line coverage: one test run, instrumented (no second run for the number).
  step "C5 tests with coverage (cargo llvm-cov)"
  run C5 cargo llvm-cov --workspace --all-features --lcov --output-path target/lcov.info
  step "C6 changed-line coverage >= 80% (diff-cover)"
  if [ -f target/lcov.info ]; then
    run C6 "$diff_cover" target/lcov.info --compare-branch="$base" --include-untracked --fail-under=80
  else
    failed+=(C6); echo "FAIL: no target/lcov.info"
  fi
  # C7 advisories, C8 licences and sources, C9 dependency direction (CAPABILITY-MAP §3).
  # -A unused-wrapper: deny.toml names every crate of CAPABILITY-MAP, and most do not exist yet.
  # That diagnostic is about the config, not about a dependency; every other one keeps its level.
  step "C7-C9 cargo deny"
  run C7-C9 cargo deny --all-features check -A unused-wrapper
  step "C9 sim-harness only as a dev-dependency; nothing depends on spikes/"
  arch() {
    cargo metadata --format-version 1 --no-deps | node -e '
      const m = JSON.parse(require("fs").readFileSync(0, "utf8"));
      const bad = [];
      for (const p of m.packages) for (const d of p.dependencies) {
        if (d.name === "cpfs-sim-harness" && d.kind !== "dev") bad.push(`${p.name} -> ${d.name} (${d.kind ?? "normal"})`);
        if (d.path && /(^|\/)spikes\//.test(d.path)) bad.push(`${p.name} -> ${d.path}`);
      }
      if (bad.length) { console.error("dependency outside CAPABILITY-MAP: " + bad.join(", ")); process.exit(1); }
      console.log("ok");'
  }
  run C9 arch
fi

# C11 Android lint, C12 Android unit tests: when the change touches android/, and at checkpoints.
if [ -d android ] && { [ "$stage" = checkpoint ] || { [ "$stage" = task ] && touches '^android/'; }; }; then
  step "C11-C12 Android lint and unit tests"
  if [ -n "${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}" ] || [ -f android/local.properties ]; then
    # The pinned JDK and SDK of tools/.platforms, where this machine has them.
    run C11-C12 bash -c '{ [ ! -f tools/platform-env.sh ] || source tools/platform-env.sh; } && cd android && ./gradlew --no-daemon testDebugUnitTest lint'
  else
    failed+=(C11-C12); echo "FAIL: android/ needs checking but this machine has no Android SDK: run it on the 26.04 machine"
  fi
elif [ "$stage" != fast ]; then
  skip "C11-C12: no android/ project yet, or the change does not touch it"
fi

# C17: the Windows shell (SPEC-control-api CA4): locked restore, no warning, no vulnerable package.
# The vulnerability list comes from nuget.org, through the official proxy on this machine.
if [ -d apps/windows-shell ] && { [ "$stage" = checkpoint ] || { [ "$stage" = task ] && touches '^apps/windows-shell/'; }; }; then
  step "C17 Windows shell (.NET build, NuGet vulnerabilities)"
  dotnet_root=${DOTNET_ROOT:-$HOME/.dotnet}
  if [ -x "$dotnet_root/dotnet" ]; then
    run C17 env DOTNET_ROOT="$dotnet_root" PATH="$dotnet_root:$PATH" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 \
      HTTPS_PROXY="${CPFS_DEV_PROXY:-http://proxy.hcm.fpt.vn:80}" bash -c '
        cd apps/windows-shell &&
        dotnet restore --locked-mode >/dev/null &&
        dotnet build -c Release --no-restore -warnaserror -nologo -v q &&
        out=$(dotnet list package --vulnerable --include-transitive) &&
        echo "$out" | tail -2 &&
        ! echo "$out" | grep -q "has the following vulnerable packages"'
  else
    failed+=(C17); echo "FAIL: apps/windows-shell needs checking but no .NET SDK in $dotnet_root"
  fi
fi

# C16: the local Web UI's script (SPEC-control-api CA5): node --test, no package to install.
if [ -d crates/agent-desktop/ui ] && { [ "$stage" != fast ] || touches '^crates/agent-desktop/ui/'; }; then
  step "C16 Web UI script tests (node --test)"
  if command -v node >/dev/null; then
    run C16 node --test crates/agent-desktop/ui/
  else
    skip "C16: node is not installed"
  fi
fi

if [ "$stage" = checkpoint ]; then
  step "C10 secrets, whole history"
  run C10 gitleaks git --redact -v --no-color --no-banner --log-level warn .
  if [ -f Cargo.toml ]; then
    step "C13 deep property tests"
    run C13 env PROPTEST_CASES=10000 cargo test --workspace --all-features --release
    step "C14 cross-platform builds"
    if [ -x tools/cross-windows.sh ]; then run C14 tools/cross-windows.sh check; else skip "C14 windows: tools/cross-windows.sh is written at S0"; fi
    if command -v cargo-ndk >/dev/null; then run C14 bash -c '{ [ ! -f tools/platform-env.sh ] || source tools/platform-env.sh; } && cargo ndk -t arm64-v8a check --workspace'; else skip "C14 android: cargo-ndk lives on the 26.04 machine"; fi
  fi
fi

# C15: the controls of the checks themselves, at checkpoints and whenever a policy file changed.
policy='^(CONSTRAINTS\.md|\.constraintsignore|deny\.toml|Cargo\.toml|rust-toolchain\.toml|crates/clippy\.toml|tools/(floor-guard\.mjs|check\.sh|selftest-constraints\.sh))$'
if [ "$stage" = checkpoint ] || { [ "$stage" = task ] && touches "$policy"; }; then
  step "C15 controls of the checks (tools/selftest-constraints.sh)"
  run C15 tools/selftest-constraints.sh
fi

printf '\n'
if [ ${#failed[@]} -gt 0 ]; then echo "check.sh $stage: FAILED ${failed[*]}"; exit 1; fi
echo "check.sh $stage: all checks passed"
