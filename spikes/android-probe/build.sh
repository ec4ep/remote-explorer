#!/usr/bin/env bash
# Builds the probe APK on the 26.04 machine: Rust core (cargo-ndk), UniFFI Kotlin bindings, then Gradle.
set -euo pipefail
export https_proxy=http://proxy.hcm.fpt.vn:80 http_proxy=http://proxy.hcm.fpt.vn:80
export ANDROID_HOME=$HOME/Android/Sdk ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/28.2.13676358 PATH=$HOME/.cargo/bin:$PATH
here=$(cd "$(dirname "$0")" && pwd)
cd "$here/rust"
cargo ndk -t arm64-v8a -P 34 -o ../app/src/main/jniLibs build --release --lib
cargo run -q --release --bin uniffi-bindgen -- generate \
  --library target/aarch64-linux-android/release/libcpfs_probe_core.so --language kotlin --out-dir ../app/src/main/java
cd "$here"
"$HOME/cpfs-spike/android-toolchain/gradle-9.6.0/bin/gradle" --console=plain -q :app:assembleDebug
ls -l app/build/outputs/apk/debug/*.apk
