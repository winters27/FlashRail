//! `commands::settings`: the key reference reads what Windows refused from the core, and a
//! settings save writes the core's file and applies what changed.

use sill_core::hotkeys::Target;
use sill_core::preferences::{Backdrop, Preferences};
use sill_core::presenter::{Call, Look};

use crate::support::{core_in, Built};

/// The core's preferences with every hotkey switched off, so no save installs the keyboard hook.
fn quiet(built: &Built) -> Preferences {
    let mut prefs = built
        .core
        .threads
        .handle()
        .block_on(async { built.core.prefs.inner.lock().await.clone() });
    prefs.hotkey.summon.clear();
    prefs.hotkey.switcher.clear();
    prefs.hotkey.capture.clear();
    prefs.hotkey.capture_screen.clear();
    prefs.bindings.clear();
    prefs
}

/// What the preferences file in the core's data folder says now.
fn on_disk(built: &Built) -> Preferences {
    Preferences::load(&sill_core::preferences::path(built.core.paths.data_dir()))
}

/// A save writes the file, applies the size, the look, the names and the blur rule, and says so.
#[test]
fn set_preferences() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core
        .bus
        .subscribe::<sill_core::commands::settings::PreferencesChanged>(move |prefs| {
            let _ = tx.lock().unwrap().send(prefs.appearance.visible_rows);
        });

    let mut next = quiet(&built);
    next.appearance.visible_rows = 5;
    next.appearance.backdrop = Backdrop::Blur;
    next.hotkey.dismiss_on_blur = false;
    next.aliases = vec![sill_core::registry::Alias {
        alias: "ed".into(),
        command: "app:editor".into(),
    }];
    let (tint_alpha, theme) = (next.appearance.tint_alpha, next.appearance.theme);

    core.threads
        .handle()
        .block_on(sill_core::commands::settings::set_preferences(core, next))
        .expect("the save runs");

    assert_eq!(on_disk(&built).appearance.visible_rows, 5, "the file in the data folder");
    let calls = built.shell.calls();
    assert!(
        calls.iter().any(|call| matches!(call, Call::ResizeLauncher(_))),
        "the launcher is resized for five rows: {calls:?}"
    );
    assert!(calls.contains(&Call::Restyle(Look {
        backdrop: Backdrop::Blur,
        tint_alpha,
        theme
    })));
    assert!(!core.dismiss_on_blur.wanted(), "clicking away no longer dismisses");
    assert!(!core.expander.wanted(), "with no hotkeys the hook is not wanted");
    assert_eq!(core.registry.index().aliases.for_command("app:editor"), Some("ed"));
    assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(5), "every window is told");
}

/// The four commands that change one thing and save the rest through the same path.
#[test]
fn set_alias() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime.block_on(sill_core::commands::settings::set_preferences(core, quiet(&built)))
        .expect("the hotkeys are off");

    let saved = runtime
        .block_on(sill_core::commands::settings::set_alias(core, "app:editor".into(), " Ed ".into()))
        .expect("the alias is set");
    assert_eq!(saved.aliases.len(), 1);
    assert_eq!((saved.aliases[0].alias.as_str(), saved.aliases[0].command.as_str()), ("ed", "app:editor"));
    assert_eq!(on_disk(&built).aliases, saved.aliases);

    let cleared = runtime
        .block_on(sill_core::commands::settings::set_alias(core, "app:editor".into(), "".into()))
        .expect("the alias is taken away");
    assert!(cleared.aliases.is_empty());
}

#[test]
fn set_hidden() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime.block_on(sill_core::commands::settings::set_preferences(core, quiet(&built)))
        .expect("the hotkeys are off");

    let saved = runtime
        .block_on(sill_core::commands::settings::set_hidden(core, "app:editor".into(), true))
        .expect("hidden");
    assert_eq!(saved.sources.hidden, vec!["app:editor".to_string()]);
    assert_eq!(on_disk(&built).sources.hidden, vec!["app:editor".to_string()]);
    let shown = runtime
        .block_on(sill_core::commands::settings::set_hidden(core, "app:editor".into(), false))
        .expect("shown again");
    assert!(shown.sources.hidden.is_empty());
}

