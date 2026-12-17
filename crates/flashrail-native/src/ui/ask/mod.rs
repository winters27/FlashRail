//! Standalone native GPUI AI Chat & Conversations window (`Window::Ask`).
//!
//! Shares Spectral Monochrome and Frost Light tokens ([`SettingsTokens`]) with
//! Settings: custom 36 px titlebar with clickable Provider/Model pill and live
//! cost/speed tally, collapsible 232 px conversation sidebar (rounded lifted
//! active pills with NO left-edge stripe/bar and two-click delete), centered
//! 720 px reading column with streaming Thinking disclosures, Tool-Use step
//! timelines, streaming-safe Markdown + code-block Copy buttons, a 700 ms
//! settle-guarded docked Approval Card, and a multiline Composer dock.

pub mod actions;
pub mod answer;
pub mod brain;
pub mod chip;
pub mod edit;
pub mod events;
pub mod markdown;
pub mod picker;
pub mod row_menu;
pub mod standing;
pub mod verbs;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::ai::approval::Asking;
use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::recognize::{self, Screened};
use flashrail_core::ai::catalog::{
    words, FixAction, Health, PlanChoice, Spending, Surface, SETTINGS_KEYS, SETTINGS_SPENDING,
};
use flashrail_core::ai::chat::{local_midnight, Day, Spent, Summary, Turn};
use flashrail_core::ai::openai::{Attached, Part};
use flashrail_core::commands::ai::{AskOpen, Ready};
use flashrail_core::commands::settings::fit;
use flashrail_core::preferences::Theme;
use flashrail_core::presenter::Look;
use gpui_kit::base::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::{
    canvas, div, hsla, point, prelude::*, px, size, AnyElement, AnyWindowHandle, App, Bounds,
    ClickEvent, Context, Entity, EntityInputHandler, FocusHandle, Focusable, FontWeight, Hsla,
    KeystrokeEvent, MouseButton, MouseDownEvent, PathBuilder, Pixels, Role, ScrollHandle,
    SharedString, Subscription, TitlebarOptions, Window, WindowBackgroundAppearance,
    WindowBounds, WindowControlArea, WindowKind, WindowOptions,
};

use crate::ui::ask::actions::{note_line, quiet_action, thought_line};
use crate::ui::ask::brain::AskBrain;
use crate::ui::ask::chip::{chip, chip_label, ChipView};
use crate::ui::ask::edit::{Editor, EditorDraft, ReopenEditor};
use crate::ui::ask::events::{AskChanges, AskEvents, AskStreamEvent};
use crate::ui::ask::picker::Picker;
use crate::ui::ask::row_menu::{rail_group_head, Rename, RowMenu};
use crate::ui::ask::standing::{standing_banner, Banner, BannerButton, Pasted, Press, TipOn};
use crate::ui::ask::markdown::{
    parse_blocks, render_heading_interactive, render_inline_interactive,
    render_inline_muted_interactive, render_table_interactive, LinkOpener, MdBlock,
};
use crate::ui::guard::{guard, polled};
use crate::ui::orb;
use crate::ui::settings::controls::{sidebar_glyph, top_bevel_shadow};
use crate::ui::settings::tokens::{
    SettingsTokens, CAPTION_BUTTON_WIDTH, CONTROL_RADIUS, SECTION_RADIUS,
};
use crate::ui::theme::{self, Loaded, Typeface};

pub const ASK_WINDOW_TITLE: &str = "FlashRail AI Chat";
pub const ASK_SIZE: (f64, f64) = (920.0, 680.0);
pub const ASK_LEAST: (f64, f64) = (560.0, 440.0);
const WORK_ROOM: f64 = 0.92;
const SIDEBAR_WIDTH: f32 = 232.0;
const READING_MAX_WIDTH: f32 = 720.0;
const APPROVAL_SETTLE: Duration = Duration::from_millis(700);
const COPIED_FEEDBACK: Duration = Duration::from_millis(1400);
const NEAR_BOTTOM_SLOP_PX: f32 = 48.0;
/// The gap between one turn and the next: the window's reading column, and the launcher's
/// tighter body.
const TURN_GAP: f32 = 18.0;
const EMBEDDED_TURN_GAP: f32 = 14.0;
/// The launcher's answer: its sides at the search row's inset, so the question and the answer
/// line up under the field; its top and foot room inside the body.
const EMBEDDED_TOP: f32 = 14.0;
const EMBEDDED_FOOT: f32 = 6.0;
/// The room above the card or the trouble line docked under the launcher's answer, and under
/// it: with the foot's own margin over its capsules, as much as the answer's sides.
const EMBEDDED_DOCK_TOP: f32 = 6.0;
const EMBEDDED_DOCK_FOOT: f32 = 8.0;

/// The openers an empty chat offers, as Sill's: `(question, what it reaches, Phosphor mark)`.
/// Each needs a different tool, so between them they say what the model can read on this
/// machine, which nothing else does; each fills the composer rather than sending, because an
/// example that sends itself spends money on a question somebody was only reading.
pub const OPENERS: [(&str, &str, &str); 4] = [
    ("What windows do I have open?", "Looks at what is open", "app-window"),
    ("What did I copy earlier?", "Reads your clipboard", "clipboard"),
    (
        "Find the largest files in my Downloads folder",
        "Searches your files",
        "magnifying-glass",
    ),
    ("What is my volume set to?", "Checks this machine", "desktop"),
];
/// What the opening says the model can reach, under "Ask ... anything".
pub const REACH: &str = "It can look through this machine to answer: what is installed and \
open, what you have copied or selected, a file or a folder, and what is on screen. Anything \
that changes something stops to ask you first.";
/// The opening's measures, from Sill's `Opening.svelte` in its stage form.
const OPENING_TITLE: f32 = 20.0;
const OPENING_BODY: f32 = 13.0;
const OPENING_BODY_LINE: f32 = 20.8;
const OPENING_BODY_WIDTH: f32 = 462.0;
const OPENING_GRID_WIDTH: f32 = 550.0;
const OPENER_QUESTION: f32 = 12.0;
const OPENER_QUESTION_LINE: f32 = 16.0;
const OPENER_REACH: f32 = 10.0;
const OPENER_REACH_LINE: f32 = 14.0;

/// Sill's composer: the room around its card, the card's corner and the depth the rim and the
/// highlight are banded over, the words and their line, the round buttons and their glyphs, the
/// stop square, the chips' height, the provider mark, the label and meta sizes, the cost dot,
/// and how much of an attachment's name shows.
const DOCK_TOP: f32 = 12.0;
const DOCK_SIDE: f32 = 24.0;
const DOCK_BOTTOM: f32 = 20.0;
const COMPOSER_RADIUS: f32 = 12.0;
const COMPOSER_DEPTH: f32 = 96.0;
const COMPOSER_TEXT: f32 = 13.0;
const COMPOSER_LINE: f32 = 19.5;
const COMPOSER_MIN: f32 = 38.0;
const ROUND: f32 = 30.0;
const ROUND_GLYPH: f32 = 15.0;
const STOP_SQUARE: f32 = 9.0;
const CHIP_HEIGHT: f32 = 24.0;
const CHIP_MARK: f32 = 12.0;
const LABEL_TEXT: f32 = 11.0;
const META_TEXT: f32 = 12.0;
const MICRO_TEXT: f32 = 10.0;
const TALLY_DOT: f32 = 6.0;
const CARRIED_NAME: f32 = 180.0;
const COMPOSER_MONEY_ONLY_W: f32 = 560.0;
const COMPOSER_DROP_SENDS_W: f32 = 460.0;
const COMPOSER_HIDE_TALLY_W: f32 = 410.0;
const COMPOSER_HIDE_KEYCAP_W: f32 = 310.0;

/// A size somebody would say out loud.
fn said_size(bytes: usize) -> String {
    const MB: usize = 1024 * 1024;
    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round() as u64)
    } else {
        format!("{bytes} bytes")
    }
}

/// What the tally's card says a token is, after how many the chat used.
const TOKENS_ARE: &str = "Services count text in tokens, about three quarters of a word each.";
/// The rail's Fix tooltip.
const FIX_TIP: &str = "Fix  Ctrl+Enter";

/// `count` with its thousands set apart: 12,400.
fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
/// Sill's AI Chat chrome: the bar floating over the window, its mark, its who-answers capsule
/// with the provider's mark and the live pip, and the rail's controls, rows, glyphs and the
/// tile the new conversation's plus sits on.
const CHAT_BAR: f32 = 42.0;
const BAR_MARK: f32 = 16.0;
const WHO_HEIGHT: f32 = 34.0;
const WHO_MAX: f32 = 320.0;
const WHO_MARK: f32 = 14.0;
const WHO_PIP: f32 = 6.0;
const RAIL_CONTROL: f32 = 30.0;
const RAIL_ROW_TWO: f32 = 44.0;
const RAIL_RADIUS: f32 = 8.0;
const RAIL_FOOT: f32 = 28.0;
const FIX_HEIGHT: f32 = 18.0;
const RAIL_GLYPH: f32 = 13.0;
const BIN_WIDTH: f32 = 28.0;
const BIN_GLYPH: f32 = 12.0;
const PLUS_TILE: f32 = 16.0;
const PLUS_TILE_RADIUS: f32 = 3.0;
const WHO_KEY_MAX: f32 = 140.0;
const RAIL_KEY_MAX: f32 = 110.0;
/// How long a bin pressed once waits for the second press before it lets go.
const FORGET_ARMED: Duration = Duration::from_secs(4);

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0)
}

/// Where the default's answer comes from: this machine or a tool already signed in; nothing for
/// a key.
fn where_from(ready: &Ready) -> &'static str {
    match ready.kind.as_str() {
        "local" => "on this PC",
        "cli" => "through Claude Code",
        _ => "",
    }
}

const OPENER_TILE: f32 = 26.0;
const OPENER_GLYPH: f32 = 16.0;
const OPENER_RADIUS: f32 = 8.0;
const OPENER_TILE_RADIUS: f32 = 5.0;

#[derive(Clone, Copy)]
enum CaptionKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// Crisp 10 x 10 dp vector paths for the window caption buttons (matches Windows 11 geometry).
fn caption_glyph(kind: CaptionKind, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 10.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut stroke = PathBuilder::stroke(unit * 1.1);
            match kind {
                CaptionKind::Minimize => {
                    stroke.move_to(at(0.5, 5.0));
                    stroke.line_to(at(9.5, 5.0));
                }
                CaptionKind::Maximize => {
                    stroke.move_to(at(1.0, 1.0));
                    stroke.line_to(at(9.0, 1.0));
                    stroke.line_to(at(9.0, 9.0));
                    stroke.line_to(at(1.0, 9.0));
                    stroke.close();
                }
                CaptionKind::Restore => {
                    // Front square
                    stroke.move_to(at(1.0, 3.0));
                    stroke.line_to(at(7.0, 3.0));
                    stroke.line_to(at(7.0, 9.0));
                    stroke.line_to(at(1.0, 9.0));
                    stroke.close();
                    // Back peek
                    stroke.move_to(at(3.0, 3.0));
                    stroke.line_to(at(3.0, 1.0));
                    stroke.line_to(at(9.0, 1.0));
                    stroke.line_to(at(9.0, 7.0));
                    stroke.line_to(at(7.0, 7.0));
                }
                CaptionKind::Close => {
                    stroke.move_to(at(1.2, 1.2));
                    stroke.line_to(at(8.8, 8.8));
                    stroke.move_to(at(8.8, 1.2));
                    stroke.line_to(at(1.2, 8.8));
                }
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(10.0))
    .flex_none()
}

/// `--motion-shimmer`: how long the light takes to cross "Thinking".
const SHIMMER_SECONDS: f32 = 2.6;
/// `--motion-pulse`: one breath of the three dots after it.
const PULSE_SECONDS: f32 = 1.4;
/// The gap between the live orb and the words beside it (`--space-2`).
const WORKING_GAP: f32 = 8.0;
/// How far a working line under an answer sits up toward it: a mark on that answer, not the
/// next thing in the conversation.
const WORKING_TRAIL: f32 = 2.0;

type Highlights = Vec<(std::ops::Range<usize>, gpui_kit::HighlightStyle)>;

/// `word`'s letters as a band of light crossing it finds them, `elapsed` seconds into the turn;
/// `calm` holds it still. `quiet` is the ink the band rises from, `lit` the ink at its crest,
/// as Sill's `--shimmer-ink` runs `--text-3` to `--text-1`.
fn swept(word: &str, elapsed: f32, calm: bool, quiet: Hsla, lit: Hsla) -> Highlights {
    let letters = word.len() as f32;
    let head = if calm {
        f32::NAN
    } else {
        ((elapsed / SHIMMER_SECONDS).fract() * 2.0 - 0.5) * letters
    };
    let mut highlights = Highlights::new();
    for (at, _) in word.char_indices() {
        let from = (at as f32 + 0.5 - head).abs() / (letters * 0.35);
        let crest = if calm { 0.0 } else { (1.0 - from).clamp(0.0, 1.0) };
        let colour = if calm {
            quiet
        } else {
            crate::ui::glaze::mixed(quiet, lit, crest * crest * (3.0 - 2.0 * crest))
        };
        highlights.push((
            at..at + 1,
            gpui_kit::HighlightStyle {
                color: Some(colour),
                ..Default::default()
            },
        ));
    }
    highlights
}

/// A live label, `word`, with light crossing it while it is true.
fn swept_words(word: &str, elapsed: f32, calm: bool, quiet: Hsla, lit: Hsla) -> gpui_kit::StyledText {
    gpui_kit::StyledText::new(SharedString::from(word.to_string()))
        .with_highlights(swept(word, elapsed, calm, quiet, lit))
}

/// "Thinking" swept by light, then three dots breathing in turn; `calm` holds both still.
fn working_words(elapsed: f32, calm: bool, quiet: Hsla, lit: Hsla) -> gpui_kit::StyledText {
    const WORD: &str = "Thinking";
    let mut highlights = swept(WORD, elapsed, calm, quiet, lit);
    let mut text = String::from(WORD);
    for dot in 0..3 {
        let start = text.len();
        text.push('.');
        let phase = ((elapsed / PULSE_SECONDS) - dot as f32 * 0.14).rem_euclid(1.0);
        let breath = if calm {
            1.0
        } else if phase < 0.3 {
            0.25 + 0.75 * (phase / 0.3)
        } else if phase < 0.6 {
            1.0 - 0.75 * ((phase - 0.3) / 0.3)
        } else {
            0.25
        };
        highlights.push((
            start..start + 1,
            gpui_kit::HighlightStyle {
                color: Some(lit.opacity(breath)),
                ..Default::default()
            },
        ));
    }
    gpui_kit::StyledText::new(SharedString::from(text)).with_highlights(highlights)
}

/// Sill's timeline measures: the node a step's mark sits in, the mark, the pip before a
/// disclosure's words, and the line a thought or a step reads at.
const TIMELINE_NODE: f32 = 18.0;
const TIMELINE_MARK: f32 = 10.0;
const PIP: f32 = 4.0;
const QUIET_TEXT: f32 = 12.0;
const QUIET_LINE: f32 = 19.5;

/// 0.25 to 1 and back once a `--motion-pulse`: the pip of something still happening.
fn pulse_now() -> f32 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let seconds = EPOCH.get_or_init(Instant::now).elapsed().as_secs_f32();
    let phase = (seconds / PULSE_SECONDS).fract();
    0.25 + 0.75 * (0.5 - 0.5 * (phase * std::f32::consts::TAU).cos())
}

/// One line of a timeline: a step in words, or the same finished step repeated in a row.
struct TimelineRow {
    said: String,
    mark: &'static str,
    repeats: usize,
    running: bool,
    failed: bool,
}

/// The quiet line a thought or a timeline opens from: a pip, its words, and a chevron that
/// turns over when it is open. No box: provenance, not a control competing with the answer.
fn quiet_head(
    key: SharedString,
    words: AnyElement,
    pip: Hsla,
    open: bool,
    hovered: bool,
    t: &SettingsTokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(key)
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .text_size(px(QUIET_TEXT))
        .text_color(if hovered { t.text_secondary } else { t.text_muted })
        .child(div().size(px(PIP)).flex_none().rounded(px(PIP)).bg(pip))
        .child(div().min_w_0().truncate().child(words))
        .child(chevron_glyph(open, if hovered { t.text_secondary } else { t.text_muted }))
}

/// Sill's 10 x 10 dp disclosure chevron: pointing down while closed, turned over to point up
/// while open.
fn chevron_glyph(expanded: bool, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 10.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut stroke = PathBuilder::stroke(unit * 1.4);
            let (ends, tip) = if expanded { (6.5, 3.5) } else { (3.5, 6.5) };
            stroke.move_to(at(2.0, ends));
            stroke.line_to(at(5.0, tip));
            stroke.line_to(at(8.0, ends));
            if let Ok(path) = stroke.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(10.0))
    .flex_none()
}

/// Opened AI Chat window handle, view entity, HWND, backdrop state, and
/// window-scoped bus subscriptions. Dropping unsubscribes immediately.
pub struct OpenedAsk {
    pub window: AnyWindowHandle,
    pub view: Entity<AskView>,
    pub hwnd: isize,
    pub backdrop_shown: bool,
    pub events: Option<Arc<AskEvents>>,
}

impl Drop for OpenedAsk {
    fn drop(&mut self) {
        if let Some(events) = self.events.take() {
            events.unsubscribe();
        }
    }
}

/// Computes portrait-safe [`WindowOptions`] for the AI Chat window.
pub fn ask_options(
    work_logical: (f64, f64),
    display_id: Option<gpui_kit::DisplayId>,
    cx: &App,
) -> WindowOptions {
    let (width, height) = fit(ASK_SIZE, work_logical, ASK_LEAST);
    let cap_w = (work_logical.0 * WORK_ROOM).max(1.0);
    let cap_h = (work_logical.1 * WORK_ROOM).max(1.0);
    let min_w = ASK_LEAST.0.min(cap_w);
    let min_h = ASK_LEAST.1.min(cap_h);

    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display_id,
            size(px(width as f32), px(height as f32)),
            cx,
        ))),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some(ASK_WINDOW_TITLE.into()),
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

