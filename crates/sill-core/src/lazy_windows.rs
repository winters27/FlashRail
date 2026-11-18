//! Windows that are not made until they are wanted.
//!
//! ## What this is worth
//!
//! Measured on a fresh start with nothing opened by hand: **five declared
//! windows, five renderer processes, 412 MB between them.** One renderer per
//! window, and four of the five were hidden and doing nothing.
//!
//! `markup`, `capture` and `dictation` are built here instead, when something
//! first asks for them, which is worth roughly 246 MB at rest. `traymenu`
//! stays declared: it is opened by a click on the tray icon, where the wait
//! for a window to be built is a wait somebody is watching, and it is the one
//! of the four that gets used every session.
//!
//! ## Why this is not just an optimisation
//!
//! Rule 23 of the constitution asks for lazy initialisation and for near
//! nothing at rest, and the audit's headline claim is that Sill's brain idles
//! at eleven megabytes. Four invisible windows costing eighty megabytes each
//! is not a footnote against that, it is most of the answer.
//!
//! ## The correction this rests on
//!
//! The 2026-08-29 audit measured two windows sharing one renderer and
//! concluded a window costs about 34 MB. That was true of two windows.
//! `markup` and `capture` were added afterwards and the renderer count has
//! tracked the window count exactly ever since, at about 82 MB each.

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Builds one of the deferred windows, or hands back the one already there.
///
/// Every property here is the one the window carried in `tauri.conf.json`
/// before it was deferred. They are not defaults and they are not taste: a
/// capture overlay that is not always on top is behind the thing it is
/// photographing, and one that is not transparent is a grey sheet over the
/// screen.
pub fn ensure(app: &AppHandle, label: &str) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window(label) {
        return Ok(existing);
    }

    let builder = |url: &str| {
        WebviewWindowBuilder::new(app, label, WebviewUrl::App(url.into()))
            // Never focused on creation. Tauri's `focus` option defaults to
            // true, and a window created focused and invisible takes the
            // foreground from whatever the user was in, which is the bug that
            // cost a session in August.
            .focused(false)
            .visible(false)
            .decorations(false)
            .closable(false)
    };

    let window = match label {
        "markup" => builder("markup")
            .title("Sill markup")
            .inner_size(1100.0, 800.0)
            .min_inner_size(720.0, 520.0)
            .resizable(true)
            .transparent(false)
            .shadow(true)
            .build()
            .map(|window| {
                /*
                 * Closing is cancelling, however it is asked for.
                 *
                 * The editor's own Escape and its ✕ hide the window and forget
                 * the picture it was holding. The title bar's close and Alt+F4
                 * destroyed the window instead and forgot nothing, so a
                 * full-screen capture of somebody's screen stayed in memory
                 * for the rest of the run. One path for all of them, here,
                 * where no page can skip it.
                 */
                let app = window.app_handle().clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        hide(&app, "markup");
                        crate::commands::system::forget_marking(crate::core::of(&app));
                    }
                });
                window
            }),

        "capture" => builder("capture")
            .title("Sill capture")
            .inner_size(800.0, 600.0)
            .resizable(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .maximizable(false)
            .minimizable(false)
            .build()
            .map(|window| {
                // Off the screen the moment it is hidden, or the fade is in
                // the picture taken after it (`capture::without_fade`).
                #[cfg(windows)]
                if let Ok(handle) = window.hwnd() {
                    crate::capture::without_fade(handle.0 as isize);
                }
                window
            }),

        "dictation" => builder("dictation")
            .title("Dictation")
            // Tall enough for the pill's shadow. The pill is 54px and
            // `--elevation-pill` reaches 17px below it, so 84 cut the shadow
            // off flat. Mirrored by `PANEL_HEIGHT` in dictation/panel.rs.
            .inner_size(240.0, 96.0)
            // Never the foreground, however it is shown. `focused(false)`
            // only covers the first show: tao clears that marker after one
            // use and shows with SW_SHOW from then on, which can take the
            // foreground from the window the transcript is headed for.
            .focusable(false)
            .resizable(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .maximizable(false)
            .minimizable(false)
            .build(),

        /*
         * The notes window, which is one note at a time and nothing else.
         *
         * Deferred like the other three, and with a stronger reason: notes are
         * a prototype behind a switch that is off, so on most machines this
         * window is never built at all and costs exactly nothing. Decorated
         * and resizable, unlike everything above it, because it is the one
         * window somebody sits in and types into rather than one that appears
         * over what they were doing.
         *
         * Closable, likewise. A capture overlay is hidden so its renderer can
         * be put to sleep and reused a moment later; a note is finished with,
         * and the honest thing when somebody presses the close button is to
         * give the memory back.
         */
        "note" => builder("note")
            .title("Sill notes")
            .inner_size(560.0, 460.0)
            .min_inner_size(360.0, 240.0)
            .resizable(true)
            .decorations(true)
            .closable(true)
            .transparent(false)
            .shadow(true)
            .build(),

        /*
         * Confetti, over every screen for a few seconds.
         *
         * Transparent and on top so it lands over whatever was in front, and
         * the mouse goes straight through it: it is a picture, not a thing.
         * Built on the first throw and put to sleep after each, so on a
         * machine where nobody throws any it costs exactly nothing.
         */
        "confetti" => builder("confetti")
            .title("Sill confetti")
            .inner_size(800.0, 600.0)
            .resizable(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .maximizable(false)
            .minimizable(false)
            .build()
            .and_then(|window| window.set_ignore_cursor_events(true).map(|()| window)),

        /*
         * A picture left floating over everything else.
         *
         * On top and out of the taskbar, because it is a note somebody stuck
         * to their screen rather than a program they switched to. Sized from
         * Rust to the picture it holds, so the page never asks for a size and
         * the window needs no permission to set one: the only thing it is
         * granted is the drag, which cannot be done any other way.
         *
         * Opaque and shadowed, so it reads as a thing sitting on the desk
         * rather than as part of whatever is behind it.
         */
        "pin" => builder("pin")
            .title("Sill pin")
            .inner_size(400.0, 300.0)
            .resizable(false)
            .transparent(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(true)
            .maximizable(false)
            .minimizable(false)
            .build(),

        other => return Err(format!("{other} is not a window Sill builds on demand")),
    };

    let window = window.map_err(|err| format!("could not make the {label} window: {err}"))?;
    crate::webchrome::quiet(&window);

    crate::say!("built the {label} window");
    Ok(window)
}

/// The labels this module knows how to build.
///
/// Public so a test can assert that every one of them is buildable and that
/// none of them is still declared in the configuration, which is the mistake
/// that would give a window a renderer again without anybody noticing.
pub const DEFERRED: &[&str] = &["markup", "capture", "dictation", "note", "confetti", "pin"];

/**
Puts one of these away, and lets its renderer go to sleep.

**Building a window on demand only defers the cost; it does not end it.** These
are all `closable(false)` and are only ever hidden, so once a screenshot has
been taken the capture overlay's renderer is resident for the rest of the
session at about the 82 MB the module note measures. The saving was real until
the first use of the feature and then quietly gone, which is the worst shape
for a performance fix to have: it measures well on a fresh start and not at all
on a machine somebody has used.

`summon::hide` has always armed the sleep for the launcher. Nothing armed it
for these, so `sleep.rs` never saw them. Hiding through here rather than
calling `window.hide()` directly is what keeps that true as more windows are
deferred.

Silent when the window does not exist: not having been built is the cheapest
possible state and there is nothing to put away.
*/
pub fn hide(app: &AppHandle, label: &str) {
    let Some(window) = app.get_webview_window(label) else {
        return;
    };

    let _ = window.hide();
    crate::sleep::sleep_soon(crate::core::of(app));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// None of the deferred windows may also be declared.
    ///
    /// Declaring one is what costs the renderer, so a window that is both
    /// deferred and declared has all of the complexity and none of the saving,
    /// and nothing about the running app would look wrong.
    #[test]
    fn a_deferred_window_is_not_also_declared() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!(concat!(env!("SILL_WORKSPACE_ROOT"), "/src-tauri/tauri.conf.json"))).expect("the config parses");

        let declared: Vec<String> = config["app"]["windows"]
            .as_array()
            .expect("windows is a list")
            .iter()
            .filter_map(|w| w["label"].as_str().map(str::to_string))
            .collect();

        for label in DEFERRED {
            assert!(
                !declared.contains(&label.to_string()),
                "{label} is built on demand and still declared, so it costs a \
                 renderer at startup anyway"
            );
        }
    }

    /// The tray menu is deliberately not deferred.
    #[test]
    fn the_tray_menu_stays_declared() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!(concat!(env!("SILL_WORKSPACE_ROOT"), "/src-tauri/tauri.conf.json"))).expect("the config parses");

        let declared: Vec<String> = config["app"]["windows"]
            .as_array()
            .expect("windows is a list")
            .iter()
            .filter_map(|w| w["label"].as_str().map(str::to_string))
            .collect();

        assert!(
            declared.contains(&"traymenu".to_string()),
            "the tray menu is opened by a click, where building it is a wait \
             somebody is watching"
        );
        assert!(!DEFERRED.contains(&"traymenu"));
    }
}
