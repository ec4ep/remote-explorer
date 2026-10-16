#!/usr/bin/env bash
# selftest-constraints.sh: positive and negative controls for the checks of CONSTRAINTS.md (C15).
#
# Builds a throwaway 5-crate workspace shaped like SPEC.md §4, copies this repo's policy files
# into it, then for each control: changes the demo, runs one check, compares the exit code with
# the expected one, and resets. A positive control must be caught; a negative one must stay quiet.
# SPEC.md §6.1: every "must be zero" counter needs a control proving that it counts.
#
# Usage: tools/selftest-constraints.sh [workdir]     (default: a new temp dir)
# Needs: cargo, clippy, rustfmt, cargo-deny, cargo-llvm-cov, tools/.venv (diff-cover), gitleaks,
# node, python3, and crates.io for one small dependency. It never touches this repo's files.
# The fake token it plants is generated at run time and must not appear in any log.
set -u
export PATH="$HOME/.cargo/bin:$PATH"
REPO=$(cd "$(dirname "$0")/.." && pwd)
missing_tools=()
for required_tool in git cargo cargo-deny cargo-llvm-cov rustfmt gitleaks node python3; do
  if ! command -v "$required_tool" >/dev/null 2>&1; then missing_tools+=("$required_tool"); fi
done
if [ ! -x "$REPO/tools/.venv/bin/diff-cover" ]; then missing_tools+=("tools/.venv/bin/diff-cover"); fi
if [ ${#missing_tools[@]} -gt 0 ]; then
  printf 'selftest: prerequisites unavailable: %s\n' "${missing_tools[*]}" >&2
  exit 2
fi
WORK=${1:-}
own_work=false
if [ -z "$WORK" ]; then WORK=$(mktemp -d) || exit 2; own_work=true; fi
D=$WORK/cdemo
OUT=$WORK/controls
rm -rf "$D" "$OUT" && mkdir -p "$OUT" || exit 2

# --- demo workspace ---------------------------------------------------------------------------
mkdir -p "$D"/crates/{core-types,path-model,channel,sync-engine,sim-harness}/src \
  "$D"/crates/path-model/tests "$D"/crates/sim-harness/tests "$D"/tools || exit 2
cd "$D" || exit 2
cp "$REPO/deny.toml" "$REPO/.constraintsignore" "$REPO/CONSTRAINTS.md" .
cp "$REPO/crates/clippy.toml" crates/
cp "$REPO/tools/floor-guard.mjs" "$REPO/tools/check.sh" tools/
ln -s "$REPO/tools/.venv" tools/.venv
printf 'target/\ntools/.venv\n' > .gitignore

# The [workspace.lints] block is CONSTRAINTS.md §3.2, read from the file so the two cannot drift.
lints=$(awk '/^```toml$/{f=1; next} /^```$/{if (f) exit} f' CONSTRAINTS.md)
cat > Cargo.toml <<EOF
[workspace]
members = ["crates/*"]
resolver = "3"

[workspace.package]
version = "0.1.0"
edition = "2024"
publish = false

[workspace.dependencies]
cpfs-core-types = { path = "crates/core-types" }
cpfs-path-model = { path = "crates/path-model" }
cpfs-channel = { path = "crates/channel" }
cpfs-sync-engine = { path = "crates/sync-engine" }
cpfs-sim-harness = { path = "crates/sim-harness" }
unicode-normalization = "0.1.24"

$lints
EOF

crate_toml() { # dir name deps...
  local dir=$1 name=$2; shift 2
  { printf '[package]\nname = "%s"\nversion.workspace = true\nedition.workspace = true\npublish.workspace = true\n\n[dependencies]\n' "$name"
    for d in "$@"; do printf '%s.workspace = true\n' "$d"; done
    printf '\n[lints]\nworkspace = true\n'; } > "crates/$dir/Cargo.toml"
}
crate_toml core-types cpfs-core-types
crate_toml path-model cpfs-path-model cpfs-core-types unicode-normalization
crate_toml channel cpfs-channel cpfs-core-types
crate_toml sync-engine cpfs-sync-engine cpfs-core-types cpfs-path-model
crate_toml sim-harness cpfs-sim-harness cpfs-core-types cpfs-path-model cpfs-sync-engine

cat > crates/core-types/src/lib.rs <<'EOF'
//! Shared types (demo of the CONSTRAINTS.md checks).
pub mod time;

/// A device identifier, parsed from untrusted input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceId(String);

impl DeviceId {
    /// Parses 1 to 64 ASCII alphanumerics or dashes.
    pub fn parse(raw: &str) -> Option<Self> {
        let ok = !raw.is_empty()
            && raw.len() <= 64
            && raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        ok.then(|| Self(raw.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_and_separators() {
        assert!(DeviceId::parse("").is_none());
        assert!(DeviceId::parse("a/b").is_none());
        assert_eq!(DeviceId::parse("ubuntu-1").unwrap().as_str(), "ubuntu-1");
    }

    #[test]
    fn accepts_dashes() {
        assert!(DeviceId::parse("a-b").is_some());
    }
}
EOF
cat > crates/core-types/src/time.rs <<'EOF'
//! The one reader of the system clock (R11).
use std::time::SystemTime;

pub trait Clock {
    fn now(&self) -> SystemTime;
}

#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    #[allow(clippy::disallowed_methods, reason = "SystemClock is the one reader of the system clock")]
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_is_after_2025() {
        let secs = SystemClock.now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
        assert!(secs > 1_735_689_600);
    }
}
EOF
cat > crates/path-model/src/lib.rs <<'EOF'
//! Name rules (demo of the CONSTRAINTS.md checks).
use cpfs_core_types::DeviceId;
use unicode_normalization::UnicodeNormalization;

/// Windows treats `CON`, `nul.txt` and `AUX .txt` as devices in every directory.
/// Source: https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file
pub fn is_windows_reserved(name: &str) -> bool {
    const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    let base = name.split('.').next().unwrap_or_default().trim_end_matches(' ');
    RESERVED.iter().any(|r| r.eq_ignore_ascii_case(base))
}

/// The conflict copy name for `name`, written by `device`, in NFC.
pub fn conflict_name(name: &str, device: &DeviceId) -> String {
    let nfc: String = name.nfc().collect();
    match nfc.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}.conflict-{}.{ext}", device.as_str()),
        _ => format!("{nfc}.conflict-{}", device.as_str()),
    }
}
EOF
cat > crates/path-model/tests/names.rs <<'EOF'
use cpfs_core_types::DeviceId;
use cpfs_path_model::{conflict_name, is_windows_reserved};

#[test]
fn reserved_names_in_any_case_and_with_extension() {
    for raw in ["CON", "nul.txt", "AUX .txt"] {
        assert!(is_windows_reserved(raw), "{raw}");
    }
    assert!(!is_windows_reserved("console.txt"));
}

#[test]
fn conflict_name_keeps_the_extension() {
    let dev = DeviceId::parse("windows").unwrap();
    assert_eq!(conflict_name("bao cao.docx", &dev), "bao cao.conflict-windows.docx");
    assert_eq!(conflict_name("Makefile", &dev), "Makefile.conflict-windows");
    assert_eq!(conflict_name(".bashrc", &dev), ".bashrc.conflict-windows");
}
EOF
# Integration-test helpers: allowed to unwrap because the file is #![cfg(test)] (CONSTRAINTS.md §3.1).
cat > crates/path-model/tests/common.rs <<'EOF'
#![cfg(test)]

pub fn dev(raw: &str) -> cpfs_core_types::DeviceId {
    cpfs_core_types::DeviceId::parse(raw).unwrap()
}

#[test]
fn helper_works() {
    assert_eq!(dev("x").as_str(), "x");
}
EOF
cat > crates/channel/src/lib.rs <<'EOF'
//! The one crate that talks to the network (demo).
use cpfs_core_types::DeviceId;

/// Name of the per-device folder on Drive.
pub fn folder_name(device: &DeviceId) -> String {
    format!("cpfs-{}", device.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_is_prefixed() {
        let dev = DeviceId::parse("android").unwrap();
        assert_eq!(folder_name(&dev), "cpfs-android");
    }

    #[test]
    #[should_panic(expected = "boom")]
    fn panics_are_fine_in_tests() {
        panic!("boom");
    }
}
EOF
cat > crates/sync-engine/src/lib.rs <<'EOF'
//! Pure decisions (demo of the CONSTRAINTS.md checks).
use cpfs_core_types::DeviceId;

/// D3 priority: Ubuntu > Windows > Android.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Android,
    Windows,
    Ubuntu,
}

/// The winner of two concurrent edits; equal priority falls back to the device id.
pub fn winner<'a>(a: (&'a DeviceId, Priority), b: (&'a DeviceId, Priority)) -> &'a DeviceId {
    match a.1.cmp(&b.1) {
        std::cmp::Ordering::Greater => a.0,
        std::cmp::Ordering::Less => b.0,
        std::cmp::Ordering::Equal if a.0.as_str() <= b.0.as_str() => a.0,
        std::cmp::Ordering::Equal => b.0,
    }
}

/// Name of the loser's conflict copy.
pub fn loser_copy(name: &str, loser: &DeviceId) -> String {
    cpfs_path_model::conflict_name(name, loser)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ubuntu_beats_windows_and_ties_use_the_id() {
        let (u, w) = (DeviceId::parse("u").unwrap(), DeviceId::parse("w").unwrap());
        assert_eq!(winner((&w, Priority::Windows), (&u, Priority::Ubuntu)), &u);
        assert_eq!(winner((&w, Priority::Windows), (&u, Priority::Windows)), &u);
        assert_eq!(winner((&u, Priority::Windows), (&w, Priority::Windows)), &u);
        assert_eq!(winner((&u, Priority::Ubuntu), (&w, Priority::Android)), &u);
        assert_eq!(loser_copy("a.txt", &w), "a.conflict-w.txt");
    }
}
EOF
cat > crates/sim-harness/src/lib.rs <<'EOF'
//! Test-only harness (demo): replays two concurrent edits.
use cpfs_core_types::DeviceId;
use cpfs_sync_engine::{Priority, loser_copy, winner};

/// Returns (winner id, conflict copy name) for two concurrent edits of `name`.
pub fn concurrent_edit(name: &str, a: (&DeviceId, Priority), b: (&DeviceId, Priority)) -> (String, String) {
    let w = winner(a, b);
    let loser = if w == a.0 { b.0 } else { a.0 };
    (w.as_str().to_owned(), loser_copy(name, loser))
}
EOF
cat > crates/sim-harness/tests/sim.rs <<'EOF'
use cpfs_core_types::DeviceId;
use cpfs_sim_harness::concurrent_edit;
use cpfs_sync_engine::Priority;

#[test]
fn ubuntu_and_windows_edit_together() {
    let (u, w) = (DeviceId::parse("ubuntu").unwrap(), DeviceId::parse("windows").unwrap());
    let (won, copy) = concurrent_edit("a.txt", (&u, Priority::Ubuntu), (&w, Priority::Windows));
    assert_eq!(won, "ubuntu");
    assert_eq!(copy, "a.conflict-windows.txt");
}
EOF
cargo fmt --all >/dev/null 2>&1
git init -q -b main . && git add -A \
  && git -c user.name=selftest -c user.email=selftest@example.invalid commit -qm "demo baseline" || exit 2

# --- controls -------------------------------------------------------------------------------------
reset() { git reset -q && git checkout -q -- . && git clean -fdq; }
results=()
failures=0
# control <id> <expected exit> <check> <description> <change, as a shell snippet>
control() {
  local id=$1 want=$2 check=$3 what=$4 change=$5 got
  reset
  bash -c "$change" > "$OUT/$id.change.log" 2>&1
  case $check in
    guard) node tools/floor-guard.mjs > "$OUT/$id.log" 2>&1; got=$? ;;
    guard-nobase) node tools/floor-guard.mjs --base does-not-exist > "$OUT/$id.log" 2>&1; got=$? ;;
    clippy) cargo clippy --workspace --all-targets --all-features -- -D warnings > "$OUT/$id.log" 2>&1; got=$? ;;
    deny) cargo deny --all-features check -A unused-wrapper > "$OUT/$id.log" 2>&1; got=$? ;;
    arch) tools/check.sh task > "$OUT/$id.log" 2>&1; if grep -q 'FAILED.*C9' "$OUT/$id.log"; then got=1; else got=0; fi ;;
    cover) cargo llvm-cov --workspace --all-features --lcov --output-path target/lcov.info > "$OUT/$id.cov.log" 2>&1 \
             && tools/.venv/bin/diff-cover target/lcov.info --compare-branch="$(git rev-parse HEAD)" \
                  --include-untracked --fail-under=80 > "$OUT/$id.log" 2>&1; got=$? ;;
    secrets) tools/check.sh fast > "$OUT/$id.log" 2>&1; if grep -q 'FAILED.*C10' "$OUT/$id.log"; then got=1; else got=0; fi ;;
    stage) tools/check.sh task > "$OUT/$id.log" 2>&1; got=$? ;;
  esac
  local verdict=PASS
  if [ "$got" != "$want" ]; then verdict=FAIL; failures=$((failures + 1)); fi
  results+=("$(printf '%-4s %-4s want=%-3s got=%-3s %s' "$id" "$verdict" "$want" "$got" "$what")")
}

