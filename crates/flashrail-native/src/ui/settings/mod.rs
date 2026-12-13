//! Native GPUI Settings window shell, lifecycle helpers, sidebar, instant
//! global search, 5-tier keyboard dispatch, and reusable control primitives.

pub mod brain;
pub mod controls;
pub mod events;
pub mod onboarding;
pub mod panels;
pub mod search;
pub mod shot;
pub mod tokens;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::commands::settings::{fit, merge_preferences, SETTINGS_LEAST, SETTINGS_SIZE};
use flashrail_core::commands::system::VoiceDownloading;
use flashrail_core::dictation::models::SetupProgress;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::navigation::Move;
use flashrail_core::preferences::{
    is_windows_key_tap, Effects, Fallback, Preferences, SummonOn, Theme, ALT_SPACE,
};
use flashrail_core::presenter::Look;
use flashrail_core::settings_index::Setting;
use flashrail_core::status::Trouble;
use flashrail_core::store::updates::Standing as ExtensionUpdatesStanding;
use flashrail_core::system_shortcuts::PrintScreenStatus;
use flashrail_core::update::{Progress as UpdateProgress, UpdateState};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::{
    canvas, deferred, div, img, linear_color_stop, linear_gradient, point, prelude::*, px, size,
    AnyElement, AnyWindowHandle, App, Bounds, BoxShadow, ClickEvent, Context, Div, ElementId,
    Entity, FocusHandle, Focusable, FontWeight, Hsla, KeystrokeEvent, MouseDownEvent, ScrollEvent,
    ScrollHandle, SharedString, Subscription, Task, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowKind, WindowOptions,
};

use crate::ui::grain::{specks as grain_specks, Speck};
use crate::ui::guard::{guard, polled};
use crate::ui::icons::Icons;
use crate::ui::material::{bevel, fringe as split_fringe, spill, Glow, Material, Run};
use crate::ui::settings::brain::SettingsBrain;
use crate::ui::settings::controls::{
    anchor_wrapper, capture_windows_chord, chord_parts, confirm_button, empty_state,
    focus_ring_shadows, notice_banner, register_kbd_control, row, select_popover, sidebar_glyph,
    tag_last_kbd_anchor, top_bevel_shadow, trouble_banner, validate_recorded_chord, KbdControls,
    OpenSelect, RecorderOutcome, RowOffsets, ScopedKbdRegistry, SelectOption, TriggerBounds,
};
use crate::ui::settings::search::{search_settings, PanelId, RowAnchor, SearchMatch, SidebarGroup};
use crate::ui::settings::tokens::{
    icon_rgba, settings_material, SettingsTokens, BREAKPOINT_MEDIUM, BREAKPOINT_NARROW,
    CAPTION_BUTTON_WIDTH, CONTENT_MAX_WIDTH, CONTENT_STAGE_WIDTH, CONTROL_HEIGHT, CONTROL_HEIGHT_COMPACT,
    CONTROL_RADIUS, SIDEBAR_WIDTH_MEDIUM, SIDEBAR_WIDTH_WIDE, TITLEBAR_HEIGHT, TOP_SPILL_HEIGHT,
};
use crate::ui::theme::{self, Loaded, Typeface};

/// The Settings window's accessible title.
pub const SETTINGS_WINDOW_TITLE: &str = "FlashRail Settings";

/// Share of monitor work area Settings may occupy at most (matches core `ROOM`).
const WORK_ROOM: f64 = 0.92;

/// Duration an armed two-click Reset button stays armed before auto-disarming.
const RESET_ARM_DURATION: Duration = Duration::from_secs(4);
/// Duration the post-reset Undo action remains visible in the panel header.
const RESET_UNDO_DURATION: Duration = Duration::from_secs(8);

/// Keyboard focus location inside the Settings window (`Tab` / `Shift+Tab` / arrows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusZone {
    None,
    Sidebar(usize),
    Panel(usize),
}

/// Panel data refresh queued to run strictly after `patch_preferences` settles in Core,
/// preventing stale pre-save values from overwriting newly committed UI edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostSaveRefresh {
    Shortcuts,
    Dictation,
    Drives,
    Widgets,
}

/// The room either side of a page, and in a narrow window.
const CONTENT_PAD: f32 = 28.0;
const CONTENT_PAD_NARROW: f32 = 16.0;

/// Duration a jumped-to row keeps its subtle highlight pulse.
const HIGHLIGHT_PULSE_DURATION: Duration = Duration::from_millis(1500);

/// Callback invoked by custom Windows caption buttons in the titlebar.
type CaptionPress = Box<dyn Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>)>;

/// Owned by the `schedule_save` async task so waiters are woken strictly when
/// the in-flight `patch_preferences` future actually completes, even if
/// `SettingsView` is dropped on window close (M2).
struct SaveDoneGuard(Arc<std::sync::Mutex<Vec<async_channel::Sender<()>>>>);

impl Drop for SaveDoneGuard {
    fn drop(&mut self) {
        let mut waiters = self.0.lock().unwrap_or_else(|p| p.into_inner());
        for tx in waiters.drain(..) {
            let _ = tx.try_send(());
        }
    }
}

/// Deferred final save payload returned by [`SettingsView::will_close_with_save`]
/// so the caller awaits any in-flight save BEFORE dispatching the final patch (M2).
pub(crate) struct DeferredSave {
    pub brain: Arc<dyn SettingsBrain>,
    pub base: Preferences,
    pub next: Preferences,
}

/// Active Tier-1 key recording session inside Settings.
#[derive(Clone, Debug)]
pub struct ActiveRecorder {
    pub key: SharedString,
    pub last_outcome: Option<RecorderOutcome>,
}

/// Cached top-spill grain specks for Spectral Monochrome (strictly `y = 0..88 px`).
pub(crate) struct SettingsGrain {
    width: u32,
    scale_bits: u32,
    specks: Arc<[Speck]>,
}

/// Opened Settings window handle, view entity, HWND, backdrop state, and
/// window-scoped bus subscriptions. Dropping `OpenedSettings` unsubscribes
/// every bus channel immediately so the bridge task exits cleanly.
pub struct OpenedSettings {
    pub window: AnyWindowHandle,
    pub view: Entity<SettingsView>,
    pub hwnd: isize,
    pub backdrop_shown: bool,
    pub events: Option<Arc<events::SettingsEvents>>,
}

impl Drop for OpenedSettings {
    fn drop(&mut self) {
        if let Some(events) = self.events.take() {
            events.unsubscribe();
        }
    }
}

/// Computes portrait-safe [`WindowOptions`] for the Settings window fitted
/// against `work_logical` (already converted to logical pixels at the target
/// monitor's DPI), targeting `display_id` so the window opens on the matching
/// monitor and clamps `window_min_size` to `work_logical * ROOM` (M2).
pub fn settings_options(
    work_logical: (f64, f64),
    display_id: Option<gpui_kit::DisplayId>,
    cx: &App,
) -> WindowOptions {
    let (width, height) = fit(SETTINGS_SIZE, work_logical, SETTINGS_LEAST);
    let cap_w = (work_logical.0 * WORK_ROOM).max(1.0);
    let cap_h = (work_logical.1 * WORK_ROOM).max(1.0);
    let min_w = SETTINGS_LEAST.0.min(cap_w);
    let min_h = SETTINGS_LEAST.1.min(cap_h);

    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display_id,
            size(px(width as f32), px(height as f32)),
            cx,
        ))),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some(SETTINGS_WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::Normal,
        focus: true,
        show: false,
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        window_min_size: Some(size(px(min_w as f32), px(min_h as f32))),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// Opens a Settings window on the UI thread, installing window-scoped
/// `observe_window_appearance` and `intercept_keystrokes` subscriptions held
/// via `WeakEntity` inside [`SettingsView`] so closing releases everything (M7).
#[allow(clippy::too_many_arguments)]
pub fn open_settings_window(
    brain: Arc<dyn SettingsBrain>,
    look: Look,
    loaded: Loaded,
    work_logical: (f64, f64),
    display_id: Option<gpui_kit::DisplayId>,
    section: Option<&str>,
    on_closed: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    cx: &mut App,
) -> Result<OpenedSettings, String> {
    let mut hwnd = 0isize;
    let face = theme::typeface(look.font, loaded);
    let initial_section = section.map(str::to_string);
    let view_brain = brain.clone();
    let mut options = settings_options(work_logical, display_id, cx);
    if section == Some(onboarding::WELCOME) {
        let (width, height) = fit(onboarding::WELCOME_SIZE, work_logical, SETTINGS_LEAST);
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
            display_id,
            size(px(width as f32), px(height as f32)),
            cx,
        )));
    }

    let (window, view) = gpui_kit::open_window(
        options,
        cx,
        |window, cx| {
            hwnd = crate::ui::hwnd_of(window).unwrap_or(0);
            cx.new(|cx| {
                let mut view = SettingsView::new(view_brain, look, face, true, window, cx);
                view.set_window_hwnd(hwnd);
                view.set_loaded(loaded);
                if let Some(sec) = initial_section.as_deref() {
                    view.navigate_deep_link(sec, window, cx);
                }
                view
            })
        },
    )
    .map_err(|e| e.to_string())?;

    if hwnd == 0 {
        return Err("GPUI's Settings window has no Win32 handle".to_string());
    }

    let mine = hwnd;
    if let Some(cb) = on_closed {
        view.update(cx, |view, _| {
            view.set_on_closed(Arc::new(move || cb(mine)));
        });
    }

    intercept_settings_keys(
        &view,
        move |window| crate::ui::hwnd_of(window) == Some(mine),
        cx,
    );

    let backdrop_shown =
        flashrail_core::summon::apply_backdrop(hwnd, look.backdrop, look.tint_alpha, look.theme);
    if !backdrop_shown {
        view.update(cx, |view, cx| view.set_frosted(false, cx));
    }

    // Register on_window_should_close so Win32 caption Close and Alt+F4 always
    // run the same idempotent `will_close` teardown and `on_closed` callback
    // as caption X, Ctrl+W, and CloseSettings (C1, C2, M7).
    let weak_close = view.downgrade();
    let _ = window.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, move |window, cx| {
            guard("settings close", || {
                if let Some(view) = weak_close.upgrade() {
                    view.update(cx, |view, cx| view.will_close(window, cx));
                }
                true
            })
        })
    });

    // Store observe_window_appearance Subscription inside SettingsView via
    // WeakEntity so closing Settings drops it cleanly (M7).
    let weak_appearance = view.downgrade();
    let appearance_sub = window
        .update(cx, |_, window, _| {
            window.observe_window_appearance(move |_, cx| {
                guard("settings window appearance", || {
                    let Some(view) = weak_appearance.upgrade() else {
                        return;
                    };
                    let theme_choice = view.read(cx).theme();
                    cx.spawn(async move |_: &mut gpui_kit::AsyncApp| {
                        polled("settings dark sheet", async move {
                            flashrail_core::summon::dark_sheet(mine, theme_choice);
                        })
                        .await
                    })
                    .detach();
                })
            })
        })
        .ok();
    if let Some(sub) = appearance_sub {
        view.update(cx, |view, _| view.hold(sub));
    }

    Ok(OpenedSettings {
        window,
        view,
        hwnd,
        backdrop_shown,
        events: None,
    })
}

/// Attaches a window-scoped keystroke interceptor for [`SettingsView`] using a
/// `WeakEntity` and stores the resulting [`Subscription`] inside the view (M3, M7).
pub fn intercept_settings_keys(
    view: &Entity<SettingsView>,
    ours: impl Fn(&Window) -> bool + 'static,
    cx: &mut App,
) {
    let weak = view.downgrade();
    let sub = cx.intercept_keystrokes(move |event, window, cx| {
        guard("settings keys", || {
            if !ours(window) {
                return;
            }
            let Some(view) = weak.upgrade() else {
                return;
            };
            if view.update(cx, |view, cx| view.handle_keystroke(event, window, cx)) {
                cx.stop_propagation();
            }
        })
    });
    view.update(cx, |view, _| view.hold(sub));
}

/// The native GPUI Settings root view.
pub struct SettingsView {
    pub(crate) brain: Arc<dyn SettingsBrain>,
    look: Look,
    pub(crate) tokens: SettingsTokens,
    typeface: Typeface,
    loaded: Loaded,
    frosted: bool,
    pub(crate) reduce_motion: bool,
    pub(crate) onboarding: Option<onboarding::Onboarding>,

    active: PanelId,
    pub(crate) prefs: Preferences,
    pub(crate) last_saved_prefs: Preferences,
    prefs_loaded: bool,
    deferred_external: Option<Preferences>,
    dirty_prefs: bool,
    save_in_flight: bool,
    pending_save: bool,
    save_epoch: u64,
    save_waiters: Arc<std::sync::Mutex<Vec<async_channel::Sender<()>>>>,
    save_error: Option<SharedString>,
    troubles: Vec<Trouble>,
    pub(crate) conflicts: Vec<String>,
    resettable: HashSet<String>,
    catalogue: Vec<Setting>,

    // Global Search
    search_input: Entity<InputState>,
    search_query: String,
    search_selected: usize,

    // Responsive & transient shell state
    drawer_open: bool,
    pointer_here: Option<SharedString>,
    timer_gen: u64,
    reset_armed: Option<(PanelId, u64)>,
    reset_undo: Option<(PanelId, Preferences, u64)>,
    armed_action: Option<(SharedString, u64)>,
    pub(crate) status_note: Option<SharedString>,
    update_available_dot: bool,
    pub(crate) whisper_update_dot: bool,
    pub(crate) extension_update_dot: bool,

    // Active overlays / recorders (M1, M2, M3)
    open_select: Option<OpenSelect>,
    last_select_choice: Option<(SharedString, SharedString)>,
    recording_key: Option<ActiveRecorder>,
    last_recorded: Option<RecorderOutcome>,
    recorder_note: Option<(SharedString, SharedString)>,
    window_hwnd: isize,
    capture_session: Option<u64>,
    capture_task: Option<Task<()>>,
    pub(crate) trigger_bounds: TriggerBounds,

    // Per-panel state (W9.2+)
    pub(crate) panels: panels::PanelsState,
    post_save_refresh: Vec<PostSaveRefresh>,

    // Screenshot / Recording panel state
    pub(crate) screenshot_more_recording_open: bool,
    pub(crate) screenshot_mics: Option<flashrail_core::record::contract::MicList>,
    pub(crate) screenshot_mics_loading: bool,
    pub(crate) screenshot_mics_error: Option<String>,
    pub(crate) screenshot_probe_result: Option<flashrail_core::record::contract::ProbeResult>,
    pub(crate) screenshot_probing: bool,
    screenshot_probe_loaded: bool,
    pub(crate) screenshot_recording_active: bool,
    pub(crate) screenshot_default_folder: String,
    pub(crate) screenshot_recordings_default_folder: String,
    pub(crate) screenshot_print_screen: PrintScreenStatus,
    pub(crate) screenshot_print_screen_loaded: bool,
    pub(crate) screenshot_print_screen_error: Option<SharedString>,
    print_screen_probe_gen: u64,
    clash_check_gen: u64,

    // Row scroll & highlight tracking (C1, M5, M6)
    scroll_handle: ScrollHandle,
    sidebar_scroll_handle: ScrollHandle,
    scroll_viewport_y: Rc<RefCell<f32>>,
    row_offsets: RowOffsets,
    pending_scroll: Option<(RowAnchor, u8)>,
    pending_scroll_scheduled: bool,
    highlight_anchor: Option<(RowAnchor, u64)>,

    // Assets & cleanup tracking (M7)
    pub(crate) icons: Icons,
    grain: Option<SettingsGrain>,

