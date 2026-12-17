//! Flashrail's own settings.
//!
//! Named `preferences` rather than `settings` because `settings_catalog`
//! already means Windows settings pages, and two things called settings in one
//! codebase is a reliable source of confusion.
//!
//! Every struct here carries `#[serde(default)]` on **both** the struct and its
//! fields. A nested struct without it fails to deserialise the moment a new
//! field is added, which silently resets a user's whole configuration to
//! defaults on upgrade. The catch-all on the outer type does not save the
//! inner ones.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// System integration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct General {
    /// Start Flashrail when the user signs in.
    pub open_at_login: bool,
    /// Keep an icon in the notification area.
    pub show_in_tray: bool,
    /// Write the per-keystroke and per-summon lines to the log as well.
    ///
    /// For somebody chasing a fault, and off the rest of the time: those lines
    /// run on every search and every extension load, and a log full of them
    /// rotates past the hour that was actually wanted. **It only ever adds**;
    /// see `log.rs` on why there is no setting in the other direction.
    #[serde(default)]
    pub detailed_log: bool,
    /**
    Whether notes exist at all.

    **A prototype, and this is what makes it one.** `P3-11` asked for notes
    behind a flag, and the flag earns its place twice over. It is honest about
    an unfinished feature: one note at a time, in one window, with no folders,
    no tags and no formatting, which is not what somebody who reads "Notes" in
    a launcher expects. And it is rule 23: with this off, `notes::matched`
    answers on a `bool` and the file is never opened, never read and never
    held, so a machine that has not switched it on pays nothing for it on any
    keystroke.

    Off by default for the first of those reasons. Everything else in Flashrail that
    is on by default is finished.
    */
    #[serde(default)]
    pub notes: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            // Off by default: an application that adds itself to startup
            // without being asked is a bad neighbour.
            open_at_login: false,
            // On by default, because it is the only visible sign that a
            // launcher with no taskbar entry is running at all.
            show_in_tray: true,
            // Off, because it is the setting somebody turns on for an
            // afternoon and forgets, and what it costs is the log.
            detailed_log: false,
            // Off, because it is a prototype and because off costs nothing.
            notes: false,
        }
    }
}

/// The open binding that is a lone tap of the Windows key, as `hotkey.open` spells it.
pub const WINDOWS_KEY_TAP: &str = "Win";

/// Whether an open binding is the Windows-key tap (any case, any spacing around it).
pub fn is_windows_key_tap(binding: &str) -> bool {
    binding.trim().eq_ignore_ascii_case(WINDOWS_KEY_TAP)
}

/// How the launcher is summoned.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Hotkey {
    /// Every way the launcher opens (D293): [`WINDOWS_KEY_TAP`] for a lone tap of the Windows
    /// key, or an accelerator like "Alt+Space". A new install has both (D294); either can be
    /// removed, and turning off the last one leaves the other on (`commands::settings`).
    pub open: Vec<String>,
    /// Opens the launcher straight into the window switcher.
    ///
    /// Its own key rather than a mode you type into: the value of a switcher
    /// is that one press puts the window you were last in under the cursor,
    /// and a prefix you have to type first spends that. Empty turns it off.
    #[serde(default = "default_switcher")]
    pub switcher: String,
    /// Picks an area of the screen without opening the launcher first.
    ///
    /// Its own key for the same reason the switcher has one: the whole value
    /// of a screenshot key is that it is one press. Empty turns it off, and it
    /// is empty by default because there is no obvious free combination and a
    /// default that collides is worse than none.
    #[serde(default)]
    pub capture: String,
    /// Copies every screen at once, likewise.
    #[serde(default)]
    pub capture_screen: String,
    /// Dismiss when the window loses focus.
    pub dismiss_on_blur: bool,
    /// Stay up, and keep the keyboard, when a program takes the focus by itself.
    pub stay_open: bool,
    /// Select the existing query on summon so typing replaces it.
    pub select_query_on_summon: bool,
    /// Return to the root list every time the launcher is summoned.
    pub reset_on_summon: bool,
}

/// W for window, and free where it was checked.
///
/// The obvious choices are not available. Alt+Tab and Ctrl+Alt+Tab belong to
/// Windows and cannot be registered at all, and Ctrl+Alt+Space was refused on
/// the first machine this was tried on: something already owned it, and
/// Windows does not say what.
///
/// So this is a default rather than a guarantee, which is the reason a refused
/// key is now reported in settings instead of failing into the log.
fn default_switcher() -> String {
    "Ctrl+Alt+W".to_string()
}

/// The chord every install opens Flashrail with beside the Windows key (D294): Raycast's on
/// Windows, and the one way in while an elevated window has the keyboard, which a low-level hook
/// is not told about and a registration still is.
pub const ALT_SPACE: &str = "Alt+Space";

impl Hotkey {
    /// Whether a lone tap of the Windows key opens Flashrail.
    pub fn windows_key(&self) -> bool {
        self.open.iter().any(|binding| is_windows_key_tap(binding))
    }

    /// The open bindings that are chords, as written, the empty ones left out.
    pub fn open_chords(&self) -> impl Iterator<Item = &str> {
        self.open
            .iter()
            .map(|binding| binding.trim())
            .filter(|binding| !binding.is_empty() && !is_windows_key_tap(binding))
    }

    /// Whether `chord` is one of the open bindings, matched by what it presses rather than by
    /// its spelling.
    pub fn opens_with(&self, chord: &str) -> bool {
        let Some(wanted) = crate::hotkeys::parse(chord) else {
            return false;
        };
        self.open_chords()
            .any(|one| crate::hotkeys::parse(one) == Some(wanted))
    }
}

impl Default for Hotkey {
    fn default() -> Self {
        Self {
            open: vec![WINDOWS_KEY_TAP.to_string(), ALT_SPACE.to_string()],
            switcher: default_switcher(),
            // Empty: there is no obviously free combination for these, and a
            // default that collides is worse than asking somebody to choose.
            capture: String::new(),
            capture_screen: String::new(),
            dismiss_on_blur: true,
            stay_open: true,
            select_query_on_summon: true,
            reset_on_summon: false,
        }
    }
}

/// Which palette the interface is drawn in.
///
/// A theme changes the canvas and the accent, and nothing else. The neutral
/// ramp that owns text, hairlines and fills is white-alpha in every theme, so
/// contrast, legibility and the whole layering system are identical whichever
/// one is picked. That is what stops a theme becoming a second design system.
///
/// Rust only holds the choice. The palettes themselves are `[data-theme]`
/// blocks in `theme.css`, because a colour is presentation and a preference is
/// state, exactly as `InterfaceFont` already splits.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    /// Spectral Monochrome, the default: near-black opaque surfaces in four neutral steps,
    /// every ink opaque, no accent. Colour appears only as light: a lit edge on the selected
    /// row splitting into a faint spectrum, native icons, and the semantic reds. Drawn on a
    /// solid window, so the backdrop material is never applied under it.
    #[default]
    Spectral,
    /// Neutral near-black with a desaturated blue-grey accent, and the palette Flashrail
    /// shares with StreamNook.
    ///
    /// The alias is a rename, not a spare spelling. This was called
    /// `winters-glass` and is written `frost` now, and every preferences file
    /// that already exists still says the old word. `load` replaces a file it
    /// cannot parse with defaults, so without the alias renaming this would
    /// not reset somebody's theme, it would reset **every preference they
    /// have**. It is read for as long as files written before the rename can
    /// still be around, which is longer than it feels like.
    #[serde(alias = "winters-glass")]
    Frost,
    /// The same glass on a pale ground. The only theme that is not dark, and
    /// the only one whose neutral ramp is black-alpha rather than white.
    FrostLight,
    /// The same restraint with a faint iridescent wash across the window.
    /// The only theme that paints anything beyond a flat tint.
    Oilslick,
    /// No hue anywhere, accent included. The most restrained of the set.
    Graphite,
    /// Warm black and an amber accent.
    Ember,
    /// Cool green, slightly warmer canvas than the default.
    Moss,
    /// Neutral canvas with a warm fringe down one edge and a cool one down
    /// the other, the way a lens that cannot focus every wavelength at one
    /// point renders a high-contrast edge. The second theme with a chroma
    /// wash, and the only one whose colour lives at the edges rather than
    /// the middle.
    Aberration,
}

impl Theme {
    /// The colour Windows tints the acrylic sheet with, behind the page.
    ///
    /// The one piece of a theme's palette that cannot live in `theme.css`.
    /// The sheet is drawn by DWM outside the window, so the page cannot reach
    /// it and Rust has to hand the colour over at the moment the backdrop is
    /// applied.
    ///
    /// > [!IMPORTANT] This has to agree with `--core-background`
    /// > The tint is what the desktop is blurred *through* and the token is
    /// > what the page paints on top; a mismatch is not a wrong colour, it is
    /// > a visible seam between the sheet and the page at the window's edge.
    /// > Two values that must match and cannot be derived from one another is
    /// > a real cost, and it is the price of the sheet being the compositor's
    /// > rather than the page's.
    ///
    /// One arm rather than six because five of the themes are the same near
    /// black: they differ in accent and in chroma washes the page paints, and
    /// neither of those is the canvas.
    pub fn tint(self) -> (u8, u8, u8) {
        match self {
            // Spectral's surface, `--surface: #111113`: neutral, no cast.
            Theme::Spectral => (17, 17, 19),
            // Matches `--core-background: #c9cacd`.
            Theme::FrostLight => (201, 202, 205),
            // Two levels under `--core-background` (#0c0c0d), as v0.4.8's Rust tinted it: the
            // backdrop under the window, kept as the shipped app draws it.
            _ => (10, 10, 11),
        }
    }

    /// The tint's opacity, given what the person asked for.
    ///
    /// The preference is a straight 0 to 255 and it means "how solid", but the
    /// same number does not buy the same glass at both polarities, and this is
    /// the whole reason a first attempt at a light theme reads as flat white.
    ///
    /// The sheet is a colour laid over a blur of the desktop. A DARK tint at
    /// 232 of 255 still shows what is behind it, because the nine per cent
    /// getting through is lighter than the tint and every bright thing on the
    /// desktop reads as a smudge of light. A PALE tint at the same 232 shows
    /// nothing: almost everything behind it is darker than the tint, so the
    /// nine per cent that arrives has nowhere to go and the window is just
    /// white.
    ///
    /// So the light theme spends less of the range. The slider keeps its whole
    /// travel and keeps meaning "more solid"; it simply lands somewhere the
    /// material is still visible. Scaled rather than capped so that moving it
    /// always does something.
    pub fn tint_alpha(self, asked: u8) -> u8 {
        match self {
            Theme::FrostLight => (u16::from(asked) * 7 / 10) as u8,
            // Spectral's smoked glass is the page's own tint, laid at `--glass-opacity` over the
            // compositor's sheet (`Material::glass`), so the sheet carries none.
            Theme::Spectral => SPECTRAL_TINT_ALPHA,
            _ => asked,
        }
    }

    /// The compositor material this theme's window is given when `asked` is the preference.
    ///
    /// Spectral's is Windows' acrylic whatever was asked, short of none: the plain composition
    /// blur draws near black behind the launcher's DirectComposition window (luma 3.6 over
    /// black, white and red alike, read from the display, build 26300), so it is no glass.
    /// The acrylic (`DWMSBT_TRANSIENTWINDOW`) ignores the tint it is handed and lays a
    /// luminosity layer of its own that lifts and greys what is behind it (black reads luma 54
    /// through it, a near-black navy +40, white 146), and shows a flat fallback grey (65) while
    /// Windows draws the window inactive: that is the washed-out glass. Spectral's smoked glass
    /// is the page's own tint laid over it dense enough to take that lift back out. The other
    /// themes keep what was asked.
    pub fn material(self, asked: Backdrop) -> Backdrop {
        match (self, asked) {
            (_, Backdrop::None) => Backdrop::None,
            (Theme::Spectral, _) => Backdrop::Acrylic,
            (_, asked) => asked,
        }
    }

    /// The ring DWM draws along the window's rounded corner in this theme, as a COLORREF
    /// (`0x00BBGGRR`): Spectral's `--border`. The other themes draw their own edge and ask DWM
    /// for none.
    pub fn ring(self) -> Option<u32> {
        matches!(self, Theme::Spectral).then_some(0x0031_2d2d)
    }

    /// Whether this theme's window is marked dark for the compositor whatever Windows' app
    /// mode is (`summon::dark_sheet`): Spectral's smoked glass is measured over acrylic's dark
    /// sheet alone. The other themes follow the app mode.
    pub fn dark_sheet(self) -> bool {
        matches!(self, Theme::Spectral)
    }
}

/// The opacity of Spectral's tint on the compositor's sheet, out of 255: none, since the page
/// lays the smoked glass itself ([`Theme::material`]); Windows 11's acrylic ignores it anyway.
pub const SPECTRAL_TINT_ALPHA: u8 = 0;

/// How much of the launcher's light and texture is drawn (`appearance.effects`).
///
/// `Reduced` drops the grain, the spectral fringe, the sparkle's colour split and the focus
/// ring's coloured sides, and draws the lit edges as solid lines at their mean strength. The
/// launcher is complete either way: only texture and light change.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Effects {
    #[default]
    Full,
    Reduced,
}

/// Which face the interface is set in.
///
/// The window is transparent so the desktop can show through it, and that
/// costs subpixel text rendering for every glyph: Chromium falls back to flat
/// greyscale coverage, because blending against pixels it cannot see has no
/// correct answer. So the question is not which face is best hinted, it is
/// which one holds up once the display's subpixels are no longer available.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum InterfaceFont {
    /// Satoshi, bundled. The default.
    ///
    /// Even stems and enough weight at 13px that it does not go anaemic
    /// under greyscale coverage, which is the condition it is actually
    /// rendered in here.
    #[default]
    Satoshi,
    /// Inter, bundled. Drawn for displays where hinting no longer decides
    /// anything, which is not this one.
    Inter,
    /// Segoe UI Variable, which Windows ships and hints for its own
    /// rendering at 96 DPI. The one with real optical sizes.
    System,
}

/// Which desktop backdrop the window uses.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Backdrop {
    /// Windows acrylic. Adds a luminosity layer of its own, so it always
    /// lightens somewhat however dark the tint.
    #[default]
    Acrylic,
    /// The older composition blur. No luminosity layer, so the tint given is
    /// the tint that shows.
    Blur,
    /// No OS material at all; the page paints its own surface. Deepest.
    None,
}

/// Which screen the launcher appears on.
///
/// A choice rather than a rule, because the right answer depends on how
/// somebody works. The window used to be centred once at startup and never
/// moved again, so it always came up on the primary monitor however far away
/// that was, and a display change could leave it off every screen entirely.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum SummonOn {
    /// The screen the mouse is on. The default, and what most launchers do:
    /// the pointer is the cheapest available guess at where somebody is
    /// looking, and it is right whenever they reached for the keyboard from
    /// whatever they were just clicking.
    #[default]
    Cursor,
    /// The screen holding the window that had focus.
    ///
    /// Better than the cursor for anybody who leaves the mouse parked on one
    /// screen and works on another, which is the ordinary arrangement with a
    /// portrait second monitor.
    ActiveWindow,
    /// Always the primary screen, which is what it did before.
    Primary,
}

/// How the launcher's window opens, as Raycast's Settings > General > Appearance > Window Mode.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum WindowMode {
    /// The search bar and the list under it, whatever the field holds. The default.
    #[default]
    Expanded,
    /// The search bar alone while the field is empty; the list opens downward under it as the
    /// person types, and closes again when the field empties or the launcher is put away.
    Compact,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Appearance {
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub backdrop: Backdrop,
    /// Which palette everything is drawn in.
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub theme: Theme,
    /// How strongly a theme's chroma wash is painted, 0 to 2.
    ///
    /// Only Oilslick and Aberration have one. A multiplier rather than a set of alphas so the
    /// relationship between the three washes is fixed and only their weight
    /// moves: tuning them independently is how an iridescent sheen turns into
    /// three coloured blobs.
    pub chroma_strength: f32,
    /// Which face everything is set in.
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub font: InterfaceFont,
    /// 0 is fully solid, 1 is pure tint over the desktop blur.
    pub glass_strength: f32,
    /// How dark the backdrop tint sits, 0 to 255.
    pub tint_alpha: u8,
    /// Rows shown before the list scrolls; sets the window height.
    pub visible_rows: u32,
    /// Launcher width in pixels.
    pub window_width: u32,
    /// Which screen it comes up on.
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub summon_on: SummonOn,
    /// Expanded or compact.
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub window_mode: WindowMode,
    /// In compact mode, the favorites as icons in the bar while the field is empty (Raycast's
    /// "Show Favorites in Compact Mode"). Off by default.
    pub compact_favorites: bool,
    /// The launcher's grain, fringe and coloured light, or none of them.
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub effects: Effects,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            backdrop: Backdrop::Acrylic,
            theme: Theme::Spectral,
            chroma_strength: 1.0,
            font: InterfaceFont::Satoshi,
            glass_strength: 1.0,
            tint_alpha: 232,
            visible_rows: 9,
            window_width: 750,
            summon_on: SummonOn::Cursor,
            window_mode: WindowMode::Expanded,
            compact_favorites: false,
            effects: Effects::Full,
        }
    }
}

/// Snippets.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Snippets {
    /// Watch typing and expand a keyword wherever it is typed.
    ///
    /// Off by default. A launcher that installs a keyboard hook and starts
    /// rewriting what you type without being asked is not a launcher anyone
    /// asked for; snippets stay reachable from the launcher either way.
    pub expand_keywords: bool,
}

/// Double-tapping a modifier to reach the launcher.
///
/// The gesture every launcher on every platform eventually grows, because it
/// needs no chord and no key that anything else wants: the modifier keeps
/// doing its own job, and doing it twice quickly is a thing nothing else
/// listens for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Taps {
    /// Which modifier, or none for the gesture being off.
    ///
    /// Off by default, and for the same reason snippet expansion is: a
    /// launcher that installs a keyboard hook without being asked is not one
    /// anybody asked for.
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub modifier: Option<crate::taps::Modifier>,
    /// How long the second tap has to arrive.
    pub window_ms: u64,
}

impl Default for Taps {
    fn default() -> Self {
        Self {
            modifier: None,
            window_ms: crate::taps::WINDOW_MS,
        }
    }
}

/// Who answers when you ask something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Ai {
    /// The id of the provider that answers. Empty means none is set up, and
    /// asking says so rather than failing at the request.
    pub provider: String,
    /// The ones configured. Each key is sealed before this file is written.
    pub providers: Vec<crate::ai::provider::Provider>,
    /**
    The address of a SearXNG instance, which is what web search is.

    **Blank is off, and blank is the default.** Flashrail holds no search account
    and has no instance of its own to point at, so the only honest default is
    none: with nothing here the model is told there is no web search rather
    than being handed somebody else's server. Somebody who wants it runs one
    and types where it is.

    A bare host is accepted and given a scheme, because that is what people
    type. See `ai::searching`.
    */
    pub search: String,
    /**
    Whether running something or writing a file asks for Windows Hello.

    **On, which is the unusual direction for a setting that adds a prompt, and
    it is the right one here.** The alternative is a gate somebody has to know
    exists before it protects them, and the person who most needs it is the one
    who has not thought about prompt injection yet. The cost of being wrong in
    this direction is a fingerprint; the cost of being wrong in the other is a
    command line a web page talked a model into running.

    It also costs nothing to leave on where it cannot be used. A machine with
    no enrolled Hello credential falls back to the approval card that was there
    before, so switching this on by default changes nothing at all for
    everybody in that case, and the settings row says so rather than claiming a
    protection that is not running.

    The switch exists because it has to: somebody whose reader is on the far
    side of a docking station, or who runs Flashrail's AI in a loop they are
    watching, needs a way to say no. Turning it off leaves the card, never
    nothing.
    */
    pub hello_for_heavy_actions: bool,
    /// What the person asked every answer to keep in mind, sent first to each OpenAI-shaped request.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
}

impl Default for Ai {
    fn default() -> Self {
        Self {
            provider: String::new(),
            providers: Vec::new(),
            search: String::new(),
            hello_for_heavy_actions: true,
            instructions: String::new(),
        }
    }
}

impl Default for Snippets {
    fn default() -> Self {
        Self {
            expand_keywords: false,
        }
    }
}

/// A card in the launcher's widget row: the widget (`flashrail:clock`, `ext:<extension>/<widget>`)
/// and how many of the row's twelve units it spans.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowCard {
    pub id: String,
    pub units: u8,
}

