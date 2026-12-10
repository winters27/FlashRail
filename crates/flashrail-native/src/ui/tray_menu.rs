//! The tray icon's menu: FlashRail's Spectral Monochrome acrylic glass menu,
//! with the native Win32 popup (`Owner`) retained as the failure fallback when
//! opening the glass menu window fails.
//!
//! The pure model ([`TrayMenuModel`], [`MenuState`], [`MenuOutcome`]) handles
//! layout, hit-testing, keyboard/mouse interaction, thumbnail scaling, and
//! pixel drawing without owning any OS handle; [`crate::ui::aux_host::TrayHost`]
//! hosts it inside the reusable Win32 glass window.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::display_map::{sanitize_scale, to_device};
use flashrail_core::presenter::Summon;
use flashrail_core::recent::{RecentEntry, KEEP as RECENT_KEEP, THUMB_BOX as RECENT_THUMB};
use flashrail_core::record::{RecId, RecordFormat, Sound};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, EndMenu,
    GetWindowLongPtrW, PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    TrackPopupMenu, GWLP_USERDATA, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP, WM_NCDESTROY, WM_NULL, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::shell::{Command, Sender};
use crate::ui::capture::backdrop::look::{
    self as lk,
    base::{Expression, LightField},
    glass,
    icon::{self, Icon},
    paint::{self as lp, Mask, Sprite},
    strip, text,
    widgets::{self, Key as WKey, Sprites, State as WState},
    Look,
};
use crate::ui::capture::chrome::Dpi;
use crate::ui::capture::mark;
use crate::ui::capture::pixels::{mix, on_device, PixelWriter, Pixels, Scaled};
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

/// The private message that shows the menu; `lParam` carries the point.
pub const SHOW: u32 = WM_APP + 0x51;

/// The menu items' ids.
const OPEN: usize = 1;
const QUIT_NATIVE_ID: usize = 2;
const SETTINGS: usize = 3;

/// What the owner's procedure reaches, through the window's own data.
struct Held {
    send: Sender,
    open: Arc<AtomicBool>,
}

/// The menu's owner: a hidden tool window that is never shown.
pub struct Owner {
    hwnd: isize,
    open: Arc<AtomicBool>,
}

impl Owner {
    /// Makes the owner window, on the UI thread. `send` is where a choice goes.
    pub fn new(send: Sender) -> Result<Owner, String> {
        let open = Arc::new(AtomicBool::new(false));
        // SAFETY: plain Win32 calls with values owned by this frame; the class
        // is this module's, its procedure defers everything it does not own,
        // and the window's data is a leaked box its WM_NCDESTROY frees.
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let class = w!("FlashrailTrayMenuOwner");
            let description = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // A second registration in one process fails; the class is already there.
            RegisterClassW(&description);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
                class,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| e.to_string())?;
            let held = Box::into_raw(Box::new(Held {
                send,
                open: open.clone(),
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, held as isize);
            Ok(Owner {
                hwnd: hwnd.0 as isize,
                open,
            })
        }
    }

    /// Asks the owner to show the menu at `at`, a point on the screen. Returns at once.
    pub fn show(&self, at: (i32, i32)) {
        // SAFETY: posts to a window this module made; a window that has gone refuses.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut core::ffi::c_void)),
                SHOW,
                WPARAM(0),
                LPARAM(pack(at)),
            )
        };
    }

    /// Whether the menu is on the screen.
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    /// The owner window, for a case that finds the menu by it.
    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    /// Closes the menu if it is open, choosing nothing.
    pub fn close(&self) {
        if self.is_open() {
            // SAFETY: takes nothing; ends the menu this thread is tracking.
            let _ = unsafe { EndMenu() };
        }
    }
}

/// A screen point as a `SHOW` message's `lParam` carries it.
pub fn pack(at: (i32, i32)) -> isize {
    (((at.1 as u32 & 0xFFFF) << 16) | (at.0 as u32 & 0xFFFF)) as i32 as isize
}

/// The screen point a `SHOW` message's `lParam` carries.
pub fn unpack(lparam: isize) -> (i32, i32) {
    let raw = lparam as u32;
    (
        (raw & 0xFFFF) as u16 as i16 as i32,
        (raw >> 16) as u16 as i16 as i32,
    )
}

/// What a choice asks of the app.
pub fn chosen(id: usize) -> Option<Command> {
    match id {
        OPEN => Some(Command::Summon(Summon::Show {
            pressed_at: Instant::now(),
        })),
        SETTINGS => Some(Command::OpenSettings(None)),
        QUIT_NATIVE_ID => Some(Command::InteractiveQuit),
        _ => None,
    }
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    crate::ui::guard::guard("the tray menu", || {
        // SAFETY: the window's data is 0 or the `Held` `Owner::new` set.
        let data = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Held;
        if message == WM_NCDESTROY && !data.is_null() {
            // SAFETY: the window is ending, so nothing reaches its data again.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(data));
            }
        }
        if message != SHOW || data.is_null() {
            // SAFETY: the arguments are the ones Windows handed in, unchanged.
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        }
        // SAFETY: set by `Owner::new`, freed only at WM_NCDESTROY above.
        let held = unsafe { &*data };
        let (x, y) = unpack(lparam.0);
        // SAFETY: a menu this frame makes and destroys, tracked on this thread
        // for this window, which has to be in front for a click elsewhere to close it.
        let id = unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return LRESULT(0);
            };
            let _ = AppendMenuW(menu, MF_STRING, OPEN, w!("Open FlashRail"));
            let _ = AppendMenuW(menu, MF_STRING, SETTINGS, w!("Settings..."));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, QUIT_NATIVE_ID, w!("Quit FlashRail"));
            let _ = SetForegroundWindow(hwnd);
            held.open.store(true, Ordering::SeqCst);
            let chose = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                x,
                y,
                None,
                hwnd,
                None,
            );
            held.open.store(false, Ordering::SeqCst);
            let _ = DestroyMenu(menu);
            // As the tray crate does after its own menu: lets the next click on the icon through.
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            chose.0 as usize
        };
        if let Some(command) = chosen(id) {
            held.send.send(command);
        }
        LRESULT(0)
    })
}

/// How long after opening a foreground change is still the click's own and
/// does not close a menu that never had focus.
pub const FOREGROUND_GRACE: Duration = Duration::from_millis(150);

/// Version shown at the top right of the tray menu header.
const SHOWN_VERSION: &str = if cfg!(test) {
    "0.5.0"
} else {
    env!("CARGO_PKG_VERSION")
};

/// Logical width of the main tray column.
pub const W: i32 = 340;
/// Room between the window's edge and a section's panel, and under the last row.
const PAD: i32 = 8;
const HEADER_H: i32 = 48;
/// A section title's band above its panel: the first under the header/open row,
/// then the others a step taller so a new section reads further off than the next row.
const CAP_H: i32 = 26;
const CAP_GAP_H: i32 = 36;
/// A title's text ends this far above its panel.
const CAP_ABOVE: i32 = 5;
/// A panel's room above its first row and below its last.
const TILE_PAD: i32 = 4;
/// A row's inset from its panel's sides (the hover slab's too).
const ROW_INSET: i32 = 3;
const ROW_H: i32 = 32;
const OPT_H: i32 = 28;
const OPEN_SEP_H: i32 = 5;
const SEP_H: i32 = 17;
const CHIP_H: i32 = 22;
/// Where captions, option captions, and icons start.
const TEXT_X: i32 = PAD + 10;
/// An option row's caption column.
const CAPTION_W: i32 = 50;
const LABEL_X: i32 = TEXT_X + 15 + 10;
/// The right edge everything in a row ends at.
const RIGHT: i32 = W - PAD - 10;
/// Room between a row's label and its keys.
const KEY_GAP: i32 = 12;
/// Space between the menu and the taskbar or the screen's edge.
pub const GAP: i32 = 10;

pub const OPEN_FLASHRAIL: &str = "Open FlashRail";
const QUIT: &str = "Quit FlashRail";
const QUIT_NOW: &str = "Quit now";

/// The words of the rows that only say what is under way.
pub const STARTING: &str = "Starting the recording...";
pub const FINISHING: &str = "Finishing the recording...";
pub const CANCEL_COUNTDOWN: &str = "Cancel countdown";
/// What a finish under way says at Annotate's right.
pub const FINISHING_SHORT: &str = "Finishing...";

/// The most attention rows the menu shows at once; the section's title counts
/// them all, and the next shows once one is answered.
pub const ATTENTION_SHOWN: usize = 2;

/// The room between two attention rows' groups (a row and its picks).
const ITEM_GAP: i32 = 6;
/// An asked question's own line under its row's title, and the quiet
/// "<n> more after these" line under the last row shown.
const ASK_H: i32 = 20;
const MORE_H: i32 = 18;
/// The warning mark in an attention row's icon column.
const WARN_MARK: usize = 14;
/// The room a row's ">" takes at the right: the 10 px chevron and a gap.
const CHEVRON_ROOM: i32 = 14;

/// The Recent pane: its cells (2 across, 5 down) and the room between.
const CELL: (i32, i32) = (RECENT_THUMB.0 as i32 + 4, RECENT_THUMB.1 as i32 + 4);
const CELL_GAP: i32 = 8;
const RECENT_COLS: usize = 2;
pub const COL_W: i32 = 2 * 16 + 2 * CELL.0 + CELL_GAP;

/// Between a chord's keys in its cap: a `+` with this much room either side.
const CHORD_GAP: f32 = 4.0;
/// A cap's room either side of its legend.
const CAP_PAD: f32 = 7.0;

fn row_style() -> Style {
    Style::new(13.0, Weight::Medium)
}

fn cap_style() -> Style {
    Style::new(12.0, Weight::SemiBold)
}

fn opt_style() -> Style {
    Style::new(12.0, Weight::Regular)
}

fn chip_style() -> Style {
    Style::new(11.5, Weight::Medium)
}

fn key_style() -> Style {
    Style::new(11.0, Weight::Medium)
}

/// A key's name as a keycap shows it: the short form keyboards print.
pub(crate) fn short_key(label: &str) -> &str {
    match label {
        "Print Screen" | "PrintScreen" => "PrtSc",
        "Page Up" | "PageUp" => "PgUp",
        "Page Down" | "PageDown" => "PgDn",
        "Insert" => "Ins",
        "Delete" => "Del",
        "Escape" => "Esc",
        "Scroll Lock" | "ScrollLock" => "ScrLk",
        "Backspace" => "Bksp",
        other => other,
    }
}

/// What an attention row is about: a recording parked on the person, or a held
/// copy's notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttKey {
    Parked(RecId),
    Held(u64),
}

/// A pick on an attention row, as its button says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttPick {
    TryAgain,
    SaveElsewhere,
    /// Discard; on an unconfirmed final, the person's answer to "Also delete" with it.
    Discard { delete_unconfirmed: bool },
    PutBack,
    DeleteCopy,
    Keep,
}

impl AttPick {
    pub fn label(self) -> &'static str {
        match self {
            AttPick::TryAgain => "Try again",
            AttPick::SaveElsewhere => "Save to another folder",
            AttPick::Discard { .. } => "Discard",
            AttPick::PutBack => "Put it back",
            AttPick::DeleteCopy => "Delete copy",
            AttPick::Keep => "Keep",
        }
    }
}