    // Keyboard & subscriptions
    key_reader: fn(&KeystrokeEvent) -> KeyInput,
    focus_handle: FocusHandle,
    kbd_focus: FocusZone,
    kbd_controls: KbdControls,
    pending_focus_anchor: Option<RowAnchor>,
    subscriptions: Vec<Subscription>,
    on_closed: Option<Arc<dyn Fn() + Send + Sync>>,
    closed: bool,
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for SettingsView {
    fn drop(&mut self) {
        self.stop_hook_capture();
    }
}

impl SettingsView {
    /// Creates a new `SettingsView`, subscribes to its Search input, and kicks
    /// off initial async data hydration from `brain`.
    pub fn new(
        brain: Arc<dyn SettingsBrain>,
        look: Look,
        typeface: Typeface,
        frosted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tokens = SettingsTokens::of(&look, frosted);
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search settings..."));
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings search input", || {
                    if matches!(event, InputEvent::Change) {
                        let typed = field.read(cx).value().to_string();
                        if view.search_query != typed {
                            view.search_query = typed;
                            view.search_selected = 0;
                            cx.notify();
                        }
                    }
                })
            },
        );

        let activation_sub = cx.observe_window_activation(window, |view, window, cx| {
            guard("settings window activation", || {
                if !window.is_window_active() {
                    if view.recording_key.is_some() {
                        view.cancel_recording_key(cx);
                    }
                } else if view.active == PanelId::Screenshot {
                    view.screenshot_print_screen_error = None;
                    view.refresh_print_screen_status(cx);
                    view.retry_hotkey_conflicts(cx);
                }
            })
        });

        let (panels, mut panel_subs) = panels::PanelsState::new(window, cx);
        let mut subscriptions = vec![search_sub, activation_sub];
        subscriptions.append(&mut panel_subs);

        let catalogue = brain.list_own_settings();
        let mut view = Self {
            brain,
            look,
            tokens,
            typeface,
            loaded: Loaded::default(),
            frosted,
            reduce_motion: cx.reduce_motion(),
            onboarding: None,
            active: PanelId::General,
            prefs: Preferences::default(),
            last_saved_prefs: Preferences::default(),
            prefs_loaded: false,
            deferred_external: None,
            dirty_prefs: false,
            save_in_flight: false,
            pending_save: false,
            save_epoch: 0,
            save_waiters: Arc::new(std::sync::Mutex::new(Vec::new())),
            save_error: None,
            troubles: Vec::new(),
            conflicts: Vec::new(),
            resettable: HashSet::new(),
            catalogue,
            search_input,
            search_query: String::new(),
            search_selected: 0,
            drawer_open: false,
            pointer_here: None,
            timer_gen: 0,
            reset_armed: None,
            reset_undo: None,
            armed_action: None,
            status_note: None,
            update_available_dot: false,
            whisper_update_dot: false,
            extension_update_dot: false,
            open_select: None,
            last_select_choice: None,
            recording_key: None,
            last_recorded: None,
            recorder_note: None,
            window_hwnd: 0,
            capture_session: None,
            capture_task: None,
            trigger_bounds: Rc::new(RefCell::new(HashMap::new())),
            panels,
            post_save_refresh: Vec::new(),
            scroll_handle: ScrollHandle::new(),
            sidebar_scroll_handle: ScrollHandle::new(),
            scroll_viewport_y: Rc::new(RefCell::new(0.0)),
            row_offsets: Rc::new(RefCell::new(HashMap::new())),
            pending_scroll: None,
            pending_scroll_scheduled: false,
            highlight_anchor: None,
            screenshot_more_recording_open: false,
            screenshot_mics: None,
            screenshot_mics_loading: false,
            screenshot_mics_error: None,
            screenshot_probe_result: None,
            screenshot_probing: false,
            screenshot_probe_loaded: false,
            screenshot_recording_active: false,
            screenshot_default_folder: String::new(),
            screenshot_recordings_default_folder: String::new(),
            screenshot_print_screen: PrintScreenStatus::default(),
            screenshot_print_screen_loaded: false,
            screenshot_print_screen_error: None,
            print_screen_probe_gen: 0,
            clash_check_gen: 0,
            icons: Icons::default(),
            grain: None,
            key_reader: crate::ui::launcher::key_input,
            focus_handle: cx.focus_handle(),
            kbd_focus: FocusZone::None,
            kbd_controls: Rc::new(RefCell::new(Vec::new())),
            pending_focus_anchor: None,
            subscriptions,
            on_closed: None,
            closed: false,
        };
        view.load_initial(cx);
        view
    }

    /// Stores a window-scoped [`Subscription`] so it drops cleanly with the view (M7).
    pub fn hold(&mut self, sub: Subscription) {
        self.subscriptions.push(sub);
    }

    /// Registers a one-shot teardown callback fired exactly once from [`Self::will_close`].
    pub fn set_on_closed(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.on_closed = Some(cb);
    }

    /// Overrides the keystroke decoder (used by headless `#[gpui::test]` suites).
    pub fn read_keys_with(&mut self, reader: fn(&KeystrokeEvent) -> KeyInput) {
        self.key_reader = reader;
    }

    /// Records which bundled fonts loaded so live font switches pick the right face.
    pub fn set_loaded(&mut self, loaded: Loaded) {
        self.loaded = loaded;
    }

    /// Stores the OS window handle used to scope low-level hotkey capture to this Settings window.
    pub fn set_window_hwnd(&mut self, hwnd: isize) {
        self.window_hwnd = hwnd;
    }

    /// Inline validation or clash note targeted at `key_id`, shown right under its `KeyRecorder`.
    pub(crate) fn recorder_note_for(&self, key_id: &str) -> Option<SharedString> {
        self.recorder_note
            .as_ref()
            .filter(|(k, _)| k.as_ref() == key_id)
            .map(|(_, msg)| msg.clone())
    }

    /// Clears any inline clash/validation note on `key_id` and invalidates in-flight clash checks.
    pub(crate) fn clear_recorder_note_for(&mut self, key_id: &str) {
        self.clash_check_gen = self.clash_check_gen.wrapping_add(1);
        if self
            .recorder_note
            .as_ref()
            .is_some_and(|(k, _)| k.as_ref() == key_id)
        {
            self.recorder_note = None;
        }
    }

    /// Last inline error from opening Windows' Print Screen settings page (for tests).
    pub fn screenshot_print_screen_error(&self) -> Option<&str> {
        self.screenshot_print_screen_error.as_deref()
    }

    fn stop_hook_capture(&mut self) {
        self.capture_task = None;
        if let Some(session) = self.capture_session.take() {
            self.brain.end_hotkey_capture(session);
        }
    }

    /// Active visual tokens (for headless tests asserting live theme re-skinning).
    pub fn tokens(&self) -> SettingsTokens {
        self.tokens
    }

    /// Active theme for `observe_window_appearance`.
    pub fn theme(&self) -> Theme {
        self.look.theme
    }

    /// Currently active panel.
    pub fn active_panel(&self) -> PanelId {
        self.active
    }

    /// The welcome, while it is open.
    pub fn welcome(&self) -> Option<&onboarding::Onboarding> {
        self.onboarding.as_ref()
    }

    /// The widget whose settings the Widgets page shows, when it is not showing the gallery.
    pub fn opened_widget(&self) -> Option<&str> {
        self.panels.widget_page.open.as_deref()
    }

    /// Active preferences snapshot.
    pub fn prefs(&self) -> &Preferences {
        &self.prefs
    }

    /// Whether the initial `get_preferences` load has completed (C1).
    pub fn prefs_loaded(&self) -> bool {
        self.prefs_loaded
    }

    /// Persistent save error banner text, if the last save failed (M4).
    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    /// Current keyboard focus zone inside the Settings window (for tests).
    pub fn focus_zone(&self) -> FocusZone {
        self.kbd_focus
    }

    /// Whether an inline post-reset Undo action is currently available.
    pub fn has_reset_undo(&self) -> bool {
        self.reset_undo
            .as_ref()
            .is_some_and(|(panel, _, _)| *panel == self.active)
    }

    fn next_timer_gen(&mut self) -> u64 {
        self.timer_gen = self.timer_gen.wrapping_add(1);
        self.timer_gen
    }

    /// Current transient status note (for headless tests asserting recorder copy).
    pub fn status_note(&self) -> Option<&str> {
        self.status_note.as_deref()
    }

    /// Current search query text.
    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// Current search matches for the query.
    pub fn search_matches(&self) -> Vec<SearchMatch> {
        search_settings(&self.search_query, &self.catalogue)
    }

    /// Whether the narrow `< 740 px` slide-over drawer is currently open.
    pub fn is_drawer_open(&self) -> bool {
        self.drawer_open
    }

    /// Whether the two-click Reset button is currently armed.
    pub fn is_reset_armed(&self) -> bool {
        self.reset_armed
            .is_some_and(|(panel, _)| panel == self.active)
    }

    /// Whether a two-click panel confirm button (`key`) is currently armed.
    pub(crate) fn is_action_armed(&self, key: &str) -> bool {
        self.armed_action
            .as_ref()
            .is_some_and(|(k, _)| k.as_ref() == key)
    }

    /// Two-click confirmation helper: first click arms `key` for 4 seconds and
    /// returns `false`; second click within 4 seconds disarms and returns `true`.
    pub(crate) fn confirm_or_arm(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.is_action_armed(key) {
            self.armed_action = None;
            cx.notify();
            return true;
        }
        let target = SharedString::from(key.to_string());
        let token = self.next_timer_gen();
        self.armed_action = Some((target.clone(), token));
        cx.spawn(async move |weak, cx| {
            polled("settings confirm action auto-disarm", async move {
                cx.background_executor().timer(RESET_ARM_DURATION).await;
                let _ = weak.update(cx, |view, cx| {
                    if let Some((k, stamped)) = &view.armed_action {
                        if k == &target && *stamped == token {
                            view.armed_action = None;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
        false
    }

    /// Currently active troubles displayed in the Trouble banner.
    pub fn troubles(&self) -> &[Trouble] {
        &self.troubles
    }

    /// Current scroll offset (for headless `M6` scroll verification).
    pub fn scroll_offset_y(&self) -> f32 {
        f32::from(self.scroll_handle.offset().y)
    }

    /// Current highlighted row anchor, if any.
    pub fn highlighted_anchor(&self) -> Option<RowAnchor> {
        self.highlight_anchor.map(|(anchor, _)| anchor)
    }

    /// Active `KeyRecorder` state, if recording.
    pub fn recording_key(&self) -> Option<&ActiveRecorder> {
        self.recording_key.as_ref()
    }

    /// Last non-pending outcome captured by a `KeyRecorder` session.
    pub fn last_recorded_key(&self) -> Option<&RecorderOutcome> {
        self.last_recorded.as_ref()
    }

    /// Currently open `Select` popover, if any.
    pub fn open_select(&self) -> Option<&OpenSelect> {
        self.open_select.as_ref()
    }

    /// Most recent `(key, value)` committed from a `Select` popover (M2).
    pub fn last_select_choice(&self) -> Option<&(SharedString, SharedString)> {
        self.last_select_choice.as_ref()
    }

    /// Commits `value` for the currently open `Select` popover and dismisses it.
    fn commit_select(&mut self, value: SharedString, cx: &mut Context<Self>) {
        if let Some(open) = self.open_select.take() {
            let key = open.key;
            self.last_select_choice = Some((key.clone(), value.clone()));
            self.apply_select_choice(key.as_ref(), value.as_ref(), cx);
            cx.notify();
        }
    }

    /// Toggles a panel [`Select`] popover anchored to its measured trigger bounds.
    pub(crate) fn toggle_select(
        &mut self,
        key: SharedString,
        options: Vec<SelectOption>,
        selected: SharedString,
        cx: &mut Context<Self>,
    ) {
        if self.open_select.as_ref().is_some_and(|o| o.key == key) {
            self.open_select = None;
            cx.notify();
            return;
        }
        let trigger_bounds = self
            .trigger_bounds
            .borrow()
            .get(&key)
            .copied()
            .unwrap_or_else(|| Bounds::new(point(px(280.0), px(120.0)), size(px(180.0), px(30.0))));
        let highlighted = options
            .iter()
            .position(|o| o.value == selected)
            .unwrap_or(0);
        self.recording_key = None;
        self.stop_hook_capture();
        self.open_select = Some(OpenSelect {
            key,
            options,
            selected,
            highlighted,
            trigger_bounds,
        });
        cx.notify();
    }

    /// Applies a chosen `Select` option to `self.prefs` and saves via `SettingsBrain`.
    fn apply_select_choice(&mut self, key: &str, value: &str, cx: &mut Context<Self>) {
        match key {
            panels::appearance::SELECT_SUMMON_ON => {
                let summon = match value {
                    "activeWindow" => SummonOn::ActiveWindow,
                    "primary" => SummonOn::Primary,
                    _ => SummonOn::Cursor,
                };
                self.update_prefs(|p| p.appearance.summon_on = summon, cx);
            }
            panels::shortcuts::SELECT_HYPER_KEY => {
                let vk = value.parse::<u32>().ok().filter(|&v| v != 0);
                self.update_prefs_and_refresh(|p| p.hyper.key = vk, PostSaveRefresh::Shortcuts, cx);
            }
            panels::websearch::SELECT_BROWSER => {
                let chosen = value.to_string();
                self.update_prefs(|p| p.search.web_browser = chosen, cx);
            }
            panels::websearch::SELECT_ENGINE => {
                let engine = value.to_string();
                self.update_prefs(|p| p.web_search.engine = engine, cx);
            }
            panels::screenshot::SELECT_RECORD_MIC => {
                let id = value.to_string();
                let name = if id.is_empty() {
                    String::new()
                } else {
                    self.screenshot_mics
                        .as_ref()
                        .and_then(|list| list.mics.iter().find(|m| m.id == id))
                        .map(|m| m.name.clone())
                        .unwrap_or_default()
                };
                self.update_prefs(
                    |p| {
                        p.screenshot.record.mic_id = id;
                        p.screenshot.record.mic_name = name;
                    },
                    cx,
                );
            }
            panels::ai::SELECT_AI_MODEL => {
                let chosen = value.to_string();
                let active_id = panels::ai::active_provider(&self.prefs.ai)
                    .map(|p| p.id.clone())
                    .unwrap_or_default();
                if !active_id.is_empty() {
                    self.update_prefs(
                        |p| {
                            if let Some(prov) =
                                p.ai.providers.iter_mut().find(|x| x.id == active_id)
                            {
                                prov.model = chosen;
                            }
                        },
                        cx,
                    );
                    self.panels.ai_fields_dirty = false;
                    self.panels.custom_url_needs_sync = true;
                }
            }
            panels::ai::SELECT_AI_ADD_PROVIDER if !value.is_empty() => {
                let new_provider = if value == "custom" {
                    let mut n = 1usize;
                    let id = loop {
                        let candidate = format!("custom-{n}");
                        if !self.prefs.ai.providers.iter().any(|p| p.id == candidate) {
                            break candidate;
                        }
                        n += 1;
                    };
                    Provider {
                        id: id.clone(),
                        name: format!("Custom {n}"),
                        wire: Wire::OpenAi,
                        base_url: "https://api.example.com/v1".to_string(),
                        api_key: String::new(),
                        model: String::new(),
                    }
                } else if let Some(offer) = self
                    .panels
                    .ai_offers
                    .iter()
                    .find(|o| o.provider.id == value)
                {
                    offer.provider.clone()
                } else {
                    return;
                };
                let added_id = new_provider.id.clone();
                self.update_prefs(
                    |p| {
                        if !p.ai.providers.iter().any(|x| x.id == added_id) {
                            p.ai.providers.push(new_provider);
                        }
                        p.ai.provider = added_id;
                    },
                    cx,
                );
                self.panels.ai_fields_dirty = false;
                self.panels.ai_models.clear();
                self.panels.custom_url_needs_sync = true;
            }
            panels::dictation::SELECT_DICTATION_LANGUAGE => {
                let lang = if value.is_empty() {
                    None
                } else {
                    Some(value.to_string())
                };
                self.update_prefs(|p| p.dictation.language = lang, cx);
            }
            panels::dictation::SELECT_DICTATION_RETAIN => {
                if let Ok(days) = value.parse::<u32>() {
                    self.update_prefs(|p| p.dictation.retain_days = days, cx);
                }
            }
            panels::mcp::SELECT_MCP_SERVER => {
                self.panels.mcp_action_server = value.to_string();
                cx.notify();
            }
            panels::automations::SELECT_AUTOMATION_ACTION => {
                self.panels.auto_action = value.to_string();
                cx.notify();
            }
            panels::advanced::SELECT_INDEX_MODE => {
                self.panels.index_mode = if value.is_empty() {
                    None
                } else {
                    Some(value.to_string())
                };
                panels::refresh_index_rows(self, cx);
            }
            other => {
                if let Some(rest) =
                    other.strip_prefix(panels::shortcuts::SELECT_BINDING_SOURCE_PREFIX)
                {
                    if let Ok(idx) = rest.parse::<usize>() {
                        let source = panels::shortcuts::parse_binding_source(value);
                        self.update_prefs_and_refresh(
                            |p| {
                                if let Some(b) = p.bindings.get_mut(idx) {
                                    b.source = source;
                                }
                            },
                            PostSaveRefresh::Shortcuts,
                            cx,
                        );
                    }
                } else if let Some(rest) =
                    other.strip_prefix(panels::shortcuts::SELECT_BINDING_ACTION_PREFIX)
                {
                    if let Ok(idx) = rest.parse::<usize>() {
                        let chosen = value.to_string();
                        self.update_prefs_and_refresh(
                            |p| {
                                if let Some(b) = p.bindings.get_mut(idx) {
                                    if let Some(layout_id) = chosen.strip_prefix("layout:") {
                                        b.action = "flashrail.window.layout".to_string();
                                        b.source =
                                            flashrail_core::bindings::Source::ForegroundWindow;
                                        b.argument = Some(layout_id.to_string());
                                    } else {
                                        b.action = chosen;
                                    }
                                }
                            },
                            PostSaveRefresh::Shortcuts,
                            cx,
                        );
                    }
                }
            }
        }
    }

    /// Applies a completed Tier-1 `KeyRecorder` outcome to `self.prefs`,
    /// returning the accurate user-facing status note describing what actually
    /// happened (m1: distinguishing cleared chords from restored defaults).
    fn apply_recorded_key(
        &mut self,
        key: &str,
        outcome: &RecorderOutcome,
        cx: &mut Context<Self>,
    ) -> Option<SharedString> {
        let mut note: Option<SharedString> = match outcome {
            RecorderOutcome::Recorded(chord) => {
                let pretty = chord_parts(chord).join(" + ");
                Some(format!("Recorded {pretty}").into())
            }
            RecorderOutcome::Reset => Some("Shortcut reset to default".into()),
            RecorderOutcome::Clear => Some("Shortcut cleared".into()),
            _ => None,
        };

        if key == panels::general::KEY_SUMMON {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| {
                            let keep_win = p.hotkey.windows_key();
                            p.hotkey.open.retain(|b| keep_win && is_windows_key_tap(b));
                            p.hotkey.open.push(chord);
                        },
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset => {
                    self.update_prefs_and_refresh(
                        |p| {
                            let keep_win = p.hotkey.windows_key();
                            p.hotkey.open.retain(|b| keep_win && is_windows_key_tap(b));
                            p.hotkey.open.push(ALT_SPACE.to_string());
                        },
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                    note = Some(format!("Restored default ({ALT_SPACE})").into());
                }
                RecorderOutcome::Clear => {
                    if self.prefs.hotkey.windows_key() {
                        self.update_prefs_and_refresh(
                            |p| p.hotkey.open.retain(|b| is_windows_key_tap(b)),
                            PostSaveRefresh::Shortcuts,
                            cx,
                        );
                    } else {
                        note = Some(
                            "Keep Windows key enabled to clear the chord (at least one way to open stays active).".into(),
                        );
                    }
                }
                _ => {}
            }
        } else if key == panels::general::KEY_SWITCHER {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.hotkey.switcher = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset => {
                    self.update_prefs_and_refresh(
                        |p| p.hotkey.switcher = "Ctrl+Alt+W".to_string(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                    note = Some("Restored default (Ctrl+Alt+W)".into());
                }
                RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.hotkey.switcher.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::screenshot::KEY_CAPTURE {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.hotkey.capture = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.hotkey.capture.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::screenshot::KEY_CAPTURE_SCREEN {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.hotkey.capture_screen = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.hotkey.capture_screen.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::screenshot::KEY_RECORD {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.record = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.record.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::screenshot::KEY_LAST_REGION {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.last_region = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.last_region.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::screenshot::KEY_TEXT {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.text = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.text.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::screenshot::KEY_QR {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.qr = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.qr.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::screenshot::KEY_SCROLL {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.scroll = chord,
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| p.screenshot.hotkeys.scroll.clear(),
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if key == panels::dictation::KEY_DICTATION_TRIGGER {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let (modifier, key_tok) = panels::dictation::split_trigger_chord(chord);
                    self.update_prefs_and_refresh(
                        |p| {
                            p.dictation.shortcut_modifier = modifier;
                            p.dictation.shortcut_key = key_tok;
                        },
                        PostSaveRefresh::Dictation,
                        cx,
                    );
                }
                RecorderOutcome::Reset => {
                    self.update_prefs_and_refresh(
                        |p| {
                            p.dictation.shortcut_modifier = "Control+Alt".to_string();
                            p.dictation.shortcut_key = "D".to_string();
                        },
                        PostSaveRefresh::Dictation,
                        cx,
                    );
                    note = Some("Restored default (Ctrl+Alt+D)".into());
                }
                RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| {
                            p.dictation.shortcut_modifier.clear();
                            p.dictation.shortcut_key.clear();
                        },
                        PostSaveRefresh::Dictation,
                        cx,
                    );
                    note = Some("Shortcut cleared".into());
                }
                _ => {}
            }
        } else if key == panels::dictation::KEY_DICTATION_FINISH {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chosen = chord.clone();
                    self.update_prefs(|p| p.dictation.finish_key = chosen, cx);
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs(|p| p.dictation.finish_key = "Enter".to_string(), cx);
                    note = Some("Restored default (Enter)".into());
                }
                _ => {}
            }
        } else if key == panels::dictation::KEY_DICTATION_CANCEL {
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chosen = chord.clone();
                    self.update_prefs(|p| p.dictation.cancel_key = chosen, cx);
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    self.update_prefs(|p| p.dictation.cancel_key = "Escape".to_string(), cx);
                    note = Some("Restored default (Escape)".into());
                }
                _ => {}
            }
        } else if let Some(cmd_id) = key.strip_prefix(panels::advanced::KEY_INDEX_CMD_PREFIX) {
            let cmd = cmd_id.to_string();
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    panels::save_command_hotkey(self, cmd, chord.clone(), cx);
                }
                RecorderOutcome::Reset | RecorderOutcome::Clear => {
                    panels::save_command_hotkey(self, cmd, String::new(), cx);
                }
                _ => {}
            }
        } else if let Some(rest) = key.strip_prefix(panels::shortcuts::KEY_NAV_PREFIX) {
            if let Ok(idx) = rest.parse::<usize>() {
                if let Some(&mv) = Move::ALL.get(idx) {
                    match outcome {
                        RecorderOutcome::Recorded(chord) => {
                            let chord = chord.clone();
                            self.update_prefs_and_refresh(
                                |p| {
                                    p.navigation.overrides.insert(mv, chord);
                                },
                                PostSaveRefresh::Shortcuts,
                                cx,
                            );
                        }
                        RecorderOutcome::Reset | RecorderOutcome::Clear => {
                            self.update_prefs_and_refresh(
                                |p| {
                                    p.navigation.overrides.remove(&mv);
                                },
                                PostSaveRefresh::Shortcuts,
                                cx,
                            );
                            note = Some("Restored default navigation key".into());
                        }
                        _ => {}
                    }
                }
            }
        } else if let Some(act_id) = key.strip_prefix(panels::shortcuts::KEY_ACTION_PREFIX) {
            let id = act_id.to_string();
            match outcome {
                RecorderOutcome::Recorded(chord) => {
                    let chord = chord.clone();
                    self.update_prefs_and_refresh(
                        |p| {
                            p.action_keys.overrides.insert(id, chord);
                        },
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                RecorderOutcome::Reset => {
                    self.update_prefs_and_refresh(
                        |p| {
                            p.action_keys.overrides.remove(&id);
                        },
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                    note = Some("Restored default action key".into());
                }
                RecorderOutcome::Clear => {
                    self.update_prefs_and_refresh(
                        |p| {
                            p.action_keys.overrides.insert(id, String::new());
                        },
                        PostSaveRefresh::Shortcuts,
                        cx,
                    );
                }
                _ => {}
            }
        } else if let Some(rest) = key.strip_prefix(panels::shortcuts::KEY_BINDING_PREFIX) {
            if let Ok(idx) = rest.parse::<usize>() {
                match outcome {
                    RecorderOutcome::Recorded(chord) => {
                        let chord = chord.clone();
                        self.update_prefs_and_refresh(
                            |p| {
                                if let Some(b) = p.bindings.get_mut(idx) {
                                    b.accelerator = chord;
                                }
                            },
                            PostSaveRefresh::Shortcuts,
                            cx,
                        );
                    }
                    RecorderOutcome::Reset | RecorderOutcome::Clear => {
                        self.update_prefs_and_refresh(
                            |p| {
                                if let Some(b) = p.bindings.get_mut(idx) {
                                    b.accelerator.clear();
                                }
                            },
                            PostSaveRefresh::Shortcuts,
                            cx,
                        );
                    }
                    _ => {}
                }
            }
        }
        note
    }

    /// Cancels any queued follow-up save and returns a receiver that fires once
    /// any currently in-flight save settles (used strictly by confirmed two-click
    /// `press_reset` so a stale save can never undo a reset, M3).
    pub(crate) fn cancel_pending_save_and_wait(&mut self) -> Option<async_channel::Receiver<()>> {
        self.pending_save = false;
        self.dirty_prefs = false;
        self.save_epoch = self.save_epoch.wrapping_add(1);
        self.register_save_waiter()
    }

    /// Waits for any in-flight save AND any queued `pending_save` iterations to
    /// finish naturally without cancelling them (used by `"Import..."` so
    /// cancelling the file dialog never drops queued user edits, M3).
    pub(crate) fn wait_for_saves(&mut self) -> Option<async_channel::Receiver<()>> {
        self.register_save_waiter()
    }

    fn register_save_waiter(&self) -> Option<async_channel::Receiver<()>> {
        if self.save_in_flight || self.pending_save {
            let (tx, rx) = async_channel::bounded(1);
            self.save_waiters
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(tx);
            Some(rx)
        } else {
            None
        }
    }

    /// Mutates `self.prefs`, immediately updates live `SettingsTokens` / font
    /// when `appearance` changes, and serializes field-level patch persistence
    /// through `SettingsBrain` so rapid drags never race out of order and
    /// pre-load edits can never wipe saved preferences with defaults (C1, M1).
    pub fn update_prefs(&mut self, mutate: impl FnOnce(&mut Preferences), cx: &mut Context<Self>) {
        if !self.prefs_loaded {
            return;
        }
        mutate(&mut self.prefs);
        self.sync_look_from_prefs();
        self.dirty_prefs = false;
        self.schedule_save(cx);
        cx.notify();
    }

    /// Mutates `self.prefs` and queues `refresh` to run strictly after the
    /// serialized `patch_preferences` call completes in Core, so re-reads never
    /// race ahead of the write.
    pub fn update_prefs_and_refresh(
        &mut self,
        mutate: impl FnOnce(&mut Preferences),
        refresh: PostSaveRefresh,
        cx: &mut Context<Self>,
    ) {
        if !self.prefs_loaded {
            return;
        }
        if !self.post_save_refresh.contains(&refresh) {
            self.post_save_refresh.push(refresh);
        }
        self.update_prefs(mutate, cx);
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if !self.prefs_loaded {
            return;
        }
        if self.save_in_flight {
            self.pending_save = true;
            return;
        }
        self.save_in_flight = true;
        self.pending_save = false;
        let mut batch_base = self.last_saved_prefs.clone();
        let mut base = self.last_saved_prefs.clone();
        let mut snapshot = self.prefs.clone();
        let mut epoch = self.save_epoch;
        let brain = self.brain.clone();
        let waiters = self.save_waiters.clone();
        cx.spawn(async move |weak, cx| {
            polled("settings save preferences", async move {
                let _done_guard = SaveDoneGuard(waiters);
                loop {
                    let res = brain
                        .patch_preferences(base.clone(), snapshot.clone())
                        .await;
                    let next_step = weak
                        .update(cx, |view, cx| {
                            if view.save_epoch != epoch {
                                // Keep `last_saved_prefs` accurate even when Reset or close
                                // superseded this save (m2).
                                if let Ok(saved) = res {
                                    view.last_saved_prefs = saved;
                                }
                                if view.pending_save {
                                    view.pending_save = false;
                                    return Some((
                                        view.last_saved_prefs.clone(),
                                        view.last_saved_prefs.clone(),
                                        view.prefs.clone(),
                                        view.save_epoch,
                                    ));
                                }
                                view.save_in_flight = false;
                                return None;
                            }

                            match res {
                                Ok(saved) => {
                                    view.save_error = None;
                                    view.last_saved_prefs = saved.clone();
                                    if view.pending_save {
                                        // Preserve any concurrent outside edits returned by Core
                                        // on fields untouched since `snapshot` (M1).
                                        view.prefs =
                                            merge_preferences(&snapshot, &view.prefs, &saved);
                                        view.pending_save = false;
                                        return Some((
                                            batch_base.clone(),
                                            view.last_saved_prefs.clone(),
                                            view.prefs.clone(),
                                            view.save_epoch,
                                        ));
                                    }
                                    // Merge any deferred external PreferencesChanged against the
                                    // whole batch's original `batch_base` so an external event
                                    // arriving during Save #1 can never revert Save #1's edits
                                    // after Save #2 finishes (M1).
                                    let final_prefs =
                                        if let Some(ext) = view.deferred_external.take() {
                                            merge_preferences(&batch_base, &saved, &ext)
                                        } else {
                                            saved
                                        };
                                    let files_changed = final_prefs.files != batch_base.files;
                                    view.prefs = final_prefs.clone();
                                    view.last_saved_prefs = final_prefs;
                                    view.panels.custom_url_needs_sync = true;
                                    view.sync_look_from_prefs();
                                    view.save_in_flight = false;
                                    let queued = std::mem::take(&mut view.post_save_refresh);
                                    let mut refreshed_drives = false;
                                    for refresh in queued {
                                        match refresh {
                                            PostSaveRefresh::Shortcuts => {
                                                panels::refresh_shortcuts(view, cx);
                                                if view.active_panel() == PanelId::Screenshot {
                                                    view.refresh_print_screen_status(cx);
                                                }
                                            }
                                            PostSaveRefresh::Dictation => {
                                                panels::refresh_dictation(view, cx);
                                            }
                                            PostSaveRefresh::Drives => {
                                                refreshed_drives = true;
                                                panels::refresh_drives(view, cx);
                                            }
                                            PostSaveRefresh::Widgets => {
                                                panels::widget_stage::refresh_readings(view, cx);
                                            }
                                        }
                                    }
                                    if !refreshed_drives && files_changed {
                                        if view.active_panel() == PanelId::Files {
                                            panels::refresh_drives(view, cx);
                                        } else {
                                            view.panels.drives_loaded = false;
                                        }
                                    }
                                    cx.notify();
                                    None
                                }
                                Err(err) => {
                                    // Roll back to the latest authoritative external snapshot if
                                    // one arrived while failing, otherwise `last_saved_prefs`,
                                    // and show a persistent in-panel error banner (M4, m1).
                                    let rollback = view
                                        .deferred_external
                                        .take()
                                        .unwrap_or_else(|| view.last_saved_prefs.clone());
                                    view.prefs = rollback.clone();
                                    view.last_saved_prefs = rollback;
                                    view.dirty_prefs = false;
                                    view.pending_save = false;
                                    view.panels.custom_url_needs_sync = true;
                                    view.sync_look_from_prefs();
                                    view.save_error =
                                        Some(format!("Could not save settings: {err}").into());
                                    view.status_note = Some(format!("Save failed: {err}").into());
                                    view.save_in_flight = false;
                                    cx.notify();
                                    None
                                }
                            }
                        })
                        .ok()
                        .flatten();
                    match next_step {
                        Some((next_batch_base, next_base, next_snap, next_epoch)) => {
                            batch_base = next_batch_base;
                            base = next_base;
                            snapshot = next_snap;
                            epoch = next_epoch;
                        }
                        None => break,
                    }
                }
            })
            .await
        })
        .detach();
    }

    /// Replaces `self.prefs`, immediately updates live `SettingsTokens` and font,
    /// and schedules panel input synchronization (M2).
    pub(crate) fn apply_preferences_and_restyle(
        &mut self,
        prefs: Preferences,
        cx: &mut Context<Self>,
    ) {
        self.prefs = prefs.clone();
        self.last_saved_prefs = prefs;
        self.prefs_loaded = true;
        self.deferred_external = None;
        self.save_error = None;
        self.dirty_prefs = false;
        self.panels.clear_dirty_and_errors();
        self.sync_look_from_prefs();
        if self.active_panel() == PanelId::Widgets {
            panels::widget_stage::refresh_readings(self, cx);
        }
        if self.active_panel() == PanelId::Files {
            panels::refresh_drives(self, cx);
        } else {
            self.panels.drives_loaded = false;
        }
        cx.notify();
    }

    fn sync_look_from_prefs(&mut self) {
        let next_look = Look::of(&self.prefs.appearance);
        if next_look != self.look {
            self.look = next_look;
            self.tokens = SettingsTokens::of(&self.look, self.frosted);
            self.typeface = theme::typeface(self.look.font, self.loaded);
            self.grain = None;
        }
    }

    /// Stages a valid edited custom web-search URL template into `self.prefs`
    /// without spawning an async save (used for synchronous `will_close` flush, C2).
    fn stage_websearch_custom_url(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panels.custom_url_dirty {
            return false;
        }
        let raw = self.panels.custom_url_input.read(cx).value().to_string();
        if let Some(err) = panels::websearch::validate_template(&raw, true) {
            self.panels.custom_url_error = Some(err);
            cx.notify();
            return false;
        }
        let normalized = panels::websearch::normalize_template(&raw);
        self.panels.custom_url_dirty = false;
        self.panels.custom_url_error = None;
        self.prefs.web_search.custom_url = normalized;
        self.dirty_prefs = true;
        true
    }

    /// Flushes a valid edited custom web-search URL template into `self.prefs`
    /// and persists through the serialized save queue.
    pub(crate) fn flush_websearch_custom_url(&mut self, cx: &mut Context<Self>) {
        if self.stage_websearch_custom_url(cx) {
            self.dirty_prefs = false;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Stages edited direct weather coordinates (`Called`, `Latitude`, `Longitude`)
    /// into `self.prefs` with `-90..=90` / `-180..=180` range validation.
    fn stage_weather_place(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panels.weather_dirty {
            return false;
        }
        let name = self
            .panels
            .weather_name_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let lat_raw = self.panels.weather_lat_input.read(cx).value().to_string();
        let lon_raw = self.panels.weather_lon_input.read(cx).value().to_string();
        let lat = match panels::widgets::parse_coordinate(&lat_raw, true) {
            Ok(v) => v,
            Err(err) => {
                self.panels.weather_error = Some(err);
                cx.notify();
                return false;
            }
        };
        let lon = match panels::widgets::parse_coordinate(&lon_raw, false) {
            Ok(v) => v,
            Err(err) => {
                self.panels.weather_error = Some(err);
                cx.notify();
                return false;
            }
        };
        self.panels.weather_dirty = false;
        self.panels.weather_error = None;
        self.prefs.widgets.place.name = if name.is_empty() {
            format!("{lat:.2}, {lon:.2}")
        } else {
            name
        };
        self.prefs.widgets.place.region.clear();
        self.prefs.widgets.place.latitude = lat;
        self.prefs.widgets.place.longitude = lon;
        self.dirty_prefs = true;
        true
    }

    /// Validates and persists edited weather coordinates through the serialized save queue.
    pub(crate) fn flush_weather_place(&mut self, cx: &mut Context<Self>) {
        if self.stage_weather_place(cx) {
            self.dirty_prefs = false;
            if !self.post_save_refresh.contains(&PostSaveRefresh::Widgets) {
                self.post_save_refresh.push(PostSaveRefresh::Widgets);
            }
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Stages edited screenshot upload fields into `self.prefs`, validating
    /// non-empty custom upload URLs require `http://` or `https://` (M3).
    fn stage_screenshot_upload(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panels.screenshot_upload_dirty {
            return false;
        }
        let custom_url = self
            .panels
            .screenshot_url_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if !custom_url.is_empty()
            && !custom_url.starts_with("https://")
            && !custom_url.starts_with("http://")
        {
            self.panels.screenshot_upload_error =
                Some("Upload address must start with https:// or http://.".into());
            cx.notify();
            return false;
        }
        self.prefs.screenshot.upload.imgur_client_id = self
            .panels
            .screenshot_imgur_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.prefs.screenshot.upload.custom_url = custom_url;
        self.prefs.screenshot.upload.custom_field = self
            .panels
            .screenshot_field_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.prefs.screenshot.upload.custom_json_path = self
            .panels
            .screenshot_json_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.panels.screenshot_upload_dirty = false;
        self.panels.screenshot_upload_error = None;
        self.dirty_prefs = true;
        true
    }

    /// Persists edited screenshot upload fields through the serialized save queue.
    pub(crate) fn flush_screenshot_upload(&mut self, cx: &mut Context<Self>) {
        if self.stage_screenshot_upload(cx) {
            self.dirty_prefs = false;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Whether the Screenshot panel's "More recording options" disclosure is currently expanded.
    pub fn screenshot_more_recording_open(&self) -> bool {
        self.screenshot_more_recording_open
    }

    /// Whether the Dictation panel's "More engines" disclosure is expanded: as last toggled, or
    /// open while a cloud backend is in use so the backend transcribing is never hidden.
    pub fn dictation_more_engines_open(&self) -> bool {
        self.panels
            .dictation_more_engines
            .unwrap_or(self.prefs.dictation.provider_id != "local")
    }

    /// Whether the Screenshot panel is currently awaiting the async microphone probe.
    pub fn screenshot_mics_loading(&self) -> bool {
        self.screenshot_mics_loading
    }

    /// Error message from the most recent failed microphone discovery probe, if any.
    pub fn screenshot_mics_error(&self) -> Option<&str> {
        self.screenshot_mics_error.as_deref()
    }

    /// Retries async microphone discovery after a previous probe error.
    pub fn retry_screenshot_mics(&mut self, cx: &mut Context<Self>) {
        if self.screenshot_mics_loading {
            return;
        }
        self.screenshot_mics_loading = true;
        self.screenshot_mics_error = None;
        cx.notify();
        let mics_fut = self.brain.list_record_mics();
        cx.spawn(async move |weak, cx| {
            polled("settings screenshot mics retry", async move {
                let res = mics_fut.await;
                let _ = weak.update(cx, |view, cx| {
                    view.screenshot_mics_loading = false;
                    match res {
                        Ok(list) => {
                            view.screenshot_mics = Some(list);
                            view.screenshot_mics_error = None;
                        }
                        Err(err) => {
                            view.screenshot_mics_error = Some(err);
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Sets the "More recording options" disclosure state cleanly.
    pub fn set_screenshot_more_recording_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.screenshot_more_recording_open != open {
            self.screenshot_more_recording_open = open;
            cx.notify();
        }
    }

    /// Toggles the "More recording options" disclosure open/closed.
    pub fn toggle_screenshot_more_recording(&mut self, cx: &mut Context<Self>) {
        self.screenshot_more_recording_open = !self.screenshot_more_recording_open;
        cx.notify();
    }

    /// Hydrates Screenshot panel recording state (microphones, encoder probe, default folders,
    /// active recording notice) asynchronously without blocking the UI thread.
    pub fn ensure_screenshot_loaded(&mut self, cx: &mut Context<Self>) {
        let brain = self.brain.clone();
        if self.screenshot_default_folder.is_empty()
            || self.screenshot_recordings_default_folder.is_empty()
        {
            let fut = brain.screenshot_folders();
            cx.spawn(async move |weak, cx| {
                polled("settings screenshot folders", async move {
                    let (shots, recs) = fut.await;
                    let _ = weak.update(cx, |view, cx| {
                        view.screenshot_default_folder = shots;
                        view.screenshot_recordings_default_folder = recs;
                        cx.notify();
                    });
                })
                .await
            })
            .detach();
        }

        let active_fut = brain.is_recording_active();
        cx.spawn(async move |weak, cx| {
            polled("settings screenshot active rec", async move {
                let active = active_fut.await;
                let _ = weak.update(cx, |view, cx| {
                    if view.screenshot_recording_active != active {
                        view.screenshot_recording_active = active;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();

        self.refresh_print_screen_status(cx);

        if !self.screenshot_mics_loading
            && self.screenshot_mics.is_none()
            && self.screenshot_mics_error.is_none()
        {
            self.screenshot_mics_loading = true;
            let mics_fut = brain.list_record_mics();
            cx.spawn(async move |weak, cx| {
                polled("settings screenshot mics", async move {
                    let res = mics_fut.await;
                    let _ = weak.update(cx, |view, cx| {
                        view.screenshot_mics_loading = false;
                        match res {
                            Ok(list) => {
                                view.screenshot_mics = Some(list);
                                view.screenshot_mics_error = None;
                            }
                            Err(err) => {
                                view.screenshot_mics_error = Some(err);
                            }
                        }
                        cx.notify();
                    });
                })
                .await
            })
            .detach();
        }

        if !self.screenshot_probing && !self.screenshot_probe_loaded {
            self.screenshot_probing = true;
            let probe_fut = brain.probe_record_encoder(false);
            cx.spawn(async move |weak, cx| {
                polled("settings screenshot encoder probe", async move {
                    let result = probe_fut.await;
                    let _ = weak.update(cx, |view, cx| {
                        view.screenshot_probing = false;
                        view.screenshot_probe_loaded = true;
                        view.screenshot_probe_result = Some(result);
                        cx.notify();
                    });
                })
                .await
            })
            .detach();
        }
    }

    /// Refreshes live Windows Print Screen ownership and competing screenshot tools,
    /// discarding out-of-order responses via `print_screen_probe_gen`.
    pub fn refresh_print_screen_status(&mut self, cx: &mut Context<Self>) {
        self.print_screen_probe_gen = self.print_screen_probe_gen.wrapping_add(1);
        let gen = self.print_screen_probe_gen;
        let fut = self.brain.print_screen_status();
        cx.spawn(async move |weak, cx| {
            polled("settings screenshot print screen status", async move {
                let status = fut.await;
                let _ = weak.update(cx, |view, cx| {
                    if view.print_screen_probe_gen != gen {
                        return;
                    }
                    let changed = !view.screenshot_print_screen_loaded
                        || view.screenshot_print_screen != status;
                    view.screenshot_print_screen = status;
                    view.screenshot_print_screen_loaded = true;
                    if changed {
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// Re-attempts `RegisterHotKey` for refused bindings (e.g. after returning from Windows
    /// Settings) and refreshes `self.conflicts`.
    pub fn retry_hotkey_conflicts(&mut self, cx: &mut Context<Self>) {
        let fut = self.brain.retry_hotkey_conflicts();
        cx.spawn(async move |weak, cx| {
            polled("settings retry hotkey conflicts", async move {
                let conflicts = fut.await;
                let _ = weak.update(cx, |view, cx| {
                    if view.conflicts != conflicts {
                        view.conflicts = conflicts;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// Candidate `KeyOwner.does` labels corresponding to `key_id` itself so clash checks never
    /// report a newly recorded shortcut as clashing with itself.
    fn self_owner_labels(&self, key_id: &str) -> Vec<String> {
        if key_id == panels::general::KEY_SUMMON {
            vec![
                "Summon the launcher".to_string(),
                "Open FlashRail".to_string(),
            ]
        } else if key_id == panels::general::KEY_SWITCHER {
            vec!["Open the window switcher".to_string()]
        } else if key_id == panels::screenshot::KEY_CAPTURE {
            vec!["Take a screenshot".to_string()]
        } else if key_id == panels::screenshot::KEY_CAPTURE_SCREEN {
            vec!["Copy every screen".to_string()]
        } else if key_id == panels::screenshot::KEY_RECORD {
            vec!["Record screen".to_string()]
        } else if key_id == panels::screenshot::KEY_LAST_REGION {
            vec!["Capture last region".to_string()]
        } else if key_id == panels::screenshot::KEY_TEXT {
            vec!["Extract text".to_string()]
        } else if key_id == panels::screenshot::KEY_QR {
            vec!["Read QR code".to_string()]
        } else if key_id == panels::screenshot::KEY_SCROLL {
            vec!["Scrolling capture".to_string()]
        } else if let Some(rest) = key_id.strip_prefix(panels::shortcuts::KEY_NAV_PREFIX) {
            rest.parse::<usize>()
                .ok()
                .and_then(|idx| Move::ALL.get(idx))
                .map(|mv| vec![mv.title().to_string()])
                .unwrap_or_default()
        } else if let Some(act_id) = key_id.strip_prefix(panels::shortcuts::KEY_ACTION_PREFIX) {
            let mut out = vec![act_id.to_string()];
            if let Some(act) = self.panels.action_shortcuts.iter().find(|a| a.id == act_id) {
                out.push(act.title.clone());
            }
            out
        } else if let Some(rest) = key_id.strip_prefix(panels::shortcuts::KEY_BINDING_PREFIX) {
            let Some(binding) = rest.parse::<usize>().ok().and_then(|i| self.prefs.bindings.get(i))
            else {
                return Vec::new();
            };
            let mut base = vec![binding.action.clone()];
            if binding.action == flashrail_core::bindings::PANEL {
                base.push("Open the Action Panel".to_string());
            } else if binding.action == flashrail_core::bindings::PRIMARY {
                base.push("Run the first action".to_string());
            } else {
                if let Some(row) = self
                    .panels
                    .index_page
                    .rows
                    .iter()
                    .find(|r| r.id == binding.action)
                {
                    base.push(row.title.clone());
                }
                if let Some(act) = self
                    .panels
                    .action_shortcuts
                    .iter()
                    .find(|a| a.id == binding.action)
                {
                    base.push(act.title.clone());
                }
            }
            match binding.argument.as_deref() {
                Some(arg) => base.into_iter().map(|what| format!("{what}: {arg}")).collect(),
                None => base,
            }
        } else if let Some(cmd_id) = key_id.strip_prefix(panels::advanced::KEY_INDEX_CMD_PREFIX) {
            let mut out = vec![cmd_id.to_string(), "Run the first action".to_string()];
            if let Some(row) = self.panels.index_page.rows.iter().find(|r| r.id == cmd_id) {
                out.push(row.title.clone());
            }
            out
        } else {
            Vec::new()
        }
    }

    /// Checks `key_owners` for `chord`, excluding the binding `key_id` itself so editing a
    /// shortcut never triggers a false self-clash, and surfaces any real clash inline on `key_id`.
    fn spawn_clash_check(&mut self, key_id: SharedString, chord: String, cx: &mut Context<Self>) {
        self.clash_check_gen = self.clash_check_gen.wrapping_add(1);
        let gen = self.clash_check_gen;
        let self_labels = self.self_owner_labels(key_id.as_ref());
        let brain = self.brain.clone();
        let pretty = chord_parts(&chord).join(" + ");
        cx.spawn(async move |weak, cx| {
            polled("settings key_owners clash check", async move {
                if let Ok(owners) = brain.key_owners(chord).await {
                    let mut skipped_self = false;
                    let names: Vec<String> = owners
                        .into_iter()
                        .filter(|o| {
                            if !skipped_self
                                && self_labels
                                    .iter()
                                    .any(|label| o.does.eq_ignore_ascii_case(label))
                            {
                                skipped_self = true;
                                return false;
                            }
                            true
                        })
                        .map(|o| format!("{} ({})", o.does, o.section))
                        .collect();
                    if !names.is_empty() {
                        let warning: SharedString =
                            format!("{pretty} is also bound to: {}", names.join(", ")).into();
                        let _ = weak.update(cx, |view, cx| {
                            if view.clash_check_gen != gen {
                                return;
                            }
                            view.status_note = Some(warning.clone());
                            view.recorder_note = Some((key_id.clone(), warning));
                            cx.notify();
                        });
                    }
                }
            })
            .await
        })
        .detach();
    }

    /// Binds Screenshot capture (`prefs.hotkey.capture`) directly to `PrintScreen`.
    pub fn use_print_screen_for_capture(&mut self, cx: &mut Context<Self>) {
        if !self.prefs_loaded {
            return;
        }
        self.recording_key = None;
        self.stop_hook_capture();
        self.recorder_note = None;
        self.last_recorded = Some(RecorderOutcome::Recorded("PrintScreen".to_string()));
        self.status_note = Some("Screenshot hotkey set to PrtSc".into());
        self.update_prefs_and_refresh(
            |p| p.hotkey.capture = "PrintScreen".to_string(),
            PostSaveRefresh::Shortcuts,
            cx,
        );
        self.spawn_clash_check(
            panels::screenshot::KEY_CAPTURE.into(),
            "PrintScreen".to_string(),
            cx,
        );
    }

    /// Opens the exact Windows Settings page holding the Print Screen switch.
    pub fn open_windows_print_screen_settings(&mut self, cx: &mut Context<Self>) {
        let uri = self.screenshot_print_screen.page_uri.clone();
        self.screenshot_print_screen_error = None;
        cx.notify();
        let fut = self.brain.open_print_screen_settings(uri);
        cx.spawn(async move |weak, cx| {
            polled("settings open windows print screen page", async move {
                let res = fut.await;
                if let Err(err) = res {
                    let _ = weak.update(cx, |view, cx| {
                        view.screenshot_print_screen_error = Some(err.into());
                        cx.notify();
                    });
                }
            })
            .await
        })
        .detach();
    }

    /// Re-runs the hardware encoder probe after clearing its cache (`ProbeRetry` "Try again").
    pub fn retry_screenshot_encoder_probe(&mut self, cx: &mut Context<Self>) {
        if self.screenshot_probing {
            return;
        }
        self.screenshot_probing = true;
        cx.notify();
        let probe_fut = self.brain.probe_record_encoder(true);
        cx.spawn(async move |weak, cx| {
            polled("settings screenshot encoder retry", async move {
                let result = probe_fut.await;
                let _ = weak.update(cx, |view, cx| {
                    view.screenshot_probing = false;
                    view.screenshot_probe_loaded = true;
                    view.screenshot_probe_result = Some(result);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Opens a native folder picker for Screenshots or Recordings output folder.
    pub fn browse_screenshot_folder(&mut self, recordings: bool, cx: &mut Context<Self>) {
        let title = if recordings {
            "Choose recordings folder".to_string()
        } else {
            "Choose screenshots folder".to_string()
        };
        let fut = self.brain.pick_folder(title);
        cx.spawn(async move |weak, cx| {
            polled("settings screenshot browse folder", async move {
                if let Some(path) = fut.await {
                    let _ = weak.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| {
                                if recordings {
                                    p.screenshot.folders.recordings_directory = path;
                                } else {
                                    p.screenshot.folders.save_directory = path;
                                }
                            },
                            cx,
                        );
                    });
                }
            })
            .await
        })
        .detach();
    }

    /// Switches the active AI provider and re-syncs the AI text inputs.
    pub(crate) fn select_ai_provider(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stage_ai_fields(cx);
        let chosen = id.to_string();
        self.update_prefs(|p| p.ai.provider = chosen, cx);
        self.panels.ai_fields_dirty = false;
        self.panels.ai_models.clear();
        self.panels.ai_address_error = None;
        self.panels.ai_key_revealed = false;
        self.panels
            .ai_key_input
            .update(cx, |f, cx| f.set_masked(true, window, cx));
        let prefs = self.prefs.clone();
        self.panels.sync_from_prefs(&prefs, window, cx);
        cx.notify();
    }

    /// Removes an AI provider from `prefs.ai.providers` and re-syncs inputs.
    pub(crate) fn remove_ai_provider(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = id.to_string();
        self.update_prefs(
            |p| {
                p.ai.providers.retain(|x| x.id != target);
                if p.ai.provider == target {
                    p.ai.provider =
                        p.ai.providers
                            .first()
                            .map(|x| x.id.clone())
                            .unwrap_or_default();
                }
            },
            cx,
        );
        self.panels.ai_fields_dirty = false;
        self.panels.ai_models.clear();
        self.panels.ai_address_error = None;
        self.panels.ai_key_revealed = false;
        self.panels
            .ai_key_input
            .update(cx, |f, cx| f.set_masked(true, window, cx));
        let prefs = self.prefs.clone();
        self.panels.sync_from_prefs(&prefs, window, cx);
        cx.notify();
    }

    /// Stages edited AI provider & SearXNG fields into `self.prefs`.
    fn stage_ai_fields(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if self.panels.ai_fields_dirty {
            let active_id = panels::ai::active_provider(&self.prefs.ai)
                .map(|p| p.id.clone())
                .unwrap_or_default();
            if !active_id.is_empty() {
                let addr = self
                    .panels
                    .ai_address_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                let is_cli = self
                    .prefs
                    .ai
                    .providers
                    .iter()
                    .find(|p| p.id == active_id)
                    .is_some_and(|p| p.wire == Wire::ClaudeCode);
                if !is_cli {
                    if let Some(err) = panels::ai::validate_http_url(&addr, "Address") {
                        self.panels.ai_address_error = Some(err);
                        cx.notify();
                        return false;
                    }
                }
                let model = self
                    .panels
                    .ai_model_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                let key = self.panels.ai_key_input.read(cx).value().trim().to_string();
                if let Some(prov) = self
                    .prefs
                    .ai
                    .providers
                    .iter_mut()
                    .find(|p| p.id == active_id)
                {
                    prov.model = model;
                    if !is_cli {
                        prov.base_url = addr;
                        prov.api_key = key;
                    }
                    changed = true;
                }
            }
            self.panels.ai_fields_dirty = false;
            self.panels.ai_address_error = None;
        }
        if self.panels.ai_searxng_dirty {
            let searx = self
                .panels
                .ai_searxng_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if let Some(err) = panels::ai::validate_http_url(&searx, "SearXNG address") {
                self.panels.ai_searxng_error = Some(err);
                cx.notify();
                return false;
            }
            self.prefs.ai.search = searx;
            self.panels.ai_searxng_dirty = false;
            self.panels.ai_searxng_error = None;
            changed = true;
        }
        if changed {
            self.dirty_prefs = true;
        }
        changed
    }

    /// Validates and persists edited AI fields through the serialized save queue.
    pub(crate) fn flush_ai_fields(&mut self, cx: &mut Context<Self>) {
        if self.stage_ai_fields(cx) {
            self.dirty_prefs = false;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Stages edited Dictation text fields (cloud API key, endpoint, instructions, vocabulary).
    fn stage_dictation_fields(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panels.dictation_fields_dirty {
            return false;
        }
        let ep = self
            .panels
            .dictation_endpoint_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if let Some(err) = panels::ai::validate_http_url(&ep, "Custom endpoint") {
            self.panels.dictation_endpoint_error = Some(err);
            cx.notify();
            return false;
        }
        let key = self
            .panels
            .dictation_key_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let inst = self
            .panels
            .dictation_instructions_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let vocab = self
            .panels
            .dictation_vocab_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.prefs.dictation.provider.api_key = if key.is_empty() { None } else { Some(key) };
        self.prefs.dictation.provider.base_url = if ep.is_empty() { None } else { Some(ep) };
        self.prefs.dictation.custom_instructions = inst;
        self.prefs.dictation.vocabulary = vocab;
        self.panels.dictation_fields_dirty = false;
        self.panels.dictation_endpoint_error = None;
        self.dirty_prefs = true;
        true
    }

    /// Validates and persists edited Dictation fields through the serialized save queue.
    pub(crate) fn flush_dictation_fields(&mut self, cx: &mut Context<Self>) {
        if self.stage_dictation_fields(cx) {
            self.dirty_prefs = false;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Stages edited HTTP Text-to-Speech fields into `self.prefs.tts`.
    fn stage_tts_fields(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panels.tts_dirty {
            return false;
        }
        let addr = self
            .panels
            .tts_address_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if let Some(err) = panels::ai::validate_http_url(&addr, "Address") {
            self.panels.tts_address_error = Some(err);
            cx.notify();
            return false;
        }
        let voice = self
            .panels
            .tts_voice_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let key = self
            .panels
            .tts_key_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let model = self
            .panels
            .tts_model_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.prefs.tts.voice = voice;
        self.prefs.tts.provider.base_url = if addr.is_empty() { None } else { Some(addr) };
        self.prefs.tts.provider.api_key = if key.is_empty() { None } else { Some(key) };
        self.prefs.tts.provider.last_model_id = if model.is_empty() { None } else { Some(model) };
        self.panels.tts_dirty = false;
        self.panels.tts_address_error = None;
        self.dirty_prefs = true;
        true
    }

    /// Validates and persists edited HTTP TTS fields through the serialized save queue.
    pub(crate) fn flush_tts_fields(&mut self, cx: &mut Context<Self>) {
        if self.stage_tts_fields(cx) {
            self.dirty_prefs = false;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Stages an edited Extensions store GitHub token into `self.prefs.store`.
    fn stage_extensions_token(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panels.ext_token_dirty {
            return false;
        }
        let tok = self
            .panels
            .ext_token_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        self.prefs.store.github_token = if tok.is_empty() { None } else { Some(tok) };
        self.panels.ext_token_dirty = false;
        self.dirty_prefs = true;
        true
    }

    /// Persists an edited Extensions GitHub token through the serialized save queue.
    pub(crate) fn flush_extensions_token(&mut self, cx: &mut Context<Self>) {
        if self.stage_extensions_token(cx) {
            self.dirty_prefs = false;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Stages and validates `prefs.scripts.timeout_seconds` (`1..=3600`).
    fn stage_scripts_timeout(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.panels.scripts_timeout_dirty {
            return false;
        }
        let raw = self
            .panels
            .scripts_timeout_input
            .read(cx)
            .value()
            .to_string();
        match panels::scripts::parse_timeout_seconds(&raw) {
            Ok(secs) => {
                self.prefs.scripts.timeout_seconds = secs;
                self.panels.scripts_timeout_dirty = false;
                self.panels.scripts_timeout_error = None;
                self.dirty_prefs = true;
                true
            }
            Err(err) => {
                self.panels.scripts_timeout_error = Some(err);
                cx.notify();
                false
            }
        }
    }

    /// Validates and persists `prefs.scripts.timeout_seconds`.
    pub(crate) fn flush_scripts_timeout(&mut self, cx: &mut Context<Self>) {
        if self.stage_scripts_timeout(cx) {
            self.dirty_prefs = false;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Builds a [`controls::row`] bound to `anchor`, live scroll tracking,
    /// highlight pulse, and `reduce_motion` state.
    pub(crate) fn row_anchor(
        &self,
        anchor: RowAnchor,
        title: impl Into<SharedString>,
        hint: Option<SharedString>,
        control: AnyElement,
        narrow: bool,
        disabled: bool,
    ) -> Div {
        tag_last_kbd_anchor(anchor);
        let is_hi = self.highlighted_anchor() == Some(anchor);
        row(
            Some(anchor),
            Some(&self.row_offsets),
            Some(&self.scroll_viewport_y),
            Some(&self.scroll_handle),
            title,
            hint,
            control,
            narrow,
            is_hi,
            self.reduce_motion,
            disabled,
            &self.tokens,
        )
    }

    /// Wraps a custom block (like the Appearance theme gallery) with [`RowAnchor`]
    /// scroll tracking and highlight pulse without an inner row header (W9-m5).
    pub(crate) fn anchor_block(&self, anchor: RowAnchor, inner: Div) -> Div {
        let is_hi = self.highlighted_anchor() == Some(anchor);
        anchor_wrapper(
            anchor,
            &self.row_offsets,
            &self.scroll_viewport_y,
            &self.scroll_handle,
            is_hi,
            self.reduce_motion,
            &self.tokens,
            inner,
        )
    }

    /// Compact secondary action button used across Settings panels.
    pub(crate) fn panel_button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on_press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let t = self.tokens;
        let cb = Rc::new(on_press);
        let cb_kbd = cb.clone();
        let kbd_focused =
            register_kbd_control(Some(Rc::new(move |window, cx| cb_kbd(window, cx))), None);
        let mut shadows = vec![top_bevel_shadow(t.top_bevel)];
        if kbd_focused {
            shadows.extend(focus_ring_shadows(&t));
        }
        div()
            .id(id)
            .h(px(CONTROL_HEIGHT_COMPACT))
            .px(px(9.0))
            .rounded(px(CONTROL_RADIUS))
            .bg(t.control_bg)
            .border_1()
            .border_color(t.control_border)
            .shadow(shadows)
            .cursor_pointer()
            .flex()
            .items_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .on_click(move |_: &ClickEvent, window, cx| {
                guard("settings panel button click", || cb(window, cx))
            })
            .child(label.into())
    }

    /// Starts a Tier-1 `KeyRecorder` capture session (for panels and tests).
    pub fn start_recording_key(&mut self, key: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.open_select = None;
        self.clash_check_gen = self.clash_check_gen.wrapping_add(1);
        self.recorder_note = None;
        self.recording_key = Some(ActiveRecorder {
            key: key.into(),
            last_outcome: None,
        });
        // Replace any prior capture session in-place without calling `end_hotkey_capture`
        // (and thus `stop()`) first, avoiding a stop->arm race when switching recorders.
        self.capture_task = None;
        if let Some((session, mut rx)) = self.brain.begin_hotkey_capture(self.window_hwnd) {
            self.capture_session = Some(session);
            self.capture_task = Some(cx.spawn(async move |weak, cx| {
                polled("settings hook key capture", async move {
                    while let Some(captured) = rx.recv().await {
                        let input = KeyInput {
                            key: captured.key,
                            ctrl: captured.ctrl,
                            alt: captured.alt,
                            shift: captured.shift,
                            meta: captured.win,
                            ..Default::default()
                        };
                        let keep_going = weak
                            .update(cx, |view, cx| {
                                if view.capture_session != Some(captured.session) {
                                    return false;
                                }
                                view.handle_recorded_input(&input, cx);
                                view.recording_key.is_some()
                            })
                            .unwrap_or(false);
                        if !keep_going {
                            break;
                        }
                    }
                })
                .await
            }));
        } else if let Some(prev) = self.capture_session.take() {
            self.brain.end_hotkey_capture(prev);
        }
        cx.notify();
    }

    /// Cancels an active `KeyRecorder` capture session (on Esc, outside click,
    /// or window blur per M4).
    pub fn cancel_recording_key(&mut self, cx: &mut Context<Self>) {
        self.stop_hook_capture();
        self.clash_check_gen = self.clash_check_gen.wrapping_add(1);
        self.recorder_note = None;
        if self.recording_key.take().is_some() {
            self.last_recorded = Some(RecorderOutcome::Cancel);
            self.status_note = Some("Shortcut recording cancelled".into());
            cx.notify();
        }
    }

    /// Opens a `Select` popover overlay (for panels and tests).
    pub fn show_select(&mut self, select: OpenSelect, cx: &mut Context<Self>) {
        self.recording_key = None;
        self.stop_hook_capture();
        self.open_select = Some(select);
        cx.notify();
    }

    /// Updates live look/theme/font and refreshes [`SettingsTokens`].
    pub fn set_look(&mut self, look: Look, typeface: Typeface, cx: &mut Context<Self>) {
        self.look = look;
        self.typeface = typeface;
        self.tokens = SettingsTokens::of(&self.look, self.frosted);
        self.grain = None;
        cx.notify();
    }

    /// Updates whether the OS acrylic backdrop is visible.
    pub fn set_frosted(&mut self, frosted: bool, cx: &mut Context<Self>) {
        if self.frosted != frosted {
            self.frosted = frosted;
            self.tokens = SettingsTokens::of(&self.look, self.frosted);
            cx.notify();
        }
    }

    /// Updates OS reduced-motion setting.
    pub fn set_reduce_motion(&mut self, reduce: bool, cx: &mut Context<Self>) {
        if self.reduce_motion != reduce {
            self.reduce_motion = reduce;
            cx.notify();
        }
    }

    /// Applies an external `PreferencesChanged` event cleanly: if a save or
    /// local edit is active, retains the latest external snapshot in
    /// `deferred_external` instead of dropping it so untouched fields merge once
    /// the save finishes (M1).
    pub fn apply_preferences(&mut self, prefs: Preferences, cx: &mut Context<Self>) {
        if self.save_in_flight || self.pending_save || self.dirty_prefs {
            self.deferred_external = Some(prefs);
            return;
        }
        self.deferred_external = None;
        let files_changed = self.prefs.files != prefs.files;
        self.prefs = prefs.clone();
        self.last_saved_prefs = prefs;
        if self.active_panel() == PanelId::Widgets {
            panels::widget_stage::refresh_readings(self, cx);
        }
        self.prefs_loaded = true;
        self.panels.custom_url_needs_sync = true;
        self.sync_look_from_prefs();
        onboarding::read_words(self, cx);
        if files_changed {
            if self.active_panel() == PanelId::Files {
                panels::refresh_drives(self, cx);
            } else {
                self.panels.drives_loaded = false;
            }
        }
        cx.notify();
    }

    /// Exposes `save_in_flight` state for headless tests verifying the external
    /// `PreferencesChanged` guard.
    pub fn set_save_in_flight_for_test(&mut self, in_flight: bool) {
        self.save_in_flight = in_flight;
    }

    /// Applies a drained batch of window-scoped bus [`events::SettingsChanges`].
    pub fn apply_changes(&mut self, changes: events::SettingsChanges, cx: &mut Context<Self>) {
        if let Some(prefs) = changes.preferences {
            self.apply_preferences(prefs, cx);
        }
        if let Some(troubles) = changes.status {
            self.apply_troubles(troubles, cx);
        }
        if let Some(progress) = changes.update {
            self.apply_update_progress(progress, cx);
        }
        if let Some(standing) = changes.extension_updates {
            self.apply_extension_updates(standing, cx);
        }
        if let Some(total) = changes.registry {
            self.apply_registry_updated(total, cx);
        }
        if let Some(setup) = changes.dictation_setup {
            self.apply_dictation_setup(setup, cx);
        }
        if let Some(dl) = changes.voice_download {
            self.apply_voice_download(dl, cx);
        }
        if let Some(sys) = changes.system_settings {
            self.set_reduce_motion(sys.reduce_motion, cx);
        }
    }

    /// Applies a live `StatusChanged` trouble list.
    pub fn apply_troubles(&mut self, troubles: Vec<Trouble>, cx: &mut Context<Self>) {
        self.troubles = troubles;
        cx.notify();
    }

    /// The speech model install drawn on its card, if one is running.
    pub fn dictation_install(&self) -> Option<&panels::dictation::InstallRun> {
        self.panels.dictation_install.as_ref()
    }

    /// The setup stage the Dictation panel holds for its progress bar.
    pub fn dictation_setup(&self) -> Option<&SetupProgress> {
        self.panels.dictation_setup.as_ref()
    }

    /// The error banner over the speech models.
    pub fn dictation_error(&self) -> Option<&SharedString> {
        self.panels.dictation_error.as_ref()
    }

    /// Applies a live `DictationSetup` progress payload: to the model card
    /// installing, when there is one, and otherwise to the setup bar. A run's
    /// end clears both, so nothing finished stays on screen.
    pub fn apply_dictation_setup(&mut self, progress: SetupProgress, cx: &mut Context<Self>) {
        match (&progress, self.panels.dictation_install.as_mut()) {
            (SetupProgress::Ready, Some(run)) => {
                let id = run.model_id.clone();
                panels::dictation::install_finished(self, id, cx);
            }
            (SetupProgress::Failed { error }, Some(run)) => {
                if !run.stopping {
                    self.panels.dictation_error = Some(error.clone().into());
                }
                self.panels.dictation_install = None;
                panels::refresh_dictation(self, cx);
            }
            (_, Some(run)) => run.observe(&progress, std::time::Instant::now()),
            _ => {}
        }
        let finished = matches!(progress, SetupProgress::Ready | SetupProgress::Failed { .. });
        self.panels.dictation_setup = (!finished).then_some(progress);
        cx.notify();
    }

    /// Applies a live `VoiceDownload` progress payload for offline Piper voices.
    pub fn apply_voice_download(&mut self, progress: VoiceDownloading, cx: &mut Context<Self>) {
        self.panels.voice_download = Some(progress);
        cx.notify();
    }

    /// Applies a full [`UpdateState`] snapshot and refreshes the About sidebar dot.
    pub fn apply_update_state(&mut self, state: UpdateState, cx: &mut Context<Self>) {
        self.update_available_dot = matches!(
            state.progress,
            UpdateProgress::Available { .. } | UpdateProgress::Ready { .. }
        );
        self.panels.update_state = state;
        cx.notify();
    }

    /// Applies a live `UpdateChanged` progress event directly.
    pub fn apply_update_progress(&mut self, progress: UpdateProgress, cx: &mut Context<Self>) {
        self.update_available_dot = matches!(
            progress,
            UpdateProgress::Available { .. } | UpdateProgress::Ready { .. }
        );
        self.panels.update_state.progress = progress;
        cx.notify();
    }

    /// Applies a live `ExtensionUpdatesChanged` standing snapshot.
    pub fn apply_extension_updates(
        &mut self,
        standing: ExtensionUpdatesStanding,
        cx: &mut Context<Self>,
    ) {
        self.extension_update_dot = !standing.behind.is_empty();
        self.panels.extension_updates = standing;
        cx.notify();
    }

    /// Applies a live `RegistryUpdated` event (refreshing Advanced index count if loaded).
    pub fn apply_registry_updated(&mut self, total: usize, cx: &mut Context<Self>) {
        self.panels.diagnostics.indexed_commands = total;
        if self.panels.advanced_loaded {
            panels::refresh_index_rows(self, cx);
        }
        if self.panels.extensions_loaded {
            panels::refresh_extensions(self, cx);
        }
        cx.notify();
    }

    /// Switches to `panel`, cancelling transient popovers, armed resets, and
    /// active key recorders, and resetting scroll to top before measuring any
    /// target [`RowAnchor`] (C1, M5).
    pub fn select_panel(
        &mut self,
        panel: PanelId,
        anchor: Option<RowAnchor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active = panel;
        self.drawer_open = false;
        self.open_select = None;
        self.recording_key = None;
        self.stop_hook_capture();
        self.clash_check_gen = self.clash_check_gen.wrapping_add(1);
        self.recorder_note = None;
        self.status_note = None;
        self.screenshot_print_screen_error = None;
        self.reset_armed = None;
        self.reset_undo = None;
        self.armed_action = None;
        if !matches!(self.kbd_focus, FocusZone::Sidebar(_)) {
            self.kbd_focus = FocusZone::None;
        }
        self.pending_focus_anchor = None;
        self.row_offsets.borrow_mut().clear();
        self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        self.scroll_sidebar_to_active(panel);
        self.pending_scroll_scheduled = false;
        if panel == PanelId::Widgets {
            self.panels.widget_page.open = anchor
                .and_then(panels::widgets::widget_of)
                .map(str::to_string);
        } else {
            for picture in self.panels.widget_page.left() {
                crate::ui::launcher::let_go_picture(picture, window, cx);
            }
        }
        panels::ensure_loaded(self, panel, cx);
        if panel == PanelId::Screenshot {
            if anchor.is_some_and(RowAnchor::in_more_recording_options) {
                self.screenshot_more_recording_open = true;
            }
            self.ensure_screenshot_loaded(cx);
        }
        if anchor.is_some_and(RowAnchor::in_more_speech_engines) {
            self.panels.dictation_more_engines = Some(true);
        }
        self.panels.sync_from_prefs(&self.prefs, window, cx);

        if let Some(target) = anchor {
            let token = self.next_timer_gen();
            self.pending_scroll = Some((target, 2));
            self.highlight_anchor = Some((target, token));
            // Schedule a repaint after HIGHLIGHT_PULSE_DURATION on the executor clock
            // so the highlight clears deterministically without wall-clock race flakes (M5).
            cx.spawn(async move |weak, cx| {
                polled("settings highlight clear", async move {
                    cx.background_executor()
                        .timer(HIGHLIGHT_PULSE_DURATION)
                        .await;
                    let _ = weak.update(cx, |view, cx| {
                        if let Some((_, stamped)) = view.highlight_anchor {
                            if stamped == token {
                                view.highlight_anchor = None;
                                cx.notify();
                            }
                        }
                    });
                })
                .await
            })
            .detach();
        } else {
            self.pending_scroll = None;
        }
        cx.notify();
    }

    /// Ensures the active sidebar nav item is scrolled cleanly into view (W9-M3).
    fn scroll_sidebar_to_active(&self, target: PanelId) {
        let mut y = 0.0f32;
        let mut item_y = None;
        for group in SidebarGroup::ALL {
            if group.label().is_some() {
                y += 34.0;
            }
            for panel in PanelId::ALL.into_iter().filter(|p| p.group() == group) {
                if panel == target {
                    item_y = Some(y);
                    break;
                }
                y += 28.0;
            }
            if item_y.is_some() {
                break;
            }
        }
        let Some(top) = item_y else {
            return;
        };
        let bottom = top + 28.0;
        let measured_h = f32::from(self.sidebar_scroll_handle.bounds().size.height);
        let viewport_h = if measured_h > 64.0 { measured_h } else { 620.0 };
        let current_y = -f32::from(self.sidebar_scroll_handle.offset().y);
        if top < current_y + 12.0 {
            let next = (top - 12.0).max(0.0);
            self.sidebar_scroll_handle
                .set_offset(point(px(0.0), px(-next)));
        } else if bottom > current_y + viewport_h - 24.0 {
            let next = (bottom - viewport_h + 28.0).max(0.0);
            self.sidebar_scroll_handle
                .set_offset(point(px(0.0), px(-next)));
        }
    }

    /// Resolves a deep-link string (normalizing `"history"` -> Dictation
    /// Transcripts) and jumps there.
    pub fn navigate_deep_link(
        &mut self,
        section: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if section == onboarding::WELCOME {
            onboarding::open(self, false, window, cx);
            return;
        }
        if let Some((panel, anchor)) = PanelId::resolve_deep_link(section) {
            self.onboarding = None;
            self.select_panel(panel, anchor, window, cx);
            if panel == PanelId::Extensions {
                panels::refresh_extensions(self, cx);
            }
            if let Some((prefix, rest)) = section.trim().split_once(':') {
                if panel == PanelId::Widgets {
                    self.panels.widget_page.open = Some(rest.to_string());
                }
                if prefix.eq_ignore_ascii_case("extensions") {
                    let slug = rest.split(':').next().unwrap_or("").trim();
                    if !slug.is_empty() {
                        self.panels.ext_expanded = Some(slug.to_string());
                        panels::load_extension_prefs(self, slug.to_string(), cx);
                    }
                }
            }
        }
    }

    /// Commits the currently selected search result, clears the search box,
    /// switches to its panel, and schedules scrolling to its `RowAnchor` (M6).
    pub fn commit_search_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let matches = self.search_matches();
        let Some(chosen) = matches
            .get(self.search_selected)
            .or_else(|| matches.first())
        else {
            return false;
        };
        let panel = chosen.panel;
        let anchor = chosen.anchor;
        self.clear_search(window, cx);
        self.select_panel(panel, anchor, window, cx);
        window.focus(&self.focus_handle, cx);
        self.pending_focus_anchor = anchor;
        if anchor.is_none() {
            self.kbd_focus = FocusZone::Panel(0);
        }
        true
    }

    /// Clears the Settings Search input and resets match selection.
    pub fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.search_selected = 0;
        self.search_input
            .update(cx, |field, cx| field.set_value("", window, cx));
        cx.notify();
    }

    /// Sets the narrow drawer open/closed state (used by visual preview capture).
    pub fn set_drawer_open_for_preview(&mut self, open: bool, cx: &mut Context<Self>) {
        self.drawer_open = open;
        cx.notify();
    }

    /// Sets the keyboard focus zone directly (used by reproducible visual preview capture).
    pub fn set_focus_zone_for_preview(&mut self, zone: FocusZone, cx: &mut Context<Self>) {
        self.kbd_focus = zone;
        cx.notify();
    }

    /// Sets the Settings Search query directly (used by visual preview capture).
    pub fn set_search_query_for_preview(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_query = query.to_string();
        self.search_selected = 0;
        let owned = query.to_string();
        self.search_input
            .update(cx, |field, cx| field.set_value(owned, window, cx));
        cx.notify();
    }

    /// Arms the two-click Reset button on first press, and triggers
    /// `brain.reset_panel` on second press within 4 seconds after cancelling any
    /// queued save and awaiting any in-flight save so stale writes never undo
    /// the reset (M3).
    pub fn press_reset(&mut self, cx: &mut Context<Self>) {
        if self.is_reset_armed() {
            let panel = self.active;
            self.reset_armed = None;
            let pre_reset = self.prefs.clone();
            let wait_save = self.cancel_pending_save_and_wait();
            let brain = self.brain.clone();
            let panel_id = panel.id().to_string();
            cx.spawn(async move |weak, cx| {
                polled("settings reset panel", async move {
                    if let Some(rx) = wait_save {
                        let _ = rx.recv().await;
                    }
                    let result = brain.reset_panel(panel_id).await;
                    let reloaded = brain.get_preferences().await;
                    let _ = weak.update(cx, |view, cx| {
                        match result {
                            Ok(()) => {
                                if let Ok(prefs) = reloaded {
                                    view.apply_preferences_and_restyle(prefs, cx);
                                }
                                let token = view.next_timer_gen();
                                view.reset_undo = Some((panel, pre_reset, token));
                                view.status_note =
                                    Some(format!("Reset {} to defaults", panel.label()).into());
                                cx.spawn(async move |weak_undo, cx| {
                                    polled("settings reset undo expire", async move {
                                        cx.background_executor().timer(RESET_UNDO_DURATION).await;
                                        let _ = weak_undo.update(cx, |view, cx| {
                                            if let Some((_, _, stamped)) = &view.reset_undo {
                                                if *stamped == token {
                                                    view.reset_undo = None;
                                                    cx.notify();
                                                }
                                            }
                                        });
                                    })
                                    .await
                                })
                                .detach();
                            }
                            Err(err) => {
                                view.status_note = Some(format!("Reset failed: {err}").into());
                            }
                        }
                        cx.notify();
                    });
                })
                .await
            })
            .detach();
            cx.notify();
        } else {
            let panel = self.active;
            let token = self.next_timer_gen();
            self.reset_armed = Some((panel, token));
            cx.spawn(async move |weak, cx| {
                polled("settings reset auto-disarm", async move {
                    cx.background_executor().timer(RESET_ARM_DURATION).await;
                    let _ = weak.update(cx, |view, cx| {
                        if let Some((armed_panel, stamped)) = view.reset_armed {
                            if armed_panel == panel && stamped == token {
                                view.reset_armed = None;
                                cx.notify();
                            }
                        }
                    });
                })
                .await
            })
            .detach();
            cx.notify();
        }
    }

    /// Restores the pre-reset preferences snapshot captured before `reset_panel`.
    pub fn undo_reset(&mut self, cx: &mut Context<Self>) {
        if let Some((_, saved, _)) = self.reset_undo.take() {
            self.update_prefs(|p| *p = saved.clone(), cx);
            self.status_note = Some("Restored previous settings".into());
            cx.notify();
        }
    }

    fn sidebar_panel_order() -> Vec<PanelId> {
        let mut order = Vec::with_capacity(PanelId::ALL.len());
        for group in SidebarGroup::ALL {
            for panel in PanelId::ALL.into_iter().filter(|p| p.group() == group) {
                order.push(panel);
            }
        }
        order
    }

    /// Runs before `window.remove_window()` (and from `on_window_should_close`):
    /// idempotently flushes any pending preference edits strictly AFTER any
    /// in-flight save settles, drops cached icon textures while the window is
    /// still alive, and fires `on_closed` exactly once across X / Ctrl+W /
    /// Alt+F4 / CloseSettings (C1, M2, M7, m5).
    pub fn will_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (in_flight_wait, final_save) = self.will_close_with_save(window, cx);
        if let Some(deferred) = final_save {
            cx.background_executor()
                .spawn(async move {
                    if let Some(rx) = in_flight_wait {
                        let _ = rx.recv().await;
                    }
                    let _ = deferred
                        .brain
                        .patch_preferences(deferred.base, deferred.next)
                        .await;
                })
                .detach();
        }
    }

    /// Same as [`Self::will_close`], returning the in-flight save waiter plus a
    /// deferred final-save payload (without dispatching `patch_preferences` yet)
    /// so `will_close` and `Command::Quit` always await Save #1 before sending
    /// the final patch (M2, m6).
    pub(crate) fn will_close_with_save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<async_channel::Receiver<()>>, Option<DeferredSave>) {
        if self.closed {
            return (None, None);
        }
        self.closed = true;
        for picture in self.panels.widget_page.left() {
            crate::ui::launcher::let_go_picture(picture, window, cx);
        }
        self.recording_key = None;
        self.stop_hook_capture();
        if self.prefs_loaded {
            self.stage_websearch_custom_url(cx);
            self.stage_weather_place(cx);
            self.stage_screenshot_upload(cx);
            self.stage_ai_fields(cx);
            self.stage_dictation_fields(cx);
            self.stage_tts_fields(cx);
            self.stage_extensions_token(cx);
            self.stage_scripts_timeout(cx);
        }
        // Prevent any in-flight `schedule_save` loop from starting another
        // iteration after its current await finishes (M2).
        self.save_epoch = self.save_epoch.wrapping_add(1);
        let in_flight_wait = if self.save_in_flight {
            let (tx, rx) = async_channel::bounded(1);
            self.save_waiters
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(tx);
            Some(rx)
        } else {
            None
        };
        let final_save = if self.prefs_loaded && (self.dirty_prefs || self.pending_save) {
            self.dirty_prefs = false;
            self.pending_save = false;
            Some(DeferredSave {
                brain: self.brain.clone(),
                base: self.last_saved_prefs.clone(),
                next: self.prefs.clone(),
            })
        } else {
            None
        };
        for image in self.icons.forget_but(&HashSet::new()) {
            cx.drop_image(image, Some(window));
        }
        if let Some(cb) = self.on_closed.take() {
            cb();
        }
        (in_flight_wait, final_save)
    }

    /// Processes one captured key input while a `KeyRecorder` is armed (shared by both
    /// GPUI's `intercept_keystrokes` and the Windows `WH_KEYBOARD_LL` capture channel).
    fn handle_recorded_input(&mut self, input: &KeyInput, cx: &mut Context<Self>) -> bool {
        let Some(mut active) = self.recording_key.take() else {
            return false;
        };
        let key_lower = input.key.to_ascii_lowercase();
        let outcome = capture_windows_chord(input);
        match outcome {
            RecorderOutcome::Pending => {
                if active.key.as_ref() == panels::general::KEY_SUMMON
                    && matches!(key_lower.as_str(), "meta" | "super" | "platform" | "win")
                    && !input.ctrl
                    && !input.alt
                    && !input.shift
                {
                    let hint: SharedString =
                        "Use the Windows key toggle above to open FlashRail with the Windows key."
                            .into();
                    self.status_note = Some(hint.clone());
                    self.recorder_note = Some((active.key.clone(), hint));
                }
                self.recording_key = Some(active);
            }
            RecorderOutcome::Cancel => {
                self.stop_hook_capture();
                self.recorder_note = None;
                self.last_recorded = Some(RecorderOutcome::Cancel);
                self.status_note = Some("Shortcut recording cancelled".into());
            }
            RecorderOutcome::Recorded(ref chord) => {
                if let Err(why) = validate_recorded_chord(active.key.as_ref(), chord) {
                    let msg: SharedString = why.into();
                    self.status_note = Some(msg.clone());
                    self.recorder_note = Some((active.key.clone(), msg));
                    self.recording_key = Some(active);
                } else {
                    self.stop_hook_capture();
                    self.recorder_note = None;
                    let recorded_chord = chord.clone();
                    let target_key = active.key.clone();
                    active.last_outcome = Some(outcome.clone());
                    self.last_recorded = Some(outcome.clone());
                    self.status_note =
                        self.apply_recorded_key(active.key.as_ref(), &outcome, cx);
                    self.spawn_clash_check(target_key, recorded_chord, cx);
                }
            }
            RecorderOutcome::Reset | RecorderOutcome::Clear => {
                self.stop_hook_capture();
                self.clash_check_gen = self.clash_check_gen.wrapping_add(1);
                self.recorder_note = None;
                active.last_outcome = Some(outcome.clone());
                self.last_recorded = Some(outcome.clone());
                self.status_note = self.apply_recorded_key(active.key.as_ref(), &outcome, cx);
            }
        }
        cx.notify();
        true
    }

    /// 5-tier deterministic Settings keyboard dispatch (M3, m4):
    /// 1. Active `KeyRecorder` (consumes ALL chords, Esc cancels, Backspace resets, Delete clears).
    /// 2. Open `Select` popover (Up/Down/Enter/Space/Esc).
    /// 3. Open narrow `< 740 px` drawer (Esc closes).
    /// 4. Focused `Input` (Search handles Up/Down/Enter/Esc; other inputs receive typing keys).
    /// 5. Window shortcuts (`Ctrl+F`, bare `/`, `Ctrl+B`, `Ctrl+W`, `Esc` disarms Reset).
    pub fn handle_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let input = (self.key_reader)(event);
        let key_lower = input.key.to_ascii_lowercase();

        // Tier 1: Active KeyRecorder consumes keystrokes (except reserved OS switch/close keys).
        if self.recording_key.is_some() {
            if (key_lower == "tab" && (input.alt || input.meta))
                || (key_lower == "f4" && input.alt && !input.ctrl && !input.meta)
            {
                return false;
            }
            return self.handle_recorded_input(&input, cx);
        }

        // Tier 2: Open Select popover consumes Up/Down/Enter/Space/Esc and
        // blocks unrelated Tier-5 shortcuts while open (M2), except Ctrl+W
        // closes the dropdown and falls through to closing Settings (m2).
        if let Some(open) = self.open_select.as_mut() {
            if input.ctrl && !input.alt && !input.shift && !input.meta && key_lower == "w" {
                self.open_select = None;
                // Fall through to Tier-5 Ctrl+W window close.
            } else {
                match key_lower.as_str() {
                    "escape" | "esc" => {
                        self.open_select = None;
                        cx.notify();
                        return true;
                    }
                    "up" | "arrowup" => {
                        if !open.options.is_empty() {
                            open.highlighted = open.highlighted.saturating_sub(1);
                            cx.notify();
                        }
                        return true;
                    }
                    "down" | "arrowdown" => {
                        if !open.options.is_empty() {
                            open.highlighted = (open.highlighted + 1).min(open.options.len() - 1);
                            cx.notify();
                        }
                        return true;
                    }
                    "enter" | "return" | "space" | " " => {
                        let chosen = open
                            .options
                            .get(open.highlighted)
                            .map(|opt| opt.value.clone())
                            .unwrap_or_else(|| open.selected.clone());
                        self.commit_select(chosen, cx);
                        return true;
                    }
                    _ => {
                        return true;
                    }
                }
            }
        }

        if self.onboarding.is_some() {
            return onboarding::key(self, &input, window, cx);
        }

        // Tier 3: Open narrow drawer closes on Esc.
        if self.drawer_open && matches!(key_lower.as_str(), "escape" | "esc") {
            self.drawer_open = false;
            cx.notify();
            return true;
        }

        if self.panels.ext_pref_editing.is_some() && matches!(key_lower.as_str(), "escape" | "esc") {
            self.panels.ext_pref_editing = None;
            self.panels.ext_pref_revealed = false;
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return true;
        }

        // Tier 4: Focused Input (Search input handles Up/Down/Enter/Esc).
        let search_focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if search_focused {
            match key_lower.as_str() {
                "down" | "arrowdown" if !self.search_query.trim().is_empty() => {
                    let count = self.search_matches().len();
                    if count > 0 {
                        self.search_selected = (self.search_selected + 1).min(count - 1);
                        cx.notify();
                    }
                    return true;
                }
                "up" | "arrowup" if !self.search_query.trim().is_empty() => {
                    if self.search_selected > 0 {
                        self.search_selected -= 1;
                        cx.notify();
                    }
                    return true;
                }
                "enter" | "return" if !self.search_query.trim().is_empty() => {
                    return self.commit_search_selection(window, cx);
                }
                "escape" | "esc" => {
                    if !self.search_query.is_empty() {
                        self.clear_search(window, cx);
                    } else {
                        window.focus(&self.focus_handle, cx);
                        cx.notify();
                    }
                    return true;
                }
                "tab" if !input.ctrl && !input.alt && !input.meta => {
                    window.focus(&self.focus_handle, cx);
                    let order = Self::sidebar_panel_order();
                    let active_idx = order.iter().position(|&p| p == self.active).unwrap_or(0);
                    let count = self.kbd_controls.borrow().len();
                    self.kbd_focus = if input.shift {
                        if count > 0 {
                            FocusZone::Panel(count - 1)
                        } else {
                            FocusZone::Sidebar(active_idx)
                        }
                    } else {
                        FocusZone::Sidebar(active_idx)
                    };
                    cx.notify();
                    return true;
                }
                _ => {}
            }
        }

        // Tier 5: Window-level shortcuts.
        if input.ctrl && !input.alt && !input.shift && !input.meta {
            match key_lower.as_str() {
                "f" => {
                    self.focus_search(window, cx);
                    return true;
                }
                "b" => {
                    self.drawer_open = !self.drawer_open;
                    if self.drawer_open {
                        self.open_select = None;
                    }
                    cx.notify();
                    return true;
                }
                "w" => {
                    self.will_close(window, cx);
                    window.remove_window();
                    return true;
                }
                _ => {}
            }
        }

        // Bare `/` focuses Search only when no other focusable Input/control holds focus (M1).
        let any_input_focused =
            search_focused || window.focused(cx).is_some_and(|h| h != self.focus_handle);
        if !any_input_focused && !input.ctrl && !input.alt && !input.meta && key_lower == "/" {
            self.focus_search(window, cx);
            return true;
        }

        // Bare Esc disarms an armed Reset or destructive panel confirm button.
        if matches!(key_lower.as_str(), "escape" | "esc")
            && (self.reset_armed.is_some() || self.armed_action.is_some())
        {
            self.reset_armed = None;
            self.armed_action = None;
            cx.notify();
            return true;
        }

        if matches!(key_lower.as_str(), "escape" | "esc")
            && self.active == PanelId::Widgets
            && self.panels.widget_page.open.take().is_some()
        {
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return true;
        }

        // Full panel-ordered keyboard navigation (R1 M1): Tab/Shift+Tab across
        // Sidebar <-> Panel controls, Up/Down in sidebar, Space/Enter to activate,
        // Left/Right on segmented controls and sliders.
        if !any_input_focused && !input.ctrl && !input.alt && !input.meta {
            let order = Self::sidebar_panel_order();
            let active_idx = order.iter().position(|&p| p == self.active).unwrap_or(0);
            let control_count = self.kbd_controls.borrow().len();

            match key_lower.as_str() {
                "tab" => {
                    if input.shift {
                        self.kbd_focus = match self.kbd_focus {
                            FocusZone::None => {
                                if control_count > 0 {
                                    FocusZone::Panel(control_count - 1)
                                } else {
                                    FocusZone::Sidebar(active_idx)
                                }
                            }
                            FocusZone::Panel(0) => FocusZone::Sidebar(active_idx),
                            FocusZone::Panel(i) => FocusZone::Panel(i - 1),
                            FocusZone::Sidebar(_) => {
                                self.focus_search(window, cx);
                                FocusZone::None
                            }
                        };
                    } else {
                        self.kbd_focus = match self.kbd_focus {
                            FocusZone::None => FocusZone::Sidebar(active_idx),
                            FocusZone::Sidebar(_) => {
                                if control_count > 0 {
                                    FocusZone::Panel(0)
                                } else {
                                    self.focus_search(window, cx);
                                    FocusZone::None
                                }
                            }
                            FocusZone::Panel(i) if i + 1 < control_count => FocusZone::Panel(i + 1),
                            FocusZone::Panel(_) => {
                                self.focus_search(window, cx);
                                FocusZone::None
                            }
                        };
                    }
                    if let FocusZone::Panel(i) = self.kbd_focus {
                        if let Some(anchor) =
                            self.kbd_controls.borrow().get(i).and_then(|c| c.anchor)
                        {
                            if let Some(&y) = self.row_offsets.borrow().get(&anchor) {
                                let current_scroll = -f32::from(self.scroll_handle.offset().y);
                                let measured_h = f32::from(self.scroll_handle.bounds().size.height);
                                let viewport_h = if measured_h > 80.0 { measured_h } else { 640.0 };
                                let vis_top = current_scroll + 24.0;
                                let vis_bot = current_scroll + viewport_h - 64.0;
                                if y < vis_top || y > vis_bot {
                                    let target = (y - 48.0).max(0.0);
                                    self.scroll_handle.set_offset(point(px(0.0), px(-target)));
                                }
                            }
                        }
                    }
                    cx.notify();
                    return true;
                }
                "up" | "arrowup" => {
                    if let FocusZone::Sidebar(i) = self.kbd_focus {
                        if !order.is_empty() {
                            let next = (i + order.len() - 1) % order.len();
                            self.kbd_focus = FocusZone::Sidebar(next);
                            self.select_panel(order[next], None, window, cx);
                        }
                        return true;
                    }
                }
                "down" | "arrowdown" => {
                    if let FocusZone::Sidebar(i) = self.kbd_focus {
                        if !order.is_empty() {
                            let next = (i + 1) % order.len();
                            self.kbd_focus = FocusZone::Sidebar(next);
                            self.select_panel(order[next], None, window, cx);
                        }
                        return true;
                    }
                }
                "right" | "arrowright" => match self.kbd_focus {
                    FocusZone::Sidebar(_) if control_count > 0 => {
                        self.kbd_focus = FocusZone::Panel(0);
                        cx.notify();
                        return true;
                    }
                    FocusZone::Panel(i) => {
                        let step = self
                            .kbd_controls
                            .borrow()
                            .get(i)
                            .and_then(|c| c.step.clone());
                        if let Some(cb) = step {
                            window.defer(cx, move |window, cx| {
                                guard("settings kbd step right", || cb(1, window, cx))
                            });
                            return true;
                        }
                    }
                    _ => {}
                },
                "left" | "arrowleft" => {
                    if let FocusZone::Panel(i) = self.kbd_focus {
                        let step = self
                            .kbd_controls
                            .borrow()
                            .get(i)
                            .and_then(|c| c.step.clone());
                        if let Some(cb) = step {
                            window.defer(cx, move |window, cx| {
                                guard("settings kbd step left", || cb(-1, window, cx))
                            });
                            return true;
                        }
                    }
                }
                "space" | " " | "enter" | "return" => match self.kbd_focus {
                    FocusZone::Sidebar(_) if control_count > 0 => {
                        self.kbd_focus = FocusZone::Panel(0);
                        cx.notify();
                        return true;
                    }
                    FocusZone::Panel(i) => {
                        let activate = self
                            .kbd_controls
                            .borrow()
                            .get(i)
                            .and_then(|c| c.activate.clone());
                        if let Some(cb) = activate {
                            window.defer(cx, move |window, cx| {
                                guard("settings kbd activate", || cb(window, cx))
                            });
                            return true;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        false
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_select = None;
        if f32::from(window.viewport_size().width) < BREAKPOINT_NARROW {
            self.drawer_open = true;
        }
        self.search_input
            .update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }

    fn apply_pending_scroll(&mut self, cx: &mut Context<Self>) {
        self.pending_scroll_scheduled = false;
        let Some((anchor, retries)) = self.pending_scroll else {
            return;
        };
        let target_y = self.row_offsets.borrow().get(&anchor).copied();
        if let Some(y) = target_y {
            self.pending_scroll = None;
            let clamped = (y - 16.0).max(0.0);
            self.scroll_handle.set_offset(point(px(0.0), px(-clamped)));
            cx.notify();
        } else if retries > 0 {
            self.pending_scroll = Some((anchor, retries - 1));
            cx.notify();
        } else {
            self.pending_scroll = None;
        }
    }

    fn load_initial(&mut self, cx: &mut Context<Self>) {
        let brain = self.brain.clone();
        cx.spawn(async move |weak, cx| {
            polled("settings initial load", async move {
                brain.forget_unreadable().await;
                // Fetch and apply preferences FIRST before slower metadata calls so
                // controls unlock immediately with real user values (C1).
                let prefs = brain.get_preferences().await;
                let _ = weak.update(cx, |view, cx| {
                    match prefs {
                        Ok(prefs) => {
                            if !view.save_in_flight && !view.pending_save {
                                view.prefs = prefs.clone();
                                view.last_saved_prefs = prefs;
                                view.panels.custom_url_needs_sync = true;
                                view.sync_look_from_prefs();
                            }
                            view.prefs_loaded = true;
                            view.save_error = None;
                        }
                        Err(err) => {
                            view.save_error =
                                Some(format!("Could not load settings: {err}").into());
                        }
                    }
                    cx.notify();
                });

                let resettable = brain.resettable_panels().await;
                let troubles = brain.status_troubles().await;
                let conflicts = brain.hotkey_conflicts().await;
                let update = brain.update_state().await;

                let _ = weak.update(cx, |view, cx| {
                    view.resettable = resettable.into_iter().collect();
                    view.troubles = troubles;
                    view.conflicts = conflicts;
                    view.update_available_dot = matches!(
                        update.progress,
                        UpdateProgress::Available { .. } | UpdateProgress::Ready { .. }
                    );
                    view.panels.update_state = update;
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Spectral Monochrome 15% restrained top-bevel light spill (`y = 0..88 px`)
    /// with masked grain, plus Frost Light daylight bevel & spill (`y = 0..56 px`).
    /// Painted as a non-interactive overlay above `sidebar_bg`/`canvas_bg` fills
    /// so opaque surfaces never bury the top-edge beam (R1).
    fn render_top_spill(&mut self, width: f32, scale: f32) -> Option<Div> {
        if self.look.effects != Effects::Full {
            return None;
        }
        if self.look.theme == Theme::FrostLight {
            let white: Hsla = gpui_kit::rgb(0xFFFFFF).into();
            let cyan: Hsla = gpui_kit::rgb(0x5EA8C8).into();
            let amber: Hsla = gpui_kit::rgb(0xD49B6A).into();
            let head_w = (width * 0.56).max(220.0);
            let head_left = ((width - head_w) * 0.5).max(0.0);
            let fringe_w = (width * 0.22).max(90.0);
            return Some(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(56.0))
                    .overflow_hidden()
                    // 56 px soft white daylight spill (0.30 -> 0.0)
                    .child(div().absolute().top_0().left_0().w_full().h(px(56.0)).bg(
                        linear_gradient(
                            180.0,
                            linear_color_stop(white.opacity(0.30), 0.0),
                            linear_color_stop(white.opacity(0.0), 1.0),
                        ),
                    ))
                    // 1 px top specular white bevel (0.95) tapering smoothly at both edges
                    .child(
                        div()
                            .absolute()
                            .top(px(1.0 / scale))
                            .left(px(head_left))
                            .w(px(head_w))
                            .h(px(1.0 / scale))
                            .flex()
                            .child(div().flex_1().h_full().bg(linear_gradient(
                                90.0,
                                linear_color_stop(white.opacity(0.0), 0.0),
                                linear_color_stop(white.opacity(0.95), 1.0),
                            )))
                            .child(div().flex_1().h_full().bg(linear_gradient(
                                90.0,
                                linear_color_stop(white.opacity(0.95), 0.0),
                                linear_color_stop(white.opacity(0.0), 1.0),
                            ))),
                    )
                    // Left/right prism fringes at 0.30 alpha directly beneath the y = 1 specular run (R2)
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0 / scale))
                            .left(px(head_left))
                            .w(px(fringe_w))
                            .h(px(1.0 / scale))
                            .bg(linear_gradient(
                                90.0,
                                linear_color_stop(cyan.opacity(0.0), 0.0),
                                linear_color_stop(cyan.opacity(0.30), 1.0),
                            )),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0 / scale))
                            .left(px(head_left + head_w - fringe_w))
                            .w(px(fringe_w))
                            .h(px(1.0 / scale))
                            .bg(linear_gradient(
                                90.0,
                                linear_color_stop(amber.opacity(0.30), 0.0),
                                linear_color_stop(amber.opacity(0.0), 1.0),
                            )),
                    ),
            );
        }
        if self.look.theme != Theme::Spectral {
            return None;
        }
        Some(spectral_light(
            &mut self.grain,
            &settings_material(),
            width,
            TOP_SPILL_HEIGHT,
            scale,
        ))
    }

    pub(crate) fn is_hovered(&self, key: &str) -> bool {
        self.pointer_here.as_deref() == Some(key)
    }

    pub(crate) fn set_hovered(&mut self, key: SharedString, over: bool, cx: &mut Context<Self>) {
        if over {
            if self.pointer_here.as_ref() != Some(&key) {
                self.pointer_here = Some(key);
                cx.notify();
            }
        } else if self.pointer_here.as_ref() == Some(&key) {
            self.pointer_here = None;
            cx.notify();
        }
    }

    /// Custom Windows 11 36 px frameless titlebar with `WindowControlArea::Drag`
    /// and standard 46x36 px Min / Max / Close caption buttons (M7).
    fn render_titlebar(&self, narrow: bool, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = self.tokens;
        let welcoming = self.onboarding.is_some();
        let maximized = window.is_maximized();
        let hovered = self.pointer_here.clone();

        let caption_btn = |cx: &mut Context<Self>,
                           id: &'static str,
                           area: WindowControlArea,
                           glyph: &'static str,
                           hover_bg: Hsla,
                           hover_ink: Hsla,
                           on_press: CaptionPress| {
            let over = hovered.as_deref() == Some(id);
            let hover_key = SharedString::from(id);
            div()
                .id(id)
                .window_control_area(area)
                .w(px(CAPTION_BUTTON_WIDTH))
                .h(px(TITLEBAR_HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .bg(if over {
                    hover_bg
                } else {
                    gpui_kit::transparent_black()
                })
                .text_color(if over { hover_ink } else { t.text_secondary })
                .cursor_pointer()
                .on_hover(cx.listener(move |view, is_over: &bool, _, cx| {
                    guard("settings caption hover", || {
                        view.set_hovered(hover_key.clone(), *is_over, cx)
                    })
                }))
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    guard("settings caption button", || on_press(view, window, cx))
                }))
                .child(glyph)
        };

        let min_btn = caption_btn(
            cx,
            "settings-cap-min",
            WindowControlArea::Min,
            "\u{2212}",
            t.control_hover,
            t.text_primary,
            Box::new(|_, window, _| window.minimize_window()),
        );
        let max_btn = caption_btn(
            cx,
            "settings-cap-max",
            WindowControlArea::Max,
            if maximized { "\u{2750}" } else { "\u{25A1}" },
            t.control_hover,
            t.text_primary,
            Box::new(|_, window, _| window.zoom_window()),
        );
        let close_btn = caption_btn(
            cx,
            "settings-cap-close",
            WindowControlArea::Close,
            "\u{2715}",
            t.close_hover,
            gpui_kit::rgb(0xFFFFFF).into(),
            Box::new(|view, window, cx| {
                view.will_close(window, cx);
                window.remove_window();
            }),
        );
        let drawer_hovered = self.is_hovered("settings-drawer-toggle");

        let soften_beam = self.look.effects == Effects::Full
            && matches!(self.look.theme, Theme::Spectral | Theme::FrostLight);

        div()
            .relative()
            .w_full()
            .h(px(TITLEBAR_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .pl(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when(narrow && !welcoming, |this| {
                        this.child(
                            div()
                                .id("settings-drawer-toggle")
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(CONTROL_RADIUS))
                                .bg(if self.drawer_open {
                                    t.control_pressed
                                } else if drawer_hovered {
                                    t.control_hover
                                } else {
                                    t.control_bg
                                })
                                .border_1()
                                .border_color(t.control_border)
                                .shadow(vec![top_bevel_shadow(t.top_bevel)])
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .on_hover(cx.listener(|view, is_over: &bool, _, cx| {
                                    guard("settings drawer hover", || {
                                        view.set_hovered(
                                            SharedString::from("settings-drawer-toggle"),
                                            *is_over,
                                            cx,
                                        )
                                    })
                                }))
                                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("settings drawer button", || {
                                        view.drawer_open = !view.drawer_open;
                                        if view.drawer_open {
                                            view.open_select = None;
                                        }
                                        cx.notify();
                                    })
                                }))
                                .child(sidebar_glyph(t.text_secondary))
                                .child(self.active.label()),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .window_control_area(WindowControlArea::Drag)
                            .when(!welcoming, |this| {
                                this.child(
                                    div()
                                        .size(px(13.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(crate::ui::launcher::mark_vector(t.text_muted, 13.0)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text_secondary)
                                        .child(SETTINGS_WINDOW_TITLE),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(min_btn)
                    .child(max_btn)
                    .child(close_btn),
            )
            // Soften center of titlebar hairline so it never slices the top light beam (R1).
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .when(welcoming, |line| line.invisible())
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .when(soften_beam, |d| {
                                d.bg(linear_gradient(
                                    90.0,
                                    linear_color_stop(t.sidebar_border, 0.0),
                                    linear_color_stop(t.sidebar_border.opacity(0.32), 1.0),
                                ))
                            })
                            .when(!soften_beam, |d| d.bg(t.sidebar_border)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .when(soften_beam, |d| {
                                d.bg(linear_gradient(
                                    90.0,
                                    linear_color_stop(t.sidebar_border.opacity(0.32), 0.0),
                                    linear_color_stop(t.sidebar_border, 1.0),
                                ))
                            })
                            .when(!soften_beam, |d| d.bg(t.sidebar_border)),
                    ),
            )
    }

    fn panel_status_dot(&self, panel: PanelId) -> bool {
        match panel {
            PanelId::About => self.update_available_dot,
            PanelId::Dictation => self.whisper_update_dot,
            PanelId::Extensions => self.extension_update_dot,
            _ => false,
        }
    }

    /// Sidebar navigation rail (shared by desktop sidebar and `< 740 px` drawer).
    /// When `opaque_drawer` is true, paints 100% opaque `t.drawer_bg` so underlying
    /// panel text never ghosts through the narrow slide-over drawer (W9-C2).
    fn render_sidebar_contents(
        &mut self,
        width: f32,
        opaque_drawer: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.tokens;
        let rail_bg = if opaque_drawer {
            t.drawer_bg
        } else {
            t.sidebar_bg
        };
        let fade_bg = t.drawer_bg;
        let query_trimmed = self.search_query.trim().to_string();
        let searching = !query_trimmed.is_empty();
        let matches = if searching {
            self.search_matches()
        } else {
            Vec::new()
        };

        let search_box = div()
            .w_full()
            .px(px(10.0))
            .pt(px(10.0))
            .pb(px(6.0))
            .flex_none()
            .child(
                div()
                    .w_full()
                    .h(px(CONTROL_HEIGHT))
                    .px(px(8.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(t.control_border)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.5))
                    .text_color(t.text_primary)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search_input)),
                    )
                    .when(searching, |this| {
                        let clear_over = self.is_hovered("settings-search-clear");
                        this.child(
                            div()
                                .id("settings-search-clear")
                                .flex_none()
                                .px(px(4.0))
                                .rounded(px(3.0))
                                .text_size(px(11.0))
                                .text_color(if clear_over {
                                    t.text_primary
                                } else {
                                    t.text_muted
                                })
                                .cursor_pointer()
                                .on_hover(cx.listener(|view, is_over: &bool, _, cx| {
                                    guard("settings search clear hover", || {
                                        view.set_hovered(
                                            SharedString::from("settings-search-clear"),
                                            *is_over,
                                            cx,
                                        )
                                    })
                                }))
                                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                    guard("settings search clear", || view.clear_search(window, cx))
                                }))
                                .child("\u{2715}"),
                        )
                    }),
            );

        let mut list = div()
            .id("settings-sidebar-scroll")
            .absolute()
            .inset_0()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll_handle)
            .px(px(10.0))
            .pb(px(36.0))
            .flex()
            .flex_col();

        if searching {
            let count_label = if matches.len() == 1 {
                "1 result".to_string()
            } else {
                format!("{} results", matches.len())
            };
            list = list.child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_muted)
                    .child(count_label),
            );
            if matches.is_empty() {
                let clear_entity = cx.entity().downgrade();
                list = list.child(empty_state(
                    format!("No settings match \"{}\"", query_trimmed),
                    "Try a setting title, panel name, or keyword.",
                    Some((
                        "settings-empty-clear",
                        "Clear search".into(),
                        Box::new(move |window, cx| {
                            if let Some(view) = clear_entity.upgrade() {
                                view.update(cx, |view, cx| view.clear_search(window, cx));
                            }
                        }),
                    )),
                    &t,
                ));
            } else {
                for (idx, m) in matches.iter().enumerate() {
                    let selected = idx == self.search_selected;
                    let target_panel = m.panel;
                    let target_anchor = m.anchor;
                    let hit_key = SharedString::from(format!("settings-search-hit-{idx}"));
                    let hit_over = self.is_hovered(hit_key.as_ref());
                    list = list.child(
                        div()
                            .id(("settings-search-hit", idx))
                            .w_full()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(CONTROL_RADIUS))
                            .bg(if selected {
                                t.nav_active
                            } else if hit_over {
                                t.nav_hover
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .on_hover(cx.listener(move |view, is_over: &bool, _, cx| {
                                guard("settings search hit hover", || {
                                    view.set_hovered(hit_key.clone(), *is_over, cx)
                                })
                            }))
                            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                guard("settings search hit click", || {
                                    view.clear_search(window, cx);
                                    view.select_panel(target_panel, target_anchor, window, cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .truncate()
                                    .child(m.title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.text_muted)
                                    .child(m.panel_name),
                            ),
                    );
                }
            }
        } else {
            let mut sidebar_idx = 0usize;
            for group in SidebarGroup::ALL {
                if let Some(heading) = group.label() {
                    list = list.child(
                        div()
                            .pt(px(14.0))
                            .pb(px(4.0))
                            .px(px(9.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_muted)
                            .child(heading),
                    );
                }

                for panel in PanelId::ALL.into_iter().filter(|p| p.group() == group) {
                    let is_active = panel == self.active;
                    let is_kbd_focused = self.kbd_focus == FocusZone::Sidebar(sidebar_idx);
                    sidebar_idx += 1;
                    let dot = self.panel_status_dot(panel);
                    let ink = if is_active {
                        t.text_primary
                    } else {
                        t.text_secondary
                    };
                    let mark = self.icons.tables.mark(panel.mark_name());
                    let glyph = (!mark.path.is_empty()).then(|| {
                        let image = self.icons.line(mark.path, 15, icon_rgba(ink), !t.light);
                        img(image).w(px(15.0)).h(px(15.0)).flex_none()
                    });

                    let nav_key = SharedString::from(format!("settings-nav-{}", panel.id()));
                    let nav_over = self.is_hovered(nav_key.as_ref());
                    list = list.child(
                        div()
                            .id(nav_key.clone())
                            .flex_none()
                            .w_full()
                            .h(px(28.0))
                            .px(px(9.0))
                            .rounded(px(CONTROL_RADIUS))
                            .bg(if is_active {
                                t.nav_active
                            } else if nav_over {
                                t.nav_hover
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .border_1()
                            .border_color(if is_active && t.light {
                                t.control_border
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .when(is_kbd_focused, |this| this.shadow(focus_ring_shadows(&t)))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(7.0))
                            .on_hover(cx.listener(move |view, is_over: &bool, _, cx| {
                                guard("settings sidebar hover", || {
                                    view.set_hovered(nav_key.clone(), *is_over, cx)
                                })
                            }))
                            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                guard("settings sidebar click", || {
                                    view.kbd_focus = FocusZone::None;
                                    view.select_panel(panel, None, window, cx)
                                })
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .children(glyph)
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(ink)
                                            .child(panel.label()),
                                    ),
                            )
                            .when(dot, |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .w(px(7.0))
                                        .h(px(7.0))
                                        .rounded(px(4.0))
                                        .bg(t.info_dot),
                                )
                            }),
                    );
                }
            }
        }

        div()
            .w(px(width))
            .h_full()
            .flex_none()
            .bg(rail_bg)
            .border_r_1()
            .border_color(if opaque_drawer {
                t.popover_border
            } else {
                t.sidebar_border
            })
            .flex()
            .flex_col()
            .child(search_box)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(list)
                    .child(
                        // Deepened 32 px bottom fade cue indicating scrollable panels below (R1).
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(32.0))
                            .bg(linear_gradient(
                                180.0,
                                linear_color_stop(fade_bg.opacity(0.0), 0.0),
                                linear_color_stop(fade_bg.opacity(0.95), 1.0),
                            )),
                    ),
            )
    }

    /// Panel header: free-floating 19 px inline glyph before title, blurb aligned
    /// flush left with section titles/cards below, inline post-reset Undo action,
    /// and panel-named two-click Reset button (R1).
    fn render_panel_header(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.tokens;
        let panel = self.active;
        let mark = self.icons.tables.mark(panel.mark_name());
        let header_glyph = (!mark.path.is_empty()).then(|| {
            let image = self
                .icons
                .line(mark.path, 19, icon_rgba(t.text_secondary), !t.light);
            img(image).w(px(19.0)).h(px(19.0)).flex_none()
        });

        let show_reset = self.resettable.contains(panel.id());
        let armed = self.is_reset_armed();
        let show_undo = self.has_reset_undo();
        let reset_entity = cx.entity().downgrade();
        let undo_entity = cx.entity().downgrade();

        div()
            .w_full()
            .pb(px(14.0))
            .flex()
            .items_start()
            .justify_between()
            .gap(px(14.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .children(header_glyph)
                            .child(
                                div()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .truncate()
                                    .child(panel.label()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.text_muted)
                            .child(panel.blurb()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .pt(px(2.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when_some(self.status_note.clone(), |this, note| {
                        this.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.text_secondary)
                                .child(note),
                        )
                    })
                    .when(show_undo, |this| {
                        this.child(
                            div()
                                .id("settings-panel-reset-undo")
                                .h(px(CONTROL_HEIGHT_COMPACT))
                                .px(px(8.0))
                                .rounded(px(CONTROL_RADIUS))
                                .bg(t.control_bg)
                                .border_1()
                                .border_color(t.control_border_lit)
                                .shadow(vec![top_bevel_shadow(t.top_bevel)])
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .on_click(move |_: &ClickEvent, _, cx| {
                                    guard("settings reset undo click", || {
                                        if let Some(view) = undo_entity.upgrade() {
                                            view.update(cx, |view, cx| view.undo_reset(cx));
                                        }
                                    })
                                })
                                .child("Undo"),
                        )
                    })
                    .when(show_reset, |this| {
                        this.child(confirm_button(
                            "settings-panel-reset",
                            "Reset",
                            format!("Reset {}?", panel.label()),
                            armed,
                            &t,
                            move |_, cx| {
                                if let Some(view) = reset_entity.upgrade() {
                                    view.update(cx, |view, cx| view.press_reset(cx));
                                }
                            },
                        ))
                    }),
            )
    }

    /// Slide-over navigation drawer mounted via `deferred(...).with_priority(10)`
    /// with `.occlude()` and `.on_mouse_down_out(...)` below `740 px` (M1).
    fn render_narrow_drawer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;
        let rail = self.render_sidebar_contents(SIDEBAR_WIDTH_WIDE, true, cx);
        let close_entity = cx.entity().downgrade();

        deferred(
            div()
                .id("settings-narrow-drawer-layer")
                .absolute()
                .top(px(TITLEBAR_HEIGHT))
                .left_0()
                .right_0()
                .bottom_0()
                .bg(t.drawer_scrim)
                .occlude()
                .child(
                    div()
                        .id("settings-narrow-drawer-panel")
                        .h_full()
                        .w(px(SIDEBAR_WIDTH_WIDE))
                        .occlude()
                        .shadow(vec![BoxShadow {
                            color: t.popover_shadow,
                            offset: point(px(6.0), px(0.0)),
                            blur_radius: px(20.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .on_mouse_down_out(move |_: &MouseDownEvent, _, cx| {
                            guard("settings drawer outside dismiss", || {
                                if let Some(view) = close_entity.upgrade() {
                                    view.update(cx, |view, cx| {
                                        view.drawer_open = false;
                                        cx.notify();
                                    });
                                }
                            })
                        })
                        .child(rail),
                ),
        )
        .with_priority(10)
        .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("settings render", || {
            if self.onboarding.is_some() {
                return onboarding::render(self, window, cx);
            }
            let t = self.tokens;
            let viewport = window.viewport_size();
            let width = f32::from(viewport.width).max(320.0);
            let scale = window.scale_factor();
            let narrow = width < BREAKPOINT_NARROW;
            let sidebar_width = if width >= BREAKPOINT_MEDIUM {
                SIDEBAR_WIDTH_WIDE
            } else {
                SIDEBAR_WIDTH_MEDIUM
            };

            let top_spill = self.render_top_spill(width, scale);
            let titlebar = self.render_titlebar(narrow, window, cx);
            let sidebar = (!narrow).then(|| self.render_sidebar_contents(sidebar_width, false, cx));
            let header = self.render_panel_header(cx);

            let jump_entity = cx.entity().downgrade();
            let troubles =
                trouble_banner(&self.troubles, self.active, &t, move |panel, window, cx| {
                    if let Some(view) = jump_entity.upgrade() {
                        view.update(cx, |view, cx| view.select_panel(panel, None, window, cx));
                    }
                });

            if self.panels.custom_url_needs_sync {
                self.panels.custom_url_needs_sync = false;
                let weak = cx.entity().downgrade();
                window.defer(cx, move |window, cx| {
                    guard("settings sync panel inputs", || {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |view, cx| {
                                let prefs = view.prefs.clone();
                                view.panels.sync_from_prefs(&prefs, window, cx);
                            });
                        }
                    })
                });
            }

            let compact = width < BREAKPOINT_MEDIUM;
            let save_banner = self.save_error.clone().map(|err| {
                let dismiss_entity = cx.entity().downgrade();
                div()
                    .w_full()
                    .mb(px(12.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(div().flex_1().min_w_0().child(notice_banner(err, true, &t)))
                    .child(self.panel_button(
                        "settings-save-error-dismiss",
                        "Dismiss",
                        move |_, cx| {
                            if let Some(view) = dismiss_entity.upgrade() {
                                view.update(cx, |view, cx| {
                                    view.save_error = None;
                                    cx.notify();
                                });
                            }
                        },
                    ))
            });
            let focused_panel_idx = match self.kbd_focus {
                FocusZone::Panel(i) => Some(i),
                _ => None,
            };
            let widest = if self.active == PanelId::Widgets {
                CONTENT_STAGE_WIDTH
            } else {
                CONTENT_MAX_WIDTH
            };
            let across = if narrow {
                width - 2.0 * CONTENT_PAD_NARROW
            } else {
                width - sidebar_width - 2.0 * CONTENT_PAD
            }
            .min(widest);
            let body = if self.prefs_loaded {
                let _kbd_scope =
                    ScopedKbdRegistry::enter(self.kbd_controls.clone(), focused_panel_idx);
                panels::render_panel(self, across, narrow, compact, cx)
            } else {
                self.kbd_controls.borrow_mut().clear();
                div()
                    .w_full()
                    .py(px(32.0))
                    .px(px(16.0))
                    .rounded(px(8.0))
                    .bg(t.section_bg)
                    .border_1()
                    .border_color(t.section_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(t.text_muted)
                    .child("Loading settings...")
            };
            if let Some(target_anchor) = self.pending_focus_anchor.take() {
                if let Some(idx) = self
                    .kbd_controls
                    .borrow()
                    .iter()
                    .position(|c| c.anchor == Some(target_anchor))
                {
                    self.kbd_focus = FocusZone::Panel(idx);
                    cx.notify();
                }
            }

            // Schedule row-anchor scroll AFTER this frame's prepaint records row Y offsets (C1).
            if self.pending_scroll.is_some() && !self.pending_scroll_scheduled {
                self.pending_scroll_scheduled = true;
                let weak = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    guard("settings scroll to anchor", || {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |view, cx| view.apply_pending_scroll(cx));
                        }
                    })
                });
            }

            let viewport_tracker_cell = self.scroll_viewport_y.clone();
            let viewport_tracker = canvas(
                move |bounds, _, _| {
                    *viewport_tracker_cell.borrow_mut() = f32::from(bounds.origin.y);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .w(px(1.0))
            .h(px(1.0));

            let content_scrolled = f32::from(self.scroll_handle.offset().y) < -2.0;
            let content_pane = div()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(t.canvas_bg)
                .relative()
                .child(viewport_tracker)
                .child(
                    div()
                        .id("settings-content-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll_handle)
                        .on_scroll(cx.listener(|view, _: &ScrollEvent, _, cx| {
                            guard("settings scroll dismiss select", || {
                                if view.open_select.is_some() {
                                    view.open_select = None;
                                    cx.notify();
                                }
                            })
                        }))
                        .px(px(if narrow { CONTENT_PAD_NARROW } else { CONTENT_PAD }))
                        .py(px(20.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(widest))
                                .flex_shrink_0()
                                .pb(px(36.0))
                                .flex()
                                .flex_col()
                                .child(header)
                                .children(save_banner)
                                .children(troubles)
                                .child(body),
                        ),
                )
                .when(content_scrolled, |this| {
                    this.child(div().absolute().top_0().left_0().right_0().h(px(18.0)).bg(
                        linear_gradient(
                            180.0,
                            linear_color_stop(t.canvas_bg.opacity(0.92), 0.0),
                            linear_color_stop(t.canvas_bg.opacity(0.0), 1.0),
                        ),
                    ))
                })
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(28.0))
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(t.canvas_bg.opacity(0.0), 0.0),
                            linear_color_stop(t.canvas_bg.opacity(0.94), 1.0),
                        )),
                );

            let popover_overlay = self.open_select.as_ref().map(|open| {
                let choose_entity = cx.entity().downgrade();
                let dismiss_entity = cx.entity().downgrade();
                select_popover(
                    open,
                    &t,
                    move |value, _, cx| {
                        if let Some(view) = choose_entity.upgrade() {
                            view.update(cx, |view, cx| view.commit_select(value, cx));
                        }
                    },
                    move |_, cx| {
                        if let Some(view) = dismiss_entity.upgrade() {
                            view.update(cx, |view, cx| {
                                view.open_select = None;
                                cx.notify();
                            });
                        }
                    },
                )
            });

            let drawer_overlay =
                (narrow && self.drawer_open).then(|| self.render_narrow_drawer(cx));

            div()
                .id("settings-root")
                .track_focus(&self.focus_handle)
                .relative()
                .size_full()
                .bg(t.window_bg)
                .font_family(self.typeface.family.clone())
                .text_color(t.text_primary)
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(titlebar)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .children(sidebar)
                        .child(content_pane),
                )
                // Painted above sidebar_bg/canvas_bg fills as a non-interactive light overlay (R1).
                .children(top_spill)
                .children(drawer_overlay)
                .children(popover_overlay)
        })
    }
}

fn settings_glow_element(glow: &Glow, white: Hsla) -> Div {
    div()
        .absolute()
        .left(px(glow.left))
        .top(px(glow.top))
        .w(px(glow.width))
        .h(px(glow.height))
        .shadow(vec![BoxShadow {
            color: white.opacity(glow.alpha),
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(glow.sigma),
            spread_radius: px(0.0),
            inset: false,
        }])
}

/// A material's light falling from the window's top edge over `tall` points: its spill, the grain
/// inside it (worked out once for a width and kept in `grain`) and its lit, split bevel.
pub(crate) fn spectral_light(
    grain: &mut Option<SettingsGrain>,
    m: &Material,
    width: f32,
    tall: f32,
    scale: f32,
) -> Div {
    let s = theme::spectral_of(*m);
    let top_glows = spill(m, width);
    let width_px = (width * scale).round().max(1.0) as u32;
    let max_rows = (tall * scale).round().max(1.0) as u32;
    let scale_bits = scale.to_bits();

    let needs_rebuild = grain
        .as_ref()
        .is_none_or(|g| g.width != width_px || g.scale_bits != scale_bits);
    if needs_rebuild {
        let specks = grain_specks(
            &top_glows,
            m.light.intensity,
            m,
            width_px,
            0..max_rows,
            scale,
        );
        *grain = Some(SettingsGrain {
            width: width_px,
            scale_bits,
            specks: Arc::from(specks),
        });
    }

    let grain_layer = grain.as_ref().map(|g| {
        let specks = g.specks.clone();
        let grain_side = m.grain_scale;
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let side = px(grain_side.max(1.0).round() / scale);
                for speck in specks.iter() {
                    let ink = if speck.light { 1.0 } else { 0.0 };
                    let at = point(px(speck.x as f32 / scale), px(speck.y as f32 / scale));
                    window.paint_quad(gpui_kit::fill(
                        Bounds::new(at, size(side, side)),
                        gpui_kit::hsla(0.0, 0.0, ink, speck.alpha * 0.90),
                    ));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(tall))
    });

    let white = s.light;
    let mut band = div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(tall))
        .overflow_hidden();

    for glow in &top_glows {
        band = band.child(settings_glow_element(glow, white));
    }
    if let Some(grain_el) = grain_layer {
        band = band.child(grain_el);
    }
    for run in bevel(m, width, 1.0)
        .iter()
        .chain(split_fringe(m, width, 1.0).iter())
    {
        band = band.child(settings_bevel_element(&s, run, scale));
    }
    band
}

fn settings_bevel_element(s: &crate::ui::launcher::Spectral, run: &Run, scale: f32) -> Div {
    let colour = run.colour.map_or(s.light, |at| s.fringe[at]);
    let thickness = s.material.bevel_thickness.max(1.0);
    let (inward, tall) = match run.row {
        0 => (1.0, thickness),
        row => (1.0 + thickness + (row - 1) as f32, 1.0),
    };
    div()
        .absolute()
        .left(px(run.left))
        .top(px(inward / scale))
        .w(px(run.width))
        .h(px(tall / scale))
        .bg(linear_gradient(
            90.0,
            linear_color_stop(colour.opacity(run.from), 0.0),
            linear_color_stop(colour.opacity(run.to), 1.0),
        ))
}