TOKEN=$(python3 -c 'import secrets, string; a = string.ascii_letters + string.digits; print("ghp_" + "".join(secrets.choice(a) for _ in range(36)))')
export TOKEN
# A token with no digit at all: the guard masked only runs mixing letters and digits until
# 2026-10-16 (about 0.2% of random tokens leaked into G30's log).
TOKEN_ALPHA=$(python3 -c 'import secrets, string; print("ghp_" + "".join(secrets.choice(string.ascii_letters) for _ in range(36)))')
export TOKEN_ALPHA

# Floor guard (C1).
control G0  0 guard "clean baseline" 'true'
control G1  1 guard "new #[allow(dead_code)]" 'sed -i "s|^pub fn winner|#[allow(dead_code)]\npub fn winner|" crates/sync-engine/src/lib.rs'
control G2  0 guard "expect with reason, a reviewed pattern (negative)" 'printf "\n#[allow(clippy::expect_used, reason = \"64 is non-zero\")]\npub fn n() -> std::num::NonZeroU32 { std::num::NonZeroU32::new(64).expect(\"non-zero\") }\n" >> crates/path-model/src/lib.rs'
control G3  1 guard "todo!() stub" 'printf "\npub fn later() -> u8 { todo!() }\n" >> crates/sync-engine/src/lib.rs'
control G4  1 guard "#[ignore] on a test" 'sed -i "0,/^#\[test\]/s//#[test]\n#[ignore]/" crates/path-model/tests/names.rs'
control G5  1 guard "test file deleted" 'git rm -q crates/path-model/tests/names.rs'
control G6  1 guard "assertion removed from a kept test" 'sed -i "/Makefile.conflict-windows/d" crates/path-model/tests/names.rs'
control G7  0 guard "assertion edited, same count (negative)" 'sed -i "s/\"bao cao.docx\"/\"bao cao 2.docx\"/; s/\"bao cao.conflict-windows.docx\"/\"bao cao 2.conflict-windows.docx\"/" crates/path-model/tests/names.rs'
control G8  1 guard "lint lowered deny -> warn" 'sed -i "s/^unwrap_used = \"deny\"/unwrap_used = \"warn\"/" Cargo.toml'
control G9  1 guard "wrappers widened" 'sed -i "s/{ name = \"cpfs-channel\", wrappers = \[\"cpfs-transfer\"/{ name = \"cpfs-channel\", wrappers = [\"cpfs-sync-engine\", \"cpfs-transfer\"/" deny.toml'
control G10 1 guard "disallowed method removed" 'sed -i "/std::fs::remove_file/d" crates/clippy.toml'
control G11 1 guard "licence added" 'sed -i "s/^  \"ISC\",/  \"ISC\",\n  \"GPL-3.0\",/" deny.toml'
control G12 1 guard "coverage threshold 80 -> 70" 'sed -i "s/≥ 80% số dòng Rust/≥ 70% số dòng Rust/" CONSTRAINTS.md'
control G13 0 guard "coverage threshold 80 -> 85 (negative)" 'sed -i "s/≥ 80% số dòng Rust/≥ 85% số dòng Rust/; s/--fail-under=80/--fail-under=85/" CONSTRAINTS.md'
control G14 1 guard "a new .constraintsignore entry does not exempt its own change" 'printf "crates/**\n" >> .constraintsignore; printf "\npub fn later() -> u8 { todo!() }\n" >> crates/sync-engine/src/lib.rs'
control G15 1 guard "crate drops [lints] workspace = true" 'sed -i "/^\[lints\]/,\$d" crates/channel/Cargo.toml'
control G16 1 guard "guard source edited" 'printf "// harmless?\n" >> tools/floor-guard.mjs'
control G17 1 guard "second clippy.toml" 'printf "allow-unwrap-in-tests = true\n" > crates/sync-engine/clippy.toml'
control G18 1 guard "gitleaks:allow line, value never printed" 'printf "\npub const T: &str = \"%s\"; // gitleaks:allow\n" "$TOKEN" >> crates/channel/src/lib.rs'
control G19 2 guard-nobase "no merge base: could not run" 'true'
control G20 1 guard "new exception row in CONSTRAINTS.md" 'sed -i "s/^|---|---|---|---|---|---|$/&\n| E1 | C6 | crates\/x\/** | demo | owner | 2026-12-31 |/" CONSTRAINTS.md'
control G21 1 guard "unsafe outside the two crates" 'printf "\npub fn raw(p: *const u8) -> u8 { unsafe { *p } }\n" >> crates/sync-engine/src/lib.rs'
control G22 1 guard "cfg(not(coverage)) hides code from coverage" 'printf "\n#[cfg(not(coverage))]\npub fn hidden() {}\n" >> crates/path-model/src/lib.rs'
control G23 1 guard "advisory ignored" 'sed -i "s/^ignore = \[\]/ignore = [\"RUSTSEC-2024-0001\"]/" deny.toml'
control G24 0 guard "new disallowed method, a tightening (negative)" 'sed -i "s|^  { path = \"std::env::var_os\".*|&\n  { path = \"std::process::exit\", reason = \"demo\" },|" crates/clippy.toml'
control G25 1 guard "rule removed from CONSTRAINTS.md" 'sed -i "/^| C10 |/d" CONSTRAINTS.md'
control G26 1 guard "fewer tests in a kept src file" 'sed -i "/^    #\[test\]$/{N;/accepts_dashes/{N;N;d}}" crates/core-types/src/lib.rs'
control G27 1 guard "hard-coded proptest case count" 'printf "\nfn _config() -> u32 { ProptestConfig::with_cases(10).cases }\n" >> crates/path-model/tests/names.rs'
control G28 1 guard "policy file deleted" 'git rm -q deny.toml'
control G29 1 guard "rustflags cap lints in .cargo/config.toml" 'mkdir -p .cargo && printf "[build]\nrustflags = [\"--cap-lints\", \"allow\"]\n" > .cargo/config.toml'
control G30 1 guard "token on a flagged line is masked in the report" 'printf "\npub const T: &str = \"%s\"; // TODO rotate\n" "$TOKEN" >> crates/channel/src/lib.rs'
control G33 1 guard "letters-only token on a flagged line is masked in the report" 'printf "\npub const T: &str = \"%s\"; // TODO rotate\n" "$TOKEN_ALPHA" >> crates/channel/src/lib.rs'
control G31 0 guard "crate renamed, a deep line reworded (negative; crashed before 2026-10-15)" 'git mv crates/channel crates/transport && sed -i "s|crates/channel|crates/transport|" Cargo.toml && sed -i "s/^name = \"cpfs-channel\"/name = \"cpfs-transport\"/; s/^workspace = true$/workspace = true # from the workspace/" crates/transport/Cargo.toml'
control G32 1 guard "renamed crate drops [lints] workspace = true" 'git mv crates/channel crates/transport && sed -i "s|crates/channel|crates/transport|" Cargo.toml && sed -i "/^\[lints\]/,\$d" crates/transport/Cargo.toml'

