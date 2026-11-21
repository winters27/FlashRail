//! Build script for `flashrail-supervisor`.
//!
//! **The build id.** Sets `FLASHRAIL_BUILD_ID`, the build id both exes carry: the version and the
//! time this crate was built. The script runs again whenever a file of this crate changes, so two
//! exes from two different builds of the contract never carry the same id, and the app refuses a
//! `Hello` from a supervisor of another build (a half-copied folder).
//!
//! **Resources.** `flashrail.exe` is the program people start and the one Task Manager names, so
//! it carries what the app carries: the application manifest
//! (`crates/flashrail-native/res/flashrail.manifest`, RT_MANIFEST #1), the icon at 32512
//! (`crates/flashrail-native/res/icons/icon.ico`) and VERSIONINFO with the values `tauri-build` wrote for
//! v0.4.8, but for its FileDescription: "Flashrail (background)", so Task Manager's Processes tab
//! shows it as part of Flashrail beside the app's "Flashrail" rather than as a second identical line. The
//! resource script is this crate's own copy of the one `flashrail-native`'s `build.rs` writes, naming
//! the same files and values; `scripts/verify-exe.mjs` holds both exes to the same manifest
//! bytes and to each one's VERSIONINFO values. `compile_for_everything` links it into every
//! target this package links (the supervisor, the fake app, the library's unit-test exe and
//! `lifecycle`) and into no crate that depends on the library.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// `tauri.conf.json`'s `bundle.copyright` at v0.4.8, the string `flashrail-native`'s `build.rs` writes.
const COPYRIGHT: &str = "Copyright \u{a9} 2026 Brandon Winters";

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
    println!("cargo:rustc-env=FLASHRAIL_BUILD_ID={version}+{nanos:x}");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let res = manifest_dir.join("..").join("flashrail-native").join("res");
    resources(&res, &out_dir, &version);
}

fn resources(res: &Path, out_dir: &Path, version: &str) {
    let manifest = res.join("flashrail.manifest");
    let icon = res.join("icons").join("icon.ico");
    for file in [&manifest, &icon] {
        assert!(file.is_file(), "{} is missing", file.display());
        println!("cargo:rerun-if-changed={}", file.display());
    }

    let part = |name: &str| -> u64 {
        env::var(name)
            .expect("cargo sets the version parts")
            .parse()
            .expect("a version part is a number")
    };
    // tauri-build's `to_winres_version` (tauri-build-2.6.3 src/lib.rs:723-727): major, minor and
    // patch, then the build metadata when it is a number that fits in 16 bits, else 0.
    let build = version
        .split_once('+')
        .and_then(|(_, b)| b.parse::<u16>().ok())
        .unwrap_or(0);
    let four = format!(
        "{},{},{},{}",
        part("CARGO_PKG_VERSION_MAJOR"),
        part("CARGO_PKG_VERSION_MINOR"),
        part("CARGO_PKG_VERSION_PATCH"),
        build
    );

    // rc.exe reads the script as UTF-8 because of the pragma (the copyright sign), and a path in a
    // resource-script string needs its backslashes doubled.
    let quoted = |p: &Path| p.display().to_string().replace('\\', "\\\\");
    let script = format!(
        "#pragma code_page(65001)\r\n\
         1 24 \"{manifest}\"\r\n\
         32512 ICON \"{icon}\"\r\n\
         1 VERSIONINFO\r\n\
         FILEVERSION {four}\r\n\
         PRODUCTVERSION {four}\r\n\
         FILEFLAGSMASK 0x3f\r\n\
         FILEFLAGS 0x0\r\n\
         FILEOS 0x40004\r\n\
         FILETYPE 0x1\r\n\
         FILESUBTYPE 0x0\r\n\
         BEGIN\r\n\
         \x20 BLOCK \"StringFileInfo\"\r\n\
         \x20 BEGIN\r\n\
         \x20   BLOCK \"040904b0\"\r\n\
         \x20   BEGIN\r\n\
         \x20     VALUE \"CompanyName\", \"winters\"\r\n\
         \x20     VALUE \"FileDescription\", \"Flashrail (background)\"\r\n\
         \x20     VALUE \"FileVersion\", \"{version}\"\r\n\
         \x20     VALUE \"LegalCopyright\", \"{COPYRIGHT}\"\r\n\
         \x20     VALUE \"ProductName\", \"Flashrail\"\r\n\
         \x20     VALUE \"ProductVersion\", \"{version}\"\r\n\
         \x20   END\r\n\
         \x20 END\r\n\
         \x20 BLOCK \"VarFileInfo\"\r\n\
         \x20 BEGIN\r\n\
         \x20   VALUE \"Translation\", 0x409, 1200\r\n\
         \x20 END\r\n\
         END\r\n",
        manifest = quoted(&manifest),
        icon = quoted(&icon),
    );
    let rc = out_dir.join("flashrail-supervisor.rc");
    fs::write(&rc, script).expect("OUT_DIR is writable");
    embed_resource::compile_for_everything(&rc, embed_resource::NONE)
        .manifest_required()
        .expect("the resource script compiles (rc.exe from the Windows SDK)");
}
