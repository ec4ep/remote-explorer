// Embed an application manifest with longPathAware=true, so the plain-path long path test (W3b) shows
// what the registry switch LongPathsEnabled does for a manifested process.
// https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation
use embed_manifest::manifest::Setting;
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(new_manifest("cpfs.windows-probe").long_path_aware(Setting::Enabled))
            .expect("unable to embed manifest file");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
