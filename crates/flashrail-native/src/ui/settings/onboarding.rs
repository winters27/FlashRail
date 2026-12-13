//! The first-run welcome: five short steps drawn over the whole Settings window, so it stays put
//! while somebody looks elsewhere, saves each choice as it is made, and draws the real theme cards
//! and widgets. Finishing opens the launcher; what a step offers is a Settings page's own control.

use std::rc::Rc;
use std::time::{Duration, Instant};

use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::preferences::{Effects, Theme};
use flashrail_core::welcome::Welcome;
use gpui_kit::{
    div, img, linear_color_stop, linear_gradient, point, prelude::*, px, AnyElement, App, BoxShadow,
    ClickEvent, Context, Div, FontWeight, Hsla, ScrollHandle, SharedString, Stateful, Window,
};

use crate::ui::extension::icon::render_phosphor_mark;
use crate::ui::glaze::mixed;
use crate::ui::guard::{guard, polled};
use crate::ui::settings::controls::{
    chord_parts, focus_ring_shadows, notice_banner, register_kbd_control, top_bevel_shadow, tray,
    ScopedKbdRegistry,
};
use crate::ui::settings::panels::{self, widget_stage};
use crate::ui::settings::search::PanelId;
use crate::ui::settings::tokens::{
    icon_rgba, welcome_material, SettingsTokens, BREAKPOINT_MEDIUM, BREAKPOINT_NARROW,
    SECTION_RADIUS, TITLEBAR_HEIGHT,
};
use crate::ui::settings::{spectral_light, FocusZone, SettingsGrain, SettingsView};
use crate::ui::theme;

/// The Settings deep link that opens the welcome.
pub const WELCOME: &str = "welcome";
/// The window a first run opens on, in logical pixels.
pub const WELCOME_SIZE: (f64, f64) = (1040.0, 780.0);
/// The command the last step's store button opens the launcher on.
pub const STORE: &str = "flashrail:store";

/// How wide a step's content gets.
const COLUMN: f32 = 760.0;
/// The words of a step are set narrower than what they introduce.
const WORDS: f32 = 560.0;
const FOOT: f32 = 76.0;
/// How far down the light's broad fall reaches.
const LIGHT_HEIGHT: f32 = 520.0;
/// The light's strength on a step that is worked on, as a share of the first one's.
const WORKING_LIGHT: f32 = 0.5;

/// How far a part travels into its place: up as the welcome opens, across between two steps.
const RISE: f32 = 10.0;
const DRIFT: f32 = 16.0;

/// When each part arrives, in milliseconds from the start: as the welcome opens, and when one
/// step gives way to the next.
const OPENING: Timing = Timing {
    leaving: 0.0,
    light: (120.0, 800.0),
    head: (380.0, 940.0),
    body: (620.0, 1160.0),
    foot: (840.0, 1350.0),
};
const TURNING: Timing = Timing {
    leaving: 90.0,
    light: (0.0, 340.0),
    head: (90.0, 290.0),
    body: (130.0, 340.0),
    foot: (0.0, 260.0),
};

struct Timing {
    leaving: f32,
    light: (f32, f32),
    head: (f32, f32),
    body: (f32, f32),
    foot: (f32, f32),
}

impl Timing {
    fn over(&self) -> f32 {
        [self.light, self.head, self.body, self.foot]
            .into_iter()
            .map(|(_, to)| to)
            .fold(0.0, f32::max)
    }
}

/// How far a part due over `span` has come at `ms`, easing out: 0 before its turn, 1 once there.
fn arrived(ms: f32, span: (f32, f32)) -> f32 {
    let through = ((ms - span.0) / (span.1 - span.0)).clamp(0.0, 1.0);
    1.0 - (1.0 - through).powi(3)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Welcome,
    Shortcut,
    Look,
    Widgets,
    More,
}

impl Step {
    pub const ALL: [Step; 5] = [
        Step::Welcome,
        Step::Shortcut,
        Step::Look,
        Step::Widgets,
        Step::More,
    ];

    fn at(self) -> usize {
        Self::ALL.iter().position(|step| *step == self).unwrap_or(0)
    }

    fn after(self) -> Option<Step> {
        Self::ALL.get(self.at() + 1).copied()
    }

    fn before(self) -> Option<Step> {
        self.at().checked_sub(1).and_then(|at| Self::ALL.get(at)).copied()
    }

