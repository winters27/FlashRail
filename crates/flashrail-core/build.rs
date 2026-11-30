fn main() {
    public_suffixes();

    // Test binaries need the same common controls the app gets.
    //
    // The app's executable carries a manifest declaring version 6 of
    // `Microsoft.Windows.Common-Controls` (v0.4.8's through `tauri_build`,
    // flashrail-native's through its own build script). This crate builds no
    // app, and its test binaries get no manifest, so the loader binds them
    // to the version 5 comctl32 that ships in System32, which does not
    // export `TaskDialogIndirect`. Anything reaching
    // the dialog plugin then produces a test binary that cannot start at all:
    // STATUS_ENTRYPOINT_NOT_FOUND, before a single test runs, with no hint
    // about which import is missing.
    //
    // Two flags because they do different halves of the job.
    // `/MANIFESTDEPENDENCY` says what belongs in the manifest, and
    // `/MANIFEST:EMBED` is what puts it inside the binary rather than in a
    // loose `.manifest` file beside it, which the loader ignores for a
    // harness cargo runs from elsewhere.
    //
    // **Test targets only.** The catch-all `rustc-link-arg` was tried when
    // this was the app's crate and broke the app: it already embedded a
    // manifest of its own, and asking the linker to add a second produces
    // `LNK1123: failure during conversion to COFF`. That also constrains
    // where tests can live, which is why the action registry's tests are an
    // integration test rather than a unit test.
    //
    // `/MANIFESTINPUT` adds the app's DPI awareness. A process that declares none
    // is told scaled coordinates by `GetWindowRect` and `GetMonitorInfo` and
    // physical ones by `DwmGetWindowAttribute`, so on a display above 100% it
    // places windows wrongly where the app does not.
    #[cfg(windows)]
    {
        let dpi = std::path::Path::new(
            &std::env::var("CARGO_MANIFEST_DIR").expect("cargo names the crate's folder"),
        )
        .join("tests")
        .join("dpi.manifest");
        println!("cargo:rerun-if-changed={}", dpi.display());
        println!(
            "cargo:rustc-link-arg-tests=/MANIFESTINPUT:{}",
            dpi.display()
        );
        println!("cargo:rustc-link-arg-tests=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-tests=/MANIFESTDEPENDENCY:type='win32' \
             name='Microsoft.Windows.Common-Controls' version='6.0.0.0' \
             processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
}

/// The Public Suffix List's rules (`vendor/public_suffix_list.dat`) as a sorted table,
/// `$OUT_DIR/public_suffixes.rs`, which `launcher::elsewhere` searches: built once here, so the
/// app holds no list it reads at run time and no cache of one.
fn public_suffixes() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo names the crate's folder");
    let list = std::path::Path::new(&manifest).join("../../vendor/public_suffix_list.dat");
    println!("cargo:rerun-if-changed={}", list.display());
    println!("cargo:rerun-if-changed=build.rs");
    let text = std::fs::read_to_string(&list).expect("the vendored Public Suffix List");
    let mut rules: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .collect();
    rules.sort_unstable();
    rules.dedup();
    let mut out = String::from(
        "/// The Public Suffix List's rules, sorted.\npub static PUBLIC_SUFFIXES: &[&str] = &[\n",
    );
    for rule in rules {
        out.push_str(&format!("    {rule:?},\n"));
    }
    out.push_str("];\n");
    let into = std::path::Path::new(&std::env::var("OUT_DIR").expect("cargo names OUT_DIR"))
        .join("public_suffixes.rs");
    std::fs::write(into, out).expect("the table is written");
}
