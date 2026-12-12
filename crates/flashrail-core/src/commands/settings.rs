//! Reading and writing Flashrail's own preferences, and the window that edits them.

use crate::hotkeys::Target;
use crate::{apply_autostart, apply_dictation, apply_window_size, same_dictation};

use crate::{clipboard, preferences, preferences_transfer, settings_index, snippets, summon};

/// The one report about pictures that would not convert.
const LOCK_TROUBLE: &str = "clipboard-lock";

/// Converts the pictures already in the history when the setting changes.
///
/// Nothing is deleted either way and nothing becomes unreadable: a picture is
/// rewritten in place, and one that will not convert is left exactly as it
/// was. A blob carries its own marker, so a database holding both kinds reads
/// correctly whatever happens here.
///
/// A picture that will not unlock was copied under a different Windows
/// account. Said out loud rather than swallowed, because the alternative is a
/// row that draws as an image and shows nothing, with no explanation anywhere.
fn convert_clipboard_pictures(
    core: &'static crate::core::Core,
    history: &clipboard::monitor::Clipboard,
    on: bool,
) {
    let store = history.store();
    let outcome = if on {
        store.seal_pictures()
    } else {
        store.unseal_pictures()
    };
    drop(store);

    match outcome {
        Ok((converted, 0)) => {
            if converted > 0 {
                crate::say!(
                    "{converted} stored clipboard pictures were {}",
                    if on { "locked" } else { "unlocked" }
                );
            }
            crate::status::resolved(core, LOCK_TROUBLE);
        }
        Ok((_, failed)) => crate::status::report(
            core,
            LOCK_TROUBLE,
            format!(
                "{failed} pictures in the clipboard history were copied under a different \
                 Windows account and could not be changed. They are still there and still \
                 unreadable from this one."
            ),
            Some("clipboard"),
        ),
        Err(err) => crate::status::report(
            core,
            LOCK_TROUBLE,
            format!("Flashrail could not change how stored pictures are kept: {err}"),
            Some("clipboard"),
        ),
    }
}

/// The preferences were saved: the whole set, as saved.
pub struct PreferencesChanged;

impl crate::bus::Event for PreferencesChanged {
    const NAME: &'static str = "flashrail://preferences-changed";
    type Payload = preferences::Preferences;
}

pub async fn get_preferences(
    core: &'static crate::core::Core,
) -> Result<preferences::Preferences, String> {
    Ok(core.prefs.inner.lock().await.clone())
}

/// Saves preferences and applies whatever can change without a restart.
///
/// The hotkey and the backdrop take effect immediately; source and file search
/// changes are read on the next query or scan. Anything needing a restart says
/// so in the UI rather than pretending.
///
/// Runs on the core's runtime: a chord still held waits there for its keys to
/// come up.
pub async fn set_preferences(
    core: &'static crate::core::Core,
    prefs: preferences::Preferences,
) -> Result<(), String> {
    change_preferences(core, move |held| *held = prefs)
        .await
        .map(drop)
}

/// The `screenshot` members that serialize to nothing while they hold their default.
///
/// Spelled out beside the merge because a missing key and a default value are the same
/// thing to a person and different things to a JSON merge. A test keeps this list equal to
/// every `skip_serializing_if` member of [`preferences::Screenshot`].
#[cfg(test)]
const SKIPPED_WHEN_DEFAULT: [&str; 5] = ["stepStart", "capture", "folders", "record", "hotkeys"];

/// The serialized default of each member in [`SKIPPED_WHEN_DEFAULT`].
fn skipped_defaults() -> Vec<(&'static str, serde_json::Value)> {
    let defaults = preferences::Screenshot::default();
    [
        ("stepStart", serde_json::to_value(defaults.step_start)),
        ("capture", serde_json::to_value(&defaults.capture)),
        ("folders", serde_json::to_value(&defaults.folders)),
        ("record", serde_json::to_value(&defaults.record)),
        ("hotkeys", serde_json::to_value(&defaults.hotkeys)),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.ok().map(|value| (key, value)))
    .collect()
}

/// Writes the default of every skipped `screenshot` member that `root` leaves out, so the
/// merge compares values on both sides instead of replacing a whole object whose key one
/// side never wrote.
fn insert_skipped_defaults(root: &mut serde_json::Value) {
    let Some(shot) = root
        .get_mut("screenshot")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    for (key, value) in skipped_defaults() {
        shot.entry(key).or_insert(value);
    }
}

/// Three-way JSON merge of `local` (edited from `base`) onto `authoritative`:
/// every field unchanged between `base` and `local` keeps `authoritative`'s
/// value, so concurrent outside writes (aliases, hidden commands, command
/// hotkeys, launcher changes) are preserved atomically under `core.prefs.inner`.
pub fn merge_preferences(
    base: &preferences::Preferences,
    local: &preferences::Preferences,
    authoritative: &preferences::Preferences,
) -> preferences::Preferences {
    fn merge_value(
        base: &serde_json::Value,
        local: &serde_json::Value,
        authoritative: &serde_json::Value,
    ) -> serde_json::Value {
        if local == base {
            return authoritative.clone();
        }
        if authoritative == base {
            return local.clone();
        }
        if let (Some(b), Some(l), Some(a)) = (
            base.as_object(),
            local.as_object(),
            authoritative.as_object(),
        ) {
            let mut out = serde_json::Map::new();
            let mut keys = std::collections::BTreeSet::new();
            for k in b.keys().chain(l.keys()).chain(a.keys()) {
                keys.insert(k.as_str());
            }
            for k in keys {
                match (b.get(k), l.get(k), a.get(k)) {
                    (Some(bv), Some(lv), Some(av)) => {
                        out.insert(k.to_string(), merge_value(bv, lv, av));
                    }
                    (_, Some(lv), Some(av)) => {
                        out.insert(
                            k.to_string(),
                            if lv == av { av.clone() } else { lv.clone() },
                        );
                    }
                    (None, Some(lv), None) => {
                        out.insert(k.to_string(), lv.clone());
                    }
                    (None, None, Some(av)) => {
                        out.insert(k.to_string(), av.clone());
                    }
                    (Some(bv), Some(lv), None) if lv != bv => {
                        out.insert(k.to_string(), lv.clone());
                    }
                    (Some(bv), None, Some(av)) if av != bv => {
                        out.insert(k.to_string(), av.clone());
                    }
                    _ => {}
                }
            }
            return serde_json::Value::Object(out);
        }
        local.clone()
    }

    let (Ok(mut b), Ok(mut l), Ok(mut a)) = (
        serde_json::to_value(base),
        serde_json::to_value(local),
        serde_json::to_value(authoritative),
    ) else {
        return local.clone();
    };
    insert_skipped_defaults(&mut b);
    insert_skipped_defaults(&mut l);
    insert_skipped_defaults(&mut a);
    serde_json::from_value(merge_value(&b, &l, &a)).unwrap_or_else(|_| local.clone())
}

/// Applies only the fields changed between `base` and `next` onto the live
/// preferences held by `core` under `core.prefs.inner`, preserving concurrent
/// outside edits (aliases, hidden commands, command hotkeys, launcher updates),
/// and returns the merged authoritative preferences.
pub async fn patch_preferences(
    core: &'static crate::core::Core,
    base: preferences::Preferences,
    next: preferences::Preferences,
) -> Result<preferences::Preferences, String> {
    change_preferences(core, move |held| {
        *held = merge_preferences(&base, &next, held);
    })
    .await
}

/// The whole-preferences pair an editor's `screenshot` change stands for: both carry the
/// same held values outside `screenshot`, so only what the editor changed differs.
fn editor_pair(
    held: &preferences::Preferences,
    base: preferences::Screenshot,
    next: preferences::Screenshot,
) -> (preferences::Preferences, preferences::Preferences) {
    let mut from = held.clone();
    from.screenshot = base;
    let mut to = held.clone();
    to.screenshot = next;
    (from, to)
}

/// Saves what an open editor changed in the `screenshot` preferences (`base` to `next`) and
/// returns the screenshot preferences as saved, which the editor takes as its new `base`.
///
/// Only the fields the editor changed are written, so a change made elsewhere while the editor
/// was open (Settings, another process) is kept. The editor sends one patch at a time.
pub async fn patch_editor_preferences(
    core: &'static crate::core::Core,
    base: preferences::Screenshot,
    next: preferences::Screenshot,
) -> Result<preferences::Screenshot, String> {
    let held = core.prefs.inner.lock().await.clone();
    let (from, to) = editor_pair(&held, base, next);
    patch_preferences(core, from, to)
        .await
        .map(|saved| saved.screenshot)
}

/// The `screenshot` preferences as saved now: what an open editor adopts when something
/// outside it changed them.
pub async fn adopt_editor_preferences(
    core: &'static crate::core::Core,
) -> Result<preferences::Screenshot, String> {
    Ok(core.prefs.inner.lock().await.screenshot.clone())
}

/// Places a built-in widget (`"clock"`, `"worldclock"`, `"weather"`) in the launcher's row, or
/// takes it out, and returns the updated [`preferences::Widgets`].
pub async fn set_widget_pinned(
    core: &'static crate::core::Core,
    id: String,
    pinned: bool,
) -> Result<preferences::Widgets, String> {
    let card = crate::widgets::row::built_in_of_pin(&id)
        .ok_or_else(|| crate::widgets::row::Refused::Unknown.sentence().to_string())?;
    if pinned {
        change_card(core, crate::widgets::row::RowChange::Place(card.to_string())).await
    } else {
        change_row(core, |row| {
            Ok(crate::widgets::row::remove(row, card).unwrap_or_else(|_| row.to_vec()))
        })
        .await
    }
}

/// Makes `change` to the launcher's widget row: places a card (making room as
/// [`crate::widgets::row::place`] does), removes, resizes or moves one. A refused change (a
/// fifth card) answers with the sentence to show.
pub async fn change_card(
    core: &'static crate::core::Core,
    change: crate::widgets::row::RowChange,
) -> Result<preferences::Widgets, String> {
    let installed = installed_widgets_off_thread(core).await;
    change_row(core, move |row| {
        change.apply(&crate::widgets::row::pruned(row, &installed))
    })
    .await
}