/// What the user picked from the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    None,
    /// Summon the FlashRail launcher window (FlashRail-only top row).
    OpenFlashRail,
    Attention(AttKey, AttPick),
    AttentionNotice(AttKey),
    HeldKept,
    Capture,
    CaptureFullScreen,
    CaptureLastRegion,
    CaptureText,
    CaptureQr,
    CaptureScroll,
    RecentCopy(usize),
    RecentEdit(usize),
    SetFormat(RecordFormat),
    CancelGif,
    CaptureDelayed(u32),
    CancelPending,
    StartRecording(Sound),
    StopRecording,
    AnnotateLastRecording,
    OpenSaveFolder,
    OpenRecordingsFolder,
    Settings,
    About,
    CheckForUpdates,
    ConvertImage,
    ConvertVideo,
    Exit,
}

/// One attention row: what it is about, its line, its picks, and for an
/// unconfirmed final its Discard's question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionItem {
    pub key: AttKey,
    pub label: String,
    pub picks: Vec<AttPick>,
    pub ask: Option<String>,
}

/// Where a recording is, as the Record panel's first row shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordRow {
    Idle,
    Counting,
    Starting,
    Recording,
    Stopping,
    MakingGif,
}

/// What a quitting menu shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finishing {
    pub label: &'static str,
    pub quit_now: bool,
}

/// What the tray menu shows: the keys as set in Settings and what is going on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuState {
    pub capture_key: Option<String>,
    pub full_key: Option<String>,
    pub record_key: Option<String>,
    pub record: RecordRow,
    pub capture_counting: bool,
    pub saving: bool,
    pub sound: Sound,
    pub last_region: bool,
    pub format: RecordFormat,
    pub update: Option<String>,
    pub update_dot: bool,
    pub finishing: Option<Finishing>,
    pub attention: Vec<AttentionItem>,
    pub held_line: Option<String>,
    pub asking: Option<AttKey>,
}

/// The final answer produced when the tray menu closes or picks an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuOutcome {
    Closed,
    Run(TrayEvent),
    Recent { index: usize, edit: bool },
}

/// Keyboard keys handled by [`TrayMenuModel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayKey {
    Escape,
    Tab,
    ArrowDown,
    ArrowUp,
    ArrowRight,
    ArrowLeft,
    Enter,
    Space,
    Other,
}

/// Cursor shape requested by [`TrayMenuModel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCursor {
    Default,
    Pointer,
}

/// Input events routed from the Win32 glass host into [`TrayMenuModel`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrayInput {
    CloseRequested,
    Focused(bool),
    ModifiersChanged { shift: bool },
    KeyPressed(TrayKey),
    CursorLeft,
    /// Pointer move in physical client pixels.
    CursorMoved(i32, i32),
    LeftReleased,
    DpiChanged(f32),
}

/// Side effects requested by [`TrayMenuModel::handle_input`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrayStep {
    pub repaint: bool,
    pub cursor: Option<TrayCursor>,
    /// Resize to `(device_w, device_h)` and shift window top by `dy` (negative when growing upward).
    pub resize: Option<(u32, u32, i32)>,
    pub outcome: Option<MenuOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Run(TrayEvent),
    Sound(Sound),
    Format(RecordFormat),
    Recent(usize),
    Ask(AttKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Row,
    Chip,
    Recent,
}