/// Opens the standalone AI Chat window on the UI thread.
#[allow(clippy::too_many_arguments)]
pub fn open_ask_window(
    brain: Arc<dyn AskBrain>,
    look: Look,
    loaded: Loaded,
    work_logical: (f64, f64),
    display_id: Option<gpui_kit::DisplayId>,
    intent: AskOpen,
    events: Option<Arc<AskEvents>>,
    on_closed: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    cx: &mut App,
) -> Result<OpenedAsk, String> {
    let mut hwnd = 0isize;
    let face = theme::typeface(look.font, loaded);
    brain.ai_surface_opened(Surface::Chat);
    let view_brain = brain.clone();

    let (window, view) = gpui_kit::open_window(
        ask_options(work_logical, display_id, cx),
        cx,
        |window, cx| {
            hwnd = crate::ui::hwnd_of(window).unwrap_or(0);
            cx.new(|cx| {
                let mut view = AskView::new(view_brain, look, face, true, window, cx);
                view.set_loaded(loaded);
                if let Some(ev) = events {
                    view.set_events(ev);
                }
                view.apply_intent(intent, window, cx);
                view
            })
        },
    )
    .map_err(|e| e.to_string())?;

    if hwnd == 0 {
        return Err("GPUI's AI Chat window has no Win32 handle".to_string());
    }

    let mine = hwnd;
    if let Some(cb) = on_closed {
        view.update(cx, |view, _| {
            view.set_on_closed(Arc::new(move || cb(mine)));
        });
    }

    intercept_ask_keys(
        &view,
        move |window| crate::ui::hwnd_of(window) == Some(mine),
        cx,
    );

    flashrail_core::summon::apply_window_icon(hwnd);
    let backdrop_shown =
        flashrail_core::summon::apply_backdrop(hwnd, look.backdrop, look.tint_alpha, look.theme);
    if !backdrop_shown {
        view.update(cx, |view, cx| view.set_frosted(false, cx));
    }

    let weak_close = view.downgrade();
    let _ = window.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, move |window, cx| {
            guard("ask close", || {
                if let Some(view) = weak_close.upgrade() {
                    view.update(cx, |view, cx| view.will_close(window, cx));
                }
                true
            })
        })
    });

    let weak_appearance = view.downgrade();
    let appearance_sub = window
        .update(cx, |_, window, _| {
            window.observe_window_appearance(move |_, cx| {
                guard("ask window appearance", || {
                    let Some(view) = weak_appearance.upgrade() else {
                        return;
                    };
                    let theme_choice = view.read(cx).theme();
                    cx.spawn(async move |_: &mut gpui_kit::AsyncApp| {
                        polled("ask dark sheet", async move {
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

    Ok(OpenedAsk {
        window,
        view,
        hwnd,
        backdrop_shown,
        events: None,
    })
}

/// Attaches a window-scoped keystroke interceptor for [`AskView`].
pub fn intercept_ask_keys(
    view: &Entity<AskView>,
    ours: impl Fn(&Window) -> bool + 'static,
    cx: &mut App,
) {
    let weak = view.downgrade();
    let sub = cx.intercept_keystrokes(move |event, window, cx| {
        guard("ask keys", || {
            if !ours(window) {
                return;
            }
            let Some(view) = weak.upgrade() else {
                return;
            };
            let handled = view.update(cx, |view, cx| view.handle_keystroke(event, window, cx));
            if handled {
                cx.stop_propagation();
            }
        })
    });
    view.update(cx, |view, _| view.hold(sub));
}

enum QueuedAction {
    Ask(String, Vec<Attached>),
    New,
    Resume(String),
    Forget(String),
}

#[derive(Debug, Clone)]
enum Failed {
    Ask {
        text: String,
        attachments: Vec<Attached>,
    },
    FollowUp {
        text: String,
        attachments: Vec<Attached>,
    },
    Again,
    Edit,
}

enum RunningTurn {
    Ask {
        text: String,
        attachments: Vec<Attached>,
    },
    FollowUp {
        text: String,
        attachments: Vec<Attached>,
    },
    Again {
        conversation: String,
        kept_turns: Vec<Turn>,
    },
    Edit {
        conversation: String,
        from_last: usize,
        expected: String,
        edited: String,
        dropped_attachments: Vec<String>,
        replaces_many: bool,
        kept_turns: Vec<Turn>,
    },
}

pub(super) struct EditSubmit {
    pub(super) conversation: String,
    pub(super) from_last: usize,
    pub(super) expected: String,
    pub(super) edited: String,
    pub(super) dropped_attachments: Vec<String>,
    pub(super) replaces_many: bool,
    pub(super) kept_turns: Vec<Turn>,
}

/// The AI stream an embedded view hears itself, and the task that hands it over. Dropping it
/// unsubscribes from the bus at once.
struct Feed {
    events: Arc<AskEvents>,
    _bridge: gpui_kit::Task<()>,
}

impl Feed {
    /// Hands everything `events` hears to the view, in order, until the view is gone or the
    /// feed is dropped.
    fn bridge(events: Arc<AskEvents>, cx: &mut Context<AskView>) -> Feed {
        let heard = events.clone();
        let bridge = cx.spawn(async move |view, cx| {
            polled("the launcher's answer feed", async move {
                while heard.changed().await {
                    let changes = heard.take();
                    if changes.is_empty() {
                        continue;
                    }
                    if view
                        .update(cx, |view, cx| view.apply_changes(changes, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .await
        });
        Feed {
            events,
            _bridge: bridge,
        }
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.events.unsubscribe();
    }
}

/// Standalone native GPUI AI Chat & Conversations view.
pub struct AskView {
    brain: Arc<dyn AskBrain>,
    look: Look,
    face: Typeface,
    loaded: Loaded,
    frosted: bool,
    tokens: SettingsTokens,

    pub ready: Ready,
    /// What AI Chat has cost, for the rail's foot.
    pub spending: Spending,
    spending_asked: bool,
    ready_loaded: bool,
    load_gen: u64,
    events: Option<Arc<AskEvents>>,
    pub shown_chat: Option<String>,
    last_turn_seen: Option<u64>,
    in_flight_token: Option<u64>,
    in_flight_turn: bool,
    queued_action: Option<(QueuedAction, u64)>,
    failed: Option<Failed>,
    running_turn: Option<RunningTurn>,
    pub turn_notes: Vec<String>,
    pending_effort: Option<Effort>,
    pending_effort_chat: Option<String>,
    effort_in_flight: bool,
    effort_waiting_next_turn: bool,
    editor: Option<Editor>,
    editor_draft: Option<EditorDraft>,
    pending_reopen_editor: Option<ReopenEditor>,
    pub turns: Vec<Turn>,
    pub spent: Spent,
    pub conversations: Vec<Summary>,
    /// When the list arrived, in seconds since the Unix epoch: each row's age is from then.
    conversations_at: i64,
    pub streaming: bool,
    pub streaming_parts: Vec<Part>,
    thinking_started_at: Option<Instant>,
    pub error: Option<String>,
    pub error_retryable: bool,
    error_from_turn: Option<String>,
    pub last_prompt: Option<(String, Vec<Attached>)>,

    /// Pending approval card + settle timestamp (700 ms guard against stray Enter).
    pub asking: Option<Asking>,
    approval_shown_at: Option<Instant>,
    saw_live_asking: bool,

    pub sidebar_open: bool,
    sidebar_filter: Entity<InputState>,
    sidebar_query: String,
    sidebar_selected: Option<String>,
    armed_delete: Option<String>,
    row_menu: Option<RowMenu>,
    rename: Option<Rename>,

    composer: Entity<TextareaState>,
    pub attachments: Vec<Attached>,

    transcript_scroll: ScrollHandle,
    sidebar_scroll: ScrollHandle,

    /// Expanded thinking disclosure keys (`(turn_index_or_max_for_live, part_index)`).
    expanded_thinking: HashSet<(usize, usize)>,
    /// Recently copied key (`"code:..."` or `"turn:..."`) + expiry.
    copied_key: Option<(String, Instant)>,

    hovered: Option<SharedString>,
    hovered_turn: Option<usize>,

    /// Sill's orb: the hero an empty chat opens with, and the face of a turn in flight.
    orb: std::cell::RefCell<orb::Face>,
    /// Whether the orb was drawn in the frame being built, so a face no longer shown lets go.
    orb_shown: std::cell::Cell<bool>,
    placeholder_said: &'static str,
    forget_armings: u64,
    /// The openers' glyphs and the provider's mark, drawn once per size and ink.
    icons: std::cell::RefCell<crate::ui::icons::Icons>,
    /// Windows' "Animation effects" is off: the orb is one still picture.
    reduce_motion: bool,
    window_active: bool,
    scale: f32,

    closed: bool,
    on_closed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Drawn inside the launcher as its answer: the transcript alone, hearing the stream itself.
    embedded: bool,
    /// The launcher holding an embedded view is on screen; its orb stays still while hidden.
    shown: bool,
    feed: Option<Feed>,
    picker: Option<Picker>,
    picker_return_focus: Option<FocusHandle>,
    picker_focus_sub: Option<Subscription>,
    pasted: Option<Pasted>,
    key_rounds: u64,
    replace_armings: u64,
    banner_focus: Vec<FocusHandle>,
    banner_cause: Option<(Option<String>, bool, Option<Health>)>,
    fix_focus: Option<String>,
    focus_composer_soon: bool,
    turn_started_at: i64,
    wait_to_switch: bool,
    refused: Option<String>,
    tip: Option<(TipOn, u64, bool)>,
    tip_rests: u64,
    chip_focus: FocusHandle,
    tally_focus: FocusHandle,
    /// Shows the tally's card whatever the pointer does, for the shots.
    pub tally_card_forced: bool,
    chip_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    capsule_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    tally_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    fix_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    again_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    transcript_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    editor_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    row_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    more_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    _subscriptions: Vec<Subscription>,
}

/// "Wait for the answer, then switch.", held for as long as the window.
fn wait_words() -> &'static str {
    static WAIT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    WAIT.get_or_init(words::wait_to_switch).as_str()
}

/// A canvas filling its parent that notes where the parent was laid out this frame.
fn noted(at: Rc<Cell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(move |bounds, _, _| at.set(Some(bounds)), |_, _, _, _| {})
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

/// A canvas filling a rail row that records its bounds by conversation id.
fn noted_row(
    map: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    id: String,
) -> impl IntoElement {
    canvas(
        move |bounds, _, _| {
            map.borrow_mut().insert(id.clone(), bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl AskView {
    pub fn new(
        brain: Arc<dyn AskBrain>,
        look: Look,
        face: Typeface,
        frosted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(brain, look, face, frosted, false, window, cx)
    }

    fn build(
        brain: Arc<dyn AskBrain>,
        look: Look,
        face: Typeface,
        frosted: bool,
        embedded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tokens = SettingsTokens::of(&look, frosted);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .soft_wrap(true)
                .placeholder("Ask anything...")
        });
        let sidebar_filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Find a conversation")
        });
        let filter_sub = cx.subscribe_in(
            &sidebar_filter,
            window,
            |view: &mut AskView, field, event: &InputEvent, _, cx| {
                guard("ask sidebar filter", || {
                    if matches!(event, InputEvent::Change) {
                        view.sidebar_query = field.read(cx).value().to_string();
                        view.sidebar_selected = None;
                        cx.notify();
                    }
                })
            },
        );
        let composer_sub = cx.subscribe_in(
            &composer,
            window,
            |_view: &mut AskView, _, event: &InputEvent, _, cx| {
                guard("ask composer change", || {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
            },
        );

        let activation_sub = cx.observe_window_activation(
            window,
            |view: &mut AskView, window, cx| {
                guard("ask window activation", || {
                    view.window_active = window.is_window_active();
                    view.keep_orb_moving(cx);
                    cx.notify();
                })
            },
        );

        let mut subscriptions = vec![filter_sub, composer_sub, activation_sub];
        if !embedded {
            let focus_lost_sub = cx.on_focus_lost(window, |view: &mut AskView, window, cx| {
                guard("ask focus lost", || {
                    if view.closed || view.embedded {
                        return;
                    }
                    if !view.has_focused_owner(window, cx) {
                        view.composer.update(cx, |input, cx| input.focus(window, cx));
                    }
                })
            });
            subscriptions.push(focus_lost_sub);
        }

        let mut view = Self {
            brain,
            look,
            face,
            loaded: Loaded::default(),
            frosted,
            tokens,
            ready: Ready {
                ready: false,
                id: String::new(),
                name: String::new(),
                model: String::new(),
                kind: String::new(),
                price: None,
                why_not: String::new(),
                ..Default::default()
            },
            spending: Spending::default(),
            spending_asked: false,
            ready_loaded: false,
            load_gen: 0,
            events: None,
            shown_chat: None,
            last_turn_seen: None,
            in_flight_token: None,
            in_flight_turn: false,
            queued_action: None,
            failed: None,
            running_turn: None,
            turn_notes: Vec::new(),
            pending_effort: None,
            pending_effort_chat: None,
            effort_in_flight: false,
            effort_waiting_next_turn: false,
            editor: None,
            editor_draft: None,
            pending_reopen_editor: None,
            turns: Vec::new(),
            spent: Spent::default(),
            conversations: Vec::new(),
            conversations_at: now_secs(),
            streaming: false,
            streaming_parts: Vec::new(),
            thinking_started_at: None,
            error: None,
            error_retryable: false,
            error_from_turn: None,
            last_prompt: None,
            asking: None,
            approval_shown_at: None,
            saw_live_asking: false,
            sidebar_open: !embedded,
            sidebar_filter,
            sidebar_query: String::new(),
            sidebar_selected: None,
            armed_delete: None,
            row_menu: None,
            rename: None,
            composer,
            attachments: Vec::new(),
            transcript_scroll: ScrollHandle::new(),
            sidebar_scroll: ScrollHandle::new(),
            expanded_thinking: HashSet::new(),
            copied_key: None,
            hovered: None,
            hovered_turn: None,
            orb: std::cell::RefCell::new(orb::Face::default()),
            orb_shown: std::cell::Cell::new(false),
            placeholder_said: "Ask anything...",
            forget_armings: 0,
            icons: std::cell::RefCell::new(crate::ui::icons::Icons::default()),
            reduce_motion: flashrail_core::session::read().reduce_motion,
            window_active: window.is_window_active(),
            scale: f32::from(window.scale_factor()),
            closed: false,
            on_closed: None,
            embedded,
            shown: true,
            feed: None,
            picker: None,
            picker_return_focus: None,
            picker_focus_sub: None,
            pasted: None,
            key_rounds: 0,
            replace_armings: 0,
            banner_focus: Vec::new(),
            banner_cause: None,
            fix_focus: None,
            focus_composer_soon: false,
            turn_started_at: 0,
            wait_to_switch: false,
            refused: None,
            tip: None,
            tip_rests: 0,
            chip_focus: cx.focus_handle(),
            tally_focus: cx.focus_handle(),
            tally_card_forced: false,
            chip_bounds: Rc::new(Cell::new(None)),
            capsule_bounds: Rc::new(Cell::new(None)),
            tally_bounds: Rc::new(Cell::new(None)),
            fix_bounds: Rc::new(Cell::new(None)),
            again_bounds: Rc::new(Cell::new(None)),
            transcript_bounds: Rc::new(Cell::new(None)),
            editor_bounds: Rc::new(Cell::new(None)),
            row_bounds: Rc::new(RefCell::new(HashMap::new())),
            more_bounds: Rc::new(RefCell::new(HashMap::new())),
            _subscriptions: subscriptions,
        };
        view.load_initial(cx);
        view
    }

    /// The transcript alone, for the launcher's answer: no titlebar, sidebar or composer, its
    /// questions handed over by [`Self::ask`] and [`Self::follow_up`]. It hears the AI stream
    /// itself for as long as it exists.
    pub fn embedded(
        brain: Arc<dyn AskBrain>,
        look: Look,
        face: Typeface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let events = brain.subscribe();
        let mut view = Self::build(brain, look, face, true, true, window, cx);
        if let Some(events) = events {
            view.events = Some(events.clone());
            view.feed = Some(Feed::bridge(events, cx));
        }
        view
    }

    pub fn set_loaded(&mut self, loaded: Loaded) {
        self.loaded = loaded;
    }

    pub fn set_events(&mut self, events: Arc<AskEvents>) {
        self.events = Some(events);
    }

    fn clear_stale_stream(&self) {
        if let Some(ev) = &self.events {
            ev.clear_stream();
        }
    }

    /// Clears queued stream events without touching `last_turn_seen`.
    pub fn clear_stale_stream_for_test(&self) {
        self.clear_stale_stream();
    }

    /// Turn index currently hovered in the transcript, if any.
    pub fn hovered_turn(&self) -> Option<usize> {
        self.hovered_turn
    }

    /// Notes received during the latest turn, shown beneath the answer.
    pub fn turn_notes(&self) -> &[String] {
        &self.turn_notes
    }

    /// Moves keyboard focus to the composer's model-and-effort chip.
    pub fn focus_chip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.chip_focus, cx);
    }

    /// The composer input entity, for IME tests.
    pub fn composer_input(&self) -> &Entity<TextareaState> {
        &self.composer
    }

    /// The active in-place editor input entity, for IME tests.
    pub fn editor_input(&self) -> Option<&Entity<TextareaState>> {
        self.editor.as_ref().map(|ed| &ed.state)
    }

    /// The conversation id currently highlighted by keyboard navigation in the rail.
    pub fn sidebar_selected_id(&self) -> Option<&str> {
        self.sidebar_selected.as_deref()
    }

    /// The element key currently marked hovered, for hover tests.
    pub fn hovered_key(&self) -> Option<&str> {
        self.hovered.as_deref()
    }

    /// Whether the rail's filter field has keyboard focus.
    pub(super) fn sidebar_filter_focused(&self, window: &Window, cx: &App) -> bool {
        self.sidebar_open
            && self
                .sidebar_filter
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    /// Whether the model picker or any focusable control inside it has keyboard focus.
    pub(super) fn picker_focused(&self, window: &Window, cx: &App) -> bool {
        self.picker.as_ref().is_some_and(|p| {
            p.focus.is_focused(window)
                || p.focus.contains_focused(window, cx)
                || p.search.read(cx).focus_handle(cx).is_focused(window)
        })
    }

    /// Whether any owned overlay or field (picker, row menu, rename, editor, rail filter) holds focus.
    pub(super) fn has_focused_owner(&self, window: &Window, cx: &App) -> bool {
        self.picker_focused(window, cx)
            || self.row_menu_focused(window, cx)
            || self.rename_focused(window, cx)
            || self.editor_focused(window, cx)
            || self.sidebar_filter_focused(window, cx)
    }

    fn is_live_focus_target(&self, handle: &FocusHandle, cx: &App) -> bool {
        if handle == &self.composer.read(cx).focus_handle(cx) {
            return true;
        }
        if self.sidebar_open && handle == &self.sidebar_filter.read(cx).focus_handle(cx) {
            return true;
        }
        if handle == &self.chip_focus {
            return true;
        }
        if !self.tally().is_empty() && handle == &self.tally_focus {
            return true;
        }
        let banner_buttons = self.banner().map_or(0, |b| b.buttons.len());
        if self
            .banner_focus
            .iter()
            .take(banner_buttons)
            .any(|h| h == handle)
        {
            return true;
        }
        if let Some(ed) = &self.editor {
            if handle == &ed.state.read(cx).focus_handle(cx) {
                return true;
            }
        }
        if let Some(ren) = &self.rename {
            if handle == &ren.state.read(cx).focus_handle(cx) {
                return true;
            }
        }
        false
    }

    /// Restores focus to `target` if its owner is still mounted, falling back to the composer.
    pub(super) fn restore_focus(
        &self,
        target: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = target.filter(|h| self.is_live_focus_target(h, cx)) {
            window.focus(&handle, cx);
        } else {
            self.composer.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Drops the open picker silently without moving focus.
    pub(super) fn drop_picker(&mut self) {
        self.picker = None;
        self.picker_focus_sub = None;
        self.picker_return_focus = None;
    }

    /// Opens the picker while recording which handle held focus before it opened, and closes
    /// it automatically when focus leaves it.
    pub(super) fn open_picker_remembering_focus(
        &mut self,
        from_capsule: bool,
        for_default: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = if let Some(menu) = self.row_menu.take() {
            menu.return_focus
        } else {
            window.focused(cx)
        };
        self.save_rename_no_focus(cx);
        self.open_picker(from_capsule, for_default, window, cx);
        if let Some(focus) = self.picker.as_ref().map(|p| p.focus.clone()) {
            self.picker_return_focus = prev;
            self.picker_focus_sub = Some(cx.on_focus_out(
                &focus,
                window,
                |view: &mut AskView, _, _, cx| {
                    guard("ask picker blur", || {
                        if view.picker.take().is_some() {
                            view.picker_focus_sub = None;
                            view.picker_return_focus = None;
                            cx.notify();
                        }
                    })
                },
            ));
        }
    }

    /// Toggles the picker while preserving the focus handle to return to on close.
    pub(super) fn toggle_picker_remembering_focus(
        &mut self,
        from_capsule: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picker.is_some() {
            self.close_picker_restoring_focus(window, cx);
        } else {
            self.open_picker_remembering_focus(from_capsule, false, window, cx);
        }
    }

    /// Closes the picker and hands focus back to what had it before opening (or the composer).
    pub(super) fn close_picker_restoring_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picker_focus_sub = None;
        let back = self.picker_return_focus.take();
        if self.picker.take().is_some() {
            self.restore_focus(back, window, cx);
            cx.notify();
        }
    }

    pub fn set_on_closed(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.on_closed = Some(cb);
    }

    pub fn hold(&mut self, sub: Subscription) {
        self._subscriptions.push(sub);
    }

    pub fn set_reduce_motion(&mut self, reduce: bool, cx: &mut Context<Self>) {
        if self.reduce_motion != reduce {
            self.reduce_motion = reduce;
            self.keep_orb_moving(cx);
            cx.notify();
        }
    }

    pub fn theme(&self) -> Theme {
        self.look.theme
    }

    /// How the orb moves now: a turn in flight churns, an empty chat drifts while its window is
    /// in front, and anything else holds one still picture. Still for somebody who asked for
    /// less motion or fewer effects, and in a launcher put away.
    pub fn orb_motion(&self) -> orb::Motion {
        let calm = self.reduce_motion
            || self.look.effects == flashrail_core::preferences::Effects::Reduced;
        if calm || self.closed || !self.shown {
            orb::Motion::Still
        } else if self.streaming {
            orb::Motion::Live
        } else if self.turns.is_empty() && self.ready.ready && self.window_active && !self.embedded
        {
            orb::Motion::Drift
        } else {
            orb::Motion::Still
        }
    }

    /// Where the light crossing a live label stands, in seconds into the turn, and whether it
    /// holds still: it moves only while the orb churns.
    fn sweep_clock(&self) -> (f32, bool) {
        let elapsed = self
            .thinking_started_at
            .map(|at| at.elapsed().as_secs_f32())
            .unwrap_or_else(|| self.orb.borrow().clock.time());
        (elapsed, self.orb_motion() != orb::Motion::Live)
    }

    /// The orb, `size` logical pixels across, in the theme's colours.
    fn render_orb(&self, size: f32) -> AnyElement {
        self.orb_shown.set(true);
        let colours = orb::Colours::of(theme::voice_palette(self.look.theme));
        let image = self
            .orb
            .borrow_mut()
            .current(orb::side(size, self.scale), colours);
        gpui_kit::img(image)
            .size(px(size))
            .flex_none()
            .into_any_element()
    }

    /// Starts the orb's ticker when it should move and nothing is redrawing it: one picture
    /// worked out on a background thread per [`orb::Motion::interval`], for as long as the
    /// motion holds. Ends on its own when the orb goes still, is no longer drawn, or the window
    /// closes.
    fn keep_orb_moving(&mut self, cx: &mut Context<Self>) {
        if self.orb_motion() == orb::Motion::Still {
            return;
        }
        {
            let mut face = self.orb.borrow_mut();
            if face.ticking || face.drawn().is_none() {
                return;
            }
            face.ticking = true;
        }
        cx.spawn(async move |view, cx| {
            polled("the AI chat's orb", async move {
                loop {
                    let Some(interval) = view
                        .update(cx, |view, _| view.orb_motion().interval())
                        .ok()
                        .flatten()
                    else {
                        break;
                    };
                    cx.background_executor().timer(interval).await;
                    let job = view
                        .update(cx, |view, _| {
                            let motion = view.orb_motion();
                            if motion == orb::Motion::Still {
                                return None;
                            }
                            let mut face = view.orb.borrow_mut();
                            let (side, colours) = face.drawn()?;
                            let (time, breathe) =
                                face.clock.advance(Instant::now(), motion);
                            Some((side, colours, time, breathe))
                        })
                        .ok()
                        .flatten();
                    let Some((side, colours, time, breathe)) = job else {
                        break;
                    };
                    let bgra = cx
                        .background_executor()
                        .spawn(async move { orb::paint(side, time, breathe, colours) })
                        .await;
                    let alive = view
                        .update(cx, |view, cx| {
                            view.orb.borrow_mut().take(side, colours, bgra);
                            cx.notify();
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
                let _ = view.update(cx, |view, cx| {
                    {
                        let mut face = view.orb.borrow_mut();
                        face.ticking = false;
                        face.clock.settle();
                    }
                    view.keep_orb_moving(cx);
                });
            })
            .await
        })
        .detach();
    }

    pub fn set_frosted(&mut self, frosted: bool, cx: &mut Context<Self>) {
        if self.frosted != frosted {
            self.frosted = frosted;
            self.tokens = SettingsTokens::of(&self.look, self.frosted);
            cx.notify();
        }
    }

    pub fn set_look(&mut self, look: Look, face: Typeface, cx: &mut Context<Self>) {
        self.look = look;
        self.face = face;
        self.tokens = SettingsTokens::of(&self.look, self.frosted);
        cx.notify();
    }

    /// Idempotent close teardown: refuses any pending approval card and notifies the shell. The
    /// launcher's answer refuses only the card it shows, stops hearing the stream at once and
    /// lets go of its orb; a turn still arriving finishes into the conversation's history.
    pub fn will_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.drop_picker();
        self.drop_row_menu();
        self.save_rename_no_focus(cx);
        self.drop_editor();
        if !self.embedded || self.asking.is_some() {
            self.brain.ai_refuse_pending();
        }
        if self.embedded {
            self.feed = None;
            let mut face = self.orb.borrow_mut();
            face.forget();
            for image in face.stale() {
                cx.drop_image(image, Some(window));
            }
        }
        if let Some(cb) = self.on_closed.take() {
            cb();
        }
    }

    /// The launcher holding this view was put away (`false`) or summoned again (`true`): the
    /// orb holds still while it is away, and a card still up counts its settle again from the
    /// summon, so an Enter meant for something else never allows it.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown && self.asking.is_some() {
            self.set_asking(self.asking.clone(), cx);
        }
        cx.notify();
    }

    /// Asks `question` as the first of a new conversation.
    pub fn ask(&mut self, question: String, cx: &mut Context<Self>) {
        self.start_new_and_ask(question, Vec::new(), cx);
        self.transcript_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Asks `question` next in this conversation. Refused (`false`) while an answer is still
    /// arriving, with nothing but spaces to ask, when it holds a key, or when whoever answers
    /// cannot; the last two say why ([`Self::refused`]) for the launcher's status line alone.
    pub fn follow_up(&mut self, question: &str, cx: &mut Context<Self>) -> bool {
        let question = question.trim();
        self.refused = None;
        if self.streaming || self.in_flight_turn || question.is_empty() {
            return false;
        }
        if let Some(screened) = recognize::screen(question) {
            self.refused = Some(screened.words);
            cx.notify();
            return false;
        }
        if self.ready_loaded && self.send_block() {
            self.refused = Some(self.block_sentence());
            cx.notify();
            return false;
        }
        self.send_question(question.to_string(), Vec::new(), cx);
        true
    }

    /// Why the last question handed over was not sent, when it was refused for what it held or
    /// for who would answer it.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// The conversation shown in this window, looked up by [`Self::shown_chat`].
    fn open_summary(&self) -> Option<&Summary> {
        let id = self.shown_chat.as_deref()?;
        self.conversations.iter().find(|summary| summary.id == id)
    }

    /// Whether whoever answers next cannot: the open conversation's standing, else the
    /// default's, else whether anything is set up at all.
    pub fn send_block(&self) -> bool {
        self.open_summary()
            .and_then(|summary| summary.who.as_ref())
            .map(|who| who.standing.blocks_send)
            .or(self.ready.standing.as_ref().map(|standing| standing.blocks_send))
            .unwrap_or(!self.ready.ready)
    }

    /// Whether the empty window shows how to set AI Chat up, in place of the health banner.
    pub(super) fn shows_setup(&self) -> bool {
        !self.embedded
            && self.ready_loaded
            && !self.ready.ready
            && self.turns.is_empty()
            && !self.streaming
    }

    /// The setup hero's words and buttons (the first primary), from the default's standing.
    pub fn setup_hero(&self) -> Option<Banner> {
        if !self.shows_setup() {
            return None;
        }
        Some(match &self.ready.standing {
            Some(standing) => standing_banner(standing),
            None => Banner {
                words: self.ready.why_not.clone(),
                buttons: vec![BannerButton {
                    label: "Open AI Settings".to_string(),
                    press: Press::Fix(FixAction::OpenSettings {
                        section: SETTINGS_KEYS.to_string(),
                    }),
                    enabled: true,
                }],
                glyph: None,
            },
        })
    }

    fn press_hero(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let press = self
            .setup_hero()
            .and_then(|hero| hero.buttons.into_iter().nth(at))
            .map(|button| button.press);
        if let Some(Press::Fix(action)) = press {
            self.run_fix(action, window, cx);
        }
        cx.notify();
    }

    /// What blocks sending, in the standing's own words.
    fn block_sentence(&self) -> String {
        self.open_summary()
            .and_then(|summary| summary.who.as_ref())
            .map(|who| who.standing.sentence.clone())
            .or_else(|| self.ready.standing.as_ref().map(|standing| standing.sentence.clone()))
            .unwrap_or_else(|| self.ready.why_not.clone())
    }

    /// The launcher's answer says why a question was not sent on its trouble line, with no Retry.
    fn refuse(&mut self, words: String, cx: &mut Context<Self>) {
        self.refused = Some(words.clone());
        self.error = Some(words);
        self.error_retryable = false;
        cx.notify();
    }

    /// Holds `question` back when it carries a key: nothing is sent or kept, and the banner (in
    /// the launcher, the trouble line) says so.
    fn screened(&mut self, question: &str, cx: &mut Context<Self>) -> bool {
        let Some(screened) = recognize::screen(question) else {
            return false;
        };
        if self.embedded {
            self.refuse(screened.words, cx);
        } else {
            let only_key = question.trim() == screened.key;
            self.show_screened(screened, only_key, cx);
        }
        true
    }

    fn show_screened(&mut self, screened: Screened, only_key: bool, cx: &mut Context<Self>) {
        let same = self.pasted.as_ref().is_some_and(|pasted| {
            pasted.screened.key == screened.key
                && matches!(
                    pasted.check,
                    standing::Check::Idle | standing::Check::Checking { .. }
                )
        });
        if !same {
            self.hold_pasted(screened, only_key);
        }
        cx.notify();
    }

    fn stop_in_flight(&self) {
        if let Some(token) = self.in_flight_token {
            self.brain.ai_stop_turn(token);
        } else {
            self.brain.ai_stop();
        }
    }

    /// Stops the answer arriving: what has arrived is kept. `false` with nothing arriving.
    pub fn stop(&mut self) -> bool {
        if self.streaming {
            self.stop_in_flight();
        }
        self.streaming
    }

    /// Answers the card up: allowed only once it has settled.
    pub fn decide(&mut self, allowed: bool, cx: &mut Context<Self>) {
        self.decide_approval(allowed, cx);
    }

    /// The words of the last answer, when there is one with any.
    pub fn answer_text(&self) -> Option<String> {
        self.turns
            .iter()
            .rev()
            .find(|turn| turn.role == "assistant" && !turn.text.trim().is_empty())
            .map(|turn| turn.text.clone())
    }

    /// The conversation this view's turns belong to, once the core has named it.
    pub fn conversation_id(&self) -> Option<String> {
        self.shown_chat.clone()
    }

    /// Scrolls the transcript `delta` logical pixels down (up when negative).
    pub fn scroll_by(&mut self, delta: f32, cx: &mut Context<Self>) {
        let now = (-f32::from(self.transcript_scroll.offset().y)).max(0.0);
        let most = f32::from(self.transcript_scroll.max_offset().y).max(0.0);
        let next = (now + delta).clamp(0.0, most);
        self.transcript_scroll.set_offset(point(px(0.0), px(-next)));
        cx.notify();
    }

    /// Applies an [`AskOpen`] routing intent when opening or refocusing the window.
    pub fn apply_intent(&mut self, intent: AskOpen, window: &mut Window, cx: &mut Context<Self>) {
        match intent {
            AskOpen::Default => {
                self.composer.update(cx, |input, cx| input.focus(window, cx));
            }
            AskOpen::Conversations => {
                self.sidebar_open = true;
                self.sidebar_filter
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            AskOpen::Resume(id) => {
                self.resume_conversation(id, cx);
                self.composer.update(cx, |input, cx| input.focus(window, cx));
            }
            AskOpen::Ask(question) => {
                if !question.trim().is_empty() {
                    self.start_new_and_ask(question, Vec::new(), cx);
                }
                self.composer.update(cx, |input, cx| input.focus(window, cx));
            }
        }
        cx.notify();
    }

    fn load_initial(&mut self, cx: &mut Context<Self>) {
        let gen = self.load_gen;
        let ready_ans = self.brain.ai_ready();
        let opened_ans = self.brain.ai_opened();
        let convs_ans = self.brain.ai_conversations();
        let out_ans = self.brain.ai_outstanding();
        cx.spawn(async move |view, cx| {
            polled("ask load initial", async move {
                let ready = ready_ans.await;
                let (opened_id, turns, spent) = opened_ans.await;
                let convs = convs_ans.await;
                let outstanding = out_ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.ready_loaded = true;
                    if let Ok(r) = ready {
                        view.ready = r;
                    }
                    if view.load_gen == gen {
                        if !view.streaming && view.turns.is_empty() && view.shown_chat.is_none() {
                            view.shown_chat = opened_id;
                            view.turns = turns;
                            view.spent = spent;
                        }
                        if !view.saw_live_asking && view.asking.is_none() {
                            if let Some(card) = outstanding {
                                view.set_asking(Some(card), cx);
                            }
                        }
                    }
                    if view.load_gen == gen || view.conversations.is_empty() {
                        view.take_conversations(convs);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Reads again who answers new chats and how that stands.
    fn refresh_ready(&mut self, cx: &mut Context<Self>) {
        let ready_ans = self.brain.ai_ready();
        cx.spawn(async move |view, cx| {
            polled("ask refresh ready", async move {
                if let Ok(r) = ready_ans.await {
                    let _ = view.update(cx, |view, cx| {
                        view.ready_loaded = true;
                        view.ready = r;
                        cx.notify();
                    });
                }
            })
            .await
        })
        .detach();
    }

    /// Reads again what AI Chat has cost.
    fn refresh_spending(&mut self, cx: &mut Context<Self>) {
        let spending_ans = self.brain.ai_spending();
        cx.spawn(async move |view, cx| {
            polled("ask refresh spending", async move {
                let spending = spending_ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.spending = spending;
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn refresh_conversations(&mut self, cx: &mut Context<Self>) {
        let convs_ans = self.brain.ai_conversations();
        cx.spawn(async move |view, cx| {
            polled("ask refresh conversations", async move {
                let convs = convs_ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.take_conversations(convs);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn is_near_bottom(&self) -> bool {
        let max_y = f32::from(self.transcript_scroll.max_offset().y);
        if max_y <= 0.0 {
            return true;
        }
        let offset_y = f32::from(self.transcript_scroll.offset().y);
        (max_y + offset_y) <= NEAR_BOTTOM_SLOP_PX
    }

    fn clear_pending_approval(&mut self) {
        if self.asking.take().is_some() {
            self.approval_shown_at = None;
            self.brain.ai_refuse_pending();
        }
    }

    fn take_conversations(&mut self, list: Vec<Summary>) {
        self.conversations = list;
        self.conversations_at = now_secs();
    }

    /// The rail's rows, pinned first then newest first: those whose title holds what the well says.
    fn filtered_conversations(&self) -> Vec<&Summary> {
        let needle = self.sidebar_query.trim().to_lowercase();
        let mut rows: Vec<&Summary> = self
            .conversations
            .iter()
            .filter(|c| needle.is_empty() || c.title.to_lowercase().contains(&needle))
            .collect();
        rows.sort_by_key(|c| (!c.pinned, c.age));
        rows
    }

    /// The rail's rows grouped under "Pinned" (when any are pinned) and then by calendar day,
    /// each carrying its position in [`Self::filtered_conversations`].
    fn rail_groups(&self) -> Vec<(&'static str, Vec<(usize, &Summary)>)> {
        let midnight = local_midnight();
        let mut pinned: Vec<(usize, &Summary)> = Vec::new();
        let mut by_day: Vec<(Day, Vec<(usize, &Summary)>)> = Vec::new();
        for (at, row) in self.filtered_conversations().into_iter().enumerate() {
            if row.pinned {
                pinned.push((at, row));
            } else {
                let day = Day::of(self.conversations_at - row.age, midnight);
                match by_day.last_mut() {
                    Some((last, rows)) if *last == day => rows.push((at, row)),
                    _ => by_day.push((day, vec![(at, row)])),
                }
            }
        }
        let mut groups: Vec<(&'static str, Vec<(usize, &Summary)>)> = Vec::new();
        if !pinned.is_empty() {
            groups.push(("Pinned", pinned));
        }
        for (day, rows) in by_day {
            groups.push((day.label(), rows));
        }
        groups
    }

    /// Child index of conversation `id` inside `ask-sidebar-list`, counting Pinned and day heads.
    pub(super) fn rail_list_index(&self, id: &str) -> Option<usize> {
        let mut idx = 0usize;
        for (_, rows) in self.rail_groups() {
            idx += 1;
            for (_, row) in rows {
                if row.id == id {
                    return Some(idx);
                }
                idx += 1;
            }
        }
        None
    }

    /// The rail as it reads: each group's label ("Pinned" then calendar days) and the titles under it.
    pub fn rail_days(&self) -> Vec<(&'static str, Vec<String>)> {
        self.rail_groups()
            .into_iter()
            .map(|(label, rows)| {
                (
                    label,
                    rows.into_iter().map(|(_, row)| row.title.clone()).collect(),
                )
            })
            .collect()
    }

    /// What the window is called: the shown conversation's title, or the window's own name.
    pub fn chat_title(&self) -> &str {
        self.open_summary()
            .filter(|c| !c.title.trim().is_empty())
            .map_or("AI Chat", |c| c.title.as_str())
    }

    /// The conversation whose bin has been pressed once and waits for the second press.
    pub fn forget_armed(&self) -> Option<&str> {
        self.armed_delete.as_deref()
    }

    /// Lets go of a bin pressed once, as Escape does; whether one was waiting.
    pub fn disarm_forget(&mut self) -> bool {
        self.armed_delete.take().is_some()
    }

    /// The bin's two presses: the first arms it for [`FORGET_ARMED`], the second forgets.
    pub fn press_bin(&mut self, id: String, cx: &mut Context<Self>) {
        if self.armed_delete.as_deref() == Some(id.as_str()) {
            self.forget_conversation(id, cx);
            return;
        }
        self.forget_armings = self.forget_armings.wrapping_add(1);
        let arming = self.forget_armings;
        self.armed_delete = Some(id);
        cx.notify();
        cx.spawn(async move |view, cx| {
            polled("ask forget disarm", async move {
                cx.background_executor().timer(FORGET_ARMED).await;
                let _ = view.update(cx, |view, cx| {
                    if view.forget_armings == arming && view.armed_delete.take().is_some() {
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn ime_composing(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self
            .composer
            .update(cx, |input, cx| input.marked_text_range(window, cx))
            .is_some()
        {
            return true;
        }
        if let Some(search) = self.picker.as_ref().map(|picker| picker.search.clone()) {
            if search
                .update(cx, |input, cx| input.marked_text_range(window, cx))
                .is_some()
            {
                return true;
            }
        }
        if let Some(editor) = self.editor.as_ref().map(|ed| ed.state.clone()) {
            if editor
                .update(cx, |input, cx| input.marked_text_range(window, cx))
                .is_some()
            {
                return true;
            }
        }
        if let Some(rename) = self.rename.as_ref().map(|ren| ren.state.clone()) {
            if rename
                .update(cx, |input, cx| input.marked_text_range(window, cx))
                .is_some()
            {
                return true;
            }
        }
        self.sidebar_filter
            .update(cx, |input, cx| input.marked_text_range(window, cx))
            .is_some()
    }

    /// Applies lossless ordered streaming events and coalesced preference updates. A change to
    /// the preferences or to the keys and what they know reads again who answers, how each
    /// conversation stands, what has been spent, and what the open picker offers.
    pub fn apply_changes(&mut self, changes: AskChanges, cx: &mut Context<Self>) {
        if let Some(preferences) = &changes.preferences {
            self.drop_kept_banner(Some(&preferences.ai.providers));
        }
        if changes.preferences.is_some() || changes.catalog.is_some() {
            self.refresh_ready(cx);
            if !self.embedded {
                self.refresh_conversations(cx);
                self.refresh_spending(cx);
                self.fetch_choices(cx);
            }
        }

        let near_bottom = self.is_near_bottom();
        let mut applied_stream = false;
        let mut turn_ended = false;
        for event in changes.stream {
            match event {
                AskStreamEvent::Turn(begun) => {
                    let prev_seen = self.last_turn_seen;
                    self.last_turn_seen = Some(begun.token);
                    self.close_editor_keeping_draft(cx);
                    if self.in_flight_token == Some(begun.token) {
                        self.shown_chat = Some(begun.conversation);
                    } else if self.streaming
                        && self.in_flight_token.is_some()
                        && prev_seen == self.in_flight_token
                    {
                        applied_stream = true;
                        self.close_live_thinking();
                        let parts = std::mem::take(&mut self.streaming_parts);
                        let whole: String = parts
                            .iter()
                            .filter_map(|p| match p {
                                Part::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect();
                        if !whole.is_empty() || !parts.is_empty() {
                            self.turns.push(Turn {
                                role: "assistant".into(),
                                text: whole,
                                attachments: Vec::new(),
                                parts,
                            });
                        }
                        self.streaming = false;
                        self.in_flight_token = None;
                        self.running_turn = None;
                        self.effort_waiting_next_turn = false;
                        self.expanded_thinking.retain(|(t, _)| *t != usize::MAX);
                        turn_ended = true;
                    }
                }
                AskStreamEvent::Thinking(piece) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    match self.streaming_parts.last_mut() {
                        Some(Part::Thinking { text, .. }) => text.push_str(&piece),
                        _ => {
                            self.thinking_started_at = Some(Instant::now());
                            let part_idx = self.streaming_parts.len();
                            self.streaming_parts.push(Part::Thinking {
                                text: piece,
                                ms: None,
                            });
                            self.expanded_thinking.insert((usize::MAX, part_idx));
                        }
                    }
                }
                AskStreamEvent::Thought(thought) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    self.close_live_thinking();
                    self.streaming_parts.push(Part::Thinking {
                        text: String::new(),
                        ms: Some(thought.ms),
                    });
                }
                AskStreamEvent::Noted(noted) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    self.turn_notes.push(noted.words);
                }
                AskStreamEvent::Using(step) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    self.close_live_thinking();
                    self.streaming_parts.push(Part::Step {
                        id: step.id,
                        tool: step.tool,
                        subject: step.subject,
                        ok: None,
                    });
                }
                AskStreamEvent::Used(used) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    for part in self.streaming_parts.iter_mut().rev() {
                        if let Part::Step { id, ok, .. } = part {
                            if *id == used.id {
                                *ok = Some(used.ok);
                                break;
                            }
                        }
                    }
                }
                AskStreamEvent::Said(piece) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    self.close_live_thinking();
                    match self.streaming_parts.last_mut() {
                        Some(Part::Text { text }) => text.push_str(&piece),
                        _ if piece.trim().is_empty() => {}
                        _ => self.streaming_parts.push(Part::Text { text: piece }),
                    }
                }
                AskStreamEvent::Done(finished) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    self.close_live_thinking();
                    let parts = std::mem::take(&mut self.streaming_parts);
                    let whole: String = parts
                        .iter()
                        .filter_map(|p| match p {
                            Part::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect();
                    if !whole.is_empty() || !parts.is_empty() {
                        self.turns.push(Turn {
                            role: "assistant".into(),
                            text: whole,
                            attachments: Vec::new(),
                            parts,
                        });
                    }
                    self.streaming = false;
                    self.in_flight_token = None;
                    self.effort_waiting_next_turn = false;
                    self.spent = finished.spent;
                    self.expanded_thinking.retain(|(t, _)| *t != usize::MAX);
                    let stopped_kept = words::stopped_kept();
                    let empty_kept = words::empty_kept();
                    match self.running_turn.take() {
                        Some(RunningTurn::Again {
                            conversation,
                            kept_turns,
                        }) => {
                            if self
                                .turn_notes
                                .iter()
                                .any(|note| note == &stopped_kept || note == &empty_kept)
                            {
                                self.turns = kept_turns;
                            }
                            self.reload_transcript_of(conversation, cx);
                        }
                        Some(RunningTurn::Edit {
                            conversation,
                            from_last,
                            expected,
                            edited,
                            dropped_attachments,
                            replaces_many,
                            kept_turns,
                        }) => {
                            let kept_reason = self
                                .turn_notes
                                .iter()
                                .find(|note| *note == &stopped_kept || *note == &empty_kept)
                                .cloned();
                            if let Some(reason) = kept_reason {
                                self.turns = kept_turns;
                                self.turn_notes
                                    .retain(|note| note != &stopped_kept && note != &empty_kept);
                                self.pending_reopen_editor = Some(ReopenEditor {
                                    conversation: conversation.clone(),
                                    from_last,
                                    expected,
                                    text: edited,
                                    error: Some(reason),
                                    dropped_attachments,
                                    replaces_many,
                                });
                            }
                            self.reload_transcript_of(conversation, cx);
                        }
                        Some(RunningTurn::Ask { .. } | RunningTurn::FollowUp { .. }) | None => {}
                    }
                    turn_ended = true;
                }
                AskStreamEvent::Failed(why) => {
                    if !self.is_our_stream() {
                        continue;
                    }
                    applied_stream = true;
                    self.close_live_thinking();
                    let parts = std::mem::take(&mut self.streaming_parts);
                    self.streaming = false;
                    self.in_flight_token = None;
                    self.effort_waiting_next_turn = false;
                    self.expanded_thinking.retain(|(t, _)| *t != usize::MAX);
                    self.apply_turn_failure(why, parts, cx);
                    turn_ended = true;
                }
                AskStreamEvent::Asking(card) => {
                    if card.is_some() && !self.streaming && self.in_flight_turn {
                        self.brain.ai_refuse_pending();
                        continue;
                    }
                    applied_stream = true;
                    self.saw_live_asking = true;
                    self.set_asking(card, cx);
                }
            }
        }

        if turn_ended {
            self.wait_to_switch = false;
            self.refresh_conversations(cx);
            if !self.embedded {
                self.refresh_spending(cx);
                self.fetch_choices(cx);
            }
        }
        if applied_stream && near_bottom {
            self.follow_the_answer();
        }
        cx.notify();
    }

    /// What a piece of a streaming answer does for a reader already at the bottom: keeps the
    /// newest line, and the orb working under it, in view.
    pub(crate) fn follow_the_answer(&self) {
        self.transcript_scroll.scroll_to_bottom();
    }

    fn close_live_thinking(&mut self) {
        if let Some(started) = self.thinking_started_at.take() {
            let elapsed = started.elapsed().as_millis() as u64;
            if let Some(Part::Thinking { ms, .. }) = self.streaming_parts.last_mut() {
                *ms = Some(elapsed);
            }
            // Auto-collapse live thinking once answer text or a tool step begins.
            self.expanded_thinking.retain(|(t, _)| *t != usize::MAX);
        }
    }

    fn set_asking(&mut self, card: Option<Asking>, cx: &mut Context<Self>) {
        self.asking = card;
        if self.asking.is_some() && self.picker.take().is_some() {
            self.picker_focus_sub = None;
            self.picker_return_focus = None;
            self.focus_composer_soon = true;
        }
        if self.asking.is_some() {
            self.approval_shown_at = Some(Instant::now());
            // Schedule repaint right after 350 ms settle window so Allow unlocks visually.
            cx.spawn(async move |view, cx| {
                polled("ask approval settle repaint", async move {
                    cx.background_executor()
                        .timer(APPROVAL_SETTLE + Duration::from_millis(15))
                        .await;
                    let _ = view.update(cx, |_, cx| cx.notify());
                })
                .await
            })
            .detach();
        } else {
            self.approval_shown_at = None;
        }
    }

    pub fn approval_settled(&self) -> bool {
        self.approval_shown_at
            .is_some_and(|at| at.elapsed() >= APPROVAL_SETTLE)
    }

    /// Forces the approval card into settled state immediately (for deterministic tests/shots).
    pub fn mark_approval_settled_for_test(&mut self) {
        if self.asking.is_some() {
            self.approval_shown_at = Some(Instant::now() - APPROVAL_SETTLE - Duration::from_millis(50));
        }
    }

    fn decide_approval(&mut self, allowed: bool, cx: &mut Context<Self>) {
        if allowed && !self.approval_settled() {
            return;
        }
        let Some(card) = self.asking.take() else {
            return;
        };
        self.approval_shown_at = None;
        self.brain.ai_decide(card.id, allowed);
        cx.notify();
    }

    fn is_our_stream(&self) -> bool {
        self.streaming
            && self.in_flight_token.is_some()
            && self.last_turn_seen == self.in_flight_token
    }

    fn apply_turn_failure(&mut self, why: String, parts: Vec<Part>, cx: &mut Context<Self>) {
        let deleted = why == words::chat_deleted();
        if deleted {
            self.shown_chat = None;
        }
        match self.running_turn.take() {
            Some(RunningTurn::Again {
                conversation,
                kept_turns,
            }) => {
                self.turns = kept_turns;
                self.failed = Some(Failed::Again);
                self.error_from_turn = Some(why.clone());
                self.error = Some(why);
                self.error_retryable = !deleted;
                if !deleted {
                    self.reload_transcript_of(conversation, cx);
                }
            }
            Some(RunningTurn::Edit {
                conversation,
                from_last,
                expected,
                edited,
                dropped_attachments,
                replaces_many,
                kept_turns,
            }) => {
                self.turns = kept_turns;
                self.failed = Some(Failed::Edit);
                if deleted {
                    self.error_from_turn = Some(why.clone());
                    self.error = Some(why);
                    self.error_retryable = false;
                } else {
                    self.error_from_turn = None;
                    self.error = None;
                    self.error_retryable = false;
                    self.pending_reopen_editor = Some(ReopenEditor {
                        conversation: conversation.clone(),
                        from_last,
                        expected,
                        text: edited,
                        error: Some(why),
                        dropped_attachments,
                        replaces_many,
                    });
                    self.reload_transcript_of(conversation, cx);
                }
            }
            Some(RunningTurn::Ask { text, attachments }) => {
                let whole: String = parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                if !whole.is_empty() || !parts.is_empty() {
                    self.turns.push(Turn {
                        role: "assistant".into(),
                        text: whole,
                        attachments: Vec::new(),
                        parts,
                    });
                }
                self.failed = Some(Failed::Ask { text, attachments });
                self.error_from_turn = Some(why.clone());
                self.error = Some(why);
                self.error_retryable = true;
            }
            Some(RunningTurn::FollowUp { text, attachments }) => {
                let whole: String = parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                if !whole.is_empty() || !parts.is_empty() {
                    self.turns.push(Turn {
                        role: "assistant".into(),
                        text: whole,
                        attachments: Vec::new(),
                        parts,
                    });
                }
                self.failed = Some(Failed::FollowUp { text, attachments });
                self.error_from_turn = Some(why.clone());
                self.error = Some(why);
                self.error_retryable = true;
            }
            None => {
                let whole: String = parts
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                if !whole.is_empty() || !parts.is_empty() {
                    self.turns.push(Turn {
                        role: "assistant".into(),
                        text: whole,
                        attachments: Vec::new(),
                        parts,
                    });
                }
                if self.error.is_none() {
                    self.error_from_turn = Some(why.clone());
                    self.error = Some(why);
                    self.error_retryable = true;
                }
            }
        }
    }

    fn reload_transcript_of(&mut self, conversation: String, cx: &mut Context<Self>) {
        let gen = self.load_gen;
        let read = self.brain.ai_transcript_of(conversation.clone());
        cx.spawn(async move |view, cx| {
            polled("ask reload transcript", async move {
                let res = read.await;
                let _ = view.update(cx, |view, cx| {
                    if view.load_gen != gen {
                        return;
                    }
                    if view.shown_chat.as_deref() != Some(conversation.as_str()) {
                        return;
                    }
                    if let Some((turns, spent)) = res {
                        view.turns = turns;
                        view.spent = spent;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn finish_in_flight_turn(
        &mut self,
        gen: u64,
        outcome: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        self.in_flight_turn = false;
        self.wait_to_switch = false;
        if let Some((action, qgen)) = self.queued_action.take() {
            if qgen == self.load_gen {
                self.clear_stale_stream();
                match action {
                    QueuedAction::Ask(q, att) => self.launch_new_ask(q, att, qgen, cx),
                    QueuedAction::New => self.launch_new_chat(cx),
                    QueuedAction::Resume(id) => self.launch_resume_conversation(id, qgen, cx),
                    QueuedAction::Forget(id) => self.launch_forget_conversation(id, cx),
                }
                cx.notify();
                return;
            }
        }
        if self.load_gen != gen {
            return;
        }
        if let Some(ev) = self.events.clone() {
            let pending = ev.take();
            if !pending.is_empty() {
                self.apply_changes(pending, cx);
            }
        }
        if let Err(why) = outcome {
            if self.streaming || self.running_turn.is_some() {
                self.close_live_thinking();
                let parts = std::mem::take(&mut self.streaming_parts);
                self.expanded_thinking.retain(|(t, _)| *t != usize::MAX);
                self.streaming = false;
                self.in_flight_token = None;
                self.effort_waiting_next_turn = false;
                self.apply_turn_failure(why, parts, cx);
            } else if self.error.is_none() && !matches!(self.failed, Some(Failed::Edit)) {
                self.error_from_turn = Some(why.clone());
                self.error = Some(why);
                self.error_retryable = true;
            }
        }
        cx.notify();
    }

    fn launch_new_chat(&mut self, cx: &mut Context<Self>) {
        self.shown_chat = None;
        let ans = self.brain.ai_new();
        cx.spawn(async move |view, cx| {
            polled("ask new chat", async move {
                ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.refresh_conversations(cx);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn launch_resume_conversation(&mut self, id: String, gen: u64, cx: &mut Context<Self>) {
        let ans = self.brain.ai_resume(id.clone());
        cx.spawn(async move |view, cx| {
            polled("ask resume conversation", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if view.load_gen != gen {
                        return;
                    }
                    match res {
                        Ok((turns, spent)) => {
                            view.shown_chat = Some(id);
                            view.turns = turns;
                            view.spent = spent;
                            view.refresh_conversations(cx);
                        }
                        Err(why) => {
                            if why == words::chat_deleted() {
                                view.shown_chat = None;
                            }
                            view.error = Some(why);
                            view.error_retryable = false;
                        }
                    }
                    view.transcript_scroll.scroll_to_bottom();
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn launch_forget_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        let ans = self.brain.ai_forget(id);
        cx.spawn(async move |view, cx| {
            polled("ask forget conversation", async move {
                let remaining = ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.take_conversations(remaining);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn launch_new_ask(
        &mut self,
        question: String,
        attachments: Vec<Attached>,
        gen: u64,
        cx: &mut Context<Self>,
    ) {
        self.shown_chat = None;
        self.drop_row_menu();
        self.save_rename_no_focus(cx);
        self.close_editor_keeping_draft(cx);
        self.turn_notes.clear();
        self.failed = None;
        let token = self.brain.ai_turn_token();
        self.in_flight_token = Some(token);
        self.streaming = true;
        self.in_flight_turn = true;
        self.turn_started_at = now_secs();
        self.running_turn = Some(RunningTurn::Ask {
            text: question.clone(),
            attachments: attachments.clone(),
        });
        let ans = self.brain.ai_ask(token, question, attachments);
        cx.spawn(async move |view, cx| {
            polled("ask new prompt", async move {
                let outcome = ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.finish_in_flight_turn(gen, outcome, cx);
                });
            })
            .await
        })
        .detach();
    }

    fn launch_follow_up(
        &mut self,
        conversation: String,
        question: String,
        attachments: Vec<Attached>,
        gen: u64,
        cx: &mut Context<Self>,
    ) {
        self.close_editor_keeping_draft(cx);
        self.turn_notes.clear();
        self.failed = None;
        let token = self.brain.ai_turn_token();
        self.in_flight_token = Some(token);
        self.streaming = true;
        self.in_flight_turn = true;
        self.turn_started_at = now_secs();
        self.running_turn = Some(RunningTurn::FollowUp {
            text: question.clone(),
            attachments: attachments.clone(),
        });
        let ans = self
            .brain
            .ai_follow_up(token, conversation, question, attachments);
        cx.spawn(async move |view, cx| {
            polled("ask follow up", async move {
                let outcome = ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.finish_in_flight_turn(gen, outcome, cx);
                });
            })
            .await
        })
        .detach();
    }

    fn launch_again(
        &mut self,
        conversation: String,
        kept_turns: Vec<Turn>,
        cx: &mut Context<Self>,
    ) {
        self.close_editor_keeping_draft(cx);
        self.load_gen = self.load_gen.wrapping_add(1);
        let gen = self.load_gen;
        self.error = None;
        self.error_retryable = false;
        self.turn_notes.clear();
        self.failed = None;
        self.streaming_parts.clear();
        self.clear_stale_stream();
        let token = self.brain.ai_turn_token();
        self.in_flight_token = Some(token);
        self.streaming = true;
        self.in_flight_turn = true;
        self.turn_started_at = now_secs();
        self.running_turn = Some(RunningTurn::Again {
            conversation: conversation.clone(),
            kept_turns,
        });
        let ans = self.brain.ai_again(token, conversation);
        cx.spawn(async move |view, cx| {
            polled("ask again", async move {
                let outcome = ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.finish_in_flight_turn(gen, outcome, cx);
                });
            })
            .await
        })
        .detach();
        self.transcript_scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn launch_edit(&mut self, submit: EditSubmit, cx: &mut Context<Self>) {
        self.load_gen = self.load_gen.wrapping_add(1);
        let gen = self.load_gen;
        self.error = None;
        self.error_retryable = false;
        self.turn_notes.clear();
        self.failed = None;
        self.streaming_parts.clear();
        self.clear_stale_stream();
        let token = self.brain.ai_turn_token();
        self.in_flight_token = Some(token);
        self.streaming = true;
        self.in_flight_turn = true;
        self.turn_started_at = now_secs();
        let conversation = submit.conversation;
        let from_last = submit.from_last;
        let expected = submit.expected;
        let edited = submit.edited;
        self.running_turn = Some(RunningTurn::Edit {
            conversation: conversation.clone(),
            from_last,
            expected: expected.clone(),
            edited: edited.clone(),
            dropped_attachments: submit.dropped_attachments,
            replaces_many: submit.replaces_many,
            kept_turns: submit.kept_turns,
        });
        let ans = self
            .brain
            .ai_edit(token, conversation, from_last, expected, edited);
        cx.spawn(async move |view, cx| {
            polled("ask edit", async move {
                let outcome = ans.await;
                let _ = view.update(cx, |view, cx| {
                    view.finish_in_flight_turn(gen, outcome, cx);
                });
            })
            .await
        })
        .detach();
        self.transcript_scroll.scroll_to_bottom();
        cx.notify();
    }

    fn start_new_and_ask(&mut self, question: String, attachments: Vec<Attached>, cx: &mut Context<Self>) {
        if self.screened(&question, cx) {
            return;
        }
        self.shown_chat = None;
        self.drop_row_menu();
        self.save_rename_no_focus(cx);
        self.close_editor_keeping_draft(cx);
        self.refused = None;
        self.pasted = None;
        self.load_gen = self.load_gen.wrapping_add(1);
        let gen = self.load_gen;
        self.clear_pending_approval();
        self.error = None;
        self.error_retryable = false;
        self.failed = None;
        self.turn_notes.clear();
        self.turns.clear();
        self.streaming_parts.clear();
        self.spent = Spent::default();
        self.turns.push(Turn {
            role: "user".into(),
            text: question.clone(),
            attachments: attachments.clone(),
            parts: Vec::new(),
        });
        self.last_prompt = Some((question.clone(), attachments.clone()));

        if self.in_flight_turn {
            self.stop_in_flight();
            self.streaming = false;
            self.in_flight_token = None;
            self.running_turn = None;
            self.clear_stale_stream();
            self.queued_action = Some((QueuedAction::Ask(question, attachments), gen));
        } else {
            if self.streaming {
                self.stop_in_flight();
            }
            self.clear_stale_stream();
            self.launch_new_ask(question, attachments, gen, cx);
        }
    }

    fn send_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.streaming || self.in_flight_turn {
            return;
        }
        let text = self.composer.read(cx).value().to_string();
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() && self.attachments.is_empty() {
            return;
        }
        if self.screened(&trimmed, cx) {
            return;
        }
        if self.send_block() {
            let first = self
                .banner()
                .and_then(|banner| banner.buttons.iter().position(|button| button.enabled));
            if let Some(handle) = first.and_then(|at| self.banner_focus.get(at)).cloned() {
                window.focus(&handle, cx);
            }
            return;
        }
        let attachments = std::mem::take(&mut self.attachments);
        self.composer
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.send_question(trimmed, attachments, cx);
    }

    /// Asks `question` with `attachments`: a new conversation when `shown_chat` is `None`,
    /// else a follow-up naming `shown_chat`.
    fn send_question(
        &mut self,
        question: String,
        attachments: Vec<Attached>,
        cx: &mut Context<Self>,
    ) {
        if self.screened(&question, cx) {
            return;
        }
        match self.shown_chat.clone() {
            None => self.start_new_and_ask(question, attachments, cx),
            Some(conversation) => {
                self.close_editor_keeping_draft(cx);
                self.refused = None;
                self.pasted = None;
                self.load_gen = self.load_gen.wrapping_add(1);
                let gen = self.load_gen;
                self.error = None;
                self.error_retryable = false;
                self.failed = None;
                self.turn_notes.clear();
                self.streaming_parts.clear();
                self.turns.push(Turn {
                    role: "user".into(),
                    text: question.clone(),
                    attachments: attachments.clone(),
                    parts: Vec::new(),
                });
                self.last_prompt = Some((question.clone(), attachments.clone()));
                self.clear_stale_stream();
                self.launch_follow_up(conversation, question, attachments, gen, cx);
            }
        }
        self.transcript_scroll.scroll_to_bottom();
        cx.notify();
    }

    fn start_new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_gen = self.load_gen.wrapping_add(1);
        let gen = self.load_gen;
        self.shown_chat = None;
        self.drop_picker();
        self.drop_row_menu();
        self.save_rename_no_focus(cx);
        self.drop_editor();
        self.clear_pending_approval();
        if self.streaming || self.in_flight_turn {
            self.stop_in_flight();
        }
        self.streaming = false;
        self.in_flight_token = None;
        self.running_turn = None;
        self.effort_waiting_next_turn = false;
        self.streaming_parts.clear();
        self.clear_stale_stream();
        self.turns.clear();
        self.turn_notes.clear();
        self.spent = Spent::default();
        self.error = None;
        self.error_retryable = false;
        self.failed = None;
        self.last_prompt = None;
        self.armed_delete = None;
        self.drop_kept_banner(None);
        if self.in_flight_turn {
            self.queued_action = Some((QueuedAction::New, gen));
        } else {
            self.queued_action = None;
            self.launch_new_chat(cx);
        }
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn resume_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        self.load_gen = self.load_gen.wrapping_add(1);
        let gen = self.load_gen;
        self.drop_row_menu();
        self.save_rename_no_focus(cx);
        self.drop_editor();
        self.clear_pending_approval();
        if self.streaming || self.in_flight_turn {
            self.stop_in_flight();
        }
        self.streaming = false;
        self.in_flight_token = None;
        self.running_turn = None;
        self.effort_waiting_next_turn = false;
        self.streaming_parts.clear();
        self.turn_notes.clear();
        self.clear_stale_stream();
        self.error = None;
        self.error_retryable = false;
        self.failed = None;
        self.last_prompt = None;
        self.armed_delete = None;
        self.drop_kept_banner(None);
        if self.in_flight_turn {
            self.queued_action = Some((QueuedAction::Resume(id), gen));
        } else {
            self.queued_action = None;
            self.launch_resume_conversation(id, gen, cx);
        }
        cx.notify();
    }

    fn forget_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        let was_open = self.shown_chat.as_deref() == Some(id.as_str());
        self.armed_delete = None;
        if self
            .row_menu
            .as_ref()
            .is_some_and(|m| m.conversation == id)
        {
            self.drop_row_menu();
        }
        if self
            .rename
            .as_ref()
            .is_some_and(|r| r.conversation == id)
        {
            self.discard_rename();
        }
        if self.sidebar_selected.as_deref() == Some(id.as_str()) {
            self.sidebar_selected = None;
        }
        if was_open {
            self.drop_kept_banner(None);
            self.load_gen = self.load_gen.wrapping_add(1);
            let gen = self.load_gen;
            self.shown_chat = None;
            self.drop_row_menu();
            self.save_rename_no_focus(cx);
            self.drop_editor();
            self.clear_pending_approval();
            if self.streaming || self.in_flight_turn {
                self.stop_in_flight();
            }
            self.streaming = false;
            self.in_flight_token = None;
            self.running_turn = None;
            self.effort_waiting_next_turn = false;
            self.streaming_parts.clear();
            self.turn_notes.clear();
            self.clear_stale_stream();
            self.turns.clear();
            self.spent = Spent::default();
            self.last_prompt = None;
            self.error = None;
            self.error_retryable = false;
            self.failed = None;
            if self.in_flight_turn {
                self.queued_action = Some((QueuedAction::Forget(id), gen));
                cx.notify();
                return;
            }
            self.queued_action = None;
        }
        self.launch_forget_conversation(id, cx);
        cx.notify();
    }

    fn run_again(&mut self, cx: &mut Context<Self>) {
        if self.streaming || self.in_flight_turn || self.send_block() {
            return;
        }
        let Some(conversation) = self.shown_chat.clone() else {
            return;
        };
        let Some(last_user) = self.turns.iter().rposition(|t| t.role == "user") else {
            return;
        };
        let kept_turns = self.turns.clone();
        self.turns.truncate(last_user + 1);
        self.launch_again(conversation, kept_turns, cx);
    }

    fn retry_last(&mut self, cx: &mut Context<Self>) {
        if self.streaming || self.in_flight_turn || self.send_block() {
            return;
        }
        let Some(failed) = self.failed.clone() else {
            return;
        };
        match failed {
            Failed::Edit => {}
            Failed::Again => self.run_again(cx),
            Failed::Ask { text, attachments } | Failed::FollowUp { text, attachments } => {
                let is_ask = matches!(self.failed, Some(Failed::Ask { .. }));
                let Some(conversation) = self.shown_chat.clone() else {
                    self.load_gen = self.load_gen.wrapping_add(1);
                    let gen = self.load_gen;
                    self.error = None;
                    self.error_retryable = false;
                    self.streaming_parts.clear();
                    self.clear_stale_stream();
                    if self.turns.last().is_none_or(|t| t.role != "user") {
                        self.turns.push(Turn {
                            role: "user".into(),
                            text: text.clone(),
                            attachments: attachments.clone(),
                            parts: Vec::new(),
                        });
                    }
                    self.launch_new_ask(text, attachments, gen, cx);
                    self.transcript_scroll.scroll_to_bottom();
                    cx.notify();
                    return;
                };
                let gen = self.load_gen;
                let read = self.brain.ai_transcript_of(conversation.clone());
                cx.spawn(async move |view, cx| {
                    polled("ask retry check", async move {
                        let stored = read.await;
                        let _ = view.update(cx, |view, cx| {
                            if view.load_gen != gen
                                || view.streaming
                                || view.in_flight_turn
                                || view.send_block()
                            {
                                return;
                            }
                            let ends_with_user = stored
                                .as_ref()
                                .is_some_and(|(turns, _)| {
                                    turns.last().is_some_and(|t| t.role == "user")
                                });
                            if ends_with_user {
                                let kept_turns = view.turns.clone();
                                view.launch_again(conversation, kept_turns, cx);
                            } else {
                                view.load_gen = view.load_gen.wrapping_add(1);
                                let next_gen = view.load_gen;
                                view.error = None;
                                view.error_retryable = false;
                                view.streaming_parts.clear();
                                view.clear_stale_stream();
                                if view.turns.last().is_none_or(|t| t.role != "user") {
                                    view.turns.push(Turn {
                                        role: "user".into(),
                                        text: text.clone(),
                                        attachments: attachments.clone(),
                                        parts: Vec::new(),
                                    });
                                }
                                if stored.is_none() && is_ask {
                                    view.launch_new_ask(text, attachments, next_gen, cx);
                                } else {
                                    view.launch_follow_up(
                                        conversation,
                                        text,
                                        attachments,
                                        next_gen,
                                        cx,
                                    );
                                }
                                view.transcript_scroll.scroll_to_bottom();
                                cx.notify();
                            }
                        });
                    })
                    .await
                })
                .detach();
            }
        }
    }

    fn copy_with_feedback(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        let expiry = Instant::now() + COPIED_FEEDBACK;
        self.copied_key = Some((key.clone(), expiry));
        cx.notify();
        cx.spawn(async move |view, cx| {
            polled("ask copy feedback clear", async move {
                cx.background_executor().timer(COPIED_FEEDBACK).await;
                let _ = view.update(cx, |view, cx| {
                    if view.copied_key.as_ref().is_some_and(|(k, _)| k == &key) {
                        view.copied_key = None;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn is_copied(&self, key: &str) -> bool {
        self.copied_key
            .as_ref()
            .is_some_and(|(k, until)| k == key && Instant::now() < *until)
    }

    fn is_hovered(&self, key: &str) -> bool {
        self.hovered.as_deref() == Some(key)
    }

    fn set_hovered(&mut self, key: SharedString, over: bool, cx: &mut Context<Self>) {
        let next = if over {
            Some(key)
        } else if self.hovered.as_ref() == Some(&key) {
            None
        } else {
            return;
        };
        if self.hovered != next {
            self.hovered = next;
            cx.notify();
        }
    }

    pub fn handle_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let plain = !mods.shift && !mods.control && !mods.alt && !mods.platform;

        // Step 1: Window chords act whatever is focused.
        if mods.control && !mods.alt && !mods.platform {
            match key {
                "n" | "N" => {
                    self.drop_picker();
                    self.drop_row_menu();
                    self.save_rename_no_focus(cx);
                    self.start_new_chat(window, cx);
                    return true;
                }
                "b" | "B" => {
                    self.toggle_sidebar(window, cx);
                    return true;
                }
                "w" | "W" => {
                    self.drop_picker();
                    self.drop_row_menu();
                    self.save_rename_no_focus(cx);
                    self.will_close(window, cx);
                    window.remove_window();
                    return true;
                }
                "," => {
                    self.close_picker_restoring_focus(window, cx);
                    self.close_row_menu(true, window, cx);
                    self.save_rename_no_focus(cx);
                    self.brain.open_settings(Some("ai".to_string()));
                    return true;
                }
                "m" | "M" if !mods.shift && !self.embedded => {
                    self.toggle_picker_remembering_focus(false, window, cx);
                    return true;
                }
                _ => {}
            }
        }

        // IME composition belongs to the active field (R-B33).
        if self.ime_composing(window, cx) {
            return false;
        }

        if plain && !self.embedded {
            if key == "f2" {
                if let Some(id) = self.row_chord_target(window, cx) {
                    self.start_rename(id, None, window, cx);
                }
                return true;
            }
            if matches!(key, "menu" | "contextmenu") {
                if let Some(id) = self.row_chord_target(window, cx) {
                    self.open_row_menu(id, None, None, true, window, cx);
                }
                return true;
            }
        }

        // Step 2: The focused owner handles its own keys, and only while it has focus.
        if self.picker_focused(window, cx) {
            return self.picker_key(event, window, cx).unwrap_or(false);
        }
        if self.row_menu_focused(window, cx) {
            return self.row_menu_key(event, window, cx);
        }
        if self.rename_focused(window, cx) {
            return self.rename_key(event, window, cx);
        }
        if self.editor_focused(window, cx) {
            return self.editor_key(event, window, cx);
        }
        if self.sidebar_filter_focused(window, cx) {
            match key {
                "down" | "arrowdown" if plain => {
                    let ids: Vec<String> = self
                        .filtered_conversations()
                        .into_iter()
                        .map(|c| c.id.clone())
                        .collect();
                    if !ids.is_empty() {
                        let next = match self
                            .sidebar_selected
                            .as_deref()
                            .and_then(|sel| ids.iter().position(|id| id == sel))
                        {
                            Some(i) => (i + 1).min(ids.len() - 1),
                            None => 0,
                        };
                        let id = ids[next].clone();
                        self.sidebar_selected = Some(id.clone());
                        if let Some(idx) = self.rail_list_index(&id) {
                            self.sidebar_scroll.scroll_to_item(idx);
                        }
                        cx.notify();
                    }
                    return true;
                }
                "up" | "arrowup" if plain => {
                    let ids: Vec<String> = self
                        .filtered_conversations()
                        .into_iter()
                        .map(|c| c.id.clone())
                        .collect();
                    if !ids.is_empty() {
                        let next = match self
                            .sidebar_selected
                            .as_deref()
                            .and_then(|sel| ids.iter().position(|id| id == sel))
                        {
                            Some(i) => i.saturating_sub(1),
                            None => ids.len() - 1,
                        };
                        let id = ids[next].clone();
                        self.sidebar_selected = Some(id.clone());
                        if let Some(idx) = self.rail_list_index(&id) {
                            self.sidebar_scroll.scroll_to_item(idx);
                        }
                        cx.notify();
                    }
                    return true;
                }
                "enter" if mods.control && !mods.shift && !mods.alt && !mods.platform => {
                    let target_id = {
                        let filtered = self.filtered_conversations();
                        self.sidebar_selected
                            .as_ref()
                            .filter(|sel| filtered.iter().any(|c| &c.id == *sel))
                            .cloned()
                    };
                    if let Some(id) = target_id {
                        self.fix_row(id, cx);
                        return true;
                    }
                }
                "enter" if plain => {
                    let target_id = {
                        let filtered = self.filtered_conversations();
                        self.sidebar_selected
                            .as_ref()
                            .filter(|sel| filtered.iter().any(|c| &c.id == *sel))
                            .cloned()
                            .or_else(|| filtered.first().map(|c| c.id.clone()))
                    };
                    if let Some(id) = target_id {
                        self.sidebar_selected = None;
                        self.resume_conversation(id, cx);
                        self.composer.update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                        return true;
                    }
                }
                "escape" if plain => {
                    if !self.sidebar_query.is_empty() {
                        self.sidebar_query.clear();
                        self.sidebar_selected = None;
                        self.sidebar_filter
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.notify();
                    } else {
                        self.sidebar_selected = None;
                        self.composer.update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }
                    return true;
                }
                _ => {}
            }
            return false;
        }
        if self.chip_focus.is_focused(window) && plain && matches!(key, "enter" | "space") {
            self.toggle_picker_remembering_focus(false, window, cx);
            return true;
        }
        if self.typed_on_banner(event, window, cx) {
            return true;
        }

        // Step 3: With focus in the composer or nowhere (no open owner focused):
        // approval card's Enter and Escape first, then composer.
        if self.asking.is_some() {
            if key == "escape" && plain {
                self.decide_approval(false, cx);
                return true;
            }
            if key == "enter" && plain {
                if !event.is_held && self.approval_settled() {
                    self.decide_approval(true, cx);
                }
                return true;
            }
        }

        if key == "escape" && plain {
            if self.stop() {
                return true;
            }
            if self.disarm_forget() || self.disarm_replace() {
                cx.notify();
                return true;
            }
            if self.editor.is_some() {
                self.cancel_editor(window, cx);
                return true;
            }
        }

        if self.composer.read(cx).focus_handle(cx).is_focused(window) {
            if key == "enter" && !mods.shift && !mods.alt {
                self.send_composer(window, cx);
                return true;
            }
            if matches!(key, "up" | "arrowup")
                && plain
                && !self.streaming
                && !self.in_flight_turn
                && self.composer.read(cx).value().is_empty()
                && self.turns.iter().any(|t| t.role == "user")
            {
                self.edit_last_message(window, cx);
                return true;
            }
        }

        false
    }

    /// Toggles the rail open or closed, closing transient overlays and saving any open rename.
    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_sidebar_focus = self.rename_focused(window, cx)
            || self.sidebar_filter_focused(window, cx)
            || self.rename.is_some();
        self.close_picker_restoring_focus(window, cx);
        self.close_row_menu(true, window, cx);
        self.save_rename_no_focus(cx);
        self.sidebar_open = !self.sidebar_open;
        if !self.sidebar_open
            && (had_sidebar_focus || self.sidebar_filter_focused(window, cx))
        {
            self.composer.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    /// Opens conversation `id` from its rail row's Fix (or Ctrl+Enter on the row): the keyboard
    /// goes to its banner's first button once it shows.
    fn fix_row(&mut self, id: String, cx: &mut Context<Self>) {
        self.sidebar_selected = None;
        self.fix_focus = Some(id.clone());
        self.resume_conversation(id, cx);
    }

    /// What the conversation has cost, as the tally reads it: the money in words, then the
    /// tokens, then how fast a model on this machine answered. Empty before anything was spent.
    pub fn tally(&self) -> Vec<String> {
        let s = self.spent;
        if s.answers == 0 && s.input == 0 && s.output == 0 {
            return Vec::new();
        }
        let mut parts = Vec::new();
        let money = words::spent_on(&s, self.answering_plan()).short;
        if !money.is_empty() {
            parts.push(money);
        }
        let total_tok = s.input + s.output;
        if total_tok >= 1000 {
            parts.push(format!("{:.1}k tokens", total_tok as f64 / 1000.0));
        } else if total_tok > 0 {
            parts.push(format!("{total_tok} tokens"));
        }
        if self.answers_locally() {
            if let Some(rate) = s.rate.filter(|rate| *rate >= 1.0) {
                parts.push(format!("{:.0} tok/s", rate));
            }
        }
        parts
    }

    /// The plan of the key answering this chat, which settles its "free plan or about 1¢" words.
    fn answering_plan(&self) -> PlanChoice {
        self.open_summary()
            .and_then(|summary| summary.who.as_ref())
            .map_or(PlanChoice::Unknown, |who| who.plan)
    }

    /// Whether the model answering runs on this PC or the network, so its speed is worth saying.
    fn answers_locally(&self) -> bool {
        self.open_summary()
            .and_then(|summary| summary.who.as_ref())
            .map_or(self.ready.kind == "local", |who| who.local)
    }

    /// The tally's card: what the conversation cost in full, how many tokens it used and what a
    /// token is, the model's price and, for a model on this machine, how fast it answered.
    pub fn tally_card(&self) -> Vec<String> {
        let s = self.spent;
        if s.answers == 0 {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let long = words::spent_on(&s, self.answering_plan()).long;
        if !long.is_empty() {
            lines.push(long);
        }
        let total = s.input + s.output;
        if total > 0 {
            lines.push(format!(
                "This chat used {} tokens. {}",
                grouped(total),
                TOKENS_ARE
            ));
        }
        let follows_default = self
            .open_summary()
            .and_then(|summary| summary.who.as_ref())
            .is_none_or(|who| who.follows_default);
        if let Some(price) = self.ready.price.filter(|_| follows_default) {
            lines.push(if s.free_plan > 0 {
                words::free_plan_rate(price)
            } else {
                words::rate_line(&self.ready.model, price)
            });
        }
        if let Some(rate) = s.rate.filter(|rate| *rate >= 1.0 && self.answers_locally()) {
            lines.push(words::speed(rate));
        }
        lines
    }

    /// Sill's bar: no band of its own, laid over the window so the rail's hairline runs to the
    /// top edge. The rail's toggle, the mark and what the window is called; then bar to drag
    /// by, who answers, and the window's own buttons at Windows' geometry.
    fn render_titlebar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;
        let maximized = window.is_maximized();
        let who = self
            .ready_loaded
            .then(|| div().flex_none().pl(px(8.0)).pr(px(8.0)).child(self.render_who(window, cx)));

        let cap_btn = |id: &'static str,
                       area: WindowControlArea,
                       kind: CaptionKind,
                       hover_bg: Hsla,
                       hover_fg: Hsla,
                       on_press: Box<dyn Fn(&mut AskView, &mut Window, &mut Context<AskView>)>| {
            let hovered = self.is_hovered(id);
            let key = SharedString::from(id);
            let fg = if hovered { hover_fg } else { t.text_secondary };
            div()
                .id(id)
                .w(px(CAPTION_BUTTON_WIDTH))
                .h_full()
                .window_control_area(area)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(hovered, |button| button.bg(hover_bg))
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("ask caption hover", || {
                        view.set_hovered(key.clone(), *over, cx);
                    })
                }))
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    guard("ask caption click", || on_press(view, window, cx))
                }))
                .child(caption_glyph(kind, fg))
        };

        let toggle_hovered = self.is_hovered("ask-sidebar-btn");

        let toggle_btn = div()
            .id("ask-sidebar-btn")
            .debug_selector(|| "ask-sidebar-btn".to_string())
            .size(px(28.0))
            .flex_none()
            .rounded(px(RAIL_RADIUS))
            .when(toggle_hovered, |button| button.bg(theme::fill_2(t.light)))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                guard("ask sidebar btn hover", || {
                    view.set_hovered(SharedString::from("ask-sidebar-btn"), *over, cx)
                })
            }))
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                guard("ask toggle sidebar", || {
                    view.toggle_sidebar(window, cx);
                })
            }))
            .child(sidebar_glyph(if toggle_hovered {
                t.text_primary
            } else {
                t.text_secondary
            }));

        let brand_mark = div()
            .size(px(BAR_MARK))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(crate::ui::launcher::mark_vector(t.text_secondary, BAR_MARK));

        let bar_left: AnyElement = if self.sidebar_open {
            // Keep the brand slot inside the rail (`SIDEBAR_WIDTH`) and start the
            // open conversation's title in the main pane right of the rail hairline
            // so long titles never cross the vertical divider.
            let conversation_title = if self.shown_chat.is_some() {
                self.chat_title().to_string()
            } else {
                String::new()
            };
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .child(
                    div()
                        .w(px(SIDEBAR_WIDTH))
                        .flex_none()
                        .h_full()
                        .pl(px(8.0))
                        .pr(px(12.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(toggle_btn)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .window_control_area(WindowControlArea::Drag)
                                .child(brand_mark)
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(META_TEXT))
                                        .text_color(t.text_secondary)
                                        .child("AI Chat"),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pl(px(16.0))
                        .pr(px(8.0))
                        .flex()
                        .items_center()
                        .window_control_area(WindowControlArea::Drag)
                        .child(
                            div()
                                .id("ask-title")
                                .debug_selector(|| "ask-title".to_string())
                                .min_w_0()
                                .truncate()
                                .text_size(px(META_TEXT))
                                .text_color(t.text_secondary)
                                .child(conversation_title),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .pl(px(8.0))
                .pr(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(toggle_btn)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .window_control_area(WindowControlArea::Drag)
                        .child(brand_mark)
                        .child(
                            div()
                                .id("ask-title")
                                .debug_selector(|| "ask-title".to_string())
                                .min_w_0()
                                .truncate()
                                .text_size(px(META_TEXT))
                                .text_color(t.text_secondary)
                                .child(self.chat_title().to_string()),
                        ),
                )
                .into_any_element()
        };

        div()
            .id("ask-bar")
            .debug_selector(|| "ask-bar".to_string())
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(CHAT_BAR))
            .flex()
            .items_center()
            .child(bar_left)
            .children(who)
            .child(
                div()
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(cap_btn(
                        "ask-cap-min",
                        WindowControlArea::Min,
                        CaptionKind::Minimize,
                        theme::fill_2(t.light),
                        t.text_primary,
                        Box::new(|_, window, _| window.minimize_window()),
                    ))
                    .child(cap_btn(
                        "ask-cap-max",
                        WindowControlArea::Max,
                        if maximized {
                            CaptionKind::Restore
                        } else {
                            CaptionKind::Maximize
                        },
                        theme::fill_2(t.light),
                        t.text_primary,
                        Box::new(|_, window, _| window.zoom_window()),
                    ))
                    .child(cap_btn(
                        "ask-cap-close",
                        WindowControlArea::Close,
                        CaptionKind::Close,
                        t.close_hover,
                        gpui_kit::rgb(0xFFFFFF).into(),
                        Box::new(|view, window, cx| {
                            view.will_close(window, cx);
                            window.remove_window();
                        }),
                    )),
            )
            .into_any_element()
    }

    /// Who answers what is asked next: the open conversation's answerer, else the default for
    /// new chats; its provider, its model's name and whether it works. Nothing while nothing is
    /// set up.
    /// Where the answer comes from, as the title capsule says it; empty for a key.
    pub fn place(&self) -> String {
        self.open_summary()
            .and_then(|summary| summary.who.as_ref())
            .map_or_else(|| where_from(&self.ready).to_string(), |who| who.place.clone())
    }

    fn answerer(&self) -> Option<(String, String, bool, String)> {
        if let Some(who) = self.open_summary().and_then(|summary| summary.who.as_ref()) {
            return Some((
                who.provider_id.clone(),
                who.model_name.clone(),
                who.standing.health == Health::Works,
                who.key.clone(),
            ));
        }
        if !self.ready.ready && self.ready.id.is_empty() {
            return None;
        }
        let model = if self.ready.model.is_empty() {
            self.ready.name.clone()
        } else {
            self.ready.model.clone()
        };
        let works = self
            .ready
            .standing
            .as_ref()
            .is_none_or(|standing| standing.health == Health::Works);
        Some((
            self.ready.id.clone(),
            model,
            works && self.ready.ready,
            self.ready.key.clone(),
        ))
    }

    /// The provider's mark `size` across in `ink`.
    fn ai_mark(&self, provider: &str, size: f32, ink: Hsla) -> impl IntoElement {
        let rgb = ink.to_rgb();
        let side = (size * self.scale.max(1.0)).round() as u32;
        let picture = self.icons.borrow_mut().ai_mark(
            provider,
            side,
            (
                (rgb.r * 255.0).round() as u8,
                (rgb.g * 255.0).round() as u8,
                (rgb.b * 255.0).round() as u8,
            ),
        );
        gpui_kit::img(picture).size(px(size)).flex_none()
    }

    /// Who answers, in the bar: the pip (the warning glyph when it does not work), the
    /// provider's mark, the model and where the answer comes from, on the glass every control
    /// that opens something is cut from. Pressing it opens the model picker under it.
    fn render_who(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        const KEY: &str = "ask-who";
        const TITLE_RESERVE: f32 = 340.0;
        const WHO_MIN_CAP: f32 = 160.0;
        let viewport_w = f32::from(window.viewport_size().width);
        let who_cap = if viewport_w > 0.0 {
            let base = (viewport_w - TITLE_RESERVE).max(WHO_MIN_CAP);
            let cap = if self.sidebar_open {
                let main_room =
                    (viewport_w - SIDEBAR_WIDTH - 3.0 * CAPTION_BUTTON_WIDTH - 24.0).max(80.0);
                base.min(main_room)
            } else {
                base
            };
            WHO_MAX.min(cap)
        } else {
            WHO_MAX
        };
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let glass = colours.glaze;
        let answerer = self.answerer();
        let ready = answerer.is_some();
        let hovered = self.is_hovered(KEY);
        let lit = if hovered { 1.0 } else { 0.0 };

        let mut content = div()
            .relative()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.0));
        if let Some((provider, model, works, key)) = answerer {
            let place = self.place();
            let pip = if works {
                Some(
                    div()
                        .size(px(WHO_PIP))
                        .flex_none()
                        .rounded(px(WHO_PIP))
                        .bg(t.text_secondary)
                        .into_any_element(),
                )
            } else {
                crate::ui::extension::icon::render_phosphor_mark(
                    "warning",
                    WHO_MARK,
                    t.text_secondary,
                    t.light,
                    &mut self.icons.borrow_mut(),
                )
            };
            content = content
                .children(pip)
                .child(self.ai_mark(&provider, WHO_MARK, t.text_primary))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .debug_selector(|| "ask-who-model".to_string())
                                .min_w_0()
                                .truncate()
                                .text_color(t.text_primary)
                                .child(model),
                        )
                        .when(!key.is_empty(), |cluster| {
                            cluster
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(1.0))
                                        .text_size(px(MICRO_TEXT))
                                        .text_color(t.text_muted)
                                        .child("\u{b7}"),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "ask-who-key".to_string())
                                        .flex_none()
                                        .max_w(px(WHO_KEY_MAX))
                                        .truncate()
                                        .text_size(px(MICRO_TEXT))
                                        .text_color(t.text_muted)
                                        .child(key),
                                )
                        }),
                )
                .when(!place.is_empty(), |content| {
                    content.child(
                        div()
                            .flex_none()
                            .text_size(px(MICRO_TEXT))
                            .text_color(t.text_muted)
                            .child(place),
                    )
                });
        } else {
            content = content.child(
                div()
                    .text_color(colours.matched)
                    .child("Set up AI Chat"),
            );
        }

        crate::ui::glaze::face(
            if ready { glass.control } else { glass.unset },
            WHO_HEIGHT,
            div(),
        )
        .id(KEY)
        .debug_selector(|| KEY.to_string())
        .relative()
        .h(px(WHO_HEIGHT))
        .max_w(px(who_cap))
        .px(px(12.0))
        .rounded(px(WHO_HEIGHT))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(META_TEXT))
        .text_color(if hovered { t.text_primary } else { t.text_secondary })
        .when(ready, |chip| {
            chip.shadow(vec![crate::ui::glaze::shadow(glass.edge, 0., 0., 0., 1., false)])
        })
        .when(self.window_active, |chip| {
            chip.child(glass.control_rim(WHO_HEIGHT, lit))
                .child(glass.control_spec(WHO_HEIGHT, who_cap, lit))
        })
        .role(Role::Button)
        .aria_label(words::chip_tooltip())
        .on_hover(cx.listener(|view, over: &bool, _, cx| {
            guard("ask who hover", || view.set_hovered(KEY.into(), *over, cx))
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _: &MouseDownEvent, window, cx| {
                guard("ask who picker", || {
                    cx.stop_propagation();
                    view.toggle_picker_remembering_focus(true, window, cx);
                })
            }),
        )
        .child(noted(self.capsule_bounds.clone()))
        .child(content)
        .into_any_element()
    }

    /// Sill's rail, on the window's own surface with a hairline beside it to the top edge: a
    /// well that narrows the list, a row that starts another conversation and wears its key,
    /// and the conversations by the day they were last spoken to, the open one marked.
    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let has_query = !self.sidebar_query.trim().is_empty();
        let finding = self.sidebar_filter.read(cx).focus_handle(cx).is_focused(window);
        let fresh_hovered = self.is_hovered("ask-new-chat");

        let mut list_items: Vec<AnyElement> = Vec::new();
        for (label, rows) in self.rail_groups() {
            list_items.push(rail_group_head(label, &t));
            for (at, row) in rows {
                list_items.push(self.render_rail_row(at, row, &colours, window, cx));
            }
        }

        let magnifier = crate::ui::extension::icon::render_phosphor_mark(
            "magnifying-glass",
            RAIL_GLYPH,
            t.text_muted,
            t.light,
            &mut self.icons.borrow_mut(),
        );
        let mut well_shadows = vec![crate::ui::glaze::shadow(
            theme::well(t.light),
            0.,
            theme::WELL.0,
            theme::WELL.1,
            0.,
            true,
        )];
        if finding {
            well_shadows.push(crate::ui::glaze::shadow(
                theme::hairline_strong(t.light),
                0.,
                0.,
                0.,
                1.,
                true,
            ));
        }

        div()
            .id("ask-sidebar")
            .debug_selector(|| "ask-sidebar".to_string())
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(theme::hairline(t.light))
            .pt(px(CHAT_BAR + 8.0))
            .px(px(8.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .id("ask-find")
                    .debug_selector(|| "ask-find".to_string())
                    .h(px(RAIL_CONTROL))
                    .w_full()
                    .flex_none()
                    .px(px(12.0))
                    .rounded(px(RAIL_RADIUS))
                    .bg(theme::fill_1(t.light))
                    .shadow(well_shadows)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .children(magnifier)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(META_TEXT))
                            .text_color(t.text_primary)
                            .child(Input::new(&self.sidebar_filter)),
                    ),
            )
            .child(
                div()
                    .id("ask-new-chat")
                    .debug_selector(|| "ask-new-chat".to_string())
                    .h(px(RAIL_CONTROL))
                    .w_full()
                    .flex_none()
                    .pl(px(12.0))
                    .pr(px(8.0))
                    .rounded(px(RAIL_RADIUS))
                    .when(fresh_hovered, |row| row.bg(theme::fill_1(t.light)))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .text_size(px(META_TEXT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("ask new chat hover", || {
                            view.set_hovered(SharedString::from("ask-new-chat"), *over, cx);
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("ask new chat click", || {
                            view.start_new_chat(window, cx);
                        })
                    }))
                    .child(
                        div()
                            .size(px(PLUS_TILE))
                            .flex_none()
                            .rounded(px(PLUS_TILE_RADIUS))
                            .bg(theme::fill_2(t.light))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(COMPOSER_TEXT))
                            .line_height(px(PLUS_TILE))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(t.text_secondary)
                            .child("+"),
                    )
                    .child(div().flex_1().min_w_0().truncate().child("New conversation"))
                    .child(self.quiet_keys(&["Ctrl", "N"])),
            )
            .child(
                div()
                    .id("ask-sidebar-list")
                    .debug_selector(|| "ask-sidebar-list".to_string())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.sidebar_scroll)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .when(list_items.is_empty(), |list| {
                        list.child(
                            div()
                                .id("ask-rail-empty")
                                .debug_selector(|| "ask-rail-empty".to_string())
                                .py(px(12.0))
                                .px(px(16.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(COMPOSER_TEXT))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text_secondary)
                                        .child(if has_query {
                                            "Nothing by that name"
                                        } else {
                                            "Nothing asked yet"
                                        }),
                                )
                                .when(!has_query, |empty| {
                                    empty.child(
                                        div()
                                            .text_size(px(META_TEXT))
                                            .text_color(t.text_muted)
                                            .child("Conversations you start are kept here."),
                                    )
                                }),
                        )
                    })
                    .children(list_items),
            )
            .when(!self.spending.rail_foot.is_empty(), |rail| {
                let foot_hovered = self.is_hovered("ask-rail-foot");
                rail.child(
                    div()
                        .id("ask-rail-foot")
                        .debug_selector(|| "ask-rail-foot".to_string())
                        .role(Role::Button)
                        .aria_label(self.spending.rail_foot.clone())
                        .h(px(RAIL_FOOT))
                        .w_full()
                        .flex_none()
                        .px(px(12.0))
                        .rounded(px(RAIL_RADIUS))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(MICRO_TEXT))
                        .text_color(if foot_hovered { t.text_secondary } else { t.text_muted })
                        .when(foot_hovered, |foot| foot.bg(theme::fill_1(t.light)))
                        .on_hover(cx.listener(|view, over: &bool, _, cx| {
                            guard("ask rail foot hover", || {
                                view.set_hovered(SharedString::from("ask-rail-foot"), *over, cx)
                            })
                        }))
                        .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                            guard("ask rail foot", || {
                                view.brain.open_settings(Some(SETTINGS_SPENDING.to_string()))
                            })
                        }))
                        .child(div().min_w_0().truncate().child(self.spending.rail_foot.clone())),
                )
            })
            .into_any_element()
    }

    /// One conversation in the rail: its title and how many answers it holds, the open one on
    /// the selection's fill, and a bin that shows under the pointer and forgets on its second
    /// press.
    fn render_rail_row(
        &self,
        at: usize,
        row: &Summary,
        colours: &crate::ui::launcher::RowColours,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let row_key = SharedString::from(format!("ask-conv-{}", row.id));
        let bin_key = SharedString::from(format!("ask-del-{}", row.id));
        let more_key = SharedString::from(format!("ask-more-{}", row.id));
        let hovered =
            self.is_hovered(&row_key) || self.is_hovered(&bin_key) || self.is_hovered(&more_key);
        let walked = self.sidebar_selected.as_deref() == Some(row.id.as_str());
        let armed = self.armed_delete.as_deref() == Some(row.id.as_str());
        let menu_here = self
            .row_menu
            .as_ref()
            .is_some_and(|m| m.conversation == row.id);
        let bin_hovered = self.is_hovered(&bin_key);
        let open = self.shown_chat.as_deref() == Some(row.id.as_str());
        let id = row.id.clone();
        let right_id = row.id.clone();
        let bin_id = row.id.clone();
        let title_id = row.id.clone();
        let renaming = self
            .rename
            .as_ref()
            .filter(|ren| ren.conversation == row.id);
        let bin_ink = if armed || bin_hovered {
            colours.danger_text
        } else {
            t.text_muted
        };
        let bin = crate::ui::extension::icon::render_phosphor_mark(
            "trash",
            BIN_GLYPH,
            bin_ink,
            t.light,
            &mut self.icons.borrow_mut(),
        );
        let selector = format!("ask-conv-{}", row.id);
        let second = row.who.as_ref().map(|who| {
            let works = who.standing.health == Health::Works;
            let mut line = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(MICRO_TEXT))
                .text_color(t.text_muted);
            if works {
                line = line
                    .child(self.ai_mark(&who.provider_id, CHIP_MARK, t.text_muted))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(div().min_w_0().truncate().child(who.line.clone()))
                            .when(!who.key.is_empty(), |cluster| {
                                let selector = format!("ask-conv-key-{}", row.id);
                                cluster
                                    .child(div().flex_none().child("\u{b7}"))
                                    .child(
                                        div()
                                            .debug_selector(move || selector.clone())
                                            .flex_none()
                                            .max_w(px(RAIL_KEY_MAX))
                                            .truncate()
                                            .child(who.key.clone()),
                                    )
                            }),
                    );
            } else {
                let fix_id = row.id.clone();
                let fix_key = SharedString::from(format!("ask-fix-{}", row.id));
                let fix_hovered = self.is_hovered(&fix_key);
                let tip = self
                    .tip_shown(TipOn::Fix(at))
                    .then(|| self.fix_bounds.get())
                    .flatten()
                    .map(|bounds| {
                        self.glass_card(vec![FIX_TIP.to_string()], "ask-fix-tip", bounds, false, window)
                    });
                line = line
                    .children(crate::ui::extension::icon::render_phosphor_mark(
                        "warning",
                        CHIP_MARK,
                        t.text_secondary,
                        t.light,
                        &mut self.icons.borrow_mut(),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text_secondary)
                            .child(who.standing.word.clone()),
                    )
                    .child(
                        div()
                            .id(fix_key.clone())
                            .debug_selector({
                                let selector = format!("ask-fix-{}", row.id);
                                move || selector.clone()
                            })
                            .role(Role::Button)
                            .aria_label(format!("Fix {}", row.title))
                            .h(px(FIX_HEIGHT))
                            .px(px(6.0))
                            .flex_none()
                            .rounded(px(RAIL_RADIUS))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .bg(if fix_hovered {
                                theme::fill_3(t.light)
                            } else {
                                theme::fill_2(t.light)
                            })
                            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                guard("ask fix hover", || {
                                    view.set_hovered(fix_key.clone(), *over, cx);
                                    view.tip_hovered(TipOn::Fix(at), *over, cx);
                                })
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                                    guard("ask fix press", || {
                                        cx.stop_propagation();
                                        view.hide_tip(cx);
                                        view.fix_row(fix_id.clone(), cx);
                                    })
                                }),
                            )
                            .relative()
                            .when(
                                self.tip.is_some_and(|(on, _, _)| on == TipOn::Fix(at)),
                                |fix| fix.child(noted(self.fix_bounds.clone())),
                            )
                            .child("Fix")
                            .children(tip),
                    );
            }
            line
        });

        div()
            .id(row_key.clone())
            .debug_selector(move || selector.clone())
            .relative()
            .w_full()
            .h(px(RAIL_ROW_TWO))
            .flex_none()
            .rounded(px(RAIL_RADIUS))
            .flex()
            .items_center()
            .map(|this| {
                if open {
                    this.bg(colours.selected)
                        .shadow(vec![crate::ui::glaze::shadow(colours.catch, 0., 1., 0., 0., true)])
                } else if hovered || walked {
                    this.bg(theme::fill_1(t.light))
                } else {
                    this
                }
            })
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                guard("ask conv hover", || {
                    view.set_hovered(row_key.clone(), *over, cx);
                })
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    guard("ask conv context menu", || {
                        cx.stop_propagation();
                        view.open_row_menu(
                            right_id.clone(),
                            None,
                            Some(event.position),
                            false,
                            window,
                            cx,
                        );
                    })
                }),
            )
            .child(noted_row(self.row_bounds.clone(), row.id.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(px(12.0))
                    .pr(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                            guard("ask resume conv", || {
                                view.sidebar_selected = None;
                                view.resume_conversation(id.clone(), cx);
                            })
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(if let Some(rename) = renaming {
                                        self.render_rename_field(rename, cx)
                                    } else {
                                        div()
                                            .debug_selector(move || {
                                                format!("ask-conv-title-{title_id}")
                                            })
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(META_TEXT))
                                            .text_color(if open || hovered || walked {
                                                t.text_primary
                                            } else {
                                                t.text_secondary
                                            })
                                            .child(row.title.clone())
                                            .into_any_element()
                                    })
                                    .when(renaming.is_none(), |title_row| {
                                        title_row
                                            .child(self.render_more_slot(
                                                &row.id,
                                                &row.title,
                                                row.replies,
                                                hovered,
                                                cx,
                                            ))
                                            .child(
                                                div()
                                                    .id(bin_key.clone())
                                                    .debug_selector({
                                                        let selector = format!("ask-del-{}", row.id);
                                                        move || selector.clone()
                                                    })
                                                    .w(px(BIN_WIDTH))
                                                    .h(px(20.0))
                                                    .flex_none()
                                                    .rounded(px(RAIL_RADIUS))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .opacity(if hovered || armed {
                                                        1.0
                                                    } else if menu_here {
                                                        0.65
                                                    } else {
                                                        0.0
                                                    })
                                                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                                        guard("ask bin hover", || {
                                                            view.set_hovered(bin_key.clone(), *over, cx);
                                                        })
                                                    }))
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                                                            guard("ask bin press", || {
                                                                cx.stop_propagation();
                                                                view.press_bin(bin_id.clone(), cx);
                                                            })
                                                        }),
                                                    )
                                                    .children(bin),
                                            )
                                    }),
                            )
                            .children(second),
                    ),
            )
            .into_any_element()
    }

    fn render_parts(
        &self,
        turn_key: usize,
        parts: &[Part],
        is_live: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = self.tokens;
        let mono_font = crate::ui::launcher::mono_font().family;
        let mut out = Vec::new();

        let mut part_idx = 0;
        while part_idx < parts.len() {
            let part = &parts[part_idx];
            match part {
                Part::Thinking { text, ms } => {
                    if text.is_empty() {
                        if let Some(duration) = ms {
                            if !self.embedded {
                                out.push(thought_line(turn_key, part_idx, *duration, &t));
                            }
                            part_idx += 1;
                            continue;
                        }
                    }
                    let thinking_now = is_live && ms.is_none();
                    let open = thinking_now
                        ^ self.expanded_thinking.contains(&(turn_key, part_idx));
                    let label = match ms {
                        _ if thinking_now => {
                            let (elapsed, calm) = self.sweep_clock();
                            swept_words("Thinking", elapsed, calm, t.text_muted, t.text_primary)
                                .into_any_element()
                        }
                        Some(d) => format!("Thought for {:.1} s", *d as f64 / 1000.0)
                            .into_any_element(),
                        None => "Thought about it".into_any_element(),
                    };
                    let btn_key = SharedString::from(format!("think-{turn_key}-{part_idx}"));
                    let hovered = self.is_hovered(&btn_key);
                    let pip = t
                        .accent
                        .opacity(if thinking_now { 0.7 * pulse_now() } else { 0.7 });
                    let toggle = (turn_key, part_idx);
                    out.push(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                quiet_head(
                                    btn_key.clone(),
                                    label.into_any_element(),
                                    pip,
                                    open,
                                    hovered,
                                    &t,
                                )
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("ask think hover", || {
                                        view.set_hovered(btn_key.clone(), *over, cx);
                                    })
                                }))
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("ask toggle thinking", || {
                                        if !view.expanded_thinking.remove(&toggle) {
                                            view.expanded_thinking.insert(toggle);
                                        }
                                        cx.notify();
                                    })
                                })),
                            )
                            .when(open, |this| {
                                this.child(
                                    div()
                                        .ml(px(4.0))
                                        .pl(px(12.0))
                                        .border_l_1()
                                        .border_color(t.section_border)
                                        .text_size(px(QUIET_TEXT))
                                        .line_height(px(QUIET_LINE))
                                        .text_color(t.text_muted)
                                        .child(text.clone()),
                                )
                            })
                            .into_any_element(),
                    );
                    part_idx += 1;
                }
                Part::Step { .. } => {
                    let first = part_idx;
                    let mut steps: Vec<(&str, &str, Option<bool>)> = Vec::new();
                    while let Some(Part::Step {
                        tool, subject, ok, ..
                    }) = parts.get(part_idx)
                    {
                        steps.push((tool.as_str(), subject.as_str(), *ok));
                        part_idx += 1;
                    }
                    out.push(self.render_timeline(turn_key, first, &steps, is_live, cx));
                }
                Part::Text { text } => {
                    for (blk_idx, block) in parse_blocks(text).into_iter().enumerate() {
                        out.push(self.render_md_block(
                            turn_key,
                            part_idx,
                            blk_idx,
                            block,
                            &mono_font,
                            cx,
                        ));
                    }
                    part_idx += 1;
                }
            }
        }
        out
    }

    /// Consecutive tool steps as Sill's timeline: a quiet head (what it looked at, or the first
    /// step and how many more when folded) and, when open, one sentence per step on a rail of
    /// marked nodes, repeats folded into a count.
    fn render_timeline(
        &self,
        turn_key: usize,
        first: usize,
        steps: &[(&str, &str, Option<bool>)],
        is_live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let running = |ok: Option<bool>| is_live && ok.is_none();
        let working = steps.iter().any(|(_, _, ok)| running(*ok));
        let toggle = (turn_key, first);
        let open = is_live ^ self.expanded_thinking.contains(&toggle);
        let heading = if open {
            if working {
                "Working".to_string()
            } else {
                "What it looked at".to_string()
            }
        } else {
            let lead = verbs::describe(steps[0].0, steps[0].1, false);
            if steps.len() == 1 {
                lead
            } else {
                format!("{lead} +{} more", steps.len() - 1)
            }
        };

        let mut rows: Vec<TimelineRow> = Vec::new();
        for (tool, subject, ok) in steps {
            let now = running(*ok);
            let said = verbs::describe(tool, subject, now);
            match rows.last_mut() {
                Some(last) if last.said == said && !last.running && !now => last.repeats += 1,
                _ => rows.push(TimelineRow {
                    said,
                    mark: verbs::verb_for(tool).mark,
                    repeats: 1,
                    running: now,
                    failed: *ok == Some(false),
                }),
            }
        }

        let key = SharedString::from(format!("steps-{turn_key}-{first}"));
        let hovered = self.is_hovered(&key);
        let pip = t
            .accent
            .opacity(if working { 0.7 * pulse_now() } else { 0.7 });
        let count = rows.len();
        let rail = |at: usize, mark: &'static str, now: bool, failed: bool| {
            let ink = if failed {
                t.warning_accent
            } else if now {
                t.accent.opacity(pulse_now())
            } else {
                t.text_secondary
            };
            let glyph = crate::ui::extension::icon::render_phosphor_mark(
                mark,
                TIMELINE_MARK,
                ink,
                t.light,
                &mut self.icons.borrow_mut(),
            );
            div()
                .w(px(TIMELINE_NODE))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .size(px(TIMELINE_NODE))
                        .flex_none()
                        .rounded(px(TIMELINE_NODE))
                        .bg(t.control_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(glyph),
                )
                .when(at + 1 < count, |rail| {
                    rail.child(div().flex_1().w(px(1.0)).min_h(px(8.0)).bg(t.section_border))
                })
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                quiet_head(key.clone(), heading.into_any_element(), pip, open, hovered, &t)
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("ask steps hover", || {
                            view.set_hovered(key.clone(), *over, cx);
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("ask toggle steps", || {
                            if !view.expanded_thinking.remove(&toggle) {
                                view.expanded_thinking.insert(toggle);
                            }
                            cx.notify();
                        })
                    })),
            )
            .when(open, |this| {
                this.child(div().flex().flex_col().children(rows.into_iter().enumerate().map(
                    |(
                        at,
                        TimelineRow {
                            said,
                            mark,
                            repeats,
                            running: now,
                            failed,
                        },
                    )| {
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(rail(at, mark, now, failed))
                            .child(
                                div()
                                    .pb(px(8.0))
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(4.0))
                                    .text_size(px(QUIET_TEXT))
                                    .line_height(px(TIMELINE_NODE))
                                    .text_color(if now { t.text_secondary } else { t.text_muted })
                                    .child(if repeats > 1 {
                                        format!("{said} x{repeats}")
                                    } else {
                                        said
                                    })
                                    .when(failed, |line| {
                                        line.child(
                                            div()
                                                .text_color(t.warning_text)
                                                .child("did not work"),
                                        )
                                    }),
                            )
                    },
                )))
            })
            .into_any_element()
    }

    pub fn open_markdown_link(&mut self, url: String, cx: &mut Context<Self>) {
        let answer = self.brain.open_url(url);
        cx.spawn(async move |view, cx| {
            polled("open ask markdown link", async move {
                if let Err(why) = answer.await {
                    let _ = view.update(cx, |view, cx| {
                        view.error = Some(why);
                        view.error_retryable = false;
                        cx.notify();
                    });
                }
            })
            .await
        })
        .detach();
    }

    fn render_md_block(
        &self,
        turn_key: usize,
        part_idx: usize,
        blk_idx: usize,
        block: MdBlock,
        mono_font: &SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let weak_view = cx.entity().downgrade();
        let on_link: LinkOpener = std::rc::Rc::new(move |url, _window, app| {
            let _ = weak_view.update(app, |view, cx| {
                view.open_markdown_link(url, cx);
            });
        });
        match block {
            MdBlock::Heading { level, text } => {
                let sz = match level {
                    1 => 17.0,
                    2 => 15.0,
                    _ => 13.5,
                };
                div()
                    .w_full()
                    .pt(px(4.0))
                    .child(render_heading_interactive(
                        SharedString::from(format!("ask-md-{turn_key}-{part_idx}-{blk_idx}-h")),
                        &text,
                        sz,
                        &t,
                        mono_font,
                        Some(on_link),
                    ))
                    .into_any_element()
            }
            MdBlock::Paragraph(text) => render_inline_interactive(
                SharedString::from(format!("ask-md-{turn_key}-{part_idx}-{blk_idx}-p")),
                &text,
                &t,
                mono_font,
                Some(on_link),
            ),
            MdBlock::BulletList(items) => div()
                .w_full()
                .pl(px(6.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(items.into_iter().enumerate().map(|(item_idx, item)| {
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .line_height(px(21.0))
                                .text_color(t.text_muted)
                                .child("•"),
                        )
                        .child(div().flex_1().min_w_0().child(render_inline_interactive(
                            SharedString::from(format!(
                                "ask-md-{turn_key}-{part_idx}-{blk_idx}-ul-{item_idx}"
                            )),
                            &item,
                            &t,
                            mono_font,
                            Some(on_link.clone()),
                        )))
                }))
                .into_any_element(),
            MdBlock::OrderedList(items) => div()
                .w_full()
                .pl(px(4.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(items.into_iter().enumerate().map(|(item_idx, (num, item))| {
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(px(21.0))
                                .text_color(t.text_muted)
                                .child(format!("{num}.")),
                        )
                        .child(div().flex_1().min_w_0().child(render_inline_interactive(
                            SharedString::from(format!(
                                "ask-md-{turn_key}-{part_idx}-{blk_idx}-ol-{item_idx}"
                            )),
                            &item,
                            &t,
                            mono_font,
                            Some(on_link.clone()),
                        )))
                }))
                .into_any_element(),
            MdBlock::Quote(text) => div()
                .w_full()
                .pl(px(12.0))
                .py(px(6.0))
                .border_l_2()
                .border_color(t.accent)
                .bg(t.section_bg)
                .rounded_r(px(6.0))
                .child(render_inline_muted_interactive(
                    SharedString::from(format!("ask-md-{turn_key}-{part_idx}-{blk_idx}-q")),
                    &text,
                    &t,
                    mono_font,
                    Some(on_link),
                ))
                .into_any_element(),
            MdBlock::Rule => div()
                .w_full()
                .my(px(4.0))
                .h(px(1.0))
                .bg(t.row_hairline)
                .into_any_element(),
            MdBlock::Table { headers, rows } => render_table_interactive(
                &format!("ask-md-{turn_key}-{part_idx}-{blk_idx}-tbl"),
                &headers,
                &rows,
                &t,
                Some(on_link),
            ),
            MdBlock::CodeBlock { lang, code } => {
                let copy_id = format!("code:{turn_key}:{part_idx}:{blk_idx}");
                let scroll_id = SharedString::from(format!("code-scroll-{turn_key}-{part_idx}-{blk_idx}"));
                let copied = self.is_copied(&copy_id);
                let btn_key = SharedString::from(copy_id.clone());
                let hovered = self.is_hovered(&btn_key);
                let code_to_copy = code.clone();
                let lang_label = if lang.is_empty() {
                    "code".to_string()
                } else {
                    lang
                };

                div()
                    .w_full()
                    .rounded(px(SECTION_RADIUS))
                    .bg(t.section_bg)
                    .border_1()
                    .border_color(t.section_border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(30.0))
                            .w_full()
                            .px(px(12.0))
                            .bg(t.control_bg)
                            .border_b_1()
                            .border_color(t.section_border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(t.text_muted)
                                    .child(lang_label),
                            )
                            .child(
                                div()
                                    .id(btn_key.clone())
                                    .h(px(20.0))
                                    .px(px(7.0))
                                    .rounded(px(4.0))
                                    .bg(if hovered {
                                        t.control_hover
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if copied {
                                        t.success_text
                                    } else {
                                        t.text_secondary
                                    })
                                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                        guard("ask code copy hover", || {
                                            view.set_hovered(btn_key.clone(), *over, cx);
                                        })
                                    }))
                                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                        guard("ask copy code block", || {
                                            view.copy_with_feedback(
                                                copy_id.clone(),
                                                code_to_copy.clone(),
                                                cx,
                                            );
                                        })
                                    }))
                                    .child(if copied { "Copied" } else { "Copy" }),
                            ),
                    )
                    .child(
                        div()
                            .id(scroll_id)
                            .w_full()
                            .overflow_x_scroll()
                            .p(px(12.0))
                            .font_family(mono_font.clone())
                            .text_size(px(12.0))
                            .line_height(px(18.5))
                            .text_color(t.text_primary)
                            .child(code),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_approval_card(&self, card: &Asking, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;
        let settled = self.approval_settled();
        let allow_hov = self.is_hovered("ask-approve-allow");
        let deny_hov = self.is_hovered("ask-approve-deny");

        div()
            .id("ask-approval-card")
            .debug_selector(|| "ask-approval-card".to_string())
            .w_full()
            .p(px(16.0))
            .rounded(px(10.0))
            .bg(t.section_bg)
            .border_1()
            .border_color(t.warning_accent)
            .shadow(vec![top_bevel_shadow(t.top_bevel)])
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_primary)
                            .child(card.title.clone()),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(t.warning_fill)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.warning_text)
                            .child("Approval required"),
                    ),
            )
            .when(!card.subject.is_empty(), |this| {
                this.child(
                    div()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(6.0))
                        .bg(t.control_bg)
                        .border_1()
                        .border_color(t.section_border)
                        .font_family(crate::ui::launcher::mono_font().family)
                        .text_size(px(12.0))
                        .text_color(t.text_primary)
                        .child(card.subject.clone()),
                )
            })
            .when(!card.touches.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.text_secondary)
                        .child(card.touches.clone()),
                )
            })
            .when_some(card.instead.clone(), |this, why| {
                this.child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(t.warning_fill)
                        .text_size(px(11.5))
                        .text_color(t.warning_text)
                        .child(why),
                )
            })
            .when_some(card.lasting.clone(), |this, note| {
                this.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.text_muted)
                        .child(note),
                )
            })
            .child(
                div()
                    .pt(px(4.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("ask-approve-deny")
                            .h(px(30.0))
                            .px(px(12.0))
                            .rounded(px(CONTROL_RADIUS))
                            .bg(if deny_hov {
                                t.control_hover
                            } else {
                                t.control_bg
                            })
                            .border_1()
                            .border_color(t.control_border)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                guard("ask deny hover", || {
                                    view.set_hovered(
                                        SharedString::from("ask-approve-deny"),
                                        *over,
                                        cx,
                                    );
                                })
                            }))
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("ask deny click", || view.decide_approval(false, cx))
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .child("Not now"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(t.text_muted)
                                    .child("Esc"),
                            ),
                    )
                    .child(
                        div()
                            .id("ask-approve-allow")
                            .h(px(30.0))
                            .px(px(14.0))
                            .rounded(px(CONTROL_RADIUS))
                            .bg(if !settled {
                                t.control_bg
                            } else if allow_hov {
                                t.accent
                            } else {
                                t.accent
                            })
                            .opacity(if settled { 1.0 } else { 0.55 })
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(settled, |el| el.cursor_pointer())
                            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                guard("ask allow hover", || {
                                    view.set_hovered(
                                        SharedString::from("ask-approve-allow"),
                                        *over,
                                        cx,
                                    );
                                })
                            }))
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("ask allow click", || view.decide_approval(true, cx))
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if settled {
                                        t.accent_text
                                    } else {
                                        t.text_muted
                                    })
                                    .child("Allow"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(if settled {
                                        t.accent_text
                                    } else {
                                        t.text_muted
                                    })
                                    .child("Enter"),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_hero(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;

        // Avoid flashing "Set up AI Chat" before initial readiness resolves.
        if !self.ready_loaded && !self.ready.ready {
            return div()
                .w_full()
                .max_w(px(READING_MAX_WIDTH))
                .mx_auto()
                .py(px(48.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .child(crate::ui::launcher::mark_vector(t.text_muted, 28.0))
                .into_any_element();
        }

        if let Some(setup) = self.setup_hero() {
            let buttons: Vec<AnyElement> = setup
                .buttons
                .iter()
                .enumerate()
                .map(|(at, button)| {
                    let key = SharedString::from(format!("ask-hero-btn-{at}"));
                    let hovered = self.is_hovered(&key);
                    let primary = at == 0;
                    div()
                        .id(("ask-hero-btn", at))
                        .debug_selector(move || format!("ask-hero-btn-{at}"))
                        .role(Role::Button)
                        .aria_label(button.label.clone())
                        .h(px(34.0))
                        .px(px(16.0))
                        .rounded(px(CONTROL_RADIUS))
                        .map(|this| {
                            if primary {
                                this.bg(t.accent)
                                    .opacity(if hovered { 0.92 } else { 1.0 })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.accent_text)
                            } else {
                                this.bg(if hovered {
                                    theme::fill_3(t.light)
                                } else {
                                    theme::fill_2(t.light)
                                })
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                            }
                        })
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("ask setup btn hover", || {
                                view.set_hovered(key.clone(), *over, cx);
                            })
                        }))
                        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                            guard("ask setup btn click", || view.press_hero(at, window, cx))
                        }))
                        .child(button.label.clone())
                        .into_any_element()
                })
                .collect();
            return div()
                .w_full()
                .max_w(px(READING_MAX_WIDTH))
                .mx_auto()
                .py(px(48.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.0))
                .child(crate::ui::launcher::mark_vector(t.text_secondary, 28.0))
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child("Set up AI Chat"),
                )
                .when(!setup.words.is_empty(), |hero| {
                    hero.child(
                        div()
                            .debug_selector(|| "ask-hero-words".to_string())
                            .max_w(px(420.0))
                            .text_center()
                            .text_size(px(13.0))
                            .line_height(px(20.0))
                            .text_color(t.text_secondary)
                            .child(setup.words.clone()),
                    )
                })
                .child(
                    div()
                        .mt(px(6.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .children(buttons),
                )
                .into_any_element();
        }

        let openers: Vec<AnyElement> = OPENERS
            .iter()
            .enumerate()
            .map(|(idx, (question, reaches, mark))| {
                let key = SharedString::from(format!("ask-opener-{idx}"));
                let hovered = self.is_hovered(&key);
                let question_text = (*question).to_string();
                let glyph = crate::ui::extension::icon::render_phosphor_mark(
                    mark,
                    OPENER_GLYPH,
                    if hovered { t.text_primary } else { t.text_secondary },
                    t.light,
                    &mut self.icons.borrow_mut(),
                );
                div()
                    .id(key.clone())
                    .debug_selector(move || format!("ask-opener-{idx}"))
                    .min_w_0()
                    .py(px(8.0))
                    .pl(px(8.0))
                    .pr(px(12.0))
                    .rounded(px(OPENER_RADIUS))
                    .bg(if hovered { t.control_hover } else { t.section_bg })
                    .border_1()
                    .border_color(t.section_border)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("ask opener hover", || {
                            view.set_hovered(key.clone(), *over, cx);
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        guard("ask opener click", || {
                            let text = question_text.clone();
                            view.composer.update(cx, |input, cx| {
                                input.set_value(text, window, cx);
                                input.focus(window, cx);
                            });
                            cx.notify();
                        })
                    }))
                    .child(
                        div()
                            .size(px(OPENER_TILE))
                            .flex_none()
                            .rounded(px(OPENER_TILE_RADIUS))
                            .bg(t.control_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(glyph),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(OPENER_QUESTION))
                                    .line_height(px(OPENER_QUESTION_LINE))
                                    .text_color(t.text_primary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(*question),
                            )
                            .child(
                                div()
                                    .text_size(px(OPENER_REACH))
                                    .line_height(px(OPENER_REACH_LINE))
                                    .text_color(t.text_muted)
                                    .child(*reaches),
                            ),
                    )
                    .into_any_element()
            })
            .collect();

        let mut iter = openers.into_iter();
        let top_row: Vec<AnyElement> = iter.by_ref().take(2).collect();
        let bot_row: Vec<AnyElement> = iter.collect();
        let who = if self.ready.model.is_empty() {
            self.ready.name.clone()
        } else {
            self.ready.model.clone()
        };
        let ink = t.text_primary.to_rgb();
        let provider_mark = self.icons.borrow_mut().ai_mark(
            &self.ready.id,
            18,
            (
                (ink.r * 255.0).round() as u8,
                (ink.g * 255.0).round() as u8,
                (ink.b * 255.0).round() as u8,
            ),
        );
        let row = |cells: Vec<AnyElement>| {
            div()
                .w_full()
                .flex()
                .gap(px(8.0))
                .children(cells.into_iter().map(|cell| div().flex_1().min_w_0().child(cell)))
        };

        div()
            .w_full()
            .max_w(px(READING_MAX_WIDTH))
            .mx_auto()
            .py(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(20.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(16.0))
                    .child(self.render_orb(orb::HERO))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .text_size(px(OPENING_TITLE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(gpui_kit::img(provider_mark).size(px(18.0)).flex_none())
                                    .child(format!("Ask {who} anything")),
                            )
                            .child(
                                div()
                                    .max_w(px(OPENING_BODY_WIDTH))
                                    .text_center()
                                    .text_size(px(OPENING_BODY))
                                    .line_height(px(OPENING_BODY_LINE))
                                    .text_color(t.text_secondary)
                                    .child(REACH),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .max_w(px(OPENING_GRID_WIDTH))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(row(top_row))
                    .child(row(bot_row)),
            )
            .into_any_element()
    }

    /// What the composer says while it is empty, as Sill's did: a card up is answered first,
    /// an answer on its way is waited for, and a chat with turns takes a follow-up.
    pub fn composer_placeholder(&self) -> &'static str {
        if self.asking.is_some() {
            "Answer above first..."
        } else if (self.streaming || self.in_flight_turn) && self.wait_to_switch {
            wait_words()
        } else if self.streaming || self.in_flight_turn {
            "Waiting for the answer..."
        } else if self.turns.is_empty() {
            "Ask anything..."
        } else {
            "Ask a follow-up..."
        }
    }

    /// What the composer was last told to show while it is empty.
    pub fn composer_says(&self) -> &'static str {
        self.placeholder_said
    }

    /// The words in the composer.
    pub fn composer_text(&self, cx: &App) -> String {
        self.composer.read(cx).value().to_string()
    }

    /// The byte range selected in the composer.
    pub fn composer_selection(&self, cx: &App) -> std::ops::Range<usize> {
        self.composer.read(cx).selected_range()
    }

    /// Whether the composer has the keyboard.
    pub fn composer_focused(&self, window: &Window, cx: &App) -> bool {
        self.composer.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Puts `text` in the composer and gives it the keyboard.
    pub fn compose(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |input, cx| {
            input.set_value(text.to_string(), window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// Sends what the composer holds, as Enter does.
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_composer(window, cx);
    }

    fn say_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.composer_placeholder();
        if self.placeholder_said != wanted {
            self.placeholder_said = wanted;
            self.composer
                .update(cx, |input, cx| input.set_placeholder(wanted, window, cx));
        }
    }

    /// Sill's paperclip: the file dialog, then [`Self::attach_paths`].
    fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            polled("ask pick attachments", async move {
                if let Ok(Ok(Some(paths))) = chosen.await {
                    let _ = view.update(cx, |view, cx| view.attach_paths(paths, cx));
                }
            })
            .await
        })
        .detach();
    }

    /// Each file read into something the model can take and carried with the next question;
    /// what cannot be taken is said on the trouble line, all of it at once.
    pub fn attach_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        let answers: Vec<_> = paths
            .into_iter()
            .map(|path| self.brain.ai_attach(path.to_string_lossy().into_owned()))
            .collect();
        cx.spawn(async move |view, cx| {
            polled("ask attach", async move {
                let mut refused = Vec::new();
                for answer in answers {
                    match answer.await {
                        Ok(attached) => {
                            let _ = view.update(cx, |view, cx| {
                                view.attachments.push(attached);
                                cx.notify();
                            });
                        }
                        Err(why) => refused.push(why),
                    }
                }
                if !refused.is_empty() {
                    let _ = view.update(cx, |view, cx| {
                        view.error = Some(refused.join(" "));
                        view.error_retryable = false;
                        cx.notify();
                    });
                }
            })
            .await
        })
        .detach();
    }

    /// Inner width of the composer's bottom row, derived from viewport width (R-B32).
    fn composer_row_width(&self, window: &Window) -> f32 {
        let viewport = f32::from(window.viewport_size().width);
        let column = if self.sidebar_open {
            (viewport - SIDEBAR_WIDTH).max(0.0)
        } else {
            viewport
        };
        (column - DOCK_SIDE * 2.0).min(READING_MAX_WIDTH) - 16.0
    }

    /// Sill's composer: one raised card holding what is carried, the words, and a row of the
    /// paperclip, who answers, what it has cost, the key that sends and the round button that
    /// sends or stops. The card is the window's one glazed object, lit only while the window is
    /// in front. Its face is laid over the window's own background, since a shadow here is drawn
    /// under the whole card rather than only outside it, and would darken a face it shows
    /// through.
    fn render_composer(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;
        let glass = theme::colours_of(&self.look).glaze;
        let row_w = self.composer_row_width(window);
        let show_tally = row_w >= COMPOSER_HIDE_TALLY_W;
        let tally_money_only = row_w < COMPOSER_MONEY_ONLY_W;
        let show_keycap = row_w >= COMPOSER_HIDE_KEYCAP_W;
        let show_keycap_word = row_w >= COMPOSER_DROP_SENDS_W;
        let focused = self.asking.is_none()
            && self.composer.read(cx).focus_handle(cx).is_focused(window);
        let has_text = !self.composer.read(cx).value().trim().is_empty();
        let can_send = !self.in_flight_turn
            && !self.send_block()
            && (has_text || !self.attachments.is_empty());
        let mut shadows = vec![
            crate::ui::glaze::shadow(glass.edge, 0., 0., 0., 1., false),
            crate::ui::glaze::shadow(
                hsla(0., 0., 0., theme::ELEVATION_2.2),
                0.,
                theme::ELEVATION_2.0,
                theme::ELEVATION_2.1,
                0.,
                false,
            ),
        ];
        if focused {
            shadows.push(crate::ui::glaze::shadow(theme::fill_2(t.light), 0., 0., 0., 1., true));
        }

        let carried: Vec<AnyElement> = self
            .attachments
            .iter()
            .enumerate()
            .map(|(i, att)| self.render_carried(i, att, cx))
            .collect();

        let face = (
            theme::over(glass.panel.0, t.window_bg),
            theme::over(glass.panel.1, t.window_bg),
        );
        let card = crate::ui::glaze::face(face, COMPOSER_RADIUS, div())
            .id("ask-composer")
            .debug_selector(|| "ask-composer".to_string())
            .relative()
            .w_full()
            .max_w(px(READING_MAX_WIDTH))
            .rounded(px(COMPOSER_RADIUS))
            .shadow(shadows)
            .when(self.window_active, |card| {
                card.child(glass.menu_rim(COMPOSER_RADIUS, COMPOSER_DEPTH))
                    .child(glass.menu_spec(COMPOSER_RADIUS, READING_MAX_WIDTH))
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_col()
                    .when(!carried.is_empty(), |card| {
                        card.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.0))
                                .px(px(12.0))
                                .pt(px(12.0))
                                .children(carried),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .min_h(px(COMPOSER_MIN))
                            .px(px(16.0))
                            .pt(px(12.0))
                            .pb(px(4.0))
                            .text_size(px(COMPOSER_TEXT))
                            .line_height(px(COMPOSER_LINE))
                            .text_color(t.text_primary)
                            .child(Textarea::new(&self.composer)),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .pt(px(4.0))
                            .pb(px(8.0))
                            .child(self.render_attach_button(cx))
                            .child(self.render_whom(window, cx))
                            .child(div().flex_1().min_w_0())
                            .when_some(
                                show_tally
                                    .then(|| self.render_tally(window, tally_money_only, cx))
                                    .flatten(),
                                |row, tally| row.child(tally),
                            )
                            .when(show_keycap, |row| {
                                row.child(self.render_send_key(show_keycap_word))
                            })
                            .child(if self.streaming {
                                self.render_stop_button(cx)
                            } else {
                                self.render_send_button(can_send, cx)
                            }),
                    ),
            );

        div()
            .w_full()
            .flex_none()
            .flex()
            .justify_center()
            .px(px(DOCK_SIDE))
            .pt(px(DOCK_TOP))
            .pb(px(DOCK_BOTTOM))
            .child(card)
            .into_any_element()
    }

    /// A round button of the composer's row: `ROUND` across, its glyph centred.
    fn round(&self, key: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
        div()
            .id(key)
            .debug_selector(move || key.to_string())
            .size(px(ROUND))
            .flex_none()
            .rounded(px(ROUND))
            .flex()
            .items_center()
            .justify_center()
    }

    fn render_attach_button(&self, cx: &mut Context<Self>) -> AnyElement {
        const KEY: &str = "ask-attach-btn";
        let t = self.tokens;
        let hovered = self.is_hovered(KEY);
        let glyph = crate::ui::extension::icon::render_phosphor_mark(
            "paperclip",
            ROUND_GLYPH,
            if hovered { t.text_primary } else { t.text_secondary },
            t.light,
            &mut self.icons.borrow_mut(),
        );
        self.round(KEY)
            .cursor_pointer()
            .when(hovered, |button| button.bg(theme::fill_2(t.light)))
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                guard("ask attach hover", || view.set_hovered(KEY.into(), *over, cx))
            }))
            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                guard("ask attach click", || view.pick_attachments(cx))
            }))
            .children(glyph)
            .into_any_element()
    }

    /// The shown effort level's word for this chat (or the default for new chats), empty when none.
    fn answerer_effort(&self) -> String {
        if let Some(who) = self.open_summary().and_then(|summary| summary.who.as_ref()) {
            return who.effort.clone();
        }
        self.ready.effort.clone()
    }

    /// What the composer's chip names: the model (and shown effort when offered), or what to do first.
    pub fn whom(&self) -> String {
        match self.answerer() {
            Some((_, model, _, _)) => chip_label(&model, &self.answerer_effort()),
            None if self.ready_loaded => "Set up AI Chat".to_string(),
            None => "Loading...".to_string(),
        }
    }

    /// Who answers, said where the question is typed: the provider's mark (the warning glyph
    /// when it does not work), the model and its shown effort level when offered, with no outline.
    fn render_whom(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        const KEY: &str = "ask-whom-chip";
        let t = self.tokens;
        let hovered = self.is_hovered(KEY);
        let focused = self.chip_focus.is_focused(window);
        let answerer = self.answerer();
        let ready = answerer.is_some();
        let ink = if (hovered || focused) && ready {
            t.text_primary
        } else {
            t.text_secondary
        };
        let (model, effort) = match &answerer {
            Some((_, model, _, _)) => (model.clone(), self.answerer_effort()),
            None if self.ready_loaded => ("Set up AI Chat".to_string(), String::new()),
            None => ("Loading...".to_string(), String::new()),
        };
        let mark = answerer.as_ref().and_then(|(provider, _, works, _)| {
            if *works {
                Some(self.ai_mark(provider, CHIP_MARK, ink).into_any_element())
            } else {
                crate::ui::extension::icon::render_phosphor_mark(
                    "warning",
                    CHIP_MARK,
                    t.text_secondary,
                    t.light,
                    &mut self.icons.borrow_mut(),
                )
            }
        });
        let tip = (self.tip_shown(TipOn::Chip) && self.picker.is_none())
            .then(|| self.chip_bounds.get())
            .flatten()
            .map(|bounds| {
                let says = if self.in_flight_turn || self.streaming {
                    "Change effort (model after answer)  Ctrl+M".to_string()
                } else {
                    words::chip_tooltip()
                };
                self.glass_card(vec![says], "ask-chip-tip", bounds, false, window)
            });
        chip(ChipView {
            key: KEY,
            model,
            effort,
            mark,
            tokens: &t,
            focus: &self.chip_focus,
            hovered,
            focused,
            ready,
            bounds_tracker: noted(self.chip_bounds.clone()).into_any_element(),
            tip,
        })
        .on_hover(cx.listener(|view, over: &bool, _, cx| {
            guard("ask whom hover", || {
                view.set_hovered(KEY.into(), *over, cx);
                view.tip_hovered(TipOn::Chip, *over, cx);
            })
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, _: &MouseDownEvent, window, cx| {
                guard("ask whom picker", || {
                    cx.stop_propagation();
                    view.hide_tip(cx);
                    view.toggle_picker_remembering_focus(false, window, cx);
                })
            }),
        )
        .into_any_element()
    }

    /// What the conversation has cost, at the far end of the row from the paperclip: the money
    /// first, the tokens quieter after it; its dot breathes while an answer is arriving. Resting
    /// on it, or reaching it with the keyboard, shows the whole account on the tooltip glass.
    fn render_tally(
        &self,
        window: &Window,
        money_only: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let parts = if money_only {
            if self.spent.answers == 0 && self.spent.input == 0 && self.spent.output == 0 {
                return None;
            }
            let money = words::spent_on(&self.spent, self.answering_plan()).short;
            if money.is_empty() {
                return None;
            }
            vec![money]
        } else {
            self.tally()
        };
        if parts.is_empty() {
            return None;
        }
        let t = self.tokens;
        let carded = self.tally_card_forced
            || self.tip_shown(TipOn::Tally)
            || self.tally_focus.is_focused(window);
        let card = carded
            .then(|| self.tally_bounds.get())
            .flatten()
            .map(|bounds| self.glass_card(self.tally_card(), "ask-tally-card", bounds, true, window));
        let mut pill = div()
            .id("ask-tally")
            .debug_selector(|| "ask-tally".to_string())
            .track_focus(&self.tally_focus)
            .tab_index(0)
            .relative()
            .h(px(CHIP_HEIGHT))
            .flex_none()
            .px(px(8.0))
            .rounded(px(CHIP_HEIGHT))
            .bg(theme::fill_1(t.light))
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(META_TEXT))
            .text_color(t.text_secondary)
            .whitespace_nowrap()
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                guard("ask tally hover", || view.tip_hovered(TipOn::Tally, *over, cx))
            }))
            .child(noted(self.tally_bounds.clone()))
            .child(
                div()
                    .size(px(TALLY_DOT))
                    .flex_none()
                    .rounded(px(TALLY_DOT))
                    .bg(t.text_secondary)
                    .opacity(if self.streaming { pulse_now() } else { 1.0 }),
            );
        for (at, part) in parts.into_iter().enumerate() {
            if at > 0 {
                pill = pill.child(div().opacity(0.5).child("·"));
                pill = pill.child(
                    div()
                        .debug_selector(|| "ask-tally-detail".to_string())
                        .text_color(t.text_muted)
                        .child(part),
                );
            } else {
                pill = pill.child(part);
            }
        }
        Some(pill.children(card).into_any_element())
    }

    /// The key that does the obvious thing now, in a keycap: Enter sends, or Esc stops.
    fn render_send_key(&self, show_word: bool) -> AnyElement {
        let t = self.tokens;
        let (key, does) = if self.streaming {
            ("Esc", "stops")
        } else {
            ("Enter", "sends")
        };
        div()
            .debug_selector(|| "ask-send-key".to_string())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .text_size(px(LABEL_TEXT))
            .text_color(t.text_muted)
            .child(self.quiet_keys(&[key]))
            .when(show_word, |row| {
                row.child(
                    div()
                        .debug_selector(|| "ask-send-key-word".to_string())
                        .child(does),
                )
            })
            .into_any_element()
    }

    /// Keys drawn as the launcher draws a hint's: Sill's small key, or on Spectral one quiet cap
    /// for the whole chord.
    fn quiet_keys(&self, keys: &[&str]) -> gpui_kit::Div {
        let keys: Vec<String> = keys.iter().map(|key| (*key).to_string()).collect();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .children(crate::ui::launcher::chord_caps(
                &keys,
                theme::colours_of(&self.look),
                crate::ui::launcher::CapSeat::Row,
            ))
    }

    /// Sends: the accent, round, an arrow up; nothing to send reads as nothing to press.
    fn render_send_button(&self, can_send: bool, cx: &mut Context<Self>) -> AnyElement {
        const KEY: &str = "ask-send-btn";
        let t = self.tokens;
        let hovered = self.is_hovered(KEY);
        let glyph = crate::ui::extension::icon::render_phosphor_mark(
            "arrow-up",
            ROUND_GLYPH,
            if can_send { t.accent_text } else { t.text_muted },
            t.light,
            &mut self.icons.borrow_mut(),
        );
        self.round(KEY)
            .bg(if can_send { t.accent } else { theme::fill_2(t.light) })
            .opacity(if can_send && hovered { 0.9 } else { 1.0 })
            .when(can_send, |button| button.cursor_pointer())
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                guard("ask send hover", || view.set_hovered(KEY.into(), *over, cx))
            }))
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                guard("ask send click", || view.send_composer(window, cx))
            }))
            .children(glyph)
            .into_any_element()
    }

    /// Stops: a plain round control with a square in it, since stopping keeps what arrived.
    fn render_stop_button(&self, cx: &mut Context<Self>) -> AnyElement {
        const KEY: &str = "ask-stop-btn";
        let t = self.tokens;
        let hovered = self.is_hovered(KEY);
        self.round(KEY)
            .cursor_pointer()
            .bg(if hovered {
                theme::hairline_strong(t.light)
            } else {
                theme::fill_3(t.light)
            })
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                guard("ask stop hover", || view.set_hovered(KEY.into(), *over, cx))
            }))
            .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                guard("ask stop click", || {
                    view.stop();
                })
            }))
            .child(
                div()
                    .size(px(STOP_SQUARE))
                    .rounded(px(1.5))
                    .bg(t.text_primary),
            )
            .into_any_element()
    }

    /// One thing carried with the next question: its name, its size and a way to drop it.
    fn render_carried(&self, i: usize, att: &Attached, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;
        let drop_key = SharedString::from(format!("ask-att-drop-{i}"));
        let drop_hovered = self.is_hovered(&drop_key);
        div()
            .id(("ask-att", i))
            .debug_selector(move || format!("ask-att-{i}"))
            .flex()
            .items_center()
            .gap(px(8.0))
            .py(px(3.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .rounded(px(CHIP_HEIGHT))
            .bg(theme::fill_2(t.light))
            .text_size(px(META_TEXT))
            .child(
                div()
                    .max_w(px(CARRIED_NAME))
                    .truncate()
                    .text_color(t.text_primary)
                    .child(att.name.clone()),
            )
            .child(
                div()
                    .text_size(px(MICRO_TEXT))
                    .text_color(t.text_muted)
                    .child(said_size(att.bytes)),
            )
            .child(
                div()
                    .id(("ask-att-drop", i))
                    .size(px(18.0))
                    .rounded(px(9.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(drop_hovered, |drop| drop.bg(theme::fill_3(t.light)))
                    .text_color(if drop_hovered { t.text_primary } else { t.text_muted })
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("ask carried hover", || {
                            view.set_hovered(drop_key.clone(), *over, cx)
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("ask remove attachment", || {
                            if i < view.attachments.len() {
                                view.attachments.remove(i);
                                cx.notify();
                            }
                        })
                    }))
                    .child("×"),
            )
            .into_any_element()
    }
}

impl Render for AskView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("ask frame", || {
            self.scale = f32::from(window.scale_factor());
            self.window_active = window.is_window_active();
            let stale = self.orb.borrow_mut().stale();
            for image in stale {
                cx.drop_image(image, Some(window));
            }
            self.orb_shown.set(false);
            if !self.embedded {
                self.say_placeholder(window, cx);
                if !std::mem::replace(&mut self.spending_asked, true) {
                    self.refresh_spending(cx);
                }
            }
            let drawn = self.render_window(window, cx);
            if !self.orb_shown.get() {
                self.orb.borrow_mut().forget();
            }
            self.keep_orb_moving(cx);
            drawn
        })
    }
}