/// Every installed extension widget, read on a blocking thread.
async fn installed_widgets_off_thread(
    core: &'static crate::core::Core,
) -> Vec<crate::widgets::installed::WidgetRecord> {
    tokio::task::spawn_blocking(move || crate::commands::launch::installed_widgets(core))
        .await
        .unwrap_or_default()
}

/// Takes out of the widget row every extension card whose widget is no longer installed: after
/// an uninstall, or an update that dropped a widget. Writes nothing when none is there.
pub async fn prune_widget_row(core: &'static crate::core::Core) -> Result<(), String> {
    let installed = installed_widgets_off_thread(core).await;
    let current = core.prefs.inner.lock().await.widgets.row_or_pins();
    if crate::widgets::row::pruned(&current, &installed) == current {
        return Ok(());
    }
    change_row(core, move |row| Ok(crate::widgets::row::pruned(row, &installed)))
        .await
        .map(|_| ())
}

/// Changes the widget row under the preferences lock, against the row held then. A refused
/// change leaves the row as it was and answers with its sentence.
async fn change_row(
    core: &'static crate::core::Core,
    change: impl FnOnce(
            &[preferences::RowCard],
        ) -> Result<Vec<preferences::RowCard>, crate::widgets::row::Refused>
        + Send,
) -> Result<preferences::Widgets, String> {
    let mut refused = None;
    let updated = change_preferences(core, |prefs| {
        match change(&prefs.widgets.row_or_pins()) {
            Ok(next) => prefs.widgets.set_row(next),
            Err(why) => refused = Some(why),
        }
    })
    .await?;
    match refused {
        Some(why) => Err(why.sentence().to_string()),
        None => Ok(updated.widgets),
    }
}

/// Changes the preferences held now with `edit`, under their lock, then saves and applies the
/// result exactly as [`set_preferences`] does, against what was held before the edit. Returns
/// the preferences as changed.
///
/// The way in for a command that changes one thing: the edit is made under the same lock and
/// number as the save, so it lands on the latest preferences, and a refused save leaves the
/// held preferences as they were.
pub(crate) async fn change_preferences(
    core: &'static crate::core::Core,
    edit: impl FnOnce(&mut preferences::Preferences) + Send,
) -> Result<preferences::Preferences, String> {
    let state = &core.prefs;
    // Numbered under the lock, so a save that reaches the disk after a later one is skipped
    // and a scope resolved for it after a later one's is dropped.
    let (previous, prefs, change) = {
        let mut current = state.inner.lock().await;
        let change = state.stamp(&current)?;
        let previous = current.clone();
        edit(&mut *current);
        (previous, current.clone(), change)
    };

    state.save(&prefs, change)?;

    /*
     * A chord recorded a moment ago is still under the finger that recorded
     * it: the recorder saves on the key-down. Windows repeats a held key, and
     * binding the chord now, through the hook or through `RegisterHotKey`,
     * hands the next repeat to it. Recording Alt+Home as the summon key
     * summoned the launcher over this window, twice over, once per path.
     *
     * So nothing below binds until every key of a chord that is new in this
     * save has come up. Only the new chords: a key somebody happens to hold
     * during an unrelated save is not a reason to stall it. Bounded at three
     * seconds, which is longer than any key-up takes and shorter than a
     * settings write anybody would notice.
     */
    let before: std::collections::HashSet<String> = crate::hotkeys::from_prefs(&previous)
        .into_iter()
        .map(|one| one.accelerator)
        .collect();
    let fresh: Vec<u32> = crate::hotkeys::from_prefs(&prefs)
        .into_iter()
        .filter(|one| !before.contains(&one.accelerator))
        .map(|one| one.chord.vk)
        .collect();
    if fresh.iter().any(|&vk| crate::hotkeys::key_down(vk)) {
        let _ = tokio::task::spawn_blocking(move || {
            crate::hotkeys::wait_for_release(
                &fresh,
                crate::hotkeys::key_down,
                || std::thread::sleep(std::time::Duration::from_millis(10)),
                300,
            )
        })
        .await;
    }

    if previous.appearance.visible_rows != prefs.appearance.visible_rows
        || previous.appearance.window_width != prefs.appearance.window_width
        || previous.appearance.window_mode != prefs.appearance.window_mode
        || previous.appearance.compact_favorites != prefs.appearance.compact_favorites
    {
        apply_window_size(core, &prefs.appearance);
    }

    if previous.general.open_at_login != prefs.general.open_at_login {
        apply_autostart(
            core,
            prefs.general.open_at_login,
            crate::autostart::Asked::BySetting,
        );
    }

    if previous.general.show_in_tray != prefs.general.show_in_tray {
        crate::tray::apply(core, prefs.general.show_in_tray);
    }

    if previous.screenshot.capture.keep_recent != prefs.screenshot.capture.keep_recent {
        let _ = core
            .recent
            .set_enabled(core, prefs.screenshot.capture.keep_recent);
    }

    // Unconditionally, unlike its neighbours. It is one relaxed store, and a
    // comparison to save it would be the more expensive of the two.
    crate::log::set_level(crate::log_level(prefs.general.detailed_log));

    {
        let expander = &core.expander;
        expander.set_enabled(prefs.snippets.expand_keywords);
        expander.set_tap_binding(crate::tap_binding(&prefs.taps, prefs.hotkey.windows_key()));
        expander.set_hyper(prefs.hyper.key);
        // Every global hotkey goes through the hook first; see hotkeys.rs.
        expander.set_hotkeys(crate::hotkeys::from_prefs(&prefs));
        expander.set_windows_key(prefs.hotkey.windows_key());

        // Switched off means taken out, not told to ignore everything. A
        // low-level keyboard hook is called for every keystroke on the
        // machine, in every application; staying in that path in order to do
        // nothing is exactly the cost rule 23 refuses.
        //
        // Several features share the hook now, so the question is whether any
        // wants it. Asked of the expander, which is the one place that knows,
        // rather than of the preferences here and again at startup.
        if expander.wanted() {
            snippets::expander::arm(core);
        } else {
            snippets::expander::stop(expander);
        }
    }

    /*
     * Private mode, before anything that depends on it.
     *
     * The mirror the capture chokepoint reads, then the standing report that
     * says the mode is on, then the two subsystems whose settings it
     * overrides. Both of those are derived by `privacy`, which is the only
     * place either struct is built from preferences, so this apply and the one
     * at startup cannot honour it differently.
     */
    core.privacy.set(prefs.privacy.paused);
    crate::privacy::report(core, prefs.privacy.paused);
    if prefs.privacy.paused {
        crate::commands::system::discard_recording(core);
        crate::commands::system::cancel_countdown(core);
        crate::commands::system::cancel_overlay(core);
    }

    if let Some(history) = core.clipboard_history.as_ref() {
        history.set_rules(crate::privacy::clipboard_rules(&prefs));

        // Turning the lock on covers what is already stored, and turning it
        // off leaves nothing behind that only one Windows account can open.
        // Doing neither would make the setting a promise about the future
        // only, so the pictures somebody wanted protected, the ones already
        // there, would be the ones still in the clear.
        //
        // Only when it changed. This runs on every settings write, and reading
        // every stored picture to find nothing to do is not free.
        if previous.clipboard.encrypt_images != prefs.clipboard.encrypt_images {
            convert_clipboard_pictures(core, history, prefs.clipboard.encrypt_images);
        }

        // Switched off means stopped. The watcher owns a thread and a hidden
        // window and is woken by every copy on the machine, whether or not it
        // does anything with what it sees. Private mode arrives through the
        // same derivation rather than as a second condition here, so there is
        // one answer to "is the clipboard recording" rather than two.
        if crate::privacy::clipboard_rules(&prefs).enabled {
            clipboard::monitor::watch(core);
        } else {
            clipboard::monitor::stop(history);
        }
    }

    // Private mode is part of what dictation's settings are, so a change to it
    // is a change to them: without the second half, switching private mode on
    // would leave the low-level keyboard hook armed until something else
    // happened to touch a dictation setting.
    if !same_dictation(&previous.dictation, &prefs.dictation)
        || previous.privacy.paused != prefs.privacy.paused
    {
        apply_dictation(
            core,
            &crate::privacy::dictation_settings(&prefs),
            prefs.privacy.paused,
        );
    }

    if previous.aliases != prefs.aliases {
        // Rebuilt rather than reloaded per query. Ranking asks about aliases
        // once per candidate on every keystroke.
        let aliases = crate::registry::Aliases::new(&prefs.aliases);
        core.registry
            .update_index(move |index| index.aliases = aliases);
    }

    /*
     * The action panel, when the MCP servers changed.
     *
     * Through the same funnel a rescan uses, because `contribute` replaces the
     * whole contributed list: a second route that set only the MCP half would
     * take every extension's action out of the panel until the next scan, and
     * a route that set only the extension half would do the reverse. There is
     * one place both are built, and this asks it to run again.
     *
     * Compared rather than run unconditionally. Every settings save reaches
     * here, and rebuilding the panel for somebody dragging the glass slider is
     * work bought for nothing.
     */
    if previous.mcp != prefs.mcp {
        crate::readopt_commands(core).await;
    }

    if previous.bindings != prefs.bindings {
        crate::hotkey_host::apply_bindings(core, &previous.bindings, &prefs.bindings);
    }

    // The open bindings that are chords: one gone is released, one new is registered, one kept
    // is left registered, so it never has a moment of doing nothing.
    let (before, now): (Vec<&str>, Vec<&str>) = (
        previous.hotkey.open_chords().collect(),
        prefs.hotkey.open_chords().collect(),
    );
    for gone in before.iter().filter(|chord| !now.contains(chord)) {
        crate::hotkey_host::release(core, gone);
    }
    for new in now.iter().filter(|chord| !before.contains(chord)) {
        crate::hotkey_host::register(core, new, Target::Summon);
    }

    let keys = [
        (
            &previous.hotkey.switcher,
            &prefs.hotkey.switcher,
            Target::Switcher,
        ),
        (
            &previous.hotkey.capture,
            &prefs.hotkey.capture,
            Target::Capture,
        ),
        (
            &previous.hotkey.capture_screen,
            &prefs.hotkey.capture_screen,
            Target::CaptureScreen,
        ),
        (
            &previous.screenshot.hotkeys.record,
            &prefs.screenshot.hotkeys.record,
            Target::Record,
        ),
        (
            &previous.screenshot.hotkeys.last_region,
            &prefs.screenshot.hotkeys.last_region,
            Target::LastRegion,
        ),
        (
            &previous.screenshot.hotkeys.text,
            &prefs.screenshot.hotkeys.text,
            Target::ReadText,
        ),
        (
            &previous.screenshot.hotkeys.qr,
            &prefs.screenshot.hotkeys.qr,
            Target::ReadQr,
        ),
        (
            &previous.screenshot.hotkeys.scroll,
            &prefs.screenshot.hotkeys.scroll,
            Target::ScrollCapture,
        ),
    ];
    for (before, now, target) in keys {
        if before != now {
            crate::hotkey_host::rebind(core, before, now, target);
        }
    }

    // Read on every summon rather than at startup, so moving this takes the
    // launcher to the other screen now.
    core.placement.set(prefs.appearance.summon_on);

    // Read when focus is lost rather than wired once, so this one takes
    // effect now instead of at the next start. The only writer of the
    // setting; see `summon::DismissOnBlur`.
    core.dismiss_on_blur.set(prefs.hotkey.dismiss_on_blur);
    core.stay_open.set(prefs.hotkey.stay_open);

    // The theme belongs in this condition, not only in the call: the acrylic
    // sheet is tinted from the theme's canvas colour (see `Theme::tint`), so
    // picking a theme whose canvas differs has to re-apply the sheet. Left
    // out, switching between a dark theme and the light one would repaint the
    // page and leave the desktop still blurred through the old colour, which
    // reads as the window having a wrongly coloured halo until the next
    // restart.
    //
    // The native launcher draws its whole palette, its glass and its face from the look, so a
    // theme, either strength or the face changing restyles it too.
    let (was, now) = (&previous.appearance, &prefs.appearance);
    if look_changed(was, now) {
        crate::apply_backdrops(core, now);
    }

    // Everything that decides what is *in* the index, rather than how the
    // index is drawn. Each of these used to be read once and never again, so
    // the panel said one thing and search did another until a rebuild or a
    // restart. Compared rather than applied unconditionally: a scan is a
    // PowerShell round trip and every shortcut on the machine, and the
    // appearance slider must not pay for it.
    //
    // Resolving a changed scope asks the disk (a root on a disk that has spun down can take
    // seconds), so it runs on the blocking pool, never on a runtime worker. The scope is
    // watched and walked there too, through `settle`, unless a later change's scope already is.
    let redo = if preferences::Redo::asks_the_disk(&previous, &prefs) {
        let (before, after) = (previous.clone(), prefs.clone());
        tokio::task::spawn_blocking(move || {
            let redo = preferences::Redo::between(&before, &after);
            if redo.file_roots.is_some() {
                core.file_index.apply_scope(core, change, after.files);
            }
            redo
        })
        .await
        .map_err(|err| format!("the new folders could not be read: {err}"))?
    } else {
        preferences::Redo::between(&previous, &prefs)
    };

    if redo.sources {
        crate::reload_index(core);
    }

    if redo.scripts {
        crate::reload_scripts(core);
    }

    // The launcher window re-reads whatever it renders from.
    core.bus.publish::<PreferencesChanged>(prefs.clone());
    Ok(prefs)
}