# Clippy (C3, C4): the hard rules of CLAUDE.md enforced by the compiler. Cargo exits 101.
control K0  0   clippy "clean baseline: SystemClock, test panics and test helpers allowed" 'true'
control K1  101 clippy "std::fs::remove_file in sync-engine" 'sed -i "s|^#\[cfg(test)\]$|pub fn wipe() -> std::io::Result<()> {\n    std::fs::remove_file(\"x\")\n}\n\n&|" crates/sync-engine/src/lib.rs'
control K2  101 clippy "std::env::var in sync-engine" 'sed -i "s|^#\[cfg(test)\]$|pub fn proxy() -> Option<String> {\n    std::env::var(\"HTTPS_PROXY\").ok()\n}\n\n&|" crates/sync-engine/src/lib.rs'
control K3  101 clippy "let _ = swallows an error" 'sed -i "s|^#\[cfg(test)\]$|pub fn quiet() {\n    let _ = \"7\".parse::<u8>();\n}\n\n&|" crates/sync-engine/src/lib.rs'
control K4  101 clippy "Instant::now in a pure crate" 'printf "\npub fn t() -> std::time::Instant {\n    std::time::Instant::now()\n}\n" >> crates/path-model/src/lib.rs'
control K5  101 clippy "unwrap in non-test code" 'printf "\npub fn first(s: &str) -> char {\n    s.chars().next().unwrap()\n}\n" >> crates/path-model/src/lib.rs'