    fn label(self) -> &'static str {
        match self {
            Step::Welcome => "Welcome",
            Step::Shortcut => "Shortcut",
            Step::Look => "Look",
            Step::Widgets => "Widgets",
            Step::More => "Extras",
        }
    }

    /// The Settings page behind the step, which loads and keeps current what the step draws.
    fn page(self) -> PanelId {
        match self {
            Step::Welcome | Step::Widgets => PanelId::Widgets,
            Step::Shortcut => PanelId::General,
            Step::Look => PanelId::Appearance,
            Step::More => PanelId::Ai,
        }
    }

    fn light(self) -> f32 {
        match self {
            Step::Welcome => 1.0,
            _ => WORKING_LIGHT,
        }
    }
}

/// The welcome while it is open.
pub struct Onboarding {
    step: Step,
    from: Option<Step>,
    since: Instant,
    /// Asked for again from Settings, so leaving goes back there.
    again: bool,
    said: Option<Welcome>,
    scroll: ScrollHandle,
    grain: Option<SettingsGrain>,
}

/// One frame of the welcome's motion.
struct Frame {
    drawn: Step,
    leaving: f32,
    across: f32,
    light: f32,
    head: f32,
    body: f32,
    foot: f32,
    along: f32,
    moving: bool,
}

impl Onboarding {
    pub fn step(&self) -> Step {
        self.step
    }

    pub fn said(&self) -> Option<&Welcome> {
        self.said.as_ref()
    }

    fn timing(&self) -> &'static Timing {
        match self.from {
            Some(_) => &TURNING,
            None => &OPENING,
        }
    }

    fn settle(&mut self, now: Instant) {
        let over = Duration::from_secs_f32(self.timing().over() / 1000.0);
        self.since = self.since.min(now.checked_sub(over).unwrap_or(self.since));
    }

    fn frame(&self, now: Instant, still: bool) -> Frame {
        let timing = self.timing();
        let ms = if still {
            timing.over()
        } else {
            now.saturating_duration_since(self.since).as_secs_f32() * 1000.0
        };
        let between = |from: f32, to: f32, t: f32| from + (to - from) * t;
        let (light, along, side) = match self.from {
            None => (0.0, self.step.at() as f32, 0.0),
            Some(from) => (
                from.light(),
                from.at() as f32,
                if self.step.at() > from.at() { 1.0 } else { -1.0 },
            ),
        };
        let going = self.from.filter(|_| ms < timing.leaving);
        let gone = if timing.leaving > 0.0 {
            (ms / timing.leaving).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let head = arrived(ms, timing.head);
        Frame {
            drawn: going.unwrap_or(self.step),
            leaving: if going.is_some() { 1.0 - gone } else { 1.0 },
            across: side
                * DRIFT
                * if going.is_some() {
                    -gone
                } else {
                    1.0 - head
                },
            light: between(light, self.step.light(), arrived(ms, timing.light)),
            head: if going.is_some() { 1.0 } else { head },
            body: if going.is_some() {
                1.0
            } else {
                arrived(ms, timing.body)
            },
            foot: if self.from.is_some() {
                1.0
            } else {
                arrived(ms, timing.foot)
            },
            along: between(along, self.step.at() as f32, arrived(ms, timing.foot)),
            moving: ms < timing.over(),
        }
    }
}

/// Opens the welcome over whatever the window shows, from its first step.
pub fn open(view: &mut SettingsView, again: bool, window: &mut Window, cx: &mut Context<SettingsView>) {
    view.select_panel(Step::Welcome.page(), None, window, cx);
    view.onboarding = Some(Onboarding {
        step: Step::Welcome,
        from: None,
        since: cx.background_executor().now(),
        again,
        said: None,
        scroll: ScrollHandle::new(),
        grain: None,
    });
    read_words(view, cx);
    cx.notify();
}

/// Starts the opening over, for the moment the window is first seen.
pub fn restart(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    if let Some(open) = view.onboarding.as_mut() {
        open.since = cx.background_executor().now();
        cx.notify();
    }
}

/// The welcome standing still on `step`, for a picture of it.
pub fn show(
    view: &mut SettingsView,
    step: Step,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    open(view, false, window, cx);
    turn_to(view, step, window, cx);
    if let Some(open) = view.onboarding.as_mut() {
        open.settle(cx.background_executor().now());
    }
}

/// Asks again how FlashRail is opened, which the Shortcut step both says and changes.
pub fn read_words(view: &SettingsView, cx: &mut Context<SettingsView>) {
    if view.onboarding.is_none() {
        return;
    }
    let answer = view.brain.welcome();
    cx.spawn(async move |weak, cx| {
        polled("the welcome's words", async move {
            let said = answer.await;
            let _ = weak.update(cx, |view, cx| {
                if let (Some(open), Some(_)) = (view.onboarding.as_mut(), said.as_ref()) {
                    open.said = said;
                    cx.notify();
                }
            });
        })
        .await
    })
    .detach();
}

