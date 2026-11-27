//! `snippets`: the services of the snippet modules, and what the keyboard hook they share is
//! wanted for.

pub mod commands;

use crate::support::{core_in, Built};

/// A core whose preferences file is the quiet one with the open bindings and `taps` as given.
/// Nothing here saves or checks, so no hook goes in.
fn built_with(open: &str, taps: &str) -> (crate::support::DataDir, Built) {
    let temp = crate::support::data_dir();
    let mut file: serde_json::Value =
        serde_json::from_str(crate::support::QUIET_PREFS_JSON).expect("the quiet preferences");
    file["hotkey"]["open"] = serde_json::from_str(open).expect("the open bindings");
    file["taps"] = serde_json::from_str(taps).expect("the taps section");
    std::fs::write(temp.path().join("preferences.json"), file.to_string()).expect("written");
    let built = core_in(temp.path());
    (temp, built)
}

/// `Expander::wanted` is true for the Windows-key tap alone, and false with nothing at all.
#[test]
fn the_hook_is_wanted_for_the_windows_key_alone() {
    let (_tap, tap) = built_with(r#"["Win"]"#, r#"{ "modifier": null }"#);
    assert!(tap.core.expander.windows_key());
    assert!(tap.core.expander.wanted(), "the Windows-key tap alone did not want the hook");

    let (_none, none) = built_with("[]", r#"{ "modifier": null }"#);
    assert!(!none.core.expander.windows_key());
    assert!(!none.core.expander.wanted(), "nothing at all wanted the hook");
}

/// A double tap of Win is set aside while the Windows key opens Flashrail, and kept while it does
/// not; another modifier's double tap is kept either way.
#[test]
fn a_win_double_tap_is_set_aside_while_the_windows_key_opens_flashrail() {
    use flashrail_core::taps::Modifier;

    let tap = |open: &str, modifier: &str| {
        let (temp, built) = built_with(
            open,
            &format!(r#"{{ "modifier": "{modifier}", "windowMs": 300 }}"#),
        );
        let held = built.core.expander.tap_modifier();
        drop(temp);
        held
    };
    assert_eq!(tap(r#"["Win"]"#, "win"), None, "both would fire on one tap");
    assert_eq!(tap(r#"["Alt+Space"]"#, "win"), Some(Modifier::Win));
    assert_eq!(tap(r#"["Win"]"#, "control"), Some(Modifier::Control));
}
