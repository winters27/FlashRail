//! `commands::settings`: the key reference reads what Windows refused from the core, and a
//! settings save writes the core's file and applies what changed.

use flashrail_core::hotkeys::Target;
use flashrail_core::preferences::{Backdrop, Preferences};
use flashrail_core::presenter::{Call, Look};

use crate::support::{core_in, Built};

/// The core's preferences with everything the keyboard hook serves switched off, so no save
/// installs it.
fn quiet(built: &Built) -> Preferences {
    crate::support::quiet_prefs(built.core)
}

/// What the preferences file in the core's data folder says now.
fn on_disk(built: &Built) -> Preferences {
    Preferences::load(&flashrail_core::preferences::path(
        built.core.paths.data_dir(),
    ))
}

/// The open bindings' switches keep a way in (D293): turning the Windows key off with no chord
/// left sets Alt+Space and says so; turning Alt+Space off with nothing else sets the Windows key;
/// turning either on adds it, and turning one off beside the other takes only it.
#[test]
fn turning_the_windows_key_off_with_no_chord_sets_alt_space() {
    use flashrail_core::commands::settings::{flip_open, OpenBinding};

    let flipped = |open: &[&str], binding: OpenBinding| {
        let mut hotkey = flashrail_core::preferences::Hotkey {
            open: open.iter().map(|one| one.to_string()).collect(),
            ..Default::default()
        };
        let said = flip_open(&mut hotkey, binding);
        (hotkey.open, said)
    };

    let (open, said) = flipped(&["Win"], OpenBinding::WindowsKey);
    assert_eq!(open, ["Alt+Space"], "no way in was left");
    assert_eq!(
        said,
        "The Windows key opens Start again. Alt + Space opens Flashrail now."
    );

    let (open, said) = flipped(&["Win", "Ctrl+Alt+K"], OpenBinding::WindowsKey);
    assert_eq!(
        open,
        ["Ctrl+Alt+K"],
        "a chord of the person's own was replaced"
    );
    assert_eq!(said, "The Windows key opens Start again.");

    let (open, _) = flipped(&["Alt+Space"], OpenBinding::WindowsKey);
    assert_eq!(open, ["Win", "Alt+Space"]);

    let (open, said) = flipped(&["alt + space"], OpenBinding::AltSpace);
    assert_eq!(open, ["Win"], "no way in was left");
    assert_eq!(
        said,
        "Alt + Space no longer opens Flashrail. Tap the Windows key to open it."
    );

    let (open, _) = flipped(&["Win", "Alt+Space"], OpenBinding::AltSpace);
    assert_eq!(open, ["Win"]);

    let (open, said) = flipped(&["Win"], OpenBinding::AltSpace);
    assert_eq!(open, ["Win", "Alt+Space"]);
    assert_eq!(said, "Alt + Space opens Flashrail now.");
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
        .subscribe::<flashrail_core::commands::settings::PreferencesChanged>(move |prefs| {
            let _ = tx.lock().unwrap().send(prefs.appearance.visible_rows);
        });

    let mut next = quiet(&built);
    next.appearance.visible_rows = 5;
    next.appearance.backdrop = Backdrop::Blur;
    next.hotkey.dismiss_on_blur = false;
    next.hotkey.stay_open = false;
    next.aliases = vec![flashrail_core::registry::Alias {
        alias: "ed".into(),
        command: "app:editor".into(),
    }];
    let look = Look::of(&next.appearance);

    core.threads
        .handle()
        .block_on(flashrail_core::commands::settings::set_preferences(
            core, next,
        ))
        .expect("the save runs");

    assert_eq!(
        on_disk(&built).appearance.visible_rows,
        5,
        "the file in the data folder"
    );
    let calls = built.shell.calls();
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, Call::ResizeLauncher(_))),
        "the launcher is resized for five rows: {calls:?}"
    );
    assert_eq!(look.backdrop, Backdrop::Blur);
    assert!(calls.contains(&Call::Restyle(look)));
    assert!(
        !core.dismiss_on_blur.wanted(),
        "clicking away no longer dismisses"
    );
    assert!(
        !core.stay_open.wanted(),
        "a program taking the keyboard is no longer refused"
    );
    assert!(
        !core.expander.wanted(),
        "with no hotkeys the hook is not wanted"
    );
    assert_eq!(
        core.registry.index().aliases.for_command("app:editor"),
        Some("ed")
    );
    // The 20 s only turns a message that never comes into a failure.
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(20)),
        Ok(5),
        "every window is told"
    );
}

