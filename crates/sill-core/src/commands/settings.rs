//! Reading and writing Sill's own preferences, and the window that edits them.

use crate::{
    apply_autostart, apply_dictation, apply_tray, apply_window_size, rebind_capture, rebind_summon,
    rebind_switcher, same_dictation,
};

use tauri::{AppHandle, Emitter, Manager, State};

use crate::state::PrefsState;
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
fn convert_clipboard_pictures(app: &AppHandle, history: &clipboard::monitor::Clipboard, on: bool) {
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
            crate::status::resolved(crate::core::of(app), LOCK_TROUBLE);
        }
        Ok((_, failed)) => crate::status::report(
            crate::core::of(app),
            LOCK_TROUBLE,
            format!(
                "{failed} pictures in the clipboard history were copied under a different \
                 Windows account and could not be changed. They are still there and still \
                 unreadable from this one."
            ),
            Some("clipboard"),
        ),
        Err(err) => crate::status::report(
            crate::core::of(app),
            LOCK_TROUBLE,
            format!("Sill could not change how stored pictures are kept: {err}"),
            Some("clipboard"),
        ),
    }
}

/// The preferences were saved: the whole set, as saved.
pub struct PreferencesChanged;

impl crate::bus::Event for PreferencesChanged {
    const NAME: &'static str = "sill://preferences-changed";
    type Payload = preferences::Preferences;
}

#[tauri::command]
pub(crate) async fn get_preferences(
    state: State<'_, PrefsState>,
) -> Result<preferences::Preferences, String> {
    Ok(state.inner.lock().await.clone())
}