/// Whether an appearance change alters the look sent to the presenter (`apply_backdrops`).
pub(crate) fn look_changed(was: &preferences::Appearance, now: &preferences::Appearance) -> bool {
    was.backdrop != now.backdrop
        || was.tint_alpha != now.tint_alpha
        || was.theme.tint() != now.theme.tint()
        || was.theme != now.theme
        || was.glass_strength != now.glass_strength
        || was.chroma_strength != now.chroma_strength
        || was.font != now.font
        || was.effects != now.effects
}

/// One of the open bindings a switch row flips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenBinding {
    WindowsKey,
    AltSpace,
}

/// Flips one open binding, keeping a way in (D293): the last binding turned off leaves the other
/// one on. Answers what is true now, as the status line says it.
pub async fn flip_open_binding(
    core: &'static crate::core::Core,
    binding: OpenBinding,
) -> Result<String, String> {
    let mut said = String::new();
    change_preferences(core, |prefs| said = flip_open(&mut prefs.hotkey, binding)).await?;
    Ok(said)
}

/// The flip itself, on the hotkey section.
pub fn flip_open(hotkey: &mut preferences::Hotkey, binding: OpenBinding) -> String {
    let alt_space = |one: &String| {
        crate::hotkeys::parse(one).is_some()
            && crate::hotkeys::parse(one) == crate::hotkeys::parse(preferences::ALT_SPACE)
    };
    match binding {
        OpenBinding::WindowsKey if hotkey.windows_key() => {
            hotkey
                .open
                .retain(|one| !preferences::is_windows_key_tap(one));
            if hotkey.open_chords().next().is_none() {
                hotkey.open.push(preferences::ALT_SPACE.to_string());
                return "The Windows key opens Start again. Alt + Space opens Flashrail now."
                    .to_string();
            }
            "The Windows key opens Start again.".to_string()
        }
        OpenBinding::WindowsKey => {
            hotkey
                .open
                .insert(0, preferences::WINDOWS_KEY_TAP.to_string());
            "Tap the Windows key to open Flashrail. Every Windows key shortcut still works."
                .to_string()
        }
        OpenBinding::AltSpace if hotkey.opens_with(preferences::ALT_SPACE) => {
            hotkey.open.retain(|one| !alt_space(one));
            if !hotkey.windows_key() && hotkey.open_chords().next().is_none() {
                hotkey
                    .open
                    .insert(0, preferences::WINDOWS_KEY_TAP.to_string());
                return "Alt + Space no longer opens Flashrail. Tap the Windows key to open it."
                    .to_string();
            }
            "Alt + Space no longer opens Flashrail.".to_string()
        }
        OpenBinding::AltSpace => {
            hotkey.open.push(preferences::ALT_SPACE.to_string());
            "Alt + Space opens Flashrail now.".to_string()
        }
    }
}

/// Remembers what the screenshot editor was last drawing with.
///
/// Its own command rather than `set_preferences`, for two reasons. The editor
/// holds five fields and not a whole settings object, so handing one back
/// would write over anything the settings window changed while the editor was
/// open. And these four are the only preferences no panel displays: nothing
/// renders from them, so unlike every other settings change this one has
/// nobody to tell, and `flashrail://preferences-changed` would wake four windows
/// to re-read a value none of them draws.
///
/// `tip` is not checked against a list of heads. Which heads exist is decided
/// in `markup.ts`, and the drawing falls back to the default for a name it
/// does not know, so a copy of that list here would be a second place to
/// forget and would buy nothing the drawing does not already do.
///
/// The editor is the only thing that writes these and the only thing that
/// reads them, which is what makes a command this narrow the honest shape.
pub async fn set_markup_defaults(
    core: &'static crate::core::Core,
    tool: String,
    colour: String,
    weight: u32,
    fill: bool,
    tip: String,
) -> Result<(), String> {
    // Mutated under the lock and saved outside it, as `set_preferences` does:
    // the save is a blocking file write and nothing else should wait on it.
    let state = &core.prefs;
    let (snapshot, change) = {
        let mut prefs = state.inner.lock().await;
        let change = state.stamp(&prefs)?;
        prefs.screenshot.tool = tool;
        prefs.screenshot.colour = colour;
        prefs.screenshot.weight = weight;
        prefs.screenshot.fill = fill;
        prefs.screenshot.tip = tip;
        (prefs.clone(), change)
    };

    state.save(&snapshot, change)
}

/// The size the settings window asks for, in logical pixels.
///
/// Calm, readable default that fits a 1440p monitor generously while scaling
/// smoothly down to 1080p, 125%/150% laptops, and narrow portrait monitors via
/// [`fit`] and [`centre_in`].
pub const SETTINGS_SIZE: (f64, f64) = (1240.0, 840.0);

/// The smallest it may be: where the narrow drawer breakpoint (`< 740 px`) and
/// stacked row layout still read cleanly without horizontal scrollbars.
pub const SETTINGS_LEAST: (f64, f64) = (620.0, 500.0);

/// The share of the work area the window may take at most.
const ROOM: f64 = 0.92;

/**
The size a window gets on a screen: what it wants, if the screen has room.

Capped at `ROOM` of the work area, and floored at `least` only while `least`
itself fits inside `work * ROOM`. A portrait or small monitor whose work area
is narrower than `least` (for example `720 x 1280` at 150% scale) caps `least`
to `work * ROOM` too so the window never overflows off screen.
*/
pub fn fit(wanted: (f64, f64), work: (f64, f64), least: (f64, f64)) -> (f64, f64) {
    let cap_w = (work.0 * ROOM).max(1.0);
    let cap_h = (work.1 * ROOM).max(1.0);
    (
        wanted.0.min(cap_w).max(least.0.min(cap_w)),
        wanted.1.min(cap_h).max(least.1.min(cap_h)),
    )
}

/// Where a window of this outer size sits, centred in a work area, with its
/// top left never outside it. Physical pixels throughout.
pub fn centre_in(outer: (u32, u32), origin: (i32, i32), work: (u32, u32)) -> (i32, i32) {
    let spare_x = (work.0 as i64 - outer.0 as i64).max(0) / 2;
    let spare_y = (work.1 as i64 - outer.1 as i64).max(0) / 2;

    (origin.0 + spare_x as i32, origin.1 + spare_y as i32)
}