/// Two settings saves that change the index's folders race: the first one's folders resolve
/// slowly and arrive after the second save has applied its own. The index stays on the
/// second's, which is also what the file holds.
#[test]
fn a_slow_older_save_never_rebuilds_its_folders_last() {
    use std::sync::{mpsc, Mutex};
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let folder = |name: &str| {
        let folder = temp.path().join(name);
        std::fs::create_dir_all(&folder).expect("a folder");
        folder
    };
    let (first, second) = (folder("first"), folder("second"));

    let (entered, entering) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let (entered, released) = (Mutex::new(entered), Mutex::new(released));
    let held = first.clone();
    core.file_index
        .hold_resolved(Some(std::sync::Arc::new(move |scope| {
            if scope.roots == [held.clone()] {
                let _ = entered.lock().unwrap().send(());
                let _ = released
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(30));
            }
        })));

    let mut slow = quiet(&built);
    slow.files.index = true;
    slow.files.roots = vec![first.to_string_lossy().into_owned()];
    let mut fast = slow.clone();
    fast.files.roots = vec![second.to_string_lossy().into_owned()];

    let older = runtime.spawn(flashrail_core::commands::settings::set_preferences(
        core, slow,
    ));
    entering
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the first save's folders were never resolved");
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core, fast,
        ))
        .expect("the second save runs");
    release.send(()).expect("the first save is still held");
    runtime
        .block_on(older)
        .expect("the first save finished")
        .expect("the first save runs");

    assert_eq!(
        core.file_index.wanted_scope().roots,
        vec![second.clone()],
        "the first save's folders landed last"
    );
    assert_eq!(
        on_disk(&built).files.roots,
        vec![second.to_string_lossy().into_owned()]
    );
}

/// A settings file from a newer Flashrail: the start says, for the session, that nothing is
/// saved, every summon's status line says it, a save is refused, and the file is as it was.
#[test]
fn a_settings_file_from_a_newer_flashrail_is_never_saved_over() {
    let temp = crate::support::data_dir();
    let file = temp.path().join("preferences.json");
    let text = r#"{"version":4,"appearance":{"visibleRows":6},"store":{"githubToken":"dpapi:v1:a2VwdA=="}}"#;
    std::fs::write(&file, text).expect("the newer file");
    let built = core_in(temp.path());
    let core = built.core;
    assert!(core.start(), "the core starts");
    built.shell.run_pending();

    let said = core
        .status
        .all()
        .into_iter()
        .find(|trouble| trouble.id == flashrail_core::startup::SETTINGS_REFUSED)
        .expect("nothing said settings are not saved")
        .message;
    assert!(said.contains("newer Flashrail"), "{said}");
    for summon in 0..2 {
        assert_eq!(
            flashrail_core::status::summon_notice(core).as_deref(),
            Some(said.as_str()),
            "summon {summon}'s status line"
        );
    }

    let mut next = quiet(&built);
    next.appearance.visible_rows = 5;
    let refused =
        core.threads
            .handle()
            .block_on(flashrail_core::commands::settings::set_preferences(
                core, next,
            ));
    assert_eq!(refused, Err(said));
    let rows = core
        .threads
        .handle()
        .block_on(async { core.prefs.inner.lock().await.appearance.visible_rows });
    assert_ne!(rows, 5, "a refused save changed the session's settings");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(std::fs::read_to_string(&file).expect("still there"), text);
    assert!(
        !temp.path().join("preferences.json.broken").exists(),
        "it was put aside"
    );
}