# cargo deny (C7-C9). cargo-deny exits with a bit per failed check: bans = 2.
control Y0  0 deny "clean baseline" 'true'
control Y1  2 deny "sync-engine depends on channel (not in CAPABILITY-MAP)" 'sed -i "s/^cpfs-path-model.workspace = true$/&\ncpfs-channel.workspace = true/" crates/sync-engine/Cargo.toml'
control Y2  1 arch "sim-harness as a normal dependency" 'sed -i "s/^cpfs-core-types.workspace = true$/&\ncpfs-sim-harness.workspace = true/" crates/channel/Cargo.toml'
control Y3  0 arch "sim-harness as a dev-dependency (negative)" 'printf "\n[dev-dependencies]\ncpfs-sim-harness.workspace = true\n" >> crates/channel/Cargo.toml'

# A real license check must include a dependency reachable only through a dev edge.
export CPFS_SELFTEST_LINTS="$lints"
dev_license_fixture() {
  local policy_license=$1
  # Path dependencies inside a workspace otherwise become roots automatically,
  # which would make this a false dev-only control even with include-dev=false.
  sed -i '/^\[workspace\]$/a exclude = ["crates/policy-license"]' Cargo.toml
  mkdir -p crates/policy-license/src
  cat > crates/policy-license/Cargo.toml <<EOF
[package]
name = "cpfs-policy-license"
version = "0.1.0"
edition = "2024"
license = "$policy_license"
publish = true
[workspace]
$CPFS_SELFTEST_LINTS
[lints]
workspace = true
EOF
  printf 'pub const VALUE: u8 = 1;\n' > crates/policy-license/src/lib.rs
  printf '\n[dev-dependencies]\ncpfs-policy-license = { path = "../policy-license" }\n' >> crates/core-types/Cargo.toml
}
export -f dev_license_fixture
control Y4  4 deny "dev-only GPL license is rejected" 'dev_license_fixture GPL-3.0-only'
control Y5  0 deny "dev-only MIT license is accepted (negative)" 'dev_license_fixture MIT'