/// Opens the settings window, creating it the first time.
///
/// A separate window rather than a view inside the launcher: settings are read
/// and edited slowly, while the launcher is built to disappear the moment it
/// loses focus.
pub async fn open_settings(
    core: &'static crate::core::Core,
    section: Option<String>,
) -> Result<(), String> {
    settings_window(core, section.as_deref())?;
    // Dismiss the launcher strictly AFTER settings_window succeeds (and after
    // summon::forget_foreground ran inside it) so Settings reliably receives
    // foreground focus on Windows.
    crate::commands::system::dismiss(core);
    Ok(())
}

/// Opens the settings window at a section, or brings it forward and moves it
/// there when it is already open.
///
/// The section is carried in the route so a deep link lands where it means
/// to. Without it "About" would open settings at whatever was last shown.
pub fn settings_window(
    core: &'static crate::core::Core,
    section: Option<&str>,
) -> Result<(), String> {
    let route = match section {
        Some(name) if !name.is_empty() => format!("settings?section={name}"),
        _ => "settings".to_string(),
    };

    core.shell
        .open(crate::presenter::Window::Settings, &route)
        .map_err(|err| err.to_string())?;

    // The launcher must not hand the screen back to whatever was in front
    // before it: the window arrives and would be put behind the thing it was
    // opened from. See the same note in `ask_window`.
    summon::forget_foreground();

    Ok(())
}

/// Shows Windows' native folder picker and returns the chosen path, or `None` when cancelled.
pub async fn pick_folder(core: &'static crate::core::Core, title: String) -> Option<String> {
    crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::pick_folder(&title),
        crate::pickers::Back::Stay,
    )
    .await
    .path()
    .map(|path| path.to_string_lossy().into_owned())
}

/// Shows Windows' native file picker and returns the chosen path, or `None` when cancelled.
pub async fn pick_file(
    core: &'static crate::core::Core,
    title: String,
    filter: String,
    extensions: Vec<String>,
) -> Option<String> {
    let filters = if extensions.is_empty() {
        Vec::new()
    } else {
        vec![crate::presenter::Filter {
            name: filter,
            extensions,
        }]
    };
    crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::PickFiles {
            title,
            filters,
            multiple: false,
        },
        crate::pickers::Back::Stay,
    )
    .await
    .path()
    .map(|path| path.to_string_lossy().into_owned())
}

/// Flashrail's own settings, for the settings window's filter box.
///
/// Read from the same catalogue the launcher searches, so the two can never
/// disagree about what exists or which panel it is in.
pub fn list_own_settings() -> Vec<settings_index::Setting> {
    settings_index::SETTINGS.to_vec()
}

/// Accelerators another application already owns.
///
/// Read by the settings window so a key that could not be bound says so, in
/// the row that set it, rather than working silently in the log and nowhere
/// else. Windows does not say which application took it, so neither does this.
pub async fn hotkey_conflicts(core: &'static crate::core::Core) -> Vec<String> {
    core.hotkeys.conflicts.all()
}

/// Everything Flashrail is quietly not doing.
///
/// Read by the settings window, which is the surface with room to say what is
/// wrong and where to fix it. The tray only ever gets a line.
pub async fn status_troubles(core: &'static crate::core::Core) -> Vec<crate::status::Trouble> {
    core.status.all()
}

/// One thing a window asked Rust for and did not get.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Unreadable {
    /// Which window, so it can withdraw its own reports without touching
    /// anybody else's.
    pub surface: crate::status::Surface,
    /// The thing, named the way a sentence would name it, so the message reads
    /// as English rather than as a command name.
    pub what: String,
    pub reason: String,
    /// The settings panel that holds the control this is about, so the band
    /// showing it can offer to go there. Empty when there is no such panel.
    pub section: String,
}

/// Records that a window could not read something it needs.
///
/// Every one of these calls used to end in `.catch(() => [])`, which turns a
/// refusal into an empty list and then draws that list as though it were the
/// answer: no search engines, no browsers on this machine, no key conflicts.
/// Tauri denies a command to a window missing from `capabilities/default.json`
/// **silently**, which is exactly how the tray menu once shipped dead, so this
/// is the failure most likely to be behind an empty settings pane.
///
/// The window still gets its fallback and still draws. The difference is that
/// somewhere on screen says the list is not the truth.
pub async fn note_unreadable(core: &'static crate::core::Core, failed: Unreadable) {
    crate::status::unreadable(
        core,
        failed.surface,
        &failed.what,
        &failed.reason,
        &failed.section,
    );
}

/// Forgets what a window last failed to read, because it is about to try again.
///
/// A group rather than one at a time: the settings window re-reads all of them
/// on every open, so whatever it found last time is stale before the first
/// answer arrives. Clearing them individually would mean the window
/// remembering which ones it had reported, which is a second copy of state
/// Rust already holds.
pub async fn forget_unreadable(core: &'static crate::core::Core, surface: crate::status::Surface) {
    crate::status::readable_again(core, surface);
}

/// Gives a command a name of the user's own, or takes one away.
///
/// An empty alias removes it. One command has at most one name and one name
/// points at one command, so setting either half replaces whatever held it:
/// two commands answering to the same word would make that word useless, and
/// silently keeping the older claim would look like the new one was ignored.
pub async fn set_alias(
    core: &'static crate::core::Core,
    command: String,
    alias: String,
) -> Result<crate::preferences::Preferences, String> {
    let wanted = alias.trim().to_lowercase();

    change_preferences(core, move |current| {
        current
            .aliases
            .retain(|a| a.command != command && (wanted.is_empty() || a.alias != wanted));

        if !wanted.is_empty() {
            current.aliases.push(crate::registry::Alias {
                alias: wanted,
                command,
            });
        }
    })
    .await
}

/// One indexed thing, as the settings list shows it.
///
/// Deliberately not a [`crate::registry::SearchResult`]: that type answers
/// "what did this query find", and this answers "what is in the index and how
/// do you reach it". The three ways to reach something are an alias, a key,
/// and being in the list at all, which is why they are three fields here and
/// not three unrelated screens.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexRow {
    pub id: String,
    pub title: String,
    /// The index mode, which the window turns into a readable kind.
    pub mode: String,
    /// A file to draw an icon from.
    pub icon: Option<String>,
    pub alias: Option<String>,
    /// The accelerator bound to opening this, if any.
    pub hotkey: Option<String>,
    /// Switched off individually, so it never appears in the launcher.
    pub hidden: bool,
}

/// How many rows the settings list is given at once.
///
/// The index is around fifteen hundred entries and this is a browsable list,
/// not a search. Sending all of it would be a third of a megabyte for a screen
/// that shows twenty rows, which is the payload mistake the audit measured
/// once already. The filter narrows in Rust and the count of what was left out
/// is shown, so nothing is silently truncated.
const ROWS: usize = 200;

/// Everything in the index, for the settings list.
pub async fn index_rows(
    core: &'static crate::core::Core,
    query: String,
    // An index mode, or nothing for all of them.
    mode: Option<String>,
) -> Result<IndexPage, String> {
    let (aliases, bindings, hidden) = {
        let prefs = core.prefs.inner.lock().await;
        (
            crate::registry::Aliases::new(&prefs.aliases),
            prefs.bindings.clone(),
            prefs.sources.hidden.clone(),
        )
    };

    let index = core.registry.index();

    Ok(rows_for(
        index
            .commands
            .iter()
            .chain(index.snippets.iter())
            .chain(index.quicklinks.iter())
            .chain(index.own_settings.iter()),
        &aliases,
        &bindings,
        &hidden,
        &query,
        mode.as_deref(),
    ))
}

/// The list itself, without the plumbing that fetches its inputs.
///
/// Separated so it can be tested at all: the command needs Tauri state and a
/// running app, and none of the decisions in here do.
pub(crate) fn rows_for<'a>(
    commands: impl IntoIterator<Item = &'a crate::registry::CommandRecord>,
    aliases: &crate::registry::Aliases,
    bindings: &[crate::bindings::Binding],
    hidden: &[String],
    query: &str,
    mode: Option<&str>,
) -> IndexPage {
    let needle = query.trim().to_lowercase();
    let wanted = mode.filter(|m| *m != "all");

    let mut matched: Vec<&crate::registry::CommandRecord> = commands
        .into_iter()
        .filter(|c| wanted.is_none_or(|m| c.mode == m))
        .filter(|c| needle.is_empty() || c.title.to_lowercase().contains(&needle))
        .collect();

    // Alphabetical, not by rank. This is a list to find a known thing in, and
    // frecency order would move rows between visits for no reason the person
    // browsing it can see.
    matched.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));

    let total = matched.len();
    let rows = matched
        .into_iter()
        .take(ROWS)
        .map(|command| IndexRow {
            alias: aliases.for_command(&command.id).map(str::to_string),
            hotkey: bindings
                .iter()
                .find(|b| {
                    matches!(&b.source, crate::bindings::Source::Command { id } if id == &command.id)
                })
                .map(|b| b.accelerator.clone()),
            hidden: hidden.iter().any(|id| id == &command.id),
            id: command.id.clone(),
            title: command.title.clone(),
            mode: command.mode.clone(),
            icon: command
                .icon
                .clone()
                .or_else(|| Some(command.entrypoint.clone()))
                .filter(|icon| !icon.is_empty()),
        })
        .collect();

    IndexPage { rows, total }
}

/// A page of the settings list, and how many matched in total.
///
/// The total travels with it so the window can say "200 of 1,502" rather than
/// quietly showing the first two hundred as though that were all of them.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexPage {
    pub rows: Vec<IndexRow>,
    pub total: usize,
}