/// The window mode and the compact bar's favorites each reach the launcher's size alone: a save
/// that switches to compact resizes it as compact, one that then shows the favorites resizes it
/// with them, and one that changes neither does not resize it.
#[test]
fn the_window_mode_resizes_the_launcher() {
    use flashrail_core::preferences::WindowMode;
    use flashrail_core::presenter::Compact;
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let save = |next: Preferences| {
        core.threads
            .handle()
            .block_on(flashrail_core::commands::settings::set_preferences(
                core, next,
            ))
            .expect("the save runs");
    };
    let sizes = |built: &Built| {
        built
            .shell
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::ResizeLauncher(size) => Some(size.compact),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut next = quiet(&built);
    save(next.clone());
    let before = sizes(&built).len();
    next.appearance.window_mode = WindowMode::Compact;
    save(next.clone());
    next.appearance.compact_favorites = true;
    save(next.clone());
    save(next.clone());
    assert_eq!(
        sizes(&built)[before..],
        [
            Some(Compact { favorites: false }),
            Some(Compact { favorites: true })
        ]
    );
}

/// The native launcher draws its palette, its glass and its face from the look: a theme with
/// the same tint, either strength or the face changing alone restyles; a save that changes
/// none of them does not.
#[test]
fn a_change_to_how_the_launcher_is_drawn_restyles_it() {
    use flashrail_core::preferences::{Effects, InterfaceFont, Theme};
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let save = |next: Preferences| {
        core.threads
            .handle()
            .block_on(flashrail_core::commands::settings::set_preferences(
                core, next,
            ))
            .expect("the save runs");
    };
    let restyled = |built: &Built| {
        built
            .shell
            .calls()
            .iter()
            .filter(|call| matches!(call, Call::Restyle(_)))
            .count()
    };
    let mut next = quiet(&built);
    save(next.clone());
    let before = restyled(&built);
    save(next.clone());
    assert_eq!(
        restyled(&built),
        before,
        "a save that changed nothing drawn restyled"
    );
    let changes: [fn(&mut Preferences); 5] = [
        // Frost and Graphite share the backdrop's tint.
        |p| p.appearance.theme = Theme::Graphite,
        |p| p.appearance.glass_strength = 0.5,
        |p| p.appearance.chroma_strength = 1.5,
        |p| p.appearance.font = InterfaceFont::Inter,
        |p| p.appearance.effects = Effects::Reduced,
    ];
    for (at, change) in changes.iter().enumerate() {
        change(&mut next);
        save(next.clone());
        assert_eq!(
            restyled(&built),
            before + at + 1,
            "change {at} did not restyle"
        );
    }
}

/// The four commands that change one thing and save the rest through the same path.
#[test]
fn set_alias() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core,
            quiet(&built),
        ))
        .expect("the hotkeys are off");

    let saved = runtime
        .block_on(flashrail_core::commands::settings::set_alias(
            core,
            "app:editor".into(),
            " Ed ".into(),
        ))
        .expect("the alias is set");
    assert_eq!(saved.aliases.len(), 1);
    assert_eq!(
        (
            saved.aliases[0].alias.as_str(),
            saved.aliases[0].command.as_str()
        ),
        ("ed", "app:editor")
    );
    assert_eq!(on_disk(&built).aliases, saved.aliases);

    let cleared = runtime
        .block_on(flashrail_core::commands::settings::set_alias(
            core,
            "app:editor".into(),
            "".into(),
        ))
        .expect("the alias is taken away");
    assert!(cleared.aliases.is_empty());
}