/// The widgets, and which of them ride along in the launcher.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Widgets {
    /// The built-in cards of [`Widgets::row`] by their old names (`clock`, `worldclock`,
    /// `weather`), in the row's order: what a build from before the row reads and shows. A file
    /// without it pinned nothing.
    #[serde(default)]
    pub pinned: Vec<String>,
    /// The cards under the launcher's search field, left to right. A file without it (or with
    /// `null`) reads as `None` until [`Widgets::repair_row`] fills it from `pinned`, or with the
    /// default row when nothing is pinned.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::json_store::optional_entries_that_can_be_read"
    )]
    pub row: Option<Vec<RowCard>>,
    /// "Show widgets in root search".
    pub in_root: bool,
    /// Where the weather is for. Empty until somebody says.
    pub place: crate::weather::Place,
    /// Fahrenheit, or Celsius.
    pub fahrenheit: bool,
    /// A clock that counts seconds, or one that does not.
    ///
    /// Off by default, and that is an efficiency decision rather than a taste
    /// one: seconds mean a redraw every second for as long as the launcher is
    /// open, and a clock nobody is watching should cost a redraw a minute.
    pub seconds: bool,
    /// Cities the world clock shows, by the name Windows lists them under.
    ///
    /// Names rather than zone keys, because a name is what somebody typed and
    /// what the widget says back. Resolved to a zone when the widget draws.
    pub clocks: Vec<String>,
}

impl Default for Widgets {
    fn default() -> Self {
        let mut widgets = Self {
            pinned: Vec::new(),
            row: None,
            in_root: true,
            place: crate::weather::Place::default(),
            fahrenheit: true,
            seconds: false,
            clocks: Vec::new(),
        };
        widgets.set_row(crate::widgets::row::default_row());
        widgets
    }
}

/// Clipboard history.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ClipboardHistory {
    /// Watch the clipboard at all.
    pub enabled: bool,
    /// Days an unpinned entry is kept. Zero keeps everything.
    ///
    /// A clipboard accumulates one-time codes and whatever was typed near a
    /// password field, so a history with no end date is a liability rather
    /// than a feature.
    pub retain_days: u32,
    /// How many unpinned entries are kept. Zero keeps as many as arrive.
    ///
    /// Beside the retention rather than instead of it. An age bounds how long
    /// something survives and says nothing about how much arrives in that
    /// time; a count is the other way round. Ten thousand is generous enough
    /// that nobody meets it by using the launcher normally, and small enough
    /// that a runaway script copying in a loop does not fill the disk.
    pub max_entries: u32,
    /// Keep images as well as text. They are much the largest thing a
    /// clipboard carries, so this is worth being able to decline.
    pub keep_images: bool,
    /// Lock stored pictures to this Windows account.
    ///
    /// Off by default, because it is a promise with edges and the person
    /// should be the one to accept them. What it buys: another account on this
    /// machine cannot open them, and neither can anyone holding a copy of the
    /// file, from a backup, a synced folder or a drive taken out of the
    /// machine. What it does not buy: anything running as this user can unlock
    /// them exactly the way Flashrail does.
    ///
    /// Pictures only. The text of an entry is what full-text search reads, so
    /// encrypting it would mean either losing search or keeping a plaintext
    /// index beside the ciphertext, and the second is a promise that is not
    /// true.
    pub encrypt_images: bool,
    /// Applications whose copies are never recorded.
    ///
    /// Matched against the source application's name. Password managers
    /// already exclude themselves through the Windows clipboard formats, so
    /// this is for everything else worth keeping out: a terminal, a banking
    /// site's browser profile, a note where the secrets live.
    pub ignored_apps: Vec<String>,
    /// What to do with something that looks like a credential.
    ///
    /// Defaults to not storing it. The clipboard database is a plain file that
    /// any process running as the user can read, and that whatever backs up
    /// `%APPDATA%` will copy, so a token that lands in it has already leaked.
    #[serde(default)]
    pub secrets: crate::clipboard::sensitive::Policy,
}

impl Default for ClipboardHistory {
    fn default() -> Self {
        Self {
            enabled: true,
            retain_days: 30,
            max_entries: 10_000,
            keep_images: true,
            encrypt_images: false,
            ignored_apps: Vec::new(),
            secrets: crate::clipboard::sensitive::Policy::default(),
        }
    }
}

/// Which places are searched for launchable things.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Sources {
    /// Start Menu, Desktop and taskbar pins.
    pub shortcuts: bool,
    /// Packaged apps, via the Apps folder.
    pub packaged_apps: bool,
    /// Executables registered under App Paths.
    pub app_paths: bool,
    /// Installed programs from the Uninstall hives.
    pub installed_programs: bool,
    /// Every executable on %PATH%. About 900 entries, mostly CLI tools.
    ///
    /// Off by default, and it is the only source that is. Measured on a real
    /// machine it was 912 of 1,443 indexed entries, so **63% of the index for
    /// the handful of them anyone launches by name**, and every one of those
    /// entries is ranked and weighed on every keystroke. The ranker already
    /// penalises them precisely because they were drowning real applications.
    ///
    /// Anyone who wants `ffmpeg` in the launcher turns it back on and gets it.
    /// The reverse, a first run where a search for "co" offers forty compiler
    /// front ends, is the impression that does not get a second chance.
    pub path_executables: bool,
    /// The programs WinGet puts on the Path: its Links folders, and the packages it adds Path
    /// folders for. Mostly command-line tools (ffmpeg, rg), listed as applications that open in
    /// a terminal.
    ///
    /// On for a new install and for a saved file that has no such key: it is a short list of
    /// programs somebody asked a package manager for by name, where `path_executables` is the
    /// whole Path.
    pub winget_links: bool,
    /// Windows settings pages and Control Panel applets.
    pub windows_settings: bool,
    /// Installed games, read from the Steam and Epic libraries.
    ///
    /// On by default because a game is invisible to every other source. Steam
    /// writes a Start Menu entry for almost nothing, so before this a machine
    /// with eight games installed had none of them in the launcher.
    pub games: bool,
    /// Extra folders to walk for shortcuts and executables.
    ///
    /// Walked exactly as the Start Menu is. Empty by default: this is for
    /// somebody who keeps portable applications somewhere of their own, and
    /// guessing where that is would mean walking folders nobody asked us to
    /// read.
    #[serde(default)]
    pub folders: Vec<String>,
    /// Entries whose name or path contains any of these are never shown.
    pub excluded: Vec<String>,
    /// Individual entries switched off by id.
    ///
    /// Separate from `excluded`, which is a list of words matched against
    /// every title and path. That is the right tool for "never show me
    /// anything from this vendor" and the wrong one for "not this one":
    /// hiding a single entry by typing its name would take every other entry
    /// containing that word with it.
    #[serde(default)]
    pub hidden: Vec<String>,

    /// Entries kept at the top of the root list, in the order shown.
    ///
    /// The opposite of `hidden`, and stored the same way: ids rather than
    /// titles, because a title changes when an application updates and an id
    /// does not.
    ///
    /// A list rather than a set, because the order is the point. Somebody who
    /// pins five things has arranged five things, and re-sorting them by how
    /// often each is opened would undo the arranging on the first launch.
    #[serde(default)]
    pub pinned: Vec<String>,
}

/// Fields that are encrypted on their way to disk.
///
/// A path rather than a name, because "key" appears in plenty of places that
/// are not secret: `shortcutKey`, `finishKey`, `cancelKey`. Matching on the
/// word would have encrypted three keyboard settings and left the credential
/// alone the day someone renamed it.
pub(crate) const SEALED: &[&[&str]] = &[
    &["dictation", "provider", "apiKey"],
    // Every provider in the list, which is what the star is for: a person can
    // have a key for each of half a dozen services and there is no fixed path
    // that names them all.
    &["ai", "providers", "*", "apiKey"],
    &["tts", "provider", "apiKey"],
    // The extension store's GitHub token. Not a key to a service that costs
    // money, and still a credential that can read whatever the account it
    // belongs to can read.
    &["store", "githubToken"],
    // The upload provider's registration. Anonymous uploads are still charged
    // against somebody's application id, and a file that syncs is the wrong
    // place for one.
    &["screenshot", "upload", "imgurClientId"],
];

/// The step in a path that means "every element of this array".
pub(crate) const EACH: &str = "*";

/// Follows a path into a document, yielding every place it leads.
///
/// One place for an ordinary path, and one per element where the path crosses
/// an array. It used to return a single slot, which was enough while the only
/// secret lived at a fixed depth; a list of providers with a key each has no
/// fixed path, and missing one would write that key to the file in plain text.
///
/// Reachable from `preferences_transfer` rather than private here, so that
/// taking credentials out of an export and putting them back after an import
/// walk to exactly the same places as sealing and unsealing. A second walker
/// there would be a second list of what counts as a secret, and the day the
/// two disagreed the export would be the one carrying a key.
pub(crate) fn at<'a>(
    root: &'a mut serde_json::Value,
    path: &[&str],
) -> Vec<&'a mut serde_json::Value> {
    let Some((step, rest)) = path.split_first() else {
        return vec![root];
    };

    if *step == EACH {
        let Some(items) = root.as_array_mut() else {
            return Vec::new();
        };

        return items.iter_mut().flat_map(|item| at(item, rest)).collect();
    }

    match root.get_mut(step) {
        Some(node) => at(node, rest),
        None => Vec::new(),
    }
}

/// Encrypts every secret in a document about to be written.
///
/// A value that cannot be sealed is **removed rather than written through**.
/// Writing it would put the credential in the file in plain text, which is
/// the exact thing this exists to stop, and doing so silently is worse than
/// the user having to paste the key again.
fn seal_secrets(document: &mut serde_json::Value) {
    for path in SEALED {
        for slot in at(document, path) {
            let Some(plaintext) = slot.as_str() else {
                continue;
            };

            if plaintext.is_empty() || crate::secrets::is_sealed(plaintext) {
                continue;
            }

            match crate::secrets::seal(plaintext) {
                Some(sealed) => *slot = serde_json::Value::String(sealed),
                None => {
                    crate::say!(
                        "could not encrypt {}; it is left out of the file rather than \
                         written in plain text. You will have to enter it again",
                        path.join(".")
                    );
                    *slot = serde_json::Value::Null;
                }
            }
        }
    }
}

/// Decrypts every secret in a document just read.
///
/// A value with no marker is one an older build wrote in plain text. It is
/// passed through so the user does not lose a working setup on upgrade, and
/// the next save seals it.
pub(crate) fn unseal_secrets(document: &mut serde_json::Value) {
    for path in SEALED {
        for slot in at(document, path) {
            let Some(stored) = slot.as_str() else {
                continue;
            };

            if !crate::secrets::is_sealed(stored) {
                continue;
            }

            match crate::secrets::unseal(stored) {
                Some(plaintext) => *slot = serde_json::Value::String(plaintext),
                None => {
                    // Sealed by a different Windows account, or copied from
                    // another machine. Nothing can recover it, and leaving the
                    // blob in place would send it to the provider as a key.
                    crate::say!(
                        "{} could not be decrypted on this account and has been cleared",
                        path.join(".")
                    );
                    *slot = serde_json::Value::Null;
                }
            }
        }
    }
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            shortcuts: true,
            packaged_apps: true,
            app_paths: true,
            installed_programs: true,
            // The one source that starts off. See the field's own note.
            // Only new installs get this: a saved preferences file keeps
            // whatever it already said, because silently removing two thirds
            // of somebody's index on an update is not a default change, it is
            // a bug they cannot explain.
            path_executables: false,
            winget_links: true,
            windows_settings: true,
            games: true,
            folders: Vec::new(),
            excluded: Vec::new(),
            hidden: Vec::new(),
            pinned: Vec::new(),
        }
    }
}

/// File search.
///
/// Flashrail keeps its own index of the folders listed in `roots`, and additionally
/// asks a whole-volume indexer when one happens to be running. The two answer
/// different questions: ours knows the files somebody works on, and a
/// whole-volume index knows every file on the machine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FileSearch {
    pub enabled: bool,
    /// Results requested per query.
    pub max_results: u32,
    /// Match the whole path rather than just the file name.
    pub match_path: bool,
    /// Treat the query as case sensitive.
    pub match_case: bool,
    /// Treat the query as a regular expression.
    pub regex: bool,
    /// Only search these folders, when any are listed.
    ///
    /// A filter on what a whole-volume indexer returns, which is not the same
    /// thing as `roots`: this narrows results that already exist, where roots
    /// decide what gets indexed in the first place.
    pub only_in: Vec<String>,
    /// The folders Flashrail indexes itself.
    ///
    /// Empty means the home folder, resolved when the index is built rather
    /// than written into the file: a path baked into saved settings would be
    /// wrong for anybody who moved their profile, and would have to be
    /// migrated rather than simply meaning "wherever home is now".
    pub roots: Vec<String>,
    /// Folders Flashrail's own index leaves out, each matched as a path prefix without regard
    /// to case, with `%NAME%` environment variables expanded when the index is built.
    ///
    /// A file with no such key gets [`EXCLUDED_BY_DEFAULT`]; an empty list is a choice and
    /// stays empty, so a default taken off stays off.
    pub excluded_folders: Vec<String>,
    /// The default exclusions this file has been given, once each, as written in
    /// [`EXCLUDED_BY_DEFAULT`].
    ///
    /// A default is added to `excluded_folders` only while it is not in this list, then
    /// recorded here, so a default a person takes off never comes back, however many versions
    /// later add defaults of their own. The list only grows: removing an entry from
    /// `excluded_folders` needs no record of its own, which is why this shape was chosen over a
    /// separate `removedDefaults` list that every removal would have to remember to write.
    pub default_exclusions_given: Vec<String>,
    /// Whether to index anything at all.
    ///
    /// Separate from `enabled` because the two costs are different. Turning
    /// this off leaves file search working through a whole-volume indexer if
    /// one is running, and stops Flashrail holding an index of its own.
    pub index: bool,
    /// Follow `.gitignore` and `.ignore` rules when indexing files (D332).
    pub follow_ignore_rules: bool,
    /// Skip common junk/build folders like `node_modules` and `target` (D332).
    pub skip_junk_folders: bool,
    /// Skip hidden files and folders, including dotfiles and `.git` (D332).
    pub skip_hidden: bool,
}

impl FileSearch {
    /// The folders to index, with the default resolved.
    ///
    /// Home rather than a whole drive, which is what every launcher that
    /// builds its own index settles on. Measured here: a whole home folder is
    /// 2,272,143 files, and 42,976 once what `.gitignore` and the noise list
    /// rule out is left alone. The first number is not indexable at this
    /// budget and the second is.
    pub fn indexed_roots(&self) -> Vec<std::path::PathBuf> {
        if !self.index {
            return Vec::new();
        }

        let listed: Vec<std::path::PathBuf> = self
            .roots
            .iter()
            .map(|root| root.trim())
            .filter(|root| !root.is_empty())
            .map(std::path::PathBuf::from)
            .collect();

        if !listed.is_empty() {
            return listed;
        }

        home().into_iter().collect()
    }

    /// What the file index skips besides excluded folders, from the three D332 switches.
    pub fn skips(&self) -> flashrail_match::scope::Skips {
        flashrail_match::scope::Skips {
            rules: self.follow_ignore_rules,
            junk: self.skip_junk_folders,
            hidden: self.skip_hidden,
        }
    }

    /// What the index covers: [`Self::indexed_roots`], less the excluded folders, expanded now
    /// and written in every spelling the walk can meet each by (`catalog::spellings`). A folder
    /// naming a variable that is not set leaves nothing out.
    ///
    /// Asks the disk (each root once, each excluded folder once), so it runs off the runtime's
    /// workers and never under the preferences' lock.
    pub fn indexed_scope(&self) -> crate::catalog::Scope {
        let roots = self.indexed_roots();
        let resolved = crate::catalog::resolved_roots(&roots);
        let excluded = self
            .excluded_folders
            .iter()
            .map(|folder| folder.trim())
            .filter(|folder| !folder.is_empty())
            .flat_map(|folder| {
                crate::catalog::spellings_among(&crate::catalog::expand(folder), &resolved)
            })
            .collect();
        crate::catalog::Scope {
            roots,
            excluded,
            skips: self.skips(),
        }
    }

    /// Whether what decides the index's scope is written differently, as text, which asks
    /// nothing of the disk: every field [`Self::indexed_scope`] reads (`index`, the roots,
    /// the excluded folders, and the three D332 skip switches).
    pub fn scope_text_differs(&self, other: &Self) -> bool {
        self.index != other.index
            || self.roots != other.roots
            || self.excluded_folders != other.excluded_folders
            || self.follow_ignore_rules != other.follow_ignore_rules
            || self.skip_junk_folders != other.skip_junk_folders
            || self.skip_hidden != other.skip_hidden
    }
}

/// Every folder ever given as a default exclusion, in the order given: what a file's
/// `defaultExclusionsGiven` records. The excluded list a file starts with is this less
/// [`NO_LONGER_DEFAULT`] ([`default_excluded_folders`]).
///
/// First the device folders. Apple Devices keeps its phone backups in the first and iTunes in the
/// second; both are no longer excluded, so a backup is searched like any other folder. Windows
/// shows a linked phone's own storage in the third, each file fetched from the phone as it is
/// read, so walking it reaches the phone.
///
/// After them come the machine's own: Windows' component store, installer cache, servicing and
/// update download folders, the recycle bin and system volume information, and what an upgrade
/// leaves behind. Nobody searches them by name and they hold hundreds of thousands of entries.
/// They are written from `%SystemRoot%` and `%SystemDrive%` so they hold on any system drive
/// letter.
///
/// A list that only grows at the end: [`FIRST_DEFAULTS`] were given before there was a record,
/// and each later migration gives the slice it appends.
pub const EXCLUDED_BY_DEFAULT: &[&str] = &[
    r"%USERPROFILE%\Apple\MobileSync",
    r"%APPDATA%\Apple Computer\MobileSync",
    r"%USERPROFILE%\CrossDevice",
    r"%SystemRoot%\WinSxS",
    r"%SystemRoot%\Installer",
    r"%SystemRoot%\assembly",
    r"%SystemRoot%\servicing",
    r"%SystemRoot%\SoftwareDistribution",
    r"%SystemDrive%\$Recycle.Bin",
    r"%SystemDrive%\System Volume Information",
    r"%SystemDrive%\Windows.old",
    r"%SystemDrive%\$Windows.~BT",
    r"%SystemDrive%\$Windows.~WS",
    r"%SystemDrive%\ESD",
    r"%SystemDrive%\$WinREAgent",
    r"%SystemDrive%\$SysReset",
    r"%SystemDrive%\$GetCurrent",
    r"%SystemDrive%\Windows10Upgrade",
];

/// How many of [`EXCLUDED_BY_DEFAULT`] a file with no `defaultExclusionsGiven` was already
/// given: the device folders, which every file written before the record held.
pub const FIRST_DEFAULTS: usize = 3;

/// Defaults that are no longer given: Apple's phone backup folders (level 8). They stay in
/// [`EXCLUDED_BY_DEFAULT`] and in each file's record, so no later migration gives them again.
pub const NO_LONGER_DEFAULT: &[&str] = &[
    r"%USERPROFILE%\Apple\MobileSync",
    r"%APPDATA%\Apple Computer\MobileSync",
];

/// The excluded folders a file starts with: [`EXCLUDED_BY_DEFAULT`] less [`NO_LONGER_DEFAULT`].
pub fn default_excluded_folders() -> Vec<String> {
    EXCLUDED_BY_DEFAULT
        .iter()
        .filter(|folder| !NO_LONGER_DEFAULT.contains(folder))
        .map(|folder| (*folder).to_string())
        .collect()
}

/// Where the person using this keeps their own files.
fn home() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_dir())
}

/// Looking something up on the web.
///
/// On by default, unlike browser search. This reads nothing and knows nothing:
/// it is one row offering to open an address, and it only ever does anything
/// when it is deliberately chosen.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WebSearch {
    pub enabled: bool,
    /// Which engine, by id.
    pub engine: String,
    /// An address of somebody's own, with `{query}` in it.
    ///
    /// Wins over `engine` when it holds anything, so an engine Flashrail has never
    /// heard of does not need a release.
    pub custom_url: String,
}

impl Default for WebSearch {
    fn default() -> Self {
        Self {
            enabled: true,
            // The one that does not build a profile of whoever is typing.
            // Every other engine here is two clicks away.
            engine: "duckduckgo".to_string(),
            custom_url: String::new(),
        }
    }
}

