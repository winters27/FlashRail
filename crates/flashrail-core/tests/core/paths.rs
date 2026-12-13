//! The data folder is Flashrail's own, and shipped files resolve beside an install or from the repository.

use std::path::{Path, PathBuf};

use flashrail_core::paths::{
    is_workspace, resource_root, workspace_root, Install, Paths, ResourceRoot, IDENTIFIER,
    RESOURCES,
};

/// The frozen v0.4.8 configuration, the reference for the identifier and the shipped set.
fn frozen_config() -> serde_json::Value {
    let text = std::fs::read_to_string(workspace_root().join("src-tauri/tauri.conf.json"))
        .expect("the frozen tauri.conf.json is readable");
    serde_json::from_str(&text).expect("it is JSON")
}

/// Flashrail's own identifier, so nothing of an installed v0.4.8 (its data folder, its
/// single-instance names) is ever read or taken.
#[test]
fn the_identifier_is_flashrails_not_v048s() {
    assert_eq!(IDENTIFIER, "app.winters.flashrail");
    assert_eq!(frozen_config()["identifier"].as_str(), Some("app.winters.sill"));
}

#[test]
fn the_real_data_folder_is_roaming_app_data_and_the_identifier() {
    use windows::Win32::UI::Shell::{FOLDERID_RoamingAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    let identity = flashrail_supervisor::identity();
    assert!(
        !identity.test_instance,
        "FLASHRAIL_TEST_INSTANCE is set, so this case cannot see the real data folder"
    );
    // SAFETY: a known folder id and no token; the string is freed below.
    let roaming = unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, None)
            .expect("the roaming folder");
        let path = PathBuf::from(raw.to_string().expect("a UTF-16 path"));
        windows::Win32::System::Com::CoTaskMemFree(Some(raw.0 as *const _));
        path
    };

    let paths = Paths::from_identity(&identity);
    assert_eq!(paths.data_dir(), roaming.join(IDENTIFIER));
}

#[test]
fn the_workspace_root_holds_the_workspace_manifest() {
    assert!(
        is_workspace(&workspace_root()),
        "{} has no [workspace] Cargo.toml",
        workspace_root().display()
    );
}

/// `bundle.resources` maps a source beside the frozen `src-tauri` to a name in the install.
fn frozen_resources() -> Vec<(String, String)> {
    let config = frozen_config();
    let map = config["bundle"]["resources"]
        .as_object()
        .expect("bundle.resources is a map");
    let mut out: Vec<(String, String)> = map
        .iter()
        .map(|(source, name)| {
            // Sources were relative to `src-tauri`; `resources/` moved to the
            // repository root with its contents, and `../` already was the root.
            let source = source.strip_prefix("../").unwrap_or(source);
            let source = source.strip_suffix('*').unwrap_or(source);
            (name.as_str().expect("a name").to_string(), source.to_string())
        })
        .collect();
    out.sort();
    out
}

#[test]
fn the_shipped_set_is_v048s() {
    let mut ours: Vec<(String, String)> = RESOURCES
        .iter()
        .map(|r| (r.name.to_string(), r.source.to_string()))
        .collect();
    ours.sort();
    assert_eq!(ours, frozen_resources());
}

#[test]
fn every_development_source_exists() {
    let root = workspace_root();
    let missing: Vec<&str> = RESOURCES
        .iter()
        .filter(|r| !root.join(r.source).exists())
        .map(|r| r.source)
        .collect();
    assert!(
        missing.is_empty(),
        "missing from {} (build the host and fetch Node first): {missing:?}",
        root.display()
    );
}

#[test]
fn an_installed_program_reads_beside_itself() {
    let exe = Path::new(r"C:\Users\someone\AppData\Local\Programs\FlashRail");
    let paths = Paths::new(PathBuf::from(r"C:\data"), Install::Shipped, exe, &workspace_root());
    assert_eq!(paths.resource("node/node.exe"), Some(exe.join("node/node.exe")));
    assert_eq!(
        paths.resource("resources/sounds/dictation_start.wav"),
        Some(exe.join("resources/sounds/dictation_start.wav"))
    );
    assert!(!paths.resources_stray());

    let dev_install = resource_root(Install::DevInstall, exe, &workspace_root());
    assert_eq!(dev_install, ResourceRoot::BesideExe(exe.to_path_buf()));
}

#[test]
fn a_development_build_reads_the_repository() {
    let root = workspace_root();
    let exe = root.join("target").join("debug");
    let paths = Paths::new(PathBuf::from(r"C:\data"), Install::Development, &exe, &root);
    assert_eq!(paths.resource("host/host.js"), Some(root.join("host/dist/host.js")));
    assert_eq!(
        paths.resource("resources/sounds/dictation_stop.wav"),
        Some(root.join("resources/sounds/").join("dictation_stop.wav"))
    );
    assert_eq!(paths.resource("not/a/resource"), None);
}

#[test]
fn a_development_build_copied_out_of_its_repository_reads_beside_itself_and_says_so() {
    let away = tempfile::tempdir().expect("a folder with no repository");
    let missing_workspace = away.path().join("no-repository-here");
    let paths = Paths::new(
        PathBuf::from(r"C:\data"),
        Install::Development,
        away.path(),
        &missing_workspace,
    );
    assert!(paths.resources_stray());
    assert_eq!(paths.resource("node/node.exe"), Some(away.path().join("node/node.exe")));
}