#[test]
fn set_hidden() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core,
            quiet(&built),
        ))
        .expect("the hotkeys are off");

    let saved = runtime
        .block_on(flashrail_core::commands::settings::set_hidden(
            core,
            "app:editor".into(),
            true,
        ))
        .expect("hidden");
    assert_eq!(saved.sources.hidden, vec!["app:editor".to_string()]);
    assert_eq!(
        on_disk(&built).sources.hidden,
        vec!["app:editor".to_string()]
    );
    let shown = runtime
        .block_on(flashrail_core::commands::settings::set_hidden(
            core,
            "app:editor".into(),
            false,
        ))
        .expect("shown again");
    assert!(shown.sources.hidden.is_empty());
}

#[test]
fn set_pinned() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core,
            quiet(&built),
        ))
        .expect("the hotkeys are off");

    for id in ["app:one", "app:two", "app:one"] {
        runtime
            .block_on(flashrail_core::commands::settings::set_pinned(
                core,
                id.into(),
                true,
            ))
            .expect("pinned");
    }
    assert_eq!(
        on_disk(&built).sources.pinned,
        vec!["app:two".to_string(), "app:one".to_string()],
        "pinning again moves a row to the end"
    );
}

/// An alias set alone reaches the alias index as the save applies, and taking it away takes it
/// out: typing it finds the row without a restart.
#[test]
fn an_alias_set_alone_reaches_the_alias_index() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core,
            quiet(&built),
        ))
        .expect("the hotkeys are off");

    runtime
        .block_on(flashrail_core::commands::settings::set_alias(
            core,
            "app:editor".into(),
            "Ed".into(),
        ))
        .expect("the alias is set");
    assert_eq!(
        core.registry.index().aliases.for_command("app:editor"),
        Some("ed"),
        "the alias was saved and is not in the index"
    );

    runtime
        .block_on(flashrail_core::commands::settings::set_alias(
            core,
            "app:editor".into(),
            "".into(),
        ))
        .expect("the alias is taken away");
    assert_eq!(
        core.registry.index().aliases.for_command("app:editor"),
        None,
        "the alias was taken away and is still in the index"
    );
}

/// A core whose settings file is from a newer Flashrail, so every save this session is refused.
fn refusing(temp: &std::path::Path) -> Built {
    std::fs::write(
        temp.join("preferences.json"),
        r#"{"version":4,"appearance":{"visibleRows":6}}"#,
    )
    .expect("the newer file");
    core_in(temp)
}

/// The settings the core holds now.
fn held(built: &Built) -> Preferences {
    built
        .core
        .threads
        .handle()
        .block_on(async { built.core.prefs.inner.lock().await.clone() })
}

/// Hiding an entry while the settings file is from a newer Flashrail is refused, and the
/// session's settings stay as they were: the entry is still shown.
#[test]
fn an_entry_hidden_while_saving_is_refused_stays_shown() {
    let temp = crate::support::data_dir();
    let built = refusing(temp.path());
    let core = built.core;
    let before = held(&built);

    let refused = core
        .threads
        .handle()
        .block_on(flashrail_core::commands::settings::set_hidden(
            core,
            "app:editor".into(),
            true,
        ));
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(
        held(&built).sources.hidden,
        before.sources.hidden,
        "a refused save hid the entry for the session"
    );
}