/// What the launcher offers to do with a query (D235).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Search {
    /// The fallback commands, in the order the section `Use "<query>" with…` lists them: shown
    /// alone when nothing else matches, at the foot when something does. An empty list shows no
    /// section. Read one at a time, so an entry a later build wrote costs that entry alone.
    #[serde(deserialize_with = "crate::json_store::entries_that_can_be_read")]
    pub fallbacks: Vec<Fallback>,
    /// Which detected browser a web search opens in, by its name, its program's file name or
    /// its program's path; empty for the Windows default browser, which is also what a browser
    /// no longer installed falls back to.
    pub web_browser: String,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            fallbacks: crate::websearch::DEFAULT_FALLBACKS
                .iter()
                .map(|id| Fallback::BuiltIn((*id).to_string()))
                .collect(),
            web_browser: String::new(),
        }
    }
}

/// One of the fallback commands, as the preferences file holds it: a built-in by its id (a web
/// search of [`crate::websearch::ENGINES`], or [`crate::websearch::QUICK_AI`]), or a web search
/// of the person's own, a name and an address with `{query}` where the words go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Fallback {
    BuiltIn(String),
    Own { name: String, url: String },
}

/// What a screenshot does once it has been taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum AfterCapture {
    /// Straight to the clipboard, which is the fast path.
    Copy,
    /// Straight into the editor. It reaches the clipboard from there either
    /// way, so this costs the person who never marks anything up one Escape,
    /// and saves the person who does from having to find the picture again.
    ///
    /// The default, because a screenshot somebody wanted to draw on is the
    /// common one and the editor is the only place the drawing exists. Copying
    /// silently is the version of this feature that is easy to miss having.
    #[default]
    Edit,
}

/// Where a screenshot goes when somebody asks for a link to it.
///
/// **Off by default, and there is no shipped credential.** Uploading a picture
/// of somebody's screen to a third party is the one thing Flashrail otherwise never
/// does, so it happens only after a person has named where, and only when they
/// press the button. Private mode refuses it the same way it refuses a capture.
///
/// No provider is built in with Flashrail's own key. A shipped client id would be
/// one quota shared by everybody who installed it and a credential sitting in
/// a public repository, and the first person to abuse it would break it for
/// the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Upload {
    /// `""` for off, `"imgur"`, or `"custom"`.
    ///
    /// A string rather than an enum with an `Off`, because the two other
    /// values each need their own fields and a person switching between them
    /// should not lose what they typed for the other one.
    pub provider: String,
    /// The Imgur application id, which is the account the upload is charged to.
    ///
    /// Anonymous as far as Imgur is concerned, and still somebody's
    /// registration, so it is sealed rather than left readable in the file.
    pub imgur_client_id: String,
    /// Where a custom uploader posts, as a whole URL.
    pub custom_url: String,
    /// The form field the picture is sent as. ShareX calls this the file form
    /// name, and every service names it something different.
    pub custom_field: String,
    /// A dotted path to the link inside the JSON that comes back.
    ///
    /// `data.link` reads `{"data":{"link":"..."}}`. Empty means the whole
    /// response body is the link, which is what the simplest services answer
    /// with.
    pub custom_json_path: String,
}

/// One key standing in for four modifiers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HyperKey {
    /// The virtual key code, or `None` for off.
    ///
    /// Off by default and never guessed at. This takes a key away from the
    /// system entirely, and choosing which one on somebody's behalf is
    /// choosing which key stops doing what it says on it.
    pub key: Option<u32>,
}

/// Script commands: files somebody keeps that the launcher can run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Scripts {
    /// Whether the folders below are scanned at all.
    ///
    /// Off until somebody names a folder, which is the same thing, but saying
    /// it separately means turning it off does not lose the folders.
    pub enabled: bool,
    /// The folders scanned for script commands, one level deep.
    ///
    /// Empty by default and never guessed at. A launcher that decided on its
    /// own to scan Documents for anything runnable would be finding commands
    /// nobody put there to be found.
    pub folders: Vec<String>,
    /// How long a script runs before it is stopped, in seconds.
    pub timeout_seconds: u64,
    /// The scripts allowed to ask Windows for administrator rights, by path.
    ///
    /// **Named one file at a time, and only from here.** A script's own header
    /// can ask for administrator rights and never grant them: a header is
    /// somebody else's writing, and the UAC prompt Windows shows names
    /// `powershell.exe` rather than the file, so there is nothing on that
    /// dialog to decide with. This list is the deciding, made in advance, by
    /// the person, about one script. Nothing writes it but the settings
    /// window: not a script, not an extension, not the model.
    ///
    /// Empty by default, and a folder is never a member. Allowing a folder
    /// would mean allowing every file dropped into it afterwards, which is
    /// the grant this list exists to avoid.
    pub elevated: Vec<String>,
}

impl Default for Scripts {
    fn default() -> Self {
        Self {
            enabled: true,
            folders: Vec::new(),
            timeout_seconds: 60,
            elevated: Vec::new(),
        }
    }
}

/// Taking pictures of the screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Screenshot {
    #[serde(default, deserialize_with = "crate::json_store::forgiving")]
    pub after: AfterCapture,
    /// Whether clicking a window in the picker captures that window.
    ///
    /// On by default: it is the difference between "drag a rectangle roughly
    /// around the window" and "click the window", and the second is what
    /// somebody meant nearly every time.
    pub click_a_window: bool,
    /// Which tool the editor opens with.
    pub tool: String,
    /// The colour it opens with.
    pub colour: String,
    /// The stroke width it opens with.
    pub weight: u32,
    /// The number the first badge shows.
    ///
    /// Somebody writing the second half of a walkthrough starts at seven, and
    /// the alternative is placing six badges and deleting them.
    pub step_from: u32,
    /// Whether a box or an ellipse opens solid rather than as an outline.
    pub fill: bool,
    /// Which head an arrow opens with.
    ///
    /// A string rather than an enum, and deliberately: which heads exist is
    /// decided in `markup.ts` beside the geometry that draws them, and a copy
    /// of that list here would be a second place to forget. An unknown name
    /// falls back to the default in the drawing, so a file naming a head this
    /// version has never heard of still draws an arrow.
    pub tip: String,
    /// Where a picture goes when somebody asks for a link to it.
    #[serde(default)]
    pub upload: Upload,
    /// Starting step counter synced with `step_from` for Snapflare annotations.
    #[serde(
        default = "default_step_start",
        skip_serializing_if = "is_default_step_start"
    )]
    pub step_start: u32,
    /// Snapflare capture workflow and markup options (omitted when equal to default).
    #[serde(default, skip_serializing_if = "CaptureSettings::is_default")]
    pub capture: CaptureSettings,
    /// User-configured capture and recording destination folders.
    #[serde(default, skip_serializing_if = "WriteFolder::is_default")]
    pub folders: WriteFolder,
    /// Screen recording preferences nested under `screenshot` so v0.4.8 layout stays intact.
    #[serde(default, skip_serializing_if = "RecordSettings::is_default")]
    pub record: RecordSettings,
    /// Additional screenshot/record hotkeys (empty string means unset by default).
    #[serde(default, skip_serializing_if = "ShotHotkeys::is_default")]
    pub hotkeys: ShotHotkeys,
}

fn default_step_start() -> u32 {
    1
}

fn is_default_step_start(v: &u32) -> bool {
    *v == 1
}

impl Default for Screenshot {
    fn default() -> Self {
        Self {
            // The editor, because the clipboard gets the picture either way
            // and the editor is the only route to the marks. Somebody who
            // never draws presses Escape; somebody who does would otherwise
            // have to go and find the picture again.
            after: AfterCapture::Edit,
            click_a_window: true,
            tool: "box".to_string(),
            colour: "#ff3b30".to_string(),
            weight: 4,
            step_from: 1,
            // Outlined, because a filled box hides whatever it is drawn
            // around and the tool is most often used to point at something.
            fill: false,
            tip: "barbed".to_string(),
            // Nothing named, which is off. Flashrail does not choose a service to
            // send somebody's screen to on their behalf.
            upload: Upload::default(),
            step_start: 1,
            capture: CaptureSettings::default(),
            folders: WriteFolder::default(),
            record: RecordSettings::default(),
            hotkeys: ShotHotkeys::default(),
        }
    }
}

impl Screenshot {
    /// Resolves `self.after` together with `self.capture.copy_and_edit` into the 3-way action.
    pub fn after_mode(&self) -> AfterCapture3 {
        match self.after {
            AfterCapture::Copy => AfterCapture3::CopyOnly,
            AfterCapture::Edit if self.capture.copy_and_edit => AfterCapture3::CopyAndEdit,
            AfterCapture::Edit => AfterCapture3::Edit,
        }
    }

    /// Maps Flashrail v0.4.8 and Snapflare tool names transparently onto canonical names.
    pub fn resolved_tool(&self) -> &'static str {
        match self.tool.trim().to_ascii_lowercase().as_str() {
            "box" | "rect" | "rectangle" => "rect",
            "ellipse" | "oval" | "circle" => "ellipse",
            "arrow" => "arrow",
            "line" => "line",
            "pen" | "freehand" => "pen",
            "marker" => "marker",
            "highlight" | "highlighter" => "highlight",
            "text" => "text",
            "step" | "number" | "numbered" => "step",
            "blur" | "pixelate" | "redact" => "pixelate",
            "crop" => "crop",
            _ => "rect",
        }
    }

    /// The colour and width the editor starts an unstyled tool from.
    ///
    /// The colour is `None` for the factory colour (or one that will not parse), which the
    /// editor reads as the Vivid palette's red; the width reads the factory weight as 3.
    fn global_colour_and_thickness(&self) -> (Option<crate::markup::Rgba>, f32) {
        let colour = if self.colour.trim().eq_ignore_ascii_case(FACTORY_COLOUR) {
            None
        } else {
            crate::markup::Rgba::from_hex(&self.colour)
        };
        let thickness = if self.weight == FACTORY_WEIGHT {
            FACTORY_THICKNESS
        } else {
            self.weight as f32
        };
        (colour, thickness)
    }

    /// `tool`'s saved style, or its default.
    pub fn tool_style(&self, tool: crate::markup::Tool) -> ToolStyle {
        self.capture
            .tool_styles
            .get(tool.name())
            .copied()
            .unwrap_or_else(|| ToolStyle::default_for(tool, self))
    }

    pub fn set_tool_style(&mut self, tool: crate::markup::Tool, style: ToolStyle) {
        self.capture
            .tool_styles
            .insert(tool.name().to_owned(), style);
    }

    /// The tool the editor opens on: the last one used, else the stored `tool`.
    ///
    /// A fresh install stores `box`, which the editor reads as its own first tool, the Pen;
    /// any other stored name carries over. Crop never opens the editor.
    pub fn opening_tool(&self) -> crate::markup::Tool {
        let chosen = if self.capture.last_tool.trim().is_empty() {
            if self.tool.trim().eq_ignore_ascii_case("box") {
                crate::markup::Tool::default()
            } else {
                crate::markup::Tool::from_pref(&self.tool)
            }
        } else {
            crate::markup::Tool::from_pref(&self.capture.last_tool)
        };
        if chosen.can_open_with() {
            chosen
        } else {
            crate::markup::Tool::default()
        }
    }

    /// Whether a region capture opens the editor, given whether the switch key was held for it.
    pub fn opens_editor(&self, switch_held: bool) -> bool {
        (self.after_mode() != AfterCapture3::CopyOnly) != switch_held
    }

    /// Parsed output frame requested for saved/copied screenshots.
    pub fn output_frame(&self) -> OutputFrame {
        OutputFrame::parse(&self.capture.output_frame)
    }

    /// Starting number for numbered step stamps.
    pub fn effective_step_start(&self) -> u32 {
        if self.step_start != 1 {
            self.step_start.max(1)
        } else {
            self.step_from.max(1)
        }
    }
}

/// Expanded three-way capture action ported from Snapflare.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum AfterCapture3 {
    #[default]
    Edit,
    CopyAndEdit,
    CopyOnly,
}

impl AfterCapture3 {
    pub const ALL: [AfterCapture3; 3] = [
        AfterCapture3::Edit,
        AfterCapture3::CopyAndEdit,
        AfterCapture3::CopyOnly,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AfterCapture3::Edit => "Edit",
            AfterCapture3::CopyAndEdit => "Copy + edit",
            AfterCapture3::CopyOnly => "Copy only",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            AfterCapture3::Edit => "Edit",
            AfterCapture3::CopyAndEdit => "CopyAndEdit",
            AfterCapture3::CopyOnly => "CopyOnly",
        }
    }

    pub fn parse(s: &str) -> AfterCapture3 {
        AfterCapture3::ALL
            .into_iter()
            .find(|a| a.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(AfterCapture3::CopyAndEdit)
    }
}

/// Frame drawn around every saved or copied screenshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputFrame {
    #[default]
    None,
    Border,
    Shadow,
}

impl OutputFrame {
    pub const ALL: [OutputFrame; 3] = [
        OutputFrame::None,
        OutputFrame::Border,
        OutputFrame::Shadow,
    ];

    pub fn parse(s: &str) -> OutputFrame {
        OutputFrame::ALL
            .into_iter()
            .find(|f| f.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(OutputFrame::None)
    }

    pub fn name(self) -> &'static str {
        match self {
            OutputFrame::None => "None",
            OutputFrame::Border => "Border",
            OutputFrame::Shadow => "Shadow",
        }
    }
}

/// Modifier or key held while releasing a capture to flip its default action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchKey {
    Shift,
    Ctrl,
    Alt,
    Key(u32),
}

impl SwitchKey {
    pub const ALL: [SwitchKey; 3] = [SwitchKey::Shift, SwitchKey::Ctrl, SwitchKey::Alt];

    pub fn parse(s: &str) -> SwitchKey {
        SwitchKey::parse_or(s, SwitchKey::Shift)
    }

    pub fn parse_or(s: &str, fallback: SwitchKey) -> SwitchKey {
        if let Some(k) = SwitchKey::ALL
            .into_iter()
            .find(|k| k.name().eq_ignore_ascii_case(s.trim()))
        {
            return k;
        }
        let hex = s
            .trim()
            .strip_prefix("Key:")
            .and_then(|h| h.strip_prefix("0x").or_else(|| h.strip_prefix("0X")));
        match hex.and_then(|h| u32::from_str_radix(h, 16).ok()) {
            Some(vk) => SwitchKey::from_vk(vk).unwrap_or(fallback),
            None => fallback,
        }
    }

    pub fn from_vk(vk: u32) -> Option<SwitchKey> {
        match vk {
            0x10 | 0xA0 | 0xA1 => Some(SwitchKey::Shift),
            0x11 | 0xA2 | 0xA3 => Some(SwitchKey::Ctrl),
            0x12 | 0xA4 | 0xA5 => Some(SwitchKey::Alt),
            0 | 0x01..=0x07 | 0x09 | 0x0D | 0x1B | 0x5B | 0x5C => None,
            v if v > 0xFE => None,
            v => Some(SwitchKey::Key(v)),
        }
    }

    pub fn name(self) -> String {
        match self {
            SwitchKey::Shift => "Shift".to_owned(),
            SwitchKey::Ctrl => "Ctrl".to_owned(),
            SwitchKey::Alt => "Alt".to_owned(),
            SwitchKey::Key(vk) => format!("Key:0x{vk:02X}"),
        }
    }

    pub fn vk(self) -> u32 {
        match self {
            SwitchKey::Shift => 0x10,
            SwitchKey::Ctrl => 0x11,
            SwitchKey::Alt => 0x12,
            SwitchKey::Key(v) => v,
        }
    }
}

/// Capture behavior, framing, naming pattern, and annotation sizing options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CaptureSettings {
    pub copy_and_edit: bool,
    pub auto_copy: bool,
    pub close_after_copy: bool,
    pub resizable_selection: bool,
    pub confirm_on_close: bool,
    pub scroll_after_capture: String,
    pub switch_key: String,
    pub qr_switch_key: String,
    pub scroll_switch_key: String,
    pub open_qr_links: bool,
    pub capture_cursor: bool,
    pub capture_mode: String,
    pub output_frame: String,
    pub keep_recent: bool,
    pub file_name_pattern: String,
    pub file_name_custom: String,
    pub pixelate_block: u32,
    pub marker_opacity: u8,
    pub magnify_zoom: u32,
    pub text_size_px: f32,
    /// The palette the editor's swatches show, as an index into `Palettes::ALL`.
    pub palette_index: i32,
    /// Each tool's own colour and width, by `Tool::name()`; a tool with no entry is at its default.
    pub tool_styles: std::collections::BTreeMap<String, ToolStyle>,
    /// The numbered-step look the editor last used; `None` until one is picked.
    pub step_look: Option<crate::markup::StepLook>,
    /// How the Highlight tool paints words.
    pub highlight_style: crate::markup::MarkStyle,
    /// The tool the editor was last on, by `Tool::name()`; empty until one is chosen.
    pub last_tool: String,
}

/// One tool's own colour and stroke width, so changing one tool never changes another.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStyle {
    /// ARGB, packed as `Rgba::to_argb` packs it.
    pub color_argb: i32,
    pub thickness: f32,
}

/// The colour a fresh install stores in `screenshot.colour`, read as the editor's red.
const FACTORY_COLOUR: &str = "#ff3b30";
/// The weight a fresh install stores in `screenshot.weight`, read as the editor's width 3.
const FACTORY_WEIGHT: u32 = 4;
/// The stroke width the editor starts a tool at.
const FACTORY_THICKNESS: f32 = 3.0;

impl ToolStyle {
    /// A tool that has never been styled: the Marker is a thick yellow highlighter;
    /// every other tool starts from the stored colour and width, and the factory
    /// colour reads as the Vivid palette's red so its swatch shows as chosen.
    pub fn default_for(tool: crate::markup::Tool, shot: &Screenshot) -> ToolStyle {
        let vivid = &crate::markup::Palettes::ALL[0].colors;
        let (colour, thickness) = shot.global_colour_and_thickness();
        match tool {
            crate::markup::Tool::Marker => ToolStyle {
                color_argb: vivid[3].to_argb(),
                thickness: 16.0,
            },
            crate::markup::Tool::Highlight => ToolStyle {
                color_argb: crate::markup::MarkLook::default().color.to_argb(),
                thickness,
            },
            _ => ToolStyle {
                color_argb: colour.unwrap_or(vivid[0]).to_argb(),
                thickness,
            },
        }
    }
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            copy_and_edit: false,
            auto_copy: false,
            close_after_copy: true,
            resizable_selection: true,
            confirm_on_close: false,
            scroll_after_capture: AfterCapture3::CopyAndEdit.name().to_owned(),
            switch_key: SwitchKey::Shift.name(),
            qr_switch_key: SwitchKey::Ctrl.name(),
            scroll_switch_key: SwitchKey::Shift.name(),
            open_qr_links: false,
            capture_cursor: false,
            capture_mode: "Auto".to_owned(),
            output_frame: OutputFrame::None.name().to_owned(),
            keep_recent: true,
            file_name_pattern: crate::file_name::DEFAULT_PATTERN.to_owned(),
            file_name_custom: String::new(),
            pixelate_block: 10,
            marker_opacity: 200,
            magnify_zoom: 2,
            text_size_px: crate::markup::text::DEFAULT_PX,
            palette_index: 0,
            tool_styles: std::collections::BTreeMap::new(),
            step_look: None,
            highlight_style: crate::markup::MarkStyle::default(),
            last_tool: String::new(),
        }
    }
}

impl CaptureSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// User-configured capture and recording destination folder preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct WriteFolder {
    pub save_directory: String,
    pub recordings_directory: String,
}

impl WriteFolder {
    pub fn is_default(&self) -> bool {
        self.save_directory.is_empty() && self.recordings_directory.is_empty()
    }

    /// Pairs the configured save directory with a runtime fallback for lazy write-time resolution.
    pub fn save_target(&self, fallback: std::path::PathBuf) -> crate::save::WriteFolder {
        crate::save::WriteFolder {
            setting: self.save_directory.clone(),
            fallback,
        }
    }

    /// Pairs the configured recordings directory with a runtime fallback for lazy write-time resolution.
    pub fn recordings_target(&self, fallback: std::path::PathBuf) -> crate::save::WriteFolder {
        crate::save::WriteFolder {
            setting: self.recordings_directory.clone(),
            fallback,
        }
    }
}

/// Recording container/output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordFormat {
    Mp4,
    Mkv,
    Gif,
}

impl RecordFormat {
    pub const ALL: [RecordFormat; 3] = [RecordFormat::Mp4, RecordFormat::Mkv, RecordFormat::Gif];

