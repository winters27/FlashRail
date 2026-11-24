//! `actions::row`: the actions on an indexed row save through the core's settings path.

use flashrail_core::action::{ActionCtx, Outcome};
use flashrail_core::object::{Object, ObjectKind};

use crate::support::{core_in, Built};

fn editor() -> Object {
    Object {
        kind: ObjectKind::Application,
        id: "app:editor".into(),
        target: "C:\\Tools\\editor.exe".into(),
        title: "Editor".into(),
        mode: "app".into(),
        address: None,
        program: None,
    }
}

fn perform(built: &Built, id: &str, argument: Option<&str>) -> Result<Outcome, String> {
    let registry = flashrail_core::actions::builtins();
    let action = registry.get(id).expect("the action is shipped");
    built.core.threads.handle().block_on(registry.perform(
        &ActionCtx::answering(built.core, argument.map(str::to_string)),
        action.as_ref(),
        &editor(),
    ))
}

/// A core whose hotkeys are all off, so a save installs no keyboard hook in this binary.
fn quiet() -> (crate::support::DataDir, Built) {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let mut prefs = runtime.block_on(async { core.prefs.inner.lock().await.clone() });
    prefs.hotkey.summon.clear();
    prefs.hotkey.switcher.clear();
    prefs.hotkey.capture.clear();
    prefs.hotkey.capture_screen.clear();
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(core, prefs))
        .expect("the hotkeys are off");
    (temp, built)
}

fn on_disk(built: &Built) -> flashrail_core::preferences::Preferences {
    flashrail_core::preferences::Preferences::load(&flashrail_core::preferences::path(
        built.core.paths.data_dir(),
    ))
}

/// Naming a row, then clearing the name, each saved to the core's file; a second clear says there was none.
#[test]
fn run() {
    let (_temp, built) = quiet();

    assert_eq!(
        perform(&built, "flashrail.row.alias", Some("  ED ")).map(|done| done.message),
        Ok("Typing ed now finds Editor.".to_string())
    );
    assert_eq!(on_disk(&built).aliases.len(), 1);
    assert_eq!(built.core.registry.index().aliases.for_command("app:editor"), Some("ed"));

    assert_eq!(
        perform(&built, "flashrail.row.alias.clear", None).map(|done| done.message),
        Ok("Editor answers to its own name again.".to_string())
    );
    assert!(on_disk(&built).aliases.is_empty());
    assert_eq!(
        perform(&built, "flashrail.row.alias.clear", None).map(|done| done.message),
        Ok("Editor had no name.".to_string())
    );
}

/// A favourite is pinned to the top in the file, and pressed again it comes off.
#[test]
fn run_favourite() {
    let (_temp, built) = quiet();

    assert!(perform(&built, "flashrail.row.favourite", None).is_ok());
    assert_eq!(on_disk(&built).sources.pinned, vec!["app:editor".to_string()]);
    assert!(perform(&built, "flashrail.row.favourite", None).is_ok());
    assert!(on_disk(&built).sources.pinned.is_empty());
}

/// The preferences and shortcut rows open settings at their sections.
#[test]
fn run_opens_settings() {
    use flashrail_core::presenter::{Call, Window};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let registry = flashrail_core::actions::builtins();
    let action = registry.get("flashrail.row.shortcut").expect("the action is shipped");
    let _ = built.core.threads.handle().block_on(registry.perform(
        &ActionCtx::new(built.core),
        action.as_ref(),
        &editor(),
    ));

    assert!(built
        .shell
        .calls()
        .contains(&Call::Open(Window::Settings, "settings?section=shortcuts".to_string())));
}