/// Pinning an entry while the settings file is from a newer Flashrail is refused, and the
/// session's settings stay as they were: nothing is pinned.
#[test]
fn an_entry_pinned_while_saving_is_refused_stays_unpinned() {
    let temp = crate::support::data_dir();
    let built = refusing(temp.path());
    let core = built.core;
    let before = held(&built);

    let refused = core
        .threads
        .handle()
        .block_on(flashrail_core::commands::settings::set_pinned(
            core,
            "app:editor".into(),
            true,
        ));
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(
        held(&built).sources.pinned,
        before.sources.pinned,
        "a refused save pinned the entry for the session"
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
    next.aliases = vec![flashrail_core::registry::Alias {
        alias: "ed".into(),
        command: "app:editor".into(),
    }];
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core, next,
        ))
        .expect("saved");

    runtime
        .block_on(flashrail_core::commands::settings::reset_panel(
            core,
            "appearance".into(),
        ))
        .expect("the panel is reset");

    let after = on_disk(&built);
    assert_eq!(
        after.appearance.visible_rows,
        Preferences::default().appearance.visible_rows
    );
    assert_eq!(
        after.aliases.len(),
        1,
        "another panel's settings are left alone"
    );
    assert!(
        runtime
            .block_on(flashrail_core::commands::settings::reset_panel(
                core,
                "no-such-panel".into()
            ))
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
        .block_on(flashrail_core::commands::settings::import_preferences(core))
        .expect("an unanswered dialog is not a failure");

    assert!(imported.is_none());
    assert!(
        built
            .shell
            .calls()
            .iter()
            .any(|call| matches!(call, Call::Dialog(_))),
        "the file was asked for"
    );
    assert!(
        !flashrail_core::preferences::path(temp.path()).exists(),
        "nothing was written"
    );
}

/// The summon key Windows refused is drawn as refused: on the first line of the sheet when it is
/// the only way to open Flashrail, on its own line under the Windows key when both are set.
#[test]
fn reference_sections() {
    use flashrail_core::keysheet::{KeySection, ANYWHERE, OPENING};

    let line = |sheet: &[KeySection], title: &str, chord: &str| {
        sheet
            .iter()
            .find(|section| section.title == title)
            .and_then(|section| section.keys.iter().find(|key| key.chord == chord))
            .cloned()
            .unwrap_or_else(|| panic!("no {chord} line under {title}"))
    };
    let refuse_alt_space = |built: &Built| {
        built.platform.refuse("Alt+Space");
        flashrail_core::hotkey_host::register(built.core, "Alt+Space", Target::Summon);
        built.shell.run_pending();
    };

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let runtime = built.core.threads.handle();
    let sheet = || runtime.block_on(settings::reference_sections(built.core));

    let before = sheet();
    assert_eq!(before[0].title, OPENING);
    assert_eq!(
        before[0].keys[0].chord, "Win",
        "a new install leads with the Windows key"
    );
    assert!(!line(&before, ANYWHERE, "Alt+Space").refused);
    refuse_alt_space(&built);
    let after = sheet();
    assert!(
        line(&after, ANYWHERE, "Alt+Space").refused,
        "the refused second summon key is drawn as working"
    );
    assert!(!after[0].keys[0].refused, "the Windows key still works");

    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "hotkey": { "open": ["Alt+Space"] } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let runtime = built.core.threads.handle();
    let sheet = || runtime.block_on(settings::reference_sections(built.core));

    let before = sheet();
    assert_eq!(before[0].keys[0].chord, "Alt+Space");
    assert!(!before[0].keys[0].refused);
    refuse_alt_space(&built);
    let after = sheet();
    assert_eq!(after[0].keys[0].chord, "Alt+Space");
    assert!(
        after[0].keys[0].refused,
        "the refused summon key is drawn as working"
    );
}

use flashrail_core::commands::settings;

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
        (
            shot.tool.as_str(),
            shot.colour.as_str(),
            shot.weight,
            shot.fill,
            shot.tip.as_str()
        ),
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
        .block_on(settings::open_settings(
            built.core,
            Some("clipboard".into()),
        ));
    assert_eq!(
        built.shell.calls(),
        vec![Call::Open(
            flashrail_core::presenter::Window::Settings,
            "settings?section=clipboard".to_string()
        )]
    );
}

#[test]
fn list_own_settings() {
    let all = settings::list_own_settings();
    assert_eq!(all.len(), flashrail_core::settings_index::SETTINGS.len());
    assert!(all.iter().all(|one| !one.title.is_empty()));
}