    pub fn extension(self) -> &'static str {
        match self {
            RecordFormat::Mp4 => "mp4",
            RecordFormat::Mkv => "mkv",
            RecordFormat::Gif => "gif",
        }
    }
}

/// Which desktop area a recording covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordArea {
    Monitor,
    All,
}

impl RecordArea {
    pub const ALL: [RecordArea; 2] = [RecordArea::Monitor, RecordArea::All];

    pub fn parse(s: &str) -> RecordArea {
        RecordArea::ALL
            .into_iter()
            .find(|a| a.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(RecordArea::Monitor)
    }

    pub fn name(self) -> &'static str {
        match self {
            RecordArea::Monitor => "Monitor",
            RecordArea::All => "All",
        }
    }
}

/// Recording downscale preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordSize {
    Source,
    P1440,
    P1080,
    P720,
}

impl RecordSize {
    pub const ALL: [RecordSize; 4] = [
        RecordSize::Source,
        RecordSize::P1440,
        RecordSize::P1080,
        RecordSize::P720,
    ];

    pub fn parse(s: &str) -> RecordSize {
        RecordSize::ALL
            .into_iter()
            .find(|z| z.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(RecordSize::Source)
    }

    pub fn name(self) -> &'static str {
        match self {
            RecordSize::Source => "Source",
            RecordSize::P1440 => "1440",
            RecordSize::P1080 => "1080",
            RecordSize::P720 => "720",
        }
    }

    pub fn short_side(self) -> Option<u32> {
        match self {
            RecordSize::Source => None,
            RecordSize::P1440 => Some(1440),
            RecordSize::P1080 => Some(1080),
            RecordSize::P720 => Some(720),
        }
    }
}

/// Encoding quality preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordQuality {
    High,
    Balanced,
    Small,
}

impl RecordQuality {
    pub const ALL: [RecordQuality; 3] = [
        RecordQuality::High,
        RecordQuality::Balanced,
        RecordQuality::Small,
    ];

    pub fn parse(s: &str) -> RecordQuality {
        RecordQuality::ALL
            .into_iter()
            .find(|q| q.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(RecordQuality::Balanced)
    }

    pub fn name(self) -> &'static str {
        match self {
            RecordQuality::High => "High",
            RecordQuality::Balanced => "Balanced",
            RecordQuality::Small => "Small",
        }
    }
}

/// Preferred hardware/software video encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordEncoder {
    Auto,
    Gpu,
    Cpu,
}

impl RecordEncoder {
    pub const ALL: [RecordEncoder; 3] = [
        RecordEncoder::Auto,
        RecordEncoder::Gpu,
        RecordEncoder::Cpu,
    ];

    pub fn parse(s: &str) -> RecordEncoder {
        RecordEncoder::ALL
            .into_iter()
            .find(|e| e.name().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(RecordEncoder::Auto)
    }

    pub fn name(self) -> &'static str {
        match self {
            RecordEncoder::Auto => "Auto",
            RecordEncoder::Gpu => "Gpu",
            RecordEncoder::Cpu => "Cpu",
        }
    }
}

/// Screen recording configuration stored inside `Screenshot::record`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RecordSettings {
    pub area: String,
    pub fps: u32,
    pub size: String,
    pub quality: String,
    pub encoder: String,
    pub format: String,
    pub container: String,
    pub sound: String,
    pub gif_fps: u32,
    pub gif_width: u32,
    pub mic_id: String,
    pub mic_name: String,
    pub separate_tracks: bool,
    pub audio_kbps: u32,
    pub countdown_seconds: u32,
    pub show_clicks: bool,
    pub show_cursor: bool,
    pub hotkey_follows_sound: bool,
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self {
            area: RecordArea::Monitor.name().to_owned(),
            fps: 60,
            size: RecordSize::Source.name().to_owned(),
            quality: RecordQuality::Balanced.name().to_owned(),
            encoder: RecordEncoder::Auto.name().to_owned(),
            format: "MP4".to_owned(),
            container: "MP4".to_owned(),
            sound: "None".to_owned(),
            gif_fps: 15,
            gif_width: 1280,
            mic_id: String::new(),
            mic_name: String::new(),
            separate_tracks: false,
            audio_kbps: 160,
            countdown_seconds: 0,
            show_clicks: false,
            show_cursor: true,
            hotkey_follows_sound: true,
        }
    }
}

impl RecordSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn resolved_format(&self) -> RecordFormat {
        if self.format.trim().eq_ignore_ascii_case("GIF") {
            return RecordFormat::Gif;
        }
        if self.container.trim().eq_ignore_ascii_case("MKV") {
            RecordFormat::Mkv
        } else {
            RecordFormat::Mp4
        }
    }

    pub fn resolved_area(&self) -> RecordArea {
        RecordArea::parse(&self.area)
    }

    pub fn resolved_size(&self) -> RecordSize {
        RecordSize::parse(&self.size)
    }

    pub fn resolved_quality(&self) -> RecordQuality {
        RecordQuality::parse(&self.quality)
    }

    pub fn resolved_encoder(&self) -> RecordEncoder {
        RecordEncoder::parse(&self.encoder)
    }

    pub fn clamp(&mut self) {
        self.fps = if self.fps.abs_diff(30) <= self.fps.abs_diff(60) {
            30
        } else {
            60
        };
        self.gif_fps = [10u32, 15, 20]
            .into_iter()
            .min_by_key(|c| c.abs_diff(self.gif_fps))
            .unwrap_or(15);
        self.gif_width = [0u32, 640, 960, 1280]
            .into_iter()
            .min_by_key(|c| c.abs_diff(self.gif_width))
            .unwrap_or(1280);
        self.audio_kbps = [128u32, 160, 256]
            .into_iter()
            .min_by_key(|c| c.abs_diff(self.audio_kbps))
            .unwrap_or(160);
        self.countdown_seconds = [0u32, 3, 5]
            .into_iter()
            .min_by_key(|c| c.abs_diff(self.countdown_seconds))
            .unwrap_or(0);
    }
}

/// Optional extended capture and recording hotkeys nested inside `Screenshot`.
/// Every shortcut defaults to empty `""` (unbound) so nothing registers unintended
/// system-wide keys on existing or fresh installs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ShotHotkeys {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub record: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub qr: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scroll: String,
}

impl ShotHotkeys {
    pub fn is_default(&self) -> bool {
        self.record.is_empty()
            && self.last_region.is_empty()
            && self.text.is_empty()
            && self.qr.is_empty()
            && self.scroll.is_empty()
    }
}

/// Reading what a browser remembers.
///
/// History and bookmarks of every detected browser are on by default (D217 c, Brandon's "On
/// by default"), and one switch away in Settings for anybody who would rather not. Nothing
/// read leaves the machine: the copies live in Flashrail's own data folder and are swept when
/// their profile goes. A file written before this default was on is given it once, unless the
/// person had chosen the section's switches ([`MIGRATIONS`], level 4).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Browsers {
    pub enabled: bool,
    /// Pages that were visited.
    pub history: bool,
    /// Pages that were saved, which is the smaller and more deliberate set.
    pub bookmarks: bool,
    /// Results requested per query.
    pub max_results: u32,
    /// Tabs that are open right now, read through UI Automation.
    ///
    /// Its own switch rather than a part of `enabled`, because it is a
    /// different act: `enabled` copies and reads files a browser wrote about
    /// where somebody has been, and this asks a running browser what is on its
    /// screen. Somebody can reasonably want either one without the other.
    pub tabs: bool,
    /// Whether the tab list includes Firefox and the browsers built on it.
    ///
    /// **The only setting in Flashrail that exists because of a cost inside
    /// somebody else's program.** Chromium exposes its own window to
    /// accessibility whether or not anybody looks. Firefox does not: it keeps
    /// its accessibility engine switched off until a client asks, the asking
    /// is unavoidable, and it stays on until that browser is restarted.
    /// Measured on this machine, reading Zen's tabs once cost that browser
    /// about **10 MB in the window's process and 85 MB across its content
    /// processes**, and the first read took 374 ms against 54 ms for every
    /// read after it.
    ///
    /// On by default once tabs are on at all, because somebody who turned this
    /// feature on wants their own browser in it, and off is here for somebody
    /// who reads that paragraph and would rather not.
    pub tabs_firefox: bool,
}

impl Default for Browsers {
    fn default() -> Self {
        Self {
            enabled: true,
            history: true,
            bookmarks: true,
            max_results: 6,
            tabs: false,
            tabs_firefox: true,
        }
    }
}

/// The extension store.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Store {
    /// Only offer extensions that say they run on Windows.
    ///
    /// Raycast ships for macOS and for Windows, and its store is one index for
    /// both. The ones that name macOS and not Windows never reach the
    /// catalogue at all. This decides what happens to the third group: the
    /// 1,300 that name nothing because they were published before the field
    /// existed. On, they are hidden and counted; off, they are shown and
    /// marked.
    pub windows_only: bool,
    /// A GitHub token, to be allowed more requests per hour.
    ///
    /// Optional and empty by default. GitHub answers sixty requests an hour to
    /// an address that does not identify itself, and one install spends about
    /// three of them. That is enough for anybody installing extensions one at
    /// a time and not enough on a shared address where something else has
    /// already spent them.
    ///
    /// **Sealed**, so it is encrypted on its way to disk rather than sitting in
    /// the settings file in plain text. Its path is in `SEALED` and a test
    /// refuses a sealed path that names no real field.
    pub github_token: Option<String>,
    /// Whether to notice that an installed extension is behind.
    ///
    /// On. It costs one request per installed extension, at most once every
    /// six hours, on a summon, and nothing at all on a machine with nothing
    /// installed from the store. There is no timer: see
    /// [`crate::store::updates`] for why the summon is the substitute for one.
    ///
    /// Off means the row never appears and no request is ever made. It does not
    /// mean the store stops saying what is out of date, because that is read
    /// out of a catalogue somebody opened the store to fetch.
    pub check_updates: bool,
    /// Whether to apply them without being asked.
    ///
    /// **Off**, and the reason is not timidity about the network. Applying an
    /// update runs npm and a bundler, which is tens of seconds of subprocess
    /// and tens of megabytes of temporary disk per extension, and doing that
    /// unattended is a thing somebody should choose rather than inherit.
    ///
    /// On, it still only applies updates that reach nothing new. A version that
    /// gained a capability stops and waits however this is set, because the
    /// screen that would have asked is the one thing an automatic update cannot
    /// answer on somebody's behalf.
    pub auto_update: bool,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            // On, because a store mostly full of things that will not run here
            // is a worse store than a smaller one that works.
            windows_only: true,
            github_token: None,
            check_updates: true,
            auto_update: false,
        }
    }
}

impl Default for FileSearch {
    fn default() -> Self {
        Self {
            enabled: true,
            max_results: 20,
            match_path: false,
            match_case: false,
            regex: false,
            only_in: Vec::new(),
            roots: Vec::new(),
            excluded_folders: default_excluded_folders(),
            default_exclusions_given: EXCLUDED_BY_DEFAULT
                .iter()
                .map(|folder| (*folder).to_string())
                .collect(),
            index: true,
            follow_ignore_rules: true,
            skip_junk_folders: true,
            skip_hidden: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub general: General,
    /// Dictation lives here rather than in its own file so one save writes
    /// everything, and so the hook can be armed from the same load that sets
    /// up the summon shortcut.
    pub dictation: crate::dictation::models::DictationSettings,
    /// How text is read aloud.
    #[serde(default)]
    pub tts: crate::tts::TtsSettings,
    /// The widgets and what is pinned.
    #[serde(default)]
    pub widgets: Widgets,
    pub hotkey: Hotkey,
    pub clipboard: ClipboardHistory,
    pub snippets: Snippets,
    /// Double-tapping a modifier to reach the launcher.
    #[serde(default)]
    pub taps: Taps,
    /// Who answers when you ask something.
    #[serde(default)]
    pub ai: Ai,
    pub appearance: Appearance,
    pub sources: Sources,
    pub files: FileSearch,
    pub browsers: Browsers,
    /// Browsing and installing extensions.
    #[serde(default)]
    pub store: Store,
    /// Read by builds before the fallback commands; the launcher's web searches are `search`'s.
    pub web_search: WebSearch,
    /// The fallback commands and the browser web searches open in.
    #[serde(default)]
    pub search: Search,
    pub screenshot: Screenshot,
    pub scripts: Scripts,
    pub hyper: HyperKey,
    /// Global shortcuts that run an action without showing the launcher.
    #[serde(
        default,
        deserialize_with = "crate::json_store::entries_that_can_be_read"
    )]
    pub bindings: Vec<crate::bindings::Binding>,
    /// Names the user has chosen for things in the index.
    ///
    /// The one piece of ranking information that is not a guess, which is why
    /// an exact alias match outranks every other kind of match. A list rather
    /// than a map so the order shown in settings is the order they were made.
    #[serde(
        default,
        deserialize_with = "crate::json_store::entries_that_can_be_read"
    )]
    pub aliases: Vec<crate::registry::Alias>,
    /// Which keys move around the launcher.
    #[serde(default)]
    pub navigation: crate::navigation::Navigation,
    /// Which chord runs which action, where it differs from the default.
    ///
    /// The sibling of `navigation`: that one is movement, this one is doing
    /// something to what is selected. Both hold only what was changed, so an
    /// action whose default is later reconsidered gets the new one.
    #[serde(default)]
    pub action_keys: crate::action_keys::Settings,
    /// Skin tone and what Enter does, for the emoji picker.
    #[serde(default)]
    pub emoji: crate::emoji::Settings,
    /// Whether Flashrail is recording anything at all.
    #[serde(default)]
    pub privacy: Privacy,
    /// MCP servers, and which of their tools appear in the action panel.
    ///
    /// Declarations only. Nothing here is a connection, a handle or a running
    /// process: see `crate::actions::mcp`.
    #[serde(default)]
    pub mcp: Mcp,
    /// Window positions of the person's own, each bindable to a key. See
    /// `crate::layouts`. Read one at a time so a damaged entry costs one
    /// layout rather than the file.
    #[serde(
        default,
        deserialize_with = "crate::json_store::entries_that_can_be_read"
    )]
    pub layouts: Vec<crate::layouts::Layout>,
}

/**
The MCP servers this person has set up.

**Everything here is a declaration and none of it is a connection.** A server
in this list costs a few strings in a file until somebody runs one of its
actions or presses Check in Settings, which is what lets `crate::actions::mcp`
build the action panel without asking anybody anything.

`json_store::entries_that_can_be_read` for the same reason `bindings` and
`aliases` use it: one server written by a newer Flashrail, or hand-edited into a
shape serde cannot read, must not take the rest of the list with it.
*/
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Mcp {
    #[serde(deserialize_with = "crate::json_store::entries_that_can_be_read")]
    pub servers: Vec<McpServer>,
}

/**
One MCP server, as the person described it.

## Why the kinds are declared here rather than asked for

A server's tools carry a name, a description and a JSON schema, and none of
those say "this applies to a file in Flashrail". Working it out by asking would put
somebody else's process on the path of a keystroke; guessing it from a property
called `path` would be a rule that is wrong on the first server that calls it
`file`. So the person who set the server up says which of Flashrail's kinds each
tool applies to, in the same vocabulary an extension's `actionOn` uses.

## Why there is no environment

An MCP server often wants a key, and the obvious field for one would put it in
this file in the clear, where every backup and every sync takes a copy. Flashrail has
`secrets.rs` for exactly that and it is not wired to this yet, so rather than
ship the unsafe half, the field is absent: a server needing a secret is started
through a wrapper that holds it, the same way the person already runs it
outside Flashrail. `providers` above is the shape this would have to grow into.
*/
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpServer {
    /// What the person called it, and the middle of every id it contributes.
    pub name: String,
    /// The program to start.
    pub command: String,
    pub args: Vec<String>,
    /// Which of its tools appear in the action panel, and on what.
    pub actions: Vec<McpAction>,
}

/// One of a server's tools, as an action in the panel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpAction {
    /// The tool's own name, as the server lists it.
    pub tool: String,
    /// What the panel shows. The tool's name when this is blank.
    pub title: String,
    /// Flashrail's kinds, spelled the way `ObjectKind::named` reads them.
    pub acts_on: Vec<String>,
    /// The tool argument the thing being acted on is passed as.
    ///
    /// One property rather than a map, for the reason `ActionCtx::argument`
    /// gives: every tool worth a row in an action panel takes one thing, and a
    /// bag of named parameters would be a shape invented for a case that does
    /// not exist yet. Blank for a tool that takes nothing.
    pub argument: String,
}

/// Private mode.
///
/// Its own struct rather than a field on `General` because what it means is
/// "override three other settings", and a switch that overrides other settings
/// filed among them reads as one of them.
///
/// **It persists on purpose.** Everything it pauses is a thing that records,
/// and a mode that quietly switched itself back on the next time Flashrail started
/// would put somebody in the one state this exists to prevent: believing they
/// are private when they are not. The cost the other way is somebody
/// eventually wondering why their clipboard history is empty, and the row that
/// switched it on says so every time it is looked at.
///
/// See `privacy.rs` for what it actually stops and how.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Privacy {
    pub paused: bool,
}

impl Appearance {
    /// Launcher height for the configured row count.
    ///
    /// The default, nine rows, is Raycast for Windows' main window: 750 by 475
    /// at 96 dpi (2.13.1, its `GetWindowRect` and DWM frame bounds, which agree).
    /// Each row more or fewer moves it by a row.
    ///
    /// | part                             | px | token             |
    /// | -------------------------------- | -- | ----------------- |
    /// | search row                       | 60 | `--search-height` |
    /// | its hairline                     |  1 |                   |
    /// | the list's own padding           |  8 | `--space-1` x 2   |
    /// | chin                             | 40 | `--chin-height`   |
    /// | what Raycast's 475 leaves below  |  6 |                   |
    ///
    /// With the list's bottom padding those 6 pixels show the top 10 of a
    /// tenth row, which the list fades into the chin, so a longer list reads
    /// as one that goes on.
    pub fn window_height(&self) -> f64 {
        const CHROME: f64 = 115.0;
        /// Must equal `--row-height` in `src/lib/theme/theme.css`.
        ///
        /// Two sources of truth for one fact, because Rust sizes the window
        /// and cannot read CSS. `scripts/verify-source.mjs` reads both and
        /// fails if they drift, which is the only check that can: a Rust test
        /// asserting `CHROME + rows * ROW` only restates this formula and
        /// would pass for any pair of numbers.
        const ROW: f64 = 40.0;
        CHROME + f64::from(self.visible_rows.clamp(4, 16)) * ROW
    }
}

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("preferences.json")
}

/// How the file is kept. See `json_store` for what each part buys.
///
/// `Beside` rather than a wrapper, because this is the one Flashrail file people
/// genuinely open and edit, and pushing every section a level deeper under
/// `items` would cost them more than the version is worth here.
///
/// The two hooks are why preferences call `json_store` through its `_with`
/// variants: the credentials in the document are sealed on the way out and
/// unsealed on the way in, and both happen to the `Value` rather than to the
/// struct so that a key never exists in plain text on disk.
///
/// `version` is 1, which every build reads: a build reads a higher one as a file it cannot
/// read. How far the file is migrated is its `migrated` ([`MIGRATIONS`]). The builds from the
/// first migration until `migrated` existed wrote their level as the version, 2 and then 3, so
/// those two numbers are spent: a change an older build would misread raises this to 4.
pub(crate) const SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Beside,
    layout: crate::json_store::Layout::Readable,
    unreadable: crate::json_store::Unreadable::KeepAside,
    what: "preferences",
};

/// The changes a stored file takes on its way to the current shape, ordered by the level that
/// carries each. A later one joins the end at the next level.
pub(crate) const MIGRATIONS: crate::json_store::Migrations = crate::json_store::Migrations {
    list: &[
        crate::json_store::Migration {
            to: 2,
            what: "visibleRows 10 (the old default) is now 9, so the launcher opens at 750 x 475",
            apply: ten_rows_became_nine,
        },
        crate::json_store::Migration {
            to: 3,
            what: "the machine's own system folders join the default excluded folders",
            apply: machine_folders_given,
        },
        crate::json_store::Migration {
            to: 4,
            what: "browser history and bookmarks search is on by default, unless the person chose its switches",
            apply: browser_search_given,
        },
        crate::json_store::Migration {
            to: 5,
            what: "browser search and Ctrl with a digit are on in every file written before them",
            apply: browser_search_and_digits_on,
        },
        crate::json_store::Migration {
            to: 6,
            what: "the fallback commands replace the one web search row, keeping the engine or address chosen for it",
            apply: fallback_commands_given,
        },
        crate::json_store::Migration {
            to: 7,
            what: "the open bindings: a tap of the Windows key, beside the summon key the file named",
            apply: open_bindings_given,
        },
        crate::json_store::Migration {
            to: 8,
            what: "Apple's phone backup folders are no longer excluded by default",
            apply: phone_backups_searchable,
        },
    ],
    legacy: 3,
};