/// Binds a key to opening one indexed thing, or unbinds it.
///
/// Writes an ordinary binding with `Source::Command`, which the shortcut
/// router already understands, rather than a second kind of hotkey. The
/// Shortcuts panel keeps showing it: one model, two ways in.
pub async fn set_command_hotkey(
    core: &'static crate::core::Core,
    command: String,
    accelerator: String,
) -> Result<crate::preferences::Preferences, String> {
    let wanted = accelerator.trim().to_string();

    change_preferences(core, move |current| {
        // One command has at most one key, and one key means at most one
        // thing. Setting either half replaces whatever held it, because two
        // things answering to one key means whichever registered second
        // silently does nothing.
        current.bindings.retain(|b| {
            let same_command =
                matches!(&b.source, crate::bindings::Source::Command { id } if id == &command);
            !same_command && (wanted.is_empty() || b.accelerator != wanted)
        });

        if !wanted.is_empty() {
            current.bindings.push(crate::bindings::Binding {
                accelerator: wanted,
                action: crate::bindings::PRIMARY.to_string(),
                source: crate::bindings::Source::Command { id: command },
                replace: false,
                argument: None,
            });
        }
    })
    .await
}

/// Switches one indexed entry off, or back on.
pub async fn set_hidden(
    core: &'static crate::core::Core,
    command: String,
    hidden: bool,
) -> Result<crate::preferences::Preferences, String> {
    change_preferences(core, move |current| {
        current.sources.hidden.retain(|id| id != &command);
        if hidden {
            current.sources.hidden.push(command);
        }
    })
    .await
}

/// Keeps one entry at the top of the root list, or stops.
///
/// Appended rather than inserted, so the order is the order things were
/// pinned. Somebody who pins five things has arranged five things, and
/// deciding the order for them would undo that.
///
/// Unpinning and pinning again therefore moves an entry to the end, which is
/// how every pinned list behaves and is the only re-ordering there is until
/// something can drag them.
pub async fn set_pinned(
    core: &'static crate::core::Core,
    command: String,
    pinned: bool,
) -> Result<crate::preferences::Preferences, String> {
    change_preferences(core, move |current| {
        current.sources.pinned.retain(|id| id != &command);
        if pinned {
            current.sources.pinned.push(command);
        }
    })
    .await
}

/// The keyboard reference, built from the keys that actually run.
///
/// Assembled here rather than in the window so it reads from the same three
/// sources the keys come from: the movement preset, the action shortcuts and
/// the summon key. A written list would be wrong the first time one of them
/// changed, and the person reading it would have no way to tell.
pub async fn keyboard_reference(
    core: &'static crate::core::Core,
) -> Result<Vec<crate::keysheet::KeySection>, String> {
    Ok(reference_sections(core).await)
}

/// What already runs on a key, from the same sheet the reference draws.
///
/// Asked by a recorder in the settings window before it saves a chord. Three
/// separate checks used to live in that window, none aware of the others: the
/// global keys against each other, the bindings against each other, the action
/// keys against the actions on one list. A chord could pass all three and do
/// two things. This is the one answer, and it is the sheet a person reads.
pub async fn key_owners(
    core: &'static crate::core::Core,
    accelerator: String,
) -> Result<Vec<crate::keysheet::KeyOwner>, String> {
    let sections = reference_sections(core).await;
    Ok(crate::keysheet::owners_of(&sections, &accelerator))
}

/// The chords the keyboard hook watches, for the window that has the keyboard.
///
/// A Flashrail window in front receives its own keystrokes as a page, and honours
/// the global hotkeys from there (see `src/lib/quiet.ts`). This is the same
/// table the hook reads, so the two cannot disagree about what is a hotkey.
pub async fn hotkey_chords(core: &'static crate::core::Core) -> Result<Vec<String>, String> {
    let prefs = core.prefs.inner.lock().await;
    Ok(crate::hotkeys::from_prefs(&prefs)
        .into_iter()
        .map(|one| one.accelerator)
        .collect())
}

/// Runs one of Flashrail's hotkeys, the way the hook would have.
///
/// Says whether the chord was one. Matched by what the chord means rather
/// than by its spelling, so `Alt+Ctrl+U` runs what `Ctrl+Alt+U` was saved as.
pub async fn press_hotkey(
    core: &'static crate::core::Core,
    accelerator: String,
) -> Result<bool, String> {
    let Some(chord) = crate::hotkeys::parse(&accelerator) else {
        return Ok(false);
    };
    let hotkeys = {
        let prefs = core.prefs.inner.lock().await;
        crate::hotkeys::from_prefs(&prefs)
    };
    let Some(hit) = hotkeys.iter().find(|one| one.chord == chord) else {
        return Ok(false);
    };
    crate::hotkeys::dispatch(
        core,
        hit.target.clone(),
        crate::hotkeys::Heard::ByFlashrailsWindow,
        std::time::Instant::now(),
    );
    Ok(true)
}

/// The reference's sections, from every source a key comes from.
///
/// Shared by the reference and by `key_owners`, so what the sheet shows and
/// what a recorder calls taken are one reading of one set of facts.
pub async fn reference_sections(
    core: &'static crate::core::Core,
) -> Vec<crate::keysheet::KeySection> {
    let actions = &core.actions;
    let (hotkey, shot_keys, bindings, navigation, keys) = {
        let current = core.prefs.inner.lock().await;
        (
            current.hotkey.clone(),
            current.screenshot.hotkeys.clone(),
            current.bindings.clone(),
            current.navigation.clone(),
            current.action_keys.clone(),
        )
    };

    // What Windows would not register. A key in here is set and does nothing,
    // and the sheet says so rather than promising it.
    let refused: std::collections::HashSet<String> =
        core.hotkeys.conflicts.all().into_iter().collect();

    // Titles by id, so a binding reads as what it runs rather than as an id.
    let titles: std::collections::HashMap<String, String> = actions
        .all()
        .into_iter()
        .map(|(id, title, _)| (id, title))
        .collect();

    let mut anywhere: Vec<(String, String, bool)> = vec![
        (
            hotkey.switcher.clone(),
            "Open the window switcher".to_string(),
            refused.contains(&hotkey.switcher),
        ),
        (
            hotkey.capture.clone(),
            "Take a screenshot".to_string(),
            refused.contains(&hotkey.capture),
        ),
        (
            hotkey.capture_screen.clone(),
            "Copy every screen".to_string(),
            refused.contains(&hotkey.capture_screen),
        ),
        (
            shot_keys.record.clone(),
            "Record screen".to_string(),
            refused.contains(&shot_keys.record),
        ),
        (
            shot_keys.last_region.clone(),
            "Capture last region".to_string(),
            refused.contains(&shot_keys.last_region),
        ),
        (
            shot_keys.text.clone(),
            "Extract text".to_string(),
            refused.contains(&shot_keys.text),
        ),
        (
            shot_keys.qr.clone(),
            "Read QR code".to_string(),
            refused.contains(&shot_keys.qr),
        ),
        (
            shot_keys.scroll.clone(),
            "Scrolling capture".to_string(),
            refused.contains(&shot_keys.scroll),
        ),
    ];

    for binding in &bindings {
        let what = match binding.action.as_str() {
            crate::bindings::PANEL => "Open the Action Panel".to_string(),
            crate::bindings::PRIMARY => "Run the first action".to_string(),
            id => titles.get(id).cloned().unwrap_or_else(|| id.to_string()),
        };
        let does = match &binding.argument {
            Some(argument) => format!("{what}: {argument}"),
            None => what,
        };
        anywhere.push((
            binding.accelerator.clone(),
            does,
            refused.contains(&binding.accelerator),
        ));
    }

    // The reference leads with the first chord that opens Flashrail; the others are listed with
    // the keys that work anywhere.
    let mut chords = hotkey.open_chords().map(str::to_string);
    let (summon, summon_refused) = if hotkey.windows_key() {
        ("Win".to_string(), false)
    } else {
        let first = chords.next().unwrap_or_default();
        let taken = refused.contains(&first);
        (first, taken)
    };
    for (at, chord) in chords.enumerate() {
        let taken = refused.contains(&chord);
        anywhere.insert(at, (chord, "Open FlashRail".to_string(), taken));
    }

    let moving: Vec<(String, String, bool)> = crate::navigation::Move::ALL
        .into_iter()
        .map(|movement| {
            (
                crate::navigation::effective(&navigation, movement),
                movement.title().to_string(),
                navigation.overrides.contains_key(&movement),
            )
        })
        .collect();

    // Every action that carries a key, from every list it can appear on, with
    // the same clash rule the panel uses. Collected by id so an action shown
    // on two kinds is one line.
    let mut acting: std::collections::BTreeMap<String, (String, String, bool, bool)> =
        std::collections::BTreeMap::new();

    for kind in crate::object::ObjectKind::ALL {
        let shown: Vec<(String, String, Option<crate::action_keys::Shortcut>)> = actions
            .describe(*kind, &keys)
            .into_iter()
            .map(|a| (a.id.to_string(), a.title.to_string(), a.shortcut))
            .collect();

        let contested: std::collections::BTreeSet<String> = crate::action_keys::conflicts(&shown)
            .into_iter()
            .map(|clash| clash.id)
            .collect();

        for (id, title, shortcut) in shown {
            let Some(shortcut) = shortcut else { continue };
            let changed = keys.overrides.contains_key(&id);
            let clash = contested.contains(&id);

            acting
                .entry(id)
                .and_modify(|line| line.3 |= clash)
                .or_insert((shortcut.chord(), title, changed, clash));
        }
    }

    let acting: Vec<(String, String, bool, bool)> = acting.into_values().collect();

    crate::keysheet::reference(&summon, summon_refused, &anywhere, &moving, &acting)
}