/// A key Windows refused is listed, and so are the chords the hook watches.
#[test]
fn hotkey_conflicts() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    assert!(runtime
        .block_on(settings::hotkey_conflicts(core))
        .is_empty());

    built.platform.refuse("Alt+Space");
    flashrail_core::hotkey_host::register(core, "Alt+Space", Target::Summon);
    built.shell.run_pending();
    assert_eq!(
        runtime.block_on(settings::hotkey_conflicts(core)),
        vec!["Alt+Space".to_string()]
    );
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
    assert!(
        chords.contains(&"Alt+Space".to_string()),
        "the default summon key: {chords:?}"
    );
}

/// A window's failed read is a trouble on the core's surface, withdrawn when it reads again.
#[test]
fn note_unreadable() {
    use flashrail_core::status::Surface;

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
    assert!(
        troubles[0].message.contains("the search engines"),
        "{}",
        troubles[0].message
    );
    assert_eq!(troubles[0].section.as_deref(), Some("websearch"));

    runtime.block_on(settings::forget_unreadable(core, Surface::Launcher));
    assert_eq!(
        runtime.block_on(settings::status_troubles(core)).len(),
        1,
        "another window's"
    );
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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let tones = runtime.block_on(settings::emoji_tones());
    assert_eq!(tones.len(), flashrail_core::emoji::Tone::ALL.len());
    assert!(tones.iter().all(|one| !one.swatch.is_empty()));
}

#[test]
fn resettable_panels() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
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
    assert!(built
        .shell
        .calls()
        .iter()
        .any(|call| matches!(call, Call::Dialog(_))));
}

/// No welcome until the summon key was asked for; then once, naming the key, and again on request.
#[test]
fn welcome() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert!(
        matches!(runtime.block_on(settings::welcome(core, false)), Ok(None)),
        "not yet"
    );
    flashrail_core::hotkey_host::start(core, &flashrail_core::preferences::Preferences::default());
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
        runtime
            .block_on(settings::welcome(core, true))
            .expect("read")
            .is_some(),
        "a welcome already on screen is refreshed"
    );
}

/// Saves `change` over the core's preferences with every hotkey off.
fn save(built: &Built, change: impl FnOnce(&mut Preferences)) {
    let mut prefs = quiet(built);
    change(&mut prefs);
    built
        .core
        .threads
        .handle()
        .block_on(flashrail_core::commands::settings::set_preferences(
            built.core, prefs,
        ))
        .expect("saved");
}

/// A launcher row as the index holds one.
fn row(id: &str, title: &str, mode: &str) -> flashrail_core::registry::CommandRecord {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "extension": "test",
        "extensionTitle": "Test",
        "command": id,
        "title": title,
        "mode": mode,
        "entrypoint": id,
    }))
    .expect("a command record")
}

/// The settings list shows the index alphabetically with each row's name and whether it is hidden.
#[test]
fn index_rows() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime.block_on(flashrail_core::adopt_commands(
        core,
        vec![
            row("test:ledger", "Quillwort Ledger", "app"),
            row("test:bramble", "Bramble", "folder"),
        ],
        None,
    ));
    save(&built, |prefs| {
        prefs.aliases = vec![flashrail_core::registry::Alias {
            alias: "ql".into(),
            command: "test:ledger".into(),
        }];
        prefs.sources.hidden = vec!["test:bramble".into()];
    });

    let page = runtime
        .block_on(settings::index_rows(
            core,
            String::new(),
            Some("all".into()),
        ))
        .expect("listed");
    let shown: Vec<(&str, Option<&str>, bool)> = page
        .rows
        .iter()
        .filter(|one| one.id.starts_with("test:"))
        .map(|one| (one.title.as_str(), one.alias.as_deref(), one.hidden))
        .collect();
    assert_eq!(
        shown,
        vec![
            ("Bramble", None, true),
            ("Quillwort Ledger", Some("ql"), false)
        ]
    );

    let apps = runtime
        .block_on(settings::index_rows(
            core,
            "QUILL".into(),
            Some("app".into()),
        ))
        .expect("listed");
    assert_eq!(
        (
            apps.total,
            apps.rows
                .iter()
                .map(|one| one.id.as_str())
                .collect::<Vec<_>>()
        ),
        (1, vec!["test:ledger"])
    );
}

