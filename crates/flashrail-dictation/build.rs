//! Build script for `flashrail-dictation`: Windows resources and delayed DirectML load.
//!
//! Embeds the same application manifest (`crates/flashrail-native/res/flashrail.manifest`),
//! icon at 32512, and VERSIONINFO (`FileDescription = "FlashRail Dictation"`) as the other
//! shipped executables, and marks `DirectML.dll` delay-loaded so the worker starts without
//! depending on a build-folder link beside the executable.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

const COPYRIGHT: &str = "Copyright \u{a9} 2026 Brandon Winters";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    let res = manifest_dir.join("..").join("flashrail-native").join("res");
    resources(&res, &out_dir, &version);
    delay_directml();
}

/// The worker loads `DirectML.dll` only when something first calls into it, never at its start.
///
/// The ONNX Runtime `ort` links statically is built with DirectML, so the worker imports it
/// though Flashrail runs no model on DirectML. `ort`'s `copy-dylibs` (a default feature
/// `transcribe-rs` turns on) puts a link named `DirectML.dll` beside every executable of a
/// build, pointing into `ort`'s download cache under `%LOCALAPPDATA%`. The loader looks in the
/// program's own folder before System32, so a process that cannot follow that link failed to
/// start with 0xC0000135 before any of the worker ran. Loaded on first use, the link is never
/// read.
fn delay_directml() {
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:DirectML.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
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
         \x20     VALUE \"FileDescription\", \"FlashRail Dictation\"\r\n\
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
    let rc = out_dir.join("flashrail-dictation.rc");
    fs::write(&rc, script).expect("OUT_DIR is writable");
    embed_resource::compile_for_everything(&rc, embed_resource::NONE)
        .manifest_required()
        .expect("the resource script compiles (rc.exe from the Windows SDK)");
}