/// Level 7 (D293, D294): `hotkey.open` written into a file from before it, as the Windows-key tap
/// and the file's own summon key: `hotkey.summon` as it was, Alt+Space (the old default) when the
/// file names none, nothing beside the tap when it named an empty one. `summon` itself is taken
/// out, since nothing reads it now. A file with `open` keeps it, and a file with no `hotkey`
/// section reads the default, which is both.
///
/// A file whose double tap is the Windows key's (`taps.modifier` `"win"`) is not given the tap: a
/// tap that opens Flashrail sets that double tap aside (`tap_binding`), and the person chose it.
/// Its summon key alone is written, Alt+Space when it named none, a missing `hotkey` section
/// included.
fn open_bindings_given(payload: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    let win_double_tap = payload
        .get("taps")
        .and_then(|taps| taps.get("modifier"))
        .and_then(Value::as_str)
        == Some("win");
    if win_double_tap && payload.get("hotkey").is_none() {
        if let Some(document) = payload.as_object_mut() {
            document.insert("hotkey".to_string(), Value::Object(Default::default()));
        }
    }
    let Some(hotkey) = payload
        .get_mut("hotkey")
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    if hotkey.contains_key("open") {
        return hotkey.remove("summon").is_some();
    }
    let summon = match hotkey.remove("summon") {
        Some(Value::String(chord)) => chord.trim().to_string(),
        Some(_) | None => ALT_SPACE.to_string(),
    };
    let mut open = Vec::new();
    if !win_double_tap {
        open.push(Value::from(WINDOWS_KEY_TAP));
    }
    if !summon.is_empty() && !is_windows_key_tap(&summon) {
        open.push(Value::from(summon));
    }
    hotkey.insert("open".to_string(), Value::from(open));
    true
}