# Changed-line coverage (C5, C6).
control V1  1 cover "new untested function" 'printf "\n/// Untested on purpose.\npub fn shout(s: &str) -> String {\n    let mut out = s.to_uppercase();\n    out.push_str(\"!\");\n    out\n}\n" >> crates/path-model/src/lib.rs'
control V2  0 cover "same function with a test (negative)" 'printf "\n/// Tested.\npub fn shout(s: &str) -> String {\n    let mut out = s.to_uppercase();\n    out.push_str(\"!\");\n    out\n}\n\n#[cfg(test)]\nmod shout_tests {\n    #[test]\n    fn shouts() {\n        assert_eq!(super::shout(\"hi\"), \"HI!\");\n    }\n}\n" >> crates/path-model/src/lib.rs'

# Secrets (C10): untracked, unstaged, staged. Values must never be printed.
control S1  1 secrets "token in an untracked file" 'printf "token = \"%s\"\n" "$TOKEN" > notes.txt'
control S2  1 secrets "token in an unstaged change" 'printf "\npub const T: &str = \"%s\";\n" "$TOKEN" >> crates/channel/src/lib.rs'
control S3  1 secrets "token in a staged change" 'printf "\npub const T: &str = \"%s\";\n" "$TOKEN" >> crates/channel/src/lib.rs; git add -A'

