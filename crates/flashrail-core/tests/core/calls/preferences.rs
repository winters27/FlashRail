//! `preferences`: the open bindings (D293, D294) as a new install has them and as an older file
//! is given them.

use flashrail_core::preferences::Preferences;

/// What a preferences file reads as, and what reading it wrote back.
fn read(file: &str) -> (Preferences, serde_json::Value) {
    let temp = crate::support::data_dir();
    let path = flashrail_core::preferences::path(temp.path());
    std::fs::write(&path, file).expect("the preferences are written");
    let read = Preferences::load(&path);
    let on_disk = serde_json::from_str(&std::fs::read_to_string(&path).expect("the file"))
        .expect("the file is JSON");
    (read, on_disk)
}

/// A new install opens Flashrail with a tap of the Windows key and with Alt+Space (D294), and the
/// tap is what the hook watches for.
#[test]
fn the_windows_key_and_alt_space_open_flashrail_by_default() {
    let fresh = Preferences::default();
    assert_eq!(fresh.hotkey.open, ["Win", "Alt+Space"]);
    assert!(fresh.hotkey.windows_key());
    assert_eq!(fresh.hotkey.open_chords().collect::<Vec<_>>(), ["Alt+Space"]);
    let (none, _) = read("{}");
    assert_eq!(none.hotkey.open, ["Win", "Alt+Space"], "a file with no hotkey section");
}

/// A chord the file chose stays beside the Windows key, and is still registered as a summon key.
#[test]
fn a_saved_chord_stays_beside_the_windows_key() {
    let (read, _) = read(r#"{ "hotkey": { "summon": "Ctrl+Alt+K" } }"#);
    assert_eq!(read.hotkey.open, ["Win", "Ctrl+Alt+K"]);
    let chords: Vec<String> = flashrail_core::hotkeys::from_prefs(&read)
        .into_iter()
        .filter(|one| matches!(one.target, flashrail_core::hotkeys::Target::Summon))
        .map(|one| one.accelerator)
        .collect();
    assert_eq!(chords, ["Ctrl+Alt+K"], "the chord no longer summons");
}

/// M6: every file written before W1's level gets both bindings, the Windows-key tap and the
/// summon key it named (Alt+Space when it named none; nothing beside the tap when it named an
/// empty one), written back at the new level with `summon` gone; a file at the level keeps its
/// own list, an empty one included.
#[test]
fn a_file_from_before_w1_gets_both_bindings() {
    for (file, open) in [
        (r#"{ "version": 1, "migrated": 6, "hotkey": { "summon": "Alt+Space" } }"#, vec!["Win", "Alt+Space"]),
        (r#"{ "version": 1, "migrated": 6, "hotkey": { "switcher": "Ctrl+Alt+W" } }"#, vec!["Win", "Alt+Space"]),
        (r#"{ "version": 1, "migrated": 3, "hotkey": { "summon": "Ctrl+Space" } }"#, vec!["Win", "Ctrl+Space"]),
        (r#"{ "version": 1, "migrated": 6, "hotkey": { "summon": "" } }"#, vec!["Win"]),
        // W1b m3: a Win double tap keeps its binding, so the tap is not added beside it.
        (r#"{ "version": 1, "migrated": 6, "hotkey": { "summon": "Ctrl+Space" }, "taps": { "modifier": "win" } }"#, vec!["Ctrl+Space"]),
        (r#"{ "version": 1, "migrated": 6, "hotkey": { "switcher": "Ctrl+Alt+W" }, "taps": { "modifier": "win" } }"#, vec!["Alt+Space"]),
        (r#"{ "version": 1, "migrated": 6, "taps": { "modifier": "win" } }"#, vec!["Alt+Space"]),
    ] {
        let (read, on_disk) = read(file);
        assert_eq!(read.hotkey.open, open, "{file}");
        assert_eq!(on_disk["hotkey"]["open"], serde_json::json!(open), "{file}: not written back");
        assert!(on_disk["hotkey"].get("summon").is_none(), "{file}: summon is still in the file");
        assert_eq!(on_disk["migrated"], 8, "{file}");
        if read.taps.modifier == Some(flashrail_core::taps::Modifier::Win) {
            assert!(
                !read.hotkey.windows_key(),
                "{file}: the Windows-key tap took the Win double tap's place"
            );
        }
    }
    let (kept, _) = read(r#"{ "version": 1, "migrated": 7, "hotkey": { "open": [] } }"#);
    assert!(kept.hotkey.open.is_empty(), "a list of the file's own was given bindings");
}
