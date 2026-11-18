//! Sets `SILL_BUILD_ID`, the build id both exes carry: the version and the time this crate
//! was built. The script runs again whenever a file of this crate changes, so two exes from two
//! different builds of the contract never carry the same id, and the app refuses a `Hello` from a
//! supervisor of another build (a half-copied folder).

use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    println!("cargo:rustc-env=SILL_BUILD_ID={version}+{nanos:x}");
}