# The task stage end to end on a clean, tested change.
control T1  0 stage "tools/check.sh task on a tested change (negative)" 'printf "\n/// True when Windows would strip the end of the name (ADR-006).\npub fn has_trailing_dot_or_space(name: &str) -> bool {\n    name.ends_with(%s) || name.ends_with(%s)\n}\n\n#[cfg(test)]\nmod trailing_tests {\n    #[test]\n    fn trailing() {\n        assert!(super::has_trailing_dot_or_space(\"a.\"));\n        assert!(!super::has_trailing_dot_or_space(\"a.txt\"));\n    }\n}\n" "'"'.'"'" "'"' '"'" >> crates/path-model/src/lib.rs'
reset

printf '%s\n' "${results[@]}"
leaks=$( (grep -rlF "$TOKEN" "$OUT"; grep -rlF "$TOKEN_ALPHA" "$OUT") | wc -l)
echo "logs containing the fake token: $leaks (must be 0)"
if [ "$failures" -ne 0 ] || [ "$leaks" -ne 0 ]; then
  echo "selftest: FAILED ($failures control(s), $leaks log(s) with the token). Logs: $OUT"
  exit 1
fi
echo "selftest: all ${#results[@]} controls behaved as expected"
# A temp dir this run created is removed on success (about 100 MB of build output); a given one is kept.
if $own_work; then cd / && rm -rf "$WORK"; else echo "logs: $OUT"; fi
