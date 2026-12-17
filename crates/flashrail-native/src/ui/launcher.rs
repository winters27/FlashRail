//! The launcher's view: the search row, the field the person types into, and
//! the list of what the search found.
//!
//! The view holds only what drawing needs: the field, the rows of the last
//! answer, the selection and the keys the brain's preferences give it. What a
//! key means, what a row says and where the selection moves are the brain's
//! (`flashrail_core::launcher`); the view asks and draws the answer.

use std::ops::Range;
use std::sync::Arc;

use flashrail_core::launcher::chip;
use flashrail_core::launcher::elsewhere;
use flashrail_core::launcher::enter::Follow;
use flashrail_core::launcher::footer::{self, MenuItem, MenuKey, MENU};
use flashrail_core::launcher::history;
use flashrail_core::launcher::keys::{self, KeyAction, KeyInput, KeyState, Outcome, Route};
use flashrail_core::launcher::list::{self, Line};
use flashrail_core::launcher::marks::Icon;
use flashrail_core::launcher::panel::{self, PanelKey};
use flashrail_core::launcher::preview;
use flashrail_core::launcher::question::{self, Button, CardStep};
use flashrail_core::launcher::rows::{moved, selection_after, Row};
use flashrail_core::navigation::Move;
use flashrail_core::questions::FrontQuestion;
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::{
    div, img, point, prelude::*, px, AnyElement, BoxShadow, ClickEvent, Context, Entity,
    EntityInputHandler, FocusHandle, Focusable, FontWeight, HighlightStyle, Hsla, KeystrokeEvent,
    MouseButton, MouseDownEvent, ObjectFit, Role, ScrollEvent, SharedString, StyledText,
    Subscription, Window,
};

use crate::shell::{Command, Sender};
use crate::ui::brain::{Brain, KeyPrefs};
use crate::ui::foot::{self, CAPSULE_CONTROL_HEIGHT, CAPSULE_CONTROL_RADIUS, FOOT_ROOM};
use crate::ui::glaze;
use crate::ui::guard::{guard, polled};
use crate::ui::icons::{Held, Icons};
use crate::ui::motion::{Pop, Scaled};
use flashrail_core::launcher::updates::{Press, Updating};

/// The search row's height, in logical pixels.
pub const SEARCH_HEIGHT: f32 = 60.0;
/// The space either side of the search row's contents.
pub const SEARCH_INSET: f32 = 16.0;
/// The gap between the search row's lead slot and the field.
pub const SEARCH_GAP: f32 = 12.0;
/// The lead slot's box, and the magnifier drawn in it.
pub const LEAD_BOX: f32 = 26.0;
pub const LEAD_GLYPH: f32 = 20.0;
/// The field's text size.
pub const QUERY_SIZE: f32 = 18.0;
/// Tracking, in ems: tightened on the query and an answer's title (`--track-tight`), opened
/// on an alias chip (`--track-micro`).
pub const TRACK_TIGHT: f32 = -0.01;
pub const TRACK_MICRO: f32 = 0.02;
/// The field's prompt while it is empty.
pub const PLACEHOLDER: &str = "Search for apps and commands\u{2026}";

/// The list's inset from the window's edges: the scrollbar's track ([`SCROLLBAR`]) fits in the
/// right one, so the thumb is never drawn over a row, its slab or its kind label (D287).
pub const LIST_INSET: f32 = SCROLLBAR;
/// A row: its height, its inset, the gap between its parts and its corners. A row's words and
/// icon start `LIST_INSET + ROW_INSET` (16 px) in from the window's edge, as the search row's
/// and the footer's do.
pub const ROW_HEIGHT: f32 = 40.0;
pub const ROW_INSET: f32 = 8.0;
pub const ROW_GAP: f32 = 12.0;
pub const ROW_RADIUS: f32 = 8.0;
/// A row's title, its source and its kind.
pub const TITLE_SIZE: f32 = 14.0;
pub const TITLE_LINE: f32 = 20.0;
pub const META_SIZE: f32 = 12.0;
/// A second line of meta under a title (`--line-meta`): set, or GPUI gives 12 px text about
/// 19 px of line.
pub const META_LINE: f32 = 14.0;
/// In Spectral: a row's source and kind (`--text-row-meta`) and the line they sit on; the
/// corners of a row, a tile and a popover, and of a keycap (SECTION-CE 2.2, 3.2).
pub const SPECTRAL_META_SIZE: f32 = 13.0;
pub const SPECTRAL_META_LINE: f32 = 16.0;
pub const SPECTRAL_ROW_RADIUS: f32 = 10.0;
pub const SPECTRAL_TILE_RADIUS: f32 = 6.0;
pub const SPECTRAL_MENU_RADIUS: f32 = 10.0;
pub const KEY_RADIUS: f32 = 4.0;
/// A Spectral keycap: its height and least width, its side padding, its legend's size, and the
/// room either side of a chord's `+` (SECTION-CE 2.3).
pub const KEY_HEIGHT: f32 = 22.0;
pub const KEY_INSET: f32 = 7.0;
pub const KEY_SIZE: f32 = 12.0;
pub const KEY_PLUS_GAP: f32 = 4.0;
/// The side padding a keycap with round ends has over a squared one.
pub const ROUND_CAP_ROOM: f32 = 2.0;
/// The room after the rule between two of the foot's hints, over [`foot::CAPSULE_GAP`].
pub const SPLIT_AFTER: f32 = 4.0;
/// How far above the search row's line the upper light's grain fades out.
pub const GRAIN_FADE: f32 = 16.0;
/// How long the summon's light takes to rise, in milliseconds (SECTION-CE 5.3).
pub const RISE_MS: f32 = 120.0;
/// How long an icon that lands after its row was drawn takes to come in, in milliseconds (none
/// with less motion asked for or with "Reduce effects"); one drawn with its row never fades.
pub const ICON_FADE_MS: f32 = 100.0;

/// How the file icons of the rows on screen arrived this summon: of the paths drawn (each
/// counted at the first frame of its query's list that drew it), how many drew their icon in
/// that frame, how many drew it later, and the latest of those after that frame. Said once a
/// summon, as `icons: 10 of 12 with their rows, 2 late, last +34 ms`, then the picture files'
/// own count when any was drawn, as `; pictures: 1 of 2 with their rows, 1 late, last +912 ms`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IconTally {
    pub of: usize,
    pub with: usize,
    pub late: usize,
    pub last_ms: u64,
}

/// How the row icons on screen are arriving this summon.
#[derive(Default)]
struct IconArrival {
    /// The paths of this query's list counted so far.
    counted: std::collections::HashSet<String>,
    /// The paths drawn with no icon yet, each with the frame that first drew it so.
    waiting: std::collections::HashMap<String, std::time::Instant>,
    /// When each path that came late was first drawn with its icon: what its fade counts from.
    arrived: std::collections::HashMap<String, std::time::Instant>,
    /// Every row but a picture file's.
    tally: IconTally,
    /// The rows of picture files (`flashrail_core::icons::thumbnailed_name`), counted apart: a
    /// thumbnail is read in a table of its own and a process's first takes half a second or
    /// more, which the other rows' figures would otherwise carry.
    pictures: IconTally,
}

impl IconArrival {
    /// Another query's list is on screen: each row's icon is counted again as it is first drawn
    /// (rows landing below the same query's list keep the counts and times they have).
    fn next_list(&mut self) {
        self.counted.clear();
        self.waiting.clear();
        self.arrived.clear();
    }
}
/// The room between a row's own shortcut and its kind (SECTION-CE 4.9).
pub const SHORTCUT_GAP: f32 = 12.0;
/// Spectral's footer menu button's glyph box (D281): three rounded 2 px lines in it, the middle
/// one shorter.
pub const MENU_LINES_SIZE: f32 = 16.0;
/// A Windows page's bare line glyph in Spectral (SECTION-CE 4.3).
pub const BARE_GLYPH: f32 = 20.0;
/// Spectral's Quick AI mark, and how far its sparkle's coloured copies sit off the white.
pub const QUICK_AI_MARK: f32 = 16.0;
pub const SPARKLE_SPLIT: f32 = 0.55;
/// The sparkle Quick AI wears before anybody is set up: a four-point star of concentrated light
/// with a small companion star, on the 256-unit box [`Icons::mark`] fills.
pub const SPARKLE: &str = "M108,40 Q116,132 204,140 Q116,148 108,240 Q100,148 12,140 Q100,132 \
     108,40 Z M200,16 Q203,53 240,56 Q203,59 200,96 Q197,59 160,56 Q197,53 200,16 Z";
/// The tile a row's first letter is drawn on, and its corners.
pub const TILE: f32 = 26.0;
/// How far a row's tile sits below the row's middle, onto the title's cap middle.
pub const TILE_DROP: f32 = 2.0;
pub const TILE_RADIUS: f32 = 5.0;
/// A lettered tile's letter, a mark's drawing on its tile, an emoji or glyph, and the equals
/// sign of a calculator answer.
pub const LETTER_SIZE: f32 = 12.0;
pub const TILE_GLYPH: f32 = 16.0;
pub const GLYPH_SIZE: f32 = 19.0;
pub const EQUALS_SIZE: f32 = 16.0;
/// A heading's room below its words.
pub const HEADING_BELOW: f32 = 8.0;
/// The gap between the parts of a row's title line.
pub const TITLE_GAP: f32 = 8.0;
/// An alias chip: its text, its inset and its corners.
pub const CHIP_SIZE: f32 = 10.0;
pub const CHIP_INSET_X: f32 = 4.0;
pub const CHIP_INSET_Y: f32 = 1.0;
/// A switch, its knob, and the knob's inset.
pub const SWITCH_WIDTH: f32 = 26.0;
pub const SWITCH_HEIGHT: f32 = 15.0;
pub const KNOB: f32 = 11.0;
pub const KNOB_INSET: f32 = 2.0;
/// A keycap: its least width, its height, its inset, its text, and its gap from a kind label.
pub const CAP_WIDTH: f32 = 18.0;
pub const CAP_HEIGHT: f32 = 18.0;
pub const CAP_INSET: f32 = 5.0;
pub const CAP_SIZE: f32 = 11.0;
pub const CAP_SYMBOL_SIZE: f32 = 14.0;
/// A mark that sits on the baseline, drawn larger still and lifted onto the key's middle.
pub const CAP_LOW_SIZE: f32 = 17.0;
pub const CAP_LOW_LIFT: f32 = 4.0;
pub const CAP_GAP: f32 = 8.0;
/// The update row's dot, and its gap from the label.
pub const DOT: f32 = 7.0;
pub const DOT_GAP: f32 = 8.0;
/// The update row's bar while a batch runs (8rem by 2px), and its gap under the line.
pub const UPDATE_BAR_WIDTH: f32 = 128.0;
pub const UPDATE_BAR_HEIGHT: f32 = 2.0;
pub const UPDATE_BAR_GAP: f32 = 4.0;
/// The scrollbar: its track's width, and the thumb centred inside it.
pub const SCROLLBAR: f32 = 8.0;
pub const THUMB: f32 = 4.0;
/// What one line of a wheel's turn scrolls: a notch is three lines, a hundred pixels, as the
/// browser scrolled.
pub const WHEEL_LINE: f32 = 100.0 / 3.0;
/// The gap between the footer's controls, and the popovers' inset from the window's side.
pub const CHIN_INSET: f32 = 8.0;
/// A control on the footer: its height, its corners, its inset; Flashrail's mark on the menu button.
pub const CONTROL_HEIGHT: f32 = 30.0;
pub const CONTROL_RADIUS: f32 = 6.0;
pub const CONTROL_INSET: f32 = 8.0;
pub const MENU_MARK: f32 = 20.0;
/// How far the mark sits below the button's middle: its weight is in its bars, high in its box,
/// and this puts that weight on the footer words' cap-height middle.
pub const MENU_MARK_DROP: f32 = 2.0;
/// The update pill's inset and corners.
pub const PILL_INSET: f32 = 12.0;
pub const PILL_RADIUS: f32 = 12.0;
/// The rule between the footer's two segments.
pub const SPLIT_HEIGHT: f32 = 16.0;
/// The narrowest and the widest the action panel is: between them it is as wide as its longest
/// entry ([`panel_width`]), at least this far between an entry's words and its keys.
pub const PANEL_NARROWEST: f32 = 240.0;
pub const PANEL_WIDEST: f32 = 400.0;
pub const PANEL_KEYS_GAP: f32 = 24.0;
/// The Flashrail menu: its width, its inset from the window's edge and above the footer, its
/// padding, its corners, an entry's height, text and glyph, a separator's margin.
pub const MENU_WIDTH: f32 = 216.0;
pub const MENU_EDGE: f32 = 8.0;
pub const MENU_ABOVE: f32 = foot::foot_anchor();
pub const MENU_PADDING: f32 = 4.0;
pub const MENU_RADIUS: f32 = 12.0;
pub const MENU_ITEM: f32 = 32.0;
pub const MENU_TEXT: f32 = 13.0;
pub const MENU_GLYPH: f32 = 14.0;
pub const MENU_GLYPH_BOX: f32 = 16.0;
pub const MENU_CAP_GAP: f32 = 4.0;
pub const SEPARATOR_MARGIN_Y: f32 = 4.0;
/// The question card (SECTION-CS3 4.2): its width (a 750 px window less 155 either side), its
/// corners and padding; its title, text and note and the room above the text and the note; the
/// room above its buttons.
pub const CARD_WIDTH: f32 = 440.0;
pub const CARD_RADIUS: f32 = 10.0;
pub const CARD_PADDING: f32 = 20.0;
pub const CARD_TITLE_SIZE: f32 = 15.0;
/// The title's line, and the leading above its caps the top padding gives back.
pub const CARD_TITLE_LINE: f32 = 20.0;
pub const CARD_TITLE_LEADING: f32 = 4.0;
pub const CARD_TEXT_SIZE: f32 = 13.0;
pub const CARD_TEXT_GAP: f32 = 8.0;
pub const CARD_TEXT_LINES: usize = 4;
pub const CARD_NOTE_SIZE: f32 = 12.0;
pub const CARD_NOTE_GAP: f32 = 6.0;
pub const CARD_BUTTONS_GAP: f32 = 20.0;
/// A card's button: its height, corners, side padding, words and the room between two.
pub const BUTTON_HEIGHT: f32 = 32.0;
pub const BUTTON_RADIUS: f32 = 6.0;
pub const BUTTON_INSET: f32 = 14.0;
pub const BUTTON_SIZE: f32 = 13.0;
pub const BUTTON_GAP: f32 = 8.0;
/// The action panel's filter field, and how much of the window the panel may take.
pub const FILTER_HEIGHT: f32 = 28.0;
pub const PANEL_MAX_SHARE: f32 = 0.6;
pub const SEPARATOR_MARGIN_X: f32 = 8.0;
/// The words when the list is empty: Flashrail's mark and how faint it is, the least height, the
/// hint's line and how wide it may run.
pub const EMPTY_MARK: f32 = 32.0;
pub const EMPTY_MARK_OPACITY: f32 = 0.25;
/// The light theme's, stronger: dark ink at a quarter on a light face reads at about 1.7:1,
/// where the dark themes' mark reads at about 2.3:1.
pub const EMPTY_MARK_OPACITY_LIGHT: f32 = 0.37;
/// Added to the gap under the mark, so the mark's ink sits as far above the headline's caps as
/// the headline's baseline sits above the hint's (19 px clear each at 100 %).
pub const EMPTY_MARK_ROOM: f32 = 1.0;

/// How faint the empty list's mark is drawn on a theme that is light or not.
pub fn empty_mark_opacity(light: bool) -> f32 {
    if light {
        EMPTY_MARK_OPACITY_LIGHT
    } else {
        EMPTY_MARK_OPACITY
    }
}
pub const EMPTY_MIN_HEIGHT: f32 = 132.0;
pub const EMPTY_PADDING_X: f32 = 16.0;
pub const EMPTY_HINT_LINE: f32 = 19.2;
pub const EMPTY_HINT_WIDTH: f32 = 300.0;

/// Flashrail's mark, as the menu button and the empty list draw it: one flat path on the 256-unit
/// box [`Icons::mark`] fills, in the theme's ink. `scripts/make-brand.py` writes it from the
/// mark's vector, each stroke's top and foot on whole pixels at [`MENU_MARK`]'s 20 px.
pub const MARK: &str = include_str!("../../res/brand/mark.path");
/// The same mark fitted at [`EMPTY_MARK`]'s 32 px, for the empty list.
pub const MARK_32: &str = include_str!("../../res/brand/mark-32.path");
/// How far the list fades into the footer while rows run on under it: the room the list keeps
/// below a row brought into view, so the selected row is never faded.
pub const FADE: f32 = list::EDGE_GAP + list::INSET;
/// The fade's last pixels, drawn in full.
pub const FADE_HELD: f32 = 3.0;

/// `color` as the `(r, g, b, alpha)` [`Icons::mark`] fills a drawing with.
pub fn fill_of(color: Hsla) -> (u8, u8, u8, f32) {
    let rgba = color.to_rgb();
    (
        (rgba.r * 255.0).round() as u8,
        (rgba.g * 255.0).round() as u8,
        (rgba.b * 255.0).round() as u8,
        rgba.a,
    )
}

/// The words when nothing was found.
pub const EMPTY_HEADLINE_SIZE: f32 = 13.0;
/// The room between a failed search's warning glyph and its headline.
pub const EMPTY_GLYPH_GAP: f32 = 6.0;
pub const EMPTY_GAP: f32 = 8.0;
pub const EMPTY_PADDING_Y: f32 = 24.0;

/// A card panel entry's id for the widget's own action at the index after it.
const WIDGET_ACTION: &str = "widget-action-";

/// The action panel's ids for the Now Playing widget's buttons.
const MEDIA_ACTIONS: [(flashrail_core::media::Press, &str); 3] = [
    (flashrail_core::media::Press::Toggle, "media-action-toggle"),
    (flashrail_core::media::Press::Next, "media-action-next"),
    (flashrail_core::media::Press::Previous, "media-action-previous"),
];

/// How strongly a card is drawn while what it shows is old and its refreshes are failing.
const STALE_CARD: f32 = 0.55;

/// The launcher window's corner (`--launcher-window-radius`), drawn by the page: Windows rounds
/// the launcher not at all (`summon::apply_launcher_surface`), and the glass, its rim and the
/// widget tiles nested in it follow this.
pub const WINDOW_RADIUS: f32 = 20.0;

/// The face a file preview's text is set in (`--font-mono`'s first choice, which Windows 11
/// carries), and a preview picture's corners (`--radius-sm`).
pub const MONO: &str = "Cascadia Mono";

/// What a preview's text is set in when `--font-mono`'s first choice is missing, in order: the
/// stylesheet's next two (a machine without Windows 11's Cascadia Mono often has the other two).
pub const MONO_FALLBACKS: [&str; 2] = ["Cascadia Code", "Consolas"];

/// The face a file preview's text is set in: [`MONO`], then [`MONO_FALLBACKS`], no features.
pub fn mono_font() -> gpui_kit::Font {
    gpui_kit::Font {
        family: MONO.into(),
        features: gpui_kit::FontFeatures::default(),
        fallbacks: Some(gpui_kit::FontFallbacks::from_fonts(
            MONO_FALLBACKS.iter().map(|face| face.to_string()).collect(),
        )),
        weight: FontWeight::NORMAL,
        style: gpui_kit::FontStyle::Normal,
    }
}

/// The line a font's row is shown in, at `--text-body` on `--line-body`, set apart from the
/// title by `--space-2` beyond the row's own gap.
pub const FONT_SAMPLE: &str = "Sphinx of black quartz, judge my vow";
pub const FONT_SAMPLE_SIZE: f32 = 13.0;
pub const FONT_SAMPLE_LINE: f32 = 17.0;
pub const FONT_SAMPLE_GAP: f32 = 8.0;
/// How far below the row's middle the sample's box sits: a 17 px line centred on a 40 px row
/// puts its baseline about 3 px above the title's.
pub const FONT_SAMPLE_DROP: f32 = 3.0;
pub const PREVIEW_PICTURE_RADIUS: f32 = 5.0;

/// A picture the file preview strip drew is let go from GPUI's image cache and every window's
/// texture atlas.
fn let_go(shown: Shown, window: &mut Window, cx: &mut gpui_kit::App) {
    if let Some(image) = shown.picture().cloned() {
        let_go_picture(image, window, cx);
    }
}

/// Lets `image` go from GPUI's image cache and every window's texture atlas.
pub(crate) fn let_go_picture(
    image: Arc<gpui_kit::Image>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    if let Some(render) = image.clone().get_render_image(window, cx) {
        cx.drop_image(render, Some(window));
    }
    image.remove_asset(cx);
}

/// The colours the launcher draws in, from the theme.
#[derive(Clone, Copy, Debug)]
pub struct RowColours {
    /// Whether these are the light theme's.
    pub light: bool,
    /// A row under the pointer.
    pub hover: Hsla,
    /// The selected row's lit top edge.
    pub catch: Hsla,
    /// A tile's lit and shaded edges.
    pub bevel_lit: Hsla,
    pub bevel_shade: Hsla,
    /// The accent itself: an on switch, the update row's dot.
    pub accent: Hsla,
    /// An alias chip's text, and its fill (also a switch's track and a keycap's ground).
    pub accent_bright: Hsla,
    pub chip: Hsla,
    /// An on switch's knob.
    pub knob_on: Hsla,
    /// The scrollbar's thumb.
    pub thumb: Hsla,
    pub hairline_strong: Hsla,
    /// The Flashrail menu's fill under its light, its edge and the shadow it casts.
    pub menu_fill: Hsla,
    pub menu_edge: Hsla,
    pub menu_drop: Hsla,
    /// The glass a control, a tooltip and a popover are cut from.
    pub glaze: crate::ui::glaze::Glaze,
    /// An entry that ends something, while selected.
    pub danger: Hsla,
    /// The words of an action that takes something away, at rest and chosen (`--danger-text`).
    pub danger_text: Hsla,
    /// A keycap's lit top, its shaded foot and the shadow it casts; its face is
    /// `paint::keycap`'s gradient.
    pub keycap_lit: Hsla,
    pub keycap_shade: Hsla,
    pub keycap_drop: Hsla,
    /// A keycap's shadow on a raised surface (the chip, a popover), where the light theme's
    /// lighter face needs a firmer edge.
    pub keycap_drop_raised: Hsla,
    /// The window's surface, laid over the backdrop.
    pub fill: Hsla,
    /// What the list fades into under the foot's capsules: the page it runs on.
    pub fade: Hsla,
    /// The text typed, and a row's title.
    pub text: Hsla,
    /// The magnifier.
    pub lead: Hsla,
    /// The line under the search row.
    pub hairline: Hsla,
    /// The selected row's fill.
    pub selected: Hsla,
    /// The letters of a title the query matched.
    pub matched: Hsla,
    /// A row's source and kind, and the hint when nothing was found.
    pub meta: Hsla,
    /// The footer's words, a step under `meta`.
    pub footer: Hsla,
    /// The update pill: its words, its face and its face under the pointer, its rim, the
    /// light along its top and the shade along its foot.
    pub info: Hsla,
    pub info_fill: Hsla,
    pub info_fill_strong: Hsla,
    pub info_rim: Hsla,
    pub info_top: Hsla,
    pub info_foot: Hsla,
    /// A lettered tile, and its letter.
    pub tile: Hsla,
    pub tile_text: Hsla,
    /// `--text-2` as v0.4.8 drew it on both themes: the AI chip's words at rest.
    pub text_2: Hsla,
    /// Spectral Monochrome's own (`[data-theme="spectral"]`); on the other themes each is the
    /// nearest of their own colours, and nothing draws them.
    pub spectral: Option<Spectral>,
    /// The question card's inks (SECTION-CS3 4.2).
    pub card: CardInks,
}

/// What a question card is drawn in: in Spectral its tokens (SECTION-CE 10 "Dialogs" and
/// "Buttons"), in the other themes the same layout on their own raised and selected steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardInks {
    /// Laid over the search row and the list (`--canvas` at 0.6).
    pub scrim: Hsla,
    /// The card's face, its ring and its lit top edge.
    pub face: Hsla,
    pub ring: Hsla,
    pub lit: Hsla,
    /// The title, the text, and the countdown or the questions waiting.
    pub title: Hsla,
    pub text: Hsla,
    pub note: Hsla,
    /// The confirm button that takes nothing away: its face, under the pointer, and its words.
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_words: Hsla,
    /// Cancel's face, and a destructive confirm's (`--selected-fill`), under the pointer, and
    /// their words: Cancel's, and the destructive confirm's semantic red.
    pub quiet: Hsla,
    pub quiet_hover: Hsla,
    pub quiet_words: Hsla,
    pub danger_words: Hsla,
    /// The focus ring outside the focused button, and with effects on the faint cyan and amber
    /// of its left and right sides (SECTION-CE 4.4).
    pub focus: Hsla,
    pub focus_left: Hsla,
    pub focus_right: Hsla,
}

/// What Spectral draws that no other theme does: smoked glass inside DWM's ring, lit at the top
/// bevel's head with a weaker reflection along the bottom, grain only in that light, the
/// selected row a clean translucent slab with a delicate edge, quiet keycaps, and monochrome
/// tiles (SECTION-CE 2.1, 4; brief 2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spectral {
    /// The window's, a popover's and a keycap's ring (`--border`), and a keycap's and a
    /// popover's lit top edge (`--edge-lit`).
    pub border: Hsla,
    pub edge_lit: Hsla,
    /// A popover's, a keycap's and a lettered face's ground (`--elevated`).
    pub elevated: Hsla,
    /// The selected slab, one flat white over the glass, and its edge.
    pub slab: Hsla,
    pub slab_edge: Hsla,
    /// The optical material the window's glass and light are drawn from.
    pub material: crate::ui::material::Material,
    /// Headings, the prompt and the status line (`--text-3`).
    pub heading: Hsla,
    /// A keycap's legend and a bare line glyph (`--legend`).
    pub legend: Hsla,
    /// Light itself (`--light`): matched letters, the update dot, the lit edges' peak.
    pub light: Hsla,
    /// A monochrome tile's face, its top and its foot, and its glyph.
    pub tile: (Hsla, Hsla),
    pub tile_glyph: Hsla,
    /// The fringe's colours, each at full strength: cyan, violet, magenta, amber, warm red.
    pub fringe: [Hsla; 5],
    /// The update chip's words (`--info-text`).
    pub info_text: Hsla,
    /// The base canvas (`--canvas`), the window's surface (`--surface`), a pressed control's
    /// face (`--selected-fill`) and that face under the pointer (`--button-hover`).
    pub canvas: Hsla,
    pub surface: Hsla,
    pub selected_fill: Hsla,
    pub button_hover: Hsla,
}

/// The launcher's view now, as the app holds it: replaced when a destroyed window is made again.
struct Current(Option<gpui_kit::WeakEntity<LauncherView>>);

impl gpui_kit::Global for Current {}

/// Records `view` as the launcher's view.
pub fn set_current(view: &Entity<LauncherView>, cx: &mut gpui_kit::App) {
    cx.set_global(Current(Some(view.downgrade())));
}

/// The launcher's view, while its window exists.
pub fn current(cx: &gpui_kit::App) -> Option<Entity<LauncherView>> {
    cx.try_global::<Current>()?.0.as_ref()?.upgrade()
}

/// The launcher's view.
type FooterBounds = Vec<(&'static str, gpui_kit::Bounds<gpui_kit::Pixels>)>;

/// Which surface the launcher window is currently displaying.
pub enum LauncherMode {
    Root,
    Emoji(crate::ui::emoji::EmojiState),
    Clipboard(crate::ui::clipboard::ClipboardState),
    ListSubview(crate::ui::wave2_list::ListSubviewState),
    NamingWorkspace(crate::ui::workspace::WorkspaceState),
    Widgets(crate::ui::widgets::WidgetsBoardState),
    Store(crate::ui::store::StoreState),
    Switcher(crate::ui::switcher::SwitcherState),
    KeySheet(crate::ui::key_sheet::KeySheetState),
    Extension(Box<crate::ui::extension::ExtensionState>),
    Prompt(crate::ui::wave4c::PromptState),
    ScriptOutput(crate::ui::wave4c::ScriptOutputState),
    MoveDestination(crate::ui::wave4c::MoveDestState),
    LayoutPicker(crate::ui::wave4c::LayoutPickerState),
    Selection(crate::ui::wave4c::SelectionState),
    FolderBrowse(Box<crate::ui::folder_browse::FolderBrowseState>),
    /// A question asked with Tab, answered in place under the field.
    Answer(crate::ui::ask::answer::AnswerState),
}

pub struct LauncherView {
    pub(crate) field: Entity<InputState>,
    pub(crate) colours: RowColours,
    pub(crate) brain: Arc<dyn Brain>,
    send: Sender,
    /// The rows on screen, and the query they answer.
    rows: Vec<Row>,
    showing: String,
    pub(crate) selected: usize,
    /// Bumped by every search; an answer for an older one is dropped.
    searched: u64,
    /// The search still running, if any.
    answering: Option<u64>,
    /// An Enter pressed while that search ran, opened once it answers.
    open_when_shown: Option<u64>,
    /// The search whose files have landed: until then a typed address is not opened (CB2B M4).
    files_landed: Option<u64>,
    /// An Enter pressed on a typed address before that search's files landed: the search, and
    /// the row it was pressed on. Once they land it opens that row, or the file of its name the
    /// selection followed below it, and nothing else; a hide, a move, an edit or Escape drops it
    /// (CB3 M4). The row says it is opening meanwhile.
    open_when_files: Option<(u64, String)>,
    /// The search whose files and fallback offers have not finished arriving yet.
    elsewhere_pending: Option<u64>,
    /// An Enter pressed on an empty root list while `elsewhere_pending` is active: opens row 0
    /// (promoted exact file/folder or Web Search) once they land.
    open_when_elsewhere: Option<u64>,
    /// A typed address a file of its name moved down before any offer was on screen, kept for
    /// the offers of that search to put back among them (CB3 M5).
    address_aside: Option<(u64, Row)>,
    /// How the keyboard's Ctrl is read when the launcher takes the keyboard back: [`ctrl_down`],
    /// or a case's stand-in (CB2B m4).
    ctrl_reader: fn() -> bool,
    /// Selection moves pressed while the search for a new query ran, made on its rows once it
    /// answers: a new query's rows start at the top, which would undo a move made on the old.
    moves_when_shown: Vec<Move>,
    /// Where what the window says is announced to a screen reader, and what it last said.
    announce: Option<Box<dyn FnMut(&str)>>,
    announced: Option<String>,
    /// Summoned and not put away since.
    pub(crate) up: bool,
    pub(crate) keys: KeyPrefs,
    /// How a keystroke is read: through Windows' keyboard state in the app, from GPUI's own
    /// fields on its test platform.
    read_key: fn(&KeystrokeEvent) -> KeyInput,
    /// Whether the field held an IME's marked text when it last changed, and the message
    /// loop's step and the tick when a composition last ended: the key whose message ended it
    /// can reach this handler after the commit, and is still the IME's.
    marked: bool,
    composition_ended: Option<keys::Ended>,
    message_loop: MessageLoop,
    /// Where each reading of the composition is written, for the real IME's case.
    ime_trace: Option<Box<dyn FnMut(&str)>>,
    /// The rows as the list draws them, under their headings.
    lines: Vec<Line>,
    /// How far the list is scrolled, and how tall it was last drawn.
    pub(crate) scroll_top: f32,
    viewport: f32,
    /// The pointer chose the selection, so it is not scrolled into view.
    pointer_selected: bool,
    /// The person explicitly moved or clicked a row under the current query.
    pub(crate) selection_moved: bool,
    pub(crate) icons: Icons,
    /// The window's device pixels per point at the last draw: what a file icon's picture is
    /// made at.
    pub(crate) scale: f32,
    /// What the icons and marks hold, for the memory registry, which reads it from any thread.
    images_held: Arc<std::sync::atomic::AtomicUsize>,
    /// Whether the launcher is up, for the memory registry: a trim it cannot apply while up is
    /// busy, and asked again.
    images_in_use: Arc<std::sync::atomic::AtomicBool>,
    /// The highest trim that reached the launcher while it was up, applied as it is put away.
    pending_trim: Option<flashrail_core::resources::Trim>,
    /// The status line's words: what the last thing done came to, or why it did not.
    pub(crate) status: String,
    /// Why the search for the query showing failed: drawn in place of the list, which holds
    /// no row then, until a search answers.
    search_failed: Option<String>,
    /// A view Enter reached that the launcher does not draw natively yet, named: drawn in place
    /// of the list until the next key, press, query, summon or hide, the rows kept under it.
    pub(crate) not_drawn: Option<String>,
    /// The Flashrail menu, while it is open: its selected entry.
    pub(crate) menu: Option<usize>,
    /// The first scan of what is installed is still running.
    building: bool,
    /// The menu entries' drawings.
    menu_drawings: Vec<&'static str>,
    /// What can be done to the selected row, and which row it was asked for.
    actions: Vec<panel::Entry>,
    asked: String,
    /// The action panel, while it is open, and the field its filter is typed in.
    pub(crate) panel: Option<Panel>,
    panel_field: Entity<InputState>,
    /// The last action's undo, and the field's text it was offered with.
    pub(crate) undo: Option<(u64, String)>,
    /// The queries searched before, most recent first, and where Up has walked to in them.
    past: Vec<String>,
    walked: history::Walked,
    /// The row standing in for files that cannot be searched, asked again at every summon.
    gap: Option<Row>,
    /// Coalesces rapid `FileIndexChanged` events and throttles background re-searches (F1.6 M1).
    file_index_refreshing: bool,
    file_index_refresh_pending: bool,
    last_file_index_refresh: Option<std::time::Instant>,
    file_index_debounce: Option<gpui::Task<()>>,
    /// Search id whose `look_elsewhere` was already in flight when a `FileIndexChanged` arrived,
    /// so one silent `refresh_files` runs right after `look_elsewhere` settles.
    file_index_stale_elsewhere: Option<u64>,
    /// The update pill, drawn where the status line is while it says nothing.
    update: Option<footer::UpdatePill>,
    /// Windows asks for less motion: the popovers appear and go at once.
    reduce_motion: bool,
    /// Compact mode, when the preference asks for it: the bar alone while the field is empty.
    compact: Option<flashrail_core::presenter::Compact>,
    /// The open window's height in logical pixels, which a compact launcher lays its frame out
    /// at while its window opens and closes, so nothing in it moves as the window's foot does.
    open_height: f32,
    /// Where the last fold asked of the drain went.
    fold_at: flashrail_core::launcher::fold::FoldTo,
    /// The launcher lost the keyboard to a window that is not Flashrail's while the blur guard
    /// kept it up: its bar alone shows, its text and rows kept, until it is in front again.
    pub(crate) away: bool,
    /// Whether the list's selected row or one of the widget row's cards has the keyboard.
    pub(crate) root_focus: flashrail_core::launcher::focus::RootFocus,
    /// What a fold that is closing the results leaves on screen until the window is the bar's
    /// height: the rows, drawn as they were, so nothing vanishes in one frame.
    closing: Option<Closing>,
    /// The favorite the keyboard is on in the compact bar, while it is: the arrows walk them.
    favorite_at: Option<usize>,
    /// How many of the favorites the bar had room for when it was last drawn.
    favorites_fit: usize,
    /// The favorites a compact bar draws as icons while the field is empty, as the brain last
    /// named them.
    favorites: Vec<Row>,
    /// The Flashrail menu's and the action panel's transitions.
    menu_pop: Pop<usize>,
    panel_pop: Pop<Panel>,
    /// How far shown each was in the last frame drawn.
    menu_last: Option<f32>,
    panel_last: Option<f32>,
    /// The extension-updates row's batch: running, its line and bar, or what it left; and
    /// when it began running, for the bar's sweep.
    updating: Updating,
    updating_since: Option<std::time::Instant>,
    /// The tooltip: what the pointer rests on, and whether it has rested there long enough;
    /// each rest's number, so a rest the pointer left before its time shows nothing; where each
    /// element with a tooltip is drawn, filled as this frame paints; and what the last frame
    /// painted of them.
    hint: Option<Hint>,
    hint_rests: u64,
    hint_at: std::rc::Rc<std::cell::RefCell<Vec<(HintOn, gpui_kit::Bounds<gpui_kit::Pixels>)>>>,
    hint_drawn: Vec<(HintOn, gpui_kit::Bounds<gpui_kit::Pixels>)>,
    /// Who would answer a question, as the brain last said: no chip until it answers, nor
    /// after an answer that failed; and whether the pointer is over the chip.
    asker: Option<chip::Asker>,
    chip_lit: bool,
    /// The look the window is drawn in, and the face its words take.
    pub(crate) look: flashrail_core::presenter::Look,
    pub(crate) face: crate::ui::theme::Typeface,
    /// The theme's chroma wash as last drawn, and the theme, strength and size it was drawn
    /// for.
    wash: Option<(WashFor, Option<Arc<gpui_kit::Image>>)>,
    /// Spectral's grain as last worked out, for the window's size and scale and the material;
    /// the rows' width.
    grain: Option<Grained>,
    pub(crate) list_width: f32,
    /// When the summon's light began to rise: the window's light and the slab's edge from 40 %
    /// to full, the fringe from twice its strength, over [`RISE_MS`].
    light_since: Option<std::time::Instant>,
    /// The key hints Spectral's footer drew last, in order: each one's id and its words.
    pub(crate) hints_drawn: Vec<(&'static str, String)>,
    /// The 120 ms state changes; the row the pointer last moved over and the footer control
    /// under it; whether the pointer is over the list, whatever the last input was, and the row
    /// under it as this frame draws it; and each row's fill as drawn.
    tweens: crate::ui::motion::Tweens,
    pointer_row: Option<usize>,
    /// Where each footer control was drawn, by its id, as this frame paints, what the last frame
    /// painted, which ids that was (so a control drawn for the first time asks for the frame
    /// that knows where it is), and where the pointer is: a control is lit when the pointer is
    /// inside the bounds it was last painted at, never by a hover event that a control no longer
    /// drawn would never end.
    footer_at: std::rc::Rc<std::cell::RefCell<FooterBounds>>,
    footer_drawn: FooterBounds,
    footer_last: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    mouse: gpui_kit::Point<gpui_kit::Pixels>,
    pointer_in_list: bool,
    /// Whether the pointer has moved in the window since it was summoned, and whether this
    /// frame takes it as over the window: moved since, and not gone off the window. On Windows
    /// GPUI sends no exit event as the pointer leaves the window and keeps the last point
    /// inside as where it is, and a summon finds the point of the last press before the hide.
    pointer_moved: bool,
    pub(crate) pointer_here: bool,
    /// Ctrl is held: the rows Ctrl and a digit reach show their digit (D217 g).
    ctrl_held: bool,
    under_pointer: Option<usize>,
    fills: std::collections::HashMap<usize, Hsla>,
    /// Each Flashrail menu entry's fill as drawn, in order, while the menu is drawn.
    menu_fills: Vec<Hsla>,
    /// The letters lit in each action panel entry's title, in order, while it is drawn.
    panel_lit: Vec<Option<std::ops::Range<usize>>>,
    /// The text whose path completion is still being worked out, if any.
    completing: Option<String>,
    /// The wait for that completion: dropped with a Tab for other text, so what it waits on
    /// stops being waited for.
    completing_ask: Option<gpui_kit::Task<()>>,
    /// The wait for the selected file's look: dropped when the selection moves on.
    preview_ask: Option<gpui_kit::Task<()>>,
    /// The wait for each row icon asked for and not answered yet, by path: dropped when the list
    /// changes, so an ask for a row no longer drawn stops being waited for.
    icon_asks: std::collections::HashMap<String, gpui_kit::Task<()>>,
    /// Pictures of icons let go while a frame was being drawn: their textures go at the next
    /// frame, where the window is at hand.
    icons_to_drop: Vec<Arc<gpui_kit::RenderImage>>,
    /// How the row icons of the lists drawn this summon arrived: each late one's fade, and the
    /// summon's line.
    icon_arrival: IconArrival,
    /// An icon was still fading in at the last frame drawn: it asks for the next.
    icons_fading: bool,
    /// Each footer control's fill as last drawn, by its id.
    footer_fills: std::collections::HashMap<&'static str, Hsla>,
    /// The face and features a few runs of words were painted in last: the field's, an
    /// answer's title, an alias chip's, keyed by name.
    styles: std::rc::Rc<std::cell::RefCell<std::collections::HashMap<&'static str, Painted>>>,
    /// The file preview strip: the selected file, the wait for it to settle and what it shows;
    /// what the strip last drew, kept while it goes; and how far shown it was drawn.
    strip: preview::Strip<Shown>,
    strip_last: Option<Option<Shown>>,
    strip_shown: Option<f32>,
    /// The scrollbar: the thumb taken (where down the window the pointer took it, and the
    /// scroll then), and the track held (each press's number, and where down the track).
    thumb_drag: Option<(f32, f32)>,
    /// A gap in the widget row the pointer holds.
    pub(crate) row_drag: Option<crate::ui::widgets::RowDrag>,
    /// The gap in the widget row the pointer is over.
    row_grip_over: Option<usize>,
    track_held: Option<(u64, f32)>,
    track_presses: u64,
    /// The window is not in front: the updates bar's sweep is drawn still.
    pub(crate) sweep_still: bool,
    /// The question card on screen: the front question it draws, and its focus and settle.
    card: Option<(FrontQuestion, question::Card)>,
    /// The newest generation of the brain's questions drawn: an older change is not drawn.
    card_generation: u64,
    /// Holds the window's keyboard while a card is up, so the field shows no caret and no key
    /// types into it.
    pub(crate) card_focus: FocusHandle,
    /// The countdown's repaint, once a second, while a card with a deadline is drawn shown.
    countdown: Option<gpui_kit::Task<()>>,
    /// The card's buttons as the last frame drew them: each one's id, face, words, and ring.
    card_drawn: Vec<(&'static str, Hsla, Hsla, bool)>,
    /// Current surface mode (Root list or an embedded native sub-view).
    pub(crate) mode: LauncherMode,
    /// Hover state for the embedded sub-view back button.
    subview_back_hover: bool,
    /// Cached widgets preferences, world clock readings, weather snapshot, and visible-only tick.
    pub(crate) widgets: crate::ui::widgets::WidgetsCache,
    /// Extension widgets installed and the runs of those in the row.
    pub(crate) widget_runs: crate::ui::widget_runs::Runs,
    pub(crate) early_ext_events: Vec<(String, Vec<flashrail_core::exthost::api::UiEvent>)>,
    pub(crate) ext_images_to_drop: Vec<Arc<gpui_kit::Image>>,
    pub(crate) pending_root_field_reset: bool,
    pub(crate) permission_ask: Option<crate::ui::extension::PermissionAskState>,
    pub(crate) early_script_done:
        std::collections::VecDeque<flashrail_core::commands::scripts::Finished>,
    pub(crate) wave4c_seq: u64,
    pub(crate) undo_selection: Option<(u64, Vec<flashrail_core::object::Object>)>,
    _subscriptions: Vec<Subscription>,
}

/// What the file preview strip draws: a text's lines, or a picture made once for GPUI.
#[derive(Clone, Debug)]
pub enum Shown {
    Text(Arc<Vec<SharedString>>),
    Picture(Arc<gpui_kit::Image>),
}

impl PartialEq for Shown {
    fn eq(&self, other: &Shown) -> bool {
        match (self, other) {
            (Shown::Text(a), Shown::Text(b)) => Arc::ptr_eq(a, b),
            (Shown::Picture(a), Shown::Picture(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Shown {
    fn of(seen: preview::Seen) -> Shown {
        use preview::Format;
        match seen {
            preview::Seen::Text(lines) => Shown::Text(Arc::new(
                lines.into_iter().map(SharedString::from).collect(),
            )),
            preview::Seen::Picture { format, bytes } => {
                let format = match format {
                    Format::Png => gpui_kit::ImageFormat::Png,
                    Format::Jpeg => gpui_kit::ImageFormat::Jpeg,
                    Format::Gif => gpui_kit::ImageFormat::Gif,
                    Format::Webp => gpui_kit::ImageFormat::Webp,
                    Format::Bmp => gpui_kit::ImageFormat::Bmp,
                };
                Shown::Picture(Arc::new(gpui_kit::Image::from_bytes(format, bytes)))
            }
        }
    }

    /// The picture, for letting go of it.
    fn picture(&self) -> Option<&Arc<gpui_kit::Image>> {
        match self {
            Shown::Picture(image) => Some(image),
            Shown::Text(_) => None,
        }
    }
}

/// The face a run of words was painted in: its family and its OpenType features, the letter
/// spacing among them.
#[derive(Clone, Debug, PartialEq)]
pub struct Painted {
    pub family: SharedString,
    pub features: Vec<(String, u32)>,
    /// What everything around it is clipped to as it is drawn.
    pub clip: gpui_kit::Bounds<gpui_kit::Pixels>,
}

/// A point that takes no room and notes, as it is painted, the face the words around it take.
fn style_probe(
    name: &'static str,
    styles: &std::rc::Rc<std::cell::RefCell<std::collections::HashMap<&'static str, Painted>>>,
) -> gpui_kit::Canvas<()> {
    let styles = styles.clone();
    gpui_kit::canvas(
        move |_, window, _| {
            let style = window.text_style();
            styles.borrow_mut().insert(
                name,
                Painted {
                    family: style.font_family.clone(),
                    features: style.font_features.0.as_ref().clone(),
                    clip: window.content_mask().bounds,
                },
            );
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_0()
}

/// What a chroma wash was drawn for: the theme, its strength in thousandths, and the window's
/// size in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WashFor {
    theme: flashrail_core::preferences::Theme,
    strength: u32,
    width: u32,
    height: u32,
}

/// Spectral's grain, worked out for a window `width` by `height` device pixels at `scale`
/// (thousandths) in the material `material`: the specks under the upper light, and under the
/// bottom's reflection.
#[derive(Clone, Debug)]
struct Grained {
    width: u32,
    height: u32,
    scale: u32,
    material: crate::ui::material::Material,
    top: Arc<[crate::ui::grain::Speck]>,
    bottom: Arc<[crate::ui::grain::Speck]>,
}

/// What a tooltip describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintOn {
    /// The extension-updates row's second line, once a batch has ended.
    UpdateOutcome,
    /// The AI chip.
    Chip,
    /// The compact bar's favorite at this index.
    Favorite(usize),
}

/// The results a closing fold keeps drawn: what the list and the foot showed when the field
/// emptied, and when that was, so a window that never shrinks does not keep them for ever.
struct Closing {
    rows: Vec<Row>,
    lines: Vec<Line>,
    actions: Vec<panel::Entry>,
    selected: usize,
    scroll_top: f32,
    showing: String,
    since: std::time::Instant,
}

/// The longest a closing fold keeps the results drawn: the fold's own length and a few frames.
const CLOSING_AT_MOST: std::time::Duration = std::time::Duration::from_millis(400);

/// The AI chip: its text, its inset (top and foot, start, end), the gap between its parts and
/// within who answers, and its mark.
pub const ASKER_SIZE: f32 = 12.0;
pub const ASKER_INSET_Y: f32 = 4.0;
pub const ASKER_INSET_START: f32 = 8.0;
pub const ASKER_INSET_END: f32 = 12.0;
pub const ASKER_GAP: f32 = 8.0;
pub const ASKER_WHO_GAP: f32 = 4.0;
/// How far a raised keycap's drop shadow reaches past its box on the right and at the foot:
/// it falls 1 px and blurs 2.
pub const KEY_SHADOW_REACH: f32 = 3.0;
pub const ASKER_MARK: f32 = 14.0;
/// A capsule's corners: GPUI keeps a radius to half the shorter side.
pub const CAPSULE: f32 = 999.0;

/// The pointer resting on an element with a tooltip.
#[derive(Clone, Copy, Debug)]
struct Hint {
    on: HintOn,
    rest: u64,
    shown: bool,
}

/// A tooltip's corners.
pub const HINT_RADIUS: f32 = 8.0;

/// The UI thread's message loop as the IME rule reads it: its steps (two per message, one as it
/// is handed out of the queue and one when its handling ends), the `time` of the message last
/// handed out, and the system's tick now, the clock that `time` is on.
pub struct MessageLoop {
    pub step: Box<dyn Fn() -> u64>,
    pub message_time: Box<dyn Fn() -> u32>,
    pub tick: Box<dyn Fn() -> u32>,
}

impl MessageLoop {
    /// GPUI's Windows loops' own count and message time. A key reaches the launcher while its
    /// message is handled; an IME that commits from inside the retrieval of that key's message
    /// (a hook, or a message sent to the window then) does so one step before it.
    pub fn windows() -> MessageLoop {
        MessageLoop {
            step: Box::new(gpui_windows::message_steps),
            message_time: Box::new(gpui_windows::message_time),
            // SAFETY: a plain read of the system's tick.
            tick: Box::new(|| unsafe { windows::Win32::System::SystemInformation::GetTickCount() }),
        }
    }
}

/// The open action panel: its filter and its selected shown entry, and the widget card it acts
/// on when it was opened on one rather than on the list's selected row.
#[derive(Clone, Debug, Default)]
pub(crate) struct Panel {
    selected: usize,
    filter: String,
    card: Option<CardPanel>,
}

/// A widget card's action panel: which card, its name for the panel's header, and its entries.
#[derive(Clone, Debug)]
pub(crate) struct CardPanel {
    id: String,
    title: String,
    entries: Vec<panel::Entry>,
}

impl Panel {
    /// The entries this panel shows: the card's, or the selected row's `actions`.
    fn entries<'a>(&'a self, actions: &'a [panel::Entry]) -> &'a [panel::Entry] {
        self.card.as_ref().map_or(actions, |card| &card.entries)
    }
}

impl LauncherView {
    pub fn new(
        colours: RowColours,
        brain: Arc<dyn Brain>,
        send: Sender,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(PLACEHOLDER));
        // An IME's composition is marked text, which the field reports no change for; it ends
        // when the marked text is committed or dropped. Read at every change of the field, as
        // whichever of its change and its redraw comes first is the one that sees the end.
        let composed = cx.observe_in(&field, window, |view: &mut LauncherView, _, window, cx| {
            guard("the field's composition", || {
                view.read_composition(window, cx)
            })
        });
        let changed = cx.subscribe_in(
            &field,
            window,
            |view: &mut LauncherView, _, event: &InputEvent, window, cx| {
                guard("the field's changes", || {
                    view.read_composition(window, cx);
                    if matches!(event, InputEvent::Change) {
                        // An undo is offered only while the field holds what it was offered with.
                        let query = view.query(cx);
                        if view.undo.as_ref().is_some_and(|(_, said)| *said != query) {
                            view.undo = None;
                        }
                        view.not_drawn = None;
                        match &mut view.mode {
                            LauncherMode::Root => view.search(cx),
                            LauncherMode::Emoji(_) => view.emoji_query_changed(cx),
                            LauncherMode::Clipboard(_) => view.clipboard_query_changed(cx),
                            LauncherMode::ListSubview(_) => view.list_subview_query_changed(cx),
                            LauncherMode::NamingWorkspace(s) => {
                                s.error = None;
                                cx.notify();
                            }
                            LauncherMode::Widgets(_) => {}
                            LauncherMode::Store(_) => view.store_query_changed(cx),
                            LauncherMode::Switcher(_) => view.switcher_query_changed(cx),
                            LauncherMode::KeySheet(_) => {}
                            LauncherMode::Extension(_) => view.extension_query_changed(cx),
                            LauncherMode::Prompt(_) => view.prompt_query_changed(cx),
                            LauncherMode::ScriptOutput(_) => {}
                            LauncherMode::MoveDestination(_) => {
                                view.move_destination_query_changed(cx)
                            }
                            LauncherMode::LayoutPicker(_) => view.layout_picker_query_changed(cx),
                            LauncherMode::Selection(_) => view.selection_query_changed(cx),
                            LauncherMode::FolderBrowse(_) => view.folder_browse_query_changed(cx),
                            LauncherMode::Answer(_) => {
                                view.status.clear();
                                cx.notify();
                            }
                        }
                    }
                })
            },
        );
        // The action panel's filter, a field of its own: caret, selection and IME as the search
        // field has them, its text read at every change.
        let panel_field =
            cx.new(|cx| InputState::new(window, cx).placeholder(panel::FILTER_PROMPT));
        let filtered = cx.subscribe_in(
            &panel_field,
            window,
            |view: &mut LauncherView, field, event: &InputEvent, _, cx| {
                guard("the action panel's filter", || {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let typed = field.read(cx).value().to_string();
                    if let Some(open) = view.panel.as_mut() {
                        open.filter = typed;
                        if open.selected >= panel::shown(&view.actions, &open.filter).len() {
                            open.selected = 0;
                        }
                        cx.notify();
                    }
                })
            },
        );
        // In front again after another window had it: a compact launcher that folded to its bar
        // opens its results again. Ctrl let go in another window is never heard here, so the
        // digits go when the keyboard does and come back only for a Ctrl still down (CB2 m3).
        let activated = cx.observe_window_activation(window, |view, window, cx| {
            guard("the window's activation", || {
                let active = window.is_window_active();
                if active {
                    view.came_back(cx);
                    view.ctrl_changed((view.ctrl_reader)(), cx);
                } else {
                    view.ctrl_changed(false, cx);
                }
                if view.up && view.sweep_still != !active {
                    view.sweep_still = !active;
                    cx.notify();
                }
            })
        });
        let update = footer::update_pill(&brain.update_progress());
        let reduce_motion = brain.system_settings().reduce_motion;
        let mut view = LauncherView {
            field,
            colours,
            brain,
            send,
            rows: Vec::new(),
            showing: String::new(),
            selected: 0,
            searched: 0,
            answering: None,
            open_when_shown: None,
            files_landed: None,
            open_when_files: None,
            elsewhere_pending: None,
            open_when_elsewhere: None,
            address_aside: None,
            ctrl_reader: ctrl_down,
            moves_when_shown: Vec::new(),
            announce: None,
            announced: None,
            up: false,
            keys: KeyPrefs::default(),
            read_key: key_input,
            marked: false,
            composition_ended: None,
            message_loop: MessageLoop::windows(),
            ime_trace: None,
            lines: Vec::new(),
            scroll_top: 0.0,
            viewport: 0.0,
            pointer_selected: false,
            selection_moved: false,
            icons: Icons::default(),
            scale: 1.0,
            images_held: Arc::default(),
            images_in_use: Arc::default(),
            pending_trim: None,
            status: String::new(),
            search_failed: None,
            not_drawn: None,
            menu: None,
            building: false,
            menu_drawings: footer::menu_drawings(),
            actions: Vec::new(),
            asked: String::new(),
            panel: None,
            panel_field,
            undo: None,
            past: Vec::new(),
            walked: None,
            gap: None,
            file_index_refreshing: false,
            file_index_refresh_pending: false,
            last_file_index_refresh: None,
            file_index_debounce: None,
            file_index_stale_elsewhere: None,
            update,
            reduce_motion,
            compact: None,
            open_height: 0.0,
            fold_at: flashrail_core::launcher::fold::FoldTo::Open,
            away: false,
            root_focus: flashrail_core::launcher::focus::RootFocus::List,
            closing: None,
            favorite_at: None,
            favorites_fit: usize::MAX,
            favorites: Vec::new(),
            menu_pop: Pop::default(),
            panel_pop: Pop::default(),
            menu_last: None,
            panel_last: None,
            updating: Updating::default(),
            updating_since: None,
            hint: None,
            hint_rests: 0,
            hint_at: Default::default(),
            hint_drawn: Vec::new(),
            asker: None,
            chip_lit: false,
            look: flashrail_core::presenter::Look::of(&Default::default()),
            face: crate::ui::theme::typeface(Default::default(), Default::default()),
            wash: None,
            grain: None,
            list_width: 0.0,
            light_since: None,
            hints_drawn: Vec::new(),
            tweens: Default::default(),
            pointer_row: None,
            footer_at: Default::default(),
            footer_drawn: Vec::new(),
            footer_last: Default::default(),
            mouse: gpui_kit::Point::default(),
            pointer_in_list: false,
            pointer_moved: false,
            pointer_here: false,
            ctrl_held: false,
            under_pointer: None,
            fills: Default::default(),
            menu_fills: Vec::new(),
            panel_lit: Vec::new(),
            completing: None,
            completing_ask: None,
            preview_ask: None,
            icon_asks: Default::default(),
            icons_to_drop: Vec::new(),
            icon_arrival: IconArrival::default(),
            icons_fading: false,
            footer_fills: Default::default(),
            styles: Default::default(),
            strip: Default::default(),
            strip_last: None,
            strip_shown: None,
            thumb_drag: None,
            row_drag: None,
            row_grip_over: None,
            track_held: None,
            track_presses: 0,
            sweep_still: false,
            card: None,
            card_generation: 0,
            card_focus: cx.focus_handle(),
            countdown: None,
            card_drawn: Vec::new(),
            mode: LauncherMode::Root,
            subview_back_hover: false,
            widgets: crate::ui::widgets::WidgetsCache::default(),
            widget_runs: crate::ui::widget_runs::Runs::default(),
            early_ext_events: Vec::new(),
            ext_images_to_drop: Vec::new(),
            pending_root_field_reset: false,
            permission_ask: None,
            early_script_done: std::collections::VecDeque::new(),
            wave4c_seq: 0,
            undo_selection: None,
            _subscriptions: vec![changed, composed, filtered, activated],
        };
        view.read_keys(cx);
        view.read_building(cx);
        view.read_history(cx);
        view.read_ai(cx);
        view.refresh_widgets(cx);
        view.search(cx);
        view
    }

    /// Reads the queries searched before, and starts the walk through them again.
    fn read_history(&mut self, cx: &mut Context<Self>) {
        self.walked = None;
        let answer = self.brain.history();
        cx.spawn(async move |view, cx| {
            polled("the search history", async move {
                let past = answer.await;
                let _ = view.update(cx, |view, _| view.past = past);
            })
            .await
        })
        .detach();
    }

    /// Up at the top, or Down while walking: the field shows a query searched before, and
    /// answers whether the key was that.
    fn recalled(&mut self, movement: Move, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let query = self.query(cx);
        let selection = self.selection(cx);
        let all_selected = !query.is_empty() && selection == (0..query.len());
        let Some(recalled) = history::recall(
            &self.past,
            self.walked,
            self.selected,
            &query,
            all_selected,
            movement,
        ) else {
            return false;
        };
        self.walked = recalled.walked;
        self.field.update(cx, |field, cx| {
            field.set_value(recalled.text.clone(), window, cx);
            if recalled.select_all {
                field.select_all(window, cx);
            }
        });
        // Setting the field's text is not an edit, so nothing else searches for it.
        self.search(cx);
        cx.notify();
        true
    }

    /// The index changed: whether the first scan still runs is read again, and the field
    /// searched again (only while in Root mode so sub-views are never clobbered).
    pub fn index_changed(&mut self, cx: &mut Context<Self>) {
        self.read_building(cx);
        if matches!(self.mode, LauncherMode::Root) {
            self.search(cx);
        }
    }

    /// Reads whether the first scan of what is installed is still running.
    fn read_building(&mut self, cx: &mut Context<Self>) {
        let answer = self.brain.building();
        cx.spawn(async move |view, cx| {
            polled("whether the index is building", async move {
                let building = answer.await;
                let _ = view.update(cx, |view, cx| {
                    view.building = building;
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Ctrl went down or up: the rows' digits show while it is held and numeric picking is on.
    pub fn ctrl_changed(&mut self, held: bool, cx: &mut Context<Self>) {
        if self.ctrl_held != held {
            self.ctrl_held = held;
            if self.keys.numeric {
                cx.notify();
            }
        }
    }

    /// Puts `text` in the field, as if it had been typed over what was there.
    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| {
            field.set_value(text.to_string(), window, cx)
        });
        self.not_drawn = None;
        self.search(cx);
    }

    /// What the window says (its status line, else the words drawn in place of the list) goes to
    /// `sink` each time it changes, for a screen reader.
    pub fn announce_with(&mut self, sink: Box<dyn FnMut(&str)>) {
        self.announce = Some(sink);
    }

    /// Announces what the window says now, when it is not what it said last.
    fn announce_now(&mut self, saying: Option<String>) {
        if saying == self.announced {
            return;
        }
        if let (Some(text), Some(sink)) = (&saying, self.announce.as_mut()) {
            sink(text);
        }
        self.announced = saying;
    }

    /// The status line's words.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// Why the search for the query showing failed, while that is drawn in place of the list.
    pub fn search_failure(&self) -> Option<&str> {
        self.search_failed.as_deref()
    }

    /// The view Enter reached that is not drawn natively yet, while its words are drawn in
    /// place of the list.
    pub fn not_drawn(&self) -> Option<&str> {
        self.not_drawn.as_deref()
    }

    /// Enter reached a view the launcher does not draw natively yet: `headline` names it in
    /// place of the list, and the status line says nothing over it.
    fn refused(&mut self, headline: String, cx: &mut Context<Self>) {
        flashrail_core::say!("{headline}");
        self.status.clear();
        self.not_drawn = Some(headline);
        cx.notify();
    }

    /// The view's name gives way to the list again.
    pub(crate) fn clear_not_drawn(&mut self, cx: &mut Context<Self>) {
        if self.not_drawn.take().is_some() {
            cx.notify();
        }
    }

    /// The update pill as it is drawn while the status line says nothing.
    pub fn update_pill_shown(&self) -> Option<&footer::UpdatePill> {
        self.update
            .as_ref()
            .filter(|_| self.status.is_empty())
    }

    /// Where an update stands changed.
    pub fn set_update(
        &mut self,
        progress: &flashrail_core::update::Progress,
        cx: &mut Context<Self>,
    ) {
        self.update = footer::update_pill(progress);
        cx.notify();
    }

    /// Where the extension updates stand: the row's batch running, or what it left; an empty
    /// field shows the root list again, as the count of what is behind may have moved.
    pub fn extension_updates(
        &mut self,
        standing: &flashrail_core::store::updates::Standing,
        cx: &mut Context<Self>,
    ) {
        self.updating.standing(standing);
        self.sync_stacked();
        if matches!(self.mode, LauncherMode::Root) && self.query(cx).is_empty() {
            self.search(cx);
        } else if self.up
            && matches!(self.mode, LauncherMode::Store(_))
            && matches!(
                standing.doing,
                flashrail_core::store::updates::Doing::Nothing
            )
        {
            self.store_browse_now(false, cx);
        } else if !self.up {
            if let LauncherMode::Store(s) = &mut self.mode {
                s.missed_refresh = true;
            }
        }
        cx.notify();
    }

    /// The store's install said how far it is.
    pub fn store_progress(
        &mut self,
        progress: &flashrail_core::extension_install::Progress,
        cx: &mut Context<Self>,
    ) {
        self.updating.install(progress);
        self.sync_stacked();
        if let LauncherMode::Store(state) = &mut self.mode {
            state.apply_progress(progress);
        }
        cx.notify();
    }

    /// The extension-updates row drawn taller while it says something under its title: the lines
    /// are made to match, wherever the rows or the batch change, so a move made before the next
    /// frame lands is worked out from the heights that frame will draw.
    fn sync_stacked(&mut self) {
        let stacked = self
            .updating
            .stacked()
            .then(|| self.rows.iter().position(|row| row.update))
            .flatten();
        if self.lines.iter().find_map(|line| match line {
            Line::Stacked(at) => Some(*at),
            _ => None,
        }) != stacked
        {
            list::stacked(&mut self.lines, stacked);
        }
    }

    /// The extension-updates row's batch.
    pub fn updating(&self) -> &Updating {
        &self.updating
    }

    /// Windows asked for less motion, or stopped asking.
    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.reduce_motion = reduce;
    }

    pub fn apply_reduce_motion(&mut self, reduce: bool, cx: &mut Context<Self>) {
        if self.reduce_motion != reduce {
            self.reduce_motion = reduce;
            cx.notify();
        }
    }

    /// Whether the popovers move as they appear and go.
    pub fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    /// How far shown the Flashrail menu and the action panel were drawn last, each `None` when
    /// it was not drawn: open, or closed and still going.
    pub fn popovers_drawn(&self) -> (Option<f32>, Option<f32>) {
        (self.menu_last, self.panel_last)
    }

    /// The tooltip on screen: what it describes and what it says. Nothing while the pointer is
    /// off the window.
    pub fn hint_shown(&self) -> Option<(HintOn, String)> {
        // A favorite the keyboard is on is named at once, the pointer wherever it is.
        if let Some(at) = self.favorite_at {
            let text = self.hint_text(HintOn::Favorite(at));
            return (!text.is_empty()).then_some((HintOn::Favorite(at), text));
        }
        if !self.pointer_here {
            return None;
        }
        let shown = self.hint.filter(|hint| hint.shown)?;
        let text = self.hint_text(shown.on);
        (!text.is_empty()).then_some((shown.on, text))
    }

    /// What the tooltip on `on` says now: read at every frame, so it changes in place.
    fn hint_text(&self, on: HintOn) -> String {
        match on {
            HintOn::UpdateOutcome => self.updating.hint().to_string(),
            HintOn::Chip => self.asker.as_ref().map(chip::tooltip).unwrap_or_default(),
            HintOn::Favorite(at) => self
                .favorites
                .get(at)
                .map(|favorite| favorite.title.clone())
                .unwrap_or_default(),
        }
    }

    /// The pointer came onto an element with a tooltip, or left it: once it has rested there
    /// for the tooltip's rest, the tooltip shows; leaving hides it.
    fn hint_hovered(&mut self, on: HintOn, over: bool, cx: &mut Context<Self>) {
        // The chip's glass catches the light while the pointer is over it.
        if on == HintOn::Chip && self.chip_lit != over {
            self.chip_lit = over;
            cx.notify();
        }
        if !over {
            if self.hint.is_some_and(|hint| hint.on == on) {
                self.hide_hint(cx);
            }
            return;
        }
        self.hint_rests += 1;
        let rest = self.hint_rests;
        self.hint = Some(Hint {
            on,
            rest,
            shown: false,
        });
        cx.spawn(async move |view, cx| {
            polled("a tooltip's rest", async move {
                cx.background_executor()
                    .timer(flashrail_core::launcher::hint::REST)
                    .await;
                let _ = view.update(cx, |view, cx| {
                    // A rest ended with the pointer gone from the window shows nothing: no
                    // leave comes for an element the pointer left by the window's edge.
                    if !view.pointer_here {
                        if view.hint.is_some_and(|hint| hint.rest == rest) {
                            view.hint = None;
                        }
                        return;
                    }
                    if let Some(hint) = view.hint.as_mut().filter(|hint| hint.rest == rest) {
                        hint.shown = true;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// The tooltip goes, and a rest still running shows nothing.
    fn hide_hint(&mut self, cx: &mut Context<Self>) {
        if self.hint.take().is_some_and(|hint| hint.shown) {
            cx.notify();
        }
    }

    /// `element` with the tooltip `on`: a rest on it shows the tooltip, leaving or pressing it
    /// hides it, and where it is drawn is kept for placing the tooltip.
    fn hinted(
        &self,
        on: HintOn,
        element: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let at = self.hint_at.clone();
        element
            .relative()
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                guard("the pointer on an element with a tooltip", || {
                    view.hint_hovered(on, *over, cx)
                })
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("a press on an element with a tooltip", || {
                        view.hide_hint(cx)
                    })
                }),
            )
            .child(
                gpui_kit::canvas(
                    move |bounds, _, _| {
                        let mut at = at.borrow_mut();
                        at.retain(|(drawn, _)| *drawn != on);
                        at.push((on, bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    /// The tooltip, when the pointer has rested on an element long enough: the glaze at a
    /// card's corner over the popover's base, above the element when there is room and below it
    /// when not, its words wrapping past the tooltip's widest. Placed, and drawn at all, from
    /// where this frame draws its element ([`crate::ui::placed`]): an element no longer drawn
    /// takes its tooltip with it in the same frame.
    fn tooltip(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        use flashrail_core::launcher::hint;
        let (on, text) = self.hint_shown()?;
        // As v0.4.8's bubble sets it (`white-space: normal`): a break or a run of spaces in the
        // words is one space, and the bubble wraps as one paragraph.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let run = window.text_style().to_run(text.len());
        let lines = window
            .text_system()
            .shape_text(
                SharedString::from(text.clone()),
                px(META_SIZE),
                &[run],
                Some(px(hint::MAX_WIDTH - 2.0 * hint::INSET_X)),
                None,
            )
            .ok()?;
        let (mut wide, mut tall) = (0.0f32, 0.0f32);
        for line in &lines {
            let size = line.size(px(META_LINE));
            wide = wide.max(f32::from(size.width));
            tall += f32::from(size.height);
        }
        let width = (wide.ceil() + 2.0 * hint::INSET_X).min(hint::MAX_WIDTH);
        let height = tall + 2.0 * hint::INSET_Y;
        let glaze = self.colours.glaze;
        let view = cx.entity().downgrade();
        let gone = move |_: &mut Window, cx: &mut gpui_kit::App| {
            let _ = view.update(cx, |view, _| {
                if view.hint.is_some_and(|hint| hint.on == on) {
                    view.hint = None;
                }
            });
        };
        let face = glaze::face(
            glaze.card,
            HINT_RADIUS,
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(width))
                .px(px(hint::INSET_X))
                .py(px(hint::INSET_Y))
                .rounded(px(HINT_RADIUS))
                .shadow(self.popover_shadow())
                .text_size(px(META_SIZE))
                .line_height(px(META_LINE))
                .text_color(self.colours.text),
        )
        .debug_selector(|| "tooltip".to_string())
        // The rim and the highlight behind the words, as on every glazed thing but a popover.
        .child(glaze.menu_rim(HINT_RADIUS, height))
        .child(glaze.menu_spec(HINT_RADIUS, width))
        .child(div().relative().child(text));
        Some(
            crate::ui::placed::Placed::new(face, on, self.hint_at.clone(), (width, height), gone)
                .into_any_element(),
        )
    }

    /// The update pill pressed: what it does is the brain's; a failure goes on the status line.
    pub fn press_update(&mut self, cx: &mut Context<Self>) {
        let Some(press) = self.update_pill_shown().and_then(|pill| pill.press) else {
            return;
        };
        let answer = self.brain.start_update(press);
        cx.spawn(async move |view, cx| {
            polled("the update's press", async move {
                if let Err(why) = answer.await {
                    let _ = view.update(cx, |view, cx| {
                        view.status = footer::update_failed(press, &why);
                        cx.notify();
                    });
                }
            })
            .await
        })
        .detach();
    }

    /// The update pill: lit glass in the info colour, pressable only when it offers something.
    /// Lit while the pointer is over it, as the footer's other controls are, easing there.
    fn update_pill(
        &mut self,
        pill: footer::UpdatePill,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let colours = self.colours;
        let pressable = pill.press.is_some();
        let on = pressable && self.pointer_over("update-pill");
        let now = cx.background_executor().now();
        let fill = self.tweens.colour(
            "fill:update-pill",
            if on {
                colours.info_fill_strong
            } else {
                colours.info_fill
            },
            now,
            self.reduce_motion,
        );
        let words = self.tweens.colour(
            "words:update-pill",
            if on { colours.text } else { colours.info },
            now,
            self.reduce_motion,
        );
        if pressable {
            self.footer_fills.insert("update-pill", fill);
        }
        let face = div()
            .flex_none()
            .h(px(CAPSULE_CONTROL_HEIGHT))
            .px(px(PILL_INSET))
            .flex()
            .items_center()
            .rounded(px(CAPSULE_CONTROL_RADIUS))
            .bg(fill)
            .shadow(vec![
                edge(colours.info_top, 0., 1.),
                edge(colours.info_foot, 0., -1.),
                BoxShadow {
                    color: colours.info_rim,
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: true,
                },
            ])
            .text_color(words)
            .whitespace_nowrap()
            .child(pill.words.clone());
        if !pressable {
            return face.into_any_element();
        }
        let face = face
            .id("update-pill")
            .role(Role::Button)
            .aria_label(pill.words)
            .debug_selector(|| "update-pill".to_string())
            .cursor_pointer()
            // A press and its release on the pill, as v0.4.8's `onclick`: a press dragged off
            // does nothing.
            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                guard("a press on the update pill", || view.press_update(cx))
            }));
        self.pointed_at("update-pill", face, cx).into_any_element()
    }

    /// The Flashrail menu's selected entry, while it is open.
    pub fn menu(&self) -> Option<usize> {
        self.menu
    }

    /// Opens the Flashrail menu at its first entry, or closes it.
    pub fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = match self.menu {
            Some(_) => None,
            None => Some(0),
        };
        cx.notify();
    }

    /// Runs the Flashrail menu's entry `at`, and closes the menu.
    fn run_menu(&mut self, at: usize, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let Some(entry) = MENU.get(at) else {
            return;
        };
        if let Some(section) = footer::settings_section(entry.item) {
            self.settings(section.map(str::to_string), cx);
            return;
        }
        match entry.item {
            MenuItem::Quit => self.brain.quit(),
            MenuItem::ReloadIndex => {
                let answer = self.brain.launch(footer::RELOAD.to_string());
                cx.spawn(async move |view, cx| {
                    polled("the index's reload", async move {
                        let said = answer.await;
                        let _ = view.update(cx, |view, cx| {
                            match said {
                                Ok(launched) if !launched.message.is_empty() => {
                                    view.status = launched.message
                                }
                                Ok(_) => {}
                                Err(why) => view.status = footer::sentence(&why),
                            }
                            cx.notify();
                        });
                    })
                    .await
                })
                .detach();
            }
            _ => {}
        }
    }

    /// The field, for a case that drives its input handler as an IME does.
    pub fn field(&self) -> &Entity<InputState> {
        &self.field
    }

    /// The field's focus handle, for a summon to give it the keyboard.
    pub fn field_focus(&self, cx: &gpui_kit::App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }

    /// What a summon does to the view before the window is shown. The first call since the
    /// window was put away begins the summon; every call gives the field the keyboard, so a
    /// summon may make it again once the window is in front.
    pub fn summoned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.up {
            // Reset before `summon_begins` so we never fire sub-view refreshes that get thrown away.
            if self.keys.reset_on_summon {
                self.reset_to_root(window, cx);
            }
            self.summon_begins(cx);
            // Nothing composed before the dismissal answers for a key of this summon.
            self.read_composition(window, cx);
            self.composition_ended = None;
        }
        self.take_keyboard(window, cx);
    }

    /// Current launcher mode (Root or embedded native sub-view).
    pub fn mode(&self) -> &LauncherMode {
        &self.mode
    }

    pub fn mode_mut(&mut self) -> &mut LauncherMode {
        &mut self.mode
    }

    /// Cached widgets preferences and live readings shared by the board and footer chin.
    pub fn widgets(&self) -> &crate::ui::widgets::WidgetsCache {
        &self.widgets
    }

    /// The extension widgets installed and the runs of the row's extension cards.
    pub fn widget_runs(&self) -> &crate::ui::widget_runs::Runs {
        &self.widget_runs
    }

    /// Drops any GPU preview images held by embedded sub-views and Root's preview strip.
    pub fn clear_embedded_images(&mut self, window: &mut Window, cx: &mut gpui_kit::App) {
        self.preview_ask = None;
        let _ = self.strip.hidden();
        self.strip_shown = None;
        if let Some(drawn) = self.strip_last.take().flatten() {
            let_go(drawn, window, cx);
        }
        if let LauncherMode::Clipboard(state) = &mut self.mode {
            state.stash_images();
            state.flush_stale_images(window, cx);
        }
        if let LauncherMode::Switcher(state) = &mut self.mode {
            state.drop_preview_state();
            state.flush_stale_images(window, cx);
            self.brain.forget_window_previews();
        }
        if let LauncherMode::Extension(state) = &mut self.mode {
            state.drain_images_into(&mut self.ext_images_to_drop);
        }
        if let LauncherMode::Store(state) = &mut self.mode {
            state.drain_images_into(&mut self.ext_images_to_drop);
        }
        if let LauncherMode::FolderBrowse(state) = &mut self.mode {
            state.list_task = None;
            state.preview_task = None;
            state.preview_gen += 1;
            state.preview_path = None;
            state.stash_images();
            state.flush_stale_images(window, cx);
            self.brain.forget_file_previews();
        }
        self.flush_ext_images(window, cx);
    }

    /// Asks the presenter shell to hide the launcher window and restore foreground focus.
    pub(crate) fn hide_launcher(&self) {
        self.send.send(Command::Hide);
    }

    /// Cleans up resources owned by the current mode before switching to another mode or Root:
    /// drops embedded GPU textures, closes any open Flashrail menu, and releases any staged
    /// Extension Store preparation that is not mid-install.
    pub(crate) fn leave_current_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_embedded_images(window, cx);
        self.menu = None;
        if let LauncherMode::Store(s) = &mut self.mode {
            s.prepare_gen += 1;
            if s.deciding.is_some() && !s.installing {
                s.deciding = None;
                s.deciding_since = None;
                let ans = self.brain.store_discard();
                cx.spawn(async move |_, _| {
                    polled("discard store staging on leave", async move {
                        let _ = ans.await;
                    })
                    .await
                })
                .detach();
            }
        }
        if matches!(&self.mode, LauncherMode::Extension(_)) {
            self.extension_leave(true, window, cx);
        }
        if let Some(view) = self.answer_view().cloned() {
            view.update(cx, |view, cx| view.will_close(window, cx));
        }
    }

    /// Steps back one screen when the user clicks the top-left `<- Subview` pill: matches
    /// Escape inside nested screens (Store Lightbox -> Capability Review -> Detail -> Browse -> Root).
    pub(crate) fn step_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.mode, LauncherMode::Extension(_)) {
            self.extension_step_back(window, cx);
            return;
        }
        if matches!(&self.mode, LauncherMode::Answer(_)) {
            let now = self.answer_moment(cx);
            let back = match crate::ui::ask::answer::escape_does(now) {
                crate::ui::ask::answer::Offer::Clear => crate::ui::ask::answer::Offer::Back,
                offer => offer,
            };
            self.answer_run(back, window, cx);
            return;
        }
        if let LauncherMode::Store(s) = &mut self.mode {
            if s.enlarged.is_some() {
                s.enlarged = None;
                s.hovered_lightbox_nav = None;
                cx.notify();
                return;
            }
            if s.deciding.is_some() {
                self.store_cancel_review(cx);
                return;
            }
            if s.actions_open {
                s.actions_open = false;
                s.action_selected = 0;
                s.remove_armed_for = None;
                cx.notify();
                return;
            }
            if s.opened.is_some() {
                s.close_detail();
                cx.notify();
                return;
            }
        }
        if let LauncherMode::NamingWorkspace(s) = &self.mode {
            if s.saving {
                return;
            }
        }
        if matches!(&self.mode, LauncherMode::Prompt(_)) {
            self.prompt_step_back(true, window, cx);
            return;
        }
        if let LauncherMode::MoveDestination(s) = &self.mode {
            if s.busy {
                return;
            }
            let target = s.return_to.clone();
            match target {
                crate::ui::wave4c::ReturnTarget::Selection(objs) => {
                    self.open_selection(objs, false, window, cx);
                    return;
                }
                crate::ui::wave4c::ReturnTarget::Switcher => {
                    self.open_switcher(window, cx);
                    return;
                }
                crate::ui::wave4c::ReturnTarget::FolderBrowse {
                    path,
                    focus_path,
                    sort,
                    show_hidden,
                } => {
                    self.open_folder_browse_with_opts(path, focus_path, sort, show_hidden, window, cx);
                    return;
                }
                crate::ui::wave4c::ReturnTarget::Root => {}
            }
        }
        if let LauncherMode::LayoutPicker(s) = &self.mode {
            if s.busy {
                return;
            }
            let target = s.return_to.clone();
            match target {
                crate::ui::wave4c::ReturnTarget::Selection(objs) => {
                    self.open_selection(objs, false, window, cx);
                    return;
                }
                crate::ui::wave4c::ReturnTarget::Switcher => {
                    self.open_switcher(window, cx);
                    return;
                }
                crate::ui::wave4c::ReturnTarget::FolderBrowse {
                    path,
                    focus_path,
                    sort,
                    show_hidden,
                } => {
                    self.open_folder_browse_with_opts(path, focus_path, sort, show_hidden, window, cx);
                    return;
                }
                crate::ui::wave4c::ReturnTarget::Root => {}
            }
        }
        if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            if s.actions_open {
                s.actions_open = false;
                s.actions_filter.clear();
                s.actions_hovered = None;
                self.field.update(cx, |f, cx| f.focus(window, cx));
                cx.notify();
                return;
            }
        }
        if matches!(&self.mode, LauncherMode::ScriptOutput(_)) {
            self.script_output_stop_or_exit(window, cx);
            return;
        }
        if let LauncherMode::Selection(s) = &mut self.mode {
            if s.busy {
                return;
            }
            if s.panel_open {
                let focus_field = s.all_rows.len() > 1;
                s.panel_open = false;
                s.panel_filter.clear();
                s.hovered_action = None;
                if focus_field {
                    self.field.update(cx, |field, cx| field.focus(window, cx));
                }
                cx.notify();
                return;
            }
        }
        self.exit_subview_to_root(window, cx);
    }

    pub(crate) fn next_wave4c_gen(&mut self) -> u64 {
        self.wave4c_seq += 1;
        self.wave4c_seq
    }

    pub(crate) fn exit_subview_to_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.exit_subview_to_root_with(None, None, window, cx);
    }

    pub(crate) fn exit_subview_to_root_with(
        &mut self,
        status: Option<String>,
        undo: Option<(u64, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.mode = LauncherMode::Root;
        self.subview_back_hover = false;
        self.status = status.unwrap_or_default();
        self.undo_selection = None;
        if let Some(u) = undo {
            self.undo = Some(u);
        }
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(PLACEHOLDER, window, cx);
            field.focus(window, cx);
        });
        self.selected = 0;
        self.selection_moved = false;
        self.scroll_top = 0.0;
        self.search(cx);
        self.settle(cx);
        cx.notify();
    }

    /// Clears the query, open sub-views/menus, and selection back to the top of the root list
    /// when `hotkey.resetOnSummon` is enabled.
    fn reset_to_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.mode, LauncherMode::ScriptOutput(_)) {
            return;
        }
        if let LauncherMode::Extension(ext) = &mut self.mode {
            let picking = ext.picking_files;
            let preserved = std::mem::take(&mut ext.preserve_across_picker_summon);
            if picking || preserved {
                return;
            }
        }
        if !matches!(self.mode, LauncherMode::Root) {
            self.exit_subview_to_root(window, cx);
            return;
        }
        let had_query = !self.query(cx).is_empty();
        self.menu = None;
        self.panel = None;
        self.not_drawn = None;
        self.walked = None;
        self.selected = 0;
        self.selection_moved = false;
        self.scroll_top = 0.0;
        if had_query {
            self.field
                .update(cx, |field, cx| field.set_value("", window, cx));
            self.search(cx);
        } else {
            self.reveal();
            self.fetch_actions(cx);
            cx.notify();
        }
    }

    /// What one summon asks of the brain and resets, once: the brain withdraws a restart's
    /// notice as it answers, so asking twice would wipe it.
    fn summon_begins(&mut self, cx: &mut Context<Self>) {
        // A launch's words are cleared on the next summon, never at a dismissal; a restart's
        // notice takes their place once.
        self.status = self.brain.notice().unwrap_or_default();
        self.up = true;
        // The light rises from the summon's first frame.
        self.light_since = None;
        // The summon's first frame counts the icons of the rows it draws.
        self.icon_arrival = IconArrival::default();
        self.images_in_use
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.menu = None;
        self.not_drawn = None;
        self.away = false;
        self.closing = None;
        self.favorite_at = None;
        self.undo_selection = None;
        if let LauncherMode::Extension(ext) = &mut self.mode {
            if !ext.picking_files {
                ext.preserve_across_picker_summon = false;
            }
        }
        self.read_history(cx);
        self.ask_file_search_gap(cx);
        // The question waiting, read afresh: a window made again draws the card it lost, and a
        // card drawn before the hide comes back with Cancel focused and its settle to count.
        let front = self.brain.question();
        self.show_question(front, cx);
        let asking = self.brain.ai_outstanding();
        self.show_permission_ask(asking, cx);
        // A favorite pinned or unpinned since the last summon is in the bar at this one.
        if self.compact.is_some_and(|compact| compact.favorites) {
            self.read_favorites(cx);
        }
        // A restart's notice opens the fold over an empty field: the root list under it.
        if self.compact.is_some() && !self.bar_only(cx) && self.rows.is_empty() {
            self.search(cx);
        }
        // Keys the preferences could not give at the start are asked for again.
        if self.keys.navigation.is_empty() {
            self.read_keys(cx);
        }
        self.brain.summon_checks();
        if !self.shows_changed(cx) {
            self.arm_widgets_tick(cx);
        }
        self.refresh_widgets(cx);
        match &self.mode {
            LauncherMode::Clipboard(state) => {
                if state.missed_refresh {
                    self.clipboard_refresh(cx);
                } else if state.detail.is_none() {
                    if let Some(id) = state.selected_entry().map(|e| e.id) {
                        self.clipboard_load_detail(id, cx);
                    }
                }
            }
            LauncherMode::ListSubview(state) if state.kind.resumes_on_summon() => {
                self.list_subview_refresh(true, cx);
            }
            LauncherMode::Store(_) => {
                let missed = if let LauncherMode::Store(state) = &mut self.mode {
                    std::mem::take(&mut state.missed_refresh)
                } else {
                    false
                };
                if missed {
                    self.store_preferences_changed(cx);
                } else {
                    self.store_browse_now(false, cx);
                }
            }
            LauncherMode::FolderBrowse(_) => {
                self.folder_browse_reload(None, cx);
            }
            LauncherMode::Answer(state) => {
                let view = state.view.clone();
                view.update(cx, |view, cx| view.set_shown(true, cx));
            }
            _ => {}
        }
        cx.notify();
    }

    /// A summon that asked for more than the launcher: what it opens is named in place of the
    /// list when the native launcher does not draw it yet, embedded views switch mode directly,
    /// standalone windows route via the brain, and a command run by its id is launched.
    pub fn summoned_for(
        &mut self,
        request: &flashrail_core::presenter::Summon,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(headline) = flashrail_core::launcher::enter::summoned(request) {
            self.refused(headline, cx);
            return;
        }
        match request {
            flashrail_core::presenter::Summon::Switcher => {
                self.open_switcher(window, cx);
                return;
            }
            flashrail_core::presenter::Summon::ActOn(objects) => {
                self.open_selection(objects.clone(), true, window, cx);
                return;
            }
            flashrail_core::presenter::Summon::Run(_) => {}
            _ => return,
        }
        let flashrail_core::presenter::Summon::Run(id) = request else {
            return;
        };
        match id.as_str() {
            "flashrail:emoji" => {
                self.open_emoji(window, cx);
                return;
            }
            "flashrail:clipboard" => {
                self.open_clipboard(window, cx);
                return;
            }
            "flashrail:appVolume" => {
                self.open_list_subview(
                    crate::ui::wave2_list::ListSubviewKind::AppVolume,
                    window,
                    cx,
                );
                return;
            }
            "flashrail:processes" => {
                self.open_list_subview(
                    crate::ui::wave2_list::ListSubviewKind::Processes,
                    window,
                    cx,
                );
                return;
            }
            "flashrail:controls" => {
                self.open_list_subview(
                    crate::ui::wave2_list::ListSubviewKind::Controls,
                    window,
                    cx,
                );
                return;
            }
            "flashrail:save-workspace" => {
                self.open_save_workspace(window, cx);
                return;
            }
            "flashrail:widgets" => {
                self.open_widgets(window, cx);
                return;
            }
            "flashrail:store" => {
                self.open_store(false, window, cx);
                return;
            }
            "flashrail:store-updates" => {
                self.open_store(true, window, cx);
                return;
            }
            "flashrail:store-widgets" => {
                self.open_store_on(false, true, window, cx);
                return;
            }
            "flashrail:ask" => {
                self.brain
                    .open_ask(flashrail_core::commands::ai::AskOpen::Default);
                return;
            }
            "flashrail:conversations" => {
                self.brain
                    .open_ask(flashrail_core::commands::ai::AskOpen::Conversations);
                return;
            }
            _ => {}
        }
        self.launch_by_id(id.clone(), cx);
    }

    pub(crate) fn launch_by_id(&mut self, id: String, cx: &mut Context<Self>) {
        let fallback_slug = id.split_once(':').map(|(slug, _)| slug.to_string());
        let answer = self.brain.launch(id);
        cx.spawn(async move |view, cx| {
            polled("a command run by its id", async move {
                let said = answer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    match said {
                        Ok(launched) if launched.mode == "view" && !launched.session.is_empty() => {
                            view.open_extension(
                                flashrail_core::launcher::enter::ExtensionLaunch {
                                    session: launched.session,
                                    title: launched.title,
                                    extension_title: launched.extension_title,
                                    extension: launched.extension,
                                    command: launched.command,
                                    stored_fields: launched.stored_fields,
                                },
                                window,
                                cx,
                            );
                            return;
                        }
                        Ok(launched) if !launched.message.is_empty() => {
                            view.status = launched.message;
                        }
                        Ok(_) => {}
                        Err(why) => {
                            view.status = footer::sentence(&why);
                            if why.contains("Set it in Settings, under Extensions.") {
                                if let Some(slug) = fallback_slug.as_deref() {
                                    view.brain
                                        .open_settings(Some(format!("extensions:{slug}")));
                                }
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Opens the native GPUI Settings window (Ctrl+, the Flashrail menu's entries,
    /// or clicking an unconfigured AI chip), routing directly to `section` when given.
    /// Does not send `Command::Hide`: `commands::settings::open_settings` calls
    /// `summon::forget_foreground()` and `dismiss()` strictly after opening Settings
    /// so Windows foreground focus lands cleanly on the Settings window.
    pub(crate) fn settings(&mut self, section: Option<String>, _cx: &mut Context<Self>) {
        self.brain.open_settings(section);
    }

    pub fn uses_modal_focus(&self) -> bool {
        self.card.is_some()
            || self.permission_ask.is_some()
            || matches!(
                &self.mode,
                LauncherMode::Extension(ext)
                    if ext.actions_open || ext.dropdown_open || ext.form_open_dropdown.is_some()
            )
            || matches!(&self.mode, LauncherMode::Selection(s) if s.panel_open || s.all_rows.len() <= 1)
            || matches!(&self.mode, LauncherMode::FolderBrowse(s) if s.actions_open)
            || matches!(
                &self.mode,
                LauncherMode::Store(s)
                    if s.enlarged.is_some()
                        || s.deciding.is_some()
                        || s.actions_open
                        || s.opened.is_some()
            )
            || matches!(&self.mode, LauncherMode::ScriptOutput(_))
    }

    /// The field focused, and its text selected so the next key replaces it, unless
    /// `hotkey.selectQueryOnSummon` is off.
    pub fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.uses_modal_focus() {
            window.focus(&self.card_focus, cx);
            cx.notify();
            return;
        }
        if matches!(
            &self.mode,
            LauncherMode::Extension(ext) if ext.root_kind() == Some(flashrail_core::exthost::view::RootKind::Form)
        ) {
            self.form_focus_current_widget(window, cx);
            cx.notify();
            return;
        }
        let select = !self.keys.keep_query_unselected;
        self.field.update(cx, |field, cx| {
            field.focus(window, cx);
            if select {
                field.select_all(window, cx);
            }
        });
        cx.notify();
    }

    /// What the view does as the window is put away: the field lets go of the
    /// keyboard, so nothing in it, the caret's blink included, runs while hidden.
    /// Its text and selection stay for the next summon.
    pub fn put_away(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.panel = None;
        // A hidden window draws no frame, so a popover open at the hide would only start going
        // in the next summon's first frame, drawn in full over the launcher just summoned.
        self.menu_pop = Pop::default();
        self.panel_pop = Pop::default();
        self.menu_last = None;
        self.panel_last = None;
        self.not_drawn = None;
        self.hint = None;
        self.chip_lit = false;
        self.away = false;
        self.closing = None;
        self.favorite_at = None;
        self.undo_selection = None;
        // An Enter held for an answer opens nothing once the launcher is put away (CB3 M4).
        self.open_when_shown = None;
        self.open_when_files = None;
        self.elsewhere_pending = None;
        self.open_when_elsewhere = None;        self.file_index_debounce = None;
        self.file_index_stale_elsewhere = None;
        // A Ctrl let go while the window was away sends it nothing.
        self.ctrl_held = false;
        // Nothing moves while it is away; the next summon draws every state where it is.
        self.tweens.clear();
        // A hidden launcher holds no look inside anybody's file; the next summon looks again.
        if self.strip.hidden() == preview::Step::Forget {
            self.brain.forget_file_previews();
        }
        // How this summon's row icons arrived, said once as it ends: picture files apart.
        let (tally, pictures) = (self.icon_arrival.tally, self.icon_arrival.pictures);
        if tally.of + pictures.of > 0 {
            let pictures = if pictures.of > 0 {
                format!(
                    "; pictures: {} of {} with their rows, {} late, last +{} ms",
                    pictures.with, pictures.of, pictures.late, pictures.last_ms
                )
            } else {
                String::new()
            };
            flashrail_core::say!(
                "icons: {} of {} with their rows, {} late, last +{} ms{}",
                tally.with,
                tally.of,
                tally.late,
                tally.last_ms,
                pictures
            );
        }
        self.icon_arrival = IconArrival::default();
        // Nothing is drawn while it is away: no look and no icon is waited for.
        self.preview_ask = None;
        self.icon_asks.clear();
        self.icons.cancel_asks();
        self.strip_shown = None;
        if let Some(drawn) = self.strip_last.take().flatten() {
            let_go(drawn, window, cx);
        }
        // Stop any visible-only widgets clock tick so a hidden launcher causes zero idle wakes.
        self.stop_widgets_tick();
        // Transient sub-views return to Root on hide; resuming views stay open across hide
        // (unless `reset_on_summon` clears them next summon) while closing overlays/popovers.
        let reset_transient = matches!(
            &self.mode,
            LauncherMode::Emoji(_)
                | LauncherMode::NamingWorkspace(_)
                | LauncherMode::Switcher(_)
                | LauncherMode::KeySheet(_)
                | LauncherMode::Prompt(_)
                | LauncherMode::MoveDestination(_)
                | LauncherMode::LayoutPicker(_)
                | LauncherMode::Selection(_)
        ) || matches!(
            &self.mode,
            LauncherMode::ListSubview(s) if !s.kind.resumes_on_summon()
        );
        if reset_transient {
            if matches!(&self.mode, LauncherMode::Switcher(_)) {
                self.switcher_leave(window, cx);
            }
            self.mode = LauncherMode::Root;
            self.field.update(cx, |field, cx| {
                field.set_value("", window, cx);
                field.set_placeholder(PLACEHOLDER, window, cx);
            });
            self.rows.clear();
            self.selected = 0;
            self.selection_moved = false;
            self.scroll_top = 0.0;
            self.search(cx);
            self.settle(cx);
        } else {
            match &mut self.mode {
                LauncherMode::Clipboard(state) => {
                    state.actions_open = false;
                    state.confirm_clear = false;
                    state.pending_enter = None;
                    state.detail_gen += 1;
                    state.detail = None;
                    state.stash_images();
                    state.flush_stale_images(window, cx);
                }
                LauncherMode::ListSubview(state) => {
                    state.pending_action = None;
                    state.action_busy = false;
                    state.queued_nudges = 0;
                    state.action_gen += 1;
                    state.actions_gen += 1;
                    state.actions_open = false;
                    state.actions_loading = false;
                    state.hovered_row = None;
                    state.hovered_btn = None;
                    state.hovered_action = None;
                }
                LauncherMode::Store(state) => {
                    state.actions_open = false;
                    state.action_selected = 0;
                    state.remove_armed_for = None;
                    state.remove_armed_from_drawer = false;
                    state.enlarged = None;
                    state.hovered_row = None;
                    state.hovered_action = None;
                    state.hovered_key = None;
                    state.hovered_shot = None;
                    state.hovered_lightbox_nav = None;
                    state.prepare_gen += 1;
                    if state.deciding.is_some() && !state.installing {
                        state.deciding = None;
                        state.deciding_since = None;
                        let ans = self.brain.store_discard();
                        cx.spawn(async move |_, _| {
                            polled("discard store staging on hide", async move {
                                let _ = ans.await;
                            })
                            .await
                        })
                        .detach();
                    }
                }
                LauncherMode::Widgets(state) => {
                    state.hovered_tile = None;
                    state.hovered_pin = None;
                    state.hovered_settings = false;
                }
                LauncherMode::Extension(state) => {
                    state.actions_open = false;
                    state.action_filter.clear();
                    state.action_submenu_stack.clear();
                    state.dropdown_open = false;
                    state.dropdown_filter.clear();
                    state.form_open_dropdown = None;
                    state.form_dropdown_filter.clear();
                    state.form_dropdown_selected = 0;
                    state.hovered_form_dropdown = None;
                    state.form_dropdown_reveal_pending = false;
                    state.loading_started = None;
                    state.hovered_item = None;
                    state.hovered_action = None;
                    state.hovered_dropdown = None;
                }
                LauncherMode::ScriptOutput(state) => {
                    state.hovered_action = None;
                }
                LauncherMode::FolderBrowse(state) => {
                    state.actions_open = false;
                    state.actions_filter.clear();
                    state.actions_hovered = None;
                    state.hovered_row = None;
                    state.hovered_crumb = None;
                    state.hovered_up = false;
                    state.hovered_sort = false;
                    state.hovered_hidden = false;
                    state.hovered_sample = None;
                    state.hovered_error_up = false;
                    state.undo = None;
                    state.list_task = None;
                    state.preview_task = None;
                    state.preview_gen += 1;
                    state.preview_path = None;
                    state.stash_images();
                    state.flush_stale_images(window, cx);
                    self.brain.forget_file_previews();
                }
                LauncherMode::Answer(state) => {
                    let view = state.view.clone();
                    view.update(cx, |view, cx| view.set_shown(false, cx));
                }
                LauncherMode::Root
                | LauncherMode::Emoji(_)
                | LauncherMode::NamingWorkspace(_)
                | LauncherMode::Switcher(_)
                | LauncherMode::KeySheet(_)
                | LauncherMode::Prompt(_)
                | LauncherMode::MoveDestination(_)
                | LauncherMode::LayoutPicker(_)
                | LauncherMode::Selection(_) => {}
            }
        }
        self.pointer_row = None;
        // Where GPUI last saw the pointer is where it pressed before the hide; nothing is under
        // it until it moves again. `pointer_in_list` stays as GPUI's hover listener left it, or
        // that listener would never say "over" again for a pointer it already counts as over;
        // the footer's controls and the chip are lit from where the pointer is, so they need
        // nothing kept.
        self.pointer_moved = false;
        self.thumb_drag = None;
        self.track_held = None;
        self.row_drag = None;
        self.row_grip_over = None;
        // A card stays with the brain; it comes back on Cancel with its settle to count, and
        // counts down nothing on screen meanwhile.
        if let Some((_, card)) = self.card.as_mut() {
            card.hidden();
        }
        if let Some(perm) = self.permission_ask.as_mut() {
            perm.card.hidden();
            perm.hovered_allow = None;
            perm.settle_gen = perm.settle_gen.wrapping_add(1);
        }
        if let LauncherMode::Extension(state) = &mut self.mode {
            state.drain_images_into(&mut self.ext_images_to_drop);
        }
        if let LauncherMode::Store(state) = &mut self.mode {
            state.drain_images_into(&mut self.ext_images_to_drop);
        }
        self.flush_ext_images(window, cx);
        self.countdown = None;
        // Nothing is said while it is away, and what it says when it is next up is said then.
        self.up = false;
        self.shows_changed(cx);
        self.images_in_use
            .store(false, std::sync::atomic::Ordering::SeqCst);
        // A trim for low memory that came while it was up lets go now.
        if let Some(level) = self.pending_trim.take() {
            self.trim(level, window, cx);
        }
        self.announced = None;
        // A composition left in the field is kept as typed text: the field keeps marked text
        // over a blur, and marked text would make every key of the next summon the IME's.
        self.field.update(cx, |field, cx| {
            if field.marked_text_range(window, cx).is_some() {
                field.unmark_text(window, cx);
            }
        });
        // The field's undo history goes with the hide, its text and selection kept (setting
        // the value clears the history and sends no change): undo never reaches back into an
        // earlier summon's typing, and a history of every summon's typing (up to 1,000 edits,
        // about 200 bytes each) is not kept at rest.
        self.field.update(cx, |field, cx| {
            let (text, selected) = (field.value().to_string(), field.selected_range());
            field.set_value(text, window, cx);
            field.set_selected_range(selected, cx);
        });
        self.marked = false;
        self.composition_ended = None;
        window.blur(cx);
        cx.notify();
    }

    /// The row icons' state: answered, asked and not answered yet, failed and waiting to be
    /// asked again ([`Icons::census`]).
    pub fn icon_census(&self) -> (usize, usize, usize) {
        self.icons.census()
    }

    /// Whether the field has the keyboard in `window`.
    pub fn field_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.field_focus(cx).is_focused(window)
    }

    /// The text in the field.
    pub fn query(&self, cx: &gpui_kit::App) -> String {
        self.field.read(cx).value().to_string()
    }

    /// The selected part of the field's text, as a byte range.
    pub fn selection(&self, cx: &gpui_kit::App) -> Range<usize> {
        self.field.read(cx).selected_range()
    }

    /// The rows on screen, and which is selected.
    pub fn rows(&self) -> (&[Row], usize) {
        (&self.rows, self.selected)
    }

    /// The rows as the list draws them, under their headings.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// How far the list is scrolled, and how tall it was last drawn.
    pub fn scroll(&self) -> (f32, f32) {
        (self.scroll_top, self.viewport)
    }

    /// The file icons answered so far.
    pub fn icons(&self) -> &Icons {
        &self.icons
    }

    /// Brings the selected row into view, but once after the pointer chose it (it is where the
    /// pointer is), as v0.4.8 skipped one scroll after a pointer's selection.
    fn reveal(&mut self) {
        if std::mem::take(&mut self.pointer_selected) || self.viewport <= 0.0 {
            return;
        }
        self.scroll_top =
            list::scroll_for(&self.lines, self.selected, self.scroll_top, self.viewport);
    }

    /// A press on the row at `index`: one selects it, a second opens it.
    fn pointed(&mut self, index: usize, clicks: usize, cx: &mut Context<Self>) {
        if index >= self.rows.len() {
            return;
        }
        if clicks >= 2 {
            self.drop_held_enter(cx);
            self.selected = index;
            self.pointer_selected = true;
            self.selection_moved = true;
            cx.notify();
            self.open_selected(cx);
        } else if index != self.selected {
            // Another row pressed is the person moving on from an Enter held (CB3 M4).
            self.drop_held_enter(cx);
            self.selected = index;
            self.pointer_selected = true;
            self.selection_moved = true;
            self.fetch_actions(cx);
            cx.notify();
        }
    }

    /// The wheel turned over the list.
    fn wheeled(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = f32::from(event.delta.pixel_delta(px(WHEEL_LINE)).y);
        let to = list::wheeled(&self.lines, self.scroll_top, -delta, self.viewport);
        if to != self.scroll_top {
            self.scroll_top = to;
            cx.notify();
        }
    }

    /// The paths of the file icons on screen: the rows as the list was last drawn, and the
    /// compact bar's favorites.
    fn paths_on_screen(&self) -> std::collections::HashSet<String> {
        let path = |row: &Row| match row_icon(row) {
            Icon::File { path, .. } => Some(path),
            _ => None,
        };
        list::visible(&self.lines, self.scroll_top, self.viewport)
            .filter_map(|at| self.lines[at].row())
            .filter_map(|index| self.rows.get(index).and_then(path))
            .chain(self.favorites.iter().filter_map(path))
            .collect()
    }

    /// The first ask for `path`'s icon: what the brain already holds in memory is kept at once,
    /// so this frame draws it, and the ask still goes (it checks the file, off this thread).
    pub(crate) fn first_ask(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(png) = self.brain.held_icon(path) {
            let forgotten = self.icons.answered(path.to_string(), Ok(Some(png)));
            self.icons_to_drop.extend(forgotten);
        }
        self.ask_icon(path.to_string(), cx);
    }

    /// The rows a viewport below those drawn: their icons are asked for now (what the brain
    /// holds kept at once, no picture made until drawn), so a key or a scroll down finds them
    /// answered.
    fn ask_ahead(&mut self, cx: &mut Context<Self>) {
        let ahead = list::visible(&self.lines, self.scroll_top + self.viewport, self.viewport);
        for at in ahead {
            let Some(index) = self.lines[at].row() else {
                continue;
            };
            let Some(Icon::File { path, .. }) = self.rows.get(index).map(row_icon) else {
                continue;
            };
            if matches!(self.icons.held(&path), Held::Unknown) {
                self.first_ask(&path, cx);
            }
        }
    }

    /// A row's file icon about to be drawn at `now`: one an earlier frame drew without an icon,
    /// drawn now, came late, and its fade starts here.
    fn icon_landing(&mut self, path: &str, now: std::time::Instant) {
        let Some(since) = self.icon_arrival.waiting.get(path).copied() else {
            return;
        };
        if self.icons.has_picture(path) {
            let picture = flashrail_core::icons::thumbnailed_name(path);
            let arrival = &mut self.icon_arrival;
            arrival.waiting.remove(path);
            arrival.arrived.insert(path.to_string(), now);
            let tally = if picture {
                &mut arrival.pictures
            } else {
                &mut arrival.tally
            };
            tally.late += 1;
            let after = now.saturating_duration_since(since).as_millis() as u64;
            tally.last_ms = tally.last_ms.max(after);
        } else if matches!(self.icons.held(path), Held::Answered(None) | Held::Failed) {
            self.icon_arrival.waiting.remove(path);
        }
    }

    /// A row's file icon drawn at `now`: counted once a path, at the first frame of its query's
    /// list that drew it (a picture file's apart); one with no icon yet waits from this frame.
    fn icon_counted(&mut self, path: &str, now: std::time::Instant) {
        if !self.icon_arrival.counted.insert(path.to_string()) {
            return;
        }
        let drawn = self.icons.has_picture(path);
        let waiting = matches!(self.icons.held(path), Held::Asking | Held::Unknown);
        let picture = flashrail_core::icons::thumbnailed_name(path);
        let arrival = &mut self.icon_arrival;
        let tally = if picture {
            &mut arrival.pictures
        } else {
            &mut arrival.tally
        };
        tally.of += 1;
        if drawn {
            tally.with += 1;
        } else if waiting {
            arrival.waiting.insert(path.to_string(), now);
        }
    }

    /// How strongly `path`'s icon is drawn at `now`: whole, unless it came after its row was
    /// drawn, when it comes in over [`ICON_FADE_MS`] from the frame that first drew it, easing
    /// out (whole at once with less motion asked for or with "Reduce effects").
    pub fn icon_strength(&self, path: &str, now: std::time::Instant) -> f32 {
        let reduced = self.reduce_motion
            || self.look.effects == flashrail_core::preferences::Effects::Reduced;
        let Some(since) = self.icon_arrival.arrived.get(path).filter(|_| !reduced) else {
            return 1.0;
        };
        let t = (now.saturating_duration_since(*since).as_secs_f32() * 1000.0 / ICON_FADE_MS)
            .clamp(0.0, 1.0);
        1.0 - (1.0 - t) * (1.0 - t)
    }

    /// When `path`'s icon was first drawn after its row, if it came late in the list on screen.
    pub fn icon_arrived(&self, path: &str) -> Option<std::time::Instant> {
        self.icon_arrival.arrived.get(path).copied()
    }

    /// How the row icons of this summon have arrived so far, every row but a picture file's:
    /// what its line will say first.
    pub fn icon_tally(&self) -> IconTally {
        self.icon_arrival.tally
    }

    /// How many row icons drawn without their icon have not been drawn with it or lettered yet.
    pub fn icons_waiting(&self) -> usize {
        self.icon_arrival.waiting.len()
    }

    /// Asks the brain for the icon of `path`, once, and draws again when it answers.
    pub(crate) fn ask_icon(&mut self, path: String, cx: &mut Context<Self>) {
        self.icons.asking(&path);
        let answer = self.brain.icon(path.clone());
        let asked = path.clone();
        // Held, not detached: the list changing drops it, and the wait with it.
        let wait = cx.spawn(async move |view, cx| {
            polled("an icon's answer", async move {
                let icon = answer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    view.icon_answered(path, icon, window, cx)
                });
            })
            .await
        });
        self.icon_asks.insert(asked, wait);
    }

    /// The brain answered the icon of `path`: it is kept, and the icons forgotten to make room
    /// are let go from GPUI's image cache and every window's texture atlas.
    pub fn icon_answered(
        &mut self,
        path: String,
        icon: Result<Option<Vec<u8>>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The ask that brought this is over; its handle is let go.
        self.icon_asks.remove(&path);
        let same = self.icons.holds(&path, &icon);
        for image in self.icons.answered(path, icon) {
            cx.drop_image(image, Some(window));
        }
        // The icon already drawn, answered again: nothing on screen changes.
        if !same {
            cx.notify();
        }
    }

    /// What the icons and marks hold, as the memory registry reads it.
    pub fn images_held(&self) -> Arc<std::sync::atomic::AtomicUsize> {
        self.images_held.clone()
    }

    fn count_images(&self) {
        self.images_held.store(
            self.icons.file_bytes() + self.icons.mark_bytes(),
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    /// Whether the launcher is up, as the memory registry reads it from any thread.
    pub fn images_in_use(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.images_in_use.clone()
    }

    /// A memory trim reached the launcher. While it is hidden or in the tray everything stays:
    /// the next summon's first frame draws these rows and marks at once, and an icon let go
    /// would come back as a lettered tile and then jump. Under memory pressure, a hidden
    /// launcher lets go of every file icon but those of the rows on screen, which the next
    /// summon's first frame draws, their textures too; the marks stay. Each icon let go is
    /// asked for again as its row is next drawn. One that comes while the launcher is up is
    /// kept, the highest, and applied as it is put away.
    pub fn trim(
        &mut self,
        level: flashrail_core::resources::Trim,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if level < flashrail_core::resources::Trim::Pressure {
            return;
        }
        if self.up {
            self.pending_trim = self.pending_trim.max(Some(level));
            return;
        }
        let keep = self.paths_on_screen();
        for image in self.icons.forget_but(&keep) {
            cx.drop_image(image, Some(window));
        }
        if let LauncherMode::Extension(state) = &mut self.mode {
            state.drain_images_into(&mut self.ext_images_to_drop);
        }
        if let LauncherMode::Store(state) = &mut self.mode {
            state.drain_images_into(&mut self.ext_images_to_drop);
        }
        if let LauncherMode::FolderBrowse(state) = &mut self.mode {
            state.list_task = None;
            state.preview_task = None;
            state.preview_gen += 1;
            state.preview_path = None;
            state.stash_images();
            state.flush_stale_images(window, cx);
        }
        self.flush_ext_images(window, cx);
        self.let_go_of_grain();
        self.count_images();
    }

    /// Memory is no longer low: a trim kept for the hide is dropped, since the reason for it has
    /// passed (twenty minutes on, the hide would otherwise empty every icon for a pressure long
    /// over).
    pub fn pressure_over(&mut self) {
        self.pending_trim = None;
    }

    /// The file preview strip follows the selection: a file row selected in the list is looked
    /// inside once the selection rests on it; leaving the files lets go of every look.
    fn look_at_selected(&mut self, cx: &mut Context<Self>) {
        let path = if !matches!(self.mode, LauncherMode::Root)
            || self.not_drawn.is_some()
            || !self.up
        {
            None
        } else {
            preview::path_of(self.rows.get(self.selected)).map(str::to_string)
        };
        match self.strip.select(path.as_deref()) {
            preview::Step::Stay => {}
            preview::Step::Forget => {
                self.preview_ask = None;
                self.brain.forget_file_previews();
            }
            preview::Step::Wait(wait) => {
                // The selection moved: the look of the file it left is no longer waited for.
                self.preview_ask = None;
                cx.spawn(async move |view, cx| {
                    polled("a file preview's wait", async move {
                        cx.background_executor().timer(preview::SETTLE).await;
                        let _ = view.update(cx, |view, cx| view.preview_settled(wait, cx));
                    })
                    .await
                })
                .detach();
            }
        }
    }

    /// The selection rested on a file: it is asked for, and the strip shows what it answers.
    fn preview_settled(&mut self, wait: u64, cx: &mut Context<Self>) {
        let Some(path) = self.strip.settled(wait) else {
            return;
        };
        let answer = self.brain.file_preview(path.clone());
        // Held, not detached: a new settle, or the selection leaving the file, drops it, and the
        // wait with it.
        self.preview_ask = Some(cx.spawn(async move |view, cx| {
            polled("a file preview's answer", async move {
                let found = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if view
                        .strip
                        .answered(&path, found.map(|seen| seen.map(Shown::of)))
                    {
                        cx.notify();
                    }
                });
            })
            .await
        }));
    }

    /// The file preview strip, over the list's right-hand columns: what it shows easing in and
    /// out on the 120 ms curve, and drawn on as it goes. Asked for in every frame, so its first
    /// showing eases from nothing.
    fn strip_element(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = cx.background_executor().now();
        let wanted = self.strip.drawn().map(|look| look.cloned());
        let shown = self
            .tweens
            .number(
                "preview",
                if wanted.is_some() { 1.0 } else { 0.0 },
                now,
                self.reduce_motion,
            )
            .clamp(0.0, 1.0);
        match wanted {
            Some(look) => {
                if let Some(before) = self.strip_last.replace(look.clone()).flatten() {
                    if look.as_ref() != Some(&before) {
                        let_go(before, window, cx);
                    }
                }
            }
            None if shown <= 0.0 => {
                if let Some(before) = self.strip_last.take().flatten() {
                    let_go(before, window, cx);
                }
                self.strip_shown = None;
                return None;
            }
            None => {}
        }
        self.strip_shown = Some(shown);
        let look = self.strip_last.clone()?;
        let colours = self.colours;
        let inside = match look {
            Some(Shown::Text(lines)) => {
                // As many lines as the strip is tall, cut off at its edge: a glance, not a reader.
                let fit = ((self.viewport / preview::TEXT_LINE).ceil() as usize).max(1);
                div()
                    .size_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .font(mono_font())
                    .text_size(px(preview::TEXT_SIZE))
                    .line_height(px(preview::TEXT_LINE))
                    // A step brighter than the rows' secondary words: thin 10 px strokes read
                    // lighter than their ink.
                    .text_color(colours.text_2)
                    .children(lines.iter().take(fit).map(|line| {
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(line.clone())
                    }))
            }
            Some(Shown::Picture(image)) => div()
                .size_full()
                .flex()
                .items_start()
                .justify_center()
                .child(
                    img(image)
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(PREVIEW_PICTURE_RADIUS))
                        .shadow(vec![glaze::shadow(colours.hairline, 0., 0., 0., 1., false)]),
                ),
            None => div(),
        };
        Some(
            glaze::face(
                // The popovers' face, a step above the selection fill it covers on every theme.
                colours.glaze.menu,
                ROW_RADIUS,
                div()
                    .absolute()
                    .top(px(preview::EDGE))
                    .bottom(px(preview::EDGE))
                    .right(px(self.strip_right()))
                    .w(px(preview::WIDTH))
                    .rounded(px(ROW_RADIUS))
                    .shadow(self.popover_shadow()),
            )
            .id("preview-strip")
            .debug_selector(|| "preview-strip".to_string())
            // It takes the pointer, as an opaque face over the rows: no row under it lights, and
            // a press on it selects nothing. The wheel still scrolls the list.
            .block_mouse_except_scroll()
            .opacity(shown)
            .p(px(preview::INSET))
            .child(inside)
            .into_any_element(),
        )
    }

    /// How far the strip's right edge is from the list's: its own edge, or while the scrollbar's
    /// thumb is drawn the track's width, so the thumb is never drawn over the strip.
    fn strip_right(&self) -> f32 {
        let (_, content) = list::tops(&self.lines);
        if list::thumb(self.scroll_top, self.viewport, content, CAP_HEIGHT).is_some() {
            SCROLLBAR
        } else {
            preview::EDGE
        }
    }

    /// How far shown the file preview strip was drawn in the last frame, while it is drawn.
    pub fn preview_drawn(&self) -> Option<f32> {
        self.strip_shown
    }

    /// Reads keystrokes with `reader` from now on.
    pub fn read_keys_with(&mut self, reader: fn(&KeystrokeEvent) -> KeyInput) {
        self.read_key = reader;
    }

    /// Reads the message loop through `message_loop` from now on.
    pub fn read_loop_with(&mut self, message_loop: MessageLoop) {
        self.message_loop = message_loop;
    }

    /// Writes each reading of the composition to `trace` from now on.
    pub fn trace_ime_with(&mut self, trace: Box<dyn FnMut(&str)>) {
        self.ime_trace = Some(trace);
    }

    /// Whether the field holds marked text now; marked text gone since it was last read is a
    /// composition that ended, at this step of the message loop and this tick.
    fn read_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let range = self
            .field
            .update(cx, |field, cx| field.marked_text_range(window, cx));
        let marked = range.is_some();
        if self.marked && !marked {
            self.composition_ended = Some(keys::Ended {
                step: (self.message_loop.step)(),
                tick: (self.message_loop.tick)(),
            });
        }
        self.marked = marked;
        if let Some(trace) = self.ime_trace.as_mut() {
            trace(&format!(
                "marked {range:?} ended at step {:?}",
                self.composition_ended
            ));
        }
    }

    /// Whether the key being handled is the IME's: marked text in the focused field at the
    /// key, or a composition that ended while this key's own message was being taken, after
    /// the key was queued. A composition's end answers for one key, the next.
    fn ime_has_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.read_composition(window, cx);
        let ended = self.composition_ended.take();
        let marked = self.marked && self.field_focused(window, cx);
        let now = (self.message_loop.step)();
        let time = (self.message_loop.message_time)();
        let theirs = keys::belongs_to_ime(marked, ended, now, time);
        if let Some(trace) = self.ime_trace.as_mut() {
            trace(&format!(
                "key {key} at step {now} time {time}: marked {marked}, ended at {ended:?}, the \
                 IME's {theirs}"
            ));
        }
        theirs
    }

    /// Keeps `subscription` for as long as the view lives.
    pub fn hold(&mut self, subscription: Subscription) {
        self._subscriptions.push(subscription);
    }

    pub fn set_colours(&mut self, colours: RowColours, cx: &mut Context<Self>) {
        self.colours = colours;
        cx.notify();
    }

    /// Asks who would answer a question, for the AI chip: as the view is made and whenever the
    /// preferences change. Not awaited by anything; an answer that failed hides the chip.
    pub fn read_ai(&mut self, cx: &mut Context<Self>) {
        let answer = self.brain.ai_ready();
        cx.spawn(async move |view, cx| {
            polled("who answers a question", async move {
                let asker = answer.await;
                let _ = view.update(cx, |view, cx| {
                    view.asker = asker.ok();
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Who the AI chip says would answer, while it is drawn.
    pub fn asker(&self) -> Option<&chip::Asker> {
        self.asker.as_ref()
    }

    /// Whether the AI chip's glass is lit: the pointer over it and over the window.
    pub fn chip_lit(&self) -> bool {
        self.chip_lit && self.pointer_here
    }

    /// A press on the AI chip: the settings' AI section.
    fn chip_pressed(&mut self, cx: &mut Context<Self>) {
        self.hide_hint(cx);
        self.settings(Some(chip::SETTINGS_SECTION.to_string()), cx);
    }

    /// The AI chip at the end of the search row, on a control's glaze: the provider's mark and
    /// who answers, with the Tab key once something is typed; or, with nobody set up, the words
    /// asking for that on the accent's fill, without the edge. Lit while the pointer is over it.
    fn ai_chip(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let asker = self.asker.clone()?;
        if let Some(s) = self.colours.spectral {
            return Some(self.quick_ai(asker, s, cx));
        }
        let face = chip::face(&asker, &self.query(cx));
        let colours = self.colours;
        let glaze = colours.glaze;
        let lit = self
            .tweens
            .number(
                "chip",
                if self.chip_lit() { 1.0 } else { 0.0 },
                cx.background_executor().now(),
                self.reduce_motion,
            )
            .clamp(0.0, 1.0);
        // `22ch` and a line box of the face's own height (`line-height: normal`).
        let run = window.text_style().to_run(1);
        let zero = window
            .text_system()
            .layout_line("0", px(ASKER_SIZE), &[run], None);
        let ch = f32::from(zero.width);
        let line = f32::from(zero.ascent + zero.descent).round();
        let unset = face == chip::Face::Unset;
        let name = chip::label(&face);
        let surface = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(ASKER_GAP))
            .pl(px(ASKER_INSET_START))
            .pr(px(ASKER_INSET_END))
            .py(px(ASKER_INSET_Y))
            // One height in every face, the Tab key's or not.
            .min_h(px(CAP_HEIGHT + 2.0 * ASKER_INSET_Y))
            .rounded(px(CAPSULE))
            .text_size(px(ASKER_SIZE))
            .line_height(px(line))
            .whitespace_nowrap()
            .cursor_pointer()
            // Unset, the words are the accent's matched-letter ink: the accent itself on the
            // dark themes, its brightest step on the light one, where the plain accent reads at
            // 3:1 on the chip's face.
            .text_color(if unset {
                colours.matched
            } else {
                glaze::mixed(colours.text_2, colours.text, lit)
            })
            .when(!unset, |this| {
                this.shadow(vec![glaze::shadow(glaze.edge, 0., 0., 0., 1., false)])
            });
        let surface = glaze::face(
            if unset { glaze.unset } else { glaze.control },
            CAPSULE,
            surface,
        )
        .id("ai-chip")
        .role(Role::Button)
        .aria_label(name)
        .debug_selector(|| "ai-chip".to_string())
        .child(glaze.control_rim(CAPSULE, lit))
        .child(glaze.control_spec(CAPSULE, 140.0, lit))
        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
            guard("a press on the AI chip", || view.chip_pressed(cx))
        }));
        let content = match face {
            chip::Face::Unset => div().relative().child(chip::UNSET),
            chip::Face::Ready { mark, who, tab } => {
                let ink = colours.text.to_rgb();
                let drawn = self.icons.ai_mark(
                    &mark,
                    ASKER_MARK as u32,
                    (
                        (ink.r * 255.0) as u8,
                        (ink.g * 255.0) as u8,
                        (ink.b * 255.0) as u8,
                    ),
                );
                // The Tab key comes and goes over the 120 ms state curve: the room it takes
                // opens with it and it fades in, so the chip widens rather than jumping.
                let shown = self
                    .tweens
                    .number(
                        "chip-tab",
                        if tab { 1.0 } else { 0.0 },
                        cx.background_executor().now(),
                        self.reduce_motion,
                    )
                    .clamp(0.0, 1.0);
                let mut style = window.text_style();
                style.font_weight = FontWeight::MEDIUM;
                let tab_width = f32::from(
                    window
                        .text_system()
                        .layout_line("Tab", px(CAP_SIZE), &[style.to_run(3)], None)
                        .width,
                );
                let room = ASKER_GAP + (tab_width + 2.0 * CAP_INSET).max(CAP_WIDTH).ceil();
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ASKER_WHO_GAP))
                            .min_w_0()
                            .child(img(drawn).size(px(ASKER_MARK)).flex_none())
                            .child(
                                div()
                                    .debug_selector(|| "ai-chip-who".to_string())
                                    .max_w(px(chip::WHO_CH * ch))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(who),
                            ),
                    )
                    // The room is a spacer that only takes the width; the key is laid out whole
                    // at its right, faded. At rest nothing clips it, so its drop shadow is drawn
                    // on every side. While it comes and goes it is clipped to the room opened so
                    // far, widened by the shadow's reach on the right and at the foot, so it never
                    // lies over the name sliding out from under it.
                    .when(tab || shown > 0.0, |this| {
                        let key = div()
                            .absolute()
                            .top_0()
                            .w(px(room))
                            .pl(px(ASKER_GAP))
                            .opacity(shown)
                            .child(
                                keycap_on("Tab", colours, CapSeat::Raised)
                                    .debug_selector(|| "ai-chip-tab".to_string())
                                    .child(style_probe("ai-chip-tab", &self.styles)),
                            );
                        let placed = if shown >= 1.0 {
                            key.right_0()
                        } else {
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .w(px(room * shown + KEY_SHADOW_REACH))
                                .h(px(CAP_HEIGHT + KEY_SHADOW_REACH))
                                .overflow_hidden()
                                .child(key.right(px(KEY_SHADOW_REACH)))
                        };
                        this.child(
                            div()
                                .flex_none()
                                .relative()
                                .w(px(room * shown))
                                .h(px(CAP_HEIGHT))
                                .child(placed),
                        )
                    })
            }
        };
        Some(
            self.hinted(HintOn::Chip, surface, cx)
                .child(content)
                .into_any_element(),
        )
    }

    /// Spectral's Quick AI control at the end of the search row (SECTION-CE 4.7): its mark, its
    /// label in `--text-2` (lifted to `--text-1` under the pointer, no fill) and the Tab key in
    /// the quiet cap every hint wears. The mark is the provider's once somebody is set up, in
    /// the label's ink; before, a white sparkle with a cyan and a magenta copy split a little
    /// either side under it (the white alone with effects reduced). A press opens the AI
    /// settings; who answers is in its tooltip and accessible name.
    fn quick_ai(&mut self, asker: chip::Asker, s: Spectral, cx: &mut Context<Self>) -> AnyElement {
        let colours = self.colours;
        let control = chip::control(&asker);
        let name = chip::label(&chip::face(&asker, &self.query(cx)));
        let ink = if self.chip_lit() {
            colours.text
        } else {
            colours.text_2
        };
        let mark = match &control.mark {
            Some(id) => {
                let rgb = ink.to_rgb();
                let drawn = self.icons.ai_mark(
                    id,
                    QUICK_AI_MARK as u32,
                    (
                        (rgb.r * 255.0).round() as u8,
                        (rgb.g * 255.0).round() as u8,
                        (rgb.b * 255.0).round() as u8,
                    ),
                );
                img(drawn)
                    .size(px(QUICK_AI_MARK))
                    .flex_none()
                    .into_any_element()
            }
            None => {
                let split = self.effects_on();
                let [cyan, _, magenta, _, _] = s.fringe;
                let mut copies = Vec::new();
                if split {
                    for (colour, alpha, (x, y)) in [
                        (cyan, 0.7, (-SPARKLE_SPLIT, SPARKLE_SPLIT)),
                        (magenta, 0.6, (SPARKLE_SPLIT, -SPARKLE_SPLIT)),
                    ] {
                        let drawn = self.icons.mark(
                            SPARKLE,
                            QUICK_AI_MARK as u32,
                            (
                                fill_of(colour).0,
                                fill_of(colour).1,
                                fill_of(colour).2,
                                alpha,
                            ),
                        );
                        copies.push(
                            img(drawn)
                                .debug_selector(|| "sparkle-split".to_string())
                                .absolute()
                                .left(px(x))
                                .top(px(y))
                                .size(px(QUICK_AI_MARK)),
                        );
                    }
                }
                let white = self
                    .icons
                    .mark(SPARKLE, QUICK_AI_MARK as u32, fill_of(s.light));
                div()
                    .debug_selector(|| "sparkle".to_string())
                    .flex_none()
                    .relative()
                    .size(px(QUICK_AI_MARK))
                    .children(copies)
                    .child(
                        img(white)
                            .absolute()
                            .top_0()
                            .left_0()
                            .size(px(QUICK_AI_MARK)),
                    )
                    .into_any_element()
            }
        };
        let surface = div()
            .id("ai-chip")
            .role(Role::Button)
            .aria_label(name)
            .debug_selector(|| "ai-chip".to_string())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(ASKER_GAP))
            .cursor_pointer()
            .text_size(px(SPECTRAL_META_SIZE))
            .text_color(ink)
            .whitespace_nowrap()
            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                guard("a press on the Quick AI control", || view.chip_pressed(cx))
            }));
        self.hinted(HintOn::Chip, surface, cx)
            .child(mark)
            .child(
                div()
                    .debug_selector(|| "ai-chip-label".to_string())
                    .child(control.label),
            )
            .when(control.tab, |this| {
                this.child(
                    quiet_cap(&[footer::legend("Tab")], &s, CapSeat::Raised)
                        .debug_selector(|| "ai-chip-tab".to_string()),
                )
            })
            .into_any_element()
    }

    /// The launcher's size and mode, from now on: compact or not, and whether its bar draws the
    /// favorites, which are asked for when it now does.
    pub fn set_size(
        &mut self,
        size: flashrail_core::presenter::LauncherSize,
        cx: &mut Context<Self>,
    ) {
        let favorites_before = self.compact.is_some_and(|compact| compact.favorites);
        let mode_before = self.compact.is_some();
        self.compact = size.compact;
        self.open_height = size.height as f32;
        self.fold_at = self.fold_to(cx);
        if self.compact.is_some_and(|compact| compact.favorites) {
            if !favorites_before {
                self.read_favorites(cx);
            }
        } else {
            self.favorites.clear();
            self.favorite_at = None;
        }
        // The rows were asked for under the other mode: the empty bar holds none, and the
        // expanded list holds the root list. A view made before its mode is set asked for the
        // first answer under the wrong one, which this search outdates.
        if self.compact.is_some() != mode_before {
            self.closing = None;
            self.search(cx);
        }
        cx.notify();
    }

    /// Whether the launcher shows its bar alone: compact, with nothing in the field and
    /// nothing said below it, or put aside by a window that is not Flashrail's.
    pub fn bar_only(&self, cx: &gpui_kit::App) -> bool {
        self.compact.is_some()
            && flashrail_core::launcher::fold::shows_bar(&self.query(cx), self.below(), self.away)
    }

    /// Whether the view has something to say under the bar: a view it does not draw, a status
    /// line, a failed search, the update pill, an open menu or panel, or an embedded sub-view.
    fn below(&self) -> bool {
        !matches!(self.mode, LauncherMode::Root)
            || self.card.is_some()
            || self.permission_ask.is_some()
            || self.not_drawn.is_some()
            || !self.status.is_empty()
            || self.search_failed.is_some()
            || self.update_pill_shown().is_some()
            || self.menu.is_some()
            || self.panel.is_some()
    }

    /// Asks the drain to open or close the fold when what the view shows under the bar has
    /// changed; the one place a fold is asked for. Answers whether it just opened. A close
    /// leaves the results on screen for the fold to shrink over, and reads the favorites again,
    /// as a pin made in this summon is in the bar when it closes.
    pub(crate) fn settle(&mut self, cx: &mut Context<Self>) -> bool {
        use flashrail_core::launcher::fold::FoldTo;
        self.shows_changed(cx);
        if self.compact.is_none() {
            return false;
        }
        let to = self.fold_to(cx);
        if to == self.fold_at {
            return false;
        }
        let was = std::mem::replace(&mut self.fold_at, to);
        self.send.send(Command::Fold(to));
        if to == FoldTo::Open {
            self.closing = None;
            return true;
        }
        if was != FoldTo::Open {
            return false;
        }
        if self.up && !self.rows.is_empty() {
            self.closing = Some(Closing {
                rows: self.rows.clone(),
                lines: self.lines.clone(),
                actions: self.actions.clone(),
                selected: self.selected,
                scroll_top: self.scroll_top,
                showing: self.showing.clone(),
                since: std::time::Instant::now(),
            });
        }
        self.favorite_at = None;
        if self.compact.is_some_and(|compact| compact.favorites) {
            self.read_favorites(cx);
        }
        false
    }

    /// The launcher lost the keyboard to a window that is not Flashrail's and the blur guard
    /// kept it up: a compact launcher folds back to its bar, its text kept.
    pub fn kept_away(&mut self, cx: &mut Context<Self>) {
        if self.compact.is_some() && !self.away {
            self.away = true;
            self.settle(cx);
            cx.notify();
        }
    }

    /// The window is in front again: a compact launcher with text opens its results again.
    fn came_back(&mut self, cx: &mut Context<Self>) {
        if self.away {
            self.away = false;
            if self.settle(cx) && self.rows.is_empty() {
                self.search(cx);
            }
            cx.notify();
        }
    }

    /// Whether the launcher was put aside by another window and has not come back.
    pub fn is_away(&self) -> bool {
        self.away
    }

    /// Tells the fold the placement it was given: the launcher is placed as its bar, its bar
    /// and widget row, or open, as the view stands now. Answers which.
    pub fn placed_fold(&mut self, cx: &gpui_kit::App) -> flashrail_core::launcher::fold::FoldTo {
        let to = self.fold_to(cx);
        if self.compact.is_some() {
            self.fold_at = to;
        }
        to
    }

    /// Where a compact launcher folds as the view stands now ([`fold::fold_to`]): its row
    /// counts as showing whenever it would show with the launcher up, so a summon is placed at
    /// the row's height at once rather than as the bar and then grown.
    pub fn fold_to(&self, cx: &gpui_kit::App) -> flashrail_core::launcher::fold::FoldTo {
        flashrail_core::launcher::fold::fold_to(
            &self.query(cx),
            self.below(),
            self.away,
            self.row_would_show(cx),
        )
    }

    /// The open window's height, in logical pixels, as the screen it is placed on lets it be.
    pub fn set_open_height(&mut self, height: f32, cx: &mut Context<Self>) {
        if self.open_height != height {
            self.open_height = height;
            cx.notify();
        }
    }

    /// The favorites the compact bar draws, and which is which.
    pub fn favorites(&self) -> &[Row] {
        &self.favorites
    }

    /// The favorite the keyboard is on in the bar, if it is on one.
    pub fn favorite_focus(&self) -> Option<usize> {
        self.favorite_at
    }

    /// Asks the brain for the favorites the bar draws.
    fn read_favorites(&mut self, cx: &mut Context<Self>) {
        let answer = self.brain.favorites();
        cx.spawn(async move |view, cx| {
            polled("the favorites", async move {
                let favorites = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if view.compact.is_some_and(|compact| compact.favorites) {
                        view.favorites = favorites;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// The favorite at `index` pressed in the bar: opened as Enter opens a row.
    pub fn open_favorite(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.favorites.get(index).cloned() else {
            return;
        };
        self.open_row(row, cx);
    }

    /// The look the window is drawn in and the face its words take, from now on.
    pub fn set_look(
        &mut self,
        look: flashrail_core::presenter::Look,
        face: crate::ui::theme::Typeface,
        cx: &mut Context<Self>,
    ) {
        self.look = look;
        self.face = face.clone();
        if let Some(view) = self.answer_view().cloned() {
            view.update(cx, |view, cx| view.set_look(look, face, cx));
        }
        cx.notify();
    }

    /// The theme the window is drawn in now.
    pub fn theme(&self) -> flashrail_core::preferences::Theme {
        self.look.theme
    }

    /// The face the launcher's words take now.
    pub fn face(&self) -> &crate::ui::theme::Typeface {
        &self.face
    }

    /// The theme's chroma wash at the window's size, drawn again when the theme, its strength or
    /// the size changed since the last one; the one it replaces let go of in GPUI's caches.
    fn wash(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<gpui_kit::Image>> {
        // At the size the frame is laid out at, which the wash fills: a compact launcher's
        // window changes height at every frame of a fold while its frame holds the open height,
        // and a wash drawn at the window's own size was worked out again at each of them.
        let width = window.viewport_size().width;
        let height = self.frame_height(window, cx);
        let wanted = WashFor {
            theme: self.look.theme,
            strength: (self.look.chroma_strength.clamp(0.0, 2.0) * 1000.0).round() as u32,
            width: f32::from(width).round() as u32,
            height: height.round() as u32,
        };
        if self.wash.as_ref().map(|(drawn, _)| *drawn) != Some(wanted) {
            if let Some((_, Some(old))) = self.wash.take() {
                if let Some(render) = old.clone().get_render_image(window, cx) {
                    cx.drop_image(render, Some(window));
                }
                old.remove_asset(cx);
            }
            let png = crate::ui::paint::chroma(wanted.theme).and_then(|layers| {
                crate::ui::paint::wash_png(
                    &layers,
                    wanted.strength as f32 / 1000.0,
                    wanted.width,
                    wanted.height,
                )
            });
            // Kept even when there is nothing to draw, so it is not worked out at every frame.
            self.wash = Some((
                wanted,
                png.map(|png| {
                    Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png))
                }),
            ));
        }
        self.wash.as_ref().and_then(|(_, image)| image.clone())
    }

    /// Whether Spectral's effects are drawn: the grain, the fringe and the coloured light. Off in
    /// every other theme, and in Spectral with "Reduce effects".
    pub fn effects_on(&self) -> bool {
        self.colours.spectral.is_some()
            && self.look.effects == flashrail_core::preferences::Effects::Full
    }

    /// Spectral's grain for a window `width` by `height` logical pixels at `scale` in the
    /// material `m`: worked out the first time a frame asks for it at that size, scale and
    /// material and kept while they hold; none, and the specks let go of, while the look draws
    /// no grain.
    fn grain(
        &mut self,
        m: Option<crate::ui::material::Material>,
        (width, height): (f32, f32),
        scale: f32,
    ) -> Option<Grained> {
        let Some(m) = m.filter(|_| self.effects_on()) else {
            self.let_go_of_grain();
            return None;
        };
        let device = |logical: f32| (logical * scale).round().max(0.0) as u32;
        let (w, h, s) = (
            device(width),
            device(height),
            (scale * 1000.0).round() as u32,
        );
        let same = self
            .grain
            .as_ref()
            .is_some_and(|g| (g.width, g.height, g.scale) == (w, h, s) && g.material == m);
        if !same {
            use crate::ui::material::{reflection, spill};
            let peak = m.light.intensity;
            // The upper light's grain stays above the search row's line, fading out over the
            // last of it, so no result row is grained; its light falls on past it, smooth.
            let reach = device(SEARCH_HEIGHT).min(h);
            let fade = device(GRAIN_FADE).max(1);
            let top: Vec<_> =
                crate::ui::grain::specks(&spill(&m, width), peak, &m, w, 0..reach, scale)
                    .into_iter()
                    .map(|speck| crate::ui::grain::Speck {
                        alpha: speck.alpha * ((reach - speck.y) as f32 / fade as f32).min(1.0),
                        ..speck
                    })
                    .collect();
            // The reflection's grain stays in the footer's band it is drawn in.
            let up = device(FOOT_ROOM).min(h);
            let bottom = crate::ui::grain::specks(
                &reflection(&m, width, height),
                peak,
                &m,
                w,
                h - up..h,
                scale,
            );
            self.grain = Some(Grained {
                width: w,
                height: h,
                scale: s,
                material: m,
                top: top.into(),
                bottom: bottom.into(),
            });
        }
        self.grain.clone()
    }

    /// The grain's specks let go of, if any were worked out.
    fn let_go_of_grain(&mut self) {
        self.grain = None;
    }

    /// The key hints Spectral's footer drew last, in order, each by its id with its words.
    pub fn hints_drawn(&self) -> &[(&'static str, String)] {
        &self.hints_drawn
    }

    /// How many specks of grain are held now, under the upper light and the bottom's
    /// reflection.
    pub fn grain_held(&self) -> (usize, usize) {
        self.grain
            .as_ref()
            .map_or((0, 0), |g| (g.top.len(), g.bottom.len()))
    }

    /// How far the summon's light has risen at `now`, as the strength the lit edges are drawn
    /// at (40 % to full) and the fringe's multiple of its own (twice to once), over [`RISE_MS`]
    /// from the summon's first frame. Full at once with less motion asked for, with effects
    /// reduced, or outside Spectral; once risen, nothing asks for another frame.
    fn light_rise(&self, now: std::time::Instant) -> (f32, f32) {
        if self.reduce_motion || !self.effects_on() {
            return (1.0, 1.0);
        }
        let Some(since) = self.light_since else {
            return (1.0, 1.0);
        };
        let t =
            (now.saturating_duration_since(since).as_secs_f32() * 1000.0 / RISE_MS).clamp(0.0, 1.0);
        // Out of the summon on an ease that settles: quick at first, gentle at the end.
        let eased = 1.0 - (1.0 - t).powi(3);
        (0.4 + 0.6 * eased, 2.0 - eased)
    }

    /// Whether the summon's light is still rising: a probe for the frames it asks for.
    pub fn light_rising(&self, now: std::time::Instant) -> bool {
        self.light_rise(now) != (1.0, 1.0)
    }

    /// The row the pointer last moved over, while it has not left the list.
    pub fn pointer_row(&self) -> Option<usize> {
        self.pointer_row
    }

    /// The row under the pointer in the last frame drawn.
    pub fn under_pointer(&self) -> Option<usize> {
        self.under_pointer
    }

    /// The face the run of words `name` was painted in last: `field`, `answer-title`,
    /// `alias-chip`.
    pub fn painted_in(&self, name: &str) -> Option<Painted> {
        self.styles.borrow().get(name).cloned()
    }

    /// The fill the footer control `id` (`footer-actions`, `flashrail-menu`, ...) was drawn in last.
    pub fn footer_fill(&self, id: &str) -> Option<Hsla> {
        self.footer_fills.get(id).copied()
    }

    /// The fill the Flashrail menu's entry `at` was drawn in last, if the menu was drawn.
    pub fn menu_fill(&self, at: usize) -> Option<Hsla> {
        self.menu_fills.get(at).copied()
    }

    /// The letters lit in each action panel entry's title as last drawn, in order.
    pub fn panel_lit(&self) -> &[Option<std::ops::Range<usize>>] {
        &self.panel_lit
    }

    /// The fill the row at `index` was drawn in last, if it was drawn.
    pub fn row_fill(&self, index: usize) -> Option<Hsla> {
        self.fills.get(&index).copied()
    }

    /// The row under the pointer, from where the pointer is and the list's fixed geometry,
    /// whatever the last input was: a key leaves the row lit, as a stylesheet's `:hover` stays,
    /// and a keyboard scroll lights the row it brings under a still pointer. None while a
    /// popover is open over the list (its scrim takes the pointer) or the list is not drawn,
    /// and while the pointer is off the window or has not moved since the summon.
    fn row_under_pointer(&self, window: &Window) -> Option<usize> {
        if !self.pointer_here || !self.pointer_in_list {
            return None;
        }
        self.row_at_mouse(window)
    }

    /// Where the list starts down the window now: [`list_top`] with the widget row as it shows.
    pub(crate) fn list_top(&self) -> f32 {
        list_top(self.widgets.shown)
    }

    /// The widget row: Flashrail's own cards drawn from their feeds, laid on the slab's grid; the
    /// focused card ringed, a press on a card focusing it.
    fn widget_row(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let icons = std::cell::RefCell::new(std::mem::take(&mut self.icons));
        let row = self.widget_row_with(&icons, cx);
        self.icons = icons.into_inner();
        row
    }

    /// [`Self::widget_row`], drawing extension cards' icons through `icons`.
    fn widget_row_with(
        &self,
        icons: &std::cell::RefCell<crate::ui::icons::Icons>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let inks = crate::ui::cards::inks(&self.colours);
        let now_ms = crate::ui::media::unix_ms();
        let playing = self.playing_now(cx);
        let feeds = crate::ui::cards::Feeds {
            world: &self.widgets.world,
            weather: self.widgets.weather.as_ref(),
            weather_loading: self.widgets.weather_loading,
            place_named: !self.widgets.prefs.place.name.is_empty(),
            seconds: self.widgets.prefs.seconds,
            playing: &playing,
            now: now_ms,
        };
        let focused = self.card_focused();
        let shown = self.row_cards();
        let widths = self.row_widths(&shown);
        let cards = shown
            .into_iter()
            .zip(widths.iter())
            .enumerate()
            .filter_map(|(at, (mut card, width))| {
                card.units = width.round() as u8;
                let content = match crate::ui::cards::built_in(&card.id, card.units, &inks, &feeds)
                {
                    Some(content) => content,
                    None => crate::ui::cards::extension(
                        self.card_shown(&card.id),
                        self.own_picture(&card.id).as_ref(),
                        card.units,
                        (&inks, &self.colours),
                        now_ms,
                        &|icon, size| self.card_icon(&card.id, icon, size, icons),
                    ),
                };
                let stale = self.card_stale(&card.id);
                let face = crate::ui::cards::surface(&inks, false)
                    .debug_selector(move || format!("card-{at}"))
                    .when(stale, |face| face.opacity(STALE_CARD))
                    .when(focused == Some(at), |face| {
                        face.debug_selector(|| "card-focused".to_string())
                            .border_color(inks.ring)
                    })
                    .children(content)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _, _, cx| {
                            guard("a press on a widget card", || {
                                view.root_focus =
                                    flashrail_core::launcher::focus::RootFocus::Row(at);
                                view.warm_focused_card(cx);
                                cx.notify();
                            })
                        }),
                    );
                Some((card, face))
            })
            .collect();
        let held = self.row_drag.as_ref().map(|drag| drag.at);
        let over = self.row_grip_over.filter(|_| self.pointer_here);
        let grip = |at: usize| {
            let line = if held == Some(at) {
                crate::ui::cards::GRIP_HELD
            } else if over == Some(at) {
                crate::ui::cards::GRIP_HOVER
            } else {
                0.0
            };
            div()
                .id(("row-grip", at))
                .debug_selector(move || format!("row-grip-{at}"))
                .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                    guard("the pointer over a gap in the widget row", || {
                        let now = hovered
                            .then_some(at)
                            .or(view.row_grip_over.filter(|was| *was != at));
                        if view.row_grip_over != now {
                            view.row_grip_over = now;
                            cx.notify();
                        }
                    })
                }))
                .cursor(gpui_kit::CursorStyle::ResizeLeftRight)
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                        guard("a press on a gap in the widget row", || {
                            cx.stop_propagation();
                            view.row_drag_started(at, f32::from(event.position.x), cx);
                        })
                    }),
                )
                .child(
                    div()
                        .w(px(crate::ui::cards::GRIP_WIDTH))
                        .h(px(crate::ui::cards::GRIP_LENGTH))
                        .rounded(px(crate::ui::cards::GRIP_WIDTH / 2.0))
                        .bg(inks.meta)
                        .opacity(line),
                )
        };
        crate::ui::cards::row(cards, &widths, self.list_width, grip)
    }

    /// The card that has the keyboard, while one does and the row shows.
    pub fn card_focused(&self) -> Option<usize> {
        match self.root_focus {
            flashrail_core::launcher::focus::RootFocus::Row(at) if self.widgets.shown => Some(at),
            _ => None,
        }
    }

    /// A key at the root that the widget row's focus answers ([`focus::route`]): answers
    /// whether it was spent here; a key that leaves a card goes on to the list.
    fn card_key(
        &mut self,
        input: &KeyInput,
        outcome: &Outcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use flashrail_core::launcher::focus::{self, Done, Inputs, RootFocus};
        use flashrail_core::widgets::row::RowChange;
        let movement = match outcome {
            Outcome::Handled(KeyAction::Move(movement)) => Some(*movement),
            _ => None,
        };
        let cards = self.row_cards();
        let at = Inputs {
            focus: self.root_focus,
            shows: self.widgets.shown,
            cards: cards.len(),
            selected: self.selected,
            folded: self.compact.is_some()
                && self.fold_at == flashrail_core::launcher::fold::FoldTo::Row,
        };
        let Some(done) = focus::route(input, movement, &at) else {
            return false;
        };
        let id_at = |at: usize| cards.get(at).map(|card| card.id.clone());
        match done {
            Done::Focus(to) => {
                self.root_focus = to;
                if to == RootFocus::List {
                    self.reveal();
                }
            }
            Done::Leave => {
                self.root_focus = RootFocus::List;
                cx.notify();
                return false;
            }
            Done::Recall => {
                self.root_focus = RootFocus::List;
                self.recalled(Move::Previous, window, cx);
            }
            Done::Stay => {}
            Done::Open(at) => {
                if let Some(id) = id_at(at) {
                    self.open_card(&id, cx);
                }
            }
            Done::Actions(at) => self.open_card_panel(at),
            Done::Resize(at, larger) => {
                if let Some(id) = id_at(at) {
                    self.change_card(RowChange::Resize(id.clone(), larger), Some(id), cx);
                }
            }
            Done::Shift(at, left) => {
                if let Some(id) = id_at(at) {
                    self.change_card(RowChange::Shift(id.clone(), left), Some(id), cx);
                }
            }
        }
        self.warm_focused_card(cx);
        cx.notify();
        true
    }

    /// A card's primary action: Now Playing plays and pauses, Flashrail's other cards open their
    /// settings, an extension's runs its first action.
    fn open_card(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.plays(id).is_some() {
            self.press_media(flashrail_core::media::Press::Toggle, cx);
        } else if flashrail_core::widgets::row::is_built_in(id) {
            self.set_up_card(id);
        } else {
            self.press_card(id, cx);
        }
    }

    /// Opens the settings of Flashrail's own card `id`.
    fn set_up_card(&mut self, id: &str) {
        self.brain.open_settings(Some(format!("widgets:{id}")));
    }

    /// The track the card `id` plays and pauses, when it is Now Playing and one is on.
    pub(crate) fn plays(&self, id: &str) -> Option<&flashrail_core::media::Track> {
        (id == flashrail_core::widgets::row::NOW_PLAYING)
            .then_some(self.widgets.media.playing.track.as_ref())
            .flatten()
    }

    /// What the card `id` offers while a track is on: the player's buttons that would do something.
    fn media_entries(&self, id: &str) -> Vec<panel::Entry> {
        use flashrail_core::media::Press;
        let Some(track) = self.plays(id) else {
            return Vec::new();
        };
        MEDIA_ACTIONS
            .into_iter()
            .filter(|(press, _)| match press {
                Press::Toggle => true,
                Press::Next => track.can_next,
                Press::Previous => track.can_previous,
            })
            .map(|(press, id)| {
                let (title, icon) = match press {
                    Press::Toggle if track.playing => ("Pause", "Pause"),
                    Press::Toggle => ("Play", "Play"),
                    Press::Next => ("Next Track", "Forward"),
                    Press::Previous => ("Previous Track", "Rewind"),
                };
                panel::Entry {
                    id: id.to_string(),
                    title: title.to_string(),
                    icon,
                    primary: press == Press::Toggle,
                    shortcut: None,
                    danger: false,
                }
            })
            .collect()
    }

    /// Opens the action panel on the card at `at`: the changes that would do something to it,
    /// and its settings.
    fn open_card_panel(&mut self, at: usize) {
        use flashrail_core::widgets::row::{card_actions, title_of, CardAction};
        let cards = self.row_cards();
        let Some(card) = cards.get(at) else {
            return;
        };
        let media = self.media_entries(&card.id);
        let own = self.card_entries(&card.id);
        let has_own = !own.is_empty() || !media.is_empty();
        let own = own.into_iter().enumerate().map(|(at, action)| panel::Entry {
            id: format!("{WIDGET_ACTION}{at}"),
            title: action.title.clone(),
            icon: "ArrowRight",
            primary: at == 0,
            shortcut: None,
            danger: action.destructive,
        });
        let entries = media
            .into_iter()
            .chain(own)
            .chain(card_actions(&cards, at).into_iter().map(|action| panel::Entry {
                id: action.id().to_string(),
                title: action.title().to_string(),
                icon: match action {
                    CardAction::Configure => "Gear",
                    CardAction::MoveLeft => "ArrowLeft",
                    CardAction::MoveRight => "ArrowRight",
                    CardAction::MakeLarger => "Plus",
                    CardAction::MakeSmaller => "Minus",
                    CardAction::Remove => "Trash",
                },
                primary: !has_own && action == CardAction::Configure,
                shortcut: None,
                danger: action == CardAction::Remove,
            }))
            .collect();
        self.panel = Some(Panel {
            card: Some(CardPanel {
                id: card.id.clone(),
                title: flashrail_core::widgets::installed::find(&self.widget_runs.installed, &card.id)
                    .map_or_else(|| title_of(&card.id), |record| record.title.clone()),
                entries,
            }),
            ..Panel::default()
        });
    }

    /// Opens the card `id`'s action panel again when it is open without the widget's own actions
    /// and its run has now drawn some.
    pub(crate) fn refresh_card_panel(&mut self, id: &str, cx: &mut Context<Self>) {
        let lacking = self.panel.as_ref().and_then(|panel| panel.card.as_ref()).is_some_and(|card| {
            card.id == id && !card.entries.iter().any(|e| e.id.starts_with(WIDGET_ACTION))
        });
        if !lacking || self.card_entries(id).is_empty() {
            return;
        }
        if let Some(at) = self.row_cards().iter().position(|card| card.id == id) {
            self.open_card_panel(at);
            cx.notify();
        }
    }

    /// Runs a card panel's entry `entry` on the card `id`.
    fn run_card_action(&mut self, id: &str, entry: &str, cx: &mut Context<Self>) {
        use flashrail_core::widgets::row::CardAction;
        if let Some((press, _)) = MEDIA_ACTIONS.into_iter().find(|(_, named)| *named == entry) {
            self.press_media(press, cx);
            return;
        }
        if let Some(at) = entry
            .strip_prefix(WIDGET_ACTION)
            .and_then(|at| at.parse::<usize>().ok())
        {
            let session = self
                .widget_runs
                .by_card
                .get(id)
                .and_then(|run| run.session.clone());
            if let (Some(session), Some(action)) = (session, self.card_entries(id).get(at).cloned())
            {
                self.run_card_entry(session, action, cx);
            }
            return;
        }
        let Some(action) = CardAction::of(entry) else {
            return;
        };
        match action.change(id) {
            Some(change) => {
                let follow = (action != CardAction::Remove).then(|| id.to_string());
                if action == CardAction::Remove {
                    self.forget_run(id);
                }
                self.change_card(change, follow, cx);
            }
            None => match flashrail_core::widgets::row::extension_of(id) {
                Some((extension, widget)) => {
                    self.brain
                        .open_settings(Some(crate::ui::extension::preferences_deep_link(
                            extension,
                            Some(widget),
                        )));
                }
                None => self.set_up_card(id),
            },
        }
    }

    /// Asks the brain to change the row, then shows the row it saved, the focus on the card
    /// `follow` where it went (or kept on the row's last card when the focused card is gone);
    /// a refusal shows its sentence in the foot.
    pub(crate) fn change_card(
        &mut self,
        change: flashrail_core::widgets::row::RowChange,
        follow: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let answer = self.brain.change_card(change);
        cx.spawn(async move |view, cx| {
            polled("a change to the widget row", async move {
                let changed = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match changed {
                        Ok(widgets) => {
                            view.widgets.prefs = widgets;
                            view.refocus_card(follow.as_deref());
                            view.settle(cx);
                        }
                        Err(why) => view.status = footer::sentence(&why),
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Puts the card focus on `follow` in the row as it is now, or keeps it in range.
    fn refocus_card(&mut self, follow: Option<&str>) {
        use flashrail_core::launcher::focus::RootFocus;
        let cards = self.row_cards();
        let RootFocus::Row(at) = self.root_focus else {
            return;
        };
        self.root_focus = match follow.and_then(|id| cards.iter().position(|one| one.id == id)) {
            Some(to) => RootFocus::Row(to),
            None if cards.is_empty() => RootFocus::List,
            None => RootFocus::Row(at.min(cards.len() - 1)),
        };
    }

    /// The row the mouse is over by the list's geometry alone: the one source of which row the
    /// pointer is on, for the row lit under it and the row it last moved over, so the two cannot
    /// name different rows where the drawn hitboxes are snapped to device pixels and the rows'
    /// own edges are not (125 % and 175 %).
    fn row_at_mouse(&self, window: &Window) -> Option<usize> {
        if self.menu.is_some() || self.panel.is_some() || self.not_drawn.is_some() {
            return None;
        }
        let at = window.mouse_position();
        let (x, y) = (f32::from(at.x), f32::from(at.y) - self.list_top());
        let width = f32::from(window.viewport_size().width);
        if x < LIST_INSET || x >= width - LIST_INSET || y < 0.0 || y >= self.viewport {
            return None;
        }
        // The file preview strip covers the rows' right-hand columns.
        if self.strip_shown.is_some() && x >= width - self.strip_right() - preview::WIDTH {
            return None;
        }
        list::row_at(&self.lines, y + self.scroll_top)
    }

    /// Whether a state change was still moving in the last frame drawn.
    pub fn state_moving(&self) -> bool {
        self.tweens.moving || self.icons_fading
    }

    /// The size, in logical pixels, the chroma wash was last worked out at.
    pub fn wash_size(&self) -> Option<(u32, u32)> {
        self.wash
            .as_ref()
            .map(|(drawn, _)| (drawn.width, drawn.height))
    }

    /// Whether a chroma wash is drawn now, and for which theme.
    pub fn wash_drawn(&self) -> Option<flashrail_core::preferences::Theme> {
        self.wash
            .as_ref()
            .filter(|(_, image)| image.is_some())
            .map(|(drawn, _)| drawn.theme)
    }

    /// Tab: a path typed is finished, set in the field only if the field still holds what was
    /// sent (reading a folder takes a moment, and an older answer would undo later typing);
    /// anything else is asked of the model and answered in place, or why nobody can answer goes
    /// on the status line.
    fn tab_pressed(&mut self, cx: &mut Context<Self>) {
        match keys::tab_does(&self.query(cx)) {
            // Nothing typed: opens AI Chat when ready, or AI settings while nobody is set up.
            keys::TabDoes::QuickAi => {
                let answer = self.brain.ai_ready();
                cx.spawn(async move |view, cx| {
                    polled("who would answer", async move {
                        let asker = answer.await;
                        let _ = view.update(cx, |view, cx| match asker {
                            Err(why) => {
                                view.status = footer::sentence(&why);
                                cx.notify();
                            }
                            Ok(asker) if asker.ready => {
                                view.brain
                                    .open_ask(flashrail_core::commands::ai::AskOpen::Default);
                            }
                            Ok(_) => view.chip_pressed(cx),
                        });
                    })
                    .await
                })
                .detach();
            }
            // One completion per text: a Tab for the text being completed asks nothing more
            // while the folder is read (a share can take as long as SMB does, and the answer
            // still applies when it comes); a Tab for other text asks at once, and only the
            // answer for what the field holds applies.
            keys::TabDoes::Complete(typed) if self.completing.as_ref() == Some(&typed) => {}
            keys::TabDoes::Complete(typed) => {
                self.completing = Some(typed.clone());
                let answer = self.brain.complete_path(typed.clone());
                // Held, not detached: a Tab for other text drops the wait for this one's
                // folder, which an answer for other text would be ignored from anyway.
                self.completing_ask = Some(cx.spawn(async move |view, cx| {
                    polled("a path's completion", async move {
                        let done = answer.await;
                        let _ = view.update_in(cx, |view, window, cx| {
                            if view.completing.as_ref() == Some(&typed) {
                                view.completing = None;
                            }
                            if let Some(done) = done.filter(|_| view.query(cx).trim() == typed) {
                                view.set_query(&done, window, cx);
                            }
                        });
                    })
                    .await
                }));
            }
            keys::TabDoes::Ask(typed) => {
                let answer = self.brain.ai_ready();
                cx.spawn(async move |view, cx| {
                    polled("who would answer", async move {
                        let asker = answer.await;
                        let _ = view.update_in(cx, |view, window, cx| match asker {
                            Err(why) => {
                                view.status = footer::sentence(&why);
                                cx.notify();
                            }
                            Ok(asker) => match chip::not_ready(&asker) {
                                Some(said) => {
                                    view.status = said;
                                    cx.notify();
                                }
                                None if matches!(view.mode, LauncherMode::Root) => {
                                    view.open_answer(typed, window, cx)
                                }
                                None => {}
                            },
                        });
                    })
                    .await
                })
                .detach();
            }
        }
    }

    /// Reads the keyboard's Ctrl with `reader` when the launcher takes the keyboard back, for a
    /// case that stands in for the keyboard.
    pub fn read_ctrl_with(&mut self, reader: fn() -> bool) {
        self.ctrl_reader = reader;
    }

    /// Reads the keys again, after the preferences changed.
    pub fn read_keys(&mut self, cx: &mut Context<Self>) {
        let answer = self.brain.keys();
        cx.spawn(async move |view, cx| {
            polled("the launcher's keys", async move {
                let keys = answer.await;
                let _ = view.update(cx, |view, cx| {
                    view.keys = keys;
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Searches again for what is in the field, after the index changed.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        self.searched += 1;
        let id = self.searched;
        self.answering = Some(id);
        // Moves pressed for the query before this one go with it, and so does an Enter held for
        // it (CB3 M4).
        self.moves_when_shown.clear();
        self.open_when_shown = None;
        self.open_when_files = None;
        self.elsewhere_pending = None;
        self.open_when_elsewhere = None;        self.file_index_debounce = None;
        self.file_index_stale_elsewhere = None;
        self.address_aside = None;
        let query = self.query(cx);
        if query.is_empty() {
            self.walked = None;
        }
        if self.compact.is_some() {
            // The results open under the bar as the person types, or when something is said
            // below it, and close up to it when the field empties; the bar alone has nothing to
            // search for, and holds no row for a key to reach. A launcher put aside keeps its
            // rows for when it is in front again.
            self.settle(cx);
            if self.bar_only(cx) {
                self.answering = None;
                self.hint = None;
                if !self.away {
                    self.show(Vec::new(), query, cx);
                }
                return;
            }
        }
        let answer = self.brain.search(query.clone());
        cx.spawn(async move |view, cx| {
            polled("the search's answer", async move {
                let found = answer.await;
                let _ = view.update(cx, |view, cx| view.answered(id, query, found, cx));
            })
            .await
        })
        .detach();
    }

    /// A search answered. An older one than the latest is dropped; a failed
    /// one keeps the rows there were.
    fn answered(
        &mut self,
        id: u64,
        query: String,
        found: Result<Vec<Row>, String>,
        cx: &mut Context<Self>,
    ) {
        if id != self.searched {
            return;
        }
        self.answering = None;
        let rows = match found {
            Ok(rows) => rows,
            Err(why) => {
                flashrail_core::say!("the search failed: {why}");
                // No row of an earlier query stays on screen or takes a key under this one:
                // the failure is drawn in place of the list, so Enter has nothing to land on.
                // The moves held for this answer stay held until the next search, which drops
                // them as it starts: no other answer can arrive before it.
                self.open_when_shown = None;
                self.show(Vec::new(), query, cx);
                self.search_failed = Some(why);
                cx.notify();
                return;
            }
        };
        let wanted = elsewhere::wanted(&query);
        let mut rows = rows;
        // In the same paint as the commands, where files would have been.
        if let Some(gap) = self.gap.clone().filter(|_| wanted) {
            rows.push(gap);
        }
        self.show(
            flashrail_core::launcher::rows::one_per_id(rows),
            query.clone(),
            cx,
        );
        if wanted {
            self.elsewhere_pending = Some(id);
            self.look_elsewhere(id, query, cx);
        }
        // Before a held Enter, which was pressed after them.
        self.make_held_moves(cx);
        if self.open_when_shown.take() == Some(id) {
            self.open_selected(cx);
        }
    }

    /// An Enter held for an answer (the search's, or a typed address's files) opens nothing: the
    /// person moved on (CB3 M4). The row that said it was opening says so no longer.
    fn drop_held_enter(&mut self, cx: &mut Context<Self>) {
        let held = self.open_when_shown.take().is_some()
            | self.open_when_files.take().is_some()
            | self.open_when_elsewhere.take().is_some();
        if held {
            cx.notify();
        }
    }

    /// The id of the row an Enter held for its search's files waits to open, while it does.
    pub fn opening(&self) -> Option<&str> {
        self.open_when_files
            .as_ref()
            .filter(|(search, _)| *search == self.searched)
            .map(|(_, row)| row.as_str())
    }

    /// The selection moves held while the latest search ran, made in the order pressed.
    fn make_held_moves(&mut self, cx: &mut Context<Self>) {
        for movement in std::mem::take(&mut self.moves_when_shown) {
            self.move_selection(movement, cx);
        }
    }

    /// The selection moved by a key: a row, a section or a screen.
    fn move_selection(&mut self, movement: Move, cx: &mut Context<Self>) {
        let before = self.selected;
        self.selected = match movement {
            Move::SectionNext if !self.rows.is_empty() => {
                list::section_next(&self.lines, self.selected)
            }
            Move::SectionPrevious if !self.rows.is_empty() => {
                list::section_previous(&self.lines, self.selected)
            }
            _ => moved(
                self.selected,
                self.rows.len(),
                self.keys.page.max(1),
                movement,
            ),
        };
        self.pointer_selected = false;
        if self.selected != before {
            self.selection_moved = true;
        }
        self.reveal();
        self.fetch_actions(cx);
        cx.notify();
    }

    /// Asks again which row stands in for files that cannot be searched.
    pub fn ask_file_search_gap(&mut self, cx: &mut Context<Self>) {
        let answer = self.brain.file_search_gap();
        cx.spawn(async move |view, cx| {
            polled("why files cannot be searched", async move {
                let gap = answer.await;
                let _ = view.update(cx, |view, _| view.gap = gap);
            })
            .await
        })
        .detach();
    }

    /// Refreshes the file-search gap status and, when the launcher is showing a settled typed
    /// query, silently queries ONLY the file index off-thread and updates ONLY file rows in-place
    /// if they actually changed. Never calls `view.search(cx)` (which would wipe files, Web
    /// Search, and browser rows and flash `"No results"` on every background NTFS write).
    pub fn file_index_changed(&mut self, cx: &mut Context<Self>) {
        if !self.up {
            self.file_index_refresh_pending = false;
            self.file_index_debounce = None;
            return;
        }
        if self.file_index_refreshing {
            self.file_index_refresh_pending = true;
            return;
        }
        self.file_index_refreshing = true;
        let answer = self.brain.file_search_gap();
        cx.spawn(async move |view, cx| {
            polled("file index changed refresh", async move {
                const LIVE_REFRESH_MIN_GAP: std::time::Duration =
                    std::time::Duration::from_millis(500);

                let gap = answer.await;
                let next_ask = view.update(cx, |view, cx| {
                    let gap_changed = view.gap != gap;
                    view.gap = gap;
                    if !view.up {
                        view.file_index_refreshing = false;
                        view.file_index_refresh_pending = false;
                        view.file_index_debounce = None;
                        return None;
                    }
                    let query = view.showing.clone();
                    let has_query = !query.trim().is_empty() && elsewhere::wanted(&query);
                    let no_held_enter = view.open_when_files.is_none()
                        && view.open_when_shown.is_none()
                        && view.open_when_elsewhere.is_none();
                    let settled = view.files_landed == Some(view.searched)
                        && view.elsewhere_pending != Some(view.searched);
                    let now = cx.background_executor().now();
                    let since_last = view
                        .last_file_index_refresh
                        .map(|t| now.saturating_duration_since(t));
                    let ready_for_live_refresh =
                        settled && since_last.is_none_or(|d| d >= LIVE_REFRESH_MIN_GAP);

                    if matches!(view.mode, LauncherMode::Root) && has_query && no_held_enter {
                        if settled && (gap_changed || ready_for_live_refresh) {
                            view.file_index_debounce = None;
                            view.last_file_index_refresh = Some(now);
                            let search_id = view.searched;
                            let files = view.brain.refresh_files(query.clone());
                            return Some((search_id, query, files));
                        }
                        if gap_changed {
                            if view.elsewhere_pending == Some(view.searched) {
                                view.file_index_stale_elsewhere = Some(view.searched);
                            }
                            let existing_files: Vec<Row> = view
                                .rows
                                .iter()
                                .filter(|r| elsewhere::is_real_file_row(r))
                                .cloned()
                                .collect();
                            if !elsewhere::files_unchanged(
                                &view.rows,
                                &existing_files,
                                view.gap.as_ref(),
                                &query,
                            ) {
                                let next = list::in_display_order(elsewhere::replace_files(
                                    &view.rows,
                                    existing_files,
                                    view.gap.clone(),
                                    &query,
                                ));
                                if next != view.rows {
                                    view.show(next, view.showing.clone(), cx);
                                }
                            }
                        } else if !settled && view.elsewhere_pending == Some(view.searched) {
                            // `brain.elsewhere()` already started and may have read an older file
                            // snapshot; schedule one silent refresh once `look_elsewhere` settles.
                            view.file_index_stale_elsewhere = Some(view.searched);
                        } else if settled && view.file_index_debounce.is_none() {
                            if let Some(elapsed) = since_last {
                                let wait = LIVE_REFRESH_MIN_GAP.saturating_sub(elapsed);
                                view.file_index_debounce = Some(cx.spawn(async move |view, cx| {
                                    polled("file index refresh debounce", async move {
                                        cx.background_executor().timer(wait).await;
                                        let _ = view.update(cx, |view, cx| {
                                            view.file_index_debounce = None;
                                            if view.up {
                                                view.file_index_changed(cx);
                                            }
                                        });
                                    })
                                    .await;
                                }));
                            }
                        }
                    }

                    view.file_index_refreshing = false;
                    let trailing = std::mem::take(&mut view.file_index_refresh_pending);
                    if trailing && view.up && (gap_changed || view.file_index_debounce.is_none()) {
                        view.file_index_changed(cx);
                    }
                    None
                });

                let Ok(Some((search_id, query, files_answer))) = next_ask else {
                    return;
                };
                let fresh = files_answer.await;
                let _ = view.update(cx, |view, cx| {
                    view.file_index_refreshing = false;
                    let no_held_enter = view.open_when_files.is_none()
                        && view.open_when_shown.is_none()
                        && view.open_when_elsewhere.is_none();
                    if view.up
                        && matches!(view.mode, LauncherMode::Root)
                        && view.searched == search_id
                        && view.showing == query
                        && no_held_enter
                    {
                        if let Ok(files) = fresh {
                            if !elsewhere::files_unchanged(
                                &view.rows,
                                &files,
                                view.gap.as_ref(),
                                &query,
                            ) {
                                let next = list::in_display_order(elsewhere::replace_files(
                                    &view.rows,
                                    files,
                                    view.gap.clone(),
                                    &query,
                                ));
                                if next != view.rows {
                                    view.show(next, view.showing.clone(), cx);
                                }
                            }
                        }
                    }
                    let trailing = std::mem::take(&mut view.file_index_refresh_pending);
                    if trailing && view.up {
                        view.file_index_changed(cx);
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// As soon as search `id`'s commands answered, while it is still the latest: the files
    /// and tabs found outside the index below them, then the offers below those, asked from what
    /// was typed alone, and the remembered pages above the offers (D250): with the rest when they
    /// have answered by then, else where they land without moving what is in view, so neither
    /// the tabs nor the offers wait on a summon's update of the history copies.
    fn look_elsewhere(&mut self, id: u64, query: String, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            polled("the search outside the index", async move {
                let current = |view: &LauncherView| view.searched == id;
                // Begun only on a launcher that is up (CB4C M3): one put away before this runs
                // asks nothing, so no history is copied or read while it is hidden.
                let Ok(Some((looking, offers))) = view.update(cx, |view, _| {
                    if !current(view) || !view.up {
                        if view.elsewhere_pending == Some(id) {
                            view.elsewhere_pending = None;
                        }
                        if view.open_when_elsewhere == Some(id) {
                            view.open_when_elsewhere = None;
                        }
                        return None;
                    }
                    Some((
                        view.brain.elsewhere(query.clone()),
                        view.brain.offers(query.clone()),
                    ))
                }) else {
                    return;
                };
                let crate::ui::brain::Looking {
                    files,
                    all,
                    mut pages,
                } = looking;
                // The files first, on their own (CB2B M4): an Enter held on a typed address
                // opens, once they have landed, the row it was pressed on or the file of its name
                // the selection followed below it, and nothing else (CB3 M4).
                let files = files.await;
                let _ = view.update(cx, |view, cx| {
                    if !current(view) {
                        return;
                    }
                    view.files_landed = Some(id);
                    let followed = view.show_below(files, cx);
                    if view.open_when_elsewhere == Some(id)
                        && view
                            .rows
                            .first()
                            .is_some_and(|row| row.group == flashrail_core::commands::search::RESULTS)
                    {
                        view.open_when_elsewhere = None;
                        view.open_selected(cx);
                        return;
                    }
                    let Some((held, pressed)) = view.open_when_files.take() else {
                        return;
                    };
                    let on = view.rows.get(view.selected).map(|row| row.id.clone());
                    if held == id
                        && (on.as_ref() == Some(&pressed) || on.is_some() && on == followed)
                    {
                        view.open_selected(cx);
                    } else {
                        cx.notify();
                    }
                });
                let found = all.await;
                let Ok(true) = view.update(cx, |view, cx| {
                    if !current(view) {
                        return false;
                    }
                    match found {
                        Ok(found) => {
                            view.show_below(found.rows, cx);
                            if found.tabs_late {
                                view.take_late_tabs(id, query.clone(), cx);
                            }
                        }
                        Err(why) => {
                            view.status = footer::file_search_failed(&why);
                            cx.notify();
                        }
                    }
                    true
                }) else {
                    return;
                };
                let mut offers = offers.await;
                // The pages, when they have answered by now, in the same paint as the offers and
                // above them, as they always came; else the offers go without them.
                let ready = answered(&mut pages);
                let waiting = ready.is_none();
                let Ok(true) = view.update(cx, |view, cx| {
                    if !current(view) {
                        return false;
                    }
                    if let Some(found) = ready {
                        view.show_below(found.rows, cx);
                    }
                    // A typed address a file moved down before the offers came goes back among
                    // them, before the path and the fallback section, or last when there are
                    // none (CB3 M5).
                    if let Some((_, address)) = view
                        .address_aside
                        .take()
                        .filter(|(search, _)| *search == id)
                    {
                        offers.retain(|offer| offer.id != address.id);
                        offers.push(address);
                    }
                    view.show_below(offers, cx);
                    if view.elsewhere_pending == Some(id) {
                        view.elsewhere_pending = None;
                    }
                    if view.open_when_elsewhere.take() == Some(id) && !view.rows.is_empty() {
                        view.open_selected(cx);
                    } else if view.file_index_stale_elsewhere.take() == Some(id) && view.up {
                        view.file_index_changed(cx);
                    }
                    true
                }) else {
                    return;
                };
                if !waiting {
                    return;
                }
                // Pages that waited for the summon's update (D250, D255) land above the offers
                // where nothing in view moves, as rows that land late do; the fallback section
                // moves down (D253).
                let found = pages.await;
                let _ = view.update(cx, |view, cx| {
                    if !current(view) || found.rows.is_empty() {
                        return;
                    }
                    let rows = flashrail_core::launcher::elsewhere::landed_pages(
                        &view.rows,
                        found.rows,
                        view.scroll_top,
                        view.viewport,
                    );
                    view.show(rows, view.showing.clone(), cx);
                });
            })
            .await
        })
        .detach();
    }

    /// The tabs of a browser read that search `id` left out, put among the rows on screen once
    /// they land, while it is still the latest, where nothing in view moves
    /// ([`flashrail_core::launcher::elsewhere::landed_late_tabs`], which always finds a place).
    fn take_late_tabs(&mut self, id: u64, query: String, cx: &mut Context<Self>) {
        let late = self.brain.late_tabs(query);
        cx.spawn(async move |view, cx| {
            polled("the tabs read late", async move {
                let tabs = late.await;
                let _ = view.update(cx, |view, cx| {
                    if view.searched != id || tabs.is_empty() {
                        return;
                    }
                    let rows = flashrail_core::launcher::elsewhere::landed_late_tabs(
                        &view.rows,
                        tabs,
                        view.scroll_top,
                        view.viewport,
                    );
                    view.show(rows, view.showing.clone(), cx);
                });
            })
            .await
        })
        .detach();
    }

    /// `more` drawn below the rows on screen, for the query they answer; answers the row a
    /// selection on a typed address followed when a file of its name moved it down.
    fn show_below(&mut self, more: Vec<Row>, cx: &mut Context<Self>) -> Option<String> {
        if more.is_empty() {
            return None;
        }
        let mut rows = self.rows.clone();
        rows.extend(more);
        // A file named what was typed puts a typed address at the top below it (CB2 M3); a
        // selection still on the address goes to the row named so, the one that moved it, so
        // Enter means the file and never whatever else is first (CB2B M5).
        let (mut rows, moved) = elsewhere::typed_address_below_names(
            flashrail_core::launcher::rows::one_per_id(rows),
            &self.showing,
        );
        let was_on_url = moved
            && self
                .rows
                .get(self.selected)
                .is_some_and(|row| row.id == "url:typed");
        // With no offer on screen yet, the address waits for them rather than sitting between
        // the files and the pages under a heading of its own (CB3 M5).
        if moved && !rows.iter().any(elsewhere::is_offer) {
            if let Some(at) = rows.iter().position(|row| row.id == "url:typed") {
                self.address_aside = Some((self.searched, rows.remove(at)));
            }
        }
        // Keep direct results and promoted exact file/folder matches above Web Search, and
        // Web Search above ordinary Files/Tabs/Pages regardless of async arrival order.
        let rows = elsewhere::order_typed_for(rows, &self.showing);
        self.show(rows, self.showing.clone(), cx);
        let follow = was_on_url
            .then(|| elsewhere::first_named(&self.rows, &self.showing))
            .flatten();
        if let Some(id) = &follow {
            if let Some(at) = self.rows.iter().position(|row| row.id == *id) {
                self.selected = at;
                if at != 0 {
                    self.selection_moved = true;
                }
                self.reveal();
                self.fetch_actions(cx);
                cx.notify();
            }
        }
        follow
    }

    /// `rows` on screen as the answer to `query`: the selection kept on the same row while the
    /// query is the same, else the first.
    fn show(&mut self, rows: Vec<Row>, query: String, cx: &mut Context<Self>) {
        // In the order they are drawn, so the selection and every index into the rows is a
        // place on screen.
        let rows = list::in_display_order(rows);
        self.search_failed = None;
        let same_query = query == self.showing;
        if !same_query {
            self.selection_moved = false;
        }
        // While the user has not explicitly moved selection away from row 0, stay pinned at
        // the top result whenever async sources finish (e.g. cold index population, or Web Search
        // arriving above a Browser hit when no app matched).
        let keep_top = !self.selection_moved;
        let held = self.rows.get(self.selected).map(|row| row.id.as_str());
        self.selected = if keep_top {
            0
        } else {
            selection_after(held, self.selected, &rows, same_query)
        };
        // A typed query's list draws its headings from the first paint, so tabs read late
        // land below it without moving a line.
        self.lines = list::lines_for(&rows, elsewhere::wanted(&query));
        self.rows = rows;
        self.sync_stacked();
        self.icons.retry_failures();
        // An ask for a row of the list that was is given up, and asked again if the row is
        // drawn again; a read already in flight is shared by the new ask.
        self.icon_asks.clear();
        self.icons.cancel_asks();
        if !same_query {
            // Another query's list: each row's icon is counted again as it is first drawn.
            self.icon_arrival.next_list();
            self.scroll_top = 0.0;
        } else if keep_top {
            self.scroll_top = 0.0;
        }
        self.showing = query;
        self.reveal();
        self.fetch_actions(cx);
        cx.notify();
    }

    /// Opens the selected row, or, while the search for what was typed is
    /// still running, once it answers. A typed address waits for the files of its query too,
    /// since a file of that name moves it down when it lands (CB2B M4).
    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = self.answering {
            self.open_when_shown = Some(running);
            return;
        }
        let Some(row) = self.rows.get(self.selected).cloned() else {
            if self.elsewhere_pending == Some(self.searched) {
                self.open_when_elsewhere = Some(self.searched);                cx.notify();
            }
            return;
        };
        if row.id == "url:typed"
            && elsewhere::wanted(&self.showing)
            && self.files_landed != Some(self.searched)
        {
            self.open_when_files = Some((self.searched, row.id.clone()));            cx.notify();
            return;
        }
        // The notice that the files are being read has nothing for Enter to do; if fallback
        // offers / files are still pending for this query, Enter opens row 0 once offers land
        // above the notice.
        if footer::open_word(Some(&row)).is_none() {
            if row.mode == "file-setup" && self.elsewhere_pending == Some(self.searched) {
                self.open_when_elsewhere = Some(self.searched);                cx.notify();
            }
            return;
        }
        self.open_when_elsewhere = None;
        let applies = flashrail_core::launcher::rows::enter(&row)
            == flashrail_core::launcher::rows::Enter::ApplyUpdates;
        if applies {
            match self.updating.pressed() {
                Press::Nothing => return,
                Press::Store => {
                    cx.spawn(async move |view, cx| {
                        polled("open store for updates", async move {
                            let _ = view.update_in(cx, |view, window, cx| {
                                if view.up && matches!(view.mode, LauncherMode::Root) {
                                    view.open_store(true, window, cx);
                                }
                            });
                        })
                        .await
                    })
                    .detach();
                    return;
                }
                Press::Apply => {
                    self.sync_stacked();
                    cx.notify()
                }
            }
        }
        self.opened(row, applies, cx);
    }

    /// `row` opened, as Enter opens the selected row: a favorite pressed in the compact bar
    /// is opened the same way, with nothing in the field.
    fn open_row(&mut self, row: Row, cx: &mut Context<Self>) {
        if footer::open_word(Some(&row)).is_none() {
            return;
        }
        self.opened(row, false, cx);
    }

    /// Asks the brain to open `row`, and follows what it answers; `applies` when the row is the
    /// extensions' updates and the press started their batch.
    fn opened(&mut self, row: Row, applies: bool, cx: &mut Context<Self>) {
        if flashrail_core::launcher::rows::enter(&row)
            == flashrail_core::launcher::rows::Enter::Launch
        {
            self.status = footer::opening(&row.title);
            cx.notify();
        }
        let ext_slug = row.extension_slug().map(str::to_string);
        let answer = self.brain.open(row, self.showing.clone());
        cx.spawn(async move |view, cx| {
            polled("what Enter opened", async move {
                let opened = match answer.await {
                    Ok(opened) => opened,
                    Err(why) => {
                        flashrail_core::say!("{why}");
                        let _ = view.update(cx, |view, cx| {
                            view.status = footer::sentence(&why);
                            if why.contains("Set it in Settings, under Extensions.") {
                                if let Some(slug) = ext_slug.as_deref() {
                                    view.brain
                                        .open_settings(Some(format!("extensions:{slug}")));
                                }
                            }
                            // The batch marked running at the press never ran, or ended
                            // before it could say so: nothing else will let the row go.
                            if applies {
                                view.updating.refused();
                                view.sync_stacked();
                            }
                            cx.notify();
                        });
                        return;
                    }
                };
                let _ = view.update_in(cx, |view, window, cx| {
                    if opened.follow == Follow::NotDrawn {
                        view.refused(opened.message, cx);
                        return;
                    }
                    if !opened.message.is_empty() {
                        view.status = opened.message.clone();
                    }
                    cx.notify();
                    view.followed(opened.follow, window, cx);
                });
            })
            .await
        })
        .detach();
    }

    /// What the launcher does once Enter's work has answered.
    pub(crate) fn followed(&mut self, follow: Follow, window: &mut Window, cx: &mut Context<Self>) {
        match follow {
            Follow::Nothing => {}
            Follow::SearchAgain => self.search(cx),
            Follow::ClearQuery => {
                self.field
                    .update(cx, |field, cx| field.set_value("", window, cx));
                self.selected = 0;
                self.selection_moved = false;
                self.search(cx);
            }
            Follow::RefreshSwitches => self.refresh_switches(cx),
            Follow::AskFileSearchAgain => self.ask_file_search_gap(cx),
            Follow::OpenEmoji => self.open_emoji(window, cx),
            Follow::OpenClipboard => self.open_clipboard(window, cx),
            Follow::OpenAppVolume => self.open_list_subview(
                crate::ui::wave2_list::ListSubviewKind::AppVolume,
                window,
                cx,
            ),
            Follow::OpenProcesses => self.open_list_subview(
                crate::ui::wave2_list::ListSubviewKind::Processes,
                window,
                cx,
            ),
            Follow::OpenControls => self.open_list_subview(
                crate::ui::wave2_list::ListSubviewKind::Controls,
                window,
                cx,
            ),
            Follow::OpenSaveWorkspace => self.open_save_workspace(window, cx),
            Follow::OpenWidgets => self.open_widgets(window, cx),
            Follow::OpenStore { updates, widgets } => {
                self.open_store_on(updates, widgets, window, cx)
            }
            Follow::OpenExtension(launch) => self.open_extension(launch, window, cx),
            Follow::FillQuicklink { id, title, link } => {
                self.open_quicklink_prompt(id, title, link, window, cx)
            }
            Follow::FillSnippet { id, title, fields } => {
                self.open_snippet_prompt(id, title, fields, window, cx)
            }
            Follow::RunScript { path, title, args } => {
                self.open_script_flow(path, title, args, window, cx)
            }
            // Drawn in place of the list before this is reached.
            Follow::NotDrawn => {}
        }
    }

    /// Reads every switch on screen again and redraws each in place; the list is not searched
    /// again, so no row moves.
    fn refresh_switches(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .rows
            .iter()
            .filter(|row| row.toggle.is_some())
            .map(|row| row.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let answer = self.brain.switches(ids.clone());
        cx.spawn(async move |view, cx| {
            polled("the switches' states", async move {
                let states = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match states {
                        Ok(states) => {
                            for (id, state) in ids.iter().zip(states) {
                                let Some(on) = state else { continue };
                                if let Some(row) = view.rows.iter_mut().find(|row| &row.id == id) {
                                    row.toggle = Some(on);
                                }
                            }
                        }
                        Err(why) => view.status = footer::switches_failed(&view.status, &why),
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// The panel's entries, and whether it is open: the filter typed and the selected entry.
    pub fn panel(&self) -> (&[panel::Entry], Option<(usize, &str)>) {
        (
            self.panel
                .as_ref()
                .map_or(&self.actions[..], |open| open.entries(&self.actions)),
            self.panel
                .as_ref()
                .map(|open| (open.selected, open.filter.as_str())),
        )
    }

    /// Asks what can be done to the selected row, once per row.
    fn fetch_actions(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(self.selected).cloned() else {
            self.actions.clear();
            self.asked.clear();
            return;
        };
        let asked = panel::asked_for(&row.mode, &row.id, row.alias.as_deref());
        if asked == self.asked {
            return;
        }
        self.asked = asked.clone();
        let answer = self.brain.actions(row);
        cx.spawn(async move |view, cx| {
            polled("the row's actions", async move {
                let actions = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if view.asked != asked {
                        return;
                    }
                    view.actions = actions
                        .map(|actions| panel::entries(&actions))
                        .unwrap_or_default();
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Opens the action panel, or says there is nothing to act on.
    fn open_panel(&mut self, cx: &mut Context<Self>) {
        if self.actions.is_empty() {
            self.status = footer::NO_ACTIONS.to_string();
        } else {
            self.panel = Some(Panel::default());
        }
        cx.notify();
    }

    /// Opens or closes the action panel.
    pub fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        if self.panel.take().is_none() {
            match self.card_focused() {
                Some(at) => self.open_card_panel(at),
                None => self.open_panel(cx),
            }
        }
        cx.notify();
    }

    /// The action panel's highlighted entry, as an index into the row's actions, while the panel
    /// is open and shows one.
    fn panel_highlighted(&self) -> Option<usize> {
        let open = self.panel.as_ref()?;
        panel::shown(open.entries(&self.actions), &open.filter)
            .get(open.selected)
            .copied()
    }

    /// Runs the panel's entry at `at` on the selected row (or on the card the panel was opened
    /// on), and closes the panel.
    fn run_entry(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.panel.take().and_then(|open| open.card) {
            cx.notify();
            if let Some(entry) = card.entries.get(at) {
                self.run_card_action(&card.id, &entry.id, cx);
            }
            return;
        }
        self.panel = None;
        cx.notify();
        let (Some(entry), Some(row)) = (
            self.actions.get(at).cloned(),
            self.rows.get(self.selected).cloned(),
        ) else {
            return;
        };
        if entry.primary {
            self.open_selected(cx);
            return;
        }
        if let Some(flow) = panel::inline_flow(&entry.id) {
            self.open_panel_flow(
                flow,
                row,
                crate::ui::wave4c::ReturnTarget::Root,
                window,
                cx,
            );
            return;
        }
        if let Some(view) = panel::view_of(&entry.id) {
            self.refused(flashrail_core::launcher::enter::not_drawn(view), cx);
            return;
        }
        let query = self.query(cx);
        let answer = self.brain.run_action(entry.id.clone(), row.clone());
        cx.spawn(async move |view, cx| {
            polled("what an action did", async move {
                let ran = answer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    match ran {
                        Ok((message, undo)) => {
                            view.status = message;
                            if let Some(undo) = undo {
                                view.undo = Some((undo, query));
                                view.status = footer::with_undo(&view.status);
                            }
                            for follow in panel::after_run(&entry.id, &row) {
                                view.followed(follow, window, cx);
                            }
                        }
                        Err(why) => view.status = footer::sentence(&why),
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Takes back the last action, while what it was done with is still in the field.
    pub(crate) fn take_back(&mut self, cx: &mut Context<Self>) -> bool {
        let query = self.query(cx);
        let Some((id, _)) = self.undo.take_if(|(_, said_for)| *said_for == query) else {
            return false;
        };
        let answer = self.brain.undo(id);
        cx.spawn(async move |view, cx| {
            polled("what an undo did", async move {
                let said = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match said {
                        Ok(message) => {
                            view.status = message;
                            if let Some((_, prev_objects)) =
                                view.undo_selection.take_if(|(uid, _)| *uid == id)
                            {
                                view.restore_selection_objects(prev_objects, cx);
                            }
                        }
                        Err(why) => view.status = footer::sentence(&why),
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
        true
    }

    /// A key while the action panel is open: the panel's, or its filter field's while that has
    /// the keyboard (the caret, the selection, an IME's composition). Answers whether it was
    /// taken here; one that was not goes on to the filter field.
    fn panel_key(&mut self, input: &KeyInput, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The field types only while it is drawn: one that kept the keyboard after it stopped
        // being drawn (emptied, with five actions or fewer) has no input handler in the frame,
        // so its letter takes the first-letter path again.
        let typing = self.filter_focused(window, cx)
            && self
                .panel
                .as_ref()
                .is_some_and(|open| {
                    panel::has_filter(open.entries(&self.actions).len(), &open.filter)
                });
        let Some(open) = self.panel.as_mut() else {
            return true;
        };
        let opens = self.keys.navigation.get(&input.chord) == Some(&Move::Actions);
        let shown = panel::shown(open.entries(&self.actions), &open.filter);
        match panel::key(input, opens, open.selected, shown.len(), &open.filter) {
            PanelKey::Close => {
                self.panel = None;
                self.filter_let_go(window, cx);
            }
            PanelKey::ClearFilter => {
                *open = Panel {
                    card: open.card.take(),
                    ..Panel::default()
                };
                self.panel_field
                    .update(cx, |field, cx| field.set_value("", window, cx));
            }
            PanelKey::Select(at) => open.selected = at,
            PanelKey::Run(at) => {
                if let Some(entry) = shown.get(at).copied() {
                    self.run_entry(entry, window, cx);
                }
                self.filter_let_go(window, cx);
            }
            PanelKey::Nothing if typing && input.key != "Tab" => return false,
            PanelKey::Nothing => {}
            // The field has the keyboard: it edits its text where its caret is.
            PanelKey::Type(_) if typing => return false,
            // The first letter, while the field is not drawn yet: it starts the filter, and the
            // field takes the keyboard from here.
            PanelKey::Type(Some(text)) => self.panel_field.update(cx, |field, cx| {
                field.focus(window, cx);
                field.replace_text_in_range(None, &text, window, cx);
            }),
            PanelKey::Type(None) => {}
        }
        cx.notify();
        true
    }

    /// The panel closed: the search field takes the keyboard back from the panel's filter.
    fn filter_let_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel.is_none() && self.filter_focused(window, cx) {
            self.field.update(cx, |field, cx| field.focus(window, cx));
        }
    }

    /// Whether the action panel's filter field has the keyboard in `window`.
    pub fn filter_focused(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.panel_field
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    /// The keyboard's walk through the compact bar's favorites, while the field is empty and
    /// they are drawn: Tab or Right from the field goes to the first, Right and Tab on to the
    /// next, Left and Shift+Tab back (past the first, to the field), Enter or Space opens the
    /// one it is on, Escape goes back to the field. Any other key goes back to the field and is
    /// routed as it would have been. `None` when the key is not the walk's.
    fn favorite_key(&mut self, input: &KeyInput, cx: &mut Context<Self>) -> Option<bool> {
        let shown = self.favorites.len().min(self.favorites_fit);
        let drawn = self.compact.is_some_and(|compact| compact.favorites)
            && shown > 0
            && self.query(cx).is_empty()
            && self.menu.is_none()
            && self.panel.is_none();
        if !drawn {
            self.favorite_at = None;
            return None;
        }
        let plain = !input.ctrl && !input.alt && !input.meta;
        let last = shown - 1;
        let at = match self.favorite_at {
            None => {
                if plain && !input.shift && matches!(input.key.as_str(), "Tab" | "Right") {
                    self.favorite_at = Some(0);
                    cx.notify();
                    return Some(true);
                }
                return None;
            }
            Some(at) => at,
        };
        if !plain {
            self.favorite_at = None;
            cx.notify();
            return None;
        }
        let next = match (input.key.as_str(), input.shift) {
            ("Right", false) => Some(at.saturating_add(1).min(last)),
            ("Tab", false) => (at < last).then_some(at + 1),
            ("Left", false) => at.checked_sub(1),
            ("Tab", true) => at.checked_sub(1),
            ("Enter" | "Space", false) => {
                self.open_favorite(at, cx);
                return Some(true);
            }
            ("Escape", false) => None,
            _ => {
                self.favorite_at = None;
                cx.notify();
                return None;
            }
        };
        self.favorite_at = next;
        cx.notify();
        Some(true)
    }

    /// The brain's questions changed: `front` is the one in front then, or nothing. A change
    /// older than one drawn is not drawn (m8), and "nothing" is read again from the brain, since a
    /// newer question may have arrived after it was published.
    pub fn question_changed(&mut self, front: Option<FrontQuestion>, cx: &mut Context<Self>) {
        let front = match front {
            Some(front) if front.generation < self.card_generation => return,
            Some(front) => Some(front),
            None => self.brain.question(),
        };
        self.show_question(front, cx);
    }

    /// Draws `front` as the card, or no card. The same question keeps its focus and settle; a
    /// new one starts on Cancel. The menu and the action panel give way to a card.
    fn show_question(&mut self, front: Option<FrontQuestion>, cx: &mut Context<Self>) {
        let Some(front) = front else {
            if self.card.take().is_some() {
                self.countdown = None;
                cx.notify();
            }
            return;
        };
        self.card_generation = self.card_generation.max(front.generation);
        let card = match self.card.take() {
            Some((_, card)) if card.id == front.id => card,
            _ => question::Card::new(front.id),
        };
        self.card = Some((front, card));
        self.menu = None;
        self.panel = None;
        self.hint = None;
        if let LauncherMode::Selection(s) = &mut self.mode {
            s.panel_open = false;
            s.panel_filter.clear();
            s.hovered_action = None;
        }
        cx.notify();
    }

    /// What a key or a click on the card did: a press answers its question.
    fn card_step(&mut self, step: CardStep, cx: &mut Context<Self>) {
        match step {
            CardStep::Nothing => {}
            CardStep::Focus(_) => cx.notify(),
            CardStep::Press(answer) => {
                if let Some((front, _)) = self.card.take() {
                    self.countdown = None;
                    self.brain.answer_question(front.id, answer);
                    // The next question, if one waits, is in front at once.
                    let next = self.brain.question();
                    self.show_question(next, cx);
                }
                cx.notify();
            }
        }
    }

    /// A click on one of the card's buttons: a press once the card has settled.
    fn card_clicked(&mut self, button: Button, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if let Some((_, card)) = self.card.as_mut() {
            let step = card.click(button, now);
            self.card_step(step, cx);
        }
    }

    /// What a frame does for the card before it is drawn: the keyboard is the card's while one is
    /// up and the field's again once it goes; the first frame in an active window starts the
    /// card's settle; and a card with a deadline repaints once a second while shown, nothing
    /// otherwise.
    fn card_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modal_focus = self.uses_modal_focus();
        if self.up {
            if modal_focus {
                if !self.card_focus.is_focused(window) {
                    window.focus(&self.card_focus, cx);
                }
            } else if self.card_focus.is_focused(window) {
                if matches!(
                    &self.mode,
                    LauncherMode::Extension(ext) if ext.root_kind() == Some(flashrail_core::exthost::view::RootKind::Form)
                ) {
                    self.form_focus_current_widget(window, cx);
                } else {
                    self.field.update(cx, |field, cx| field.focus(window, cx));
                }
            }
        }
        let now = cx.background_executor().now();
        let active = self.up && window.is_window_active();
        if active {
            let perm_just_shown = if let Some(perm) = self.permission_ask.as_mut() {
                let was_none = perm.card.shown_at.is_none();
                perm.card.drawn(now);
                was_none
            } else {
                false
            };
            if perm_just_shown {
                self.arm_permission_settle_redraw(now, cx);
            }
        }
        let deadline = match self.card.as_mut() {
            Some((front, card)) => {
                if active {
                    card.drawn(now);
                }
                front.deadline
            }
            None => None,
        };
        let Some(deadline) = deadline.filter(|_| self.up) else {
            self.countdown = None;
            return;
        };
        if self.countdown.is_some() {
            return;
        }
        self.countdown = Some(cx.spawn(async move |view, cx| {
            polled("the card's countdown", async move {
                loop {
                    let now = cx.background_executor().now();
                    let Some(until) = flashrail_core::launcher::question::next_tick(deadline, now)
                    else {
                        return;
                    };
                    cx.background_executor().timer(until).await;
                    if view.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            })
            .await
        }));
    }

    /// Whether what a summon gives the keyboard to has it: the field, or a card that is up.
    pub fn keyboard_taken(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        if self.uses_modal_focus() {
            self.card_focus.is_focused(window)
        } else {
            self.field_focused(window, cx)
        }
    }

    /// The question card drawn, and its state: the question's id and the focused button.
    pub fn card(&self) -> Option<(u64, Button)> {
        self.card
            .as_ref()
            .map(|(front, card)| (front.id, card.focus))
    }

    /// The card's buttons as the last frame drew them: each one's id, face, words, and whether
    /// it wore the focus ring.
    pub fn card_drawn(&self) -> &[(&'static str, Hsla, Hsla, bool)] {
        &self.card_drawn
    }

    /// Whether the card's countdown repaint is running.
    pub fn counting(&self) -> bool {
        self.countdown.is_some()
    }

    /// The card over the search row and the list, on its scrim (SECTION-CS3 4.2): its title,
    /// its text, the countdown or the questions waiting behind it, and its two buttons in
    /// Windows' order. Nothing about it animates.
    fn card_element(
        &mut self,
        frame_height: f32,
        across: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (front, card) = self.card.clone()?;
        let inks = self.colours.card;
        let now = cx.background_executor().now();
        let note = front
            .deadline
            .map(|deadline| question::countdown(deadline, now))
            .or_else(|| question::behind(front.behind));
        let effects = self.effects_on() && self.colours.spectral.is_some();
        self.card_drawn.clear();
        let confirm = self.card_button(Button::Confirm, &front, card.focus, effects, cx);
        let cancel = self.card_button(Button::Cancel, &front, card.focus, effects, cx);
        let width = CARD_WIDTH.min(across - 2.0 * SEARCH_INSET).max(0.0);
        let face = div()
            .id("card")
            .debug_selector(|| "card".to_string())
            .track_focus(&self.card_focus)
            .role(Role::Dialog)
            .aria_label(question::announced(
                &front.title,
                &front.text,
                &front.cancel,
            ))
            .w(px(width))
            .relative()
            .flex()
            .flex_col()
            .p(px(CARD_PADDING))
            // The title's line carries leading above its caps: the top is a step shorter, so
            // the caps sit as far from the top edge as the words do from the sides.
            .pt(px(CARD_PADDING - CARD_TITLE_LEADING))
            .rounded(px(CARD_RADIUS))
            .bg(inks.face)
            // The ring is a 1 px spread drawn behind the face, not a border: a border is painted
            // over the card's children, and it hid the lit top edge drawn on it.
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), inks.ring).spread_radius(px(1.))
            ])
            // A press on the card's body answers nothing, and reaches nothing under it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                guard("a press on the card", || cx.stop_propagation())
            })
            // The lit top edge over the ring's top, short of the corners.
            .child(
                div()
                    .debug_selector(|| "card-lit".to_string())
                    .absolute()
                    .top(px(-1.))
                    .left(px(CARD_RADIUS))
                    .right(px(CARD_RADIUS))
                    .h(px(1.))
                    .bg(inks.lit),
            )
            .child(
                div()
                    .debug_selector(|| "card-title".to_string())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(CARD_TITLE_SIZE))
                    .line_height(px(CARD_TITLE_LINE))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(inks.title)
                    .child(front.title.clone()),
            )
            .when(!front.text.is_empty(), |this| {
                this.child(
                    div()
                        .debug_selector(|| "card-text".to_string())
                        .mt(px(CARD_TEXT_GAP))
                        .line_clamp(CARD_TEXT_LINES)
                        .text_size(px(CARD_TEXT_SIZE))
                        .text_color(inks.text)
                        .child(front.text.clone()),
                )
            })
            .children(note.map(|note| {
                div()
                    .debug_selector(|| "card-note".to_string())
                    .mt(px(CARD_NOTE_GAP))
                    .text_size(px(CARD_NOTE_SIZE))
                    .text_color(inks.note)
                    .child(note)
            }))
            .child(
                div()
                    .mt(px(CARD_BUTTONS_GAP))
                    .flex()
                    .justify_end()
                    .gap(px(BUTTON_GAP))
                    .child(confirm)
                    .child(cancel),
            );
        Some(
            div()
                .id("card-scrim")
                .debug_selector(|| "card-scrim".to_string())
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                // The foot is not covered: it carries the card's keys.
                .h(px((frame_height - FOOT_ROOM).max(0.0)))
                .bg(inks.scrim)
                .occlude()
                // A press on the scrim answers nothing (a stray click never answers).
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    guard("a press beside the card", || cx.stop_propagation())
                })
                .child(
                    div()
                        .absolute()
                        .top(px(SEARCH_HEIGHT + 1.))
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(face),
                )
                .into_any_element(),
        )
    }

    /// One of the card's buttons: the confirm button's face is `--text-1` (or Cancel's step with
    /// red words when it takes something away), Cancel's `--selected-fill`; a step lighter under
    /// the pointer; the focus ring outside the focused one.
    fn card_button(
        &mut self,
        which: Button,
        front: &FrontQuestion,
        focus: Button,
        effects: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let inks = self.colours.card;
        let (id, words) = match which {
            Button::Confirm => ("card-confirm", front.confirm.clone()),
            Button::Cancel => ("card-cancel", front.cancel.clone()),
        };
        let (face, hover, ink) = match which {
            Button::Confirm if !front.destructive => {
                (inks.primary, inks.primary_hover, inks.primary_words)
            }
            Button::Confirm => (inks.quiet, inks.quiet_hover, inks.danger_words),
            Button::Cancel => (inks.quiet, inks.quiet_hover, inks.quiet_words),
        };
        let fill = if self.pointer_over(id) { hover } else { face };
        let focused = which == focus;
        let mut ring = Vec::new();
        if focused {
            ring.push(BoxShadow::new(px(0.), px(0.), inks.focus).spread_radius(px(1.)));
            if effects {
                ring.push(BoxShadow::new(px(-1.), px(0.), inks.focus_left));
                ring.push(BoxShadow::new(px(1.), px(0.), inks.focus_right));
            }
        }
        self.card_drawn.push((id, fill, ink, focused));
        let element = div()
            .id(id)
            .debug_selector(move || id.to_string())
            .role(Role::Button)
            .aria_label(words.clone())
            .flex_none()
            .h(px(BUTTON_HEIGHT))
            .px(px(BUTTON_INSET))
            .flex()
            .items_center()
            .rounded(px(BUTTON_RADIUS))
            .bg(fill)
            .shadow(ring)
            .text_size(px(BUTTON_SIZE))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .whitespace_nowrap()
            .child(words);
        self.pointed_at(id, element, cx).on_click(cx.listener(
            move |view, _: &ClickEvent, _, cx| {
                guard("a press on the card's button", || {
                    view.card_clicked(which, cx)
                })
            },
        ))
    }

    /// The foot while a card is up: one capsule on the right with `Tab` Choose, then `Enter` and
    /// the focused button's word, the foot's one loud line (SECTION-CE 4.6), neither pressable (a
    /// stray click never answers). The menu button and `Ctrl + K` Actions are not drawn: no key
    /// reaches them.
    fn card_chin(&mut self, focused: SharedString, cx: &mut Context<Self>) -> gpui_kit::Div {
        let colours = self.colours;
        let split = colours
            .spectral
            .map_or(colours.hairline_strong, |s| s.border);
        let choose = self.hint_element(
            "card-tab",
            vec![footer::legend("Tab")],
            "Choose".into(),
            (colours.footer, FontWeight::NORMAL),
            None,
            cx,
        );
        let enter = self.hint_element(
            "card-enter",
            vec![footer::legend("Enter")],
            focused,
            (colours.text, FontWeight::MEDIUM),
            None,
            cx,
        );
        foot::row().justify_end().child(
            foot::capsule(&colours, "footer-keys")
                .flex_none()
                .child(choose)
                .child(
                    div()
                        .w(px(1.))
                        .h(px(SPLIT_HEIGHT))
                        .mr(px(SPLIT_AFTER))
                        .flex_none()
                        .bg(split),
                )
                .child(enter),
        )
    }

    /// A keystroke in the launcher's window, before anything else sees it.
    /// Answers whether it was taken.
    pub fn key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let input = (self.read_key)(event);
        // A card up takes every key first, before the IME, the menu and the panel, and passes
        // none on: no key it does not use reaches the field or a row (SECTION-CS3 4.3).
        if let Some((_, card)) = self.card.as_mut() {
            let step = card.key(&input, cx.background_executor().now());
            self.card_step(step, cx);
            return true;
        }
        if self.permission_ask.is_some() {
            return self.permission_key(&input, cx);
        }
        // A view's name drawn in place of the list gives way to any key, which is then routed
        // as it would have been.
        self.clear_not_drawn(cx);
        // What was said under an empty compact bar goes with the next key, as a view's name
        // does, and the fold it opened closes again.
        if self.compact.is_some()
            && !input.key.is_empty()
            && !self.status.is_empty()
            && self.query(cx).is_empty()
        {
            self.status.clear();
            cx.notify();
        }
        // Escape takes a tooltip down, and an Enter held for an answer, whatever else it does.
        if input.key == "Escape" {
            self.hide_hint(cx);
            self.drop_held_enter(cx);
        }
        // The IME's keys are the field's, before the menu's or the panel's: its composition's,
        // and the one that ended it, which can arrive after the commit as a plain Enter or
        // Escape.
        if self.ime_has_key(&input.key, window, cx) {
            return false;
        }
        // A composition in the action panel's filter has its keys too.
        if self.panel.is_some()
            && self.panel_field.update(cx, |field, cx| {
                field.marked_text_range(window, cx).is_some()
            })
        {
            return false;
        }
        // The Flashrail menu's keys come before the launcher's, while it is open.
        if let Some(selected) = self.menu {
            let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
            match footer::menu_key(&input.key, plain, selected) {
                MenuKey::Close => {
                    self.menu = None;
                    cx.notify();
                    return true;
                }
                MenuKey::Select(at) => {
                    self.menu = Some(at);
                    cx.notify();
                    return true;
                }
                MenuKey::Run(at) => {
                    self.run_menu(at, cx);
                    return true;
                }
                MenuKey::Pass => {}
            }
        }
        // Embedded sub-views handle their own navigation, chords, and Escape before root routing.
        match &self.mode {
            LauncherMode::Emoji(_) => return self.emoji_key(&input, window, cx),
            LauncherMode::Clipboard(_) => return self.clipboard_key(&input, window, cx),
            LauncherMode::ListSubview(_) => return self.list_subview_key(&input, window, cx),
            LauncherMode::NamingWorkspace(_) => return self.workspace_key(&input, window, cx),
            LauncherMode::Widgets(_) => return self.widgets_key(&input, window, cx),
            LauncherMode::Store(_) => return self.store_key(&input, window, cx),
            LauncherMode::Switcher(_) => return self.switcher_key(&input, window, cx),
            LauncherMode::KeySheet(_) => return self.key_sheet_key(&input, window, cx),
            LauncherMode::Extension(_) => return self.extension_key(&input, window, cx),
            LauncherMode::Prompt(_) => return self.prompt_key(&input, window, cx),
            LauncherMode::ScriptOutput(_) => return self.script_output_key(&input, window, cx),
            LauncherMode::MoveDestination(_) => {
                return self.move_destination_key(&input, window, cx)
            }
            LauncherMode::LayoutPicker(_) => return self.layout_picker_key(&input, window, cx),
            LauncherMode::Selection(_) => return self.selection_key(&input, window, cx),
            LauncherMode::FolderBrowse(_) => return self.folder_browse_key(&input, window, cx),
            LauncherMode::Answer(_) => return self.answer_key(&input, window, cx),
            LauncherMode::Root => {}
        }
        // The keyboard on the bar's favorites: the arrows walk them, Enter opens, Escape goes
        // back to the field.
        if let Some(taken) = self.favorite_key(&input, cx) {
            return taken;
        }
        if self.panel.is_none()
            && !self.bar_only(cx)
            && input.key == "Right"
            && !input.alt
            && !input.shift
            && !input.meta
            && !input.composing
            && !input.repeat
        {
            let q = self.query(cx);
            let sel = self.selection(cx);
            let at_end = sel.is_empty() && sel.end == q.len();
            let fresh_rows = self.answering.is_none() && q == self.showing;
            if at_end && fresh_rows {
                if let Some(row) = self.rows.get(self.selected).cloned() {
                    if !input.ctrl
                        && (flashrail_core::folder_browse::is_browsable_folder_row(&row)
                            || flashrail_core::folder_browse::is_browsable_path_row(&row))
                    {
                        self.open_folder_browse(row.target, None, window, cx);
                        return true;
                    }
                    if input.ctrl {
                        if let Some((folder, focus)) =
                            flashrail_core::folder_browse::browse_target_for_row(&row)
                        {
                            self.open_folder_browse(folder, focus, window, cx);
                            return true;
                        }
                    }
                }
            }
        }
        let state = KeyState {
            navigation: &self.keys.navigation,
            hotkeys: &self.keys.hotkeys,
            has_query: !self.query(cx).is_empty(),
            field_focused: self.field_focused(window, cx),
            numeric: self.keys.numeric,
        };
        let outcome = keys::route(&input, &state);
        let query = self.query(cx);
        let undo_offered = self.undo.as_ref().is_some_and(|(_, said)| *said == query);
        let text_selected = !self.selection(cx).is_empty();
        let chord = panel::shortcut_for(&input, &self.actions);
        match keys::precedence(
            &outcome,
            &input,
            self.panel.is_some(),
            undo_offered,
            text_selected,
            chord,
        ) {
            Route::Panel => return self.panel_key(&input, window, cx),
            Route::Undo => {
                self.take_back(cx);
                return true;
            }
            Route::Action(at) if self.card_focused().is_none() => {
                self.run_entry(at, window, cx);
                return true;
            }
            Route::Action(_) | Route::Outcome => {}
        }
        if matches!(self.mode, LauncherMode::Root) && self.card_key(&input, &outcome, window, cx) {
            return true;
        }
        let action = match outcome {
            Outcome::Pass => return false,
            Outcome::Stopped => return true,
            Outcome::Handled(action) => action,
        };
        // The bar alone has no row on screen: no key opens, jumps to, moves among or acts on
        // one. Back, and the walk through past queries, are not about rows.
        let bar = self.bar_only(cx);
        match action {
            KeyAction::Move(Move::Back) => self.send.send(Command::Hide),
            KeyAction::Clear => self.set_query("", window, cx),
            KeyAction::Move(Move::Open | Move::Actions) | KeyAction::Jump(_) if bar => {}
            KeyAction::Move(Move::Open) => self.open_selected(cx),
            KeyAction::Move(Move::Actions) => self.open_panel(cx),
            KeyAction::Move(movement @ (Move::Previous | Move::Next))
                if self.recalled(movement, window, cx) => {}
            KeyAction::Move(_) if bar => {}
            // The rows on screen answer another query than the field's, whose answer starts at
            // its top: the move waits for those rows.
            // A move after an Enter held for an answer is the person moving on: the Enter opens
            // nothing (CB3 M4).
            KeyAction::Move(movement)
                if self.answering.is_some() && self.query(cx) != self.showing =>
            {
                self.drop_held_enter(cx);
                self.moves_when_shown.push(movement);
            }
            KeyAction::Move(movement) => {
                self.drop_held_enter(cx);
                self.move_selection(movement, cx);
            }
            KeyAction::Jump(at) => {
                self.drop_held_enter(cx);
                if at < self.rows.len() {
                    self.selected = at;
                    self.pointer_selected = false;
                    self.selection_moved = true;
                    self.reveal();
                    cx.notify();
                    self.open_selected(cx);
                }
            }
            KeyAction::Insert(text) => self.field.update(cx, |field, cx| {
                field.replace_text_in_range(None, &text, window, cx);
                field.focus(window, cx);
            }),
            KeyAction::OpenSettings => {
                let section = self
                    .rows
                    .get(self.selected)
                    .and_then(Row::extension_slug)
                    .map(|slug| format!("extensions:{slug}"));
                self.settings(section, cx);
            }
            KeyAction::Tab => self.tab_pressed(cx),
            KeyAction::KeySheet => {
                self.open_key_sheet(window, cx);
            }
            KeyAction::PressHotkey(accelerator) => self.brain.press_hotkey(accelerator),
        }
        true
    }
}

/// What `answer` gives if it has answered already, without waiting for it: polled once. A later
/// await of the same answer waits as any does.
fn answered<T>(answer: &mut crate::ui::brain::Answer<T>) -> Option<T> {
    let mut now = std::task::Context::from_waker(std::task::Waker::noop());
    match std::future::Future::poll(answer.as_mut(), &mut now) {
        std::task::Poll::Ready(found) => Some(found),
        std::task::Poll::Pending => None,
    }
}

/// A GPUI keystroke as the brain's key table reads it.
/// Whether a Ctrl key is down this moment, as the keyboard has it rather than as this window last
/// heard: read when the launcher takes the keyboard back.
pub fn ctrl_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL};
    // SAFETY: takes a virtual key and returns a bitfield; the high bit is "down now".
    unsafe { GetAsyncKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000 != 0 }
}

pub fn key_input(event: &KeystrokeEvent) -> KeyInput {
    keys::adapt(&raw_key(event))
}

/// A GPUI keystroke read from GPUI's own fields alone, with no question to Windows: what a
/// window on GPUI's test platform gives, where the thread's keyboard state is not the key's.
pub fn gpui_key_input(event: &KeystrokeEvent) -> KeyInput {
    let stroke = &event.keystroke;
    let mods = &stroke.modifiers;
    keys::adapt(&keys::RawKey {
        shift: mods.shift,
        ctrl: mods.control,
        alt: mods.alt,
        meta: mods.platform,
        unicode_count: stroke.key_char.as_ref().map_or(0, |_| 1),
        unicode: stroke.key_char.clone().unwrap_or_default(),
        gpui_key: stroke.key.to_string(),
        gpui_key_char: stroke.key_char.clone(),
        held: event.is_held,
        ..Default::default()
    })
}

/// What Windows and GPUI gave for `event`: GPUI's keystroke, the keyboard state Windows holds
/// for the key, and the layout's own answer for it.
///
/// GPUI handles a key message in its loop, before any window procedure sees it, and its event
/// carries no virtual key; so the key comes back from GPUI's own name for it, through the
/// layout (`VkKeyScanExW` for a character, space by its key), and the modifiers from the
/// thread's keyboard state, which `GetMessageW` brought up to the key's message.
pub fn raw_key(event: &KeystrokeEvent) -> keys::RawKey {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyboardLayout, GetKeyboardState, MapVirtualKeyExW, ToUnicodeEx, VkKeyScanExW,
        MAPVK_VK_TO_VSC, VK_CAPITAL, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LWIN, VK_MENU,
        VK_RCONTROL, VK_RMENU, VK_RWIN, VK_SHIFT,
    };
    let stroke = &event.keystroke;
    let mods = &stroke.modifiers;
    let mut raw = keys::RawKey {
        shift: mods.shift,
        ctrl: mods.control,
        alt: mods.alt,
        meta: mods.platform,
        unicode_count: stroke.key_char.as_ref().map_or(0, |_| 1),
        unicode: stroke.key_char.clone().unwrap_or_default(),
        gpui_key: stroke.key.to_string(),
        gpui_key_char: stroke.key_char.clone(),
        held: event.is_held,
        // GPUI prefers character input for a key whose text comes as a character message,
        // AltGr's among them: that text is the field's. An IME's keys are not marked here: GPUI
        // hands a key message to the window before `TranslateMessage`, so a composition's keys,
        // its commit's Enter among them, do reach this handler, and the view asks the field
        // whether the IME has the key (`LauncherView::key`).
        composing: matches!(
            event.input_preference,
            gpui_kit::InputPreference::CharacterInput
        ),
        ..Default::default()
    };
    let mut state = [0u8; 256];
    // SAFETY: a read of this thread's keyboard state into a buffer this frame owns.
    if unsafe { GetKeyboardState(&mut state) }.is_err() {
        return raw;
    }
    let down = |vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| {
        state[vk.0 as usize] & 0x80 != 0
    };
    // SAFETY: takes the calling thread's id (0) and answers its layout.
    let layout = unsafe { GetKeyboardLayout(0) };
    let mut chars = stroke.key.chars();
    let vk = match (chars.next(), chars.next()) {
        (Some(only), None) if (only as u32) < 0x1_0000 => {
            // SAFETY: a read of the layout's key for a character.
            let found = unsafe { VkKeyScanExW(only as u16, layout) };
            (found != -1).then_some((found & 0xFF) as u16)
        }
        _ if stroke.key == "space" => Some(0x20),
        _ => None,
    };
    raw.shift = down(VK_SHIFT);
    raw.ctrl = down(VK_CONTROL);
    raw.alt = down(VK_MENU);
    raw.meta = down(VK_LWIN) || down(VK_RWIN);
    raw.caps = state[VK_CAPITAL.0 as usize] & 0x01 != 0;
    raw.altgr = down(VK_RMENU) && down(VK_LCONTROL);
    // A named key: the DOM names it, and there is no character to ask the layout for.
    let Some(vk) = vk else {
        raw.unicode_count = 0;
        raw.unicode = String::new();
        return raw;
    };
    raw.vk = vk;
    // SAFETY: a read of the layout's scan code for a key.
    raw.scan = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, Some(layout)) };
    // Ctrl and Alt taken out, as the DOM's key leaves them out, unless they are AltGr.
    if !raw.altgr {
        for modifier in [
            VK_CONTROL,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_MENU,
            VK_LMENU,
            VK_RMENU,
        ] {
            state[modifier.0 as usize] = 0;
        }
    }
    let mut buffer = [0u16; 8];
    // SAFETY: flags 0x4 leave the layout's dead-key state alone; the buffers are this frame's.
    let count = unsafe { ToUnicodeEx(vk as u32, raw.scan, &state, &mut buffer, 0x4, Some(layout)) };
    raw.unicode_count = count;
    raw.unicode = String::from_utf16_lossy(&buffer[..count.unsigned_abs().min(8) as usize]);
    // The key's own character, Shift taken out too: what a navigation chord names it by.
    if raw.shift {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LSHIFT, VK_RSHIFT};
        let mut unshifted = state;
        for modifier in [VK_SHIFT, VK_LSHIFT, VK_RSHIFT] {
            unshifted[modifier.0 as usize] = 0;
        }
        let mut base = [0u16; 8];
        // SAFETY: as above; flags 0x4 leave the dead-key state alone.
        let made = unsafe {
            ToUnicodeEx(
                vk as u32,
                raw.scan,
                &unshifted,
                &mut base,
                0x4,
                Some(layout),
            )
        };
        if made > 0 {
            raw.base = String::from_utf16_lossy(&base[..made.min(8) as usize]);
        }
    }
    raw
}

/// `title` with the characters at `matched` in the match colour, stronger.
/// A one-pixel run of light from `from` to `to`, laid along `angle` (90 across, 180 down).
fn light_run(angle: f32, from: Hsla, to: Hsla) -> gpui_kit::Div {
    div().absolute().bg(gpui_kit::linear_gradient(
        angle,
        gpui_kit::linear_color_stop(from, 0.),
        gpui_kit::linear_color_stop(to, 1.),
    ))
}

/// The selected slab's delicate edge (brief 2, section 7): a one-pixel ring of white just
/// inside its corners, and as much again along its top, at `strength` of the material's edge.
/// Drawn whatever the effects: it is the slab's shape, not light, so the selection reads with
/// effects reduced.
fn slab_edge(s: &Spectral, strength: f32) -> Vec<BoxShadow> {
    let edge_white = s.slab_edge.opacity(s.slab_edge.a * strength);
    vec![
        BoxShadow {
            color: edge_white,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: true,
        },
        edge(edge_white, 0., 1.),
    ]
}

/// One glow of the window's light: a rectangle with no fill whose shadow, blurred by the glow's
/// softness, is the light; `down` moves it into the element it is drawn in.
fn glow_element(glow: &crate::ui::material::Glow, white: Hsla, down: f32) -> gpui_kit::Div {
    div()
        .debug_selector(|| "light-spill".to_string())
        .absolute()
        .left(px(glow.left))
        .top(px(glow.top - down))
        .w(px(glow.width))
        .h(px(glow.height))
        .shadow(vec![BoxShadow {
            color: white.opacity(glow.alpha * white.a),
            offset: point(px(0.), px(0.)),
            blur_radius: px(glow.sigma),
            spread_radius: px(0.),
            inset: false,
        }])
}

/// One run of a bevel: white, or a colour of the fringe's, from its start's alpha to its end's
/// at `strength`, on its device pixel row inside DWM's ring at the top of the element it is
/// drawn in (`at_top`) or the bottom of one `height` tall, at `scale`.
fn bevel_element(
    s: &Spectral,
    run: &crate::ui::material::Run,
    strength: f32,
    scale: f32,
    at_top: bool,
    height: f32,
) -> gpui_kit::Div {
    let colour = run.colour.map_or(s.light, |at| s.fringe[at]);
    let thickness = s.material.bevel_thickness.max(1.0);
    // DWM's ring covers the client's top row and lies just below its last (read on the display:
    // ring at y 0, and at the row under the client's foot), so the lit run is the client's
    // second row at the top and its last at the foot; the fringe's rows lie inward of it.
    let ring = if at_top { 1.0 } else { 0.0 };
    let (inward, tall) = match run.row {
        0 => (ring, thickness),
        row => (ring + thickness + (row - 1) as f32, 1.0),
    };
    let (inward, tall) = (inward / scale, tall / scale);
    let y = if at_top {
        inward
    } else {
        height - inward - tall
    };
    light_run(
        90.,
        colour.opacity(run.from * strength),
        colour.opacity(run.to * strength),
    )
    .debug_selector(move || {
        if run.row > 0 {
            "bevel-fringe".to_string()
        } else if at_top {
            "bevel-top".to_string()
        } else {
            "bevel-bottom".to_string()
        }
    })
    .left(px(run.left))
    .top(px(y))
    .w(px(run.width))
    .h(px(tall))
}

/// The grain's specks painted at `strength`: each a quad one grain across on its device pixel,
/// white for a speck of light and black for one of shade, at `scale`.
fn grain_element(
    specks: Arc<[crate::ui::grain::Speck]>,
    grain: f32,
    strength: f32,
    scale: f32,
) -> gpui_kit::Div {
    div()
        .debug_selector(|| "light-grain".to_string())
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(
            gpui_kit::canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let side = px(grain.max(1.0).round() / scale);
                    for speck in specks.iter() {
                        let ink = if speck.light { 1.0 } else { 0.0 };
                        let at = point(px(speck.x as f32 / scale), px(speck.y as f32 / scale));
                        window.paint_quad(gpui_kit::fill(
                            gpui_kit::Bounds::new(at, gpui_kit::size(side, side)),
                            gpui_kit::hsla(0., 0., ink, speck.alpha * strength),
                        ));
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

/// Spectral's window light (brief 2, layers 3 to 5), at `rise` of its strength and the fringe
/// at `fringe` of its own, in a window `width` by `height` at `scale`: the upper light's spill,
/// its grain and the top bevel's run and fringe, drawn under everything the window holds; and
/// the bottom's weaker reflection, its grain, run and fringe, drawn in the foot's band
/// ([`FOOT_ROOM`] tall, at the window's foot) over the list's fade and under the capsules. None
/// with effects reduced.
fn window_light(
    s: &Spectral,
    (width, height): (f32, f32),
    scale: f32,
    (rise, fringe): (f32, f32),
    grain: Option<&Grained>,
) -> (gpui_kit::Div, gpui_kit::Div) {
    use crate::ui::material::{bevel, fringe as split, reflected_fringe, reflection, spill};
    let m = s.material;
    let white = s.light.opacity(rise);
    let band = |selector: &'static str| {
        div()
            .debug_selector(move || selector.to_string())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
    };
    let top = band("window-light")
        .children(
            spill(&m, width)
                .iter()
                .map(|glow| glow_element(glow, white, 0.0)),
        )
        .children(grain.map(|g| grain_element(g.top.clone(), m.grain_scale, rise, scale)))
        .children(
            bevel(&m, width, 1.0)
                .iter()
                .chain(split(&m, width, fringe).iter())
                .map(|run| bevel_element(s, run, rise, scale, true, height))
                .collect::<Vec<_>>(),
        );
    let chin_top = height - FOOT_ROOM;
    let share = m.bottom_reflection;
    let reflected = reflected_fringe(&m, width, fringe);
    let bottom = band("window-reflection")
        .children(
            reflection(&m, width, height)
                .iter()
                .map(|glow| glow_element(glow, white, chin_top)),
        )
        .children(grain.map(|g| grain_element(g.bottom.clone(), m.grain_scale, rise, scale)))
        .children(
            bevel(&m, width, share)
                .iter()
                .chain(reflected.iter())
                .map(|run| bevel_element(s, run, rise, scale, false, FOOT_ROOM))
                .collect::<Vec<_>>(),
        );
    (top, bottom)
}

/// The list's fade under the foot: rows running on under the capsules dissolve into `end` over
/// [`FOOT_ROOM`], held at `end` for its last [`FADE_HELD`], drawn over the rows and under the
/// thumb. It lies along the window's foot, so its two lower corners are the window's: GPUI
/// clips a child to its parent's box and not to the parent's rounded corner.
pub(crate) fn foot_fade(end: Hsla) -> gpui_kit::Div {
    div()
        .debug_selector(|| "list-fade-foot".to_string())
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .h(px(FOOT_ROOM))
        .rounded_bl(px(WINDOW_RADIUS))
        .rounded_br(px(WINDOW_RADIUS))
        .bg(gpui_kit::linear_gradient(
            180.,
            gpui_kit::linear_color_stop(end.opacity(0.0), 0.),
            gpui_kit::linear_color_stop(end, (FOOT_ROOM - FADE_HELD) / FOOT_ROOM),
        ))
}

fn highlighted(title: &str, matched: &[usize], colour: Hsla) -> StyledText {
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (at, (start, ch)) in title.char_indices().enumerate() {
        if !matched.contains(&at) {
            continue;
        }
        let end = start + ch.len_utf8();
        match highlights.last_mut() {
            Some((range, _)) if range.end == start => range.end = end,
            _ => highlights.push((
                start..end,
                HighlightStyle {
                    color: Some(colour),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
            )),
        }
    }
    StyledText::new(SharedString::from(title.to_string())).with_highlights(highlights)
}

/// An inset edge one pixel wide, offset by `x` and `y`: a lit or shaded edge of a tile, a row's
/// lit top, a keycap's top and foot.
fn edge(colour: Hsla, x: f32, y: f32) -> BoxShadow {
    BoxShadow {
        color: colour,
        offset: point(px(x), px(y)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }
}

/// A tile's bevel: lit along its top and left, shaded along its bottom and right.
fn bevel(colours: RowColours) -> Vec<BoxShadow> {
    vec![
        edge(colours.bevel_lit, 1., 1.),
        edge(colours.bevel_shade, -1., -1.),
    ]
}

/// A keycap's face for the dark themes or the light one, on the footer's band or on a raised
/// surface, each drawn once.
fn keycap_face(light: bool, raised: bool) -> Option<Arc<gpui_kit::Image>> {
    static FACES: std::sync::OnceLock<[Option<Arc<gpui_kit::Image>>; 4]> =
        std::sync::OnceLock::new();
    FACES.get_or_init(|| {
        [(false, false), (true, false), (false, true), (true, true)].map(|(light, raised)| {
            let layer = if raised {
                crate::ui::paint::keycap_raised(light)
            } else {
                crate::ui::paint::keycap(light)
            };
            crate::ui::paint::wash_png(
                &[layer],
                1.0,
                crate::ui::paint::KEYCAP_FACE,
                crate::ui::paint::KEYCAP_FACE,
            )
            .map(|png| Arc::new(gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png)))
        })
    })[usize::from(light) + 2 * usize::from(raised)]
    .clone()
}

/// What a keycap sits in, which sets its corners, and its shadow outside Spectral.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapSeat {
    /// A foot capsule: the cap's ends are as round as the capsule's.
    Foot,
    /// A row of the list or a page: squared, as the row is.
    Row,
    /// A raised surface with squared corners: a popover, the AI chip.
    Raised,
}

impl CapSeat {
    /// The corners of a cap `height` tall that is `squared` anywhere but in a capsule.
    pub fn corner(self, height: f32, squared: f32) -> f32 {
        match self {
            Self::Foot => height / 2.0,
            Self::Row | Self::Raised => squared,
        }
    }

    /// A cap's side padding: `squared`, and [`ROUND_CAP_ROOM`] more where its ends are round.
    fn inset(self, squared: f32) -> f32 {
        match self {
            Self::Foot => squared + ROUND_CAP_ROOM,
            Self::Row | Self::Raised => squared,
        }
    }
}

/// A chord's keys as the theme draws them: in Spectral one quiet cap for the whole chord, its
/// keys joined by a quieter `+` (D274); elsewhere one raised keycap a key.
pub fn chord_caps(keys: &[String], colours: RowColours, seat: CapSeat) -> Vec<gpui_kit::Div> {
    match colours.spectral {
        Some(s) if !keys.is_empty() => vec![quiet_cap(keys, &s, seat)],
        _ => keys
            .iter()
            .map(|key| keycap_on(key.clone(), colours, seat))
            .collect(),
    }
}

/// Spectral's keycap (SECTION-CE 2.3): one cap a chord, 20 px tall and at least as wide (an
/// arrow or a lone letter exactly square), 7 px either side of its legend, corners of 4, or
/// round ends and 9 px in a foot capsule; its face `--elevated` inside a 1 px `--border` ring
/// lit along its top by `--edge-lit`; no drop, no gradient. The legend is 12 px at 500 in
/// `--legend`; between a chord's keys a `+` in `--text-3` at 400 with 4 px either side.
pub fn quiet_cap(keys: &[String], s: &Spectral, seat: CapSeat) -> gpui_kit::Div {
    let square = keys.len() == 1 && keys[0].chars().count() == 1;
    let corner = seat.corner(KEY_HEIGHT, KEY_RADIUS);
    let mut legend = div().flex().items_center();
    for (at, key) in keys.iter().enumerate() {
        if at > 0 {
            legend = legend.child(
                div()
                    .mx(px(KEY_PLUS_GAP))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(s.heading)
                    .child("+"),
            );
        }
        legend = legend.child(key.clone());
    }
    div()
        .debug_selector(|| "keycap".to_string())
        .flex_none()
        .relative()
        .h(px(KEY_HEIGHT))
        .min_w(px(KEY_HEIGHT))
        .when(!square, |this| this.px(px(seat.inset(KEY_INSET))))
        .when(square, |this| this.w(px(KEY_HEIGHT)))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(corner))
        .bg(s.elevated)
        .border_1()
        .border_color(s.border)
        .text_size(px(KEY_SIZE))
        .line_height(px(KEY_HEIGHT - 2.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(s.legend)
        .whitespace_nowrap()
        .child(
            div()
                .absolute()
                .top(px(-1.))
                .left(px(corner))
                .right(px(corner))
                .h(px(1.))
                .bg(s.edge_lit),
        )
        .child(legend)
}

/// A keycap reading `text`, shaped for its `seat`; on a raised one its face on the light theme
/// is lighter, so the key reads raised there too.
pub fn keycap_on(
    text: impl Into<SharedString>,
    colours: RowColours,
    seat: CapSeat,
) -> gpui_kit::Div {
    let text: SharedString = text.into();
    if let Some(s) = colours.spectral {
        return quiet_cap(&[text.to_string()], &s, seat);
    }
    let raised = seat == CapSeat::Raised;
    let corner = seat.corner(CAP_HEIGHT, TILE_RADIUS);
    // A lone arrow is drawn from a symbol font whose glyph sits small and low at the cap's
    // text size, so it is drawn larger, on a line the cap's own height; so is a lone mark of
    // punctuation (the comma of `Ctrl ,`), which at the cap's size reads as an empty key.
    let symbol = text.chars().count() == 1
        && text
            .chars()
            .all(|c| ('\u{2190}'..='\u{23ff}').contains(&c) || c.is_ascii_punctuation());
    let low = symbol && matches!(text.as_ref(), "," | "." | "_");
    div()
        .flex_none()
        .min_w(px(CAP_WIDTH))
        .h(px(CAP_HEIGHT))
        .px(px(if text.chars().count() == 1 {
            CAP_INSET
        } else {
            seat.inset(CAP_INSET)
        }))
        .flex()
        .items_center()
        .justify_center()
        .relative()
        .rounded(px(corner))
        .shadow(vec![glaze::shadow(
            if raised {
                colours.keycap_drop_raised
            } else {
                colours.keycap_drop
            },
            0.,
            1.,
            2.,
            0.,
            false,
        )])
        // The face, lit at its foot, then the bevel over it: an element's inset shadows are
        // drawn under its children, so the bevel is a layer of its own above the face.
        .children(keycap_face(colours.light, raised).map(|face| {
            img(face)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(corner))
                .object_fit(ObjectFit::Fill)
        }))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(corner))
                .shadow(vec![
                    edge(colours.keycap_lit, 0., 1.),
                    edge(colours.keycap_shade, 0., -1.),
                ]),
        )
        .text_size(px(if low {
            CAP_LOW_SIZE
        } else if symbol {
            CAP_SYMBOL_SIZE
        } else {
            CAP_SIZE
        }))
        .when(symbol, |this| this.line_height(px(CAP_HEIGHT)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(colours.tile_text)
        .whitespace_nowrap()
        // A mark that sits on the baseline (the comma) is lifted so its ink, not its line, is
        // on the key's middle.
        .child(
            div()
                .relative()
                .when(low, |this| this.top(px(-CAP_LOW_LIFT)))
                .child(text),
        )
}

/// An icon's box: a tile's size and corners, its picture clipped to them.
/// `points` in device pixels at `scale`, the size a file icon's picture is made at.
fn device_pixels(points: f32, scale: f32) -> u32 {
    (points * scale).round().max(1.0) as u32
}

fn icon_box() -> gpui_kit::Div {
    div()
        .size(px(TILE))
        .flex_none()
        .rounded(px(TILE_RADIUS))
        .overflow_hidden()
}

/// A web search row's icon: its engine's logo (`engine_art`), as vectors, so no picture of it is
/// kept in the window's atlas.
fn engine_icon(
    engine: &str,
    art: crate::ui::engine_art::EngineArt,
    colours: RowColours,
) -> gpui_kit::Div {
    let named = engine.to_string();
    let radius = if colours.spectral.is_some() {
        SPECTRAL_TILE_RADIUS
    } else {
        TILE_RADIUS
    };
    engine_logo(art, TILE, radius).debug_selector(move || format!("engine-icon-{named}"))
}

/// An engine's logo on its tile, `size` square with corners of `radius`.
pub(crate) fn engine_logo(
    art: crate::ui::engine_art::EngineArt,
    size: f32,
    radius: f32,
) -> gpui_kit::Div {
    let share = art.share;
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .when_some(art.tile, |this, tile| this.bg(gpui_kit::rgb(tile)))
        .child(
            gpui_kit::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    for (colour, d) in &art.layers {
                        if let Some(drawn) = mark_path(d, bounds) {
                            window.paint_path(drawn, gpui_kit::rgb(*colour));
                        }
                    }
                },
            )
            .size(px(size * share)),
        )
}

/// A globe badge, for a search engine with no logo to draw: a disc this wide, its centre this
/// far inside the browser icon's bottom-right corner, ringed this thick in the window's own
/// colour so it reads cut out of the icon; the globe this wide on it.
pub const BADGE: f32 = 14.0;
pub const BADGE_INSET: f32 = 3.0;
pub const BADGE_RING: f32 = 1.5;
pub const BADGE_MARK: f32 = 9.0;

/// The ring round a globe badge: the ground the badge sits on, so it reads as cut out of
/// the icon rather than outlined: the glass, or the selected slab over it.
pub fn badge_ring(colours: RowColours, selected: bool) -> Hsla {
    let glass = colours.fill.opacity(1.0);
    match (selected, colours.spectral) {
        (true, Some(s)) => crate::ui::theme::over(s.slab, glass),
        (true, None) => crate::ui::theme::over(colours.selected, glass),
        (false, _) => glass,
    }
}

/// The badge of a web search whose engine has no logo to draw (Bing, an engine of the person's
/// own): a globe in the secondary ink on a small disc at the browser icon's bottom right.
fn globe_badge(engine: &str, colours: RowColours, selected: bool) -> gpui_kit::Div {
    let disc = colours.spectral.map_or(colours.menu_fill, |s| s.elevated);
    let disc = disc.opacity(1.0);
    let ink = colours.text_2;
    let ring = badge_ring(colours, selected);
    let at = TILE - BADGE_INSET - BADGE / 2.0;
    let named = engine.to_string();
    div()
        .debug_selector(move || format!("engine-badge-{named}"))
        .absolute()
        .left(px(at))
        .top(px(at))
        .size(px(BADGE))
        .rounded_full()
        .bg(disc)
        .border(px(BADGE_RING))
        .border_color(ring)
        .flex()
        .items_center()
        .justify_center()
        .child(
            gpui_kit::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| paint_globe(bounds, ink, window),
            )
            .size(px(BADGE_MARK)),
        )
}

/// The globe an engine with no logo wears, or Quick AI's sparkle, `size` square in `ink`.
pub(crate) fn plain_mark(sparkle: bool, size: f32, ink: Hsla) -> gpui_kit::Canvas<()> {
    gpui_kit::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if !sparkle {
                paint_globe(bounds, ink, window);
            } else if let Some(drawn) = mark_path(SPARKLE, bounds) {
                window.paint_path(drawn, ink);
            }
        },
    )
    .size(px(size))
}

/// A plain globe in `colour` filling `bounds`: its rim, a meridian and the equator, as strokes.
fn paint_globe(bounds: gpui_kit::Bounds<gpui_kit::Pixels>, colour: Hsla, window: &mut Window) {
    let unit = bounds.size.width / 24.0;
    let at =
        |x: f32, y: f32| gpui_kit::point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
    let mut stroke = gpui_kit::PathBuilder::stroke(unit * 2.0);
    let rim = gpui_kit::point(unit * 10.5, unit * 10.5);
    stroke.move_to(at(1.5, 12.0));
    stroke.arc_to(rim, px(0.), false, true, at(22.5, 12.0));
    stroke.arc_to(rim, px(0.), false, true, at(1.5, 12.0));
    let meridian = gpui_kit::point(unit * 4.5, unit * 10.5);
    stroke.move_to(at(12.0, 1.5));
    stroke.arc_to(meridian, px(0.), false, true, at(12.0, 22.5));
    stroke.arc_to(meridian, px(0.), false, true, at(12.0, 1.5));
    stroke.move_to(at(1.5, 12.0));
    stroke.line_to(at(22.5, 12.0));
    if let Ok(path) = stroke.build() {
        window.paint_path(path, colour);
    }
}

/// A lettered tile.
fn lettered(letter: &str, colours: RowColours) -> gpui_kit::Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(TILE_RADIUS))
        .bg(colours.tile)
        .shadow(bevel(colours))
        .text_size(px(LETTER_SIZE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colours.tile_text)
        .child(letter.to_string())
}

/// A character drawn as the icon: an emoji, or a glyph the row carries.
fn character(text: &str, colours: RowColours) -> gpui_kit::Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(GLYPH_SIZE))
        .line_height(px(GLYPH_SIZE))
        .text_color(colours.text)
        .child(text.to_string())
}

/// A switch, on or off.
/// A switch on or off, its track, ring and knob easing between the two over 120 ms (`key`
/// names it among the moving values).
fn switch(
    key: &str,
    on: bool,
    colours: RowColours,
    tweens: &mut crate::ui::motion::Tweens,
    now: std::time::Instant,
    reduced: bool,
) -> gpui_kit::Div {
    // Spectral's: on, the primary ink's track under the surface's knob; off, the ring's track
    // under a `--text-3` knob.
    let (off_track, off_knob) = match colours.spectral {
        Some(s) => (s.border, s.heading),
        None => (colours.chip, colours.tile_text),
    };
    let track = tweens.colour(
        &format!("track:{key}"),
        if on { colours.accent } else { off_track },
        now,
        reduced,
    );
    let ring = tweens.colour(
        &format!("ring:{key}"),
        colours.hairline.opacity(if on { 0.0 } else { 1.0 }),
        now,
        reduced,
    );
    let left = tweens.number(
        &format!("knob:{key}"),
        if on {
            SWITCH_WIDTH - KNOB - KNOB_INSET
        } else {
            KNOB_INSET
        },
        now,
        reduced,
    );
    let knob = tweens.colour(
        &format!("knob-ink:{key}"),
        if on { colours.knob_on } else { off_knob },
        now,
        reduced,
    );
    div()
        .flex_none()
        .relative()
        .w(px(SWITCH_WIDTH))
        .h(px(SWITCH_HEIGHT))
        .rounded_full()
        .bg(track)
        .shadow(vec![glaze::shadow(ring, 0., 0., 0., 1., true)])
        .child(
            div()
                .absolute()
                .top(px(KNOB_INSET))
                .left(px(left))
                .size(px(KNOB))
                .rounded_full()
                .bg(knob),
        )
}

/// What a popover and a tooltip cast in `colours`: the edge all the way round, then the drop
/// under it ([`crate::ui::theme::POPOVER_DROP`] in the tone's strength).
pub fn popover_shadow(colours: &RowColours) -> Vec<BoxShadow> {
    let (down, blur, spread) = crate::ui::theme::POPOVER_DROP;
    vec![
        glaze::shadow(colours.menu_edge, 0., 0., 0., 1., false),
        glaze::shadow(colours.menu_drop, 0., down, blur, spread, false),
    ]
}

/// Resolves the icon drawn for `row` in the launcher list and favorites bar.
/// Modern Windows Settings (`ms-settings:*`) and Windows Security (`windowsdefender:*`) wear
/// their native Windows 11 icons (`SystemSettings.exe`, `SecurityHealthSystray.exe`); legacy
/// Control Panel applets (`*.cpl`, `*.dll`) and letter-only settings use FlashRail's clean
/// monochrome gear tile instead of low-res Win7 bitmaps (R1).
fn row_icon(row: &Row) -> Icon {
    match row.id.as_str() {
        "flashrail:store" => return Icon::Tile("storefront".to_string()),
        "flashrail:settings" => return Icon::Tile("sliders-horizontal".to_string()),
        _ => {}
    }
    if row.mode == "setting" {
        let target = row.target.trim();
        let native_windows_setting = target
            .get(..12)
            .is_some_and(|p| p.eq_ignore_ascii_case("ms-settings:"))
            || target
                .get(..16)
                .is_some_and(|p| p.eq_ignore_ascii_case("windowsdefender:"));
        if (!native_windows_setting && matches!(row.icon, Icon::File { .. } | Icon::Letter(..)))
            || matches!(row.icon, Icon::Letter(..))
        {
            return Icon::Tile("general".to_string());
        }
    }
    row.icon.clone()
}

/// The search engine a web search row goes to, by its id; none for any other row and for Quick
/// AI's.
fn engine_of(row: &Row) -> Option<&str> {
    use flashrail_core::websearch::{QUICK_AI, ROW_PREFIX};
    (row.mode == "websearch")
        .then(|| row.id.strip_prefix(ROW_PREFIX))
        .flatten()
        .filter(|engine| *engine != QUICK_AI)
}

impl LauncherView {
    /// The icon slot of the row at `index`, its file icon's arrival counted for the summon's
    /// line and its fade.
    fn icon_slot(&mut self, index: usize, cx: &mut Context<Self>) -> gpui_kit::Div {
        let logo = engine_of(&self.rows[index])
            .and_then(|engine| Some((engine, crate::ui::engine_art::art(engine)?)));
        if let Some((engine, art)) = logo {
            return engine_icon(engine, art, self.colours)
                .relative()
                .top(px(TILE_DROP));
        }
        let icon = row_icon(&self.rows[index]);
        let file = match &icon {
            Icon::File { path, .. } if self.up => Some(path.clone()),
            _ => None,
        };
        let now = cx.background_executor().now();
        if let Some(path) = &file {
            self.icon_landing(path, now);
        }
        let drawn = self.icon_slot_drawn(index, icon, cx);
        if let Some(path) = &file {
            self.icon_counted(path, now);
        }
        drawn
    }

    /// The icon slot of the row at `index`, asking for a file's icon the first time it is drawn.
    fn icon_slot_drawn(
        &mut self,
        index: usize,
        icon: Icon,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        // Moved down off the row's middle onto the title's cap middle, which sits below it.
        let slot = icon_box().relative().top(px(TILE_DROP));
        let row = &self.rows[index];
        let bare = false;
        if let Some(engine) = engine_of(row).map(str::to_string) {
            let colours = self.colours;
            let selected = index == self.selected;
            let drawn = self.icon_drawn(icon, icon_box(), bare, cx);
            return div()
                .size(px(TILE))
                .flex_none()
                .relative()
                .top(px(TILE_DROP))
                .child(drawn)
                .child(globe_badge(&engine, colours, selected));
        }
        self.icon_drawn(icon, slot, bare, cx)
    }

    /// `icon` drawn in `slot`, as [`Self::icon_face`] draws it; in Spectral a mark is a
    /// monochrome tile (`bare`: its line glyph alone, larger, in `--legend`).
    fn icon_drawn(
        &mut self,
        icon: Icon,
        slot: gpui_kit::Div,
        bare: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let (Some(s), Icon::Tile(name)) = (self.colours.spectral, &icon) else {
            return self.icon_face(icon, slot, TILE, cx);
        };
        let mark = self.icons.tables.mark(name);
        let slot = slot.rounded(px(SPECTRAL_TILE_RADIUS));
        if mark.path.is_empty() {
            return self.icon_face(icon, slot, TILE, cx);
        }
        if bare {
            let drawing = self
                .icons
                .line(mark.path, BARE_GLYPH as u32, fill_of(s.legend), false);
            return slot.child(
                div()
                    .debug_selector(|| "bare-glyph".to_string())
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(drawing).size(px(BARE_GLYPH))),
            );
        }
        let drawing = self
            .icons
            .line(mark.path, TILE_GLYPH as u32, fill_of(s.tile_glyph), true);
        slot.child(
            div()
                .debug_selector(|| "mono-tile".to_string())
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(SPECTRAL_TILE_RADIUS))
                .bg(gpui_kit::linear_gradient(
                    180.,
                    gpui_kit::linear_color_stop(s.tile.0, 0.),
                    gpui_kit::linear_color_stop(s.tile.1, 1.),
                ))
                .shadow(vec![edge(self.colours.bevel_lit, 0., 1.)])
                .child(img(drawing).size(px(TILE_GLYPH))),
        )
    }

    /// `icon` drawn in `slot`, `size` points across, asking for a file's icon the first time it
    /// is drawn.
    fn icon_face(
        &mut self,
        icon: Icon,
        slot: gpui_kit::Div,
        size: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let colours = self.colours;
        let pixels = device_pixels(size, self.scale);
        match icon {
            Icon::Emoji(text) | Icon::Glyph(text) => slot.child(character(&text, colours)),
            Icon::Swatch { r, g, b, a } => {
                let mut fill: Hsla =
                    gpui_kit::rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32).into();
                fill.a = a as f32 / 255.0;
                // The ring sits outside the swatch (`--ring-outside`), so the colour fills the
                // whole tile.
                slot.bg(fill)
                    .shadow(vec![glaze::shadow(colours.hairline, 0., 0., 0., 1., false)])
            }
            Icon::Equals => {
                let tile = div()
                    .debug_selector(|| "answer-equals-tile".to_string())
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(EQUALS_SIZE))
                    .font_family(self.face.display.clone())
                    .child(style_probe("answer-equals", &self.styles))
                    .child("=");
                let tile = match colours.spectral {
                    Some(s) => tile
                        .rounded(px(SPECTRAL_TILE_RADIUS))
                        .bg(gpui_kit::linear_gradient(
                            180.,
                            gpui_kit::linear_color_stop(s.tile.0, 0.),
                            gpui_kit::linear_color_stop(s.tile.1, 1.),
                        ))
                        .shadow(vec![edge(s.edge_lit, 0., 1.)])
                        .text_color(s.tile_glyph),
                    None => tile
                        .rounded(px(TILE_RADIUS))
                        .bg(colours.tile)
                        .shadow(bevel(colours))
                        .text_color(colours.meta),
                };
                slot.child(tile)
            }
            Icon::Tile(name) => {
                let mark = self.icons.tables.mark(&name);
                // White on the tile's hue, a light line on a mid-tone ground on every theme:
                // drawn a weight up, so it does not break into dots. A row handing the query on
                // wears the neutral tile, its glyph in the words' full ink.
                let neutral = flashrail_core::launcher::marks::Marks::neutral(&name);
                let ink = if neutral {
                    let rgba = colours.text.to_rgb();
                    (
                        (rgba.r * 255.0) as u8,
                        (rgba.g * 255.0) as u8,
                        (rgba.b * 255.0) as u8,
                        rgba.a,
                    )
                } else {
                    (255, 255, 255, 1.0)
                };
                let drawing = (!mark.path.is_empty())
                    .then(|| self.icons.line(mark.path, TILE_GLYPH as u32, ink, true));
                let ground = if neutral {
                    colours.tile
                } else {
                    crate::ui::theme::tile_hue(mark.hue, colours.light)
                };
                slot.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(TILE_RADIUS))
                        .bg(ground)
                        .shadow(bevel(colours))
                        .when_some(drawing, |this, drawing| {
                            this.child(img(drawing).size(px(TILE_GLYPH)))
                        }),
                )
            }
            Icon::File { path, letter } => {
                if matches!(self.icons.held(&path), Held::Unknown) {
                    self.first_ask(&path, cx);
                }
                let renderer = cx.svg_renderer();
                match self.icons.at(&path, pixels, &renderer) {
                    // A picture of the slot's size in device pixels, decoded already, so this
                    // frame draws it pixel for pixel.
                    Held::Answered(Some(image)) => {
                        let now = cx.background_executor().now();
                        // An icon that waited and is drawn now (kept from the brain this very
                        // frame, as on a re-show of the same query) lands here, so this frame
                        // starts its fade instead of drawing it whole for one frame first.
                        self.icon_landing(&path, now);
                        let strength = self.icon_strength(&path, now);
                        self.icons_fading |= strength < 1.0;
                        slot.child(
                            div()
                                .size_full()
                                .opacity(strength)
                                .child(img(image).size_full().object_fit(ObjectFit::Contain)),
                        )
                    }
                    Held::Answered(None) | Held::Failed => slot.child(lettered(&letter, colours)),
                    Held::Asking | Held::Unknown => slot,
                }
            }
            Icon::Letter(letter) => slot.child(lettered(&letter, colours)),
        }
    }

    /// The row at `index`.
    /// The extension-updates batch's bar, 128 by 2 px: filled as far as the install has got,
    /// or, while it cannot say, a 40 % piece sweeping across every 1.4 s (still with less
    /// motion).
    fn update_bar(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let colours = self.colours;
        // The accent's deepest step on light, where the accent itself reads 2.3:1 on a selected
        // row; the track a strong hairline, so the bar's length reads before it fills.
        let fill = if colours.light {
            colours.accent_bright
        } else {
            colours.accent
        };
        let now = cx.background_executor().now();
        // The fill follows the install straight over 120 ms, as its width's transition did.
        let far = self.updating.far.map(|far| {
            self.tweens
                .linear("update-bar", far.clamp(0.0, 1.0), now, self.reduce_motion)
        });
        // Still with less motion asked for; behind another window too, since the sweep is a loop
        // with no end that runs only in front.
        let (left, width, alpha) = flashrail_core::launcher::updates::bar_piece(
            UPDATE_BAR_WIDTH,
            far,
            self.reduce_motion || self.sweep_still,
            now.duration_since(self.updating_since.unwrap_or(now)),
        );
        let piece = div()
            .debug_selector(|| "update-bar-piece".to_string())
            .absolute()
            .top_0()
            .left(px(left))
            .h_full()
            .w(px(width))
            .bg(fill.opacity(alpha));
        div()
            .debug_selector(|| "update-bar".to_string())
            .relative()
            .mt(px(UPDATE_BAR_GAP))
            .w(px(UPDATE_BAR_WIDTH))
            .h(px(UPDATE_BAR_HEIGHT))
            .overflow_hidden()
            .rounded_full()
            .bg(colours.hairline_strong)
            .child(piece)
    }

    fn row_element(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let colours = self.colours;
        let selected = index == self.selected && self.card_focused().is_none();
        // Its digit, while Ctrl is held, where its kind is: Raycast's grammar (D217 g).
        let numeric = self.keys.numeric && self.ctrl_held && index < 9;
        let icon = self.icon_slot(index, cx);
        let now = cx.background_executor().now();
        let reduced = self.reduce_motion;
        let spectral = colours.spectral;
        let effects = self.effects_on();
        let (rise, _) = self.light_rise(now);
        let row = &self.rows[index];
        let fill = self.tweens.colour(
            &format!("row:{}", row.id),
            // The row under the pointer is `--fill-1`, which wins as v0.4.8's `:hover` rule
            // did; the row the pointer last moved over keeps `--fill-2` while the pointer is
            // elsewhere (a keyboard scroll moved it off). Each eases in and out; in Spectral
            // each is there at once, and the selected row is its slab.
            if selected {
                colours.selected
            } else if self.under_pointer == Some(index) {
                colours.hover
            } else if self.pointer_here && self.pointer_row == Some(index) {
                colours.tile
            } else {
                colours.tile.opacity(0.0)
            },
            now,
            reduced || spectral.is_some(),
        );
        self.fills.insert(index, fill);
        // One moving value a row besides its fill, so a list asks as many as it always did (the
        // cycle gate holds the tweens' table to one size): the glass themes' lit top (`catch`),
        // or Spectral's slab edge, which eases in on the row the selection moved to.
        let (catch, lit) = if spectral.is_some() {
            let lit = self
                .tweens
                .number(
                    &format!("light:{}", row.id),
                    if selected { 1.0 } else { 0.0 },
                    now,
                    reduced || !effects,
                )
                .clamp(0.0, 1.0);
            (colours.catch, lit)
        } else {
            let catch = self.tweens.colour(
                &format!("catch:{}", row.id),
                colours.catch.opacity(if selected { 1.0 } else { 0.0 }),
                now,
                reduced,
            );
            (catch, 0.0)
        };
        let slab_edges = spectral
            .filter(|_| selected)
            .map(|s| slab_edge(&s, lit * rise))
            .unwrap_or_default();
        let face = &self.face;
        let stacked = row.update && self.updating.stacked();
        // The source and kind, a step brighter on the selected row's fill, where the plain
        // secondary ink falls under 4.5:1 on the dark themes (one ink on every row in Spectral).
        let secondary = if selected {
            colours.text_2
        } else {
            colours.meta
        };
        let meta_size = if spectral.is_some() {
            SPECTRAL_META_SIZE
        } else {
            META_SIZE
        };
        let title = div()
            .flex_shrink(1.)
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(px(if row.answer { QUERY_SIZE } else { TITLE_SIZE }))
            // An answer's title is set at the query's size, in the query's display face,
            // tracked as the query is.
            .when(row.answer, |this| {
                this.font_family(face.display.clone())
                    .font_features(crate::ui::theme::tracked(face, TRACK_TIGHT))
                    .child(style_probe("answer-title", &self.styles))
            })
            .line_height(px(TITLE_LINE))
            .font_weight(FontWeight::NORMAL)
            .text_color(colours.text)
            .child(highlighted(&row.title, &row.matched, colours.matched));
        let alias = row.alias.clone().map(|alias| {
            div()
                .flex_none()
                .self_center()
                .px(px(CHIP_INSET_X))
                .py(px(CHIP_INSET_Y))
                .rounded(px(TILE_RADIUS))
                .bg(colours.chip)
                .when_some(colours.spectral, |this, s| {
                    this.rounded(px(KEY_RADIUS))
                        .border_1()
                        .border_color(s.border)
                })
                .text_size(px(CHIP_SIZE))
                .font_features(crate::ui::theme::tracked(face, TRACK_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(colours.accent_bright)
                .whitespace_nowrap()
                .child(style_probe("alias-chip", &self.styles))
                .child(alias)
        });
        // A font's row shows a line set in the face it names: centred rather than on the title's
        // baseline, so a face with unusual metrics is cut by the row instead of sizing it, then
        // moved down onto about the title's baseline.
        let sample = (row.mode == "font").then(|| {
            div()
                .debug_selector(move || format!("sample-{index}"))
                .self_center()
                .relative()
                .top(px(FONT_SAMPLE_DROP))
                .flex_shrink(1.)
                .min_w_0()
                .ml(px(FONT_SAMPLE_GAP))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(row.title.clone())
                .font_features(gpui_kit::FontFeatures::default())
                .text_size(px(FONT_SAMPLE_SIZE))
                .line_height(px(FONT_SAMPLE_LINE))
                .text_color(secondary)
                .child(style_probe("font-sample", &self.styles))
                .child(FONT_SAMPLE)
        });
        let source = (!row.source.is_empty()).then(|| {
            // Gives up room six times faster than the title. Uses `TITLE_LINE` with a 0.5 px
            // optical drop inside `.items_center()` so `overflow_hidden` boxes align on their
            // text baselines instead of Taffy's bottom-margin fallback under `items_baseline()`.
            let text = div()
                .debug_selector(move || format!("source-{index}"))
                .relative()
                .top(px(0.5))
                .flex_shrink(6.)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(meta_size))
                .line_height(px(TITLE_LINE))
                .text_color(secondary)
                // A page's or a tab's address marked where it matched (D217 d), as a title is.
                .child(highlighted(
                    &row.source,
                    &row.source_matched,
                    colours.matched,
                ));
            if row.keep_tail {
                text.text_ellipsis_start()
            } else {
                text.text_ellipsis()
            }
        });
        let toggled = row.toggle.is_some();
        // A typed address whose Enter waits for its query's files says so in its kind's place,
        // quietly (CB3 M4).
        let opening = self.opening() == Some(row.id.as_str());
        let kind = if opening {
            elsewhere::OPENING.to_string()
        } else {
            row.kind.clone()
        };
        let badge = numeric.then(|| {
            let badge = keycap_on(format!("{}", index + 1), colours, CapSeat::Row)
                .debug_selector(move || format!("badge-{index}"));
            if toggled {
                badge.ml(px(CAP_GAP))
            } else {
                badge
            }
        });
        let right = match row.toggle {
            Some(on) => switch(&row.id, on, colours, &mut self.tweens, now, reduced),
            None if numeric => div().flex_none(),
            None => div()
                .flex_none()
                .flex()
                .items_center()
                .whitespace_nowrap()
                .text_size(px(meta_size))
                .text_color(secondary)
                .when(opening, |this| {
                    this.debug_selector(|| "opening".to_string())
                })
                // The row's own shortcut, one cap 12 px before its kind (D274).
                .when_some(row.shortcut.as_deref(), |this, chord| {
                    this.child(
                        div()
                            .debug_selector(move || format!("shortcut-{index}"))
                            .flex_none()
                            .flex()
                            .gap(px(MENU_CAP_GAP))
                            .mr(px(SHORTCUT_GAP))
                            .children(chord_caps(&footer::keycaps(chord), colours, CapSeat::Row)),
                    )
                })
                .map(|this| {
                    if row.update {
                        let failed = !self.updating.running && !self.updating.outcome.is_empty();
                        let pill_label: SharedString = if self.updating.running {
                            "Updating...".into()
                        } else if self.updating.parked {
                            "Review".into()
                        } else if failed {
                            "Retry update".into()
                        } else {
                            kind.into()
                        };
                        let pill_bg = if selected {
                            colours.info_fill_strong
                        } else {
                            colours.info_fill
                        };
                        let pill_ink = if selected { colours.text } else { colours.info };
                        this.child(
                            div()
                                .debug_selector(move || format!("kind-{index}"))
                                .flex_none()
                                .h(px(CAPSULE_CONTROL_HEIGHT))
                                .px(px(PILL_INSET))
                                .flex()
                                .items_center()
                                .gap(px(DOT_GAP))
                                .rounded(px(CAPSULE_CONTROL_RADIUS))
                                .bg(pill_bg)
                                .shadow(vec![
                                    edge(colours.info_top, 0., 1.),
                                    edge(colours.info_foot, 0., -1.),
                                    BoxShadow {
                                        color: colours.info_rim,
                                        offset: point(px(0.), px(0.)),
                                        blur_radius: px(0.),
                                        spread_radius: px(1.),
                                        inset: true,
                                    },
                                ])
                                .text_color(pill_ink)
                                .whitespace_nowrap()
                                .child(
                                    div()
                                        .size(px(DOT))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(pill_ink),
                                )
                                .child(pill_label),
                        )
                    } else {
                        this.child(
                            div()
                                .debug_selector(move || format!("kind-{index}"))
                                .child(kind),
                        )
                    }
                }),
        };
        let count = self.rows.len();
        div()
            .id(("row", index))
            .debug_selector(move || format!("row-{index}"))
            .role(Role::ListBoxOption)
            .aria_label(row.title.clone())
            .aria_selected(selected)
            .aria_position_in_set(index + 1)
            .aria_size_of_set(count)
            .size_full()
            .relative()
            .px(px(ROW_INSET))
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .rounded(px(row_radius(&self.colours)))
            // The selected row's fill and lit top, or the fill under the pointer, easing in and
            // out over 120 ms; in Spectral the selected row is a clean slab of white laid over
            // the glass, a touch more at its top, with a delicate edge (`slab_edge`): no grain
            // and no fringe of its own, the window's light being the one light.
            .map(|this| match spectral {
                // One flat colour: GPUI dithers a gradient, which on a slab this quiet reads as
                // grain (a spread of 32 to 42 along each row, measured on the display).
                Some(s) if selected => this
                    .debug_selector(|| "slab".to_string())
                    .bg(s.slab)
                    .shadow(slab_edges),
                Some(_) => this.bg(fill),
                None => this.bg(fill).shadow(vec![edge(catch, 0., 1.)]),
            })
            .when(row.update, |this| {
                this.border_b_1().border_color(colours.hairline)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    guard("a press on a row", || {
                        view.pointed(index, event.click_count, cx)
                    })
                }),
            )
            .child(icon)
            .child(if stacked {
                // A batch running or just ended: the source moves under the title, where the
                // batch's line goes, with the bar under it while it runs.
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(TITLE_GAP))
                            .overflow_hidden()
                            .child(title)
                            .children(alias),
                    )
                    .child({
                        let line = div()
                            .id("update-line")
                            .debug_selector(|| "update-line".to_string())
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(META_SIZE))
                            .line_height(px(META_LINE))
                            .text_color(colours.meta)
                            .child(self.updating.under().to_string());
                        // What the last batch left, with the whole of it on a rest: the line
                        // ellipsises, and the reason is the part worth reading.
                        if self.updating.running {
                            line
                        } else {
                            self.hinted(HintOn::UpdateOutcome, line, cx)
                        }
                    })
                    .children(self.updating.running.then(|| self.update_bar(cx)))
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(TITLE_GAP))
                    .overflow_hidden()
                    .child(title)
                    .children(alias)
                    .children(sample)
                    .children(source)
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(right)
                    .children(badge),
            )
            .into_any_element()
    }

    /// The line at `at`: a heading, or a row.
    fn line_element(&mut self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.lines[at].clone() {
            // In Spectral a heading is structure: 12 px at 600 in `--text-3`.
            Line::Heading(label) => div()
                .size_full()
                .flex()
                .items_end()
                .px(px(ROW_INSET))
                .pb(px(HEADING_BELOW))
                .text_size(px(META_SIZE))
                .map(|this| match self.colours.spectral {
                    Some(s) => this.font_weight(FontWeight::SEMIBOLD).text_color(s.heading),
                    None => this
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.colours.meta),
                })
                .child(label)
                .into_any_element(),
            Line::Row(index) | Line::Stacked(index) => self.row_element(index, cx),
        }
    }

    /// The list's lines in view, each where the scroll puts it, the file preview `strip` over
    /// them, and the scrollbar's thumb.
    fn list(&mut self, strip: Option<AnyElement>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (tops, content) = list::tops(&self.lines);
        let range = list::visible(&self.lines, self.scroll_top, self.viewport);
        let mut drawn = Vec::with_capacity(range.len() + 1);
        // Rows keep their width whether or not the list overflows, so the kind labels never
        // move: the thumb's track is the list's right inset, beside the rows, never over them.
        let right = LIST_INSET;
        for at in range {
            let top = tops[at] - self.scroll_top;
            let tall = list::height(&self.lines, at);
            let line = self.line_element(at, cx);
            drawn.push(
                div()
                    .absolute()
                    .top(px(top))
                    .left(px(LIST_INSET))
                    .right(px(right))
                    .h(px(tall))
                    .child(line)
                    .into_any_element(),
            );
        }
        if self.up {
            self.ask_ahead(cx);
        }
        if list::runs_under(&self.lines, self.scroll_top, self.viewport) {
            let end = match self.colours.spectral {
                Some(_) => self.colours.fill.opacity(1.0),
                None => self.colours.fade,
            };
            drawn.push(foot_fade(end).into_any_element());
        }
        // Rows scrolled up under the search row fade into the window's surface there, as they
        // fade into the footer below: no row is cut by a hard edge.
        if self.scroll_top > 0.5 {
            let surface = self.colours.fill;
            drawn.push(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(FADE - FADE_HELD))
                    .bg(gpui_kit::linear_gradient(
                        180.,
                        gpui_kit::linear_color_stop(surface, 0.),
                        gpui_kit::linear_color_stop(surface.opacity(0.0), 1.),
                    ))
                    .into_any_element(),
            );
        }
        // Over the rows and their fades, so nothing of the list reflows for it.
        drawn.extend(strip);
        // The scrollbar, over the rows' right padding: a press on its track pages toward the
        // press, and the thumb drags.
        if let Some((at, tall)) = list::thumb(self.scroll_top, self.viewport, content, CAP_HEIGHT) {
            drawn.push(
                div()
                    .id("scroll-track")
                    .debug_selector(|| "scroll-track".to_string())
                    .absolute()
                    .top_0()
                    .right_0()
                    .w(px(SCROLLBAR))
                    .h(px(self.viewport))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, event: &MouseDownEvent, _, cx| {
                            guard("a press on the scrollbar's track", || {
                                cx.stop_propagation();
                                view.track_pressed(f32::from(event.position.y), cx)
                            })
                        }),
                    )
                    .child(
                        div()
                            .id("scroll-thumb")
                            .debug_selector(|| "scroll-thumb".to_string())
                            .absolute()
                            .top(px(at))
                            .right(px((SCROLLBAR - THUMB) / 2.0))
                            .w(px(THUMB))
                            .h(px(tall))
                            .rounded_full()
                            .bg(self.colours.thumb)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, event: &MouseDownEvent, _, cx| {
                                    guard("a press on the scrollbar's thumb", || {
                                        cx.stop_propagation();
                                        view.thumb_drag =
                                            Some((f32::from(event.position.y), view.scroll_top));
                                        cx.notify();
                                    })
                                }),
                            ),
                    )
                    .into_any_element(),
            );
        }
        drawn
    }

    /// The pointer moved with the thumb taken (`y` down the window), or let go of it.
    fn thumb_moved(&mut self, y: f32, held: bool, cx: &mut Context<Self>) {
        let Some((from_y, from)) = self.thumb_drag else {
            return;
        };
        if !held {
            self.thumb_drag = None;
            return;
        }
        let (_, content) = list::tops(&self.lines);
        let to = list::thumb_dragged(from, y - from_y, self.viewport, content, CAP_HEIGHT);
        if to != self.scroll_top {
            self.scroll_top = to;
            cx.notify();
        }
    }

    /// A press on the scrollbar's track, `y` down the window: a page toward it at once, then
    /// another while it is held, as a scrollbar's track repeats.
    fn track_pressed(&mut self, y: f32, cx: &mut Context<Self>) {
        self.track_presses += 1;
        let press = self.track_presses;
        let at = y - self.list_top();
        self.track_held = Some((press, at));
        if !self.track_paged() {
            return;
        }
        cx.spawn(async move |view, cx| {
            polled("a held press on the scrollbar's track", async move {
                let mut wait = list::TRACK_FIRST_REPEAT;
                loop {
                    cx.background_executor().timer(wait).await;
                    wait = list::TRACK_REPEAT;
                    let going = view
                        .update(cx, |view, cx| {
                            let held = view.track_held.is_some_and(|(n, _)| n == press);
                            let moved = held && view.track_paged();
                            if moved {
                                cx.notify();
                            }
                            moved
                        })
                        .unwrap_or(false);
                    if !going {
                        break;
                    }
                }
            })
            .await
        })
        .detach();
        cx.notify();
    }

    /// One page toward where the track is held; whether the list moved.
    fn track_paged(&mut self) -> bool {
        let Some((_, at)) = self.track_held else {
            return false;
        };
        let (_, content) = list::tops(&self.lines);
        let to = list::track_paged(self.scroll_top, at, self.viewport, content, CAP_HEIGHT);
        let moved = to != self.scroll_top;
        self.scroll_top = to;
        moved
    }

    /// Whether the scrollbar's thumb is being dragged.
    pub fn thumb_dragged(&self) -> bool {
        self.thumb_drag.is_some()
    }
}

impl Render for LauncherView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("the launcher's render", || {
            let drawn = self.draw(window, cx);
            self.count_images();
            drawn
        })
    }
}

/// The Flashrail menu's height: its entries, the lines between them and its padding.
pub fn menu_height() -> f32 {
    let lines = MENU.iter().filter(|entry| entry.after_a_line).count();
    MENU.len() as f32 * MENU_ITEM
        + lines as f32 * (1.0 + 2.0 * SEPARATOR_MARGIN_Y)
        + 2.0 * MENU_PADDING
}

/// A popover's width in a window `width` across: its `own`, or what the window leaves inside its
/// edges when the screen made the launcher narrower than that.
pub fn popover_width(own: f32, width: f32) -> f32 {
    own.min((width - 2.0 * MENU_EDGE).max(0.0))
}

/// The action panel's width for entries whose words and keys are these wide: the longest one's,
/// with its glyph and its insets, no narrower than [`PANEL_NARROWEST`] and no wider than
/// [`PANEL_WIDEST`], where the words end in an ellipsis.
pub fn panel_width(entries: impl Iterator<Item = (f32, f32)>) -> f32 {
    let beside = 2.0 * (MENU_PADDING + CONTROL_INSET) + MENU_GLYPH_BOX + CHIN_INSET;
    entries
        .map(|(words, keys)| {
            let keys = if keys > 0.0 {
                PANEL_KEYS_GAP + keys
            } else {
                0.0
            };
            (beside + words + keys).ceil()
        })
        .fold(PANEL_NARROWEST, f32::max)
        .min(PANEL_WIDEST)
}

/// A list row's corners, and so the selection slab's: Spectral's, or the other themes'.
pub fn row_radius(colours: &RowColours) -> f32 {
    if colours.spectral.is_some() {
        SPECTRAL_ROW_RADIUS
    } else {
        ROW_RADIUS
    }
}

/// Where the list starts down the window: under the search row and its line, and under the
/// widget row when it shows.
pub fn list_top(row_shown: bool) -> f32 {
    SEARCH_HEIGHT + 1.0 + if row_shown { crate::ui::cards::ROW_BAND } else { 0.0 }
}

/// The list's height in a window of `height` with the list starting at `top`: what is left above
/// the foot's room. The list's own area runs on [`FOOT_ROOM`] further, under the capsules.
pub fn list_height(height: f32, top: f32) -> f32 {
    (height - top - FOOT_ROOM).max(0.0)
}

/// A favorite in the compact bar: its icon, drawn a step smaller and quieter than a row's so
/// the field stays the bar's content, the icon's corners, and the box it is pressed in, one
/// box after another (a pitch of 28, and with the row's gap 16 before the AI chip).
pub const FAVORITE_ICON: f32 = 20.0;
pub const FAVORITE_RADIUS: f32 = 5.0;
/// The corners of the ring the keyboard's place among the favorites is drawn with: the icon's
/// corners (5) and the 2 px of room inside the ring, so the ring's inner edge is concentric
/// with the icon's, plus the ring's own 2.
pub const FAVORITE_RING_RADIUS: f32 = 9.0;
pub const FAVORITE_BOX: f32 = 28.0;

impl LauncherView {
    /// The height the frame is laid out at: the window's, or, while a compact launcher's
    /// results show, its open height, so nothing in the frame moves as the window's foot opens
    /// and closes under it.
    pub fn frame_height(&self, window: &Window, cx: &gpui_kit::App) -> f32 {
        let drawn = f32::from(window.viewport_size().height);
        let results = !self.bar_only(cx) || self.closing.is_some();
        if self.compact.is_some() && results && self.open_height > 0.0 {
            self.open_height
        } else {
            drawn
        }
    }

    /// Exchanges the rows, the list's lines, the actions, the selection, the scroll and the
    /// query they answer with the copy a closing fold keeps: called before the frame's list is
    /// built and again after the foot is, so the frame draws the copy and nothing else sees it.
    fn swap_closing(&mut self) {
        let Some(closing) = self.closing.as_mut() else {
            return;
        };
        std::mem::swap(&mut self.rows, &mut closing.rows);
        std::mem::swap(&mut self.lines, &mut closing.lines);
        std::mem::swap(&mut self.actions, &mut closing.actions);
        std::mem::swap(&mut self.selected, &mut closing.selected);
        std::mem::swap(&mut self.scroll_top, &mut closing.scroll_top);
        std::mem::swap(&mut self.showing, &mut closing.showing);
    }

    /// The compact bar's favorites, each its icon in a box that opens it when pressed.
    fn favorite_icons(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        (0..self.favorites.len().min(self.favorites_fit))
            .map(|at| {
                let icon = row_icon(&self.favorites[at]);
                let title = self.favorites[at].title.clone();
                let slot = div()
                    .size(px(FAVORITE_ICON))
                    .flex_none()
                    .rounded(px(FAVORITE_RADIUS))
                    .overflow_hidden();
                // A letter stands in for a missing icon: a face with no rim, its letter in the
                // prompt's ink, so it does not read as a key to press. A file whose icon cannot
                // be had stands in the same way.
                let colours = self.colours;
                let letter_face = move |letter: String, slot: gpui_kit::Div| {
                    slot.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(FAVORITE_RADIUS))
                            .bg(colours.tile)
                            .text_size(px(META_SIZE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.meta)
                            .child(letter),
                    )
                };
                let face = match icon {
                    Icon::Letter(letter) => letter_face(letter, slot),
                    Icon::File { path, letter }
                        if matches!(
                            self.icons.at(
                                &path,
                                device_pixels(FAVORITE_ICON, self.scale),
                                &cx.svg_renderer()
                            ),
                            Held::Answered(None) | Held::Failed
                        ) =>
                    {
                        letter_face(letter, slot)
                    }
                    icon => self.icon_face(icon, slot, FAVORITE_ICON, cx),
                };
                // The key's place among them is a ring in the accent, as focus is drawn.
                let focused = self.favorite_at == Some(at);
                // The accent reads 2.6:1 on the light bar, under a focus mark's 3:1: its deepest
                // step there.
                let ring = if colours.light {
                    colours.accent_bright
                } else {
                    colours.accent
                };
                let button = div()
                    .id(("favorite", at))
                    .debug_selector(move || format!("favorite-{at}"))
                    .role(Role::Button)
                    .aria_label(title)
                    .size(px(FAVORITE_BOX))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(FAVORITE_RING_RADIUS))
                    .when(focused, |this| this.border_2().border_color(ring))
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("a favorite pressed", || view.open_favorite(at, cx))
                    }));
                self.hinted(HintOn::Favorite(at), button, cx)
                    .child(face)
                    .into_any_element()
            })
            .collect()
    }
    /// The launcher's frame: the search row, the line under it, and the list or its empty state.
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui_kit::Div {
        self.scale = window.scale_factor();
        self.tweens.begin();
        // Nothing has faded in yet this frame; the pictures let go during the last one lose
        // their textures now, with the window at hand.
        self.icons_fading = false;
        for image in std::mem::take(&mut self.icons_to_drop) {
            cx.drop_image(image, Some(window));
        }
        self.extension_flush_window_sync(window, cx);
        self.sweep_still = !window.is_window_active();
        self.card_frame(window, cx);
        // The panel's filter field: emptied with a panel that opens empty, the keyboard's while
        // the panel draws it, and the search field's again once the panel has gone.
        match &self.panel {
            Some(open) => {
                let drawn = panel::has_filter(open.entries(&self.actions).len(), &open.filter);
                if open.filter.is_empty() && !self.panel_field.read(cx).value().is_empty() {
                    self.panel_field
                        .update(cx, |field, cx| field.set_value("", window, cx));
                }
                if drawn && self.up && !self.filter_focused(window, cx) {
                    self.panel_field
                        .update(cx, |field, cx| field.focus(window, cx));
                }
            }
            None => self.filter_let_go(window, cx),
        }
        // A tooltip whose element the last frame did not paint goes with it (a leave never
        // comes for an element that is gone), its rest too; this frame's paint fills the list
        // again.
        self.hint_drawn = std::mem::take(&mut *self.hint_at.borrow_mut());
        let painted = |on: HintOn, drawn: &[(HintOn, gpui_kit::Bounds<gpui_kit::Pixels>)]| {
            drawn.iter().any(|(at, _)| *at == on)
        };
        if self
            .hint
            .is_some_and(|hint| !painted(hint.on, &self.hint_drawn))
        {
            self.hint = None;
        }
        if self.chip_lit && !painted(HintOn::Chip, &self.hint_drawn) {
            self.chip_lit = false;
        }
        // The footer controls the last frame painted, and where.
        self.footer_drawn = std::mem::take(&mut *self.footer_at.borrow_mut());
        *self.footer_last.borrow_mut() = self.footer_drawn.iter().map(|(id, _)| *id).collect();
        self.sync_stacked();
        // What was said below the bar since the last frame opens the fold, or closes it.
        if self.settle(cx) && self.rows.is_empty() && self.answering.is_none() {
            self.search(cx);
        }
        // A closing fold keeps its results drawn until the window is the bar's height.
        if let Some(closing) = &self.closing {
            let shrunk = f32::from(window.viewport_size().height)
                <= flashrail_core::launcher::fold::BAR as f32 + 0.5;
            if shrunk || closing.since.elapsed() >= CLOSING_AT_MOST || !self.up {
                self.closing = None;
            } else {
                window.request_animation_frame();
            }
        }
        let bar = self.bar_only(cx) && self.closing.is_none();
        let frame_height = self.frame_height(window, cx);
        let viewport = list_height(frame_height, self.list_top());
        if viewport != self.viewport {
            self.viewport = viewport;
            self.scroll_top = list::wheeled(&self.lines, self.scroll_top, 0.0, viewport);
            self.reveal();
        }
        // The results the closing fold keeps are drawn from the copy it took, in the place of
        // the rows, which hold nothing for a key or a press to reach.
        self.swap_closing();
        self.pointer_here = self.pointer_moved && window.is_window_hovered();
        self.mouse = window.mouse_position();
        // The chip is lit where the pointer is over it as the last frame painted it, as the
        // footer's controls are: a hover event the window never sent (the pointer was over it
        // across a hide) or never ended (it went undrawn) does not leave it dark or lit.
        if self.pointer_here {
            let over = self
                .hint_drawn
                .iter()
                .any(|(on, bounds)| *on == HintOn::Chip && bounds.contains(&self.mouse));
            if over != self.chip_lit {
                self.hint_hovered(HintOn::Chip, over, cx);
            }
        }
        self.under_pointer = self.row_under_pointer(window);
        self.fills.clear();
        self.menu_fills.clear();
        self.look_at_selected(cx);
        // Spectral's light rises from the summon's first frame, asking for frames only while it
        // does; its grain is made once at this scale and drawn only where the light falls.
        let lit_at = cx.background_executor().now();
        if self.up && self.light_since.is_none() {
            self.light_since = Some(lit_at);
        }
        if self.up && self.light_rising(lit_at) {
            window.request_animation_frame();
        }
        let scale = window.scale_factor();
        let across = f32::from(window.viewport_size().width);
        let spectral = self.colours.spectral;
        let grain = self.grain(spectral.map(|s| s.material), (across, frame_height), scale);
        // The window's light, drawn only with effects on: under the search row and the list at
        // the top, in the footer's band at the foot.
        let (light_top, light_foot) = match spectral.filter(|_| self.effects_on()) {
            Some(s) => {
                let (top, foot) = window_light(
                    &s,
                    (across, frame_height),
                    scale,
                    self.light_rise(lit_at),
                    grain.as_ref(),
                );
                (Some(top), Some(foot))
            }
            None => (None, None),
        };
        self.list_width = across - 2.0 * LIST_INSET;
        let strip = self.strip_element(window, cx);
        let lines = self.list(strip, cx);
        let colours = self.colours;
        let nothing = self.rows.is_empty() && self.answering.is_none();
        // A view Enter could not open is named in place of the list, in the empty list's style.
        let pane = match (&self.not_drawn, &self.search_failed) {
            (Some(headline), _) => Some((
                "not-drawn",
                headline.clone(),
                flashrail_core::launcher::enter::NOT_DRAWN_HINT.to_string(),
            )),
            // A failed search, in the same style, its headline marked in the danger ink.
            (None, Some(why)) if nothing => {
                let (headline, hint) = footer::search_failed(why);
                Some(("search-failed", headline, hint))
            }
            (None, _) if nothing => {
                let (headline, hint) = footer::standing(&self.showing, self.building);
                Some(("empty", headline, hint))
            }
            (None, _) => None,
        };
        // The status line comes before the words drawn in place of the list, as it is the
        // newer of the two.
        let on_favorite = self
            .favorite_at
            .and_then(|at| self.favorites.get(at))
            .map(|favorite| favorite.title.clone());
        let card_said = self
            .card
            .as_ref()
            .map(|(front, card)| {
                let focused = match card.focus {
                    Button::Confirm => &front.confirm,
                    Button::Cancel => &front.cancel,
                };
                question::announced(&front.title, &front.text, focused)
            })
            .or_else(|| {
                self.permission_ask.as_ref().map(|perm| {
                    let focused = match perm.card.focus {
                        Button::Confirm => "Allow",
                        Button::Cancel => "Deny",
                    };
                    question::announced(&perm.asking.title, &perm.asking.touches, focused)
                })
            });
        let saying = self.up.then(|| {
            // A card is said first: it holds the keyboard, and its focused button is the answer.
            if card_said.is_some() {
                card_said.clone()
            // The favorite the keyboard is on is named, for a screen reader, as it is reached.
            } else if on_favorite.is_some() {
                on_favorite.clone()
            } else if self.status.is_empty() {
                pane.as_ref().map(|(_, headline, _)| headline.clone())
            } else {
                Some(self.status.clone())
            }
        });
        self.announce_now(saying.flatten());
        let listed = pane.is_none();
        let warning = pane
            .as_ref()
            .is_some_and(|(named, ..)| *named == "search-failed")
            .then(|| {
                let rgba = colours.danger.to_rgb();
                self.icons.mark(
                    footer::SEARCH_FAILED_GLYPH,
                    EMPTY_HEADLINE_SIZE as u32,
                    (
                        (rgba.r * 255.0) as u8,
                        (rgba.g * 255.0) as u8,
                        (rgba.b * 255.0) as u8,
                        rgba.a,
                    ),
                )
            });
        // The mark over an empty list, in the text's ink and drawn faint.
        let empty_mark = self
            .icons
            .mark(MARK_32, EMPTY_MARK as u32, fill_of(colours.text));
        let chin = foot::band(light_foot, self.chin(cx));
        let widget_row = self.widgets.shown.then(|| self.widget_row(cx));
        let row_folded = bar && self.widgets.shown;
        self.swap_closing();
        // A popover that opened or closed since the last frame starts its transition here,
        // and asks for frames until it is done.
        let now = cx.background_executor().now();
        let menu_drawn = self
            .menu_pop
            .step(self.menu.as_ref(), now, self.reduce_motion);
        let panel_drawn = self
            .panel_pop
            .step(self.panel.as_ref(), now, self.reduce_motion);
        if menu_drawn.as_ref().is_some_and(|d| d.moving)
            || panel_drawn.as_ref().is_some_and(|d| d.moving)
        {
            window.request_animation_frame();
        }
        // The update row's sweep moves while a batch runs that cannot say how far it is.
        if !self.updating.running {
            self.updating_since = None;
        } else if self.updating_since.is_none() {
            self.updating_since = Some(now);
        }
        // Only while the launcher is up and in front: a hidden launcher asks for no frames, and
        // one behind another window draws the bar still (the 120 ms changes still finish there).
        if self.updating.running
            && self.updating.far.is_none()
            && !self.reduce_motion
            && self.up
            && !self.sweep_still
        {
            window.request_animation_frame();
        }
        self.menu_last = menu_drawn.as_ref().map(|drawn| drawn.shown);
        self.panel_last = panel_drawn.as_ref().map(|drawn| drawn.shown);
        let height = frame_height;
        let window_across = f32::from(window.viewport_size().width);
        let menu = menu_drawn.map(|drawn| {
            let across = popover_width(MENU_WIDTH, window_across);
            self.menu_element(drawn.state, drawn.shown, across, cx)
        });
        let action_panel = panel_drawn.map(|drawn| {
            let own = self.panel_fits(&drawn.state, window);
            let across = popover_width(own, window_across);
            self.panel_element(height, across, drawn.state, drawn.shown, cx)
        });
        let ext_popovers = self.render_extension_popovers(height, &colours, cx);
        let selection_popover = self.render_selection_popover(colours, cx);
        let folder_browse_popover = self.render_folder_browse_popover(cx);
        let tooltip = self.tooltip(window, cx);
        let window_width = f32::from(window.viewport_size().width);
        let card = self.card_element(height, window_width, cx);
        let permission_card = self.render_permission_card(height, window_width, cx);
        let asker = self.ai_chip(window, cx);
        // In the bar while the field is empty, and still there when something said below it
        // opened the fold.
        let favorites =
            if self.compact.is_some_and(|compact| compact.favorites) && self.query(cx).is_empty() {
                // As many as fit beside the prompt and the chip.
                self.favorites_fit = flashrail_core::launcher::fold::favorites_that_fit(
                    f64::from(window.viewport_size().width),
                    self.favorites.len(),
                );
                self.favorite_icons(cx)
            } else {
                self.favorite_at = None;
                Vec::new()
            };
        // While the scrollbar's thumb or track is held, every move and the release anywhere in
        // the window are its.
        let holding = (self.thumb_drag.is_some() || self.track_held.is_some()).then(|| {
            let view = cx.entity().downgrade();
            gpui_kit::canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let moved = view.clone();
                    window.on_mouse_event(move |event: &gpui_kit::MouseMoveEvent, phase, _, cx| {
                        if phase != gpui_kit::DispatchPhase::Bubble {
                            return;
                        }
                        let held = event.pressed_button == Some(MouseButton::Left);
                        let y = f32::from(event.position.y);
                        let _ = moved.update(cx, |view, cx| {
                            guard("the scrollbar's thumb dragged", || {
                                view.thumb_moved(y, held, cx)
                            })
                        });
                    });
                    let up = view.clone();
                    window.on_mouse_event(move |event: &gpui_kit::MouseUpEvent, phase, _, cx| {
                        if phase != gpui_kit::DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                        {
                            return;
                        }
                        let _ = up.update(cx, |view, cx| {
                            view.thumb_drag = None;
                            view.track_held = None;
                            cx.notify();
                        });
                    });
                },
            )
            .absolute()
            .size_0()
        });
        // While a gap in the widget row is held, every move and the release anywhere in the
        // window are its, and the pointer keeps the resize cursor off the gap.
        let row_held = self.row_drag.is_some().then(|| {
            let view = cx.entity().downgrade();
            gpui_kit::canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    window.set_window_cursor_style(gpui_kit::CursorStyle::ResizeLeftRight);
                    let moved = view.clone();
                    window.on_mouse_event(move |event: &gpui_kit::MouseMoveEvent, phase, _, cx| {
                        if phase != gpui_kit::DispatchPhase::Bubble {
                            return;
                        }
                        let held = event.pressed_button == Some(MouseButton::Left);
                        let x = f32::from(event.position.x);
                        let _ = moved.update(cx, |view, cx| {
                            guard("a gap in the widget row dragged", || {
                                view.row_drag_moved(x, held, cx)
                            })
                        });
                    });
                    let up = view.clone();
                    window.on_mouse_event(move |event: &gpui_kit::MouseUpEvent, phase, _, cx| {
                        if phase != gpui_kit::DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                        {
                            return;
                        }
                        let _ = up.update(cx, |view, cx| {
                            guard("a gap in the widget row let go", || view.row_drag_ended(cx))
                        });
                    });
                },
            )
            .absolute()
            .size_0()
        });
        // The pointer moved in the window since the summon: what is under it counts again. Heard
        // by the window, whatever surface the move is over (a popover's scrim and the preview
        // strip take the pointer from the root), and only until the first move.
        let moved = (!self.pointer_moved).then(|| {
            let view = cx.entity().downgrade();
            gpui_kit::canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    window.on_mouse_event(move |_: &gpui_kit::MouseMoveEvent, phase, _, cx| {
                        if phase != gpui_kit::DispatchPhase::Capture {
                            return;
                        }
                        let _ = view.update(cx, |view, cx| {
                            guard("the pointer moving in the launcher", || {
                                if !view.pointer_moved {
                                    view.pointer_moved = true;
                                    cx.notify();
                                }
                            })
                        });
                    });
                },
            )
            .absolute()
            .size_0()
        });
        let wash = self.wash(window, cx);
        // A vector path, not a picture: a picture in the search row moved GPUI's atlas so that it
        // grew once late in the cycle gate (+672 B by summon 24).
        let lead_mark = colours.spectral.map(|s| s.legend);
        let face = self.face.clone();
        // Sub-view mode overrides the search bar lead, right controls, body, and footer chin.
        let subview_label: Option<&'static str> = match &self.mode {
            LauncherMode::Root => None,
            LauncherMode::Emoji(_) => Some("Emoji"),
            LauncherMode::Clipboard(_) => Some("Clipboard"),
            LauncherMode::ListSubview(s) => Some(s.kind.crumb_label()),
            LauncherMode::NamingWorkspace(_) => Some("Save Workspace"),
            LauncherMode::Widgets(_) => Some("Widgets"),
            LauncherMode::Store(s) => Some(
                if s.enlarged.is_some() || s.deciding.is_some() || s.opened.is_some() {
                    "Back"
                } else {
                    "Store"
                },
            ),
            LauncherMode::Switcher(_) => Some("Windows"),
            LauncherMode::KeySheet(_) => Some("Search"),
            LauncherMode::Extension(ext) => Some(if ext.nav_depth > 1 { "Back" } else { "Search" }),
            LauncherMode::Prompt(p) => Some(p.kind.crumb_label()),
            LauncherMode::ScriptOutput(_) => Some("Script"),
            LauncherMode::MoveDestination(_) => Some("Move"),
            LauncherMode::LayoutPicker(_) => Some("Layout"),
            LauncherMode::Selection(_) => Some("Selection"),
            LauncherMode::FolderBrowse(_) => Some("Folders"),
            LauncherMode::Answer(_) => Some(crate::ui::ask::answer::CRUMB),
        };
        let subview_header_right: Option<AnyElement> = match &self.mode {
            LauncherMode::Root => None,
            LauncherMode::Emoji(_) => Some(self.draw_emoji_header_controls(cx)),
            LauncherMode::Clipboard(_) => Some(self.draw_clipboard_header_controls(cx)),
            LauncherMode::ListSubview(_) => Some(self.render_list_subview_header_right(colours, cx)),
            LauncherMode::NamingWorkspace(_) => None,
            LauncherMode::Widgets(_) => None,
            LauncherMode::Store(_) => Some(self.render_store_header_right(colours, cx)),
            LauncherMode::Switcher(_) => Some(self.render_switcher_header_right(&colours, cx)),
            LauncherMode::KeySheet(_) => None,
            LauncherMode::Extension(_) => Some(self.render_extension_header_right(&colours, cx)),
            LauncherMode::FolderBrowse(_) => Some(self.draw_folder_browse_header_controls(cx)),
            LauncherMode::Prompt(_)
            | LauncherMode::ScriptOutput(_)
            | LauncherMode::MoveDestination(_)
            | LauncherMode::LayoutPicker(_)
            | LauncherMode::Selection(_)
            | LauncherMode::Answer(_) => None,
        };
        let subview_body: Option<AnyElement> = match &self.mode {
            LauncherMode::Root => None,
            LauncherMode::Emoji(_) => Some(self.draw_emoji_body(viewport, cx)),
            LauncherMode::Clipboard(_) => Some(self.draw_clipboard_body(viewport, window, cx)),
            LauncherMode::ListSubview(_) => Some(self.render_list_subview(viewport, colours, cx)),
            LauncherMode::NamingWorkspace(_) => Some(self.render_workspace(colours, cx)),
            LauncherMode::Widgets(_) => Some(self.render_widgets_board(colours, cx)),
            LauncherMode::Store(_) => Some(self.render_store(viewport, colours, cx)),
            LauncherMode::Switcher(_) => Some(self.render_switcher(viewport, &colours, window, cx)),
            LauncherMode::KeySheet(_) => Some(self.render_key_sheet(viewport, &colours, cx)),
            LauncherMode::Extension(_) => {
                Some(self.render_extension(viewport, window_width, &colours, window, cx))
            }
            LauncherMode::Prompt(_) => Some(self.render_prompt(colours, cx)),
            LauncherMode::ScriptOutput(_) => Some(self.render_script_output(colours, cx)),
            LauncherMode::MoveDestination(_) => Some(self.render_move_destination(colours, cx)),
            LauncherMode::LayoutPicker(_) => Some(self.render_layout_picker(colours, cx)),
            LauncherMode::Selection(_) => Some(self.render_selection(colours, cx)),
            LauncherMode::FolderBrowse(_) => Some(self.draw_folder_browse_body(viewport, window, cx)),
            LauncherMode::Answer(_) => Some(self.render_answer_body()),
        };
        let subview_chin: Option<AnyElement> = match &self.mode {
            LauncherMode::Root => None,
            LauncherMode::Emoji(_) => Some(self.draw_emoji_chin(cx)),
            LauncherMode::Clipboard(_) => Some(self.draw_clipboard_chin(cx)),
            LauncherMode::Switcher(_) => Some(self.render_switcher_chin(&colours, cx)),
            LauncherMode::KeySheet(_) => Some(self.render_key_sheet_chin(&colours, cx)),
            LauncherMode::Extension(_) => Some(self.render_extension_chin(&colours, cx)),
            LauncherMode::FolderBrowse(_) => Some(self.draw_folder_browse_chin(cx)),
            LauncherMode::Answer(_) => Some(self.render_answer_chin(cx)),
            LauncherMode::ListSubview(_)
            | LauncherMode::NamingWorkspace(_)
            | LauncherMode::Widgets(_)
            | LauncherMode::Store(_)
            | LauncherMode::Prompt(_)
            | LauncherMode::ScriptOutput(_)
            | LauncherMode::MoveDestination(_)
            | LauncherMode::LayoutPicker(_)
            | LauncherMode::Selection(_) => None,
        };
        let in_subview = subview_label.is_some();
        let back_hover = self.subview_back_hover;

        let root = div()
            .w_full()
            .h(px(frame_height))
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_features(face.features.clone())
            // A press anywhere puts the list back in place of a view's name, before whatever
            // was pressed takes it.
            .capture_any_mouse_down(cx.listener(|view, _: &MouseDownEvent, _, cx| {
                guard("a press in the launcher", || view.clear_not_drawn(cx))
            }))
            // Ctrl held shows the digits Ctrl and a digit reach; let go, they go (D217 g).
            .on_modifiers_changed(cx.listener(
                |view, event: &gpui_kit::ModifiersChangedEvent, _, cx| {
                    guard("a modifier pressed in the launcher", || {
                        view.ctrl_changed(event.modifiers.control, cx)
                    })
                },
            ))
            .children(moved)
            // The theme's chroma wash, over the surface and under everything drawn on it.
            .children(wash.map(|wash| {
                img(wash)
                    .debug_selector(|| "chroma".to_string())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill)
            }))
            // Spectral's upper light: over the glass, under every word, line and row.
            .children(light_top)
            .child(
                div()
                    .h(px(SEARCH_HEIGHT))
                    .flex_none()
                    .pl(px(SEARCH_INSET))
                    .pr(px(if in_subview {
                        SEARCH_INSET
                    } else {
                        SEARCH_INSET - 4.0
                    }))
                    .flex()
                    .items_center()
                    .gap(px(SEARCH_GAP))
                    .when(!in_subview, |row| {
                        row.child(
                            div()
                                .size(px(LEAD_BOX))
                                .flex()
                                .items_center()
                                .justify_center()
                                // Spectral leads the field with Flashrail's mark in place of the
                                // magnifier, its weight on the query's cap middle (D281).
                                .map(|this| match lead_mark {
                                    Some(ink) => this.child(
                                        div()
                                            .debug_selector(|| "lead-mark".to_string())
                                            .size(px(LEAD_GLYPH))
                                            .relative()
                                            .top(px(MENU_MARK_DROP))
                                            .child(mark_vector(ink, LEAD_GLYPH)),
                                    ),
                                    None => this.child(magnifier(colours.lead)),
                                }),
                        )
                    })
                    .when_some(subview_label, |row, label| {
                        let pill_bg = colours
                            .spectral
                            .map(|s| s.elevated)
                            .unwrap_or(colours.chip);
                        row.child(
                            div()
                                .id("subview-back")
                                .debug_selector(|| "subview-back".to_string())
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(7.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .cursor_pointer()
                                .bg(if back_hover { colours.hover } else { pill_bg })
                                .border_1()
                                .border_color(colours.hairline_strong)
                                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                    guard("hover subview back", || {
                                        view.subview_back_hover = *over;
                                        cx.notify();
                                    })
                                }))
                                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                    guard("click subview back", || {
                                        view.step_back(window, cx);
                                    })
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(colours.meta)
                                        .child("←"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if back_hover {
                                            colours.text
                                        } else if colours.light {
                                            colours.tile_text
                                        } else {
                                            colours.meta
                                        })
                                        .child(label),
                                ),
                        )
                    })
                    .child({
                        let static_header: Option<String> = match &self.mode {
                            LauncherMode::Widgets(_) => Some("Widgets overview".to_string()),
                            LauncherMode::Store(s) if s.enlarged.is_some() => {
                                Some("Screenshot preview".to_string())
                            }
                            LauncherMode::Store(s) if s.deciding.is_some() => {
                                Some("Capability review".to_string())
                            }
                            LauncherMode::Store(s) if s.opened.is_some() => {
                                Some("Extension details".to_string())
                            }
                            LauncherMode::KeySheet(_) => Some("Keyboard shortcuts".to_string()),
                            LauncherMode::Extension(ext) => ext.static_header_title(),
                            LauncherMode::ScriptOutput(s) => Some(s.title.clone()),
                            LauncherMode::Selection(s) if s.all_rows.len() == 1 => {
                                Some(format!("Act on {}", s.all_rows[0].title))
                            }
                            LauncherMode::Selection(s) if s.all_rows.is_empty() => {
                                Some("Act on selection".to_string())
                            }
                            _ => None,
                        };
                        if let Some(title) = static_header {
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(face.display.clone())
                                .font_features(crate::ui::theme::tracked(&face, TRACK_TIGHT))
                                .text_size(px(QUERY_SIZE - 2.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .child(title)
                                .into_any_element()
                        } else {
                            div()
                                .flex_1()
                                .min_w_0()
                                // Segoe UI Variable has a separate cut for text this size, and large
                                // text wants a touch of negative tracking.
                                .font_family(face.display.clone())
                                .font_features(crate::ui::theme::tracked(&face, TRACK_TIGHT))
                                .text_size(px(QUERY_SIZE))
                                .text_color(colours.text)
                                .child(style_probe("field", &self.styles))
                                .child(Input::new(&self.field))
                                .into_any_element()
                        }
                    })
                    .when(!in_subview && !favorites.is_empty(), |this| {
                        this.child(div().flex_none().flex().items_center().children(favorites))
                    })
                    .when(!in_subview, |this| this.children(asker))
                    .children(subview_header_right),
            )
            // The bar alone ends at the window's inner edge, drawn below; the list and the
            // footer come with the results.
            .when(!bar || row_folded, |this| {
                let tiles_share_the_glass = self.widgets.shown && !in_subview;
                this.child(div().h(px(1.)).w_full().flex_none().when(
                    !tiles_share_the_glass,
                    |line| line.bg(colours.hairline),
                ))
            })
            .when((!bar || row_folded) && !in_subview, |this| this.children(widget_row))
            .when(!bar && in_subview, |this| this.children(subview_body))
            .when(!bar && !in_subview, |this| {
                this.child(
                    div()
                        .id("results")
                        .role(Role::ListBox)
                        .aria_label("Results")
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .overflow_hidden()
                        .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                            guard("the list's wheel", || view.wheeled(event, cx))
                        }))
                        // The row the pointer moved over, worked out from the list's geometry as
                        // the row lit under it is, and not from a row's own hitbox.
                        .on_mouse_move(cx.listener(
                            |view, _: &gpui_kit::MouseMoveEvent, window, cx| {
                                guard("the pointer moving over the list", || {
                                    let row = view.row_at_mouse(window);
                                    if row.is_some() && view.pointer_row != row {
                                        view.pointer_row = row;
                                        cx.notify();
                                    }
                                })
                            },
                        ))
                        // Whether the pointer is over the list, kept through keys (GPUI's own hover
                        // turns off at any key); leaving it forgets the row the pointer last moved
                        // over.
                        .hover_listener_mode(gpui_kit::HoverListenerMode::InputModalityIndependent)
                        .on_hover(cx.listener(|view, over: &bool, _, cx| {
                            guard("the pointer over the list", || {
                                view.pointer_in_list = *over;
                                if !*over {
                                    view.pointer_row = None;
                                }
                                cx.notify();
                            })
                        }))
                        .when_some(pane, |this, (named, headline, hint)| {
                            this.child(
                                div()
                                    .debug_selector(|| named.to_string())
                                    .size_full()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(EMPTY_GAP))
                                    .min_h(px(EMPTY_MIN_HEIGHT))
                                    .py(px(EMPTY_PADDING_Y))
                                    .px(px(EMPTY_PADDING_X))
                                    .child(
                                        img(empty_mark)
                                            .debug_selector(|| "empty-mark".to_string())
                                            .size(px(EMPTY_MARK))
                                            .mb(px(EMPTY_MARK_ROOM))
                                            .opacity(empty_mark_opacity(colours.light)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(EMPTY_GLYPH_GAP))
                                            .children(warning.map(|glyph| {
                                                img(glyph).size(px(EMPTY_HEADLINE_SIZE)).flex_none()
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(EMPTY_HEADLINE_SIZE))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(colours.tile_text)
                                                    .child(headline),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(EMPTY_HINT_WIDTH))
                                            .text_center()
                                            .text_size(px(META_SIZE))
                                            .line_height(px(EMPTY_HINT_LINE))
                                            .text_color(colours.meta)
                                            // Each sentence starts a line, so none ends on the
                                            // first word of the next.
                                            .children(
                                                footer::sentences(&hint)
                                                    .into_iter()
                                                    .map(|sentence| div().child(sentence)),
                                            ),
                                    ),
                            )
                        })
                        .when(listed, |this| this.children(lines)),
                )
            })
            .when(!bar && in_subview, |this| {
                this.children(subview_chin.map(|row| foot::spacer(row)))
            })
            .when(!bar && !in_subview, |this| this.child(chin))
            .when(!bar, |this| {
                this.children(menu)
                    .children(action_panel)
                    .children(ext_popovers)
                    .children(selection_popover)
                    .children(folder_browse_popover)
            })
            // Over the rows and the popovers, under nothing but the tooltip.
            .children(card)
            .children(permission_card)
            // Over everything, and taking no press.
            .children(tooltip)
            .children(holding)
            .children(row_held);
        // What moved this frame asks for the next while the launcher is up, in front or not: a
        // change started in a window left on screen behind another runs to its end.
        self.tweens.end();
        if (self.tweens.moving || self.icons_fading) && self.up {
            window.request_animation_frame();
        }
        let ring = colours
            .spectral
            .map_or(colours.hairline, |spectral| spectral.border);
        div()
            .debug_selector(|| "window-glass".to_string())
            .w_full()
            .h(window.viewport_size().height)
            .relative()
            .overflow_hidden()
            .rounded(px(WINDOW_RADIUS))
            .bg(colours.fill)
            .child(root)
            .child(
                div()
                    .debug_selector(|| "window-ring".to_string())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(WINDOW_RADIUS))
                    .border_1()
                    .border_color(ring),
            )
    }

    /// A segment of the footer: its words, then a keycap for each key, pressed with the mouse.
    /// The footer control `id` lit while the pointer is over it (or `held`, a menu open from
    /// it): its fill and its words, each easing there over 120 ms.
    fn lit(&mut self, id: &'static str, held: bool, cx: &mut Context<Self>) -> (Hsla, Hsla) {
        let colours = self.colours;
        let now = cx.background_executor().now();
        let on = held || self.pointer_over(id);
        let fill = self.tweens.colour(
            &format!("fill:{id}"),
            colours.chip.opacity(if on { 1.0 } else { 0.0 }),
            now,
            self.reduce_motion,
        );
        let words = self.tweens.colour(
            &format!("words:{id}"),
            if on { colours.text } else { colours.footer },
            now,
            self.reduce_motion,
        );
        self.footer_fills.insert(id, fill);
        (fill, words)
    }

    /// Whether the pointer is over the footer control `id` and over the window: inside the
    /// bounds the control was painted at in the last frame, so a control not drawn then is not
    /// lit, and one drawn again elsewhere than the pointer is not lit by a pointer that was over
    /// it before.
    fn pointer_over(&self, id: &'static str) -> bool {
        self.pointer_here
            && self
                .footer_drawn
                .iter()
                .any(|(at, bounds)| *at == id && bounds.contains(&self.mouse))
    }

    /// `element`, the footer control `id`, drawn again as the pointer enters or leaves it, and
    /// painting where it is for [`Self::pointer_over`].
    fn pointed_at(
        &self,
        id: &'static str,
        element: gpui_kit::Stateful<gpui_kit::Div>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let (at, last) = (self.footer_at.clone(), self.footer_last.clone());
        // Kept through keys, as a stylesheet's `:hover` is.
        element
            .relative()
            .hover_listener_mode(gpui_kit::HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(move |_, _: &bool, _, cx| {
                guard("the pointer over the footer", || cx.notify())
            }))
            .child(
                gpui_kit::canvas(
                    move |bounds, window, _| {
                        // A control drawn for the first time, or again after a frame without
                        // it, is found by the frame after this one: asked for.
                        if !last.borrow().contains(&id) {
                            window.request_animation_frame();
                        }
                        at.borrow_mut().push((id, bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    fn segment(
        &mut self,
        id: &'static str,
        words: &'static str,
        caps: Vec<String>,
        pressed: fn(&mut LauncherView, &mut Context<LauncherView>),
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let colours = self.colours;
        // The Actions trigger stays lit while its panel is open, as the Flashrail button does while
        // its menu is: one way of showing "open" for both triggers in the footer.
        let actions = id == "footer-actions";
        let held = actions && self.panel.is_some();
        let (fill, ink) = self.lit(id, held, cx);
        let element = div()
            .id(id)
            .debug_selector(move || id.to_string())
            .flex_none()
            .h(px(CAPSULE_CONTROL_HEIGHT))
            .pl(px(CONTROL_INSET))
            .pr(px((CAPSULE_CONTROL_HEIGHT - CAP_HEIGHT) / 2.0))
            .flex()
            .items_center()
            .gap(px(CHIN_INSET))
            .rounded(px(CAPSULE_CONTROL_RADIUS))
            .bg(fill)
            .text_color(ink);
        self.pointed_at(id, element, cx)
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                guard("a press on the footer", || pressed(view, cx))
            }))
            .child(words)
            .children(
                caps.into_iter()
                    .map(|cap| keycap_on(cap, colours, CapSeat::Foot)),
            )
    }

    /// One of Spectral's key hints in the footer (D274): the key's quiet cap, then what it does
    /// now in `ink` at `weight`; lit like a footer control while the pointer is over it, and
    /// pressed with the mouse when it has a `pressed`.
    pub(crate) fn hint_element(
        &mut self,
        id: &'static str,
        keys: Vec<String>,
        words: SharedString,
        (ink, weight): (Hsla, FontWeight),
        pressed: Option<fn(&mut LauncherView, &mut Window, &mut Context<LauncherView>)>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let colours = self.colours;
        self.hints_drawn.push((id, words.to_string()));
        let held = id == "footer-actions" && self.panel.is_some();
        let (fill, lit) = self.lit(id, held, cx);
        let on = held || self.pointer_over(id);
        let element = div()
            .id(id)
            .debug_selector(move || id.to_string())
            .flex_none()
            .h(px(CAPSULE_CONTROL_HEIGHT))
            .pl(px(foot::CAPSULE_KEY_INSET))
            .pr(px(CONTROL_INSET))
            .flex()
            .items_center()
            .gap(px(CHIN_INSET))
            .rounded(px(CAPSULE_CONTROL_RADIUS))
            .bg(fill)
            .text_size(px(SPECTRAL_META_SIZE))
            .font_weight(weight)
            .text_color(if on { lit } else { ink })
            // Keys pressed one or the other (the arrows) are a cap each; a chord is one cap.
            .children(
                if keys.len() > 1 && keys.iter().all(|key| key.chars().count() == 1) {
                    keys.iter()
                        .flat_map(|key| chord_caps(std::slice::from_ref(key), colours, CapSeat::Foot))
                        .collect()
                } else {
                    chord_caps(&keys, colours, CapSeat::Foot)
                },
            )
            .child(div().whitespace_nowrap().child(words));
        let element = self.pointed_at(id, element, cx);
        match pressed {
            Some(pressed) => element.on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                guard("a press on the footer", || pressed(view, window, cx))
            })),
            None => element,
        }
    }

    /// A key a view's foot offers, as the theme's own foot draws one: in Spectral the quiet cap
    /// then its words ([`Self::hint_element`]); elsewhere the words then a raised cap a key, as
    /// the root's foot has them. Lit under the pointer, and pressed with the mouse.
    pub(crate) fn foot_hint(
        &mut self,
        id: &'static str,
        keys: Vec<String>,
        words: SharedString,
        (ink, weight): (Hsla, FontWeight),
        pressed: fn(&mut LauncherView, &mut Window, &mut Context<LauncherView>),
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        if self.colours.spectral.is_some() {
            return self.hint_element(id, keys, words, (ink, weight), Some(pressed), cx);
        }
        let colours = self.colours;
        self.hints_drawn.push((id, words.to_string()));
        let (fill, lit) = self.lit(id, false, cx);
        let on = self.pointer_over(id);
        let element = div()
            .id(id)
            .debug_selector(move || id.to_string())
            .flex_none()
            .h(px(CAPSULE_CONTROL_HEIGHT))
            .pl(px(CONTROL_INSET))
            .pr(px((CAPSULE_CONTROL_HEIGHT - CAP_HEIGHT) / 2.0))
            .flex()
            .items_center()
            .gap(px(CHIN_INSET))
            .rounded(px(CAPSULE_CONTROL_RADIUS))
            .bg(fill)
            .font_weight(weight)
            .text_color(if on { lit } else { ink })
            .child(div().whitespace_nowrap().child(words))
            .children(
                keys.into_iter()
                    .map(|key| keycap_on(key, colours, CapSeat::Foot)),
            );
        self.pointed_at(id, element, cx)
            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                guard("a press on the footer", || pressed(view, window, cx))
            }))
    }

    /// Spectral's foot (SECTION-CE 4.6): in the left capsule the menu button, then the status line
    /// or the update chip while one shows (no arrow-key hint, D287); in the right capsule `Enter`
    /// and what it does on the selected row (the foot's one loud line), then `Ctrl + K Actions`,
    /// split by a 1 px rule; no Escape hint (D279). The right capsule hugs what it holds, its
    /// right edge fixed to the window's, and is not drawn with nothing in it.
    fn spectral_chin(&mut self, s: Spectral, cx: &mut Context<Self>) -> gpui_kit::Div {
        let colours = self.colours;
        self.hints_drawn.clear();
        let open = self.menu.is_some();
        let (fill, _) = self.lit("flashrail-menu", open, cx);
        // A menu glyph, quiet in `--text-3`, lit to the primary ink under the pointer or while
        // its menu is open; Flashrail's mark lives in the search field alone (D281). Drawn as
        // three rounded 2 px quads, not a picture: one more picture in the window grew GPUI's
        // own tables once, late in the cycle gate (+672 B by summon 24), where quads cost
        // nothing new.
        let on = open || self.pointer_over("flashrail-menu");
        let ink = if on { colours.text } else { s.heading };
        let line = |long: bool| {
            div()
                .debug_selector(|| "menu-line".to_string())
                .h(px(2.))
                .w(px(if long { 12. } else { 8. }))
                .rounded_full()
                .bg(ink)
        };
        let glyph = div()
            .debug_selector(|| "menu-lines".to_string())
            .flex_none()
            .size(px(MENU_LINES_SIZE))
            .flex()
            .flex_col()
            .justify_center()
            .items_start()
            .pl(px(2.))
            .gap(px(2.))
            .child(line(true))
            .child(line(false))
            .child(line(true));
        let button = div()
            .id("flashrail-menu")
            .debug_selector(|| "flashrail-menu".to_string())
            .flex_none()
            .h(px(CAPSULE_CONTROL_HEIGHT))
            .px(px(CONTROL_INSET))
            .flex()
            .items_center()
            .rounded(px(CAPSULE_CONTROL_RADIUS))
            .bg(fill);
        let button = self
            .pointed_at("flashrail-menu", button, cx)
            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                guard("a press on the Flashrail menu", || view.toggle_menu(cx))
            }))
            .child(glyph);
        // The status line while it shows, else the update chip.
        let status = (!self.status.is_empty()).then(|| {
            div()
                .debug_selector(|| "footer-status".to_string())
                .flex_shrink(1.)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(META_SIZE))
                .text_color(s.heading)
                .child(self.status.clone())
                .into_any_element()
        });
        let pill = status.is_none().then(|| {
            self.update_pill_shown()
                .cloned()
                .map(|pill| self.update_pill(pill, cx))
        });
        // Beside the menu button only the status line or the update chip: the arrow keys need
        // no hint (D287).
        let left = status.or(pill.flatten());
        // With the footer menu open, Enter runs its highlighted entry and Actions hides;
        // with the action panel open, Enter runs its highlighted entry (keeping the row's
        // descriptive verb when the primary action is a generic "Open"); else what Enter
        // does on the selected row.
        let words = if let Some(at) = self.menu {
            MENU.get(at)
                .map(|entry| std::borrow::Cow::Borrowed(entry.label))
        } else {
            match self.panel_highlighted() {
                Some(at) => {
                    let entries = self
                        .panel
                        .as_ref()
                        .map_or(&self.actions[..], |open| open.entries(&self.actions));
                    let entry = &entries[at];
                    if entry.primary && entry.title == "Open" {
                        footer::enter_words(self.rows.get(self.selected), self.keys.emoji)
                            .or_else(|| Some(std::borrow::Cow::Owned(entry.title.clone())))
                    } else {
                        Some(std::borrow::Cow::Owned(entry.title.clone()))
                    }
                }
                None if self.card_focused().is_some() => Some(self.card_enter_words()),
                None => footer::enter_words(self.rows.get(self.selected), self.keys.emoji),
            }
            .filter(|_| self.search_failed.is_none() && self.not_drawn.is_none())
        };
        let enter = words.map(|words| {
            self.hint_element(
                "footer-open",
                vec![footer::legend("Enter")],
                SharedString::from(words.into_owned()),
                (colours.text, FontWeight::MEDIUM),
                Some(|view, window, cx| {
                    if let Some(at) = view.menu {
                        view.run_menu(at, cx);
                    } else if let Some(at) = view.panel_highlighted() {
                        view.run_entry(at, window, cx);
                    } else if let Some(at) = view.card_focused() {
                        if let Some(card) = view.row_cards().get(at) {
                            let id = card.id.clone();
                            view.open_card(&id, cx);
                        }
                    } else {
                        view.open_selected(cx);
                    }
                }),
                cx,
            )
        });
        let chord = footer::keycaps(&footer::actions_chord(&self.keys.navigation));
        let acts_on_something = !self.actions.is_empty() || self.card_focused().is_some();
        let actions = (self.menu.is_none() && acts_on_something && self.not_drawn.is_none())
            .then(|| {
                self.hint_element(
                    "footer-actions",
                    chord,
                    "Actions".into(),
                    (colours.footer, FontWeight::NORMAL),
                    Some(|view, _, cx| view.toggle_panel(cx)),
                    cx,
                )
            });
        let show_split = enter.is_some() && actions.is_some();
        let split = || {
            div()
                .debug_selector(|| "footer-split".to_string())
                .w(px(1.))
                .h(px(SPLIT_HEIGHT))
                .mr(px(SPLIT_AFTER))
                .flex_none()
                .bg(s.border)
        };
        foot::row()
            .text_size(px(SPECTRAL_META_SIZE))
            .text_color(colours.footer)
            .child(
                foot::side(&colours, "footer-side")
                    .child(button)
                    .children(left.map(|left| foot::words().child(left))),
            )
            .children((enter.is_some() || actions.is_some()).then(|| {
                foot::capsule(&colours, "footer-keys")
                    .flex_none()
                    .children(enter)
                    .children(show_split.then(split))
                    .children(actions)
            }))
    }

    /// The foot's capsules: the Flashrail menu's button and the status line on the left, the keys
    /// somebody reaches for on the right.
    fn chin(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let colours = self.colours;
        self.hints_drawn.clear();
        if let Some((front, card)) = &self.card {
            let focused = match card.focus {
                Button::Confirm => front.confirm.clone(),
                Button::Cancel => front.cancel.clone(),
            };
            return self.card_chin(focused.into(), cx);
        }
        if let Some(s) = colours.spectral {
            return self.spectral_chin(s, cx);
        }
        let open = self.menu.is_some();
        let (fill, _) = self.lit("flashrail-menu", open, cx);
        // The mark in the footer's words' ink, flat.
        let mark = self
            .icons
            .mark(MARK, MENU_MARK as u32, fill_of(colours.footer));
        let button = div()
            .id("flashrail-menu")
            .flex_none()
            .h(px(CAPSULE_CONTROL_HEIGHT))
            .px(px(CONTROL_INSET))
            .flex()
            .items_center()
            .rounded(px(CAPSULE_CONTROL_RADIUS))
            .bg(fill);
        let button = self
            .pointed_at("flashrail-menu", button, cx)
            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                guard("a press on the Flashrail menu", || view.toggle_menu(cx))
            }))
            .child(
                img(mark)
                    .size(px(MENU_MARK))
                    .relative()
                    .top(px(MENU_MARK_DROP)),
            );
        let status = (!self.status.is_empty()).then(|| {
            div()
                .flex_shrink(1.)
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(self.status.clone())
        });
        // The status line beats the pill; the pill comes back when the status clears.
        let pill = self
            .update_pill_shown()
            .cloned()
            .map(|pill| self.update_pill(pill, cx));
        // Open is offered only with something Enter can do: not after a failed search, with no
        // row, or on the notice that the files are being read. Its word is the selected row's
        // own where "Open" would not say what Enter does.
        let open_row = if let Some(at) = self.menu {
            MENU.get(at).map(|entry| {
                self.segment(
                    "footer-open",
                    entry.label,
                    vec!["\u{21b5}".to_string()],
                    |view, cx| {
                        if let Some(at) = view.menu {
                            view.run_menu(at, cx);
                        }
                    },
                    cx,
                )
            })
        } else if self.card_focused().is_some() {
            let words = match self.card_enter_words() {
                std::borrow::Cow::Borrowed(words) => words,
                std::borrow::Cow::Owned(_) => "Open",
            };
            Some(self.segment(
                "footer-open",
                words,
                vec!["\u{21b5}".to_string()],
                |view, cx| {
                    if let Some(at) = view.card_focused() {
                        if let Some(card) = view.row_cards().get(at) {
                            let id = card.id.clone();
                            view.open_card(&id, cx);
                        }
                    }
                },
                cx,
            ))
        } else {
            let verb = footer::open_word(self.rows.get(self.selected));
            verb.filter(|_| self.search_failed.is_none() && self.not_drawn.is_none())
                .map(|verb| {
                    self.segment(
                        "footer-open",
                        verb,
                        vec!["\u{21b5}".to_string()],
                        |view, cx| view.open_selected(cx),
                        cx,
                    )
                })
        };
        let actions_segment = (self.menu.is_none()
            && (!self.actions.is_empty() || self.card_focused().is_some())
            && self.not_drawn.is_none())
        .then(|| {
            let caps = footer::keycaps(&footer::actions_chord(&self.keys.navigation));
            self.segment(
                "footer-actions",
                "Actions",
                vec![caps.join(" ")],
                |view, cx| view.toggle_panel(cx),
                cx,
            )
        });
        let split = (open_row.is_some() && actions_segment.is_some()).then(|| {
            div()
                .debug_selector(|| "footer-split".to_string())
                .w(px(1.))
                .h(px(SPLIT_HEIGHT))
                .flex_none()
                .bg(colours.hairline_strong)
        });
        // The status line beats the pill; the keys' capsule never shrinks under its keys, and the
        // status line gives way first.
        let left = status
            .map(|status| foot::words().child(status).into_any_element())
            .or_else(|| pill.map(|pill| pill.into_any_element()));
        foot::row()
            .text_size(px(META_SIZE))
            .text_color(colours.meta)
            .child(
                foot::side(&colours, "footer-side")
                    .child(button)
                    .children(left),
            )
            .children((open_row.is_some() || actions_segment.is_some()).then(|| {
                foot::capsule(&colours, "footer-keys")
                    .flex_none()
                    .children(open_row)
                    .children(split)
                    .children(actions_segment)
            }))
    }

    /// The popover surface the action panel and the Flashrail menu share (`.sill-menu`): the lifted
    /// base under the light off its top, its edge and the shadow it casts. Its rim and its
    /// highlight go over what it holds, [`Self::popover_light`].
    fn popover(&self, id: &'static str, across: f32) -> gpui_kit::Stateful<gpui_kit::Div> {
        glaze::face(
            self.colours.glaze.menu,
            self.menu_radius(),
            div()
                .absolute()
                .bottom(px(MENU_ABOVE))
                .w(px(across))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(self.menu_radius()))
                .shadow(self.popover_shadow()),
        )
        .id(id)
        .debug_selector(move || id.to_string())
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            guard("a press on a popover's edge", || cx.stop_propagation())
        })
    }

    /// What a popover and a tooltip cast: their edge all the way round (`--menu-edge`) and the
    /// small soft shadow under them.
    fn popover_shadow(&self) -> Vec<BoxShadow> {
        popover_shadow(&self.colours)
    }

    /// A popover entry's line glyph `path`, `size` square in a `boxed` square: in `base` ink,
    /// with the `chosen` ink laid over it at `lit` (0 to 1), a picture per ink rather than one
    /// per frame of a change; a weight up on the dark themes, where a thin light line on a dark
    /// face breaks into dots.
    pub(crate) fn popover_glyph(
        &mut self,
        path: Option<&'static str>,
        size: f32,
        boxed: f32,
        (base, chosen): (Hsla, Hsla),
        lit: f32,
    ) -> gpui_kit::Div {
        let heavier = !self.colours.light;
        let mut glyph = |ink: Hsla| {
            let rgba = ink.to_rgb();
            path.map(|path| {
                self.icons.line(
                    path,
                    size as u32,
                    (
                        (rgba.r * 255.0) as u8,
                        (rgba.g * 255.0) as u8,
                        (rgba.b * 255.0) as u8,
                        rgba.a,
                    ),
                    heavier,
                )
            })
        };
        let under = (lit < 1.0).then(|| glyph(base)).flatten();
        let over = (lit > 0.0).then(|| glyph(chosen)).flatten();
        div()
            .size(px(boxed))
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .children(under.map(|image| img(image).size(px(size))))
            .children(over.map(|image| {
                img(image)
                    .absolute()
                    .size(px(size))
                    .top(px((boxed - size) / 2.0))
                    .left(px((boxed - size) / 2.0))
                    .opacity(lit)
            }))
    }

    /// A popover's rim and highlight, laid over its rows so a selected row's fill cannot cover
    /// them: `across` wide and about `tall` high.
    pub(crate) fn popover_light(&self, across: f32, tall: f32) -> [gpui_kit::Div; 2] {
        let glaze = self.colours.glaze;
        [
            glaze.menu_rim(self.menu_radius(), tall),
            glaze.menu_spec(self.menu_radius(), across),
        ]
    }

    /// A popover's corners: Spectral's are less round (SECTION-CE 2.2).
    pub(crate) fn menu_radius(&self) -> f32 {
        if self.colours.spectral.is_some() {
            SPECTRAL_MENU_RADIUS
        } else {
            MENU_RADIUS
        }
    }

    /// The width the panel `open` takes for every entry it lists, whatever its filter hides, so
    /// typing in it never resizes it.
    fn panel_fits(&self, open: &Panel, window: &Window) -> f32 {
        let mut style = window.text_style();
        style.font_family = self.face.family.clone();
        style.font_features = self.face.features.clone();
        style.font_weight = FontWeight::MEDIUM;
        let wide = |text: &str, size: f32| {
            let run = style.to_run(text.len());
            let line = window.text_system().layout_line(text, px(size), &[run], None);
            f32::from(line.width)
        };
        let spectral = self.colours.spectral.is_some();
        panel_width(open.entries(&self.actions).iter().map(|entry| {
            let caps = entry
                .shortcut
                .as_ref()
                .map(panel::keycaps)
                .unwrap_or_default();
            let between = caps.len().saturating_sub(1) as f32;
            let keys = if caps.is_empty() {
                0.0
            } else if spectral {
                let legends: f32 = caps.iter().map(|key| wide(key, KEY_SIZE)).sum();
                let pluses = between * (wide("+", KEY_SIZE) + 2.0 * KEY_PLUS_GAP);
                (legends + pluses + 2.0 * (KEY_INSET + 1.0)).max(KEY_HEIGHT)
            } else {
                let each = |key: &String| (wide(key, CAP_SIZE) + 2.0 * CAP_INSET).max(CAP_WIDTH);
                caps.iter().map(each).sum::<f32>() + between * MENU_CAP_GAP
            };
            (wide(&entry.title, MENU_TEXT), keys)
        }))
    }

    /// The action panel over the window, at its bottom right, its scrim closing it.
    fn panel_element(
        &mut self,
        window_height: f32,
        across: f32,
        open: Panel,
        shown: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let motion = flashrail_core::launcher::motion::frame(shown);
        let colours = self.colours;
        let live = self.panel.is_some();
        let listed = open.entries(&self.actions).to_vec();
        let shown = panel::shown(&listed, &open.filter);
        self.panel_lit.clear();
        let mut entries: Vec<AnyElement> = Vec::new();
        // What the panel acts on, named above its entries (D217 b), quieter than they are.
        let header = match &open.card {
            Some(card) => Some(card.title.clone()),
            None => panel::header(self.rows.get(self.selected)),
        };
        let has_header = header.is_some();
        if let Some(title) = header {
            entries.push(
                div()
                    .debug_selector(|| "action-panel-header".to_string())
                    .flex_none()
                    .h(px(MENU_ITEM))
                    .px(px(CONTROL_INSET))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(META_SIZE))
                    // The step-brighter secondary ink: the meta ink falls under 4.5:1 on the
                    // raised panel on dark.
                    .text_color(colours.text_2)
                    .child(title)
                    .into_any_element(),
            );
        }
        let mut separator_count = 0usize;
        for (at, index) in shown.iter().copied().enumerate() {
            let entry = listed[index].clone();
            let chosen = at == open.selected;
            // The entry that takes something away sits last, a line above it, in the danger ink.
            if entry.danger && at > 0 {
                separator_count += 1;
                entries.push(
                    div()
                        .flex_none()
                        .h(px(1.))
                        .mx(px(SEPARATOR_MARGIN_X))
                        .my(px(SEPARATOR_MARGIN_Y))
                        .bg(colours.hairline)
                        .into_any_element(),
                );
            }
            let words = if entry.danger {
                colours.danger_text
            } else {
                colours.text
            };
            // How chosen the entry is drawn, easing over 120 ms: its fill and its glyph, which
            // lifts to the words' ink as the Flashrail menu's chosen glyph does.
            let lit = self
                .tweens
                .number(
                    &format!("entry:{}", entry.id),
                    if chosen { 1.0 } else { 0.0 },
                    cx.background_executor().now(),
                    self.reduce_motion,
                )
                .clamp(0.0, 1.0);
            let outline = self.icons.tables.action_outline(entry.icon);
            let glyph = self.popover_glyph(
                outline,
                MENU_GLYPH_BOX,
                MENU_GLYPH_BOX,
                (
                    if entry.danger {
                        words
                    } else {
                        colours.tile_text
                    },
                    words,
                ),
                lit,
            );
            let caps = entry
                .shortcut
                .as_ref()
                .map(panel::keycaps)
                .unwrap_or_default();
            let lit_letters = panel::matched(&entry.title, &open.filter);
            self.panel_lit.push(lit_letters.clone());
            entries.push(
                div()
                    .id(("action", at))
                    .debug_selector(move || format!("action-panel-entry-{at}"))
                    .flex_none()
                    .h(px(MENU_ITEM))
                    .px(px(CONTROL_INSET))
                    .flex()
                    .items_center()
                    .gap(px(CHIN_INSET))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(glaze::mixed(
                        colours.selected.opacity(0.0),
                        colours.selected,
                        lit,
                    ))
                    // A panel on its way out is drawn, and takes no press: the scrim over the
                    // window still does, as v0.4.8's leaving popover was inert.
                    .when(live, |this| {
                        this.on_mouse_move(cx.listener(
                            move |view, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                guard("the pointer over the action panel", || {
                                    if let Some(open) = view.panel.as_mut() {
                                        if open.selected != at {
                                            open.selected = at;
                                            cx.notify();
                                        }
                                    }
                                })
                            },
                        ))
                        .on_click(cx.listener(
                            move |view, _: &ClickEvent, window, cx| {
                                guard("a press on the action panel", || {
                                    if view.panel.is_some() {
                                        view.run_entry(index, window, cx)
                                    }
                                })
                            },
                        ))
                    })
                    .child(glyph)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(MENU_TEXT))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(words)
                            // The letters the filter matched, lit as a row's are.
                            .child(StyledText::new(entry.title.clone()).with_highlights(
                                lit_letters.map(|range| {
                                    (
                                        range,
                                        HighlightStyle {
                                            color: Some(colours.matched),
                                            ..Default::default()
                                        },
                                    )
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap(px(MENU_CAP_GAP))
                            .children(chord_caps(&caps, colours, CapSeat::Raised)),
                    )
                    .into_any_element(),
            );
        }
        let empty = panel::empty(shown.len(), &open.filter).map(|(headline, hint)| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(EMPTY_GAP))
                .py(px(EMPTY_GAP * 2.0))
                .child(
                    div()
                        .text_size(px(EMPTY_HEADLINE_SIZE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colours.tile_text)
                        .child(headline),
                )
                .children(hint.map(|hint| {
                    div()
                        .text_size(px(META_SIZE))
                        .text_color(colours.meta)
                        .child(hint)
                }))
        });
        // A one-line field of its own, its prompt in the secondary ink as the search field's: a
        // search glyph on the entries' glyph column and the words on their labels' column.
        let has_filter = panel::has_filter(listed.len(), &open.filter);
        let search_glyph = has_filter.then(|| {
            let outline = self.icons.tables.action_outline("MagnifyingGlass");
            self.popover_glyph(
                outline,
                MENU_GLYPH_BOX,
                MENU_GLYPH_BOX,
                (colours.tile_text, colours.text),
                0.0,
            )
        });
        let filter = search_glyph.map(|glyph| {
            div()
                .flex_none()
                .px(px(MENU_PADDING + CONTROL_INSET))
                .py(px(MENU_PADDING))
                .border_t_1()
                .border_color(colours.hairline)
                .flex()
                .items_center()
                .gap(px(CHIN_INSET))
                .child(glyph)
                .child(
                    div()
                        .debug_selector(|| "action-panel-filter".to_string())
                        .flex_1()
                        .min_w_0()
                        .h(px(FILTER_HEIGHT))
                        .flex()
                        .items_center()
                        .text_size(px(META_SIZE))
                        .text_color(colours.text)
                        .child(Input::new(&self.panel_field)),
                )
        });
        // Snap max height to whole MENU_ITEM increments + filter bar + padding so entries
        // never clip mid-row, accounting for header + danger separator when computing overflow (R2).
        let filter_h = if has_filter {
            FILTER_HEIGHT + MENU_PADDING * 2.0 + 1.0
        } else {
            0.0
        };
        let list_pad_bottom = 12.0_f32;
        let max_budget = (window_height * PANEL_MAX_SHARE)
            .max(MENU_ITEM + filter_h + MENU_PADDING + list_pad_bottom);
        let visible_slots = ((max_budget - filter_h - MENU_PADDING - list_pad_bottom) / MENU_ITEM)
            .floor()
            .max(1.0);
        let tallest = visible_slots * MENU_ITEM + filter_h + MENU_PADDING + list_pad_bottom;
        let total_rows = shown.len() + usize::from(has_header);
        let sep_h = separator_count as f32 * (1.0 + SEPARATOR_MARGIN_Y * 2.0);
        let content_h = total_rows as f32 * MENU_ITEM + sep_h + MENU_PADDING + list_pad_bottom;
        let overflows = content_h > (tallest - filter_h);
        let fade_base = colours
            .spectral
            .map(|s| s.elevated)
            .unwrap_or(colours.fill)
            .opacity(1.0);
        div()
            .id("action-panel-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("a press beside the action panel", || {
                        view.panel = None;
                        cx.notify();
                    })
                }),
            )
            .child(Scaled::new(
                // Its right edge aligned to CHIN_INSET, symmetric with the left menu popover.
                self.popover("action-panel", across)
                    .right(px(CHIN_INSET))
                    .bottom(px(MENU_ABOVE - motion.lowered))
                    .opacity(motion.opacity)
                    .max_h(px(tallest))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("action-panel-entries")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p(px(MENU_PADDING))
                                    .pb(px(list_pad_bottom))
                                    .flex()
                                    .flex_col()
                                    .children(entries)
                                    .children(empty),
                            )
                            .when(overflows, |this| {
                                this.child(
                                    div()
                                        .debug_selector(|| "action-panel-fade".to_string())
                                        .absolute()
                                        .bottom(px(2.0))
                                        .left_0()
                                        .right_0()
                                        .h(px(18.0))
                                        .bg(gpui_kit::linear_gradient(
                                            180.,
                                            gpui_kit::linear_color_stop(fade_base.opacity(0.0), 0.),
                                            gpui_kit::linear_color_stop(
                                                fade_base.opacity(0.98),
                                                1.,
                                            ),
                                        )),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(2.0))
                                        .bg(fade_base),
                                )
                            }),
                    )
                    .children(filter)
                    .children(self.popover_light(across, tallest)),
                gpui_kit::Anchor::BottomRight,
                motion.scale,
            ))
            .into_any_element()
    }

    /// The Flashrail menu over the window, its scrim closing it on a press outside.
    fn menu_element(
        &mut self,
        selected: usize,
        shown: f32,
        across: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colours = self.colours;
        let motion = flashrail_core::launcher::motion::frame(shown);
        let live = self.menu.is_some();
        let mut entries: Vec<AnyElement> = Vec::new();
        for (at, entry) in MENU.iter().enumerate() {
            if entry.after_a_line {
                entries.push(
                    div()
                        .h(px(1.))
                        .mx(px(SEPARATOR_MARGIN_X))
                        .my(px(SEPARATOR_MARGIN_Y))
                        .bg(colours.hairline)
                        .into_any_element(),
                );
            }
            let chosen = at == selected;
            // How chosen the entry is drawn, easing over 120 ms as the arrows or the pointer
            // move: its fill, its words and its glyph go together.
            let lit = self
                .tweens
                .number(
                    &format!("menu:{at}"),
                    if chosen { 1.0 } else { 0.0 },
                    cx.background_executor().now(),
                    self.reduce_motion,
                )
                .clamp(0.0, 1.0);
            let chosen_ink = if entry.danger {
                colours.danger
            } else {
                colours.text
            };
            // Its words in the words' full ink, as the action panel's entries are.
            let ink = glaze::mixed(colours.text, chosen_ink, lit);
            let fill = glaze::mixed(colours.selected.opacity(0.0), colours.selected, lit);
            self.menu_fills.push(fill);
            let glyph = self.popover_glyph(
                self.menu_drawings.get(at).copied(),
                MENU_GLYPH,
                MENU_GLYPH_BOX,
                (colours.tile_text, chosen_ink),
                lit,
            );
            entries.push(
                div()
                    .id(at)
                    .debug_selector(move || format!("flashrail-menu-entry-{at}"))
                    .h(px(MENU_ITEM))
                    .px(px(CONTROL_INSET))
                    .flex()
                    .items_center()
                    .gap(px(CHIN_INSET))
                    .rounded(px(CONTROL_RADIUS))
                    .text_size(px(MENU_TEXT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink)
                    .bg(fill)
                    // A menu on its way out is drawn, and takes no press.
                    .when(live, |this| {
                        this.on_mouse_move(cx.listener(
                            move |view, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                guard("the pointer over the Flashrail menu", || {
                                    if view.menu.is_some() && view.menu != Some(at) {
                                        view.menu = Some(at);
                                        cx.notify();
                                    }
                                })
                            },
                        ))
                        .on_click(cx.listener(
                            move |view, _: &ClickEvent, _, cx| {
                                guard("a press on the Flashrail menu", || {
                                    if view.menu.is_some() {
                                        view.run_menu(at, cx)
                                    }
                                })
                            },
                        ))
                    })
                    .child(glyph)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(entry.label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap(px(MENU_CAP_GAP))
                            .children(chord_caps(
                                &entry
                                    .keys
                                    .iter()
                                    .map(|key| footer::legend(key))
                                    .collect::<Vec<_>>(),
                                colours,
                                CapSeat::Raised,
                            )),
                    )
                    .into_any_element(),
            );
        }
        div()
            .id("flashrail-menu-scrim")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("a press beside the Flashrail menu", || {
                        view.menu = None;
                        cx.notify();
                    })
                }),
            )
            .child(Scaled::new(
                glaze::face(
                    colours.glaze.menu,
                    self.menu_radius(),
                    div()
                        .absolute()
                        .left(px(CHIN_INSET))
                        .bottom(px(MENU_ABOVE - motion.lowered))
                        .opacity(motion.opacity)
                        .w(px(across))
                        .p(px(MENU_PADDING))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(px(self.menu_radius()))
                        .shadow(self.popover_shadow()),
                )
                .id("flashrail-menu-surface")
                .debug_selector(|| "flashrail-menu-surface".to_string())
                // A press on the menu's own padding is not a press beside it.
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    guard("a press on the Flashrail menu's edge", || {
                        cx.stop_propagation()
                    })
                })
                .children(entries)
                .children(self.popover_light(across, menu_height())),
                gpui_kit::Anchor::BottomLeft,
                motion.scale,
            ))
            .into_any_element()
    }
}

/// The magnifier's stroke, in the units of its 24-unit box.
pub const GLYPH_STROKE: f32 = 1.25;

/// The search row's magnifier: a ring and a round-capped handle on a 24-unit
/// box, scaled to the lead glyph's size.
/// `d`, an SVG path of absolute `M`, `L`, `Q`, `C` and `Z` commands on a 256-unit box (as
/// `res/brand/mark.path` writes Flashrail's mark), filled into `bounds`.
fn mark_path(
    d: &str,
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
) -> Option<gpui_kit::Path<gpui_kit::Pixels>> {
    let unit = bounds.size.width / 256.0;
    let at =
        |x: f32, y: f32| gpui_kit::point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
    let mut path = gpui_kit::PathBuilder::fill();
    let mut numbers: Vec<f32> = Vec::new();
    let mut command = ' ';
    let flush = |command: char, numbers: &mut Vec<f32>, path: &mut gpui_kit::PathBuilder| {
        let n = std::mem::take(numbers);
        match (command, n.as_slice()) {
            ('M', [x, y, ..]) => path.move_to(at(*x, *y)),
            ('L', [x, y, ..]) => path.line_to(at(*x, *y)),
            ('Q', [cx, cy, x, y, ..]) => path.curve_to(at(*x, *y), at(*cx, *cy)),
            ('C', [ax, ay, bx, by, x, y, ..]) => {
                path.cubic_bezier_to(at(*x, *y), at(*ax, *ay), at(*bx, *by))
            }
            _ => {}
        }
    };
    let mut token = String::new();
    for ch in d.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() || ch == '.' || (ch == '-' && token.is_empty()) {
            token.push(ch);
            continue;
        }
        if !token.is_empty() {
            numbers.push(token.parse().ok()?);
            token.clear();
        }
        if ch == '-' {
            token.push(ch);
        } else if ch.is_ascii_alphabetic() {
            flush(command, &mut numbers, &mut path);
            command = ch;
            if ch == 'Z' {
                path.close();
            }
        }
    }
    flush(command, &mut numbers, &mut path);
    path.build().ok()
}

/// Flashrail's mark drawn as a vector path in `colour`, `size` square: no picture in the
/// window's atlas.
pub(crate) fn mark_vector(colour: Hsla, size: f32) -> gpui_kit::Canvas<()> {
    gpui_kit::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if let Some(path) = mark_path(MARK, bounds) {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(size))
}

fn magnifier(colour: Hsla) -> impl IntoElement {
    gpui_kit::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 24.0;
            let at = |x: f32, y: f32| {
                gpui_kit::point(bounds.origin.x + unit * x, bounds.origin.y + unit * y)
            };
            let mut stroke = gpui_kit::PathBuilder::stroke(unit * GLYPH_STROKE);
            let radius = gpui_kit::point(unit * 6.75, unit * 6.75);
            stroke.move_to(at(10.5 - 6.75, 10.5));
            stroke.arc_to(radius, px(0.), false, true, at(10.5 + 6.75, 10.5));
            stroke.arc_to(radius, px(0.), false, true, at(10.5 - 6.75, 10.5));
            stroke.move_to(at(15.4, 15.4));
            stroke.line_to(at(20.5, 20.5));
            if let Ok(path) = stroke.build() {
                window.paint_path(path, colour);
            }
            // The handle's round caps: a disc the stroke's width across at each end.
            let cap = unit * (GLYPH_STROKE / 2.0);
            let caps = gpui_kit::point(cap, cap);
            let mut ends = gpui_kit::PathBuilder::fill();
            for (x, y) in [(15.4, 15.4), (20.5, 20.5)] {
                let centre = at(x, y);
                let left = gpui_kit::point(centre.x - cap, centre.y);
                let right = gpui_kit::point(centre.x + cap, centre.y);
                ends.move_to(left);
                ends.arc_to(caps, px(0.), false, true, right);
                ends.arc_to(caps, px(0.), false, true, left);
                ends.close();
            }
            if let Ok(path) = ends.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(LEAD_GLYPH))
}

#[cfg(test)]
mod tests {
    use super::{foot_fade, WINDOW_RADIUS};
    use gpui_kit::{hsla, px, AbsoluteLength, Styled};

    #[test]
    fn the_foot_fade_is_rounded_as_the_window_at_its_two_lower_corners() {
        let mut fade = foot_fade(hsla(0., 0., 0.06, 1.));
        let corners = &fade.style().corner_radii;
        let round = Some(AbsoluteLength::Pixels(px(WINDOW_RADIUS)));
        assert_eq!((corners.bottom_left, corners.bottom_right), (round, round));
        assert_eq!((corners.top_left, corners.top_right), (None, None));
    }
}