/// What the launcher says the first time Flashrail runs on a machine.
///
/// ## Why this reads registration rather than preferences
///
/// The first sentence of a welcome names the key that opens Flashrail. Preferences
/// hold the key that was **asked for**; `HotkeyConflicts` holds what Windows
/// **answered**, and on the machine this was written on those two have
/// disagreed at every start for weeks. Reading the settings file here would
/// open somebody's first minute with Flashrail by telling them to press a key that
/// does nothing.
///
/// ## Why `None` is not "no welcome"
///
/// Tauri creates the launcher's window before the `setup` hook that registers
/// that key, so this can be called before the answer exists. `None` then means
/// "not yet": the window asks on mount and again when Rust says the launcher
/// was opened for this, and `FirstRun` hands the welcome to whichever of those
/// arrives second.
///
/// `again` is for a welcome that is already on screen. The rows offer to fix
/// the very things the words above them describe, so coming back from Settings
/// with a working key should not leave the page still saying it is taken.
pub async fn welcome(
    core: &'static crate::core::Core,
    again: bool,
) -> Result<Option<crate::welcome::Welcome>, String> {
    let (first, prefs) = (&core.first_run, &core.prefs);

    if !first.answerable() {
        return Ok(None);
    }

    // Taken exactly once, and only when this is the question that puts a
    // welcome on screen. Refreshing one that is already up must not consume
    // anything, and must not depend on there being anything left to consume.
    if !again && !first.take() {
        return Ok(None);
    }

    let (windows_key, summon, tray, roots) = {
        let current = prefs.inner.lock().await;
        let summon: String = current
            .hotkey
            .open_chords()
            .next()
            .unwrap_or_default()
            .into();
        (
            current.hotkey.windows_key(),
            summon,
            current.general.show_in_tray,
            current.files.indexed_roots(),
        )
    };

    let conflicts: &crate::HotkeyConflicts = &core.hotkeys.conflicts;
    let summon_taken = conflicts.all().iter().any(|key| key == &summon);

    Ok(Some(crate::welcome::greeting(&crate::welcome::Facts {
        windows_key,
        summon: &summon,
        summon_taken,
        tray,
        roots: roots
            .iter()
            .map(|root| root.display().to_string())
            .collect(),
    })))
}