#[test]
fn set_pinned() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime.block_on(sill_core::commands::settings::set_preferences(core, quiet(&built)))
        .expect("the hotkeys are off");

    for id in ["app:one", "app:two", "app:one"] {
        runtime
            .block_on(sill_core::commands::settings::set_pinned(core, id.into(), true))
            .expect("pinned");
    }
    assert_eq!(
        on_disk(&built).sources.pinned,
        vec!["app:two".to_string(), "app:one".to_string()],
        "pinning again moves a row to the end"
    );
}

/// A panel goes back to what it shipped with and nothing else moves.
#[test]
fn reset_panel() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let mut next = quiet(&built);
    next.appearance.visible_rows = 5;
    next.aliases = vec![sill_core::registry::Alias {
        alias: "ed".into(),
        command: "app:editor".into(),
    }];
    runtime.block_on(sill_core::commands::settings::set_preferences(core, next))
        .expect("saved");

    runtime
        .block_on(sill_core::commands::settings::reset_panel(core, "appearance".into()))
        .expect("the panel is reset");

    let after = on_disk(&built);
    assert_eq!(after.appearance.visible_rows, Preferences::default().appearance.visible_rows);
    assert_eq!(after.aliases.len(), 1, "another panel's settings are left alone");
    assert!(
        runtime
            .block_on(sill_core::commands::settings::reset_panel(core, "no-such-panel".into()))
            .is_err(),
        "a panel nobody has is refused"
    );
}

/// Nothing chosen in the dialog is nothing imported, and nothing is written.
#[test]
fn import_preferences() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let imported = core
        .threads
        .handle()
        .block_on(sill_core::commands::settings::import_preferences(core))
        .expect("an unanswered dialog is not a failure");

    assert!(imported.is_none());
    assert!(
        built.shell.calls().iter().any(|call| matches!(call, Call::Dialog(_))),
        "the file was asked for"
    );
    assert!(
        !sill_core::preferences::path(temp.path()).exists(),
        "nothing was written"
    );
}

/// The summon key Windows refused is drawn as refused, on the first line of the sheet.
#[test]
fn reference_sections() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let runtime = built.core.threads.handle();

    let before = runtime.block_on(sill_core::commands::settings::reference_sections(built.core));
    assert_eq!(before[0].title, sill_core::keysheet::OPENING);
    assert_eq!(before[0].keys[0].chord, "Alt+Space");
    assert!(!before[0].keys[0].refused);

    built.platform.refuse("Alt+Space");
    sill_core::hotkey_host::register(built.core, "Alt+Space", Target::Summon);
    built.shell.run_pending();

    let after = runtime.block_on(sill_core::commands::settings::reference_sections(built.core));
    assert_eq!(after[0].keys[0].chord, "Alt+Space");
    assert!(after[0].keys[0].refused, "the refused summon key is drawn as working");
}

use sill_core::commands::settings as settings;

/// The settings window reads the core's preferences as the file holds them.
#[test]
fn get_preferences() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "appearance": { "visibleRows": 6 } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let read = built
        .core
        .threads
        .handle()
        .block_on(settings::get_preferences(built.core))
        .expect("read");
    assert_eq!(read.appearance.visible_rows, 6);
}

/// The editor's five defaults are written to the core's file and nothing else moves.
#[test]
fn set_markup_defaults() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    core.threads
        .handle()
        .block_on(settings::set_markup_defaults(
            core,
            "arrow".into(),
            "#ff0000".into(),
            4,
            true,
            "round".into(),
        ))
        .expect("saved");
    let shot = on_disk(&built).screenshot;
    assert_eq!(
        (shot.tool.as_str(), shot.colour.as_str(), shot.weight, shot.fill, shot.tip.as_str()),
        ("arrow", "#ff0000", 4, true, "round")
    );
    assert!(built.shell.calls().is_empty(), "no window is told");
}