/// Turns to `step`.
pub fn turn_to(
    view: &mut SettingsView,
    step: Step,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let now = cx.background_executor().now();
    let Some(open) = view.onboarding.as_mut() else {
        return;
    };
    if open.step == step {
        return;
    }
    open.from = Some(open.step);
    open.step = step;
    open.since = now;
    open.scroll.set_offset(point(px(0.0), px(0.0)));
    window.focus(&view.focus_handle, cx);
    view.kbd_focus = FocusZone::None;
    view.select_panel(step.page(), None, window, cx);
}

/// The next step, or out of the welcome into the launcher from the last.
pub fn next(view: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) {
    match view.onboarding.as_ref().map(|open| open.step.after()) {
        Some(Some(step)) => turn_to(view, step, window, cx),
        Some(None) => into_launcher(view, None, window, cx),
        None => {}
    }
}

fn back(view: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) {
    if let Some(step) = view.onboarding.as_ref().and_then(|open| open.step.before()) {
        turn_to(view, step, window, cx);
    }
}

/// Leaves the welcome early: into the launcher on a first run, back to Settings otherwise.
pub fn skip(view: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) {
    match view.onboarding.as_ref().map(|open| open.again) {
        Some(true) => into_settings(view, PanelId::About, window, cx),
        Some(false) => into_launcher(view, None, window, cx),
        None => {}
    }
}

fn into_settings(
    view: &mut SettingsView,
    page: PanelId,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    view.onboarding = None;
    view.select_panel(page, None, window, cx);
}

/// Closes the window and opens the launcher, on `command` if there is one.
fn into_launcher(
    view: &mut SettingsView,
    command: Option<&str>,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    view.brain.open_launcher(command.map(str::to_string));
    view.will_close(window, cx);
    window.remove_window();
}

