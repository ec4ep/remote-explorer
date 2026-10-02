//! Spike P1.2 (throwaway): the smallest Rust core that Kotlin calls through UniFFI 0.32 proc macros.
//! <https://mozilla.github.io/uniffi-rs/latest/proc_macro/index.html>
use sha2::{Digest, Sha256};

uniffi::setup_scaffolding!();

/// Identifies the native library, proving the JNA/UniFFI path works on the device.
#[uniffi::export]
pub fn core_info() -> String {
    format!("cpfs_probe_core {} on {}-{}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH)
}

/// Hashes a file from Rust, to check that native code sees shared storage like Kotlin does.
#[uniffi::export]
pub fn sha256_file(path: String) -> String {
    match std::fs::read(&path) {
        Ok(bytes) => Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect(),
        Err(e) => format!("error: {e}"),
    }
}