#[derive(Debug, Clone)]
struct Item {
    kind: Kind,
    rect: (i32, i32, i32, i32),
    label: String,
    icon: Option<Icon>,
    keys: Option<Keys>,
    act: Act,
    enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Keys {
    Caps(Vec<String>),
    Compact(String),
    NotSet,
    Status(&'static str),
    Chevron,
}

#[derive(Debug, Clone, Default)]
struct Layout {
    items: Vec<Item>,
    captions: Vec<(i32, String)>,
    opt_captions: Vec<(i32, &'static str)>,
    notes: Vec<(i32, &'static str)>,
    lines: Vec<(i32, i32, String, u32)>,
    seps: Vec<i32>,
    tiles: Vec<(i32, i32, i32, i32)>,
    h: i32,
}

fn more_words(n: usize) -> String {
    format!("{n} more after these")
}

fn attention_title(n: usize) -> String {
    if n == 1 {
        return "1 save needs your attention".to_owned();
    }
    format!("{n} saves need your attention")
}

fn chip_w(label: &str) -> i32 {
    ui::width(label, chip_style()).ceil() as i32 + 18
}

/// The keys for a row whose label is `label`, from a chord like `"Ctrl + Shift + R"`
/// or `"Ctrl+Shift+R"`.
fn keys_for(label: &str, chord: Option<&str>) -> Keys {
    let Some(chord) = chord.map(str::trim).filter(|c| !c.is_empty()) else {
        return Keys::NotSet;
    };
    let words: Vec<String> = chord
        .split('+')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| short_key(w).to_owned())
        .collect();
    if words.is_empty() {
        return Keys::NotSet;
    }
    let room = RIGHT - (LABEL_X + ui::width(label, row_style()).ceil() as i32 + KEY_GAP);
    let refs: Vec<&str> = words.iter().map(|w| w.as_str()).collect();
    if chord_w(&refs) <= room {
        return Keys::Caps(words);
    }
    let compact = words.join("+");
    Keys::Compact(ui::fit_middle(
        &compact,
        key_style(),
        (room - 2 * CAP_PAD as i32).max(20) as f32,
    ))
}

fn layout(s: &MenuState) -> Layout {
    let mut l = Layout::default();
    let mut y = HEADER_H;
    let mut top = 0;
    let caption = |l: &mut Layout, y: &mut i32, top: &mut i32, text: &str| {
        let band = if l.captions.is_empty() {
            CAP_H
        } else {
            CAP_GAP_H
        };
        l.captions.push((
            *y + band - CAP_ABOVE - ui::line_height(cap_style()).round() as i32,
            text.to_owned(),
        ));
        *y += band;
        *top = *y;
        *y += TILE_PAD;
    };
    let close = |l: &mut Layout, y: &mut i32, top: i32| {
        *y += TILE_PAD;
        l.tiles.push((PAD, top, W - 2 * PAD, *y - top));
    };
    let row = |l: &mut Layout,
               y: &mut i32,
               label: String,
               icon: Option<Icon>,
               keys: Option<Keys>,
               act: Act,
               enabled: bool| {
        let x = PAD + ROW_INSET;
        l.items.push(Item {
            kind: Kind::Row,
            rect: (x, *y, W - 2 * x, ROW_H),
            label,
            icon,
            keys,
            act,
            enabled,
        });
        *y += ROW_H;
    };
    let chips = |l: &mut Layout,
                 y: &mut i32,
                 caption: &'static str,
                 list: &[(&'static str, Act, bool)]| {
        l.opt_captions.push((*y, caption));
        let mut x = TEXT_X + CAPTION_W + 6;
        for &(label, act, enabled) in list {
            let w = chip_w(label);
            l.items.push(Item {
                kind: Kind::Chip,
                rect: (x, *y + (OPT_H - CHIP_H) / 2, w, CHIP_H),
                label: label.to_owned(),
                icon: None,
                keys: None,
                act,
                enabled,
            });
            x += w + 6;
        }
        *y += OPT_H;
    };
    let keys = |label: &str, k: &Option<String>| Some(keys_for(label, k.as_deref()));

    // Quitting: what still finishes, and the way out once there is one.
    if let Some(f) = s.finishing {
        caption(&mut l, &mut y, &mut top, "Quitting");
        let icon = if f.label.contains("update") {
            Icon::Update
        } else if f.label.contains("recording") || f.label.contains("GIF") {
            Icon::Record
        } else {
            Icon::Capture
        };
        row(
            &mut l,
            &mut y,
            f.label.into(),
            Some(icon),
            None,
            Act::Run(TrayEvent::None),
            false,
        );
        close(&mut l, &mut y, top);
        if f.quit_now {
            l.seps.push(y + 8);
            y += SEP_H;
            row(
                &mut l,
                &mut y,
                QUIT_NOW.into(),
                Some(Icon::Quit),
                None,
                Act::Run(TrayEvent::Exit),
                true,
            );
        }
        l.h = y + PAD;
        return l;
    }

    // FlashRail-only top row: opens the launcher directly in the same row style.
    row(
        &mut l,
        &mut y,
        OPEN_FLASHRAIL.into(),
        None,
        None,
        Act::Run(TrayEvent::OpenFlashRail),
        true,
    );
    l.seps.push(y + 3);
    y += OPEN_SEP_H;

    if !s.attention.is_empty() {
        caption(&mut l, &mut y, &mut top, &attention_title(s.attention.len()));
        let room = (RIGHT - LABEL_X) as f32;
        for (n, it) in s.attention.iter().take(ATTENTION_SHOWN).enumerate() {
            if n > 0 {
                y += ITEM_GAP;
            }
            let asking = s.asking == Some(it.key) && it.ask.is_some();
            let x = PAD + ROW_INSET;
            l.items.push(Item {
                kind: Kind::Row,
                rect: (x, y, W - 2 * x, ROW_H),
                label: ui::fit_middle(&it.label, row_style(), room),
                icon: None,
                keys: None,
                act: Act::Run(TrayEvent::AttentionNotice(it.key)),
                enabled: true,
            });
            y += ROW_H;
            if let (Some(ask), true) = (&it.ask, asking) {
                let words = ui::fit_end(&ask.replace("<name>", "copy"), opt_style(), room);
                l.lines.push((y, ASK_H, words, text::SUBLINE));
                y += ASK_H;
            }
            let picks: Vec<(String, Act)> = if asking {
                vec![
                    (
                        "Keep it".to_owned(),
                        Act::Run(TrayEvent::Attention(
                            it.key,
                            AttPick::Discard {
                                delete_unconfirmed: false,
                            },
                        )),
                    ),
                    (
                        "Delete it".to_owned(),
                        Act::Run(TrayEvent::Attention(
                            it.key,
                            AttPick::Discard {
                                delete_unconfirmed: true,
                            },
                        )),
                    ),
                ]
            } else {
                it.picks
                    .iter()
                    .map(|p| {
                        let act = match p {
                            AttPick::Discard { .. } if it.ask.is_some() => Act::Ask(it.key),
                            _ => Act::Run(TrayEvent::Attention(it.key, *p)),
                        };
                        (p.label().to_owned(), act)
                    })
                    .collect()
            };
            let total: i32 = picks.iter().map(|(t, _)| chip_w(t) + 6).sum::<i32>() - 6;
            let mut x = if LABEL_X + total <= RIGHT {
                LABEL_X
            } else {
                TEXT_X
            };
            for (label, act) in picks {
                let w = chip_w(&label);
                l.items.push(Item {
                    kind: Kind::Chip,
                    rect: (x, y + (OPT_H - CHIP_H) / 2, w, CHIP_H),
                    label,
                    icon: None,
                    keys: None,
                    act,
                    enabled: true,
                });
                x += w + 6;
            }
            y += OPT_H;
        }
        let more = s.attention.len().saturating_sub(ATTENTION_SHOWN);
        if more > 0 {
            y += ITEM_GAP;
            l.lines.push((y, MORE_H, more_words(more), text::HINT));
            y += MORE_H;
        }
        close(&mut l, &mut y, top);
    }

    caption(&mut l, &mut y, &mut top, "Capture");
    if s.capture_counting {
        row(
            &mut l,
            &mut y,
            CANCEL_COUNTDOWN.into(),
            Some(Icon::Cancel),
            None,
            Act::Run(TrayEvent::CancelPending),
            true,
        );
    } else {
        row(
            &mut l,
            &mut y,
            "Capture".into(),
            Some(Icon::Capture),
            keys("Capture", &s.capture_key),
            Act::Run(TrayEvent::Capture),
            true,
        );
    }
    row(
        &mut l,
        &mut y,
        "Capture full screen".into(),
        Some(Icon::FullScreen),
        keys("Capture full screen", &s.full_key),
        Act::Run(TrayEvent::CaptureFullScreen),
        true,
    );
    chips(
        &mut l,
        &mut y,
        "Delay",
        &[
            ("3s", Act::Run(TrayEvent::CaptureDelayed(3)), true),
            ("5s", Act::Run(TrayEvent::CaptureDelayed(5)), true),
            ("10s", Act::Run(TrayEvent::CaptureDelayed(10)), true),
        ],
    );
    chips(
        &mut l,
        &mut y,
        "Also",
        &[
            ("Last region", Act::Run(TrayEvent::CaptureLastRegion), s.last_region),
            ("Scroll", Act::Run(TrayEvent::CaptureScroll), cfg!(windows)),
        ],
    );
    chips(
        &mut l,
        &mut y,
        "Read",
        &[
            ("Text", Act::Run(TrayEvent::CaptureText), true),
            ("QR code", Act::Run(TrayEvent::CaptureQr), true),
        ],
    );
    close(&mut l, &mut y, top);

    caption(&mut l, &mut y, &mut top, "Record");
    let idle = s.record == RecordRow::Idle;
    let none = Act::Run(TrayEvent::None);
    match s.record {
        RecordRow::Recording => row(
            &mut l,
            &mut y,
            "Stop recording".into(),
            Some(Icon::Stop),
            keys("Stop recording", &s.record_key),
            Act::Run(TrayEvent::StopRecording),
            true,
        ),
        RecordRow::Counting => row(
            &mut l,
            &mut y,
            CANCEL_COUNTDOWN.into(),
            Some(Icon::Cancel),
            None,
            Act::Run(TrayEvent::CancelPending),
            true,
        ),
        RecordRow::Starting => row(
            &mut l,
            &mut y,
            STARTING.into(),
            Some(Icon::Record),
            None,
            none,
            false,
        ),
        RecordRow::Stopping => row(
            &mut l,
            &mut y,
            FINISHING.into(),
            Some(Icon::Record),
            None,
            none,
            false,
        ),
        RecordRow::MakingGif => row(
            &mut l,
            &mut y,
            "Cancel GIF".into(),
            Some(Icon::Cancel),
            None,
            Act::Run(TrayEvent::CancelGif),
            true,
        ),
        RecordRow::Idle => row(
            &mut l,
            &mut y,
            "Record".into(),
            Some(Icon::Record),
            keys("Record", &s.record_key),
            Act::Run(TrayEvent::StartRecording(s.sound)),
            true,
        ),
    }
    chips(
        &mut l,
        &mut y,
        "Format",
        &[
            ("MP4", Act::Format(RecordFormat::Mp4), idle),
            ("MKV", Act::Format(RecordFormat::Mkv), idle),
            ("GIF", Act::Format(RecordFormat::Gif), idle),
        ],
    );
    if s.format == RecordFormat::Gif {
        l.opt_captions.push((y, "Sound"));
        l.notes.push((y, "GIF has no sound"));
        y += OPT_H;
    } else {
        chips(
            &mut l,
            &mut y,
            "Sound",
            &[
                ("None", Act::Sound(Sound::None), idle),
                ("Mic", Act::Sound(Sound::Mic), idle),
                ("PC", Act::Sound(Sound::System), idle),
                ("Both", Act::Sound(Sound::Both), idle),
            ],
        );
    }
    if s.saving {
        row(
            &mut l,
            &mut y,
            "Annotate last recording".into(),
            Some(Icon::Annotate),
            Some(Keys::Status(FINISHING_SHORT)),
            none,
            false,
        );
    } else {
        row(
            &mut l,
            &mut y,
            "Annotate last recording".into(),
            Some(Icon::Annotate),
            None,
            Act::Run(TrayEvent::AnnotateLastRecording),
            true,
        );
    }
    close(&mut l, &mut y, top);

    caption(&mut l, &mut y, &mut top, "Files");
    chips(
        &mut l,
        &mut y,
        "Open",
        &[
            ("Screenshots", Act::Run(TrayEvent::OpenSaveFolder), true),
            ("Recordings", Act::Run(TrayEvent::OpenRecordingsFolder), true),
        ],
    );
    chips(
        &mut l,
        &mut y,
        "Convert",
        &[
            ("Image", Act::Run(TrayEvent::ConvertImage), true),
            ("Video", Act::Run(TrayEvent::ConvertVideo), true),
        ],
    );
    if let Some(line) = &s.held_line {
        let line = ui::fit_end(line, row_style(), (RIGHT - LABEL_X - CHEVRON_ROOM) as f32);
        row(
            &mut l,
            &mut y,
            line,
            Some(Icon::Info),
            Some(Keys::Chevron),
            Act::Run(TrayEvent::HeldKept),
            true,
        );
    }
    close(&mut l, &mut y, top);

    l.seps.push(y + 8);
    y += SEP_H;
    row(
        &mut l,
        &mut y,
        "Settings".into(),
        Some(Icon::Settings),
        None,
        Act::Run(TrayEvent::Settings),
        true,
    );
    row(
        &mut l,
        &mut y,
        s.update
            .clone()
            .unwrap_or_else(|| "Check for updates".into()),
        Some(Icon::Update),
        None,
        Act::Run(TrayEvent::CheckForUpdates),
        true,
    );
    row(
        &mut l,
        &mut y,
        QUIT.into(),
        Some(Icon::Quit),
        None,
        Act::Run(TrayEvent::Exit),
        true,
    );
    l.h = y + PAD;
    l
}

/// Top of the Recent pane's thumbnail grid (aligned with the first section panel).
fn recent_grid_y() -> i32 {
    HEADER_H + ROW_H + OPEN_SEP_H + CAP_H
}

/// The first section title's top (the Recent pane's title sits level with it).
fn first_caption_top() -> i32 {
    recent_grid_y() - CAP_ABOVE - ui::line_height(cap_style()).round() as i32
}

/// The menu's layout with the Recent pane's cells, one per kept capture.
fn full_layout(s: &MenuState, recent: Option<usize>) -> Layout {
    let mut l = layout(s);
    if let Some(n) = recent {
        let (x0, y0) = (W + 16, recent_grid_y());
        for i in 0..n.min(RECENT_KEEP) {
            let (c, r) = ((i % RECENT_COLS) as i32, (i / RECENT_COLS) as i32);
            l.items.push(Item {
                kind: Kind::Recent,
                rect: (
                    x0 + c * (CELL.0 + CELL_GAP),
                    y0 + r * (CELL.1 + CELL_GAP),
                    CELL.0,
                    CELL.1,
                ),
                label: String::new(),
                icon: None,
                keys: None,
                act: Act::Recent(i),
                enabled: true,
            });
        }
    }
    l
}

/// Where the line under the Recent grid goes: its top.
fn recent_caption_y() -> i32 {
    let rows = RECENT_KEEP.div_ceil(RECENT_COLS) as i32;
    recent_grid_y() + rows * (CELL.1 + CELL_GAP) + 4
}

/// Where the menu's top left goes for a click at `click`, given its `size`
/// and the work area (`left, top, right, bottom`) of that screen.
pub fn place(
    click: (i32, i32),
    size: (i32, i32),
    work: (i32, i32, i32, i32),
    gap: i32,
) -> (i32, i32) {
    let ((cx, cy), (w, h), (l, t, r, b)) = (click, size, work);
    let above = cy.min(b) - gap - h;
    let y = if above >= t + gap {
        above
    } else {
        cy.max(t) + gap
    };
    let x = if cx + w <= r - gap { cx } else { cx - w };
    (
        x.clamp(l + gap, (r - gap - w).max(l + gap)),
        y.clamp(t + gap, (b - gap - h).max(t + gap)),
    )
}

/// A click inside the work area came from Windows' hidden-icons popup, which
/// closes as soon as the menu takes focus: move it onto the edge the taskbar
/// stands on. A click on the taskbar, or with auto-hide (no taskbar edge), is kept.
pub fn onto_taskbar(
    click: (i32, i32),
    work: (i32, i32, i32, i32),
    monitor: (i32, i32, i32, i32),
) -> (i32, i32) {
    let ((cx, cy), (l, t, r, b), (ml, mt, mr, mb)) = (click, work, monitor);
    if !(cx >= l && cx < r && cy >= t && cy < b) {
        return click;
    }
    if b < mb {
        (cx, b)
    } else if t > mt {
        (cx, t)
    } else if l > ml {
        (l, cy)
    } else if r < mr {
        (r, cy)
    } else {
        click
    }
}

/// Pure, OS-handle-free state and renderer for FlashRail's glass tray menu.
pub struct TrayMenuModel {
    state: MenuState,
    layout: Layout,
    hovered_idx: Option<usize>,
    cache: Sprites,
    had_focus: bool,
    fg_at_open: isize,
    self_hwnd: isize,
    opened: Instant,
    recent: Option<Arc<Vec<RecentEntry>>>,
    shift: bool,
    pub outcome: Option<MenuOutcome>,
    glass: bool,
    field: Option<LightField>,
    sound_touched: bool,
    pending_sound: Option<Sound>,
    pending_format: Option<RecordFormat>,
    grows_up: bool,
    dpi: Dpi,
    thumbs: Option<(f32, Vec<image::RgbaImage>)>,
}

impl TrayMenuModel {
    /// Plans placement and creates a new tray menu model for `click` on `work`/`monitor` at `scale`.
    /// Returns `(model, physical_origin, physical_size)`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        click: (i32, i32),
        work: (i32, i32, i32, i32),
        monitor: (i32, i32, i32, i32),
        scale: f64,
        state: MenuState,
        recent: Option<Arc<Vec<RecentEntry>>>,
        glass: bool,
        fg_at_open: isize,
    ) -> (Self, (i32, i32), (u32, u32)) {
        let lay = full_layout(&state, recent.as_ref().map(|r| r.len()));
        let width = W + if recent.is_some() { COL_W } else { 0 };
        let click = onto_taskbar(click, work, monitor);
        let dpi = Dpi::plan(scale, (width as u32, lay.h as u32), Some(work));
        let (dw, dh) = dpi.device();
        let (x, y) = place(click, (dw as i32, dh as i32), work, dpi.px(GAP));
        let grows_up = y + dh as i32 <= click.1;
        let model = TrayMenuModel {
            state,
            layout: lay,
            hovered_idx: None,
            cache: Sprites::default(),
            had_focus: false,
            fg_at_open,
            self_hwnd: 0,
            opened: Instant::now(),
            recent,
            shift: false,
            outcome: None,
            glass,
            field: None,
            sound_touched: false,
            pending_sound: None,
            pending_format: None,
            grows_up,
            dpi,
            thumbs: None,
        };
        (model, (x, y), (dw, dh))
    }

    pub fn set_self_hwnd(&mut self, hwnd: isize) {
        self.self_hwnd = hwnd;
    }

    pub fn sound(&self) -> Sound {
        self.state.sound
    }

    pub fn sound_touched(&self) -> bool {
        self.sound_touched
    }

    pub fn format(&self) -> RecordFormat {
        self.state.format
    }

    pub fn take_pref_changes(&mut self) -> (Option<Sound>, Option<RecordFormat>) {
        (self.pending_sound.take(), self.pending_format.take())
    }

    pub fn take_outcome(&mut self) -> Option<MenuOutcome> {
        self.outcome.take()
    }

    pub fn device_size(&self) -> (u32, u32) {
        self.dpi.device()
    }

    /// Closes when the user moved to another window even though Windows never
    /// granted focus to the tray menu, once [`FOREGROUND_GRACE`] has elapsed.
    pub fn tick(&mut self, now: Instant, fg_now: isize) -> Option<MenuOutcome> {
        if !self.had_focus
            && self.outcome.is_none()
            && now.saturating_duration_since(self.opened) > FOREGROUND_GRACE
            && fg_now != self.fg_at_open
            && fg_now != self.self_hwnd
        {
            self.outcome = Some(MenuOutcome::Closed);
        }
        self.outcome
    }

    /// When the grace period ends for a menu that has not yet received focus.
    pub fn next_grace_deadline(&self, now: Instant) -> Option<Instant> {
        let looked = self.opened + FOREGROUND_GRACE + Duration::from_millis(1);
        (!self.had_focus && self.outcome.is_none() && looked > now).then_some(looked)
    }

    pub fn handle_input(&mut self, input: TrayInput) -> TrayStep {
        let mut step = TrayStep::default();
        match input {
            TrayInput::CloseRequested => self.close(&mut step),
            TrayInput::Focused(true) => self.had_focus = true,
            TrayInput::Focused(false) => {
                if self.had_focus {
                    self.close(&mut step);
                }
            }
            TrayInput::ModifiersChanged { shift } => {
                self.shift = shift;
            }
            TrayInput::KeyPressed(key) => match key {
                TrayKey::Escape => self.close(&mut step),
                TrayKey::Tab => self.step_keyboard(if self.shift { -1 } else { 1 }, &mut step),
                TrayKey::ArrowDown | TrayKey::ArrowRight => self.step_keyboard(1, &mut step),
                TrayKey::ArrowUp | TrayKey::ArrowLeft => self.step_keyboard(-1, &mut step),
                TrayKey::Enter | TrayKey::Space => {
                    if let Some(i) = self.hovered_idx {
                        self.activate(i, &mut step);
                    }
                }
                TrayKey::Other => {}
            },
            TrayInput::CursorLeft => self.set_hover(None, &mut step),
            TrayInput::CursorMoved(px, py) => {
                let (x, y) = self.dpi.to_logical((px as f64, py as f64));
                let hit = self.hit(x, y);
                step.cursor = Some(if hit.is_some() {
                    TrayCursor::Pointer
                } else {
                    TrayCursor::Default
                });
                self.set_hover(hit, &mut step);
            }
            TrayInput::LeftReleased => {
                if let Some(i) = self.hovered_idx {
                    self.activate(i, &mut step);
                }
            }
            TrayInput::DpiChanged(scale) => {
                let next = sanitize_scale(scale);
                if (next - self.dpi.s).abs() > 1e-3 {
                    let old_h = self.dpi.device().1 as i32;
                    let logical = self.dpi.logical();
                    self.dpi = Dpi::plan(f64::from(next), logical, None);
                    self.field = None;
                    self.thumbs = None;
                    let (nw, nh) = self.dpi.device();
                    let dy = if self.grows_up {
                        old_h - nh as i32
                    } else {
                        0
                    };
                    step.resize = Some((nw, nh, dy));
                    step.repaint = true;
                }
            }
        }
        step
    }

    fn close(&mut self, step: &mut TrayStep) {
        if self.outcome.is_none() {
            self.outcome = Some(MenuOutcome::Closed);
            step.outcome = self.outcome;
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.layout.items.iter().position(|it| {
            let (ix, iy, iw, ih) = it.rect;
            it.enabled && x >= ix && x < ix + iw && y >= iy && y < iy + ih
        })
    }

    fn set_hover(&mut self, h: Option<usize>, step: &mut TrayStep) {
        if h != self.hovered_idx {
            self.hovered_idx = h;
            step.repaint = true;
        }
    }

    fn step_keyboard(&mut self, dir: i32, step: &mut TrayStep) {
        let n = self.layout.items.len() as i32;
        if n == 0 {
            return;
        }
        let mut i = match self.hovered_idx {
            Some(i) => i as i32,
            None => {
                if dir > 0 {
                    -1
                } else {
                    n
                }
            }
        };
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if self.layout.items[i as usize].enabled {
                self.set_hover(Some(i as usize), step);
                return;
            }
        }
    }

    fn activate(&mut self, i: usize, step: &mut TrayStep) {
        let Some(it) = self.layout.items.get(i) else {
            return;
        };
        if !it.enabled || self.outcome.is_some() {
            return;
        }
        let recent_n = self.recent.as_ref().map(|r| r.len());
        match it.act {
            Act::Run(ev) => {
                self.outcome = Some(MenuOutcome::Run(ev));
                step.outcome = self.outcome;
            }
            Act::Recent(index) => {
                self.outcome = Some(MenuOutcome::Recent {
                    index,
                    edit: self.shift,
                });
                step.outcome = self.outcome;
            }
            Act::Sound(o) => {
                self.state.sound = o;
                self.sound_touched = true;
                self.pending_sound = Some(o);
                self.layout = full_layout(&self.state, recent_n);
                step.repaint = true;
            }
            Act::Format(format) => {
                self.state.format = format;
                self.pending_format = Some(format);
                self.layout = full_layout(&self.state, recent_n);
                step.repaint = true;
            }
            Act::Ask(key) => {
                self.state.asking = Some(key);
                let before = self.layout.h;
                self.layout = full_layout(&self.state, recent_n);
                if self.layout.h != before {
                    let old_h = self.dpi.device().1 as i32;
                    let logical = (self.dpi.logical().0, self.layout.h as u32);
                    let next_dpi = Dpi::plan(f64::from(self.dpi.s), logical, None);
                    let (nw, nh) = next_dpi.device();
                    self.dpi = next_dpi;
                    self.field = None;
                    let dy = if self.grows_up {
                        old_h - nh as i32
                    } else {
                        0
                    };
                    step.resize = Some((nw, nh, dy));
                }
                let keep = self.layout.items.iter().position(|i| i.label == "Keep it");
                self.set_hover(keep, step);
                step.repaint = true;
            }
        }
    }

    /// Renders the menu into a `width x height` top-down 32bpp pixel buffer and
    /// applies premultiplied glass alpha via [`glass::present_at`].
    pub fn render_into(&mut self, buf: &mut [u32], width: u32, height: u32) {
        let (fw, fh) = (width as usize, height as usize);
        if fw == 0 || fh == 0 || buf.len() < fw * fh {
            return;
        }
        let s = self.dpi.s;
        let look = lk::current();
        let field = match self.field.take() {
            Some(f) if f.fits(width, height, s, Expression::Menu) => f,
            _ => LightField::new(width, height, s, Expression::Menu),
        };
        self.cache.set_scale(s);
        if let Some(recent) = self.recent.as_deref() {
            if self.thumbs.as_ref().is_none_or(|(at, _)| *at != s) {
                self.thumbs = Some((
                    s,
                    recent.iter().map(|e| device_thumb(&e.thumb, s)).collect(),
                ));
            }
        }
        let thumbs = self.thumbs.as_ref().map(|(_, t)| t.as_slice());
        let logical = self.dpi.logical();
        {
            let mut dev = Pixels::new(buf, fw, fh);
            let mut out = Scaled::at(&mut dev, s, (0, 0), (logical.0 as i32, logical.1 as i32));
            draw_with(
                &mut out,
                &mut self.cache,
                look,
                &field,
                &self.layout,
                self.hovered_idx,
                &self.state,
                self.recent.as_deref().map(|v| v.as_slice()),
                thumbs,
            );
        }
        self.field = Some(field);
        glass::present_at(
            buf,
            fw,
            look.menu_glass().opacity,
            self.glass,
            glass::Faces::opaque(&opaque_rects(&self.layout, &self.state)),
            s,
        );
    }
}

/// What presents opaque in the menu: the chips, the keycaps, and the Recent tiles.
fn opaque_rects(l: &Layout, s: &MenuState) -> Vec<glass::Opaque> {
    let key = lk::radius::KEY;
    l.items
        .iter()
        .filter_map(|it| match (&it.kind, &it.keys) {
            (Kind::Chip, _) => {
                let picked = it.act == Act::Sound(s.sound) || it.act == Act::Format(s.format);
                (it.enabled || picked).then_some((it.rect.0, it.rect.1, it.rect.2, it.rect.3, key))
            }
            (Kind::Recent, _) => Some((
                it.rect.0,
                it.rect.1,
                it.rect.2,
                it.rect.3,
                lk::radius::TILE,
            )),
            (Kind::Row, Some(Keys::Caps(words))) => {
                let refs: Vec<&str> = words.iter().map(|w| w.as_str()).collect();
                let w = chord_w(&refs);
                Some((RIGHT - w, it.rect.1 + (it.rect.3 - 20) / 2, w, 20, key))
            }
            (Kind::Row, Some(Keys::Compact(t))) => {
                let w = chord_w(&[t.as_str()]);
                Some((RIGHT - w, it.rect.1 + (it.rect.3 - 20) / 2, w, 20, key))
            }
            _ => None,
        })
        .collect()
}

fn body(
    out: &mut dyn PixelWriter,
    cache: &mut Sprites,
    look: Look,
    field: &LightField,
    l: &Layout,
) {
    let tint = look.menu_glass().tint;
    field.draw(out, tint);
    for &(x, y, w, h) in &l.tiles {
        field.draw_smooth(out, tint, (x, y, w, h));
        lp::blit(
            out,
            &widgets::sprite(cache, WKey::Tile { w, h, on: tint }, look),
            x,
            y,
            1.0,
        );
    }
}

fn top_of(band_y: i32, band_h: i32, style: Style) -> i32 {
    band_y + ((band_h as f32 - ui::line_height(style)) / 2.0).round() as i32
}

fn put(out: &mut dyn PixelWriter, x: f32, top: i32, s: &str, style: Style, color: u32) -> f32 {
    x + ui::draw_top(out, x, top, s, style, color, Curve::Light)
}

fn chevron_right(out: &mut dyn PixelWriter, x: i32, y: i32, color: u32) {
    let mut m = Mask::new_at(10, 10, out.scale());
    strip::stroke(&mut m, (3.5, 2.0), (6.5, 5.0), 1.4);
    strip::stroke(&mut m, (6.5, 5.0), (3.5, 8.0), 1.4);
    icon::blit_mask(out, &m, x, y, color);
}

/// Crisp 15 px launcher search icon for the "Open FlashRail" row.
fn launcher_icon_mask(k: f32) -> Mask {
    let mut m = Mask::new_at(15, 15, k);
    icon::ring(&mut m, 6.2, 6.2, 4.2, 1.3);
    icon::stroke(&mut m, (9.4, 9.4), (13.0, 13.0), 1.5);
    m
}

/// FlashRail's header mark averaged down from the embedded 64 px PNG to
/// `round(size * k)` device pixels, cached per scale on the UI thread.
fn brand_logo_at(size: u32, k: f32) -> Rc<Sprite> {
    thread_local! {
        static CACHE: RefCell<Vec<((u32, u32), Rc<Sprite>)>> = const { RefCell::new(Vec::new()) };
    }
    let key = (size, k.to_bits());
    CACHE.with(|cache| {
        if let Some((_, sp)) = cache.borrow().iter().find(|(at, _)| *at == key) {
            return sp.clone();
        }
        let raw = include_bytes!("../../res/brand/png/icon-64.png");
        let src = image::load_from_memory(raw)
            .map(|i| i.to_rgba8())
            .unwrap_or_else(|_| image::RgbaImage::new(64, 64));
        let side = ((size as f32 * k).round().max(1.0)) as u32;
        let scaled = if src.dimensions() == (side, side) {
            src
        } else {
            averaged(&src, side, side)
        };
        let mut sp = Sprite::new(side as usize, side as usize, 0, 0);
        sp.k = k;
        for (i, p) in scaled.pixels().enumerate() {
            let a = p[3] as f32 / 255.0;
            sp.px[i] = [
                (p[0] as f32 / 255.0) * a,
                (p[1] as f32 / 255.0) * a,
                (p[2] as f32 / 255.0) * a,
                a,
            ];
        }
        let sp = Rc::new(sp.freeze());
        cache.borrow_mut().push((key, sp.clone()));
        sp
    })
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn draw(
    out: &mut dyn PixelWriter,
    cache: &mut Sprites,
    look: Look,
    field: &LightField,
    l: &Layout,
    hovered_idx: Option<usize>,
    s: &MenuState,
    recent: Option<&[RecentEntry]>,
) {
    let thumbs: Option<Vec<image::RgbaImage>> = recent.map(|r| {
        r.iter()
            .map(|e| device_thumb(&e.thumb, out.scale()))
            .collect()
    });
    draw_with(
        out,
        cache,
        look,
        field,
        l,
        hovered_idx,
        s,
        recent,
        thumbs.as_deref(),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_with(
    out: &mut dyn PixelWriter,
    cache: &mut Sprites,
    look: Look,
    field: &LightField,
    l: &Layout,
    hovered_idx: Option<usize>,
    s: &MenuState,
    recent: Option<&[RecentEntry]>,
    thumbs: Option<&[image::RgbaImage]>,
) {
    body(out, cache, look, field, l);
    let (w, _) = out.size();
    let k = out.scale();
    lp::blit(out, &brand_logo_at(22, k), TEXT_X, (HEADER_H - 22) / 2, 1.0);
    let name = Style::new(14.0, Weight::SemiBold);
    put(
        out,
        (TEXT_X + 22 + 9) as f32,
        top_of(0, HEADER_H, name),
        "FlashRail",
        name,
        text::PRIMARY,
    );
    let vs = Style::new(11.0, Weight::Regular).tabular();
    let v = SHOWN_VERSION;
    let right = if w > W { w - 16 - 1 } else { RIGHT };
    put(
        out,
        right as f32 - ui::width(v, vs),
        top_of(0, HEADER_H, vs),
        v,
        vs,
        text::CAPTION,
    );

    for (y, t) in &l.captions {
        put(out, TEXT_X as f32, *y, t, cap_style(), text::SUBLINE);
    }
    for &(y, t) in &l.opt_captions {
        put(
            out,
            TEXT_X as f32,
            top_of(y, OPT_H, opt_style()),
            t,
            opt_style(),
            text::CAPTION,
        );
    }
    for &(y, t) in &l.notes {
        put(
            out,
            (TEXT_X + CAPTION_W + 6) as f32,
            top_of(y, OPT_H, opt_style()),
            t,
            opt_style(),
            text::CAPTION,
        );
    }
    for (y, h, t, ink) in &l.lines {
        put(
            out,
            LABEL_X as f32,
            top_of(*y, *h, opt_style()),
            t,
            opt_style(),
            *ink,
        );
    }
    for &y in &l.seps {
        lk::lighten(out, PAD, y, W - 2 * PAD, 1, 0.06);
    }

    for (i, it) in l.items.iter().enumerate() {
        let hot = hovered_idx == Some(i) && it.enabled;
        let (x, y, iw, ih) = it.rect;
        match it.kind {
            Kind::Row => {
                if hot {
                    let slab = widgets::sprite(cache, WKey::Slab { w: iw, h: ih }, look);
                    lp::blit(out, &slab, x, y, 1.0);
                }
                let quit = it.label == QUIT;
                let status = !it.enabled && it.act == Act::Run(TrayEvent::None);
                let news = it.act == Act::Run(TrayEvent::HeldKept);
                let color = if status || news {
                    text::SUBLINE
                } else if !it.enabled {
                    text::DISABLED
                } else if quit {
                    text::SUBLINE
                } else {
                    text::MENU
                };
                let stop = it.act == Act::Run(TrayEvent::StopRecording);
                let icon_color = if status {
                    text::HINT
                } else if !it.enabled {
                    text::DISABLED
                } else if stop {
                    lk::spectral::snap::REC_RED
                } else if hot {
                    text::SELECTED
                } else {
                    text::CAPTION
                };
                if let Some(ic) = it.icon {
                    icon::blit_mask(
                        out,
                        &icon::mask_at(ic, 15, k),
                        TEXT_X,
                        y + (ih - 15) / 2,
                        icon_color,
                    );
                } else if it.act == Act::Run(TrayEvent::OpenFlashRail) {
                    icon::blit_mask(
                        out,
                        &launcher_icon_mask(k),
                        TEXT_X,
                        y + (ih - 15) / 2,
                        icon_color,
                    );
                }
                if matches!(it.act, Act::Run(TrayEvent::AttentionNotice(_))) {
                    let m = WARN_MARK as i32;
                    mark::mark(
                        out,
                        TEXT_X,
                        y + (ih - m) / 2,
                        WARN_MARK,
                        true,
                        look.scheme.warn(),
                    );
                }
                let end = put(
                    out,
                    LABEL_X as f32,
                    top_of(y, ih, row_style()),
                    &it.label,
                    row_style(),
                    color,
                );
                if it.act == Act::Run(TrayEvent::CheckForUpdates) && s.update_dot {
                    let mut m = Mask::new_at(6, 6, k);
                    icon::disc(&mut m, 3.0, 3.0, 3.0);
                    icon::blit_mask(out, &m, end.ceil() as i32 + 8, y + ih / 2 - 3, 0xFFFFFF);
                }
                match &it.keys {
                    Some(Keys::NotSet) => {
                        let ns = Style::new(11.5, Weight::Regular);
                        put(
                            out,
                            RIGHT as f32 - ui::width("Not set", ns),
                            top_of(y, ih, ns),
                            "Not set",
                            ns,
                            text::CAPTION,
                        );
                    }
                    Some(Keys::Caps(words)) => {
                        let words: Vec<&str> = words.iter().map(|w| w.as_ref()).collect();
                        chord(out, cache, look, RIGHT, y + (ih - 20) / 2, &words);
                    }
                    Some(Keys::Compact(t)) => {
                        chord(out, cache, look, RIGHT, y + (ih - 20) / 2, &[t.as_ref()]);
                    }
                    Some(Keys::Status(t)) => {
                        let ns = Style::new(11.5, Weight::Regular);
                        put(
                            out,
                            RIGHT as f32 - ui::width(t, ns),
                            top_of(y, ih, ns),
                            t,
                            ns,
                            text::HINT,
                        );
                    }
                    Some(Keys::Chevron) => {
                        let ink = if hot { text::SELECTED } else { text::CAPTION };
                        chevron_right(out, RIGHT - 10, y + (ih - 10) / 2, ink);
                    }
                    None => {}
                }
            }
            Kind::Chip => {
                let picked = it.act == Act::Sound(s.sound) || it.act == Act::Format(s.format);
                let state = if !it.enabled {
                    WState::Disabled
                } else if hot {
                    WState::Hover
                } else {
                    WState::Rest
                };
                let chip = widgets::sprite(
                    cache,
                    WKey::PanelChip {
                        w: iw,
                        h: ih,
                        picked,
                        state,
                    },
                    look,
                );
                lp::blit(out, &chip, x, y, 1.0);
                let color = if picked && it.enabled {
                    text::PRIMARY
                } else if picked {
                    text::HINT
                } else if !it.enabled {
                    text::DISABLED
                } else {
                    text::CHIP
                };
                let tw = ui::width(&it.label, chip_style());
                ui::draw_top(
                    out,
                    x as f32 + ((iw as f32 - tw) / 2.0).round(),
                    top_of(y, ih, chip_style()),
                    &it.label,
                    chip_style(),
                    color,
                    Curve::Light,
                );
            }
            Kind::Recent => {}
        }
    }
    if let (Some(list), Some(thumbs)) = (recent, thumbs) {
        draw_recent(out, cache, look, l, hovered_idx, list, thumbs);
    }
}

fn device_thumb(thumb: &image::RgbaImage, s: f32) -> image::RgbaImage {
    let (tw, th) = thumb.dimensions();
    let (bw, bh) = RECENT_THUMB;
    let k = (bw as f32 / tw.max(1) as f32)
        .min(bh as f32 / th.max(1) as f32)
        .min(1.0);
    let logical = |v: u32| ((v as f32 * k).round() as u32).max(1);
    let device = |v: u32| (to_device(logical(v) as f32, s) as u32).clamp(1, v.max(1));
    let (dw, dh) = (device(tw), device(th));
    if (dw, dh) == (tw, th) {
        return thumb.clone();
    }
    averaged(thumb, dw, dh)
}

fn thumb_spot(tile: (i32, i32, i32, i32), laid: (u32, u32), s: f32, o: (i32, i32)) -> (i32, i32) {
    let d = |v: i32| to_device(v as f32, s);
    let (x, y, w, h) = tile;
    (
        o.0 + d(x) + (d(x + w) - d(x) - laid.0 as i32) / 2,
        o.1 + d(y) + (d(y + h) - d(y) - laid.1 as i32) / 2,
    )
}

fn averaged(img: &image::RgbaImage, w: u32, h: u32) -> image::RgbaImage {
    let (sw, sh) = img.dimensions();
    let (kx, ky) = (sw as f32 / w as f32, sh as f32 / h as f32);
    image::RgbaImage::from_fn(w, h, |x, y| {
        let (x0, x1, y0, y1) = (
            x as f32 * kx,
            (x + 1) as f32 * kx,
            y as f32 * ky,
            (y + 1) as f32 * ky,
        );
        let mut sum = [0.0f32; 4];
        let mut area = 0.0;
        for sy in y0.floor() as u32..(y1.ceil() as u32).min(sh) {
            let wy = (y1.min(sy as f32 + 1.0) - y0.max(sy as f32)).max(0.0);
            for sx in x0.floor() as u32..(x1.ceil() as u32).min(sw) {
                let wgt = wy * (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)).max(0.0);
                let p = img.get_pixel(sx, sy).0;
                let a = p[3] as f32 / 255.0 * wgt;
                for c in 0..3 {
                    sum[c] += p[c] as f32 * a;
                }
                sum[3] += a;
                area += wgt;
            }
        }
        let alpha = if area > 0.0 { sum[3] / area } else { 0.0 };
        let ch = |c: usize| {
            if sum[3] > 0.0 {
                (sum[c] / sum[3]).round().clamp(0.0, 255.0) as u8
            } else {
                0
            }
        };
        image::Rgba([
            ch(0),
            ch(1),
            ch(2),
            (alpha * 255.0).round().clamp(0.0, 255.0) as u8,
        ])
    })
}

fn chord_w(words: &[&str]) -> i32 {
    let plus = ui::width("+", key_style());
    let keys: f32 = words.iter().map(|w| ui::width(w, key_style())).sum();
    let between = (words.len().saturating_sub(1)) as f32 * (2.0 * CHORD_GAP + plus);
    ((keys + between + 2.0 * CAP_PAD).ceil() as i32).max(20)
}

fn chord(
    out: &mut dyn PixelWriter,
    cache: &mut Sprites,
    look: Look,
    right: i32,
    y: i32,
    words: &[&str],
) {
    let cw = chord_w(words);
    let x = right - cw;
    let cap = widgets::sprite(
        cache,
        WKey::Key {
            w: cw,
            h: 20,
            small: true,
        },
        look,
    );
    lp::blit(out, &cap, x, y, 1.0);
    let keys: f32 = words.iter().map(|w| ui::width(w, key_style())).sum();
    let plus = ui::width("+", key_style());
    let inner = keys + (words.len().saturating_sub(1)) as f32 * (2.0 * CHORD_GAP + plus);
    let mut pen = x as f32 + ((cw as f32 - inner) / 2.0).round();
    let top = top_of(y, 19, key_style());
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            pen = put(out, pen + CHORD_GAP, top, "+", key_style(), text::CAPTION) + CHORD_GAP;
        }
        pen = put(out, pen, top, word, key_style(), text::SMALL_KEY);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_recent(
    out: &mut dyn PixelWriter,
    cache: &mut Sprites,
    look: Look,
    l: &Layout,
    hovered_idx: Option<usize>,
    recent: &[RecentEntry],
    thumbs: &[image::RgbaImage],
) {
    let x0 = W;
    lk::lighten(out, x0, HEADER_H + 8, 1, l.h - HEADER_H - 16, 0.06);
    put(
        out,
        (x0 + 16) as f32,
        first_caption_top(),
        "Recent",
        cap_style(),
        text::SUBLINE,
    );
    let mut hovered_entry: Option<&RecentEntry> = None;
    for (i, it) in l.items.iter().enumerate() {
        let Act::Recent(n) = it.act else { continue };
        let Some(e) = recent.get(n) else { continue };
        let hot = hovered_idx == Some(i);
        if hot {
            hovered_entry = Some(e);
        }
        let (x, y, cw, ch) = it.rect;
        let tile = widgets::sprite(
            cache,
            WKey::Tile {
                w: cw,
                h: ch,
                on: look.menu_glass().tint,
            },
            look,
        );
        lp::blit(out, &tile, x, y, 1.0);
        let Some(thumb) = thumbs.get(n) else {
            continue;
        };
        let (tw, th) = (e.thumb.width(), e.thumb.height());
        let (bw, bh) = RECENT_THUMB;
        let k = (bw as f32 / tw.max(1) as f32)
            .min(bh as f32 / th.max(1) as f32)
            .min(1.0);
        let (lw, lh) = (
            ((tw as f32 * k).round() as i32).max(1),
            ((th as f32 * k).round() as i32).max(1),
        );
        let (tx, ty) = (x + (cw - lw) / 2, y + (ch - lh) / 2);
        let centred =
            |s: f32, o: (i32, i32)| thumb_spot((x, y, cw, ch), thumb.dimensions(), s, o);
        let lay = |dev: &mut dyn PixelWriter, tx: i32, ty: i32| {
            let (fw, fh) = dev.size();
            for (px, py, p) in thumb.enumerate_pixels() {
                let (bx, by) = (tx + px as i32, ty + py as i32);
                if bx >= 0 && by >= 0 && bx < fw && by < fh {
                    let under = dev.read(bx, by);
                    let c = ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32;
                    dev.put(bx, by, mix(under, c, p[3] as u32));
                }
            }
        };
        let laid = on_device(out, |dev, s, o| {
            let (dx, dy) = centred(s, o);
            lay(dev, dx, dy);
        });
        if laid.is_none() {
            lay(out, tx, ty);
        }
        if hot {
            let ring = widgets::sprite(
                cache,
                WKey::FocusRing {
                    w: cw,
                    h: ch,
                    r: 8,
                },
                look,
            );
            lp::blit(out, &ring, x, y, 1.0);
            lp::blit(out, &ring, x, y, 1.0);
        }
    }
    let cy = recent_caption_y();
    let ss = Style::new(12.0, Weight::Regular);
    match hovered_entry {
        Some(e) => {
            put(
                out,
                (x0 + 16) as f32,
                cy,
                &e.caption().replace("  ", " \u{00B7} "),
                ss,
                text::SUBLINE,
            );
        }
        None if recent.is_empty() => {
            let gy = recent_grid_y();
            put(
                out,
                (x0 + 16) as f32,
                gy + 4,
                "Nothing yet",
                row_style(),
                text::MENU,
            );
            put(
                out,
                (x0 + 16) as f32,
                gy + 4 + 17 + 4,
                "Captures you copy or save show here.",
                ss,
                text::CAPTION,
            );
        }
        None => {
            let mut x = put(out, (x0 + 16) as f32, cy, "Click copies,", ss, text::CAPTION) + 6.0;
            let cw = chord_w(&["Shift"]);
            chord(out, cache, look, x as i32 + cw, cy - 2, &["Shift"]);
            x += cw as f32 + 6.0;
            put(out, x, cy, "+ click edits", ss, text::CAPTION);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_survives_the_message() {
        for at in [(0, 0), (1919, 1079), (-1280, 400), (3839, -10)] {
            assert_eq!(unpack(pack(at)), at);
        }
    }

    #[test]
    fn open_summons_and_quit_quits() {
        assert!(matches!(
            chosen(OPEN),
            Some(Command::Summon(Summon::Show { .. }))
        ));
        assert!(matches!(
            chosen(SETTINGS),
            Some(Command::OpenSettings(None))
        ));
        assert!(matches!(
            chosen(QUIT_ID_FOR_TEST),
            Some(Command::InteractiveQuit)
        ));
        assert!(
            chosen(0).is_none(),
            "a menu closed without a choice did something"
        );
    }

    const QUIT_ID_FOR_TEST: usize = super::QUIT_NATIVE_ID;

    fn state() -> MenuState {
        MenuState {
            capture_key: Some("Print Screen".into()),
            full_key: None,
            record_key: Some("Ctrl + Shift + R".into()),
            record: RecordRow::Idle,
            capture_counting: false,
            saving: false,
            sound: Sound::None,
            last_region: true,
            format: RecordFormat::Mp4,
            update: None,
            update_dot: false,
            finishing: None,
            attention: Vec::new(),
            held_line: None,
            asking: None,
        }
    }

    fn attention() -> Vec<AttentionItem> {
        vec![
            AttentionItem {
                key: AttKey::Parked(RecId(1)),
                label: "FlashRail 2026-11-27 at 21.14.03.mp4".into(),
                picks: vec![
                    AttPick::TryAgain,
                    AttPick::SaveElsewhere,
                    AttPick::Discard {
                        delete_unconfirmed: false,
                    },
                ],
                ask: Some("Also delete the unconfirmed <name> on NAS?".into()),
            },
            AttentionItem {
                key: AttKey::Parked(RecId(2)),
                label: "demo.mkv".into(),
                picks: vec![
                    AttPick::PutBack,
                    AttPick::Discard {
                        delete_unconfirmed: false,
                    },
                ],
                ask: None,
            },
            AttentionItem {
                key: AttKey::Held(3),
                label: "notes.png".into(),
                picks: vec![AttPick::PutBack, AttPick::DeleteCopy],
                ask: None,
            },
        ]
    }

    fn field(w: usize, h: usize) -> LightField {
        LightField::new(w as u32, h as u32, 1.0, Expression::Menu)
    }

    fn find<'a>(l: &'a Layout, label: &str) -> &'a Item {
        l.items
            .iter()
            .find(|i| i.label == label)
            .unwrap_or_else(|| panic!("no {label}"))
    }

    #[test]
    fn open_flashrail_row_sits_at_top_and_summons_launcher() {
        let l = layout(&state());
        let first = &l.items[0];
        assert_eq!(first.label, OPEN_FLASHRAIL);
        assert_eq!(first.act, Act::Run(TrayEvent::OpenFlashRail));
        assert!(first.enabled);
        assert_eq!(first.rect.1, HEADER_H);
    }

    #[test]
    fn the_attention_group_lists_each_row_with_its_picks() {
        let s = MenuState {
            attention: attention(),
            ..state()
        };
        let l = layout(&s);
        assert_eq!(l.captions[0].1, "3 saves need your attention");
        assert_eq!(l.captions[1].1, "Capture");
        assert_eq!(
            find(&l, "demo.mkv").act,
            Act::Run(TrayEvent::AttentionNotice(AttKey::Parked(RecId(2))))
        );
        assert!(
            l.items.iter().all(|i| i.label != "notes.png"),
            "two rows at most"
        );
        assert_eq!(
            find(&l, "Discard").act,
            Act::Ask(AttKey::Parked(RecId(1)))
        );
        assert_eq!(
            find(&l, "Put it back").act,
            Act::Run(TrayEvent::Attention(
                AttKey::Parked(RecId(2)),
                AttPick::PutBack
            ))
        );
        for it in l.items.iter().filter(|i| i.kind == Kind::Chip) {
            assert!(it.rect.0 + it.rect.2 <= RIGHT, "{} past the edge", it.label);
        }
        assert_eq!(
            l.lines,
            [(
                l.lines[0].0,
                MORE_H,
                "1 more after these".to_owned(),
                text::HINT
            )]
        );
        assert_eq!(
            l.h,
            layout(&state()).h
                + CAP_GAP_H
                + 2 * TILE_PAD
                + 2 * (ROW_H + OPT_H)
                + 2 * ITEM_GAP
                + MORE_H
        );
        let asked = layout(&MenuState {
            asking: Some(AttKey::Parked(RecId(1))),
            ..s.clone()
        });
        assert_eq!(asked.h, l.h + ASK_H, "the question has a line of its own");
        let key = AttKey::Parked(RecId(1));
        assert_eq!(
            find(&asked, "Delete it").act,
            Act::Run(TrayEvent::Attention(
                key,
                AttPick::Discard {
                    delete_unconfirmed: true
                }
            ))
        );
        assert_eq!(
            find(&asked, "Keep it").act,
            Act::Run(TrayEvent::Attention(
                key,
                AttPick::Discard {
                    delete_unconfirmed: false
                }
            ))
        );
        assert!(
            find(&asked, "Keep it").rect.0 < find(&asked, "Delete it").rect.0,
            "Keep it, the default, first"
        );
        assert_eq!(
            find(&asked, "FlashRail 2026-11-27 at 21.14.03.mp4").act,
            Act::Run(TrayEvent::AttentionNotice(key))
        );
        let title_y = find(&asked, "FlashRail 2026-11-27 at 21.14.03.mp4").rect.1;
        assert_eq!(
            asked.lines[0],
            (
                title_y + ROW_H,
                ASK_H,
                "Also delete the unconfirmed copy on NAS?".to_owned(),
                text::SUBLINE
            )
        );
        let one = layout(&MenuState {
            attention: attention()[1..2].to_vec(),
            ..state()
        });
        assert_eq!(one.captions[0].1, "1 save needs your attention");
        assert!(one.lines.is_empty(), "nothing more after it");
        assert_eq!(more_words(2), "2 more after these");
        let held = layout(&MenuState {
            held_line: Some("2 files kept on this computer until a restart".into()),
            ..state()
        });
        let line = find(&held, "2 files kept on this computer until a restart");
        assert_eq!(
            (line.act, line.icon, line.keys.clone()),
            (
                Act::Run(TrayEvent::HeldKept),
                Some(Icon::Info),
                Some(Keys::Chevron)
            )
        );
        assert_eq!(held.h, layout(&state()).h + ROW_H);
    }

    #[test]
    fn the_menu_keeps_its_golden_pixels() {
        let entries: Vec<RecentEntry> = (0..3)
            .map(|i| RecentEntry {
                id: format!("{i}"),
                ms: 1_795_140_000_000 + i as u64 * 60_000,
                size: (1280, 720),
                thumb: image::RgbaImage::from_pixel(
                    96,
                    54,
                    image::Rgba([40, 90 + i as u8 * 40, 160, 255]),
                ),
            })
            .collect();
        type Case = (MenuState, Option<&'static str>, Option<Vec<RecentEntry>>);
        let cases: Vec<Case> = vec![
            (state(), None, None),
            (
                MenuState {
                    record: RecordRow::Recording,
                    ..state()
                },
                Some("Stop recording"),
                None,
            ),
            (state(), None, Some(entries)),
        ];
        let got: Vec<u64> = cases
            .into_iter()
            .map(|(s, hovered_label, recent)| {
                let l = full_layout(&s, recent.as_ref().map(|r| r.len()));
                let (w, h) = (
                    (W + if recent.is_some() { COL_W } else { 0 }) as usize,
                    l.h as usize,
                );
                let mut buf = vec![0u32; w * h];
                let idx = hovered_label.and_then(|t| l.items.iter().position(|i| i.label == t));
                draw(
                    &mut Pixels::new(&mut buf, w, h),
                    &mut Sprites::default(),
                    Look::EDITOR,
                    &field(w, h),
                    &l,
                    idx,
                    &s,
                    recent.as_deref(),
                );
                lk::fingerprint(&buf)
            })
            .collect();
        assert_eq!(
            got,
            [13791237210021676277u64, 4923470528923534022, 12411704599661985056],
            "the tray menu's pixels changed"
        );
    }

    #[test]
    fn stop_recordings_mark_is_the_recording_red_and_no_other_icon_is() {
        let s = MenuState {
            record: RecordRow::Recording,
            ..state()
        };
        let l = full_layout(&s, None);
        let (w, h) = (W as usize, l.h as usize);
        let mut buf = vec![0u32; w * h];
        draw(
            &mut Pixels::new(&mut buf, w, h),
            &mut Sprites::default(),
            Look::EDITOR,
            &field(w, h),
            &l,
            None,
            &s,
            None,
        );
        let red = |p: u32| ((p >> 16) & 0xFF) > 0xC0 && ((p >> 8) & 0xFF) < 0x60;
        for it in l
            .items
            .iter()
            .filter(|i| i.kind == Kind::Row && i.icon.is_some())
        {
            let (_, y, _, ih) = it.rect;
            let any = (y..y + ih)
                .any(|py| (TEXT_X..TEXT_X + 15).any(|px| red(buf[py as usize * w + px as usize])));
            assert_eq!(any, it.label == "Stop recording", "{}", it.label);
        }
    }

    #[test]
    fn every_state_is_the_same_height_and_fits_a_small_screen() {
        let base = layout(&state()).h;
        let mut every: Vec<MenuState> = [
            RecordRow::Counting,
            RecordRow::Starting,
            RecordRow::Recording,
            RecordRow::Stopping,
            RecordRow::MakingGif,
        ]
        .into_iter()
        .map(|record| MenuState { record, ..state() })
        .collect();
        every.extend([
            MenuState {
                format: RecordFormat::Gif,
                ..state()
            },
            MenuState {
                format: RecordFormat::Mkv,
                ..state()
            },
            MenuState {
                capture_counting: true,
                ..state()
            },
            MenuState {
                saving: true,
                ..state()
            },
            MenuState {
                update: Some("Updating to 1.8.1...".into()),
                ..state()
            },
        ]);
        for s in every {
            assert_eq!(layout(&s).h, base, "{s:?}");
        }
        assert!(base + 2 * GAP <= 720 - 48, "{base} px tall");
        assert_eq!(
            base,
            HEADER_H
                + CAP_H
                + 2 * CAP_GAP_H
                + 3 * 2 * TILE_PAD
                + 8 * ROW_H
                + 7 * OPT_H
                + OPEN_SEP_H
                + SEP_H
                + PAD
        );
        assert_eq!(base, 652);
    }

    #[test]
    fn labels_are_never_cut_and_keys_collapse_when_they_would_be() {
        let worst = "Ctrl + Shift + Alt + Win + Print Screen";
        for label in ["Capture", "Capture full screen", "Record", "Stop recording"] {
            match keys_for(label, Some(worst)) {
                Keys::Caps(words) => {
                    let refs: Vec<&str> = words.iter().map(|w| w.as_str()).collect();
                    assert!(
                        LABEL_X + ui::width(label, row_style()).ceil() as i32 + KEY_GAP + chord_w(&refs)
                            <= RIGHT,
                        "{label}"
                    );
                }
                Keys::Compact(t) => {
                    assert!(
                        LABEL_X + ui::width(label, row_style()).ceil() as i32 + KEY_GAP + chord_w(&[&t])
                            <= RIGHT,
                        "{label}: {t}"
                    );
                }
                Keys::NotSet | Keys::Status(_) | Keys::Chevron => unreachable!(),
            }
        }
        assert_eq!(
            keys_for("Capture", Some("Print Screen")),
            Keys::Caps(vec!["PrtSc".into()])
        );
        assert_eq!(
            keys_for("Capture", Some("PrintScreen")),
            Keys::Caps(vec!["PrtSc".into()])
        );
        assert_eq!(keys_for("Capture", None), Keys::NotSet);
        assert!(matches!(
            keys_for("Capture full screen", Some(worst)),
            Keys::Compact(t) if t.contains('+')
        ));
    }

    #[test]
    fn gif_swaps_the_sound_chips_for_a_note_and_converting_offers_cancel() {
        let gif = layout(&MenuState {
            format: RecordFormat::Gif,
            ..state()
        });
        assert!(
            gif.items.iter().all(|i| !matches!(i.act, Act::Sound(_))),
            "no sound chips for a GIF"
        );
        assert_eq!(gif.notes.len(), 1);
        let busy = layout(&MenuState {
            record: RecordRow::MakingGif,
            ..state()
        });
        assert_eq!(
            find(&busy, "Cancel GIF").act,
            Act::Run(TrayEvent::CancelGif)
        );
        assert!(
            busy.items.iter().all(|i| i.label != "Record"),
            "Cancel GIF takes the Record row"
        );
        assert!(busy
            .items
            .iter()
            .filter(|i| i.kind == Kind::Chip && matches!(i.act, Act::Format(_)))
            .all(|i| !i.enabled));
        assert_eq!(
            find(&layout(&state()), "GIF").act,
            Act::Format(RecordFormat::Gif),
            "GIF is always a choice"
        );
        let mkv = layout(&MenuState {
            format: RecordFormat::Mkv,
            ..state()
        });
        assert!(mkv.items.iter().any(|i| matches!(i.act, Act::Sound(_))));
        assert_eq!(find(&mkv, "MKV").act, Act::Format(RecordFormat::Mkv));
        assert!(
            !find(
                &layout(&MenuState {
                    last_region: false,
                    ..state()
                }),
                "Last region"
            )
            .enabled
        );
    }

    #[test]
    fn the_record_row_follows_the_recording_from_the_press_to_the_finish() {
        let at = |record| layout(&MenuState { record, ..state() });
        assert_eq!(
            find(&at(RecordRow::Counting), CANCEL_COUNTDOWN).act,
            Act::Run(TrayEvent::CancelPending)
        );
        assert!(find(&at(RecordRow::Counting), CANCEL_COUNTDOWN).enabled);
        assert!(!find(&at(RecordRow::Starting), STARTING).enabled);
        assert!(!find(&at(RecordRow::Stopping), FINISHING).enabled);
        for r in [RecordRow::Counting, RecordRow::Starting, RecordRow::Stopping] {
            let l = at(r);
            assert!(
                l.items
                    .iter()
                    .all(|i| i.label != "Record" && i.label != "Stop recording"),
                "{r:?}"
            );
        }
        let saving = layout(&MenuState {
            saving: true,
            ..state()
        });
        let annotate = find(&saving, "Annotate last recording");
        assert!(
            !annotate.enabled && annotate.act == Act::Run(TrayEvent::None),
            "dimmed as news while the finish runs"
        );
        assert_eq!(
            (annotate.icon, annotate.keys.clone()),
            (Some(Icon::Annotate), Some(Keys::Status(FINISHING_SHORT)))
        );
        assert!(
            find(&saving, "Record").enabled,
            "a finish never holds the next recording"
        );
        let counting = layout(&MenuState {
            capture_counting: true,
            ..state()
        });
        assert_eq!(
            find(&counting, CANCEL_COUNTDOWN).act,
            Act::Run(TrayEvent::CancelPending)
        );
        assert!(counting.items.iter().all(|i| i.label != "Capture"));
    }

    #[test]
    fn one_record_row_opens_the_picker_and_stops_a_recording() {
        let idle = layout(&state());
        let row = find(&idle, "Record");
        assert_eq!(
            (row.act, row.icon, row.enabled),
            (
                Act::Run(TrayEvent::StartRecording(Sound::None)),
                Some(Icon::Record),
                true
            )
        );
        assert!(
            matches!(&row.keys, Some(Keys::Caps(k)) if k.last().is_some_and(|c| c == "R")),
            "{:?}",
            row.keys
        );
        let l = layout(&MenuState {
            record: RecordRow::Recording,
            ..state()
        });
        assert_eq!(
            find(&l, "Stop recording").act,
            Act::Run(TrayEvent::StopRecording)
        );
        assert!(l.items.iter().all(|i| i.label != "Record"));
        for record in [
            RecordRow::Idle,
            RecordRow::Counting,
            RecordRow::Starting,
            RecordRow::Recording,
            RecordRow::Stopping,
            RecordRow::MakingGif,
        ] {
            let l = layout(&MenuState { record, ..state() });
            assert!(
                l.items
                    .iter()
                    .all(|i| i.label != "Record region" && i.label != "Record screen"),
                "{record:?}"
            );
        }
    }

    #[test]
    fn a_quitting_menu_is_what_finishes_and_then_quit_now() {
        let finishing = |quit_now| MenuState {
            finishing: Some(Finishing {
                label: "Finishing the recording...",
                quit_now,
            }),
            ..state()
        };
        let waiting = layout(&finishing(false));
        assert_eq!(waiting.items.len(), 1);
        assert!(!find(&waiting, "Finishing the recording...").enabled);
        let offered = layout(&finishing(true));
        assert_eq!(offered.items.len(), 2);
        assert_eq!(find(&offered, QUIT_NOW).act, Act::Run(TrayEvent::Exit));
        assert!(find(&offered, QUIT_NOW).enabled);
        assert!(offered.h > waiting.h && offered.h < layout(&state()).h);
    }

    #[test]
    fn the_chosen_sound_rides_on_the_record_row() {
        let l = layout(&MenuState {
            sound: Sound::Both,
            ..state()
        });
        assert_eq!(
            find(&l, "Record").act,
            Act::Run(TrayEvent::StartRecording(Sound::Both))
        );
    }

    #[test]
    fn the_update_row_follows_what_is_known() {
        assert_eq!(
            find(&layout(&state()), "Check for updates").act,
            Act::Run(TrayEvent::CheckForUpdates)
        );
        let l = layout(&MenuState {
            update: Some("Update to 1.8.1".into()),
            update_dot: true,
            ..state()
        });
        assert_eq!(
            find(&l, "Update to 1.8.1").act,
            Act::Run(TrayEvent::CheckForUpdates)
        );
    }

    #[test]
    fn every_item_is_inside_the_window_and_none_overlap() {
        let l = full_layout(&state(), Some(RECENT_KEEP));
        for it in &l.items {
            let (x, y, w, h) = it.rect;
            assert!(
                x >= 0 && y >= HEADER_H && x + w <= W + COL_W && y + h <= l.h,
                "{} at {:?}",
                it.label,
                it.rect
            );
            if it.kind == Kind::Chip {
                assert!(x + w <= RIGHT, "{} past the right edge", it.label);
            }
        }
        for (i, a) in l.items.iter().enumerate() {
            for b in &l.items[i + 1..] {
                let (ax, ay, aw, ah) = a.rect;
                let (bx, by, bw, bh) = b.rect;
                assert!(
                    ax + aw <= bx || bx + bw <= ax || ay + ah <= by || by + bh <= ay,
                    "{} overlaps {}",
                    a.label,
                    b.label
                );
            }
        }
        assert!(recent_caption_y() + 20 <= l.h, "the Recent caption clears the foot");
    }

    #[test]
    fn the_menu_opens_above_a_bottom_taskbar_and_stays_on_screen() {
        let work = (0, 0, 1920, 1032);
        assert_eq!(
            place((1800, 1050), (340, 620), work, GAP),
            (1460, 1032 - 10 - 620)
        );
        let top_bar = (0, 40, 1920, 1080);
        assert_eq!(place((100, 20), (340, 620), top_bar, GAP).1, 50);
        assert_eq!(place((5, 1050), (340, 620), work, GAP).0, 10);
        let big = (0, 0, 3840, 2088);
        assert_eq!(
            place((3500, 2088), (510, 923), big, 15),
            (3500 - 510, 2088 - 15 - 923),
            "ends at the click near the right edge"
        );
    }

    #[test]
    fn the_menu_draws_at_every_scale() {
        let entries: Vec<RecentEntry> = (0..RECENT_KEEP)
            .map(|i| RecentEntry {
                id: format!("{i}"),
                ms: 1_795_140_000_000 + i as u64 * 60_000,
                size: (1280, 720),
                thumb: image::RgbaImage::from_pixel(
                    192,
                    if i % 2 == 0 { 108 } else { 120 },
                    image::Rgba([40, 90, 160, 255]),
                ),
            })
            .collect();
        let cases: Vec<(MenuState, Option<&str>, Option<&[RecentEntry]>)> = vec![
            (state(), Some("Capture full screen"), None),
            (
                MenuState {
                    record: RecordRow::Recording,
                    update_dot: true,
                    ..state()
                },
                Some("Stop recording"),
                None,
            ),
            (
                MenuState {
                    attention: attention(),
                    ..state()
                },
                Some("Try again"),
                None,
            ),
            (state(), None, Some(&entries)),
        ];
        for s in [1.25f32, 1.5, 1.75, 2.0] {
            let mut cache = Sprites::default();
            cache.set_scale(s);
            for (st, hovered_label, recent) in &cases {
                let l = full_layout(st, recent.map(|r| r.len()));
                let lw = W + if recent.is_some() { COL_W } else { 0 };
                let d = |v: i32| to_device(v as f32, s) as usize;
                let (w, h) = (d(lw), d(l.h));
                let mut buf = vec![0u32; w * h];
                let idx = hovered_label.and_then(|t| l.items.iter().position(|i| i.label == t));
                let field = LightField::new(w as u32, h as u32, s, Expression::Menu);
                let mut dev = Pixels::new(&mut buf, w, h);
                let mut out = Scaled::at(&mut dev, s, (0, 0), (lw, l.h));
                draw(
                    &mut out,
                    &mut cache,
                    Look::EDITOR,
                    &field,
                    &l,
                    idx,
                    st,
                    *recent,
                );
                assert_eq!(out.counts(), (0, 0), "at {s}: {hovered_label:?}");
            }
            let t = device_thumb(&entries[0].thumb, s);
            assert_eq!(
                t.dimensions(),
                (
                    to_device(96.0, s) as u32,
                    to_device(54.0, s) as u32
                )
            );
        }
        let old = image::RgbaImage::from_pixel(96, 54, image::Rgba([1, 2, 3, 255]));
        assert_eq!(device_thumb(&old, 1.0), old);
        let small = device_thumb(
            &image::RgbaImage::from_pixel(100, 50, image::Rgba([1, 2, 3, 255])),
            1.5,
        );
        assert_eq!(small.dimensions(), (100, 50));
        let tile = (10, 20, 100, 64);
        let (tx, ty) = thumb_spot(tile, small.dimensions(), 1.5, (0, 0));
        assert_eq!((tx - 15, 15 + 150 - (tx + 100)), (25, 25), "centred across");
        assert_eq!((ty - 30, 30 + 96 - (ty + 50)), (23, 23), "centred down");
    }

    #[test]
    fn a_click_in_the_hidden_icons_popup_opens_the_menu_on_the_taskbar() {
        let monitor = (0, 0, 3840, 2160);
        let bottom = (0, 0, 3840, 2088);
        let from_popup = onto_taskbar((3500, 1880), bottom, monitor);
        assert_eq!(from_popup, (3500, 2088));
        assert_eq!(
            place(from_popup, (340, 620), bottom, GAP),
            (3160, 2088 - 10 - 620),
            "on the taskbar, right edge kept"
        );
        assert_eq!(
            onto_taskbar((3500, 2120), bottom, monitor),
            (3500, 2120),
            "a taskbar click"
        );
        assert_eq!(
            onto_taskbar((100, 300), (0, 72, 3840, 2160), monitor),
            (100, 72),
            "a top taskbar"
        );
        assert_eq!(
            onto_taskbar((300, 900), (72, 0, 3840, 2160), monitor),
            (72, 900),
            "a left taskbar"
        );
        assert_eq!(
            onto_taskbar((3500, 900), (0, 0, 3768, 2160), monitor),
            (3768, 900),
            "a right taskbar"
        );
        assert_eq!(
            onto_taskbar((3500, 1880), monitor, monitor),
            (3500, 1880),
            "auto-hide: no edge to move to"
        );
    }

    #[test]
    fn model_interaction_covers_mouseup_chips_keyboard_ask_growth_and_grace() {
        let monitor = (0, 0, 1920, 1080);
        let work = (0, 0, 1920, 1032);
        let st = MenuState {
            attention: attention(),
            ..state()
        };
        let (mut model, _origin, _size) =
            TrayMenuModel::new((1800, 1050), work, monitor, 1.0, st, None, false, 111);
        model.set_self_hwnd(222);

        // Before FOREGROUND_GRACE, a foreground change is ignored while unfocused.
        let t0 = model.opened;
        assert_eq!(model.tick(t0 + Duration::from_millis(50), 333), None);
        assert_eq!(
            model.tick(t0 + FOREGROUND_GRACE + Duration::from_millis(1), 111),
            None
        );
        assert_eq!(
            model.tick(t0 + FOREGROUND_GRACE + Duration::from_millis(1), 222),
            None
        );

        // Format and Sound chips keep the menu open and queue preference changes.
        let mkv = find(&model.layout, "MKV").rect;
        let move_step = model.handle_input(TrayInput::CursorMoved(mkv.0 + 4, mkv.1 + 4));
        assert_eq!(move_step.cursor, Some(TrayCursor::Pointer));
        let pick_step = model.handle_input(TrayInput::LeftReleased);
        assert_eq!(pick_step.outcome, None);
        assert_eq!(model.format(), RecordFormat::Mkv);
        assert_eq!(model.take_pref_changes(), (None, Some(RecordFormat::Mkv)));

        let mic = find(&model.layout, "Mic").rect;
        model.handle_input(TrayInput::CursorMoved(mic.0 + 4, mic.1 + 4));
        let sound_step = model.handle_input(TrayInput::LeftReleased);
        assert_eq!(sound_step.outcome, None);
        assert!(model.sound_touched());
        assert_eq!(model.sound(), Sound::Mic);
        assert_eq!(model.take_pref_changes(), (Some(Sound::Mic), None));

        // Asking on an unconfirmed Discard grows upward (negative dy) and focuses Keep it.
        let discard = find(&model.layout, "Discard").rect;
        model.handle_input(TrayInput::CursorMoved(discard.0 + 4, discard.1 + 4));
        let ask_step = model.handle_input(TrayInput::LeftReleased);
        assert_eq!(ask_step.outcome, None);
        let (_, _, dy) = ask_step.resize.expect("asking grows menu height");
        assert!(dy < 0, "opened above bottom taskbar so growth moves top upward");

        // Pressing Enter activates "Keep it".
        let enter_step = model.handle_input(TrayInput::KeyPressed(TrayKey::Enter));
        assert_eq!(
            enter_step.outcome,
            Some(MenuOutcome::Run(TrayEvent::Attention(
                AttKey::Parked(RecId(1)),
                AttPick::Discard {
                    delete_unconfirmed: false
                }
            )))
        );

        // Unfocused foreground change after FOREGROUND_GRACE closes a fresh model.
        let (mut m2, _, _) =
            TrayMenuModel::new((1800, 1050), work, monitor, 1.0, state(), None, false, 111);
        m2.set_self_hwnd(222);
        assert_eq!(
            m2.tick(m2.opened + FOREGROUND_GRACE + Duration::from_millis(5), 999),
            Some(MenuOutcome::Closed)
        );
    }
}