/// A key while the welcome is open. Every plain key is the welcome's, so none of Settings' own
/// shortcuts reaches a page that is not on screen.
pub fn key(
    view: &mut SettingsView,
    input: &KeyInput,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> bool {
    let name = input.key.to_ascii_lowercase();
    if input.ctrl && !input.alt && !input.meta && name == "w" {
        view.will_close(window, cx);
        window.remove_window();
        return true;
    }
    if input.ctrl || input.alt || input.meta {
        return false;
    }
    if let Some(open) = view.onboarding.as_mut() {
        open.settle(cx.background_executor().now());
        cx.notify();
    }
    let typing = window
        .focused(cx)
        .is_some_and(|handle| handle != view.focus_handle);
    if typing {
        match name.as_str() {
            "escape" | "esc" => {
                window.focus(&view.focus_handle, cx);
                return true;
            }
            "tab" => window.focus(&view.focus_handle, cx),
            _ => return false,
        }
    }
    let count = view.kbd_controls.borrow().len();
    let focused = match view.kbd_focus {
        FocusZone::Panel(at) if at < count => Some(at),
        _ => None,
    };
    match name.as_str() {
        "tab" if count > 0 => {
            view.kbd_focus = FocusZone::Panel(match (focused, input.shift) {
                (None, false) => 0,
                (None, true) => count - 1,
                (Some(at), false) => (at + 1) % count,
                (Some(at), true) => (at + count - 1) % count,
            });
        }
        "enter" | "return" | "space" | " " if focused.is_some() => {
            let pressed = focused
                .and_then(|at| view.kbd_controls.borrow().get(at)?.activate.clone());
            if let Some(press) = pressed {
                window.defer(cx, move |window, cx| {
                    guard("a control of the welcome pressed", || press(window, cx))
                });
            }
        }
        "enter" | "return" if !input.repeat => next(view, window, cx),
        "left" | "arrowleft" | "right" | "arrowright" => {
            let way = if name.ends_with("left") { -1 } else { 1 };
            let stepped = focused
                .and_then(|at| view.kbd_controls.borrow().get(at)?.step.clone());
            match stepped {
                Some(step) => window.defer(cx, move |window, cx| {
                    guard("a control of the welcome stepped", || step(way, window, cx))
                }),
                None if way < 0 => back(view, window, cx),
                None if view.onboarding.as_ref().is_some_and(|o| o.step.after().is_some()) => {
                    next(view, window, cx)
                }
                None => {}
            }
        }
        "backspace" => back(view, window, cx),
        "up" | "arrowup" => scroll_by(view, -56.0),
        "down" | "arrowdown" => scroll_by(view, 56.0),
        "escape" | "esc" => {
            if view.panels.widget_page.open.take().is_none() {
                skip(view, window, cx);
            }
        }
        _ => {}
    }
    cx.notify();
    true
}

fn scroll_by(view: &SettingsView, down: f32) {
    let Some(open) = view.onboarding.as_ref() else {
        return;
    };
    let most = f32::from(open.scroll.max_offset().y).max(0.0);
    let at = (-f32::from(open.scroll.offset().y) + down).clamp(0.0, most);
    open.scroll.set_offset(point(px(0.0), px(-at)));
}

/// The whole window while the welcome is open.
pub fn render(
    view: &mut SettingsView,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Stateful<Div> {
    let size = window.viewport_size();
    let (width, height) = (f32::from(size.width).max(320.0), f32::from(size.height));
    let scale = window.scale_factor();
    let narrow = width < BREAKPOINT_NARROW;
    let frame = match view.onboarding.as_ref() {
        Some(open) => open.frame(cx.background_executor().now(), view.reduce_motion),
        None => return div().id("settings-root"),
    };
    if frame.moving {
        window.request_animation_frame();
    }
    let t = view.tokens;
    let light = light(view, width, scale, frame.light);
    let titlebar = view.render_titlebar(narrow, window, cx);
    let focused = match view.kbd_focus {
        FocusZone::Panel(at) => Some(at),
        _ => None,
    };
    let pad = if narrow { 18.0 } else { 32.0 };
    let across = (width - 2.0 * pad).min(COLUMN);
    let fit = Fit {
        across,
        narrow,
        compact: width < BREAKPOINT_MEDIUM,
        tall: height >= 640.0,
    };
    let _keys = ScopedKbdRegistry::enter(view.kbd_controls.clone(), focused);
    let (head, body) = step(view, frame.drawn, fit, cx);
    let trouble = view
        .save_error
        .clone()
        .map(|why| div().w_full().mb(px(16.0)).child(notice_banner(why, true, &t)));
    let placed = |part: Div, arrived: f32| {
        part.relative()
            .opacity(arrived * frame.leaving)
            .when(view.onboarding.as_ref().is_some_and(|o| o.from.is_none()), |part| {
                part.top(px(RISE * (1.0 - arrived)))
            })
            .left(px(frame.across))
    };
    let column = div()
        .w(px(across))
        .flex()
        .flex_col()
        .items_center()
        .children(trouble)
        .child(placed(head.w_full(), frame.head))
        .child(placed(body.w_full(), frame.body));
    let foot = foot(view, &frame, narrow, pad, cx);
    let scroll = view
        .onboarding
        .as_ref()
        .map(|open| open.scroll.clone())
        .unwrap_or_default();
    let room = (height - TITLEBAR_HEIGHT - FOOT).max(0.0);

    div()
        .id("settings-root")
        .track_focus(&view.focus_handle)
        .relative()
        .size_full()
        .bg(t.welcome_ground())
        .font_family(view.typeface.family.clone())
        .text_color(t.text_primary)
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_mouse_down(
            gpui_kit::MouseButton::Left,
            cx.listener(|view, _, _, cx| {
                guard("a press anywhere in the welcome", || {
                    let now = cx.background_executor().now();
                    if let Some(open) = view.onboarding.as_mut() {
                        open.settle(now);
                        cx.notify();
                    }
                })
            }),
        )
        .children(light)
        .child(titlebar)
        .child(
            div()
                .id("welcome-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .child(
                    div()
                        .w_full()
                        .min_h(px(room))
                        .py(px(20.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .child(column),
                ),
        )
        .child(foot)
}

/// What a step has to fit in.
#[derive(Clone, Copy)]
struct Fit {
    across: f32,
    narrow: bool,
    compact: bool,
    tall: bool,
}

/// The light falling from the top edge, its grain and its fringe, at `strength` of the first
/// step's.
fn light(view: &mut SettingsView, width: f32, scale: f32, strength: f32) -> Option<Div> {
    if view.tokens.effects != Effects::Full {
        return None;
    }
    if view.tokens.theme != Theme::Spectral {
        return view
            .render_top_spill(width, scale)
            .map(|spill| spill.opacity(strength));
    }
    let grain = &mut view.onboarding.as_mut()?.grain;
    Some(spectral_light(grain, &welcome_material(), width, LIGHT_HEIGHT, scale).opacity(strength))
}

/// A step's heading and what it offers under it.
fn step(
    view: &mut SettingsView,
    step: Step,
    fit: Fit,
    cx: &mut Context<SettingsView>,
) -> (Div, Div) {
    match step {
        Step::Welcome => hello(view, fit, cx),
        Step::Shortcut => shortcut(view, fit, cx),
        Step::Look => (
            heading(
                &view.tokens,
                "Choose a look",
                "This window changes as you pick, and the launcher changes with it.",
            ),
            look(view, fit, cx),
        ),
        Step::Widgets => (
            heading(
                &view.tokens,
                "Widgets under your search bar",
                "They show until you type. This is your launcher as it stands now.",
            ),
            div().child(panels::widgets::welcome(view, fit.across, fit.narrow, fit.compact, cx)),
        ),
        Step::More => (
            heading(
                &view.tokens,
                "Raycast's extensions, and your own AI",
                "Both are up to you, and both are in Settings whenever you want them.",
            ),
            more(view, fit, cx),
        ),
    }
}

fn words(size: f32, line: f32, ink: Hsla, said: impl Into<SharedString>) -> Div {
    div()
        .max_w(px(WORDS))
        .text_center()
        .text_size(px(size))
        .line_height(px(line))
        .text_color(ink)
        .child(said.into())
}

fn heading(
    t: &SettingsTokens,
    title: impl Into<SharedString>,
    under: impl Into<SharedString>,
) -> Div {
    div()
        .pb(px(22.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.0))
        .child(words(24.0, 31.0, t.text_primary, title).font_weight(FontWeight::SEMIBOLD))
        .child(words(13.5, 20.0, t.text_secondary, under))
}

fn hello(view: &mut SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> (Div, Div) {
    let t = view.tokens;
    let head = div()
        .pb(px(30.0))
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .mb(px(18.0))
                .child(crate::ui::launcher::mark_vector(t.text_primary, 60.0)),
        )
        .child(
            words(36.0, 44.0, t.text_primary, "Welcome to FlashRail")
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(
            words(
                15.0,
                22.0,
                t.text_secondary,
                "Apps, files, windows, your clipboard and Raycast's extensions, from one search bar.",
            )
            .mt(px(8.0)),
        );
    let body = div()
        .flex()
        .justify_center()
        .when(fit.tall, |body| {
            body.child(widget_stage::portrait(view, fit.across.min(680.0), cx))
        });
    (head, body)
}

fn shortcut(view: &mut SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> (Div, Div) {
    let t = view.tokens;
    let said = view.onboarding.as_ref().and_then(|open| open.said.clone());
    let hotkey = &view.prefs.hotkey;
    let mut ways: Vec<Vec<String>> = Vec::new();
    if hotkey.windows_key() {
        ways.push(vec!["Win".to_string()]);
    }
    ways.extend(hotkey.open_chords().next().map(chord_parts));
    let mut caps = div().flex().items_center().justify_center().gap(px(16.0));
    for (at, way) in ways.into_iter().enumerate() {
        if at > 0 {
            caps = caps.child(
                div()
                    .text_size(px(13.0))
                    .text_color(t.text_muted)
                    .child("or"),
            );
        }
        caps = caps.child(
            div()
                .flex()
                .gap(px(6.0))
                .children(way.into_iter().map(|key| big_key(&t, key))),
        );
    }
    let (title, under, tray_words) = match &said {
        Some(said) => (
            said.opening.headline.clone(),
            said.opening.body.clone(),
            format!("{}. {}", said.tray.headline, said.tray.body),
        ),
        None => (
            "Choose the key that opens FlashRail".to_string(),
            "It opens over whatever you are doing, and the same key puts it away.".to_string(),
            String::new(),
        ),
    };
    let head = div()
        .flex()
        .flex_col()
        .items_center()
        .child(caps.mb(px(22.0)))
        .child(heading(&t, title, under));
    let rows = panels::general::opening_rows(view, fit.narrow, cx);
    let note = view.status_note.clone();
    let body = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(14.0))
        .child(tray(rows, None, &t))
        .children(note.map(|note| words(12.0, 18.0, t.text_secondary, note)))
        .when(!tray_words.is_empty(), |body| {
            body.child(words(12.0, 18.0, t.text_muted, tray_words))
        });
    (head, body)
}

/// A key as large as the sentence about it.
fn big_key(t: &SettingsTokens, legend: String) -> Div {
    let legend = crate::ui::settings::controls::windows_keycap_label(&legend);
    div()
        .h(px(52.0))
        .min_w(px(52.0))
        .px(px(18.0))
        .rounded(px(10.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(t.control_hover, 0.0),
            linear_color_stop(t.keycap_bg, 1.0),
        ))
        .border_1()
        .border_color(t.keycap_border)
        .shadow(vec![
            top_bevel_shadow(t.keycap_bevel),
            BoxShadow {
                color: t.popover_shadow.opacity(0.5),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(8.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ])
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(17.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.keycap_text)
        .child(legend)
}

fn look(view: &mut SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> Div {
    let columns = if fit.across >= 640.0 { 4 } else { 2 };
    let cards = panels::appearance::welcome_themes(view, columns, cx);
    let size = panels::appearance::window_mode_row(view, fit.narrow, cx).into_any_element();
    div()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(cards)
        .child(tray(vec![size], None, &view.tokens))
}

fn more(view: &mut SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let side_by_side = fit.across >= 600.0;
    let ink = icon_rgba(t.text_secondary);
    let marks: Vec<AnyElement> = view
        .brain
        .ai_known()
        .into_iter()
        .map(|offer| {
            let mark = view
                .icons
                .ai_mark(&offer.provider.id, 20, (ink.0, ink.1, ink.2));
            img(mark).size(px(20.0)).flex_none().into_any_element()
        })
        .collect();
    let store_mark =
        render_phosphor_mark("storefront", 22.0, t.text_primary, t.light, &mut view.icons);
    let has_ai = panels::ai::active_provider(&view.prefs.ai).is_some();
    let to_store = cx.entity().downgrade();
    let to_ai = cx.entity().downgrade();
    let store = offer(
        view,
        Offer {
            id: "welcome-store",
            title: "Raycast extensions",
            words: "Search Raycast's own store and install from it. Their lists, grids, forms and widgets are drawn by FlashRail itself.",
            button: "Browse the store",
        },
        store_mark.into_iter().collect(),
        move |window, cx| {
            let _ = to_store.update(cx, |view, cx| into_launcher(view, Some(STORE), window, cx));
        },
        cx,
    );
    let ai = offer(
        view,
        Offer {
            id: "welcome-ai",
            title: "Your own AI",
            words: "Use a key you already have, or a model running on this PC. Windows seals your keys, and nothing is sent until you ask.",
            button: if has_ai { "AI settings" } else { "Set up AI" },
        },
        marks,
        move |window, cx| {
            let _ = to_ai.update(cx, |view, cx| into_settings(view, PanelId::Ai, window, cx));
        },
        cx,
    );
    let mut cards = div().w_full().flex().gap(px(14.0));
    if !side_by_side {
        cards = cards.flex_col();
    }
    cards
        .child(store.when(side_by_side, |card| card.flex_1().min_w_0()))
        .child(ai.when(side_by_side, |card| card.flex_1().min_w_0()))
}

struct Offer {
    id: &'static str,
    title: &'static str,
    words: &'static str,
    button: &'static str,
}

fn offer(
    view: &mut SettingsView,
    offer: Offer,
    marks: Vec<AnyElement>,
    press: impl Fn(&mut Window, &mut App) + 'static,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let button = button(view, offer.id, offer.button, Weight::Plain, press, cx);
    div()
        .rounded(px(SECTION_RADIUS + 2.0))
        .bg(t.section_bg)
        .border_1()
        .border_color(t.section_border)
        .shadow(vec![top_bevel_shadow(t.top_bevel)])
        .p(px(20.0))
        .flex()
        .flex_col()
        .items_start()
        .child(
            div()
                .min_h(px(24.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(13.0))
                .children(marks),
        )
        .child(
            div()
                .mt(px(14.0))
                .text_size(px(15.0))
                .line_height(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .child(offer.title),
        )
        .child(
            div()
                .mt(px(4.0))
                .text_size(px(12.5))
                .line_height(px(18.0))
                .text_color(t.text_secondary)
                .child(offer.words),
        )
        .child(div().flex_1().min_h(px(18.0)))
        .child(button)
}

#[derive(Clone, Copy, PartialEq)]
enum Weight {
    /// The one thing the step leads to.
    Primary,
    Plain,
    Quiet,
}

fn button(
    view: &mut SettingsView,
    id: &'static str,
    label: &'static str,
    weight: Weight,
    press: impl Fn(&mut Window, &mut App) + 'static,
    cx: &mut Context<SettingsView>,
) -> Stateful<Div> {
    let t = view.tokens;
    let over = view.is_hovered(id);
    let press = Rc::new(press);
    let pressed = press.clone();
    let focused = register_kbd_control(Some(Rc::new(move |window, cx| pressed(window, cx))), None);
    let clear = gpui_kit::transparent_black();
    let (ground, ink, border) = match weight {
        Weight::Primary => (
            if over {
                mixed(t.accent, gpui_kit::white(), 0.6)
            } else {
                t.accent
            },
            t.accent_text,
            clear,
        ),
        Weight::Plain => (
            if over { t.control_hover } else { t.control_bg },
            t.text_primary,
            t.control_border,
        ),
        Weight::Quiet => (
            if over { t.control_hover } else { clear },
            if over { t.text_primary } else { t.text_secondary },
            clear,
        ),
    };
    let mut shadows = match weight {
        Weight::Plain => vec![top_bevel_shadow(t.top_bevel)],
        _ => Vec::new(),
    };
    if focused {
        shadows.extend(focus_ring_shadows(&t));
    }
    let primary = weight == Weight::Primary;
    let arrow = primary
        .then(|| render_phosphor_mark("arrow-right", 14.0, ink, !t.light, &mut view.icons))
        .flatten();
    let prism = primary && t.theme == Theme::Spectral && t.effects == Effects::Full;
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .relative()
        .h(px(if primary { 36.0 } else { 34.0 }))
        .flex_none()
        .px(px(if primary { 18.0 } else { 14.0 }))
        .rounded(px(8.0))
        .bg(ground)
        .border_1()
        .border_color(border)
        .shadow(shadows)
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(13.0))
        .font_weight(if primary {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(ink)
        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
            guard("the pointer over a button of the welcome", || {
                view.set_hovered(id.into(), *over, cx)
            })
        }))
        .on_click(move |_: &ClickEvent, window, cx| {
            guard("a button of the welcome pressed", || press(window, cx))
        })
        .child(label)
        .children(arrow)
        .when(prism, |button| {
            let s = theme::spectral();
            button.child(
                div()
                    .absolute()
                    .top_0()
                    .right(px(8.0))
                    .w(px(34.0))
                    .h(px(1.0))
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(s.fringe[0].opacity(0.0), 0.0),
                        linear_color_stop(s.fringe[1], 1.0),
                    )),
            )
        })
}

/// Where the welcome has come to, and the ways on from here.
fn foot(
    view: &mut SettingsView,
    frame: &Frame,
    narrow: bool,
    pad: f32,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let Some((at, again)) = view
        .onboarding
        .as_ref()
        .map(|open| (open.step, open.again))
    else {
        return div();
    };
    let marks = Step::ALL
        .into_iter()
        .map(|step| milestone(view, step, at, frame.along, narrow, cx))
        .collect::<Vec<_>>();
    let weak = cx.entity().downgrade();
    let backing = weak.clone();
    let skipping = weak.clone();
    let last = at.after().is_none();
    let skip = (!last || again).then(|| {
        button(
            view,
            "welcome-skip",
            if again { "Close" } else { "Skip for now" },
            Weight::Quiet,
            move |window, cx| {
                let _ = skipping.update(cx, |view, cx| skip(view, window, cx));
            },
            cx,
        )
    });
    let back = at.before().is_some().then(|| {
        button(
            view,
            "welcome-back",
            "Back",
            Weight::Quiet,
            move |window, cx| {
                let _ = backing.update(cx, |view, cx| back(view, window, cx));
            },
            cx,
        )
    });
    let on = button(
        view,
        "welcome-next",
        match at {
            Step::Welcome => "Get started",
            Step::More => "Open FlashRail",
            _ => "Next",
        },
        Weight::Primary,
        move |window, cx| {
            let _ = weak.update(cx, |view, cx| next(view, window, cx));
        },
        cx,
    );
    div()
        .relative()
        .top(px(RISE * (1.0 - frame.foot)))
        .opacity(frame.foot)
        .h(px(FOOT))
        .w_full()
        .flex_none()
        .px(px(pad))
        .border_t_1()
        .border_color(t.row_hairline)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(div().flex().gap(px(8.0)).children(marks))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .children(skip)
                .children(back)
                .child(div().ml(px(6.0)).child(on)),
        )
}

/// One step's place along the way: a line that fills as it is reached, and its name.
fn milestone(
    view: &SettingsView,
    step: Step,
    at: Step,
    along: f32,
    narrow: bool,
    cx: &mut Context<SettingsView>,
) -> Stateful<Div> {
    let t = view.tokens;
    let name = step.label();
    let over = view.is_hovered(name);
    let wide = if narrow { 22.0 } else { 72.0 };
    let filled = (along + 1.0 - step.at() as f32).clamp(0.0, 1.0);
    div()
        .id(name)
        .debug_selector(move || format!("welcome-step-{name}"))
        .w(px(wide))
        .py(px(10.0))
        .cursor_pointer()
        .flex()
        .flex_col()
        .gap(px(7.0))
        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
            guard("the pointer over a step of the welcome", || {
                view.set_hovered(name.into(), *over, cx)
            })
        }))
        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
            guard("a step of the welcome pressed", || turn_to(view, step, window, cx))
        }))
        .child(
            div()
                .w_full()
                .h(px(2.0))
                .rounded(px(1.0))
                .bg(t.control_border_lit)
                .child(
                    div()
                        .h_full()
                        .w(px(wide * filled))
                        .rounded(px(1.0))
                        .bg(t.accent),
                ),
        )
        .when(!narrow, |mark| {
            mark.child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(14.0))
                    .font_weight(if step == at {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if step == at || over {
                        t.text_primary
                    } else {
                        t.text_muted
                    })
                    .child(name),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turning(from: Step, step: Step, since: Instant) -> Onboarding {
        Onboarding {
            step,
            from: Some(from),
            since,
            again: false,
            said: None,
            scroll: ScrollHandle::new(),
            grain: None,
        }
    }

    fn opening(since: Instant) -> Onboarding {
        Onboarding {
            from: None,
            ..turning(Step::Welcome, Step::Welcome, since)
        }
    }

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn the_opening_comes_in_from_the_light_down_to_the_buttons() {
        let start = Instant::now();
        let open = opening(start);
        let first = open.frame(start, false);
        assert_eq!((first.light, first.head, first.body, first.foot), (0.0, 0.0, 0.0, 0.0));
        let part = open.frame(start + ms(700), false);
        assert!(part.light > part.head && part.head > part.body, "the light leads the words");
        assert_eq!(part.foot, 0.0, "the buttons come last");
        let there = open.frame(start + ms(1350), false);
        assert_eq!((there.light, there.head, there.body, there.foot), (1.0, 1.0, 1.0, 1.0));
        assert!(!there.moving, "nothing moves once it is there");
    }

    #[test]
    fn one_step_goes_before_the_next_comes_and_each_goes_its_own_way() {
        let start = Instant::now();
        let on = turning(Step::Shortcut, Step::Look, start);
        let going = on.frame(start + ms(45), false);
        assert_eq!(going.drawn, Step::Shortcut);
        assert!(going.leaving < 1.0 && going.across < 0.0, "out to the left");
        let coming = on.frame(start + ms(120), false);
        assert_eq!(coming.drawn, Step::Look);
        assert!(coming.across > 0.0, "in from the right");
        assert_eq!(coming.foot, 1.0, "the buttons stay put");
        let returned = turning(Step::Look, Step::Shortcut, start).frame(start + ms(120), false);
        assert!(returned.across < 0.0, "back comes in from the left");
        assert!(!on.frame(start + ms(340), false).moving);
    }

    #[test]
    fn with_motion_off_every_part_is_there_at_once() {
        let start = Instant::now();
        for open in [opening(start), turning(Step::Welcome, Step::More, start)] {
            let frame = open.frame(start, true);
            assert_eq!(frame.drawn, open.step);
            assert_eq!((frame.leaving, frame.head, frame.body, frame.foot), (1.0, 1.0, 1.0, 1.0));
            assert_eq!(frame.across, 0.0);
            assert!(!frame.moving);
        }
    }

    #[test]
    fn a_press_ends_the_motion() {
        let start = Instant::now() + Duration::from_secs(60);
        let mut open = opening(start);
        open.settle(start + ms(50));
        assert!(!open.frame(start + ms(50), false).moving);
    }

    #[test]
    fn the_lights_grain_is_little_enough_to_draw_every_frame() {
        use crate::ui::grain::specks;
        use crate::ui::material::spill;
        let m = welcome_material();
        let (width, scale) = (1040.0, 1.5);
        let drawn = specks(
            &spill(&m, width),
            m.light.intensity,
            &m,
            (width * scale) as u32,
            0..(LIGHT_HEIGHT * scale) as u32,
            scale,
        );
        assert!(!drawn.is_empty());
        assert!(drawn.len() < 40_000, "{} specks", drawn.len());
    }

    #[test]
    fn the_steps_run_in_order_and_end() {
        let mut at = Step::Welcome;
        let mut seen = vec![at];
        while let Some(next) = at.after() {
            assert_eq!(next.before(), Some(at));
            at = next;
            seen.push(at);
        }
        assert_eq!(seen, Step::ALL);
        assert_eq!(Step::Welcome.before(), None);
    }
}
