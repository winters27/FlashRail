//! Build script for `flashrail-native`: the Windows resources every executable of the crate carries,
//! the interface fonts, masked, and the app's delayed load of `DirectML.dll`.
//!
//! **Resources.** One resource script, written into `OUT_DIR` because its version numbers come
//! from the workspace version, holds the application manifest (`res/flashrail.manifest`, RT_MANIFEST
//! #1), the icon at 32512 (`res/icons/icon.ico`, the id the window class loads it by), the tray's
//! mark for a dark taskbar at 32513 and for a light one at 32514 (`res/icons/tray-*.ico`; all
//! three written by `scripts/make-brand.py`), and VERSIONINFO with the values `tauri-build` wrote for v0.4.8. `compile_for_everything`
//! links it into every target this package links, the app, the library's unit-test exe and each
//! integration-test exe, so a test runs with the manifest the shipped exe has. That is required:
//! the vendored `gpui-pre` embeds no manifest (hunk H1), and a GPUI exe without one fails at start
//! with 0xC0000139 because comctl32 version 6 is missing.
//!
//! **Fonts.** Each face is its official WOFF2 file, every byte XORed with `mask` into `OUT_DIR`,
//! so the executable never holds the raw file (why not brotli is in `src/fonts.rs`). A
//! release build, or any build with `FLASHRAIL_FONT=required`, stops when a face is missing; a
//! development build warns and draws with the system font.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// `tauri.conf.json`'s `bundle.copyright` at v0.4.8, which `tauri-build` wrote as
/// `LegalCopyright`. A constant because nothing outside `src-tauri` may read the frozen tree.
const COPYRIGHT: &str = "Copyright \u{a9} 2026 Brandon Winters";

fn main() {
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    println!("cargo:rerun-if-changed=build.rs");
    retired_variables();
    resources(&manifest_dir, &out_dir);
    fonts(&out_dir);
    delay_directml();
}

/// The two build variables the app was named by before it was renamed. Set, they would be read
/// by nothing: a build meant to need its fonts would draw without them, and one meant to need
/// the built index would run without it. So the build stops and names the variable to use.
fn retired_variables() {
    for (old, new) in [
        ("SILL_FONT", "FLASHRAIL_FONT"),
        ("SILL_BUILT_INDEX", "FLASHRAIL_BUILT_INDEX"),
    ] {
        println!("cargo:rerun-if-env-changed={old}");
        assert!(
            env::var_os(old).is_none(),
            "{old} is no longer read: set {new} instead"
        );
    }
}

/// The app loads `DirectML.dll` only when something first calls into it, never at its start.
///
/// The ONNX Runtime ort links statically is built with DirectML, so the app imports it though
/// Flashrail runs no model on DirectML. ort's `copy-dylibs` (a default feature transcribe-rs turns on)
/// puts a link named `DirectML.dll` beside every executable of a build, pointing into ort's
/// download cache under `%LOCALAPPDATA%`. The loader looks in the program's own folder before
/// System32, so a process that cannot follow that link (the cache was written inside a packaged
/// app's private view of `%LOCALAPPDATA%`, and the process is outside it) failed to start with
/// 0xC0000135 before any of Flashrail ran. Loaded on first use, the link is never read.
fn delay_directml() {
    // The package's one binary is the app.
    println!("cargo:rustc-link-arg-bins=/DELAYLOAD:DirectML.dll");
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
}

fn resources(manifest_dir: &Path, out_dir: &Path) {
    let manifest = manifest_dir.join("res").join("flashrail.manifest");
    let icon = manifest_dir.join("res").join("icons").join("icon.ico");
    let tray_dark = manifest_dir.join("res").join("icons").join("tray-dark.ico");
    let tray_light = manifest_dir.join("res").join("icons").join("tray-light.ico");
    for file in [&manifest, &icon, &tray_dark, &tray_light] {
        assert!(file.is_file(), "{} is missing", file.display());
        println!("cargo:rerun-if-changed={}", file.display());
    }

    let version = env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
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
         32513 ICON \"{tray_dark}\"\r\n\
         32514 ICON \"{tray_light}\"\r\n\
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
         \x20     VALUE \"FileDescription\", \"Flashrail\"\r\n\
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
        tray_dark = quoted(&tray_dark),
        tray_light = quoted(&tray_light),
    );
    let rc = out_dir.join("flashrail.rc");
    fs::write(&rc, script).expect("OUT_DIR is writable");
    embed_resource::compile_for_everything(&rc, embed_resource::NONE)
        .manifest_required()
        .expect("the resource script compiles (rc.exe from the Windows SDK)");
}

fn fonts(out_dir: &Path) {
    println!("cargo:rerun-if-env-changed=FLASHRAIL_WORKSPACE_ROOT");
    println!("cargo:rerun-if-env-changed=FLASHRAIL_FONT");
    let root = PathBuf::from(env::var("FLASHRAIL_WORKSPACE_ROOT").expect(
        "FLASHRAIL_WORKSPACE_ROOT is set by .cargo/config.toml; run cargo from inside the repository",
    ));
    let release = env::var("PROFILE").as_deref() == Ok("release");
    let required = release || env::var("FLASHRAIL_FONT").as_deref() == Ok("required");
    mask_font(
        &root.join("src/lib/theme/fonts/Satoshi-Variable.woff2"),
        &out_dir.join("satoshi.woff2.masked"),
        "Satoshi",
        "npm run fonts",
        required,
    );
    // Inter's Latin subset only, until the app maps `appearance.font`.
    mask_font(
        &root.join("node_modules/@fontsource-variable/inter/files/inter-latin-wght-normal.woff2"),
        &out_dir.join("inter.woff2.masked"),
        "Inter",
        "npm ci",
        required,
    );
}

/// `src/fonts.rs`'s `mask`, which undoes this; its tests fail if the two ever differ.
const fn mask(index: usize) -> u8 {
    ((index as u32).wrapping_mul(2_654_435_761) >> 24) as u8
}

fn mask_font(source: &Path, dest: &Path, name: &str, fetch: &str, required: bool) {
    println!("cargo:rerun-if-changed={}", source.display());
    match fs::read(source) {
        Ok(bytes) => {
            assert!(bytes.starts_with(b"wOF2"), "{} is not a WOFF2 file", source.display());
            let masked: Vec<u8> = bytes.iter().enumerate().map(|(i, b)| b ^ mask(i)).collect();
            fs::write(dest, masked).expect("OUT_DIR is writable");
        }
        Err(e) if !required => {
            println!(
                "cargo:warning={name} is missing at {} ({e}); this development build draws with the system font. `{fetch}` fetches it",
                source.display()
            );
            fs::write(dest, []).expect("OUT_DIR is writable");
        }
        Err(e) => panic!(
            "{name} is missing at {} ({e}). A release build, or one with FLASHRAIL_FONT=required, never ships without it: run `{fetch}`",
            source.display()
        ),
    }
}
