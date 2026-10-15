//! Per-platform implementations behind the core: the bounded path layer, trash, file
//! identity (CAPABILITY-MAP, SPEC-platform-adapters). Linux and Android first; Windows
//! follows the W1-W3 probe.

#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod guarded_fs;