/// Level 6 (D235 b): `search.fallbacks` written into a file from before them, as the defaults
/// (Google, DuckDuckGo, Quick AI) with the one web search row's own choice first, always (CB3 M7):
/// an address of the person's own (`webSearch.customUrl`, named by its host), else the engine the
/// row searched with (the old default DuckDuckGo when the file names none or one unknown), then
/// the defaults without it. The row's on or off
/// is not carried: Flashrail was unshipped when the section replaced it, as at level 5. A file
/// with fallbacks of its own keeps them.
fn fallback_commands_given(payload: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    let Some(document) = payload.as_object_mut() else {
        return false;
    };
    if document
        .get("search")
        .and_then(|search| search.get("fallbacks"))
        .is_some()
    {
        return false;
    }
    let web = document.get("webSearch");
    let text = |key: &str| {
        web.and_then(|web| web.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let mut fallbacks: Vec<Value> = Vec::new();
    let own = text("customUrl");
    let engine = text("engine");
    if !own.is_empty() {
        fallbacks.push(serde_json::json!({
            "name": crate::websearch::host_of(&own),
            "url": own,
        }));
    } else {
        // The engine the row searched with, as the builds before read it: one they did not know,
        // or none, was their default, DuckDuckGo.
        fallbacks.push(Value::from(crate::websearch::engine(&engine).id));
    }
    let defaults: Vec<Value> = crate::websearch::DEFAULT_FALLBACKS
        .iter()
        .map(|id| Value::from(*id))
        .filter(|id| !fallbacks.contains(id))
        .collect();
    fallbacks.extend(defaults);
    let search = document
        .entry("search")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    match search.as_object_mut() {
        Some(search) => {
            search.insert("fallbacks".to_string(), Value::from(fallbacks));
        }
        // Not an object: the typed read gives it the defaults.
        None => return false,
    }
    true
}

/// Level 5 (D236 b): browser search and Ctrl with a digit turned on in a file written before
/// them, whatever it held. An off the person chose cannot be told from the old default in a file
/// written whole, and Flashrail was unshipped when these became the defaults, so only a
/// development file is given them; its owner switches them off again if he wants them off. A
/// section the file does not have reads as the default, on.
fn browser_search_and_digits_on(payload: &mut serde_json::Value) -> bool {
    let mut changed = false;
    for (section, key) in [("browsers", "enabled"), ("navigation", "numeric")] {
        let Some(held) = payload
            .get_mut(section)
            .and_then(serde_json::Value::as_object_mut)
        else {
            continue;
        };
        if held.get(key) != Some(&serde_json::Value::from(true)) {
            held.insert(key.to_string(), serde_json::Value::from(true));
            changed = true;
        }
    }
    changed
}

/// Level 4 (D217 c): browser search, off by default until now, is given to a file whose browser
/// section is as every earlier build wrote it untouched (`enabled` false, history and bookmarks
/// on, six results, tabs off, Firefox's tabs on, a missing key counting as that default).
///
/// **An explicit off is left alone**, as far as a file can tell one: the file is written whole,
/// so an off chosen with every other switch left as it was reads the same as one never chosen,
/// and is given the new default; a section with any switch changed is the person's and stays.
fn browser_search_given(payload: &mut serde_json::Value) -> bool {
    let Some(browsers) = payload
        .get_mut("browsers")
        .and_then(serde_json::Value::as_object_mut)
    else {
        // No section: the default, on, applies as it is read.
        return false;
    };
    let untouched = [
        ("enabled", serde_json::Value::from(false)),
        ("history", serde_json::Value::from(true)),
        ("bookmarks", serde_json::Value::from(true)),
        ("maxResults", serde_json::Value::from(6)),
        ("tabs", serde_json::Value::from(false)),
        ("tabsFirefox", serde_json::Value::from(true)),
    ];
    let as_written = untouched
        .iter()
        .all(|(key, default)| browsers.get(*key).is_none_or(|held| held == default));
    let chosen_keys = browsers
        .keys()
        .all(|key| untouched.iter().any(|(known, _)| known == key));
    if !as_written || !chosen_keys || browsers.get("enabled").is_none() {
        return false;
    }
    browsers.insert("enabled".to_string(), serde_json::Value::from(true));
    true
}

/// Level 8: [`NO_LONGER_DEFAULT`] leave the file's excluded folders, in any case, wherever it
/// holds them, since every earlier build wrote them as defaults. The record is left as it is: it
/// keeps them from being given again. A file with no `excludedFolders` already reads
/// [`default_excluded_folders`].
fn phone_backups_searchable(payload: &mut serde_json::Value) -> bool {
    let Some(excluded) = payload
        .get_mut("files")
        .and_then(|files| files.get_mut("excludedFolders"))
        .and_then(serde_json::Value::as_array_mut)
    else {
        return false;
    };
    let before = excluded.len();
    excluded.retain(|folder| {
        !folder.as_str().is_some_and(|folder| {
            NO_LONGER_DEFAULT
                .iter()
                .any(|gone| gone.eq_ignore_ascii_case(folder))
        })
    });
    excluded.len() != before
}

/// Schema 3: [`EXCLUDED_BY_DEFAULT`] past [`FIRST_DEFAULTS`] reach a file written before them.
fn machine_folders_given(payload: &mut serde_json::Value) -> bool {
    give_exclusions(payload, &EXCLUDED_BY_DEFAULT[FIRST_DEFAULTS..])
}

/// Gives a stored file the default exclusions in `newly` that it has not been given before, once.
///
/// What the file has been given is its `defaultExclusionsGiven`; with none, the first defaults,
/// which every file written before the record was given (its own list, or the defaults a missing
/// list meant). A default is added to the list unless that list already holds it
/// (any case) and is recorded either way, so a default taken off is never added again. A file
/// with no `excludedFolders` keeps meaning "the defaults" and only gets the record.
fn give_exclusions(payload: &mut serde_json::Value, newly: &[&str]) -> bool {
    let Some(files) = payload
        .get_mut("files")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return false;
    };
    let mut given: Vec<String> = match files.get("defaultExclusionsGiven") {
        Some(listed) => listed
            .as_array()
            .map(|listed| {
                listed
                    .iter()
                    .filter_map(|folder| folder.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        None => EXCLUDED_BY_DEFAULT[..FIRST_DEFAULTS]
            .iter()
            .map(|folder| (*folder).to_string())
            .collect(),
    };
    let mut changed = false;
    let mut excluded = files
        .get("excludedFolders")
        .and_then(serde_json::Value::as_array)
        .cloned();
    for folder in newly {
        if given.iter().any(|known| known.eq_ignore_ascii_case(folder)) {
            continue;
        }
        given.push((*folder).to_string());
        changed = true;
        if let Some(excluded) = excluded.as_mut() {
            let held = excluded.iter().any(|known| {
                known
                    .as_str()
                    .is_some_and(|known| known.eq_ignore_ascii_case(folder))
            });
            if !held {
                excluded.push(serde_json::Value::from(*folder));
            }
        }
    }
    if !changed {
        return false;
    }
    if let Some(excluded) = excluded {
        files.insert(
            "excludedFolders".to_string(),
            serde_json::Value::Array(excluded),
        );
    }
    files.insert(
        "defaultExclusionsGiven".to_string(),
        serde_json::Value::from(given),
    );
    true
}

/// Schema 2: the default launcher went from ten rows to nine, and the file is written whole,
/// so every file written before holds the old default as if it were chosen. A stored 10 is
/// moved to 9 once; any other count is the person's and stays.
fn ten_rows_became_nine(payload: &mut serde_json::Value) -> bool {
    let Some(rows) = payload
        .get_mut("appearance")
        .and_then(|appearance| appearance.get_mut("visibleRows"))
    else {
        return false;
    };
    if rows.as_u64() != Some(10) {
        return false;
    }
    *rows = serde_json::Value::from(9);
    true
}

impl Preferences {
    /// Reads preferences, falling back to defaults.
    ///
    /// A malformed file is replaced by defaults rather than refused: a
    /// launcher that will not start because one setting is unparseable is
    /// worse than one that forgets a preference. It is kept aside first, so
    /// the next settings change cannot write the defaults over every setting
    /// and every sealed key with no way back.
    ///
    /// A file this build migrated is written back as it is read; a file from a newer build is
    /// left as it is ([`Preferences::read`] says so, and the app refuses its saves).
    pub fn load(path: &Path) -> Self {
        Self::read(path).value
    }

    /// [`Preferences::load`], with how far the file is migrated and whether it may be saved over.
    pub fn read(path: &Path) -> crate::json_store::Loaded<Self> {
        let mut loaded: crate::json_store::Loaded<Self> =
            crate::json_store::load_migrating(path, &SCHEMA, &MIGRATIONS, unseal_secrets);
        loaded.value.widgets.repair_row();
        loaded
    }

    /// Writes preferences immediately, as migrated as this build takes a file.
    ///
    /// Not debounced. A debounced write has to be flushed on shutdown or the
    /// last change is lost, and that flush is the part that gets forgotten.
    /// These are written on a settings change, which is rare enough that the
    /// cost does not matter.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        self.save_migrated(path, MIGRATIONS.latest())
    }

    /// Writes preferences stamped `migrated`: what the app's state read
    /// ([`crate::json_store::Loaded::migrated`]), so a later build's higher number is kept.
    pub(crate) fn save_migrated(&self, path: &Path, migrated: u32) -> std::io::Result<()> {
        crate::json_store::save_migrated_with(path, self, &SCHEMA, migrated, seal_secrets)
    }
}

impl Sources {
    /// The switches that decide what a scan goes and looks at.
    ///
    /// `excluded` and `hidden` are deliberately not here. They are read on
    /// every query, so a word added to either takes effect on the next
    /// keystroke and asking the machine to scan itself again for them would
    /// be a minute of work to change nothing.
    fn scanned(&self) -> ([bool; 8], &[String]) {
        (
            [
                self.shortcuts,
                self.packaged_apps,
                self.app_paths,
                self.installed_programs,
                self.path_executables,
                self.winget_links,
                self.windows_settings,
                self.games,
            ],
            // Named folders belong here rather than beside `excluded`. A word
            // added to `excluded` is applied on the next keystroke, but a
            // folder is somewhere that has to be walked before anything in it
            // can be found, so adding one is a scan.
            &self.folders,
        )
    }
}

/// What a save changed that somebody has to go and redo.
///
/// Three settings used to be read once and then never again: the source
/// switches gate a scan, the script folders are walked when they change, and
/// the indexed roots decide what the file index holds. Turning one on left the
/// panel saying it was on and the index saying it was not, with nothing but a
/// restart or the Rebuild button in between, and the Sources panel said in so
/// many words that the change had already happened.
///
/// A plain comparison, apart from the command that acts on it, so the rule
/// "this setting is one the index has to be told about" can be read in one
/// place and tested without an application.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Redo {
    /// The switches that gate the scan changed, so the sources are read again.
    pub sources: bool,
    /// Script scanning changed, so the folders are walked again.
    pub scripts: bool,
    /// The folders the file index covers, or the folders it leaves out, changed. `Some`
    /// carries the new scope, because the rebuild and the watcher both need it and resolving
    /// the default twice could disagree.
    pub file_roots: Option<crate::catalog::Scope>,
}

impl Redo {
    /// What has to happen for the new preferences to be true.
    ///
    /// The file index's scope is compared as the preference's text first and resolved against
    /// the disk only when that differs, so a save that changes something else (an appearance
    /// slider) asks nothing of the disk; [`Redo::asks_the_disk`] says when it will.
    pub fn between(previous: &Preferences, next: &Preferences) -> Self {
        Self {
            sources: previous.sources.scanned() != next.sources.scanned(),
            // The timeout is read when a script is run, so changing it is not
            // a reason to walk the folders again.
            scripts: previous.scripts.enabled != next.scripts.enabled
                || previous.scripts.folders != next.scripts.folders,
            file_roots: Self::asks_the_disk(previous, next).then(|| next.files.indexed_scope()),
        }
    }

    /// Whether [`Redo::between`] resolves the file index's scope against the disk: only when
    /// indexing is switched, or the roots or the excluded folders are written differently.
    pub fn asks_the_disk(previous: &Preferences, next: &Preferences) -> bool {
        previous.files.scope_text_differs(&next.files)
    }

    /// Whether anything at all has to be redone.
    pub fn is_empty(&self) -> bool {
        !self.sources && !self.scripts && self.file_roots.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sensible() {
        let p = Preferences::default();
        assert_eq!(p.hotkey.open, ["Win", "Alt+Space"]);
        assert_eq!(p.hotkey.switcher, "Ctrl+Alt+W");
        assert!(
            !p.hotkey.opens_with(&p.hotkey.switcher),
            "two keys that mean different things cannot start out the same"
        );
        assert!(p.sources.shortcuts);
        assert!(p.files.enabled);
    }

    /// A fresh launcher is Raycast for Windows' main window, 750 by 475, and a row more or
    /// fewer moves it by a row's 40.
    #[test]
    fn the_default_launcher_is_raycasts_750_by_475() {
        let mut appearance = Appearance::default();
        assert_eq!(
            (appearance.window_width, appearance.window_height()),
            (750, 475.0)
        );
        appearance.visible_rows = 10;
        assert_eq!(appearance.window_height(), 515.0);
        appearance.visible_rows = 6;
        assert_eq!(appearance.window_height(), 355.0);
    }

    /// The window mode and the compact bar's favorites are written as Raycast names them and
    /// read back; a file with neither, or with a mode this build does not know, is expanded.
    #[test]
    fn the_window_mode_is_written_and_read_back() {
        let mut prefs = Preferences::default();
        assert_eq!(prefs.appearance.window_mode, WindowMode::Expanded);
        assert!(!prefs.appearance.compact_favorites);
        prefs.appearance.window_mode = WindowMode::Compact;
        prefs.appearance.compact_favorites = true;
        let json = serde_json::to_string(&prefs).expect("serialises");
        assert!(json.contains("\"windowMode\":\"compact\""), "{json}");
        assert!(json.contains("\"compactFavorites\":true"), "{json}");
        let back: Preferences = serde_json::from_str(&json).expect("parses");
        assert_eq!(back.appearance.window_mode, WindowMode::Compact);
        assert!(back.appearance.compact_favorites);

        let old: Preferences =
            serde_json::from_str(r#"{"appearance":{"visibleRows":7}}"#).expect("parses");
        assert_eq!(old.appearance.window_mode, WindowMode::Expanded);
        let odd: Preferences =
            serde_json::from_str(r#"{"appearance":{"windowMode":"floating","visibleRows":7}}"#)
                .expect("parses");
        assert_eq!(odd.appearance.window_mode, WindowMode::Expanded);
        assert_eq!(
            odd.appearance.visible_rows, 7,
            "the rest of the section is kept"
        );
    }

    /// A file written at schema 1 with the old default of ten rows opens at nine and is
    /// written at the new schema; a count the person chose stays; a file already at the
    /// new schema is not touched again, a ten in it being a choice.
    #[test]
    fn a_stored_ten_rows_becomes_nine_once() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        let write = |version: u32, rows: u32| {
            std::fs::write(
                &file,
                format!(r#"{{"version":{version},"appearance":{{"visibleRows":{rows}}}}}"#),
            )
            .expect("writes");
        };

        write(1, 10);
        let moved = Preferences::load(&file);
        assert_eq!(moved.appearance.visible_rows, 9);
        assert_eq!(moved.appearance.window_height(), 475.0);
        moved.save(&file).expect("saves");
        let text = std::fs::read_to_string(&file).expect("reads");
        let saved: serde_json::Value = serde_json::from_str(&text).expect("parses");
        assert_eq!(saved["version"], SCHEMA.version, "written at the new schema");
        assert_eq!(saved["appearance"]["visibleRows"], 9);

        write(1, 7);
        assert_eq!(Preferences::load(&file).appearance.visible_rows, 7);

        // No version at all is version zero: older than the change, so it moves too.
        std::fs::write(&file, r#"{"appearance":{"visibleRows":10}}"#).expect("writes");
        assert_eq!(Preferences::load(&file).appearance.visible_rows, 9);

        write(2, 10);
        assert_eq!(
            Preferences::load(&file).appearance.visible_rows,
            10,
            "a file already migrated is not touched again"
        );
        // The migrated file, loaded a second time, stays where the first load left it.
        let again = Preferences::load(&file);
        again.save(&file).expect("saves");
        assert_eq!(Preferences::load(&file).appearance.visible_rows, 10);
    }

    /// **Level 4 gives browser search to an untouched section** (D217 c), the step alone (level 5
    /// follows it): a section as every earlier build wrote it untouched (whole, or with keys
    /// missing) is turned on; one with any switch changed (tabs on, a count of its own, bookmarks
    /// off) is left as it is; no section is nothing to change.
    #[test]
    fn level_four_gives_browser_search_to_an_untouched_section() {
        let step = |browsers: serde_json::Value| {
            let mut payload = serde_json::json!({ "browsers": browsers });
            let changed = browser_search_given(&mut payload);
            (changed, payload["browsers"]["enabled"].clone())
        };
        let untouched = serde_json::json!({
            "enabled": false, "history": true, "bookmarks": true,
            "maxResults": 6, "tabs": false, "tabsFirefox": true,
        });
        assert_eq!(step(untouched.clone()), (true, serde_json::json!(true)));
        assert_eq!(
            step(serde_json::json!({"enabled": false})),
            (true, serde_json::json!(true)),
            "an untouched section with keys missing was not given it"
        );
        for (key, chosen) in [
            ("tabs", serde_json::json!(true)),
            ("maxResults", serde_json::json!(9)),
            ("bookmarks", serde_json::json!(false)),
        ] {
            let mut browsers = untouched.clone();
            browsers[key] = chosen;
            assert_eq!(
                step(browsers),
                (false, serde_json::json!(false)),
                "an off chosen beside {key} was turned on at level 4"
            );
        }
        assert!(!browser_search_given(&mut serde_json::json!({})));
    }

    /// **Every file written before level 5 has browser search and Ctrl with a digit on** (D236
    /// b): files at levels 3 and 4, browser search off (beside switches of their own too) and
    /// digits off, read with both on and are written back stamped 5; a file with neither section
    /// reads both on; and a file at level 5 holding both off keeps them off.
    #[test]
    fn browser_search_and_digits_are_on_in_every_earlier_file() {
        assert!(Preferences::default().browsers.enabled);
        assert!(Preferences::default().navigation.numeric);
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        let read = |text: serde_json::Value| {
            std::fs::write(&file, text.to_string()).expect("writes");
            let read = Preferences::read(&file);
            assert_eq!(read.migrated, MIGRATIONS.latest(), "{text}");
            (
                read.value.browsers.enabled,
                read.value.navigation.numeric,
                written(&file),
            )
        };
        let off = serde_json::json!({ "enabled": false, "tabs": true, "maxResults": 9 });
        let digits_off = serde_json::json!({ "numeric": false });
        for level in [3, 4] {
            let (search, digits, on_disk) = read(serde_json::json!({
                "version": 1, "migrated": level, "browsers": off, "navigation": digits_off,
            }));
            assert!(
                search && digits,
                "level {level}: search {search}, digits {digits}"
            );
            assert_eq!(
                on_disk["browsers"]["enabled"], true,
                "level {level}: not written back"
            );
            assert_eq!(on_disk["navigation"]["numeric"], true, "level {level}");
            assert_eq!(
                on_disk["browsers"]["maxResults"], 9,
                "level {level}: a switch was lost"
            );
            assert_eq!(on_disk["migrated"], MIGRATIONS.latest(), "level {level}");
        }
        let (search, digits, _) = read(serde_json::json!({"version": 1, "migrated": 4}));
        assert!(search && digits, "no sections read off");
        let (search, digits, _) = read(serde_json::json!({
            "version": 1, "migrated": 5, "browsers": off, "navigation": digits_off,
        }));
        assert!(
            !search && !digits,
            "an off written at level 5 was turned on"
        );
    }

    /// **Every file written before level 6 is given the fallback commands** (D235 b): Google,
    /// DuckDuckGo and Quick AI, with the one web search row's own choice first when it was none
    /// of those (an address of one's own, named by its host, over an engine); a file at level 5
    /// with no web search section reads the defaults; one at level 6 keeps its own list, an empty
    /// one too; and the other `webSearch` keys stay for earlier builds.
    #[test]
    fn the_fallback_commands_are_given_to_every_earlier_file() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        let read = |text: serde_json::Value| {
            std::fs::write(&file, text.to_string()).expect("writes");
            let read = Preferences::read(&file);
            assert_eq!(read.migrated, MIGRATIONS.latest(), "{text}");
            (read.value.search.fallbacks, written(&file))
        };
        let ids = |list: &[&str]| -> Vec<Fallback> {
            list.iter()
                .map(|id| Fallback::BuiltIn((*id).into()))
                .collect()
        };
        let (given, on_disk) = read(serde_json::json!({
            "version": 1, "migrated": 5,
            "webSearch": { "enabled": false, "engine": "duckduckgo", "customUrl": "" },
        }));
        // The old default kept first (CB3 M7): what the row searched with before.
        assert_eq!(given, ids(&["duckduckgo", "google", "quickAi"]));
        assert_eq!(
            on_disk["search"]["fallbacks"],
            serde_json::json!(["duckduckgo", "google", "quickAi"]),
            "not written back"
        );
        assert_eq!(
            on_disk["webSearch"]["enabled"], false,
            "a key earlier builds read was lost"
        );
        let (given, _) = read(serde_json::json!({
            "version": 1, "migrated": 5, "webSearch": { "engine": "bing" },
        }));
        assert_eq!(given, ids(&["bing", "google", "duckduckgo", "quickAi"]));
        let (given, _) = read(serde_json::json!({
            "version": 1, "migrated": 4,
            "webSearch": { "engine": "bing", "customUrl": " https://kagi.com/search?q={query} " },
        }));
        let mut wanted = vec![Fallback::Own {
            name: "kagi.com".into(),
            url: "https://kagi.com/search?q={query}".into(),
        }];
        wanted.extend(ids(&["google", "duckduckgo", "quickAi"]));
        assert_eq!(given, wanted);
        let (given, _) = read(serde_json::json!({
            "version": 1, "migrated": 5, "webSearch": { "engine": "google" },
        }));
        assert_eq!(given, ids(&["google", "duckduckgo", "quickAi"]));
        // No row's engine, or one the builds before did not know: their default, DuckDuckGo.
        for file in [
            serde_json::json!({"version": 1, "migrated": 5}),
            serde_json::json!({"version": 1, "migrated": 5, "webSearch": { "engine": "gone" }}),
        ] {
            let (given, _) = read(file);
            assert_eq!(given, ids(&["duckduckgo", "google", "quickAi"]));
        }
        let (given, _) = read(serde_json::json!({
            "version": 1, "migrated": 6, "webSearch": { "engine": "bing" },
            "search": { "fallbacks": [] },
        }));
        assert!(
            given.is_empty(),
            "a list of one's own was given the defaults"
        );
    }

    /// Migrations are an ordered list a later change joins at the end, ascending. The version
    /// stays one every build reads, or skips the levels earlier builds wrote as versions.
    #[test]
    fn the_migrations_are_ordered_and_the_version_is_one_every_build_reads() {
        let levels: Vec<u32> = MIGRATIONS.list.iter().map(|m| m.to).collect();
        assert!(
            levels.windows(2).all(|pair| pair[0] < pair[1]),
            "{levels:?}"
        );
        assert_eq!(MIGRATIONS.latest(), 8);
        assert!(
            SCHEMA.version == 1 || SCHEMA.version > MIGRATIONS.legacy,
            "version {} is a number an earlier build wrote as a migration level",
            SCHEMA.version
        );
    }

    /// What the file says, read without saving anything.
    fn written(file: &std::path::Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(file).expect("reads")).expect("parses")
    }

    /// A migration is in the file the moment it runs: a version-2 file, read and never saved,
    /// holds the machine folders, the record of them and the stamps every build reads; a
    /// version-1 file's ten rows are nine on disk. Read a second time, neither file changes.
    #[test]
    fn a_migration_is_on_disk_as_soon_as_it_runs() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        std::fs::write(
            &file,
            r#"{"version":2,"files":{"excludedFolders":["D:\\Mine"]},"appearance":{"visibleRows":10}}"#,
        )
        .expect("writes");

        let read = Preferences::load(&file);
        let on_disk = written(&file);
        assert_eq!(
            (on_disk["version"].clone(), on_disk["migrated"].clone()),
            (1.into(), MIGRATIONS.latest().into())
        );
        let mut want = vec![r"D:\Mine".to_string()];
        want.extend(
            EXCLUDED_BY_DEFAULT[FIRST_DEFAULTS..]
                .iter()
                .map(|f| (*f).to_string()),
        );
        assert_eq!(on_disk["files"]["excludedFolders"], serde_json::json!(want));
        assert_eq!(
            on_disk["files"]["defaultExclusionsGiven"],
            serde_json::json!(EXCLUDED_BY_DEFAULT)
        );
        assert_eq!(
            on_disk["appearance"]["visibleRows"], 10,
            "a version-2 ten is a choice"
        );
        assert_eq!(
            read.files.excluded_folders, want,
            "the app runs with what the file says"
        );

        let text = std::fs::read_to_string(&file).expect("reads");
        Preferences::load(&file);
        assert_eq!(
            std::fs::read_to_string(&file).expect("reads"),
            text,
            "migrated twice"
        );

        std::fs::write(&file, r#"{"version":1,"appearance":{"visibleRows":10}}"#).expect("writes");
        Preferences::load(&file);
        assert_eq!(written(&file)["appearance"]["visibleRows"], 9);
        let text = std::fs::read_to_string(&file).expect("reads");
        Preferences::load(&file);
        assert_eq!(
            std::fs::read_to_string(&file).expect("reads"),
            text,
            "migrated twice"
        );
    }

    /// A file each build so far wrote, version 1, 2 or 3, reads and is written back at the
    /// version every build reads, with a sealed key exactly as it was, even one this account
    /// cannot open.
    #[test]
    fn a_version_one_two_or_three_file_reads_and_is_stamped_for_every_build() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        let sealed = "dpapi:v1:bm90IGEgYmxvYiB0aGlzIGFjY291bnQgc2VhbGVk";
        for (version, rows) in [(1, 9), (2, 10), (3, 10)] {
            let given = if version == 3 {
                serde_json::json!(EXCLUDED_BY_DEFAULT)
            } else {
                serde_json::Value::Null
            };
            let mut text = serde_json::json!({
                "version": version,
                "appearance": { "visibleRows": 10 },
                "store": { "githubToken": sealed },
                "files": { "excludedFolders": [r"D:\Mine"] },
            });
            if !given.is_null() {
                text["files"]["defaultExclusionsGiven"] = given;
            }
            std::fs::write(&file, text.to_string()).expect("writes");

            let read = Preferences::read(&file);
            assert_eq!(
                (read.migrated, read.refused.as_deref()),
                (MIGRATIONS.latest(), None),
                "version {version}"
            );
            assert_eq!(
                read.value.appearance.visible_rows, rows,
                "version {version}"
            );
            let on_disk = written(&file);
            assert_eq!(on_disk["version"], 1, "version {version}");
            assert_eq!(
                on_disk["migrated"],
                MIGRATIONS.latest(),
                "version {version}"
            );
            assert_eq!(
                on_disk["store"]["githubToken"], sealed,
                "version {version}: the key"
            );
            let machine = EXCLUDED_BY_DEFAULT[FIRST_DEFAULTS];
            let gained = on_disk["files"]["excludedFolders"]
                .as_array()
                .expect("a list")
                .iter()
                .any(|folder| folder == machine);
            assert_eq!(
                gained,
                version < 3,
                "version {version}: the machine folders"
            );
        }
    }

    /// A file from a later build than this one reads stays where it is, byte for byte, nothing
    /// put aside, and the read says nothing may be saved over it.
    #[test]
    fn a_file_from_a_future_version_is_left_as_it_is() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        let text = r#"{"version":4,"migrated":5,"store":{"githubToken":"dpapi:v1:a2VwdA=="},"appearance":{"visibleRows":6}}"#;
        std::fs::write(&file, text).expect("writes");

        let read = Preferences::read(&file);
        assert!(
            read.refused.is_some(),
            "a version-4 file was read as this build's"
        );
        assert_eq!(
            read.value.appearance.visible_rows,
            Preferences::default().appearance.visible_rows
        );
        assert_eq!(std::fs::read_to_string(&file).expect("still there"), text);
        assert!(
            !file.with_extension("json.broken").exists(),
            "it was put aside"
        );
    }

    /// A fresh preferences file holds every default, and has been given every one.
    #[test]
    fn a_fresh_file_has_the_machine_folders_excluded() {
        let fresh = Preferences::default();
        assert_eq!(fresh.files.excluded_folders, default_excluded_folders());
        assert_eq!(fresh.files.default_exclusions_given, EXCLUDED_BY_DEFAULT);
        assert_eq!(
            Preferences::load(&std::path::PathBuf::from(r"Z:\no\such\preferences.json"))
                .files
                .excluded_folders,
            default_excluded_folders()
        );
        let kin = [
            r"%SystemRoot%\WinSxS",
            r"%SystemRoot%\Installer",
            r"%SystemRoot%\assembly",
            r"%SystemRoot%\servicing",
            r"%SystemRoot%\SoftwareDistribution",
            r"%SystemDrive%\$Recycle.Bin",
            r"%SystemDrive%\System Volume Information",
            r"%SystemDrive%\Windows.old",
            r"%SystemDrive%\$Windows.~BT",
            r"%SystemDrive%\$Windows.~WS",
            r"%SystemDrive%\ESD",
            r"%SystemDrive%\$WinREAgent",
            r"%SystemDrive%\$SysReset",
            r"%SystemDrive%\$GetCurrent",
            r"%SystemDrive%\Windows10Upgrade",
        ];
        for folder in kin {
            assert!(
                fresh.files.excluded_folders.iter().any(|held| held == folder),
                "{folder} is not a default"
            );
        }
        assert_eq!(
            &EXCLUDED_BY_DEFAULT[..FIRST_DEFAULTS],
            &[
                r"%USERPROFILE%\Apple\MobileSync",
                r"%APPDATA%\Apple Computer\MobileSync",
                r"%USERPROFILE%\CrossDevice",
            ]
        );
    }

    /// A file written at schema 2 gains the machine folders once, after its own entries and in
    /// its own order; the schema it is written at is the new one.
    #[test]
    fn an_older_file_gains_the_machine_folders_once() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        std::fs::write(
            &file,
            r#"{"version":2,"files":{"excludedFolders":["D:\\Mine","%USERPROFILE%\\CrossDevice"]}}"#,
        )
        .expect("writes");
        let moved = Preferences::load(&file);
        let mut want = vec![
            r"D:\Mine".to_string(),
            r"%USERPROFILE%\CrossDevice".to_string(),
        ];
        want.extend(
            EXCLUDED_BY_DEFAULT[FIRST_DEFAULTS..]
                .iter()
                .map(|folder| (*folder).to_string()),
        );
        assert_eq!(moved.files.excluded_folders, want);
        assert_eq!(moved.files.default_exclusions_given, EXCLUDED_BY_DEFAULT);

        moved.save(&file).expect("saves");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("reads")).expect("parses");
        assert_eq!(saved["version"], SCHEMA.version);
        let again = Preferences::load(&file);
        assert_eq!(again.files.excluded_folders, want, "given a second time");

        // Written at the new schema and then edited: the migration does not run at all.
        std::fs::write(
            &file,
            r#"{"version":3,"files":{"excludedFolders":["D:\\Mine"],"defaultExclusionsGiven":[]}}"#,
        )
        .expect("writes");
        assert_eq!(
            Preferences::load(&file).files.excluded_folders,
            vec![r"D:\Mine".to_string()]
        );

        // A file that never named its excluded folders keeps meaning the defaults.
        std::fs::write(&file, r#"{"version":2,"files":{"enabled":true}}"#).expect("writes");
        let bare = Preferences::load(&file);
        assert_eq!(bare.files.excluded_folders, default_excluded_folders());
        assert_eq!(bare.files.default_exclusions_given, EXCLUDED_BY_DEFAULT);
    }

    /// A default a person took off stays off: the device folder removed before the machine
    /// folders existed, a machine folder removed after they were given, and a default a later
    /// version adds, which arrives while the removed ones do not.
    #[test]
    fn a_default_taken_off_never_comes_back() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        std::fs::write(
            &file,
            r#"{"version":2,"files":{"excludedFolders":["%APPDATA%\\Apple Computer\\MobileSync"]}}"#,
        )
        .expect("writes");
        let moved = Preferences::load(&file);
        let held = |prefs: &Preferences, folder: &str| {
            prefs.files.excluded_folders.iter().any(|known| known == folder)
        };
        assert!(
            !held(&moved, r"%USERPROFILE%\CrossDevice"),
            "a device folder taken off before the record came back"
        );
        assert!(held(&moved, r"%SystemRoot%\WinSxS"));

        let mut mine = moved;
        mine.files
            .excluded_folders
            .retain(|folder| folder != r"%SystemRoot%\WinSxS");
        mine.save(&file).expect("saves");

        let reloaded = Preferences::load(&file);
        assert!(!held(&reloaded, r"%SystemRoot%\WinSxS"), "taken off, back on load");

        // A later version that appends one default, run over the file as saved.
        let mut stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("reads")).expect("parses");
        assert!(give_exclusions(&mut stored, &[r"%SystemDrive%\Later"]));
        let later: Preferences = serde_json::from_value(stored.clone()).expect("reads");
        assert!(held(&later, r"%SystemDrive%\Later"));
        assert!(!held(&later, r"%SystemRoot%\WinSxS"));
        assert!(!held(&later, r"%USERPROFILE%\CrossDevice"));
        assert!(
            !give_exclusions(&mut stored, &[r"%SystemDrive%\Later"]),
            "a default given twice"
        );
        let rerun: Preferences = serde_json::from_value(stored).expect("reads");
        assert_eq!(rerun.files.excluded_folders, later.files.excluded_folders);

        // The default list a person edited at the current schema is never given anything.
        let mut edited = Preferences::default();
        edited.files.excluded_folders.clear();
        edited.save(&file).expect("saves");
        assert!(Preferences::load(&file).files.excluded_folders.is_empty());
    }

    /// The machine folders exclude what is under them as written, on whatever drive the
    /// variables name, and not a folder that only begins with the same letters.
    #[test]
    fn the_machine_folders_leave_their_files_out() {
        let scope = Preferences::default().files.indexed_scope();
        let root = std::env::var("SystemRoot").expect("a system root");
        let drive = std::env::var("SystemDrive").expect("a system drive");
        for inside in [
            format!(r"{root}\WinSxS\amd64_x\file.dll"),
            format!(r"{root}\Installer\{{guid}}\a.msi"),
            format!(r"{root}\assembly\GAC"),
            format!(r"{root}\servicing\Packages"),
            format!(r"{root}\SoftwareDistribution\Download\x"),
            format!(r"{drive}\$Recycle.Bin\S-1-5\$R1"),
            format!(r"{drive}\System Volume Information\x"),
            format!(r"{drive}\Windows.old\Users"),
            format!(r"{drive}\$Windows.~BT\Sources"),
            format!(r"{drive}\$Windows.~WS\x"),
            format!(r"{drive}\ESD\Windows"),
            format!(r"{drive}\$WinREAgent\x"),
            format!(r"{drive}\$SysReset\x"),
            format!(r"{drive}\$GetCurrent\x"),
            format!(r"{drive}\Windows10Upgrade\x"),
        ] {
            assert!(
                scope.excludes(std::path::Path::new(&inside)),
                "{inside} is searched"
            );
        }
        for outside in [
            format!(r"{root}\WinSxSOther\x"),
            format!(r"{root}\System32\cmd.exe"),
            format!(r"{drive}\Windows.older\x"),
            format!(r"{drive}\Users\x"),
        ] {
            assert!(
                !scope.excludes(std::path::Path::new(&outside)),
                "{outside} is left out"
            );
        }
    }

    /// Both clipboard bounds survive a write and a read.
    ///
    /// A setting a person can choose has to outlive a restart, and the two
    /// ways that quietly fails are a name the window spells differently and a
    /// field nothing serialises. Both would look like the setting reverting
    /// itself with no message anywhere.
    #[test]
    fn the_clipboard_limit_and_the_picture_lock_are_written_and_read_back() {
        let mut prefs = Preferences::default();
        prefs.clipboard.max_entries = 500;
        prefs.clipboard.encrypt_images = true;

        let json = serde_json::to_string(&prefs).expect("serialises");
        assert!(json.contains("\"maxEntries\":500"), "{json}");
        assert!(json.contains("\"encryptImages\":true"));

        let back: Preferences = serde_json::from_str(&json).expect("parses");
        assert_eq!(back.clipboard.max_entries, 500);
        assert!(back.clipboard.encrypt_images);
    }

    /// And a history file written before either existed gets the defaults.
    #[test]
    fn a_clipboard_section_from_an_older_build_keeps_the_new_defaults() {
        let json = r#"{"clipboard":{"retainDays":7}}"#;
        let parsed: Preferences = serde_json::from_str(json).expect("parses");

        assert_eq!(parsed.clipboard.retain_days, 7, "the stated value wins");
        assert_eq!(
            parsed.clipboard.max_entries, 10_000,
            "a bound added later must not arrive as zero or as one"
        );
        assert!(
            !parsed.clipboard.encrypt_images,
            "and a promise about encryption is never made by default"
        );
    }

    /// A screenshot opens the editor unless the file says otherwise.
    ///
    /// This default moved, from copying quietly to opening the editor, and a
    /// default that moves is only safe if it reaches the people who never chose
    /// and nobody else. Somebody who set this to copying set it because they
    /// wanted copying, and a release that silently starts opening a window on
    /// them is the version of this change that is a bug.
    ///
    /// **Three separate lines decide this and they are easy to mistake for
    /// one.** A machine with no file reads `impl Default for Screenshot`. A
    /// file whose `screenshot` section exists but does not mention this field
    /// reads `AfterCapture::default()`, because the field carries its own
    /// `#[serde(default)]` and a field-level one wins over the container's.
    /// A file that states a value reads that. `what_an_unknown_value_falls_back
    /// _to_is_what_a_fresh_install_gets` pins the first two against each other;
    /// this exercises all three, so a change to either default is caught here
    /// by the assertion it actually breaks.
    #[test]
    fn the_editor_opens_after_a_screenshot_unless_the_file_says_otherwise() {
        assert_eq!(
            Preferences::default().screenshot.after,
            AfterCapture::Edit,
            "a machine with no preferences file at all is the fresh install, and \
             it reads the struct's own `Default`"
        );

        let never_chose: Preferences =
            serde_json::from_str(r#"{"screenshot":{"clickAWindow":true}}"#).expect("parses");
        assert_eq!(
            never_chose.screenshot.after,
            AfterCapture::Edit,
            "a section written before anybody touched this field reads the enum's \
             `#[default]`, which is a different line"
        );

        let chose_copying: Preferences =
            serde_json::from_str(r#"{"screenshot":{"after":"copy"}}"#).expect("parses");
        assert_eq!(
            chose_copying.screenshot.after,
            AfterCapture::Copy,
            "a default that moved has overridden somebody's stated choice"
        );
    }

    #[test]
    fn a_partial_file_keeps_defaults_for_everything_else() {
        // The upgrade case: a file written by an older version knows nothing
        // about fields added since, and must not reset them.
        // No switcher key in the stored file, which is every preferences
        // file written before the switcher existed.
        let json = r#"{"hotkey":{"open":["Ctrl+Space"]}}"#;
        let parsed: Preferences = serde_json::from_str(json).expect("partial input parses");

        assert_eq!(parsed.hotkey.open, ["Ctrl+Space"], "the stated value wins");
        assert_eq!(
            parsed.hotkey.switcher, "Ctrl+Alt+W",
            "a field added later has to default rather than come back empty"
        );
        assert!(
            parsed.hotkey.dismiss_on_blur,
            "an omitted field inside a nested struct keeps its default"
        );
        assert!(
            parsed.sources.shortcuts,
            "an omitted section keeps its defaults"
        );
        // The same rule the other way up, which is the half that actually
        // bites: a default of `false` must survive too, or the check above
        // passes for any field that happens to default true.
        assert!(
            !parsed.sources.path_executables,
            "an omitted section keeps a default of false as well"
        );
        assert_eq!(parsed.files.max_results, 20);
    }

    /// WinGet's programs are on for a file that never heard of them, and a file that turned
    /// them off keeps them off: the default is the struct's, with no function of its own that
    /// a stated value could lose to.
    #[test]
    fn winget_tools_are_on_for_a_file_with_no_such_key_and_off_for_one_that_says_so() {
        let older: Preferences =
            serde_json::from_str(r#"{"sources":{"shortcuts":false}}"#).expect("parses");
        assert!(!older.sources.shortcuts, "the stated value wins");
        assert!(older.sources.winget_links, "an older file's sources gain the new one on");

        let off: Preferences =
            serde_json::from_str(r#"{"sources":{"wingetLinks":false}}"#).expect("parses");
        assert!(!off.sources.winget_links);
        assert!(Preferences::default().sources.winget_links);
    }

    /// What the editor was last drawing with is what it opens with next time.
    ///
    /// These four are the only preferences no settings panel shows, so
    /// nothing else in the application would notice if they stopped
    /// round-tripping. For most of Flashrail's life they were read on open and
    /// never written back at all, which is the bug this pins.
    #[test]
    fn the_editors_last_choice_survives_a_write_and_a_read() {
        let mut prefs = Preferences::default();
        prefs.screenshot.tool = "arrow".to_string();
        prefs.screenshot.colour = "#00a3ff".to_string();
        prefs.screenshot.weight = 9;
        prefs.screenshot.fill = true;
        prefs.screenshot.tip = "chevron".to_string();

        let json = serde_json::to_string(&prefs).expect("serialises");
        let read: Preferences = serde_json::from_str(&json).expect("parses");

        assert_eq!(read.screenshot.tool, "arrow");
        assert_eq!(read.screenshot.colour, "#00a3ff");
        assert_eq!(read.screenshot.weight, 9);
        assert!(read.screenshot.fill);
        assert_eq!(read.screenshot.tip, "chevron");
    }

    /// A file written before the fill toggle was remembered still reads.
    ///
    /// Both directions, because only one of them bites. `fill` defaults to
    /// false, so a test asserting only the default would pass just as well
    /// for a field nothing ever reads.
    #[test]
    fn a_screenshot_section_written_before_fill_existed_still_opens_outlined() {
        let never_chose: Preferences =
            serde_json::from_str(r#"{"screenshot":{"tool":"arrow","weight":9}}"#).expect("parses");

        assert_eq!(
            never_chose.screenshot.tool, "arrow",
            "the stated value wins"
        );
        assert_eq!(never_chose.screenshot.weight, 9);
        assert!(
            !never_chose.screenshot.fill,
            "a field added later has to default rather than come back as anything else"
        );
        assert_eq!(
            never_chose.screenshot.tip, "barbed",
            "an arrow head nobody chose is the default one, not an empty string"
        );

        let chose_filled: Preferences =
            serde_json::from_str(r#"{"screenshot":{"fill":true}}"#).expect("parses");
        assert!(
            chose_filled.screenshot.fill,
            "a stored choice has to survive"
        );
    }

    #[test]
    fn an_unknown_field_does_not_fail_the_parse() {
        let json = r#"{"somethingRemoved":true,"files":{"enabled":false}}"#;
        let parsed: Preferences = serde_json::from_str(json).expect("unknown fields are ignored");
        assert!(!parsed.files.enabled);
    }

    #[test]
    fn a_round_trip_preserves_everything() {
        let mut original = Preferences::default();
        original.hotkey.open = vec!["Ctrl+Alt+K".to_string()];
        original.appearance.backdrop = Backdrop::None;
        original.sources.path_executables = false;
        original.files.only_in = vec![r"C:\work".to_string()];

        let text = serde_json::to_string(&original).expect("serialises");
        let back: Preferences = serde_json::from_str(&text).expect("deserialises");

        assert_eq!(back.hotkey.open, ["Ctrl+Alt+K"]);
        assert_eq!(back.appearance.backdrop, Backdrop::None);
        assert!(!back.sources.path_executables);
        assert_eq!(back.files.only_in, vec![r"C:\work".to_string()]);
    }

    /// A file written before the excluded folders existed gets the defaults; an empty list is
    /// a choice that stays empty; a default taken off and a folder added both survive a write
    /// and a read.
    #[test]
    fn the_excluded_folders_default_only_when_the_file_never_named_them() {
        let old: Preferences =
            serde_json::from_str(r#"{"files":{"enabled":true}}"#).expect("parses");
        assert_eq!(old.files.excluded_folders, default_excluded_folders());
        let none: Preferences =
            serde_json::from_str(r#"{"files":{"excludedFolders":[]}}"#).expect("parses");
        assert!(
            none.files.excluded_folders.is_empty(),
            "an empty list became the defaults"
        );
        assert!(none.files.indexed_scope().excluded.is_empty());

        let mut chosen = Preferences::default();
        chosen
            .files
            .excluded_folders
            .retain(|folder| !folder.contains("CrossDevice"));
        chosen
            .files
            .excluded_folders
            .push(r"D:\Phone dumps".to_string());
        let text = serde_json::to_string(&chosen).expect("serializes");
        let back: Preferences = serde_json::from_str(&text).expect("deserializes");
        assert_eq!(back.files.excluded_folders, chosen.files.excluded_folders);
        let scope = back.files.indexed_scope();
        let profile = std::env::var("USERPROFILE").expect("a profile");
        assert!(!scope.excludes(&std::path::Path::new(&profile).join("CrossDevice")));
        assert!(scope.excludes(std::path::Path::new(r"d:\phone dumps\2026")));
        let root = std::env::var("SystemRoot").expect("a system root");
        assert!(scope.excludes(&std::path::Path::new(&root).join(r"WinSxS\amd64_x")));
    }

    /// A phone backup is searched like any other folder: a fresh file excludes neither of
    /// Apple's backup folders and records both as given; a file from before level 8 loses them
    /// in any case and keeps the rest in its own order; read again, nothing changes; and the
    /// machine-folder migration never gives them back.
    #[test]
    fn phone_backups_are_not_excluded() {
        let fresh = Preferences::default();
        for gone in NO_LONGER_DEFAULT {
            assert!(
                !fresh.files.excluded_folders.iter().any(|held| held == gone),
                "{gone} is still a default"
            );
            assert!(
                fresh.files.default_exclusions_given.iter().any(|held| held == gone),
                "{gone} left the record"
            );
        }
        let profile = std::env::var("USERPROFILE").expect("a profile");
        let scope = fresh.files.indexed_scope();
        assert!(!scope.excludes(&std::path::Path::new(&profile).join(r"Apple\MobileSync\Backup")));

        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        std::fs::write(
            &file,
            r#"{"version":1,"migrated":7,"files":{"excludedFolders":["%userprofile%\\apple\\mobilesync","D:\\Mine","%APPDATA%\\Apple Computer\\MobileSync","%SystemRoot%\\WinSxS"]}}"#,
        )
        .expect("writes");
        let moved = Preferences::load(&file);
        assert_eq!(
            moved.files.excluded_folders,
            vec![r"D:\Mine".to_string(), r"%SystemRoot%\WinSxS".to_string()]
        );
        let on_disk = written(&file);
        assert_eq!(on_disk["migrated"], MIGRATIONS.latest());
        assert_eq!(
            on_disk["files"]["excludedFolders"],
            serde_json::json!([r"D:\Mine", r"%SystemRoot%\WinSxS"])
        );
        let text = std::fs::read_to_string(&file).expect("reads");
        Preferences::load(&file);
        assert_eq!(std::fs::read_to_string(&file).expect("reads"), text, "migrated twice");

        // A file from before the record: given the machine folders, never the backups again.
        std::fs::write(
            &file,
            r#"{"version":2,"files":{"excludedFolders":["%USERPROFILE%\\Apple\\MobileSync"]}}"#,
        )
        .expect("writes");
        let old = Preferences::load(&file);
        assert!(old.files.excluded_folders.iter().any(|held| held == r"%SystemRoot%\WinSxS"));
        for gone in NO_LONGER_DEFAULT {
            assert!(
                !old.files.excluded_folders.iter().any(|held| held == gone),
                "{gone} came back"
            );
        }
    }

    #[test]
    fn an_action_key_survives_being_written_and_read_back() {
        // The bug this whole item exists to prevent, asserted against the file
        // rather than against the object in hand. A settings screen that
        // updates what it is holding and never reaches disk looks correct from
        // every angle except the one that matters, which is opening Flashrail
        // again tomorrow. `P0-01` was exactly that on this panel.
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("preferences.json");

        let mut prefs = Preferences::default();
        prefs
            .action_keys
            .overrides
            .insert("flashrail.copyPath".to_string(), "Ctrl+Alt+P".to_string());
        // Turning one off is a stored value too, and an empty string is the
        // one most likely to be dropped on the way through.
        prefs
            .action_keys
            .overrides
            .insert("flashrail.copyName".to_string(), String::new());

        prefs.save(&path).expect("saved");

        let written = std::fs::read_to_string(&path).expect("readable");
        assert!(
            written.contains("actionKeys"),
            "the section never reached the file:\n{written}"
        );

        let back = Preferences::load(&path);
        assert_eq!(
            back.action_keys
                .overrides
                .get("flashrail.copyPath")
                .map(String::as_str),
            Some("Ctrl+Alt+P")
        );
        assert_eq!(
            back.action_keys
                .overrides
                .get("flashrail.copyName")
                .map(String::as_str),
            Some(""),
            "an action turned off came back as one that was never touched"
        );

        // And the chord means the same thing after the trip, which is the
        // half a string comparison alone would not prove.
        let chosen = crate::action_keys::effective(&back.action_keys, "flashrail.copyPath", None)
            .expect("a chord");
        assert_eq!(chosen.chord(), "Ctrl+Alt+P");
        assert_eq!(chosen.key, "p");
        assert_eq!(
            crate::action_keys::effective(&back.action_keys, "flashrail.copyName", None),
            None
        );
    }

    #[test]
    fn a_file_from_before_action_keys_existed_still_reads() {
        // Every preferences file on a machine today. Adding a section must
        // not be the upgrade that resets somebody's settings.
        let json = r#"{"hotkey":{"open":["Ctrl+Space"]}}"#;
        let parsed: Preferences = serde_json::from_str(json).expect("it parses");

        assert!(parsed.action_keys.overrides.is_empty());
        assert_eq!(parsed.hotkey.open, ["Ctrl+Space"]);
    }

    /// A key set in memory must not be readable in the file.
    ///
    /// This is the whole point of the exercise, so it is asserted against the
    /// bytes on disk rather than against a round trip, which would pass just
    /// as happily if nothing were encrypted at all.
    #[cfg(windows)]
    #[test]
    fn a_provider_key_never_reaches_the_file_in_plain_text() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("preferences.json");

        let secret = "sk-live-DO-NOT-LEAK-0123456789";
        let mut prefs = Preferences::default();
        prefs.dictation.provider.api_key = Some(secret.to_string());
        prefs.dictation.provider.base_url = Some("https://api.example.com".into());

        prefs.save(&path).expect("saved");

        let written = std::fs::read_to_string(&path).expect("readable");
        assert!(
            !written.contains(secret),
            "the key is sitting in the file:\n{written}"
        );
        assert!(
            written.contains("dpapi:v1:"),
            "nothing was sealed, so the field was simply dropped"
        );
        // Everything that is not a secret stays legible, because a settings
        // file nobody can read or edit by hand is its own problem.
        assert!(written.contains("https://api.example.com"));

        let back = Preferences::load(&path);
        assert_eq!(back.dictation.provider.api_key.as_deref(), Some(secret));
    }

    #[cfg(windows)]
    #[test]
    fn a_key_written_by_an_older_build_still_works_and_is_sealed_on_the_next_save() {
        // The upgrade path. Losing a working provider setup on update would
        // be a worse outcome than the plain text it is fixing.
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("preferences.json");

        let legacy = r#"{"dictation":{"provider":{"enabled":true,"apiKey":"legacy-plain-key"}}}"#;
        std::fs::write(&path, legacy).expect("wrote the old shape");

        let loaded = Preferences::load(&path);
        assert_eq!(
            loaded.dictation.provider.api_key.as_deref(),
            Some("legacy-plain-key"),
            "an unsealed key must be read as itself, not run through decrypt"
        );

        loaded.save(&path).expect("saved");
        let written = std::fs::read_to_string(&path).expect("readable");
        assert!(!written.contains("legacy-plain-key"), "still in plain text");
    }

    #[test]
    fn sealing_only_touches_the_credential() {
        // `shortcutKey`, `finishKey` and `cancelKey` all contain "key". A
        // name-based rule would have encrypted three keyboard settings and
        // left the actual secret alone.
        let mut document = serde_json::json!({
            "dictation": {
                "shortcutKey": "space",
                "finishKey": "enter",
                "provider": { "apiKey": "secret", "baseUrl": "https://x.test" }
            }
        });

        seal_secrets(&mut document);

        assert_eq!(document["dictation"]["shortcutKey"], "space");
        assert_eq!(document["dictation"]["finishKey"], "enter");
        assert_eq!(
            document["dictation"]["provider"]["baseUrl"],
            "https://x.test"
        );
    }

    #[test]
    fn documents_without_the_secret_are_left_alone() {
        // Every path step is optional: preferences written before the
        // dictation section existed must not panic their way through this.
        let mut bare = serde_json::json!({ "general": { "showInTray": true } });
        seal_secrets(&mut bare);
        unseal_secrets(&mut bare);
        assert_eq!(bare["general"]["showInTray"], true);

        let mut null_key = serde_json::json!({
            "dictation": { "provider": { "apiKey": serde_json::Value::Null } }
        });
        seal_secrets(&mut null_key);
        assert!(null_key["dictation"]["provider"]["apiKey"].is_null());
    }
}

#[cfg(test)]
mod the_hello_gate_is_on_unless_somebody_says_otherwise {
    use super::*;

    /// A fresh install has it on.
    ///
    /// The direction is the decision, so it is pinned rather than left to
    /// whichever way a derived `Default` happens to fall. A gate somebody has
    /// to find before it protects them protects the wrong people: whoever has
    /// not yet thought about a document telling a model to run something is
    /// exactly whoever needed it.
    #[test]
    fn a_fresh_install_asks_for_a_person() {
        assert!(Ai::default().hello_for_heavy_actions);
    }

    /// And so does a settings file written before this existed.
    ///
    /// The one that actually ships. Everybody upgrading has an `ai` object in
    /// their file with no such key in it, and serde fills a missing field from
    /// `Default::default()` **for the field**, which for a bool is `false`.
    /// The struct-level `#[serde(default)]` is not enough on its own either:
    /// it only covers `ai` being absent altogether. Only a `Default` impl that
    /// says `true` reaches the person who already had settings.
    #[test]
    fn an_upgraded_settings_file_asks_for_a_person() {
        let before: Ai = serde_json::from_value(serde_json::json!({
            "provider": "openai",
            "providers": [],
        }))
        .expect("an older ai section still reads");

        assert_eq!(before.provider, "openai");
        assert!(
            before.hello_for_heavy_actions,
            "everybody who already had settings upgraded into the gate switched off",
        );
    }

    /// Somebody who turned it off keeps it off. A default that overrode a
    /// stored `false` would be a switch that will not stay pressed.
    #[test]
    fn turning_it_off_survives_being_read_back() {
        let said: Ai = serde_json::from_value(serde_json::json!({
            "helloForHeavyActions": false,
        }))
        .expect("reads");

        assert!(!said.hello_for_heavy_actions);
    }
}

#[cfg(test)]
mod sealed_paths {
    use super::*;

    /// Every API key in a saved document is sealed, wherever it lives.
    ///
    /// `SEALED` is a hand-written list of paths and nothing made it complete:
    /// a provider added at a new path is written to the file **in plain text**,
    /// silently, which is the exact failure the sealing exists to prevent. So
    /// this builds a document with a key at every place a key can be, saves
    /// it, and asserts none of them survived as plain text.
    ///
    /// It reads the real `Preferences` rather than a hand-made document, so a
    /// provider added to the type is covered without anybody remembering.
    #[test]
    fn no_api_key_is_written_in_plain_text() {
        const PLAIN: &str = "sk-plaintext-canary-0123456789";

        let mut prefs = Preferences::default();
        prefs.dictation.provider.api_key = Some(PLAIN.to_string());
        prefs.tts.provider.api_key = Some(PLAIN.to_string());
        prefs.store.github_token = Some(PLAIN.to_string());
        prefs.ai.providers.push(crate::ai::provider::Provider {
            api_key: PLAIN.to_string(),
            ..Default::default()
        });

        let mut document = serde_json::to_value(&prefs).expect("preferences serialise");
        seal_secrets(&mut document);

        let written = document.to_string();

        assert!(
            !written.contains(PLAIN),
            "an API key reached the file in plain text. Every place one can be \
             stored needs a path in SEALED"
        );
    }

    /// Every sealed path names a field that exists.
    ///
    /// The test above catches a credential with no path. This catches the
    /// opposite and quieter mistake: a path with a typo in it, or one left
    /// behind after the field it named was renamed. `at` walks a document and
    /// returns nothing for a path that leads nowhere, so a misspelled path
    /// seals nothing, reports nothing, and writes the credential in plain
    /// text, which is exactly the failure sealing exists to stop.
    ///
    /// Filled first, because `at` cannot walk into an absent field and an
    /// unset `Option` serialises to null.
    #[test]
    fn every_sealed_path_leads_somewhere_real() {
        let mut prefs = Preferences::default();
        prefs.dictation.provider.api_key = Some("x".to_string());
        prefs.tts.provider.api_key = Some("x".to_string());
        prefs.store.github_token = Some("x".to_string());
        prefs.ai.providers.push(crate::ai::provider::Provider {
            api_key: "x".to_string(),
            ..Default::default()
        });

        let mut document = serde_json::to_value(&prefs).expect("preferences serialise");

        for path in SEALED {
            assert!(
                !at(&mut document, path).is_empty(),
                "SEALED names {}, which is not a field in Preferences, so it seals \
                 nothing and says nothing",
                path.join(".")
            );
        }
    }

    /**
    Every object reachable from `Preferences` reads from an empty one.

    The module note says each struct carries `#[serde(default)]` on the struct
    as well as its fields, and until this existed nothing checked it. The way
    it fails is the reason it matters: a struct that does not default cannot be
    read from a file written before one of its fields existed, so the *whole*
    file fails, and every setting the user ever chose is replaced by defaults
    on the next save.

    Every object, not only the top-level sections. The three structs `P0-03`
    found without the attribute were nested ones, and a check that stops at the
    first level would have passed for all three: `dictation` reads from `{}`
    perfectly well while `dictation.provider` does not.

    Walking the serialised shape rather than naming anything by hand, so a
    struct added later is checked without anybody remembering to add it here.
    Each object is emptied on its own, with the rest of the document left
    intact, because emptying all of them at once is the one case that was
    already covered.
    */
    #[test]
    fn every_object_reachable_from_preferences_reads_from_an_empty_one() {
        let document = serde_json::to_value(Preferences::default()).expect("serialises");

        for place in objects_within(&document, String::new()) {
            let mut emptied = document.clone();

            *emptied
                .pointer_mut(&place)
                .expect("a path taken from this document") = serde_json::json!({});

            let parsed = serde_json::from_value::<Preferences>(emptied);

            assert!(
                parsed.is_ok(),
                "`{}` cannot be read from an empty object, so a file written before \
                 one of its fields existed takes every other setting down with it. \
                 Add #[serde(default)] to the struct, not only to its fields.\n{}",
                if place.is_empty() {
                    "the whole file"
                } else {
                    place.trim_start_matches('/')
                },
                parsed.unwrap_err()
            );
        }
    }

    /// Every object in a document, as JSON pointers, itself included.
    ///
    /// Fields only. An element of a list cannot be omitted the way a field can,
    /// so emptying one asks a different question, and the one it asks is
    /// already answered by `entries_that_can_be_read`.
    fn objects_within(value: &serde_json::Value, at: String) -> Vec<String> {
        let serde_json::Value::Object(fields) = value else {
            return Vec::new();
        };

        let mut found = vec![at.clone()];

        for (name, held) in fields {
            // `~` and `/` are the two characters a JSON pointer escapes. No
            // field here contains either, and a silently wrong path would make
            // this test pass by looking at nothing.
            assert!(
                !name.contains('~') && !name.contains('/'),
                "`{name}` needs escaping before it can be a JSON pointer"
            );

            found.extend(objects_within(held, format!("{at}/{name}")));
        }

        found
    }

    /// A file Notepad saved still reads.
    ///
    /// Windows writes a byte order mark on the front of anything it calls
    /// UTF-8: Notepad does, and so does PowerShell's `Set-Content -Encoding
    /// UTF8`. `serde_json` refuses the document over those three bytes, and
    /// refusing it here means the whole file is moved aside and the defaults
    /// take over, so somebody who hand-edited one line loses every other
    /// setting and every sealed key. This happened while testing something
    /// else, to a real preferences file.
    /// The enum's own default and the one the struct uses are the same.
    ///
    /// Two places now say what a theme is when nothing says otherwise: the
    /// `#[default]` variant, which is what a file naming an unknown theme
    /// falls back to, and `Appearance::default()`, which is what a fresh
    /// install gets. Nothing makes them agree, so this does. If they drift,
    /// somebody with a bad value in their file gets a different theme from
    /// somebody with no file at all, for no reason either of them could see.
    #[test]
    fn what_an_unknown_value_falls_back_to_is_what_a_fresh_install_gets() {
        let fresh = Appearance::default();

        assert_eq!(Backdrop::default(), fresh.backdrop);
        assert_eq!(Theme::default(), fresh.theme);
        assert_eq!(Effects::default(), fresh.effects);
        assert_eq!(InterfaceFont::default(), fresh.font);
        assert_eq!(SummonOn::default(), fresh.summon_on);
        assert_eq!(AfterCapture::default(), Screenshot::default().after);
        assert_eq!(
            Option::<crate::taps::Modifier>::default(),
            Taps::default().modifier
        );
    }

    /// A fresh install draws Spectral with every effect on; "Reduce effects" is written as
    /// `"reduced"` and read back; a file from before either existed keeps its theme and gets
    /// the effects on; an effects value Flashrail does not know falls back to on, keeping the
    /// rest of the file.
    #[test]
    fn effects_default_to_full_and_round_trip() {
        let fresh = Appearance::default();
        assert_eq!((fresh.theme, fresh.effects), (Theme::Spectral, Effects::Full));
        assert!(Theme::Spectral.ring().is_some() && Theme::Frost.ring().is_none());
        assert_eq!(Theme::Spectral.tint_alpha(232), SPECTRAL_TINT_ALPHA);
        let reduced = Appearance {
            effects: Effects::Reduced,
            ..Appearance::default()
        };
        let written = serde_json::to_value(&reduced).expect("written");
        assert_eq!(written["effects"], "reduced");
        assert_eq!(written["theme"], "spectral");
        let read: Appearance = serde_json::from_value(written).expect("read");
        assert_eq!(read.effects, Effects::Reduced);
        let older: Appearance =
            serde_json::from_str(r#"{ "theme": "oilslick" }"#).expect("an older file");
        assert_eq!((older.theme, older.effects), (Theme::Oilslick, Effects::Full));
        let unknown: Appearance =
            serde_json::from_str(r#"{ "theme": "moss", "effects": "sparkly" }"#).expect("read");
        assert_eq!((unknown.theme, unknown.effects), (Theme::Moss, Effects::Full));
    }

    /// Spectral's window is given Windows' acrylic whatever backdrop is asked, none excepted
    /// (the plain blur draws black behind it), and its sheet no tint (the page lays the smoked
    /// glass); the other themes keep what was asked.
    #[test]
    fn spectral_glass_is_acrylic_under_the_pages_own_tint() {
        for asked in [Backdrop::Acrylic, Backdrop::Blur] {
            assert_eq!(Theme::Spectral.material(asked), Backdrop::Acrylic, "{asked:?}");
        }
        assert_eq!(Theme::Spectral.material(Backdrop::None), Backdrop::None);
        for asked in [Backdrop::Acrylic, Backdrop::Blur, Backdrop::None] {
            assert_eq!(Theme::Frost.material(asked), asked, "{asked:?}");
        }
        assert_eq!(Theme::Spectral.tint_alpha(232), 0, "the sheet carries a tint");
    }

    /// One unreadable value must not cost every other setting.
    ///
    /// This really happened, twice, to a real file: a saved `"rightControl"`
    /// named a modifier the enum does not have, and the whole preferences
    /// file was moved aside over it. Everything else in it went too, sealed
    /// keys included.
    #[test]
    fn one_unknown_value_does_not_cost_every_other_setting() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("preferences.json");

        std::fs::write(
            &path,
            r#"{
                "hotkey": { "summon": "Alt+Space" },
                "taps": { "modifier": "rightControl", "windowMs": 400 }
            }"#,
        )
        .expect("write");

        let prefs = Preferences::load(&path);

        assert_eq!(
            prefs.hotkey.open,
            ["Win", "Alt+Space"],
            "one unreadable modifier threw away the whole file"
        );
        assert!(
            !path.with_extension("json.broken").exists(),
            "the file was moved aside over one value"
        );
    }

    #[test]
    fn preferences_saved_with_a_byte_order_mark_still_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("preferences.json");

        let json = r#"{ "hotkey": { "summon": "Ctrl+Alt+F9" } }"#;
        std::fs::write(&path, format!("\u{feff}{json}")).expect("write");

        let prefs = Preferences::load(&path);

        assert_eq!(
            prefs.hotkey.open,
            ["Win", "Ctrl+Alt+F9"],
            "a byte order mark threw away the whole file"
        );
        assert!(
            !path.with_extension("json.broken").exists(),
            "the file was moved aside over three bytes of encoding"
        );
    }

    /// One unreadable list entry costs that entry, not the file.
    #[test]
    fn a_binding_that_cannot_be_read_does_not_take_the_others_with_it() {
        // The middle one is missing `action`, which is required and has no
        // default. This is what a hand edit, or a field added to `Binding` in
        // a later version, looks like from an older file's point of view.
        let json = r#"{
            "hotkey": { "open": ["Ctrl+Space"] },
            "bindings": [
                { "accelerator": "Ctrl+Alt+U", "action": "flashrail.text.upper", "source": { "from": "selection" } },
                { "accelerator": "Ctrl+Alt+B" },
                { "accelerator": "Ctrl+Alt+L", "action": "flashrail.text.lower", "source": { "from": "selection" } }
            ]
        }"#;

        let parsed: Preferences = serde_json::from_str(json).expect("the file still reads");

        assert_eq!(parsed.bindings.len(), 2, "the readable bindings survive");
        assert_eq!(parsed.bindings[0].accelerator, "Ctrl+Alt+U");
        assert_eq!(parsed.bindings[1].accelerator, "Ctrl+Alt+L");
        assert_eq!(
            parsed.hotkey.open,
            ["Ctrl+Space"],
            "and the rest of the file is untouched, which is the whole point"
        );
    }

    #[test]
    fn d332_file_search_skips_default_true_and_round_trip() {
        let legacy: FileSearch = serde_json::from_str("{}").expect("legacy json parses");
        assert!(legacy.follow_ignore_rules);
        assert!(legacy.skip_junk_folders);
        assert!(legacy.skip_hidden);
        assert_eq!(legacy.skips(), flashrail_match::scope::Skips::default());

        let custom = FileSearch {
            follow_ignore_rules: false,
            skip_junk_folders: false,
            skip_hidden: false,
            ..FileSearch::default()
        };
        let json = serde_json::to_string(&custom).expect("serializes");
        let back: FileSearch = serde_json::from_str(&json).expect("deserializes");
        assert!(!back.follow_ignore_rules);
        assert!(!back.skip_junk_folders);
        assert!(!back.skip_hidden);
        assert!(custom.scope_text_differs(&FileSearch::default()));
    }

    #[test]
    fn snapflare_screenshot_extensions_keep_v048_default_wire_shape() {
        assert_eq!(MIGRATIONS.latest(), 8);
        let prefs = Preferences::default();
        assert!(prefs.screenshot.hotkeys.is_default());
        assert!(prefs.screenshot.folders.is_default());
        assert!(prefs.screenshot.capture.is_default());
        assert!(prefs.screenshot.record.is_default());
        assert_eq!(prefs.screenshot.step_start, 1);
        assert_eq!(prefs.screenshot.resolved_tool(), "rect");
        assert_eq!(prefs.screenshot.after_mode(), AfterCapture3::Edit);

        let val = serde_json::to_value(&prefs).expect("serialize default");
        let shot = val.get("screenshot").and_then(|v| v.as_object()).expect("screenshot object");
        for hidden_when_default in ["capture", "folders", "record", "hotkeys", "stepStart"] {
            assert!(
                !shot.contains_key(hidden_when_default),
                "default Screenshot should omit {hidden_when_default}, got {shot:?}"
            );
        }

        // Populated sub-objects survive serialization and still deserialize from `{}`.
        let mut custom = Preferences::default();
        custom.screenshot.capture.output_frame = "Shadow".into();
        custom.screenshot.record.fps = 30;
        custom.screenshot.hotkeys.record = "Ctrl+Shift+R".into();
        custom.screenshot.folders.save_directory = r"C:\Shots".into();
        custom.screenshot.step_start = 4;

        let encoded = serde_json::to_value(&custom).expect("serialize custom");
        let back: Preferences = serde_json::from_value(encoded.clone()).expect("round trip custom");
        assert_eq!(back.screenshot.output_frame(), OutputFrame::Shadow);
        assert_eq!(back.screenshot.record.fps, 30);
        assert_eq!(back.screenshot.hotkeys.record, "Ctrl+Shift+R");
        assert_eq!(back.screenshot.folders.save_directory, r"C:\Shots");
        assert_eq!(back.screenshot.effective_step_start(), 4);

        for ptr in ["/screenshot/capture", "/screenshot/folders", "/screenshot/record", "/screenshot/hotkeys"] {
            let mut emptied = encoded.clone();
            *emptied.pointer_mut(ptr).expect("pointer exists") = serde_json::json!({});
            let parsed: Preferences = serde_json::from_value(emptied)
                .expect("every nested screenshot object reads from {}");
            assert_eq!(parsed.screenshot.tool, "box");
        }
    }

    #[test]
    fn editor_fields_default_to_nothing_and_leave_the_default_unwritten() {
        let capture = CaptureSettings::default();
        assert_eq!(capture.palette_index, 0);
        assert!(capture.tool_styles.is_empty());
        assert_eq!(capture.step_look, None);
        assert_eq!(capture.highlight_style, crate::markup::MarkStyle::default());
        assert!(capture.last_tool.is_empty());
        assert_eq!(capture.text_size_px, crate::markup::text::DEFAULT_PX);
        assert!(capture.is_default());

        let written = serde_json::to_value(Preferences::default()).expect("serialize default");
        assert!(written["screenshot"].get("capture").is_none());
    }

    #[test]
    fn every_editor_field_survives_a_round_trip() {
        use crate::markup::{MarkStyle, StepLook, StepShape, Tool};

        let mut prefs = Preferences::default();
        let capture = &mut prefs.screenshot.capture;
        capture.palette_index = 2;
        capture.step_look = Some(StepLook::recipe(StepShape::Halo, crate::markup::Rgba::RED));
        capture.highlight_style = MarkStyle::Glow;
        capture.last_tool = "Arrow".into();
        capture.text_size_px = 31.0;
        prefs.screenshot.set_tool_style(
            Tool::Arrow,
            ToolStyle {
                color_argb: -16_776_961,
                thickness: 7.0,
            },
        );

        let encoded = serde_json::to_string(&prefs).expect("serialize");
        let back: Preferences = serde_json::from_str(&encoded).expect("deserialize");
        let capture = &back.screenshot.capture;
        assert_eq!(capture.palette_index, 2);
        assert_eq!(
            capture.step_look,
            Some(StepLook::recipe(StepShape::Halo, crate::markup::Rgba::RED))
        );
        assert_eq!(capture.highlight_style, MarkStyle::Glow);
        assert_eq!(capture.last_tool, "Arrow");
        assert_eq!(capture.text_size_px, 31.0);
        assert_eq!(
            back.screenshot.tool_style(Tool::Arrow),
            ToolStyle {
                color_argb: -16_776_961,
                thickness: 7.0
            }
        );
        assert_ne!(
            back.screenshot.tool_style(Tool::Pen).color_argb,
            -16_776_961,
            "other tools stay untouched"
        );

        let old: Preferences = serde_json::from_str("{\"screenshot\":{\"capture\":{}}}")
            .expect("a file from before these fields reads");
        assert!(old.screenshot.capture.is_default());
    }

    #[test]
    fn the_editor_opens_on_pen_for_the_factory_tool_and_carries_other_choices_over() {
        use crate::markup::Tool;

        let mut shot = Screenshot::default();
        assert_eq!(shot.tool, "box");
        assert!(shot.capture.last_tool.is_empty());
        assert_eq!(shot.opening_tool(), Tool::Pen);

        shot.tool = "arrow".into();
        assert_eq!(shot.opening_tool(), Tool::Arrow);

        shot.capture.last_tool = "Ellipse".into();
        assert_eq!(shot.opening_tool(), Tool::Ellipse);

        shot.capture.last_tool = "Crop".into();
        assert_eq!(shot.opening_tool(), Tool::Pen, "crop never opens the editor");
    }

    #[test]
    fn the_factory_colour_and_weight_read_as_the_editors_red_and_width_three() {
        use crate::markup::{Palettes, Rgba, Tool};

        let mut shot = Screenshot::default();
        let vivid = &Palettes::ALL[0].colors;
        assert_eq!(vivid[0], Rgba::new_opaque(0xDC, 0x26, 0x26));
        assert_eq!(
            shot.tool_style(Tool::Arrow),
            ToolStyle {
                color_argb: vivid[0].to_argb(),
                thickness: 3.0
            }
        );
        assert_eq!(
            shot.tool_style(Tool::Marker),
            ToolStyle {
                color_argb: vivid[3].to_argb(),
                thickness: 16.0
            }
        );

        shot.colour = "#00b450".into();
        shot.weight = 9;
        assert_eq!(
            shot.tool_style(Tool::Arrow),
            ToolStyle {
                color_argb: Rgba::new_opaque(0, 0xB4, 0x50).to_argb(),
                thickness: 9.0
            }
        );
        assert_eq!(
            shot.tool_style(Tool::Highlight).color_argb,
            crate::markup::MarkLook::default().color.to_argb()
        );
    }

    #[test]
    fn a_capture_opens_the_editor_unless_set_or_switched_otherwise() {
        let mut shot = Screenshot::default();
        for (after, copy_and_edit, opens) in [
            (AfterCapture::Copy, false, false),
            (AfterCapture::Copy, true, false),
            (AfterCapture::Edit, false, true),
            (AfterCapture::Edit, true, true),
        ] {
            shot.after = after;
            shot.capture.copy_and_edit = copy_and_edit;
            assert_eq!(shot.opens_editor(false), opens, "{after:?} {copy_and_edit}");
            assert_eq!(shot.opens_editor(true), !opens, "{after:?} {copy_and_edit}");
        }
    }
}

#[cfg(test)]
mod widget_row {
    use super::*;

    /// A preferences file at this build's levels holding `widgets` as written.
    fn widgets_file(widgets: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("a temp dir");
        let file = dir.path().join("preferences.json");
        std::fs::write(
            &file,
            format!(
                r#"{{"version":{},"migrated":{},"widgets":{widgets}}}"#,
                SCHEMA.version,
                MIGRATIONS.latest()
            ),
        )
        .expect("writes");
        (dir, file)
    }

    fn row_of(prefs: &Preferences) -> Vec<(String, u8)> {
        prefs
            .widgets
            .row
            .as_ref()
            .expect("a file read always holds a row")
            .iter()
            .map(|one| (one.id.clone(), one.units))
            .collect()
    }

    fn cards(cards: &[(&str, u8)]) -> Vec<(String, u8)> {
        cards.iter().map(|(id, units)| (id.to_string(), *units)).collect()
    }

    #[test]
    fn a_fresh_or_missing_file_reads_the_default_row() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let prefs = Preferences::load(&dir.path().join("preferences.json"));
        assert_eq!(
            row_of(&prefs),
            cards(&[("flashrail:clock", 6), ("flashrail:weather", 6)])
        );
        assert_eq!(prefs.widgets.pinned, ["clock", "weather"]);
        assert!(prefs.widgets.in_root);
    }

    #[test]
    fn an_old_files_pins_become_its_row_and_it_shows_widgets_in_root() {
        let (_dir, file) = widgets_file(r#"{"pinned":["weather","clock","worldclock"]}"#);
        let prefs = Preferences::load(&file);
        assert_eq!(
            row_of(&prefs),
            cards(&[
                ("flashrail:weather", 6),
                ("flashrail:clock", 3),
                ("flashrail:worldclock", 3)
            ])
        );
        assert!(prefs.widgets.in_root, "an upgraded file shows widgets in root");
        let (_dir, file) = widgets_file(r#"{"pinned":[]}"#);
        assert_eq!(
            row_of(&Preferences::load(&file)),
            cards(&[("flashrail:clock", 6), ("flashrail:weather", 6)]),
            "nothing pinned upgrades to the default row"
        );
    }

    #[test]
    fn a_null_row_is_repaired_and_an_empty_one_stays_empty() {
        let (_dir, file) = widgets_file(r#"{"pinned":["clock"],"row":null}"#);
        assert_eq!(row_of(&Preferences::load(&file)), cards(&[("flashrail:clock", 12)]));
        let (_dir, file) = widgets_file(r#"{"pinned":[],"row":[]}"#);
        let prefs = Preferences::load(&file);
        assert!(row_of(&prefs).is_empty(), "a row emptied on purpose stays empty");
        prefs.save(&file).expect("saves");
        assert!(row_of(&Preferences::load(&file)).is_empty(), "and stays so across a restart");
    }

    #[test]
    fn a_bad_row_entry_keeps_the_others() {
        let (_dir, file) = widgets_file(
            r#"{"row":[{"id":"flashrail:clock","units":6},{"id":5},{"id":"flashrail:weather","units":6}],"seconds":true}"#,
        );
        let prefs = Preferences::load(&file);
        assert_eq!(
            row_of(&prefs),
            cards(&[("flashrail:clock", 6), ("flashrail:weather", 6)])
        );
        assert!(prefs.widgets.seconds, "the rest of the section is kept");
    }

    #[test]
    fn a_row_with_extension_cards_saves_its_pins_for_older_builds() {
        let (_dir, file) = widgets_file(
            r#"{"row":[{"id":"ext:pokedex/pokemon-of-the-day","units":6},{"id":"flashrail:weather","units":6}]}"#,
        );
        let prefs = Preferences::load(&file);
        assert_eq!(prefs.widgets.pinned, ["weather"]);
        prefs.save(&file).expect("saves");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("reads")).expect("json");
        assert_eq!(saved["widgets"]["pinned"], serde_json::json!(["weather"]));
        assert_eq!(saved["widgets"]["row"][0]["id"], "ext:pokedex/pokemon-of-the-day");
    }
}