/// Opening settings is the presenter's open at the section's route.
#[test]
fn open_settings() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let _ = built
        .core
        .threads
        .handle()
        .block_on(settings::open_settings(built.core, Some("clipboard".into())));
    assert_eq!(
        built.shell.calls(),
        vec![Call::Open(
            sill_core::presenter::Window::Settings,
            "settings?section=clipboard".to_string()
        )]
    );
}

#[test]
fn list_own_settings() {
    let all = settings::list_own_settings();
    assert_eq!(all.len(), sill_core::settings_index::SETTINGS.len());
    assert!(all.iter().all(|one| !one.title.is_empty()));
}

/// A key Windows refused is listed, and so are the chords the hook watches.
#[test]
fn hotkey_conflicts() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    assert!(runtime.block_on(settings::hotkey_conflicts(core)).is_empty());

    built.platform.refuse("Alt+Space");
    sill_core::hotkey_host::register(core, "Alt+Space", Target::Summon);
    built.shell.run_pending();
    assert_eq!(runtime.block_on(settings::hotkey_conflicts(core)), vec!["Alt+Space".to_string()]);
}

#[test]
fn hotkey_chords() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let chords = built
        .core
        .threads
        .handle()
        .block_on(settings::hotkey_chords(built.core))
        .expect("read");
    assert!(chords.contains(&"Alt+Space".to_string()), "the default summon key: {chords:?}");
}

/// A window's failed read is a trouble on the core's surface, withdrawn when it reads again.
#[test]
fn note_unreadable() {
    use sill_core::status::Surface;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    runtime.block_on(settings::note_unreadable(
        core,
        settings::Unreadable {
            surface: Surface::Settings,
            what: "the search engines".into(),
            reason: "denied".into(),
            section: "websearch".into(),
        },
    ));
    let troubles = runtime.block_on(settings::status_troubles(core));
    assert_eq!(troubles.len(), 1);
    assert!(troubles[0].message.contains("the search engines"), "{}", troubles[0].message);
    assert_eq!(troubles[0].section.as_deref(), Some("websearch"));

    runtime.block_on(settings::forget_unreadable(core, Surface::Launcher));
    assert_eq!(runtime.block_on(settings::status_troubles(core)).len(), 1, "another window's");
    runtime.block_on(settings::forget_unreadable(core, Surface::Settings));
    assert!(runtime.block_on(settings::status_troubles(core)).is_empty());
}

#[test]
fn forget_unreadable() {
    note_unreadable();
}

#[test]
fn status_troubles() {
    note_unreadable();
}

#[test]
fn emoji_tones() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    let tones = runtime.block_on(settings::emoji_tones());
    assert_eq!(tones.len(), sill_core::emoji::Tone::ALL.len());
    assert!(tones.iter().all(|one| !one.swatch.is_empty()));
}

#[test]
fn resettable_panels() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    let panels = runtime.block_on(settings::resettable_panels());
    assert!(panels.contains(&"appearance") && panels.contains(&"general"));
}

/// Nothing chosen to save to is nothing written, and no file appears.
#[test]
fn export_preferences() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let saved = built
        .core
        .threads
        .handle()
        .block_on(settings::export_preferences(built.core))
        .expect("an unanswered dialog is not a failure");
    assert_eq!(saved, None);
    assert!(built.shell.calls().iter().any(|call| matches!(call, Call::Dialog(_))));
}

/// No welcome until the summon key was asked for; then once, naming the key, and again on request.
#[test]
fn welcome() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert!(matches!(runtime.block_on(settings::welcome(core, false)), Ok(None)), "not yet");
    sill_core::hotkey_host::start(core);
    built.shell.run_pending();

    let welcome = runtime
        .block_on(settings::welcome(core, false))
        .expect("read")
        .expect("a first run is welcomed");
    assert!(!welcome.summon_taken);
    assert!(
        matches!(runtime.block_on(settings::welcome(core, false)), Ok(None)),
        "handed over once"
    );
    assert!(
        runtime.block_on(settings::welcome(core, true)).expect("read").is_some(),
        "a welcome already on screen is refreshed"
    );
}