/// Saves preferences and applies whatever can change without a restart.
///
/// The hotkey and the backdrop take effect immediately; source and file search
/// changes are read on the next query or scan. Anything needing a restart says
/// so in the UI rather than pretending.
#[tauri::command]
pub(crate) async fn set_preferences(
    app: AppHandle,
    state: State<'_, PrefsState>,
    prefs: preferences::Preferences,
) -> Result<(), String> {
    let previous = {
        let mut current = state.inner.lock().await;
        let previous = current.clone();
        *current = prefs.clone();
        previous
    };

    prefs.save(&state.path).map_err(|e| e.to_string())?;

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
        let _ = tauri::async_runtime::spawn_blocking(move || {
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
    {
        apply_window_size(&app, &prefs.appearance);
    }

    if previous.general.open_at_login != prefs.general.open_at_login {
        apply_autostart(&app, prefs.general.open_at_login);
    }

    if previous.general.show_in_tray != prefs.general.show_in_tray {
        apply_tray(&app, prefs.general.show_in_tray);
    }

    // Unconditionally, unlike its neighbours. It is one relaxed store, and a
    // comparison to save it would be the more expensive of the two.
    crate::log::set_level(crate::log_level(prefs.general.detailed_log));

    if let Some(expander) = app.try_state::<snippets::expander::Expander>() {
        expander.set_enabled(prefs.snippets.expand_keywords);
        expander.set_tap_binding(crate::tap_binding(&prefs.taps));
        expander.set_hyper(prefs.hyper.key);
        // Every global hotkey goes through the hook first; see hotkeys.rs.
        expander.set_hotkeys(crate::hotkeys::from_prefs(&prefs));

        // Switched off means taken out, not told to ignore everything. A
        // low-level keyboard hook is called for every keystroke on the
        // machine, in every application; staying in that path in order to do
        // nothing is exactly the cost rule 23 refuses.
        //
        // Several features share the hook now, so the question is whether any
        // wants it. Asked of the expander, which is the one place that knows,
        // rather than of the preferences here and again at startup.
        if expander.wanted() {
            snippets::expander::watch(&app, &expander);
        } else {
            snippets::expander::stop(&expander);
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
    app.state::<crate::privacy::Privacy>()
        .set(prefs.privacy.paused);
    crate::privacy::report(&app, prefs.privacy.paused);

    if let Some(history) = app.try_state::<clipboard::monitor::Clipboard>() {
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
            convert_clipboard_pictures(&app, &history, prefs.clipboard.encrypt_images);
        }

        // Switched off means stopped. The watcher owns a thread and a hidden
        // window and is woken by every copy on the machine, whether or not it
        // does anything with what it sees. Private mode arrives through the
        // same derivation rather than as a second condition here, so there is
        // one answer to "is the clipboard recording" rather than two.
        if crate::privacy::clipboard_rules(&prefs).enabled {
            clipboard::monitor::watch(crate::core::of(&app));
        } else {
            clipboard::monitor::stop(&history);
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
            &app,
            &crate::privacy::dictation_settings(&prefs),
            prefs.privacy.paused,
        );
    }

    if previous.aliases != prefs.aliases {
        // Rebuilt rather than reloaded per query. Ranking asks about aliases
        // once per candidate on every keystroke.
        let aliases = crate::registry::Aliases::new(&prefs.aliases);
        app.state::<crate::state::RegistryState>()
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
        crate::readopt_commands(&app).await;
    }

    if previous.bindings != prefs.bindings {
        crate::bindings::apply(&app, &previous.bindings, &prefs.bindings);
    }

    if previous.hotkey.summon != prefs.hotkey.summon {
        rebind_summon(&app, &previous.hotkey.summon, &prefs.hotkey.summon);
    }

    if previous.hotkey.switcher != prefs.hotkey.switcher {
        rebind_switcher(&app, &previous.hotkey.switcher, &prefs.hotkey.switcher);
    }

    if previous.hotkey.capture != prefs.hotkey.capture {
        rebind_capture(&app, &previous.hotkey.capture, &prefs.hotkey.capture, false);
    }

    if previous.hotkey.capture_screen != prefs.hotkey.capture_screen {
        rebind_capture(
            &app,
            &previous.hotkey.capture_screen,
            &prefs.hotkey.capture_screen,
            true,
        );
    }

    // Read on every summon rather than at startup, so moving this takes the
    // launcher to the other screen now.
    if let Some(placement) = app.try_state::<crate::placement::Placement>() {
        placement.set(prefs.appearance.summon_on);
    }

    // Read when focus is lost rather than wired once, so this one takes
    // effect now instead of at the next start. The only writer of the
    // setting; see `summon::DismissOnBlur`.
    crate::core::of(&app)
        .dismiss_on_blur
        .set(prefs.hotkey.dismiss_on_blur);

    // The theme belongs in this condition, not only in the call: the acrylic
    // sheet is tinted from the theme's canvas colour (see `Theme::tint`), so
    // picking a theme whose canvas differs has to re-apply the sheet. Left
    // out, switching between a dark theme and the light one would repaint the
    // page and leave the desktop still blurred through the old colour, which
    // reads as the window having a wrongly coloured halo until the next
    // restart.
    if previous.appearance.backdrop != prefs.appearance.backdrop
        || previous.appearance.tint_alpha != prefs.appearance.tint_alpha
        || previous.appearance.theme.tint() != prefs.appearance.theme.tint()
    {
        crate::apply_backdrops(
            &app,
            prefs.appearance.backdrop,
            prefs.appearance.tint_alpha,
            prefs.appearance.theme,
        );
    }

    // Everything that decides what is *in* the index, rather than how the
    // index is drawn. Each of these used to be read once and never again, so
    // the panel said one thing and search did another until a rebuild or a
    // restart. Compared rather than applied unconditionally: a scan is a
    // PowerShell round trip and every shortcut on the machine, and the
    // appearance slider must not pay for it.
    let redo = preferences::Redo::between(&previous, &prefs);

    if redo.sources {
        crate::reload_index(&app);
    }

    if redo.scripts {
        crate::reload_scripts(&app);
    }

    if let Some(roots) = redo.file_roots {
        // The watcher first and then the walk, which is what `index_folder`
        // does for the drive switches beside this list. Moving the watcher
        // matters as much as the rebuild: left where it was it would go on
        // waking the index for a folder nobody asked about, and say nothing
        // about the folder somebody just named.
        if let (Some(catalog), Some(watching)) = (
            app.try_state::<crate::state::CatalogState>(),
            app.try_state::<crate::state::Watching>(),
        ) {
            let threads = &crate::core::of(&app).threads;
            watching.re_root(threads, catalog.inner().clone(), roots.clone());
            catalog.rebuild(threads, roots);
        }
    }

    // The launcher window re-reads whatever it renders from.
    crate::core::of(&app)
        .bus
        .publish::<PreferencesChanged>(prefs);
    Ok(())
}

/// Remembers what the screenshot editor was last drawing with.
///
/// Its own command rather than `set_preferences`, for two reasons. The editor
/// holds five fields and not a whole settings object, so handing one back
/// would write over anything the settings window changed while the editor was
/// open. And these four are the only preferences no panel displays: nothing
/// renders from them, so unlike every other settings change this one has
/// nobody to tell, and `sill://preferences-changed` would wake four windows
/// to re-read a value none of them draws.
///
/// `tip` is not checked against a list of heads. Which heads exist is decided
/// in `markup.ts`, and the drawing falls back to the default for a name it
/// does not know, so a copy of that list here would be a second place to
/// forget and would buy nothing the drawing does not already do.
///
/// The editor is the only thing that writes these and the only thing that
/// reads them, which is what makes a command this narrow the honest shape.
#[tauri::command]
pub(crate) async fn set_markup_defaults(
    state: State<'_, PrefsState>,
    tool: String,
    colour: String,
    weight: u32,
    fill: bool,
    tip: String,
) -> Result<(), String> {
    // Mutated under the lock and saved outside it, as `set_preferences` does:
    // the save is a blocking file write and nothing else should wait on it.
    let snapshot = {
        let mut prefs = state.inner.lock().await;
        prefs.screenshot.tool = tool;
        prefs.screenshot.colour = colour;
        prefs.screenshot.weight = weight;
        prefs.screenshot.fill = fill;
        prefs.screenshot.tip = tip;
        prefs.clone()
    };

    snapshot.save(&state.path).map_err(|e| e.to_string())
}

/// The size the settings window asks for, in logical pixels.
///
/// What Raycast opens its settings at, measured on a 2560x1440 display at
/// 100%: about two thirds of the width and most of the height. A settings
/// window is read slowly and wants air; 1180x800 read as cramped beside it.
const SETTINGS_SIZE: (f64, f64) = (1740.0, 1240.0);

/// The smallest it may be: where the right pane starts reading as a column.
const SETTINGS_LEAST: (f64, f64) = (940.0, 620.0);

/// The share of the work area the window may take at most.
const ROOM: f64 = 0.92;

/// The screen a window is about to open on, as far as placing it needs.
struct Screen {
    /// The work area in logical pixels, for sizing.
    work_logical: (f64, f64),
    /// The work area in physical pixels, for placing.
    work_origin: (i32, i32),
    work_size: (u32, u32),
}

/// The monitor under the cursor, which is where somebody is looking.
fn settings_screen(app: &AppHandle) -> Option<Screen> {
    let cursor = app.cursor_position().ok()?;
    let monitor = app
        .monitor_from_point(cursor.x, cursor.y)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten())?;

    let area = monitor.work_area();
    let scale = monitor.scale_factor().max(0.1);

    Some(Screen {
        work_logical: (area.size.width as f64 / scale, area.size.height as f64 / scale),
        work_origin: (area.position.x, area.position.y),
        work_size: (area.size.width, area.size.height),
    })
}

/**
The size a window gets on a screen: what it wants, if the screen has room.

1740x1240 is a comfortable size on a 1440p monitor and taller than the whole
work area of a 1080p one, or of a laptop at 125% or 150%. There the window
opened with its title bar above the top of the screen, and it has no Escape, so
nothing could move or close it but Alt+F4. Capped at `ROOM` of the work area,
and never below the minimum the window declares anyway.
*/
fn fit(wanted: (f64, f64), work: (f64, f64), least: (f64, f64)) -> (f64, f64) {
    (
        wanted.0.min(work.0 * ROOM).max(least.0),
        wanted.1.min(work.1 * ROOM).max(least.1),
    )
}

/// Where a window of this outer size sits, centred in a work area, with its
/// top left never outside it. Physical pixels throughout.
fn centre_in(outer: (u32, u32), origin: (i32, i32), work: (u32, u32)) -> (i32, i32) {
    let spare_x = (work.0 as i64 - outer.0 as i64).max(0) / 2;
    let spare_y = (work.1 as i64 - outer.1 as i64).max(0) / 2;

    (origin.0 + spare_x as i32, origin.1 + spare_y as i32)
}

/// Opens the settings window, creating it the first time.
///
/// A separate window rather than a view inside the launcher: settings are read
/// and edited slowly, while the launcher is built to disappear the moment it
/// loses focus.
#[tauri::command]
pub(crate) async fn open_settings(app: AppHandle, section: Option<String>) -> Result<(), String> {
    // A section is carried in the query so a deep link lands where it means
    // to. Without it "About" would open settings at whatever was last shown.
    let route = match section.as_deref() {
        Some(name) if !name.is_empty() => format!("settings?section={name}"),
        _ => "settings".to_string(),
    };

    if let Some(existing) = app.get_webview_window("settings") {
        // Unminimised first: `show` on a minimised window leaves it minimised,
        // so asking for settings again did nothing visible.
        let _ = existing.unminimize();
        crate::sleep::wake(&existing);
        let _ = existing.show();
        let _ = existing.set_focus();
        if let Some(name) = section {
            let _ = existing.emit("sill://settings-section", name);
        }
        summon::forget_foreground();
        return Ok(());
    }

    let screen = settings_screen(&app);
    let (width, height) = match &screen {
        Some(one) => fit(SETTINGS_SIZE, one.work_logical, SETTINGS_LEAST),
        None => SETTINGS_SIZE,
    };

    let window =
        tauri::WebviewWindowBuilder::new(&app, "settings", tauri::WebviewUrl::App(route.into()))
            .title("Settings")
            // See `SETTINGS_SIZE`, and `fit` for why it is not simply that.
            .inner_size(width, height)
            .min_inner_size(SETTINGS_LEAST.0, SETTINGS_LEAST.1)
            .resizable(true)
            // Frameless and transparent, so the page draws its own title bar and the
            // same glass the launcher uses. A default title bar next to a glass body
            // looks like two different applications.
            .decorations(false)
            .transparent(true)
            .center()
            /*
             * Built hidden, and shown by the page once it has drawn.
             *
             * Tauri shows a window as soon as it is built, so the frame
             * appeared and then sat empty until SvelteKit had loaded, hydrated
             * and painted. On a debug build behind a dev server that is most
             * of a second of blank glass, and it is the first thing anybody
             * sees of the settings window.
             *
             * `focused(false)` goes with `visible(false)` for the reason
             * `lazy_windows` writes down: a window created focused and
             * invisible takes the foreground from whatever somebody was in,
             * which is a bug that cost a session in August. The page takes
             * focus when it takes visibility, together, in `ready`.
             */
            .visible(false)
            .focused(false)
            .build()
            .map_err(|e| e.to_string())?;
    crate::webchrome::quiet(&window);
    // So the key recorder can take Alt+Space. See `system_menu`.
    crate::system_menu::decline_alt_space(&window);

    // On the screen the cursor is on, inside the part of it the taskbar
    // leaves. `center` above uses whichever monitor the window was created
    // on and the whole of it, which on a laptop put the title bar above the
    // top of the screen, where nothing can drag it back.
    if let Some(one) = &screen {
        if let Ok(outer) = window.outer_size() {
            let (x, y) = centre_in((outer.width, outer.height), one.work_origin, one.work_size);
            let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
        }
    }

    // The launcher must not hand the screen back to whatever was in front
    // before it. See the same note in `open_ask`.
    summon::forget_foreground();

    let appearance = {
        let prefs = app.state::<PrefsState>();
        let guard = prefs.inner.lock().await;
        (
            guard.appearance.backdrop,
            guard.appearance.tint_alpha,
            guard.appearance.theme,
        )
    };

    summon::apply_backdrop(&window, appearance.0, appearance.1, appearance.2);

    Ok(())
}

/// Sill's own settings, for the settings window's filter box.
///
/// Read from the same catalogue the launcher searches, so the two can never
/// disagree about what exists or which panel it is in.
#[tauri::command]
pub(crate) fn list_own_settings() -> Vec<settings_index::Setting> {
    settings_index::SETTINGS.to_vec()
}

/// Accelerators another application already owns.
///
/// Read by the settings window so a key that could not be bound says so, in
/// the row that set it, rather than working silently in the log and nowhere
/// else. Windows does not say which application took it, so neither does this.
#[tauri::command]
pub(crate) async fn hotkey_conflicts(app: AppHandle) -> Vec<String> {
    app.try_state::<crate::HotkeyConflicts>()
        .map(|conflicts| conflicts.all())
        .unwrap_or_default()
}

/// Everything Sill is quietly not doing.
///
/// Read by the settings window, which is the surface with room to say what is
/// wrong and where to fix it. The tray only ever gets a line.
#[tauri::command]
pub(crate) async fn status_troubles(app: AppHandle) -> Vec<crate::status::Trouble> {
    app.try_state::<crate::status::Status>()
        .map(|status| status.all())
        .unwrap_or_default()
}

/// One thing a window asked Rust for and did not get.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Unreadable {
    /// Which window, so it can withdraw its own reports without touching
    /// anybody else's.
    surface: crate::status::Surface,
    /// The thing, named the way a sentence would name it, so the message reads
    /// as English rather than as a command name.
    what: String,
    reason: String,
    /// The settings panel that holds the control this is about, so the band
    /// showing it can offer to go there. Empty when there is no such panel.
    section: String,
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
#[tauri::command]
pub(crate) async fn note_unreadable(app: AppHandle, failed: Unreadable) {
    crate::status::unreadable(
        crate::core::of(&app),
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
#[tauri::command]
pub(crate) async fn forget_unreadable(app: AppHandle, surface: crate::status::Surface) {
    crate::status::readable_again(crate::core::of(&app), surface);
}

/// Gives a command a name of the user's own, or takes one away.
///
/// An empty alias removes it. One command has at most one name and one name
/// points at one command, so setting either half replaces whatever held it:
/// two commands answering to the same word would make that word useless, and
/// silently keeping the older claim would look like the new one was ignored.
#[tauri::command]
pub(crate) async fn set_alias(
    app: AppHandle,
    prefs: State<'_, crate::state::PrefsState>,
    command: String,
    alias: String,
) -> Result<crate::preferences::Preferences, String> {
    let wanted = alias.trim().to_lowercase();

    let next = {
        let mut current = prefs.inner.lock().await;
        current
            .aliases
            .retain(|a| a.command != command && (wanted.is_empty() || a.alias != wanted));

        if !wanted.is_empty() {
            current.aliases.push(crate::registry::Alias {
                alias: wanted,
                command,
            });
        }

        current.clone()
    };

    set_preferences(app, prefs, next.clone()).await?;
    Ok(next)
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
pub(crate) struct IndexRow {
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
#[tauri::command]
pub(crate) async fn index_rows(
    state: State<'_, crate::state::RegistryState>,
    prefs: State<'_, crate::state::PrefsState>,
    query: String,
    // An index mode, or nothing for all of them.
    mode: Option<String>,
) -> Result<IndexPage, String> {
    let (aliases, bindings, hidden) = {
        let prefs = prefs.inner.lock().await;
        (
            crate::registry::Aliases::new(&prefs.aliases),
            prefs.bindings.clone(),
            prefs.sources.hidden.clone(),
        )
    };

    let index = state.index();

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
pub(crate) struct IndexPage {
    pub rows: Vec<IndexRow>,
    pub total: usize,
}

/// Binds a key to opening one indexed thing, or unbinds it.
///
/// Writes an ordinary binding with `Source::Command`, which the shortcut
/// router already understands, rather than a second kind of hotkey. The
/// Shortcuts panel keeps showing it: one model, two ways in.
#[tauri::command]
pub(crate) async fn set_command_hotkey(
    app: AppHandle,
    prefs: State<'_, crate::state::PrefsState>,
    command: String,
    accelerator: String,
) -> Result<crate::preferences::Preferences, String> {
    let wanted = accelerator.trim().to_string();

    let next = {
        let mut current = prefs.inner.lock().await;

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

        current.clone()
    };

    set_preferences(app, prefs, next.clone()).await?;
    Ok(next)
}

/// Switches one indexed entry off, or back on.
#[tauri::command]
pub(crate) async fn set_hidden(
    app: AppHandle,
    prefs: State<'_, crate::state::PrefsState>,
    command: String,
    hidden: bool,
) -> Result<crate::preferences::Preferences, String> {
    let next = {
        let mut current = prefs.inner.lock().await;
        current.sources.hidden.retain(|id| id != &command);
        if hidden {
            current.sources.hidden.push(command);
        }
        current.clone()
    };

    set_preferences(app, prefs, next.clone()).await?;
    Ok(next)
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
#[tauri::command]
pub(crate) async fn set_pinned(
    app: AppHandle,
    prefs: State<'_, crate::state::PrefsState>,
    command: String,
    pinned: bool,
) -> Result<crate::preferences::Preferences, String> {
    let next = {
        let mut current = prefs.inner.lock().await;
        current.sources.pinned.retain(|id| id != &command);
        if pinned {
            current.sources.pinned.push(command);
        }
        current.clone()
    };

    set_preferences(app, prefs, next.clone()).await?;
    Ok(next)
}

/// The keyboard reference, built from the keys that actually run.
///
/// Assembled here rather than in the window so it reads from the same three
/// sources the keys come from: the movement preset, the action shortcuts and
/// the summon key. A written list would be wrong the first time one of them
/// changed, and the person reading it would have no way to tell.
#[tauri::command]
pub(crate) async fn keyboard_reference(
    app: AppHandle,
    actions: State<'_, crate::action::ActionRegistry>,
    prefs: State<'_, crate::state::PrefsState>,
) -> Result<Vec<crate::keysheet::KeySection>, String> {
    Ok(reference_sections(&app, &actions, &prefs).await)
}

/// What already runs on a key, from the same sheet the reference draws.
///
/// Asked by a recorder in the settings window before it saves a chord. Three
/// separate checks used to live in that window, none aware of the others: the
/// global keys against each other, the bindings against each other, the action
/// keys against the actions on one list. A chord could pass all three and do
/// two things. This is the one answer, and it is the sheet a person reads.
#[tauri::command]
pub(crate) async fn key_owners(
    accelerator: String,
    app: AppHandle,
    actions: State<'_, crate::action::ActionRegistry>,
    prefs: State<'_, crate::state::PrefsState>,
) -> Result<Vec<crate::keysheet::KeyOwner>, String> {
    let sections = reference_sections(&app, &actions, &prefs).await;
    Ok(crate::keysheet::owners_of(&sections, &accelerator))
}

/// The chords the keyboard hook watches, for the window that has the keyboard.
///
/// A Sill window in front receives its own keystrokes as a page, and honours
/// the global hotkeys from there (see `src/lib/quiet.ts`). This is the same
/// table the hook reads, so the two cannot disagree about what is a hotkey.
#[tauri::command]
pub(crate) async fn hotkey_chords(
    prefs: State<'_, crate::state::PrefsState>,
) -> Result<Vec<String>, String> {
    let prefs = prefs.inner.lock().await;
    Ok(crate::hotkeys::from_prefs(&prefs)
        .into_iter()
        .map(|one| one.accelerator)
        .collect())
}

/// Runs one of Sill's hotkeys, the way the hook would have.
///
/// Says whether the chord was one. Matched by what the chord means rather
/// than by its spelling, so `Alt+Ctrl+U` runs what `Ctrl+Alt+U` was saved as.
#[tauri::command]
pub(crate) async fn press_hotkey(
    accelerator: String,
    app: AppHandle,
    prefs: State<'_, crate::state::PrefsState>,
) -> Result<bool, String> {
    let Some(chord) = crate::hotkeys::parse(&accelerator) else {
        return Ok(false);
    };
    let hotkeys = {
        let prefs = prefs.inner.lock().await;
        crate::hotkeys::from_prefs(&prefs)
    };
    let Some(hit) = hotkeys.iter().find(|one| one.chord == chord) else {
        return Ok(false);
    };
    crate::hotkeys::dispatch(&app, hit.target.clone());
    Ok(true)
}

/// The reference's sections, from every source a key comes from.
///
/// Shared by the reference and by `key_owners`, so what the sheet shows and
/// what a recorder calls taken are one reading of one set of facts.
async fn reference_sections(
    app: &AppHandle,
    actions: &crate::action::ActionRegistry,
    prefs: &crate::state::PrefsState,
) -> Vec<crate::keysheet::KeySection> {
    let (hotkey, bindings, navigation, keys) = {
        let current = prefs.inner.lock().await;
        (
            current.hotkey.clone(),
            current.bindings.clone(),
            current.navigation.clone(),
            current.action_keys.clone(),
        )
    };

    // What Windows would not register. A key in here is set and does nothing,
    // and the sheet says so rather than promising it.
    let refused: std::collections::HashSet<String> = app
        .try_state::<crate::HotkeyConflicts>()
        .map(|conflicts| conflicts.all().into_iter().collect())
        .unwrap_or_default();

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

    let summon = hotkey.summon.clone();
    let summon_refused = refused.contains(&summon);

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

/// What the launcher says the first time Sill runs on a machine.
///
/// ## Why this reads registration rather than preferences
///
/// The first sentence of a welcome names the key that opens Sill. Preferences
/// hold the key that was **asked for**; `HotkeyConflicts` holds what Windows
/// **answered**, and on the machine this was written on those two have
/// disagreed at every start for weeks. Reading the settings file here would
/// open somebody's first minute with Sill by telling them to press a key that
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
#[tauri::command]
pub(crate) async fn welcome(
    app: AppHandle,
    prefs: State<'_, crate::state::PrefsState>,
    again: bool,
) -> Result<Option<crate::welcome::Welcome>, String> {
    let first = app.state::<crate::FirstRun>();

    if !first.answerable() {
        return Ok(None);
    }

    // Taken exactly once, and only when this is the question that puts a
    // welcome on screen. Refreshing one that is already up must not consume
    // anything, and must not depend on there being anything left to consume.
    if !again && !first.take() {
        return Ok(None);
    }

    let (summon, tray, roots) = {
        let current = prefs.inner.lock().await;
        (
            current.hotkey.summon.clone(),
            current.general.show_in_tray,
            current.files.indexed_roots(),
        )
    };

    let summon_taken = app
        .try_state::<crate::HotkeyConflicts>()
        .map(|conflicts| conflicts.all().iter().any(|key| key == &summon))
        .unwrap_or(false);

    Ok(Some(crate::welcome::greeting(&crate::welcome::Facts {
        summon: &summon,
        summon_taken,
        tray,
        roots: roots
            .iter()
            .map(|root| root.display().to_string())
            .collect(),
        // Asked once, when the welcome is drawn. Both are a file test and a
        // window lookup, and neither answer changes because somebody typed.
        everything_running: crate::files::available(),
        everything_installed: crate::files::installed(),
    })))
}

/// The terminal profiles this machine offers.
///
/// Asked for when the list is opened, not on a keystroke: it reads a settings
/// file and runs `wsl.exe`, and neither is work to do because somebody typed a
/// letter.
#[tauri::command]
pub(crate) async fn terminal_profiles(app: AppHandle) -> Vec<crate::terminals::Profile> {
    let core = crate::core::of(&app);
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

        assert!(w <= 1920.0 * ROOM && h <= 1032.0 * ROOM, "{w}x{h} does not fit");
    }

    #[test]
    fn it_keeps_its_size_where_there_is_room() {
        assert_eq!(fit(SETTINGS_SIZE, (2560.0, 1400.0), SETTINGS_LEAST), SETTINGS_SIZE);
    }

    #[test]
    fn it_never_goes_below_its_minimum() {
        assert_eq!(fit(SETTINGS_SIZE, (1280.0, 600.0), SETTINGS_LEAST).1, SETTINGS_LEAST.1);
    }

    /// Centred, and on a second screen to the left of the first, not the
    /// first screen's coordinates.
    #[test]
    fn it_is_centred_in_the_work_area_of_its_screen() {
        assert_eq!(centre_in((1000, 800), (-1920, 0), (1920, 1040)), (-1460, 120));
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
            entry("sill:clipboard", "Clipboard History", "builtin"),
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
                action: "sill.text.upper".into(),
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
#[tauri::command]
pub(crate) async fn navigation_chords(
    prefs: State<'_, crate::state::PrefsState>,
) -> Result<std::collections::BTreeMap<String, crate::navigation::Move>, String> {
    let navigation = prefs.inner.lock().await.navigation.clone();
    Ok(crate::navigation::chords(&navigation))
}

/// What each movement resolves to, for the settings rows.
#[tauri::command]
pub(crate) async fn navigation_keys(
    prefs: State<'_, crate::state::PrefsState>,
) -> Result<Vec<NavigationKey>, String> {
    let navigation = prefs.inner.lock().await.navigation.clone();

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
pub(crate) struct NavigationKey {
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
#[tauri::command]
pub(crate) async fn action_shortcuts(
    actions: State<'_, crate::action::ActionRegistry>,
    prefs: State<'_, crate::state::PrefsState>,
) -> Result<Vec<ActionShortcut>, String> {
    let keys = prefs.inner.lock().await.action_keys.clone();

    // Every clash, from every list an action can appear on. An action shown on
    // two kinds is contested if it is contested on either of them.
    let mut clashes: std::collections::BTreeMap<String, crate::action_keys::Conflict> =
        std::collections::BTreeMap::new();

    // The first kind each action applies to, in `ALL`'s order. That is the
    // group the panel files it under: an action on files and folders is a file
    // action, and a hundred rows in one alphabet was a list nobody could scan.
    let mut first_kind: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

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
pub(crate) struct ActionShortcut {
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
#[tauri::command]
pub(crate) async fn emoji_tones() -> Vec<ToneChoice> {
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
pub(crate) struct ToneChoice {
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
pub(crate) struct Imported {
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
#[tauri::command]
pub(crate) async fn export_preferences(
    app: AppHandle,
    state: State<'_, PrefsState>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let text = {
        let prefs = state.inner.lock().await;
        preferences_transfer::to_json(&prefs)?
    };

    let chosen = app
        .dialog()
        .file()
        .set_title("Export settings")
        .set_file_name("sill-settings.json")
        .add_filter("Settings", &["json"])
        .blocking_save_file();

    // Nothing chosen is not a failure. Somebody opened the dialog and changed
    // their mind, which is an ordinary thing to do and needs no message.
    let Some(target) = chosen else {
        return Ok(None);
    };

    let path = target
        .into_path()
        .map_err(|err| format!("that location cannot be written to: {err}"))?;

    std::fs::write(&path, text).map_err(|err| format!("could not write that file: {err}"))?;

    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Reads a settings file of any kind Sill understands, over what is here now.
///
/// **Every way this can fail leaves the settings exactly as they were.** The
/// file is read, folded and turned into a whole `Preferences` before anything
/// is saved, so a truncated file, a file from a newer build and a file that is
/// not settings at all all end at a message with nothing written. Saving then
/// goes through `set_preferences`, so an imported hotkey is rebound and an
/// imported source list is rescanned, exactly as if it had been typed.
#[tauri::command]
pub(crate) async fn import_preferences(
    app: AppHandle,
    state: State<'_, PrefsState>,
) -> Result<Option<Imported>, String> {
    use tauri_plugin_dialog::DialogExt;

    let chosen = app
        .dialog()
        .file()
        .set_title("Import settings")
        .add_filter("Settings a launcher wrote", &["json", "rayconfig", "zip"])
        .blocking_pick_file();

    let Some(source) = chosen else {
        return Ok(None);
    };

    let path = source
        .into_path()
        .map_err(|err| format!("that file cannot be read: {err}"))?;

    let bytes = std::fs::read(&path).map_err(|err| format!("could not read that file: {err}"))?;

    let (patch, read_as) = match preferences_transfer::kind(&bytes) {
        // Its own return rather than a patch, because what a Raycast export
        // has that Sill can use are snippets and quicklinks, which live in
        // their own stores and not in the preferences.
        preferences_transfer::Kind::Archive => return from_rayconfig(&app, &bytes).map(Some),
        preferences_transfer::Kind::PowerToysRun => (
            power_toys(&path, &bytes)?,
            "PowerToys Run's settings".to_string(),
        ),
        preferences_transfer::Kind::Json => (
            preferences_transfer::from_json(&String::from_utf8_lossy(&bytes))?,
            "a Sill settings file".to_string(),
        ),
    };

    let previous = state.inner.lock().await.clone();
    let (next, summary) = preferences_transfer::apply(&previous, &patch)?;

    // Through the ordinary save, so everything a settings change has to do
    // happens: the hotkey is rebound, the tray appears, the index is told what
    // changed and every window hears about it. A second write path here would
    // be a second place to forget one of those.
    set_preferences(app, state, next).await?;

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
fn from_rayconfig(app: &AppHandle, bytes: &[u8]) -> Result<Imported, String> {
    let found = preferences_transfer::from_rayconfig(bytes)?;

    let mut done = Imported {
        read_as: "a Raycast export".to_string(),
        ..Imported::default()
    };

    if !found.snippets.is_empty() {
        let file = snippets::store::path(app);
        let (merged, summary) = snippets::transfer::merge(
            &snippets::store::load(&file),
            found.snippets,
            crate::state::now_seconds(),
        );

        snippets::store::save(&file, &merged).map_err(|err| err.to_string())?;
        crate::reload_snippets(app);
        done.snippets = Some(summary);
    }

    if !found.quicklinks.is_empty() {
        let file = crate::quicklinks::store::path(&crate::quicklinks::store::data_dir(app));
        let (merged, summary) = crate::quicklinks::transfer::merge(
            &crate::quicklinks::store::load(&file),
            found.quicklinks,
            crate::state::now_seconds(),
        );

        crate::quicklinks::store::save(&file, &merged).map_err(|err| err.to_string())?;
        crate::reload_quicklinks(app);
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
#[tauri::command]
pub(crate) async fn reset_panel(
    app: AppHandle,
    state: State<'_, PrefsState>,
    panel: String,
) -> Result<(), String> {
    let next = {
        let prefs = state.inner.lock().await;
        preferences_transfer::reset(&prefs, &panel)?
    };

    set_preferences(app, state, next).await
}

/// The panels that have something of their own to reset.
///
/// Asked of Rust rather than listed in the window, so the button appears
/// exactly where `reset_panel` would do something. A panel with nothing to
/// reset showing a Reset button is a promise the backend then refuses.
#[tauri::command]
pub(crate) async fn resettable_panels() -> Vec<&'static str> {
    preferences_transfer::PANELS
        .iter()
        .map(|panel| panel.id)
        .collect()
}
