//! Per-platform implementations behind the core: the bounded path layer, trash, file
//! identity (CAPABILITY-MAP, SPEC-platform-adapters): Linux and Android, and Windows (D51).

#[cfg(any(target_os = "linux", target_os = "android", windows))]
pub mod guarded_fs;
#[cfg(windows)]
pub mod private_files;