/// The reference is the sections every key comes from.
#[test]
fn keyboard_reference() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    let sheet = runtime
        .block_on(settings::keyboard_reference(core))
        .expect("read");
    let sections = runtime.block_on(settings::reference_sections(core));
    assert!(!sheet.is_empty());
    assert_eq!(
        serde_json::to_value(&sheet).expect("serialised"),
        serde_json::to_value(&sections).expect("serialised")
    );
}

/// Enter belongs to opening the selected row; a chord nothing uses belongs to nothing.
#[test]
fn key_owners() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    let owners = runtime
        .block_on(settings::key_owners(core, "Enter".into()))
        .expect("read");
    assert!(owners.iter().any(|one| one.chord == "Enter"), "{owners:?}");
    assert_eq!(
        runtime
            .block_on(settings::key_owners(core, "Ctrl+Alt+Shift+F19".into()))
            .map(|owners| owners.len()),
        Ok(0)
    );
}

/// A chord the preferences bind runs its target, however it is spelled; any other runs nothing.
#[test]
fn press_hotkey() {
    let temp = crate::support::data_dir();
    // Written before the core reads it, so no save arms the keyboard hook.
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "hotkey": { "open": [], "switcher": "Ctrl+Alt+Shift+F21", "capture": "", "captureScreen": "" } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(settings::press_hotkey(core, "Ctrl+Alt+Shift+F20".into())),
        Ok(false)
    );
    assert_eq!(
        runtime.block_on(settings::press_hotkey(core, "not a key".into())),
        Ok(false)
    );
    assert_eq!(
        runtime.block_on(settings::press_hotkey(core, "Shift+Alt+Ctrl+F21".into())),
        Ok(true)
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !built
        .shell
        .calls()
        .contains(&Call::Summon(flashrail_core::presenter::Summon::Switcher))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the switcher was never asked for"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The profiles are this machine's terminals, each once, at most one of them the default.
#[test]
fn terminal_profiles() {
    // Reading the machine starts wsl.exe where the registry has no list.
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let profiles = core
        .threads
        .handle()
        .block_on(settings::terminal_profiles(core));
    assert!(
        profiles.iter().filter(|one| one.default).count() <= 1,
        "{profiles:?}"
    );
    let mut names: Vec<String> = profiles.iter().map(|one| one.name.to_lowercase()).collect();
    names.sort();
    names.dedup();
    assert_eq!(
        names.len(),
        profiles.len(),
        "a profile listed twice: {profiles:?}"
    );
}

/// The arrows always move; a preset adds its own chords.
#[test]
fn navigation_chords() {
    use flashrail_core::navigation::{Move, Preset};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    let plain = runtime
        .block_on(settings::navigation_chords(core))
        .expect("read");
    assert_eq!(
        (plain.get("Down"), plain.get("Ctrl+J")),
        (Some(&Move::Next), None)
    );
    save(&built, |prefs| prefs.navigation.preset = Preset::Vim);
    let vim = runtime
        .block_on(settings::navigation_chords(core))
        .expect("read");
    assert_eq!(
        (vim.get("Down"), vim.get("Ctrl+J")),
        (Some(&Move::Next), Some(&Move::Next))
    );
}

/// Each movement's chord, and an override replacing it.
#[test]
fn navigation_keys() {
    use flashrail_core::navigation::Move;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let next = |keys: Vec<settings::NavigationKey>| {
        keys.into_iter()
            .find(|one| one.id == Move::Next)
            .map(|one| (one.chord, one.overridden))
    };

    assert_eq!(
        next(
            runtime
                .block_on(settings::navigation_keys(core))
                .expect("read")
        ),
        Some(("Down".to_string(), false))
    );
    save(&built, |prefs| {
        prefs
            .navigation
            .overrides
            .insert(Move::Next, "Ctrl+Alt+N".into());
    });
    assert_eq!(
        next(
            runtime
                .block_on(settings::navigation_keys(core))
                .expect("read")
        ),
        Some(("Ctrl+Alt+N".to_string(), true))
    );
}

/// Every action once, with its chord; an action given a chord of its own says so.
#[test]
fn action_shortcuts() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let copy = |rows: Vec<settings::ActionShortcut>| {
        let mut ids: Vec<String> = rows.iter().map(|one| one.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), rows.len(), "an action listed twice");
        rows.into_iter()
            .find(|one| one.id == "flashrail.clipboard.copy")
            .map(|one| (one.title, one.chord, one.overridden))
    };

    let (title, _, overridden) = copy(
        runtime
            .block_on(settings::action_shortcuts(core))
            .expect("read"),
    )
    .expect("the copy action is listed");
    assert_eq!((title.as_str(), overridden), ("Copy", false));
    save(&built, |prefs| {
        prefs
            .action_keys
            .overrides
            .insert("flashrail.clipboard.copy".into(), "Ctrl+Alt+Shift+C".into());
    });
    assert_eq!(
        copy(
            runtime
                .block_on(settings::action_shortcuts(core))
                .expect("read")
        ),
        Some(("Copy".to_string(), "Ctrl+Alt+Shift+C".to_string(), true))
    );
}