/// The terminal profiles this machine offers.
///
/// Asked for when the list is opened, not on a keystroke: it reads a settings
/// file and runs `wsl.exe`, and neither is work to do because somebody typed a
/// letter.
pub async fn terminal_profiles(core: &'static crate::core::Core) -> Vec<crate::terminals::Profile> {
    tokio::task::spawn_blocking(move || {
        crate::terminals::available(&|spec, tree| core.spawn_helper(spec, tree))
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
mod placing_the_settings_window {
    use super::*;

    /// A 1080p screen at 100% has a work area of about 1920x1032, less than
    /// the 1240 the window asked for, and the title bar opened off the top.
    #[test]
    fn it_fits_a_screen_smaller_than_it_wants() {
        let (w, h) = fit(SETTINGS_SIZE, (1920.0, 1032.0), SETTINGS_LEAST);

        assert!(
            w <= 1920.0 * ROOM && h <= 1032.0 * ROOM,
            "{w}x{h} does not fit"
        );
    }

    #[test]
    fn it_keeps_its_size_where_there_is_room() {
        assert_eq!(
            fit(SETTINGS_SIZE, (2560.0, 1400.0), SETTINGS_LEAST),
            SETTINGS_SIZE
        );
    }

    #[test]
    fn it_never_goes_below_its_minimum() {
        assert_eq!(
            fit((400.0, 300.0), (1280.0, 600.0), SETTINGS_LEAST),
            SETTINGS_LEAST
        );
    }

    #[test]
    fn it_fits_a_narrow_portrait_screen_without_overflowing() {
        let (w, h) = fit(SETTINGS_SIZE, (720.0, 1280.0), SETTINGS_LEAST);
        assert!(
            w <= 720.0 * ROOM && h <= 1280.0 * ROOM,
            "{w}x{h} overflowed 720x1280"
        );

        let (w2, h2) = fit(SETTINGS_SIZE, (864.0, 1536.0), SETTINGS_LEAST);
        assert!(
            w2 <= 864.0 * ROOM && h2 <= 1536.0 * ROOM,
            "{w2}x{h2} overflowed 864x1536"
        );

        let (w3, h3) = fit(SETTINGS_SIZE, (500.0, 400.0), SETTINGS_LEAST);
        assert!(
            w3 <= 500.0 * ROOM && h3 <= 400.0 * ROOM,
            "{w3}x{h3} overflowed 500x400"
        );
    }

    /// Centred, and on a second screen to the left of the first, not the
    /// first screen's coordinates.
    #[test]
    fn it_is_centred_in_the_work_area_of_its_screen() {
        assert_eq!(
            centre_in((1000, 800), (-1920, 0), (1920, 1040)),
            (-1460, 120)
        );
    }

    /// Bigger than the work area, it is pinned to the top left rather than
    /// centred off the edge, so the title bar can always be reached.
    #[test]
    fn a_window_too_big_keeps_its_title_bar_on_screen() {
        assert_eq!(centre_in((3000, 2000), (0, 0), (1920, 1040)), (0, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::{Binding, Source, PRIMARY};
    use crate::registry::{Alias, Aliases, CommandRecord};

    fn entry(id: &str, title: &str, mode: &str) -> CommandRecord {
        CommandRecord {
            tuning: Default::default(),
            id: id.into(),
            extension: "app".into(),
            extension_title: "App".into(),
            command: title.into(),
            title: title.into(),
            subtitle: String::new(),
            description: String::new(),
            mode: mode.into(),
            entrypoint: format!("C:/{title}.exe"),
            keywords: Vec::new(),
            icon: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            toggle: None,
        }
    }

    fn corpus() -> Vec<CommandRecord> {
        vec![
            entry("app:zed", "Zed", "app"),
            entry("app:code", "Visual Studio Code", "app"),
            entry("app:arc", "arc", "app"),
            entry("exe:7z", "7z.exe", "exe"),
            entry("flashrail:clipboard", "Clipboard History", "builtin"),
        ]
    }

    fn page(query: &str, mode: Option<&str>) -> IndexPage {
        rows_for(corpus().iter(), &Aliases::default(), &[], &[], query, mode)
    }

    #[test]
    fn rows_are_alphabetical_and_case_does_not_split_them() {
        // A list to find a known thing in. Ranking order would move rows
        // between visits for no reason the person browsing can see, and
        // sorting on raw bytes would file every lowercase name after Z.
        let titles: Vec<String> = page("", None).rows.into_iter().map(|r| r.title).collect();

        assert_eq!(
            titles,
            vec![
                "7z.exe",
                "arc",
                "Clipboard History",
                "Visual Studio Code",
                "Zed"
            ]
        );
    }

    #[test]
    fn the_kind_filter_and_the_text_filter_both_apply() {
        assert_eq!(page("", Some("app")).total, 3);
        assert_eq!(page("z", Some("app")).total, 1);

        // "all" is not a mode; it means do not filter by one.
        assert_eq!(page("", Some("all")).total, page("", None).total);
    }

    #[test]
    fn the_total_counts_everything_that_matched_not_what_was_sent() {
        // The window says "200 of 1,502" from this. If the total were the
        // length of the page, a list that stopped at two hundred would look
        // like two hundred was all there was.
        let many: Vec<CommandRecord> = (0..500)
            .map(|n| entry(&format!("app:{n}"), &format!("Thing {n:03}"), "app"))
            .collect();

        let page = rows_for(many.iter(), &Aliases::default(), &[], &[], "", None);

        assert_eq!(page.total, 500);
        assert_eq!(page.rows.len(), ROWS);
        assert!(page.total > page.rows.len());
    }

    #[test]
    fn a_row_carries_the_alias_the_key_and_whether_it_is_switched_off() {
        // The three ways to reach something, on one row. They were in three
        // unrelated places before, which is the whole reason for this list.
        let commands = corpus();

        let aliases = Aliases::new(&[Alias {
            alias: "code".into(),
            command: "app:code".into(),
        }]);
        let bindings = vec![Binding {
            accelerator: "Ctrl+Alt+C".into(),
            action: PRIMARY.into(),
            source: Source::Command {
                id: "app:code".into(),
            },
            replace: false,
            argument: None,
        }];
        let hidden = vec!["exe:7z".to_string()];

        let rows = rows_for(commands.iter(), &aliases, &bindings, &hidden, "", None).rows;

        let code = rows.iter().find(|r| r.id == "app:code").expect("listed");
        assert_eq!(code.alias.as_deref(), Some("code"));
        assert_eq!(code.hotkey.as_deref(), Some("Ctrl+Alt+C"));
        assert!(!code.hidden);

        let seven = rows.iter().find(|r| r.id == "exe:7z").expect("listed");
        assert!(seven.hidden, "a switched-off entry must still be listed");
        assert_eq!(seven.alias, None);
        assert_eq!(seven.hotkey, None);
    }

    #[test]
    fn a_key_bound_to_something_else_is_not_reported_on_this_row() {
        // Bindings are a flat list and most of them are not about a command
        // at all: a transform on the selection has no command id. Reading the
        // wrong one would show a key on a row that does not have it.
        let commands = corpus();
        let bindings = vec![
            Binding {
                accelerator: "Ctrl+Alt+U".into(),
                action: "flashrail.text.upper".into(),
                source: Source::Selection,
                replace: true,
                argument: None,
            },
            Binding {
                accelerator: "Ctrl+Alt+Z".into(),
                action: PRIMARY.into(),
                source: Source::Command {
                    id: "app:zed".into(),
                },
                replace: false,
                argument: None,
            },
        ];

        let rows = rows_for(
            commands.iter(),
            &Aliases::default(),
            &bindings,
            &[],
            "",
            None,
        )
        .rows;

        assert_eq!(
            rows.iter()
                .find(|r| r.id == "app:zed")
                .unwrap()
                .hotkey
                .as_deref(),
            Some("Ctrl+Alt+Z")
        );
        assert!(
            rows.iter().all(|r| r.hotkey.is_none() || r.id == "app:zed"),
            "a selection binding was attributed to a row"
        );
    }

    #[test]
    fn a_switched_off_entry_is_still_in_the_list() {
        // It has to stay findable, or switching it back on means remembering
        // that it existed. The launcher hides it; this list does not.
        let commands = corpus();
        let hidden = vec!["app:zed".to_string()];

        let rows = rows_for(commands.iter(), &Aliases::default(), &[], &hidden, "", None).rows;

        let zed = rows
            .iter()
            .find(|r| r.id == "app:zed")
            .expect("still listed");
        assert!(zed.hidden);
    }
}

/// Every chord that moves around the launcher, and what it means.
///
/// Resolved in Rust so the settings screen and the key handler cannot hold two
/// opinions about what Ctrl+N does. The window normalises a key event into one
/// chord string and looks it up, rather than testing eleven movements against
/// every press.
pub async fn navigation_chords(
    core: &'static crate::core::Core,
) -> Result<std::collections::BTreeMap<String, crate::navigation::Move>, String> {
    let navigation = core.prefs.inner.lock().await.navigation.clone();
    Ok(crate::navigation::chords(&navigation))
}

/// What each movement resolves to, for the settings rows.
pub async fn navigation_keys(
    core: &'static crate::core::Core,
) -> Result<Vec<NavigationKey>, String> {
    let navigation = core.prefs.inner.lock().await.navigation.clone();

    Ok(crate::navigation::Move::ALL
        .into_iter()
        .map(|movement| NavigationKey {
            id: movement,
            title: movement.title(),
            chord: crate::navigation::effective(&navigation, movement),
            overridden: navigation.overrides.contains_key(&movement),
        })
        .collect())
}

/// One movement, as a settings row shows it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationKey {
    pub id: crate::navigation::Move,
    pub title: &'static str,
    /// What actually happens, not what was preferred. See `navigation::effective`.
    pub chord: String,
    /// Whether this was set by hand rather than coming from the preset.
    pub overridden: bool,
}

/// Every action a key can be given, and the key it has.
///
/// Built from the same registry the action panel and Enter use, so a transform
/// added in Rust becomes bindable without this file or the panel changing.
///
/// **The conflict is worked out here, not on screen.** Whether two chords
/// clash depends on which actions appear together, and that is an answer only
/// the registry has: Copy Path and Close Window can share a key because a file
/// and a window are never the same row. The panel draws what this says.
pub async fn action_shortcuts(
    core: &'static crate::core::Core,
) -> Result<Vec<ActionShortcut>, String> {
    let actions = &core.actions;
    let keys = core.prefs.inner.lock().await.action_keys.clone();

    // Every clash, from every list an action can appear on. An action shown on
    // two kinds is contested if it is contested on either of them.
    let mut clashes: std::collections::BTreeMap<String, crate::action_keys::Conflict> =
        std::collections::BTreeMap::new();

    // The first kind each action applies to, in `ALL`'s order. That is the
    // group the panel files it under: an action on files and folders is a file
    // action, and a hundred rows in one alphabet was a list nobody could scan.
    let mut first_kind: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for (position, kind) in crate::object::ObjectKind::ALL.iter().enumerate() {
        let shown: Vec<(String, String, Option<crate::action_keys::Shortcut>)> = actions
            .describe(*kind, &keys)
            .into_iter()
            .map(|a| (a.id.to_string(), a.title.to_string(), a.shortcut))
            .collect();

        for (id, _, _) in &shown {
            first_kind.entry(id.clone()).or_insert(position);
        }

        for clash in crate::action_keys::conflicts(&shown) {
            clashes.entry(clash.id.clone()).or_insert(clash);
        }
    }

    let mut rows: Vec<(usize, ActionShortcut)> = actions
        .all()
        .into_iter()
        .map(|(id, title, default)| {
            let shortcut = crate::action_keys::effective(&keys, &id, default);
            let position = first_kind.get(&id).copied().unwrap_or(usize::MAX);
            let group = crate::object::ObjectKind::ALL
                .get(position)
                .map(|kind| kind.plural())
                .unwrap_or("Everything else");

            (
                position,
                ActionShortcut {
                    overridden: keys.overrides.contains_key(&id),
                    contested: clashes.get(&id).map(|c| c.other.clone()),
                    chord: shortcut.map(|s| s.chord()).unwrap_or_default(),
                    group,
                    id,
                    title,
                },
            )
        })
        .collect();

    // By group in the order the kinds are declared, then alphabetical inside
    // one: registration order is an implementation detail and this is a list
    // somebody scans for a name.
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.title.cmp(&b.1.title)));
    Ok(rows.into_iter().map(|(_, row)| row).collect())
}

/// One action, as a settings row shows it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionShortcut {
    pub id: String,
    pub title: String,
    /// The accelerator, or empty for an action with no key.
    pub chord: String,
    /// Whether this was set by hand rather than shipped.
    pub overridden: bool,
    /// The other action that wants this chord and gets it, when there is one.
    pub contested: Option<String>,
    /// The heading the panel files this under: the first kind it applies to.
    pub group: &'static str,
}

/// The skin tones, each shown as a hand rather than named.
///
/// Built in Rust because the swatch is the emoji itself and the set of tones
/// is a fact about Unicode, not about the window. Naming them in words is both
/// awkward and less clear than the thing: nobody picks "medium-light" off a
/// list, they pick the one that looks right.
pub async fn emoji_tones() -> Vec<ToneChoice> {
    crate::emoji::Tone::ALL
        .into_iter()
        .map(|tone| ToneChoice {
            id: tone,
            swatch: tone.swatch(),
        })
        .collect()
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToneChoice {
    pub id: crate::emoji::Tone,
    pub swatch: String,
}

/// What an import of a settings file did, in the words the window shows.
///
/// An IPC shape rather than a domain one, because it gathers three separate
/// answers that never travel together anywhere else: what happened to the
/// preferences, and what happened to the snippet and quicklink stores when the
/// file turned out to be a `.rayconfig` carrying those instead.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    /// What the file turned out to be, said the way somebody would say it.
    pub read_as: String,
    /// The settings sections the file had something to say about.
    pub sections: Vec<String>,
    /// Credentials the file did not carry, so the ones already here were kept.
    pub kept_keys: usize,
    pub snippets: Option<snippets::transfer::Summary>,
    pub quicklinks: Option<crate::quicklinks::transfer::Summary>,
}

/// Writes every setting to a file, with every credential left out.
///
/// The dialog runs in Rust rather than in the window, which is why nothing in
/// `capabilities/file-picker.json` grants a save: a window that could choose
/// where to write is a window that could be talked into writing somewhere.
pub async fn export_preferences(
    core: &'static crate::core::Core,
) -> Result<Option<String>, String> {
    let text = {
        let prefs = core.prefs.inner.lock().await;
        preferences_transfer::to_json(&prefs)?
    };

    let chosen = crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::save_file(
            "Export settings",
            "flashrail-settings.json",
            "Settings",
            &["json"],
        ),
        crate::pickers::Back::Stay,
    )
    .await
    .path();

    // Nothing chosen is not a failure. Somebody opened the dialog and changed
    // their mind, which is an ordinary thing to do and needs no message.
    let Some(path) = chosen else {
        return Ok(None);
    };

    std::fs::write(&path, text).map_err(|err| format!("could not write that file: {err}"))?;

    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Reads a settings file of any kind Flashrail understands, over what is here now.
///
/// **Every way this can fail leaves the settings exactly as they were.** The
/// file is read, folded and turned into a whole `Preferences` before anything
/// is saved, so a truncated file, a file from a newer build and a file that is
/// not settings at all all end at a message with nothing written. Saving then
/// goes through `set_preferences`, so an imported hotkey is rebound and an
/// imported source list is rescanned, exactly as if it had been typed.
pub async fn import_preferences(
    core: &'static crate::core::Core,
) -> Result<Option<Imported>, String> {
    let chosen = crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::pick_file(
            "Import settings",
            "Settings a launcher wrote",
            &["json", "rayconfig", "zip"],
        ),
        crate::pickers::Back::Stay,
    )
    .await
    .path();

    let Some(path) = chosen else {
        return Ok(None);
    };

    let bytes = std::fs::read(&path).map_err(|err| format!("could not read that file: {err}"))?;

    let (patch, read_as) = match preferences_transfer::kind(&bytes) {
        // Its own return rather than a patch, because what a Raycast export
        // has that Flashrail can use are snippets and quicklinks, which live in
        // their own stores and not in the preferences.
        preferences_transfer::Kind::Archive => return from_rayconfig(core, &bytes).map(Some),
        preferences_transfer::Kind::PowerToysRun => (
            power_toys(&path, &bytes)?,
            "PowerToys Run's settings".to_string(),
        ),
        preferences_transfer::Kind::Json => (
            preferences_transfer::from_json(&String::from_utf8_lossy(&bytes))?,
            "a Flashrail settings file".to_string(),
        ),
    };

    let previous = core.prefs.inner.lock().await.clone();
    let (next, summary) = preferences_transfer::apply(&previous, &patch)?;

    // Through the ordinary save, so everything a settings change has to do
    // happens: the hotkey is rebound, the tray appears, the index is told what
    // changed and every window hears about it. A second write path here would
    // be a second place to forget one of those.
    set_preferences(core, next).await?;

    Ok(Some(Imported {
        read_as,
        sections: summary.sections,
        kept_keys: summary.kept_keys,
        ..Imported::default()
    }))
}

/// PowerToys Run's settings together with the plugin files beside them.
///
/// The plugin folders sit next to the settings file that was chosen, so they
/// are found rather than asked for: nobody should have to pick four files to
/// import one launcher. A plugin that has never run has no file, which is
/// ordinary and reads as "PowerToys said nothing about that".
fn power_toys(path: &std::path::Path, bytes: &[u8]) -> Result<serde_json::Value, String> {
    let beside = |plugin: &str, file: &str| {
        path.parent()
            .map(|folder| folder.join("Plugins").join(plugin).join(file))
            .and_then(|found| std::fs::read_to_string(found).ok())
    };

    let programs = beside("Microsoft.Plugin.Program", "ProgramPluginSettings.json");
    let folders = beside("Microsoft.Plugin.Folder", "FolderSettings.json");

    preferences_transfer::from_power_toys(&preferences_transfer::PowerToys {
        settings: &String::from_utf8_lossy(bytes),
        programs: programs.as_deref(),
        folders: folders.as_deref(),
    })
}

/// The snippets and quicklinks out of a `.rayconfig`, folded into the stores.
///
/// Additive, through the same `merge` an ordinary snippet or quicklink import
/// uses, so importing the same archive twice does not leave two of everything
/// and nothing already here is lost. Nothing about the preferences: see
/// `preferences_transfer::RayConfig` for why that half is deliberately empty.
fn from_rayconfig(core: &'static crate::core::Core, bytes: &[u8]) -> Result<Imported, String> {
    let found = preferences_transfer::from_rayconfig(bytes)?;

    let mut done = Imported {
        read_as: "a Raycast export".to_string(),
        ..Imported::default()
    };

    if !found.snippets.is_empty() {
        let file = snippets::store::path(core);
        let (merged, summary) = snippets::transfer::merge(
            &snippets::store::load(&file),
            found.snippets,
            crate::state::now_seconds(),
        );

        snippets::store::save(&file, &merged).map_err(|err| err.to_string())?;
        crate::reload_snippets(core);
        done.snippets = Some(summary);
    }

    if !found.quicklinks.is_empty() {
        let file = crate::quicklinks::store::path(&crate::quicklinks::store::data_dir(core));
        let (merged, summary) = crate::quicklinks::transfer::merge(
            &crate::quicklinks::store::load(&file),
            found.quicklinks,
            crate::state::now_seconds(),
        );

        crate::quicklinks::store::save(&file, &merged).map_err(|err| err.to_string())?;
        crate::reload_quicklinks(core);
        done.quicklinks = Some(summary);
    }

    Ok(done)
}

/// Puts one settings panel back to what it shipped with.
///
/// One panel, and the sections it owns are named in
/// `preferences_transfer::PANELS` rather than assigned here, so a reset cannot
/// reach the panel next to it. Saved through `set_preferences` for the reason
/// an import is: everything a settings change has to do still has to happen.
pub async fn reset_panel(core: &'static crate::core::Core, panel: String) -> Result<(), String> {
    let next = {
        let prefs = core.prefs.inner.lock().await;
        preferences_transfer::reset(&prefs, &panel)?
    };

    set_preferences(core, next).await
}

/// The panels that have something of their own to reset.
///
/// Asked of Rust rather than listed in the window, so the button appears
/// exactly where `reset_panel` would do something. A panel with nothing to
/// reset showing a Reset button is a promise the backend then refuses.
pub async fn resettable_panels() -> Vec<&'static str> {
    preferences_transfer::PANELS
        .iter()
        .map(|panel| panel.id)
        .collect()
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn merge_preferences_preserves_untouched_concurrent_changes() {
        let base = preferences::Preferences::default();

        // Settings toggled general.notes while untouched aliases/hidden/hotkey remain at base.
        let mut local = base.clone();
        local.general.notes = true;

        // Meanwhile core received an alias, a hidden command, and a theme switch.
        let mut authoritative = base.clone();
        authoritative.aliases.push(crate::registry::Alias {
            command: "calc".to_string(),
            alias: "c".to_string(),
        });
        authoritative.sources.hidden.push("noise.cmd".to_string());
        authoritative.appearance.theme = preferences::Theme::FrostLight;

        let merged = merge_preferences(&base, &local, &authoritative);
        assert!(merged.general.notes, "local toggle change is preserved");
        assert_eq!(merged.aliases.len(), 1, "concurrent alias is preserved");
        assert_eq!(merged.aliases[0].alias, "c");
        assert_eq!(
            merged.sources.hidden,
            vec!["noise.cmd".to_string()],
            "concurrent hidden command is preserved"
        );
        assert_eq!(
            merged.appearance.theme,
            preferences::Theme::FrostLight,
            "concurrent theme change is preserved"
        );
    }

    #[test]
    fn merge_keeps_an_outside_capture_change_and_an_editor_capture_change() {
        let base = preferences::Preferences::default();

        let mut local = base.clone();
        local.screenshot.capture.marker_opacity = 120;

        let mut authoritative = base.clone();
        authoritative.screenshot.capture.confirm_on_close = true;

        let merged = merge_preferences(&base, &local, &authoritative);
        assert_eq!(
            merged.screenshot.capture.marker_opacity, 120,
            "the editor's change is kept"
        );
        assert!(
            merged.screenshot.capture.confirm_on_close,
            "the concurrent outside change is kept"
        );
    }

    #[test]
    fn an_editor_patch_keeps_a_concurrent_confirm_on_close_change() {
        let held_at_open = preferences::Preferences::default();
        let base = held_at_open.screenshot.clone();

        let mut next = base.clone();
        next.capture.last_tool = "Arrow".to_string();

        let mut held_now = held_at_open.clone();
        held_now.screenshot.capture.confirm_on_close = true;

        let (from, to) = editor_pair(&held_now, base, next);
        let merged = merge_preferences(&from, &to, &held_now);
        assert_eq!(merged.screenshot.capture.last_tool, "Arrow");
        assert!(merged.screenshot.capture.confirm_on_close);
    }

    #[test]
    fn an_editor_patch_that_changes_nothing_leaves_the_held_preferences_alone() {
        let mut held = preferences::Preferences::default();
        held.screenshot.capture.confirm_on_close = true;
        held.general.notes = true;
        let base = preferences::Preferences::default().screenshot;

        let (from, to) = editor_pair(&held, base.clone(), base);
        let merged = merge_preferences(&from, &to, &held);
        assert!(merged.screenshot.capture.confirm_on_close);
        assert!(merged.general.notes);
    }

    #[test]
    fn merge_keeps_both_sides_of_every_skipped_member() {
        let base = preferences::Preferences::default();

        let mut local = base.clone();
        local.screenshot.folders.save_directory = "C:\\Shots".to_string();
        local.screenshot.hotkeys.scroll = "Ctrl+Shift+S".to_string();

        let mut authoritative = base.clone();
        authoritative.screenshot.folders.recordings_directory = "C:\\Clips".to_string();
        authoritative.screenshot.hotkeys.record = "Ctrl+Shift+R".to_string();

        let merged = merge_preferences(&base, &local, &authoritative);
        assert_eq!(merged.screenshot.folders.save_directory, "C:\\Shots");
        assert_eq!(merged.screenshot.folders.recordings_directory, "C:\\Clips");
        assert_eq!(merged.screenshot.hotkeys.scroll, "Ctrl+Shift+S");
        assert_eq!(merged.screenshot.hotkeys.record, "Ctrl+Shift+R");
    }

    #[test]
    fn skipped_member_list_names_every_skip_serializing_if_member_of_screenshot() {
        let source = include_str!("../preferences.rs");
        let start = source
            .find("pub struct Screenshot {")
            .expect("Screenshot struct is in preferences.rs");
        let body = &source[start..];
        let end = body.find("\n}").expect("Screenshot struct closes");

        let mut found = Vec::new();
        let mut skipping = false;
        for line in body[..end].lines() {
            let line = line.trim();
            if line.contains("skip_serializing_if") {
                skipping = true;
            } else if skipping && line.starts_with("pub ") {
                let name = line["pub ".len()..].split(':').next().unwrap_or("").trim();
                let mut camel = String::new();
                for (index, part) in name.split('_').enumerate() {
                    if index == 0 {
                        camel.push_str(part);
                    } else {
                        let mut chars = part.chars();
                        if let Some(first) = chars.next() {
                            camel.push(first.to_ascii_uppercase());
                            camel.push_str(chars.as_str());
                        }
                    }
                }
                found.push(camel);
                skipping = false;
            }
        }

        let mut listed: Vec<String> = SKIPPED_WHEN_DEFAULT.iter().map(|k| k.to_string()).collect();
        found.sort();
        listed.sort();
        assert_eq!(found, listed);
        assert_eq!(skipped_defaults().len(), SKIPPED_WHEN_DEFAULT.len());
    }

    #[test]
    fn toggling_keep_recent_off_calls_recent_set_enabled_and_wipes_disk() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().expect("tempdir");
        let shell = Arc::new(crate::presenter::FakeShell::new());
        let platform = Arc::new(crate::platform::FakePlatform::new());
        let startup = Arc::new(crate::startup::FakeStartup::new());
        let paths = crate::paths::Paths::new(
            dir.path().to_path_buf(),
            crate::paths::Install::Development,
            dir.path(),
            &crate::paths::workspace_root(),
        );
        let core = crate::core::Core::build(
            crate::core::Config { paths, startup },
            shell,
            platform,
        )
        .expect("core builds");
        core.expander.forbid_real_hook(true);

        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 40, 60, 255]));
        core.recent.write(core, 1, img).expect("recent write");
        let before = core.recent.load_entries(core).expect("load before");
        assert_eq!(before.len(), 1);
        assert!(core.recent.is_enabled());
        let recent_dir = dir.path().join("recent");
        assert!(
            std::fs::read_dir(&recent_dir)
                .expect("recent dir exists")
                .next()
                .is_some(),
            "recent capture files must exist before disabling"
        );

        let mut next = core
            .threads
            .handle()
            .block_on(async { core.prefs.inner.lock().await.clone() });
        next.hotkey.open.clear();
        next.hotkey.switcher.clear();
        next.hotkey.capture.clear();
        next.hotkey.capture_screen.clear();
        next.bindings.clear();
        next.snippets.expand_keywords = false;
        next.taps = preferences::Taps::default();
        next.hyper.key = None;
        next.screenshot.capture.keep_recent = false;

        core.threads
            .handle()
            .block_on(set_preferences(core, next.clone()))
            .expect("disable keep_recent");

        let after = core.recent.load_entries(core).expect("load after");
        assert!(!core.recent.is_enabled());
        assert!(after.is_empty(), "disabling keep_recent wipes entries");
        let remaining_pngs = std::fs::read_dir(&recent_dir)
            .map(|rd| rd.filter_map(Result::ok).count())
            .unwrap_or(0);
        assert_eq!(remaining_pngs, 0, "disabling keep_recent wipes disk folder");

        next.screenshot.capture.keep_recent = true;
        core.threads
            .handle()
            .block_on(set_preferences(core, next))
            .expect("re-enable keep_recent");
        let _ = core.recent.load_entries(core).expect("sync re-enable");
        assert!(core.recent.is_enabled());

        core.workers.close_all();
        let report = core.threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
    }
}