impl AskView {
    /// The AI Chat window, or the launcher's answer: the same transcript, cards and trouble
    /// line, with the window's titlebar, sidebar and composer only in the window.
    fn render_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        guard("ask render", || {
            self.materialize_reopen_editor(window, cx);
            self.prune_stale_row_overlays();
            if self.picker.is_none() {
                self.picker_focus_sub = None;
                self.picker_return_focus = None;
            }
            if self
                .editor
                .as_ref()
                .is_some_and(|ed| self.shown_chat.as_deref() != Some(ed.conversation.as_str()))
            {
                self.drop_editor();
            }
            self.schedule_editor_scroll(window, cx);
            let t = self.tokens;
            let show_hero = self.turns.is_empty() && !self.streaming && !self.embedded;
            let chrome = (!self.embedded).then(|| {
                (
                    self.render_titlebar(window, cx),
                    self.sidebar_open.then(|| self.render_sidebar(window, cx)),
                    self.render_composer(window, cx),
                )
            });

            let mut transcript_items: Vec<AnyElement> = Vec::new();
            let last_assistant = self.turns.iter().rposition(|turn| turn.role == "assistant");
            if show_hero {
                transcript_items.push(self.render_hero(cx));
            } else {
                for (turn_idx, turn) in self.turns.iter().enumerate() {
                    if turn.role == "user" {
                        transcript_items.push(self.render_user_turn(turn_idx, turn, cx));
                    } else {
                        let fallback_parts;
                        let parts_slice: &[Part] = if turn.parts.is_empty() {
                            fallback_parts = vec![Part::Text {
                                text: turn.text.clone(),
                            }];
                            &fallback_parts
                        } else {
                            &turn.parts
                        };
                        let rendered_parts =
                            self.render_parts(turn_idx, parts_slice, false, cx);
                        let hovered = self.hovered_turn == Some(turn_idx);
                        let copy_key = format!("turn:{turn_idx}");
                        let copied = self.is_copied(&copy_key);
                        let copy_btn_key = SharedString::from(format!("ask-turn-copy-{turn_idx}"));
                        let again_btn_key = SharedString::from(format!("ask-turn-again-{turn_idx}"));
                        let copy_hovered = self.is_hovered(&copy_btn_key);
                        let again_hovered = self.is_hovered(&again_btn_key);
                        let turn_text = turn.text.clone();
                        let is_last = Some(turn_idx) == last_assistant;
                        let show_actions = !self.embedded && !self.streaming && !self.in_flight_turn;
                        let show_again = is_last
                            && turn_idx + 1 == self.turns.len()
                            && self.shown_chat.is_some()
                            && !self.send_block();
                        let again_tip = (show_again && self.tip_shown(TipOn::Again))
                            .then(|| self.again_bounds.get())
                            .flatten()
                            .map(|bounds| {
                                self.glass_card(
                                    vec![words::again_tooltip()],
                                    "ask-again-tip",
                                    bounds,
                                    false,
                                    window,
                                )
                            });
                        let notes: Vec<AnyElement> = if is_last && !self.embedded && !self.streaming
                        {
                            self.turn_notes
                                .iter()
                                .enumerate()
                                .map(|(idx, words)| {
                                    note_line(idx, words, &t, &mut self.icons.borrow_mut())
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };

                        transcript_items.push(
                            div()
                                .id(("ask-turn", turn_idx))
                                .debug_selector(move || format!("ask-turn-{turn_idx}"))
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("ask turn hover", || {
                                        if *over {
                                            view.hovered_turn = Some(turn_idx);
                                        } else if view.hovered_turn == Some(turn_idx) {
                                            view.hovered_turn = None;
                                        }
                                        cx.notify();
                                    })
                                }))
                                .children(rendered_parts)
                                .children(notes)
                                .when(!self.embedded, |this| {
                                    this.child(
                                        div()
                                            .h(px(24.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when(show_actions && (hovered || copied), |bar| {
                                                bar.child(
                                                    quiet_action(
                                                        ("ask-turn-copy", turn_idx),
                                                        format!("ask-turn-copy-{turn_idx}"),
                                                        if copied { "Copied" } else { "Copy" },
                                                        None,
                                                        copy_hovered,
                                                        copied,
                                                        &t,
                                                    )
                                                    .on_hover(cx.listener(
                                                        move |view, over: &bool, _, cx| {
                                                            guard("ask turn copy hover", || {
                                                                view.set_hovered(
                                                                    copy_btn_key.clone(),
                                                                    *over,
                                                                    cx,
                                                                );
                                                            })
                                                        },
                                                    ))
                                                    .on_click(cx.listener(
                                                        move |view, _: &ClickEvent, _, cx| {
                                                            guard("ask copy turn", || {
                                                                view.copy_with_feedback(
                                                                    copy_key.clone(),
                                                                    turn_text.clone(),
                                                                    cx,
                                                                );
                                                            })
                                                        },
                                                    )),
                                                )
                                                .when(show_again, |bar| {
                                                    bar.child(
                                                        quiet_action(
                                                            ("ask-turn-again", turn_idx),
                                                            format!("ask-turn-again-{turn_idx}"),
                                                            "Again",
                                                            None,
                                                            again_hovered,
                                                            false,
                                                            &t,
                                                        )
                                                        .relative()
                                                        .aria_label(words::again_tooltip())
                                                        .child(noted(self.again_bounds.clone()))
                                                        .children(again_tip)
                                                        .on_hover(cx.listener(
                                                            move |view, over: &bool, _, cx| {
                                                                guard("ask turn again hover", || {
                                                                    view.set_hovered(
                                                                        again_btn_key.clone(),
                                                                        *over,
                                                                        cx,
                                                                    );
                                                                    view.tip_hovered(
                                                                        TipOn::Again,
                                                                        *over,
                                                                        cx,
                                                                    );
                                                                })
                                                            },
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |view, _: &ClickEvent, _, cx| {
                                                                guard("ask regenerate turn", || {
                                                                    view.hide_tip(cx);
                                                                    view.run_again(cx);
                                                                })
                                                            },
                                                        )),
                                                    )
                                                })
                                            }),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                }

                // Live streaming turn.
                if self.streaming {
                    let live_parts =
                        self.render_parts(usize::MAX, &self.streaming_parts, true, cx);
                    let writing = !self.streaming_parts.is_empty();
                    let (elapsed, calm) = self.sweep_clock();
                    let live_notes: Vec<AnyElement> = if !self.embedded {
                        self.turn_notes
                            .iter()
                            .enumerate()
                            .map(|(idx, words)| {
                                note_line(idx, words, &t, &mut self.icons.borrow_mut())
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    transcript_items.push(
                        div()
                            .id("ask-streaming-turn")
                            .debug_selector(|| "ask-streaming-turn".to_string())
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .children(live_parts)
                            .children(live_notes)
                            .child(
                                div()
                                    .id("ask-working")
                                    .debug_selector(|| "ask-working".to_string())
                                    .when(writing, |line| line.mt(px(-WORKING_TRAIL)))
                                    .flex()
                                    .items_center()
                                    .gap(px(WORKING_GAP))
                                    .child(self.render_orb(orb::INLINE))
                                    .when(!writing, |line| {
                                        line.child(
                                            div()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(working_words(
                                                    elapsed,
                                                    calm,
                                                    t.text_muted,
                                                    t.text_primary,
                                                )),
                                        )
                                    }),
                            )
                            .into_any_element(),
                    );
                }
            }

            // Docked bottom tray (above Composer, never clipped by transcript scroll):
            // Approval Card and inline error banner live here.
            let mut docked_items: Vec<AnyElement> = Vec::new();
            if let Some(card) = self.asking.as_ref() {
                docked_items.push(self.render_approval_card(card, cx));
            }
            let banner = self.banner();
            if !self.embedded {
                self.settle_focus(banner.as_ref(), window, cx);
            }
            let can_retry = !self.send_block();
            if let Some(err) = self.error.clone().filter(|_| !self.error_hidden()) {
                docked_items.push(
                    div()
                        .id("ask-error-banner")
                        .debug_selector(|| "ask-error-banner".to_string())
                        .w_full()
                        .overflow_hidden()
                        .p(px(12.0))
                        .rounded(px(SECTION_RADIUS))
                        .bg(t.danger_fill)
                        .border_1()
                        .border_color(t.danger_border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .text_color(t.danger_text)
                                .child(err),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when(
                                    self.error_retryable
                                        && matches!(
                                            self.failed,
                                            Some(
                                                Failed::Ask { .. }
                                                    | Failed::FollowUp { .. }
                                                    | Failed::Again
                                            )
                                        )
                                        && !self.streaming
                                        && !self.in_flight_turn
                                        && can_retry,
                                    |row| {
                                    row.child(
                                        div()
                                            .id("ask-retry-btn")
                                            .debug_selector(|| "ask-retry-btn".to_string())
                                            .h(px(24.0))
                                            .px(px(10.0))
                                            .rounded(px(5.0))
                                            .bg(t.control_bg)
                                            .border_1()
                                            .border_color(t.control_border)
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.text_primary)
                                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                                guard("ask retry click", || view.retry_last(cx))
                                            }))
                                            .child("Retry"),
                                    )
                                })
                                .child(
                                    div()
                                        .id("ask-dismiss-err")
                                        .h(px(24.0))
                                        .px(px(8.0))
                                        .rounded(px(5.0))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(t.text_muted)
                                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                            guard("ask dismiss error", || {
                                                view.error = None;
                                                cx.notify();
                                            })
                                        }))
                                        .child("Dismiss"),
                                ),
                        )
                        .into_any_element(),
                );
            }
            if let Some(banner) = &banner {
                docked_items.push(self.render_banner(banner, window, cx));
            }

            let Some((titlebar, sidebar, composer)) = chrome else {
                return self.embedded_layout(transcript_items, docked_items);
            };
            let picker = self.render_picker(window, cx);
            let row_menu = self.render_row_menu(window, cx);
            div()
                .relative()
                .size_full()
                .bg(t.window_bg)
                .font_family(self.face.family.clone())
                .font_features(self.face.features.clone())
                .overflow_hidden()
                .child(
                    div()
                        .size_full()
                        .flex()
                        .children(sidebar)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .pt(px(CHAT_BAR))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .child(noted(self.transcript_bounds.clone()))
                                        .child(
                                            div()
                                                .id("ask-transcript")
                                                .debug_selector(|| "ask-transcript".to_string())
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .overflow_y_scroll()
                                                .track_scroll(&self.transcript_scroll)
                                                .px(px(24.0))
                                                .py(px(18.0))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .max_w(px(READING_MAX_WIDTH))
                                                        .mx_auto()
                                                        .when(show_hero, |el| {
                                                            el.min_h_full().justify_center()
                                                        })
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(TURN_GAP))
                                                        .children(transcript_items),
                                                ),
                                        ),
                                )
                                .when(!docked_items.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .id("ask-docked-tray")
                                            .flex_none()
                                            .w_full()
                                            .px(px(DOCK_SIDE))
                                            .pt(px(8.0))
                                            .pb(px(2.0))
                                            .child(
                                                div()
                                                    .w_full()
                                                    .max_w(px(READING_MAX_WIDTH))
                                                    .mx_auto()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(10.0))
                                                    .children(docked_items),
                                            ),
                                    )
                                })
                                .child(composer),
                        ),
                )
                .child(titlebar)
                .children(picker)
                .children(row_menu)
                .into_any_element()
        })
    }

    /// The trouble line steps aside only when it holds the failed turn's own error and the
    /// banner shows a standing that turn taught; anything else always shows.
    fn error_hidden(&self) -> bool {
        self.turn_started_at > 0
            && self.error.is_some()
            && self.error == self.error_from_turn
            && self.pasted.is_none()
            && self.banner_standing().is_some_and(|standing| {
                standing
                    .learned_at
                    .is_some_and(|at| at >= self.turn_started_at)
            })
    }

    /// The launcher's answer: the transcript scrolling inside the launcher's body, its sides at
    /// the search row's inset, and a card or the trouble line docked under it.
    fn embedded_layout(&self, transcript: Vec<AnyElement>, docked: Vec<AnyElement>) -> AnyElement {
        let inset = crate::ui::launcher::SEARCH_INSET;
        div()
            .id("ask-embedded")
            .debug_selector(|| "ask-embedded".to_string())
            .flex_1()
            .min_h_0()
            .w_full()
            .font_family(self.face.family.clone())
            .font_features(self.face.features.clone())
            .flex()
            .flex_col()
            .child(
                div()
                    .id("ask-embedded-transcript")
                    .debug_selector(|| "ask-embedded-transcript".to_string())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.transcript_scroll)
                    .px(px(inset))
                    .pt(px(EMBEDDED_TOP))
                    .pb(px(EMBEDDED_FOOT))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(EMBEDDED_TURN_GAP))
                            .children(transcript),
                    ),
            )
            .when(!docked.is_empty(), |column| {
                column.child(
                    div()
                        .id("ask-embedded-dock")
                        .debug_selector(|| "ask-embedded-dock".to_string())
                        .flex_none()
                        .w_full()
                        .px(px(inset))
                        .pt(px(EMBEDDED_DOCK_TOP))
                        .pb(px(EMBEDDED_DOCK_FOOT))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .children(docked),
                )
            })
            .into_any_element()
    }
}