/// A card whose widget is no longer installed holds no place: placing another drops it first,
/// so a row that draws three cards never answers that it is full.
#[test]
fn placing_a_card_drops_the_cards_of_widgets_that_are_gone_first() {
    use flashrail_core::preferences::RowCard;
    use flashrail_core::widgets::row::{RowChange, CLOCK, WEATHER, WORLD_CLOCK};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let card = |id: &str| RowCard {
        id: id.to_string(),
        units: 3,
    };
    let mut next = quiet(&built);
    next.widgets
        .set_row(vec![card(CLOCK), card(WEATHER), card("ext:gone/one"), card("ext:gone/two")]);
    core.threads
        .handle()
        .block_on(flashrail_core::commands::settings::set_preferences(core, next))
        .expect("the save runs");

    let placed = core
        .threads
        .handle()
        .block_on(flashrail_core::commands::settings::change_card(
            core,
            RowChange::Place(WORLD_CLOCK.to_string()),
        ))
        .expect("the ghosts made room");

    let ids: Vec<String> = placed.row_or_pins().into_iter().map(|card| card.id).collect();
    assert_eq!(ids, [CLOCK, WEATHER, WORLD_CLOCK]);
}

/// What a clipboard-reading widget shows may be clipboard text, which a clipboard clear would
/// not reach on disk, so its card is never kept; other widgets' are.
#[test]
fn a_widget_that_may_read_the_clipboard_keeps_no_card_on_disk() {
    use flashrail_core::widgets::saved::{load, Saved};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    core.grants
        .grant(core, "peek", &[flashrail_core::action::Capability::ClipboardRead]);
    let saved = Saved {
        checked_at_ms: 1,
        ops: serde_json::json!([]),
    };
    flashrail_core::commands::launch::save_card(core, "ext:peek/clip".into(), saved.clone())
        .expect("answers");
    flashrail_core::commands::launch::save_card(core, "ext:other/w".into(), saved)
        .expect("answers");
    let data = core.paths.data_dir();
    assert!(load(data, "ext:peek/clip").is_none(), "not written");
    assert!(load(data, "ext:other/w").is_some(), "written");
}
