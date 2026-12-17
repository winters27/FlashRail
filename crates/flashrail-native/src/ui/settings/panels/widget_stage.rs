//! The Widgets page's live half: the launcher as it will look, its widget row worked on in place
//! (a press opens a widget's settings, a drag moves it, the gap between two resizes them), and
//! the gallery of every widget there is, each drawn as it would be in the row. Both draw with the
//! launcher's own `ui/cards.rs` from the same readings, so neither can show what the launcher
//! does not.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use flashrail_core::exthost::view::{ExtIcon, ExtIconKind, ViewTree};
use flashrail_core::preferences::RowCard;
use flashrail_core::weather::{Hour, Weather};
use flashrail_core::widgets::card::Card;
use flashrail_core::widgets::installed::WidgetRecord;
use flashrail_core::widgets::row::{
    self, RowChange, CLOCK, FULL, MOST_CARDS, NOW_PLAYING, WEATHER, WORLD_CLOCK,
};
use flashrail_core::zones::Reading;
use gpui_kit::{
    canvas, div, hsla, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, BoxShadow,
    ClickEvent, Context, CursorStyle, DispatchPhase, Div, FontWeight, Hsla, Image, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Stateful, Task, Window,
};

use crate::ui::cards::{self, CardInks, Feeds, Shown};
use crate::ui::extension::icon::{
    decode_asset_image, decode_data_uri_image, render_ext_icon_resolved, render_phosphor_mark,
    ResolvedIconAsset,
};
use crate::ui::glaze;
use crate::ui::guard::{guard, polled};
use crate::ui::icons::Icons;
use crate::ui::launcher::{
    chord_caps, mark_vector, popover_shadow, CapSeat, RowColours, LEAD_BOX, LEAD_GLYPH, LIST_INSET,
    MENU_MARK_DROP, PLACEHOLDER, QUERY_SIZE, SEARCH_GAP, SEARCH_HEIGHT, SEARCH_INSET,
    WINDOW_RADIUS,
};
use crate::ui::settings::controls::{focus_ring_shadows, register_kbd_control, section_bare};
use crate::ui::settings::search::PanelId;
use crate::ui::settings::SettingsView;
use crate::ui::widget_runs::{card_icons, on_disk, picture_key};
use crate::ui::widgets::{local_now, RowDrag};

/// The stage's room around the launcher, and the launcher's own width with the room for it.
const STAGE_SIDE: f32 = 24.0;
const STAGE_TOP: f32 = 28.0;
const LAUNCHER_WIDTH: f32 = 752.0;
const LAUNCHER_EDGE: f32 = 1.0;
const STAGE_RADIUS: f32 = 12.0;
/// The launcher's slab at [`LAUNCHER_WIDTH`]: what a card's units are chosen for.
const SLAB: f32 = LAUNCHER_WIDTH - 2.0 * (LAUNCHER_EDGE + LIST_INSET);
/// How far a pressed widget goes before it is being moved rather than opened.
const DRAG_FROM: f32 = 5.0;
/// The button that takes a widget out, and how far it stands off the widget's corner.
const REMOVE: f32 = 18.0;
const REMOVE_OUT: f32 = 6.0;
/// The gallery: the space between two widgets, the padding around a drawn one, and the page
/// width from which it has two columns.
const OFFER_GAP: f32 = 12.0;
const OFFER_PAD: f32 = 8.0;
const OFFER_RADIUS: f32 = cards::WIDGET_CARD_RADIUS + OFFER_PAD;
const TWO_COLUMNS_FROM: f32 = 560.0;
/// The width a widget is drawn at in the gallery, in units: half the row.
const OFFER_UNITS: u8 = 6;

/// What the pointer holds on the stage.
pub enum Held {
    Gap(RowDrag),
    Widget { id: String, from: f32, moving: bool },
}

/// The page's state: which widget is open, what the widgets read, and what the pointer holds.
#[derive(Default)]
pub struct WidgetPage {
    /// The widget whose settings are shown in place of the gallery.
    pub open: Option<String>,
    /// "Enter coordinates instead" is open.
    pub coordinates: bool,
    pub held: Option<Held>,
    over_widget: Option<usize>,
    over_remove: Option<usize>,
    over_gap: Option<usize>,
    over_offer: Option<String>,
    world: Vec<(String, Option<Reading>)>,
    weather: Option<Result<Weather, String>>,
    weather_loading: bool,
    media: crate::ui::media::Media,
    /// The extensions' widgets as they last drew themselves.
    drawn: HashMap<String, Card>,
    /// Pictures those name, by `picture_key`: `None` while one is read or when it cannot be.
    pictures: HashMap<String, Option<Arc<Image>>>,
    reads: u64,
    minute: Option<u32>,
    tick: Option<Task<()>>,
    /// Where the row starts across the window, as last drawn.
    slab_left: Rc<Cell<f32>>,
}

impl WidgetPage {
    /// The page is left: nothing ticks or is held, and the pictures are handed over to be let go.
    pub fn left(&mut self) -> Vec<Arc<Image>> {
        self.tick = None;
        self.media.follow = None;
        self.held = None;
        self.open = None;
        self.pictures.drain().filter_map(|(_, kept)| kept).collect()
    }
}

/// The widget's name.
pub fn title(installed: &[WidgetRecord], id: &str) -> String {
    installed
        .iter()
        .find(|record| record.id == id)
        .map_or_else(|| row::title_of(id), |record| record.title.clone())
}

/// What a widget shows, and where it comes from.
pub fn about(installed: &[WidgetRecord], id: &str) -> String {
    match id {
        CLOCK => "The time and date here".into(),
        WORLD_CLOCK => "The time in other cities".into(),
        WEATHER => "Now and the next few hours".into(),
        NOW_PLAYING => "The song or video that is on".into(),
        _ => installed
            .iter()
            .find(|record| record.id == id)
            .map(|record| match record.extension_title.as_str() {
                "" => record.extension.clone(),
                title => title.to_string(),
            })
            .unwrap_or_default(),
    }
}

/// The time in a saved city, or why there is none.
pub fn city_line(view: &SettingsView, city: &str) -> SharedString {
    let read = &view.panels.widget_page.world;
    match read.iter().find(|(name, _)| name == city) {
        Some((_, Some(there))) if there.weekday.is_empty() => there.clock.clone().into(),
        Some((_, Some(there))) => format!("{} {}", there.weekday, there.clock).into(),
        Some((_, None)) => "Windows knows no city or time zone by this name.".into(),
        None => "Reading the time…".into(),
    }
}

/// Every widget there is: Flashrail's own, then the installed extensions'.
fn offered(installed: &[WidgetRecord]) -> Vec<String> {
    [CLOCK, WORLD_CLOCK, WEATHER, NOW_PLAYING]
        .into_iter()
        .map(str::to_string)
        .chain(installed.iter().map(|record| record.id.clone()))
        .collect()
}

/// The units a card `units` wide in the launcher is drawn for on a row `across` wide, so a
/// narrower stage drops what would not fit instead of squeezing it.
fn drawn_units(units: f32, across: f32) -> u8 {
    (units * (across / SLAB).min(1.0)).round().max(1.0) as u8
}

/// The change that carries the widget at `at` toward the pointer at `x` across the row: one
/// place, once the pointer is past the middle of the neighbour on that side.
fn toward(spans: &[(f32, f32)], at: usize, x: f32) -> Option<bool> {
    let middle = |at: usize| spans.get(at).map(|(left, across)| left + across / 2.0);
    if at
        .checked_sub(1)
        .and_then(middle)
        .is_some_and(|left| x < left)
    {
        return Some(true);
    }
    middle(at + 1).is_some_and(|right| x > right).then_some(false)
}

/// Readings a gallery card shows for a widget nobody has set up yet.
fn sample_world() -> Vec<(String, Option<Reading>)> {
    let here = local_now().minute_of_day;
    [("London", 480), ("Tokyo", 1020), ("New York", 180)]
        .into_iter()
        .map(|(city, offset_minutes)| {
            let minute = cards::minute_there(here, offset_minutes);
            let there = Reading {
                city: city.into(),
                key: String::new(),
                clock: format!("{}:{:02}", minute / 60, minute % 60),
                weekday: String::new(),
                offset_minutes,
            };
            (city.to_string(), Some(there))
        })
        .collect()
}

fn sample_weather() -> Weather {
    Weather {
        place: "Your city".into(),
        temperature: 64.0,
        feels_like: 63.0,
        high: 69.0,
        low: 53.0,
        code: 2,
        is_day: true,
        unit: 'F',
        hours: [(15, 62.0, 61), (16, 60.0, 1), (17, 57.0, 0)]
            .into_iter()
            .map(|(hour, temperature, code)| Hour {
                hour,
                temperature,
                code,
                is_day: hour < 17,
            })
            .collect(),
    }
}

/// Reads everything the page draws: the widgets installed, then their last cards, the cities'
/// clocks and the weather. The weather is asked for only once a place is named.
pub fn refresh(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let answer = view.brain.installed_widgets();
    let brain = view.brain.clone();
    let light = view.tokens.light;
    cx.spawn(async move |weak, cx| {
        polled("settings installed widgets", async move {
            let installed = answer.await;
            let ids = installed.iter().map(|record| record.id.clone()).collect();
            let kept = brain.saved_cards(ids).await;
            let drawn: HashMap<String, Card> = kept
                .into_iter()
                .filter_map(|(id, saved)| {
                    let mut tree = ViewTree::new();
                    tree.apply_value(&saved.ops).ok()?;
                    let name = title(&installed, &id);
                    let card = flashrail_core::widgets::card::of_tree(&tree, &name, light).ok()?;
                    Some((id, card))
                })
                .collect();
            let _ = weak.update(cx, |view, cx| {
                view.panels.installed_widgets = installed;
                view.panels.widget_page.drawn = drawn;
                read_pictures(view, cx);
                cx.notify();
            });
        })
        .await
    })
    .detach();
    refresh_readings(view, cx);
    arm_tick(view, cx);
    follow_media(view, cx);
}

/// Reads what is playing for as long as the page is the one shown.
fn follow_media(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    if view.panels.widget_page.media.follow.is_some() {
        return;
    }
    view.panels.widget_page.media.follow = Some(cx.spawn(async move |weak, cx| {
        polled("settings what is playing", async move {
            loop {
                let asked = weak.update(cx, |view, _| {
                    if view.active_panel() != PanelId::Widgets {
                        view.panels.widget_page.media.follow = None;
                        return None;
                    }
                    Some(view.brain.media_now())
                });
                let Ok(Some(read)) = asked else {
                    return;
                };
                let read = read.await;
                let next = weak.update(cx, |view, cx| {
                    let media = &mut view.panels.widget_page.media;
                    let taken = media.take(read, media.presses, std::time::Instant::now());
                    if let Some(cover) = taken.gone {
                        cx.drop_image(cover, None);
                    }
                    if let Some(icon) = taken.gone_app_icon {
                        cx.drop_image(icon, None);
                    }
                    if taken.redraw {
                        cx.notify();
                    }
                    taken.next
                });
                let Ok(next) = next else {
                    return;
                };
                cx.background_executor().timer(next).await;
            }
        })
        .await
    }));
}

/// Reads the cities' clocks and the weather again.
pub fn refresh_readings(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let page = &mut view.panels.widget_page;
    page.reads = page.reads.wrapping_add(1);
    page.minute = Some(local_now().minute_of_day);
    let reads = page.reads;
    let world = view.brain.world_clock_readings();
    let named = !view.prefs.widgets.place.name.trim().is_empty();
    page.weather_loading = named;
    if !named {
        page.weather = None;
    }
    let weather = named.then(|| view.brain.weather_now());
    cx.spawn(async move |weak, cx| {
        polled("settings widget readings", async move {
            let world = world.await;
            let _ = weak.update(cx, |view, cx| {
                if view.panels.widget_page.reads == reads {
                    view.panels.widget_page.world = world.unwrap_or_default();
                    cx.notify();
                }
            });
            let Some(weather) = weather else {
                return;
            };
            let weather = weather.await;
            let _ = weak.update(cx, |view, cx| {
                let page = &mut view.panels.widget_page;
                if page.reads == reads {
                    page.weather_loading = false;
                    page.weather = Some(weather);
                    cx.notify();
                }
            });
        })
        .await
    })
    .detach();
}

/// Where the picture `icon` of `record` is read from: its address, or its asset's file.
fn address_of(record: &WidgetRecord, icon: &ExtIcon) -> Option<(String, String)> {
    let address = match &icon.kind {
        ExtIconKind::Image(address) => address.clone(),
        ExtIconKind::Asset(named) => record.asset(named)?,
        _ => return None,
    };
    Some((picture_key(&record.id, icon)?, address))
}

/// Reads the pictures the widgets and their drawn cards name.
fn read_pictures(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let page = &view.panels.widget_page;
    let mut wanted: HashMap<String, String> = HashMap::new();
    for record in &view.panels.installed_widgets {
        let drawn = page.drawn.get(&record.id).map(card_icons);
        let named = drawn.into_iter().flatten().cloned().chain(record.picture());
        wanted.extend(named.filter_map(|icon| address_of(record, &icon)));
    }
    wanted.retain(|key, _| !page.pictures.contains_key(key));
    for (key, address) in wanted {
        if address.to_ascii_lowercase().starts_with("data:") {
            let picture = decode_data_uri_image(&address);
            view.panels.widget_page.pictures.insert(key, picture);
            continue;
        }
        view.panels.widget_page.pictures.insert(key.clone(), None);
        let answer = if on_disk(&address) {
            view.brain.own_picture(address)
        } else {
            view.brain.card_picture(address)
        };
        cx.spawn(async move |weak, cx| {
            polled("settings widget picture", async move {
                let read = answer.await;
                let _ = weak.update(cx, |view, cx| {
                    let picture = read.and_then(|(bytes, kind)| decode_asset_image(bytes, &kind));
                    if let Some(kept) = view.panels.widget_page.pictures.get_mut(&key) {
                        *kept = picture;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }
}

/// Keeps the page's clocks right while it is the one shown: each second if the clock counts
/// them, else on the minute.
pub fn arm_tick(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let wait = if view.prefs.widgets.seconds {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(local_now().seconds_to_next_minute)
    };
    view.panels.widget_page.tick = Some(cx.spawn(async move |weak, cx| {
        polled("settings widget clock", async move {
            cx.background_executor().timer(wait).await;
            let _ = weak.update(cx, |view, cx| {
                if view.active_panel() != PanelId::Widgets {
                    return;
                }
                if view.panels.widget_page.minute != Some(local_now().minute_of_day) {
                    refresh_readings(view, cx);
                }
                cx.notify();
                arm_tick(view, cx);
            });
        })
        .await
    }));
}

/// Makes `change` to the row, where it can be made.
pub fn change_row(view: &mut SettingsView, change: &RowChange, cx: &mut Context<SettingsView>) {
    let Ok(next) = change.apply(&view.prefs.widgets.row_or_pins()) else {
        return;
    };
    if next != view.prefs.widgets.row_or_pins() {
        view.update_prefs(|p| p.widgets.set_row(next), cx);
    }
}

/// Puts the widget in the row or takes it out. One that has nothing to show until it is set up
/// opens its settings as it goes in.
fn toggle_offer(view: &mut SettingsView, id: &str, cx: &mut Context<SettingsView>) {
    let widgets = &view.prefs.widgets;
    let in_row = widgets.row_or_pins().iter().any(|card| card.id == id);
    let change = if in_row {
        RowChange::Remove(id.to_string())
    } else {
        RowChange::Place(id.to_string())
    };
    let unset = match id {
        WEATHER => widgets.place.name.trim().is_empty(),
        WORLD_CLOCK => widgets.clocks.is_empty(),
        _ => false,
    };
    let full = !in_row && widgets.row_or_pins().len() >= MOST_CARDS;
    if full {
        return;
    }
    change_row(view, &change, cx);
    if !in_row && unset {
        view.panels.widget_page.open = Some(id.to_string());
    }
    cx.notify();
}

/// The row as it is drawn: the saved one, without widgets whose extension is gone.
fn drawn_row(view: &SettingsView) -> Vec<RowCard> {
    row::pruned(
        &row::drawable(&view.prefs.widgets.row_or_pins(), |_| true),
        &view.panels.installed_widgets,
    )
}

/// The pointer moved to `x` across the window with something held.
fn held_moved(
    view: &mut SettingsView,
    x: f32,
    pressed: bool,
    across: f32,
    cx: &mut Context<SettingsView>,
) {
    if !pressed {
        held_let_go(view, false, cx);
        return;
    }
    let cards = drawn_row(view);
    let left = view.panels.widget_page.slab_left.get();
    let moved = match view.panels.widget_page.held.as_mut() {
        None => return,
        Some(Held::Gap(drag)) => {
            if drag.follow(x) {
                cx.notify();
            }
            return;
        }
        Some(Held::Widget { id, from, moving }) => {
            if !*moving && (x - *from).abs() < DRAG_FROM {
                return;
            }
            if !*moving {
                *moving = true;
                cx.notify();
            }
            id.clone()
        }
    };
    let units: Vec<f32> = cards.iter().map(|card| f32::from(card.units)).collect();
    let spans = cards::spans(across, &units);
    let step = cards
        .iter()
        .position(|card| card.id == moved)
        .and_then(|at| toward(&spans, at, x - left));
    if let Some(to_left) = step {
        change_row(view, &RowChange::Shift(moved, to_left), cx);
    }
}

/// What was held is let go: a gap keeps its widths, and a widget that was only pressed opens, or
/// closes if it was open.
fn held_let_go(view: &mut SettingsView, pressed_here: bool, cx: &mut Context<SettingsView>) {
    let Some(held) = view.panels.widget_page.held.take() else {
        return;
    };
    cx.notify();
    match held {
        Held::Gap(drag) => {
            if let Some(change) = drag.change() {
                change_row(view, &change, cx);
            }
        }
        Held::Widget { id, moving, .. } => {
            if pressed_here && !moving {
                open(view, &id, cx);
            }
        }
    }
}

/// Opens the widget's settings, or goes back to the gallery when they are open already.
fn open(view: &mut SettingsView, id: &str, cx: &mut Context<SettingsView>) {
    let page = &mut view.panels.widget_page;
    page.open = (page.open.as_deref() != Some(id)).then(|| id.to_string());
    cx.notify();
}

/// A drawn card's icon: a glyph at once, a picture once it has been read.
fn card_icon(
    page: &WidgetPage,
    id: &str,
    icon: &ExtIcon,
    size: f32,
    icons: &RefCell<Icons>,
    colours: &RowColours,
) -> Option<AnyElement> {
    let asset = match picture_key(id, icon) {
        None => ResolvedIconAsset::None,
        Some(key) => ResolvedIconAsset::Loaded(page.pictures.get(&key)?.clone()?),
    };
    let mut icons = icons.try_borrow_mut().ok()?;
    Some(render_ext_icon_resolved(icon, size, "", asset, &mut icons, colours))
}

/// The inside of the widget `id` drawn for `units`: what the launcher's row draws, and in the
/// gallery (`sample`) a stand-in reading for one nobody has set up.
fn inside(
    view: &SettingsView,
    id: &str,
    units: u8,
    sample: bool,
    (inks, colours): (&CardInks, &RowColours),
    icons: &RefCell<Icons>,
) -> Vec<AnyElement> {
    let page = &view.panels.widget_page;
    let widgets = &view.prefs.widgets;
    let named = !widgets.place.name.trim().is_empty();
    let stand_in_weather = (sample && !named).then(|| Ok(sample_weather()));
    let stand_in_world = if sample && widgets.clocks.is_empty() {
        sample_world()
    } else {
        Vec::new()
    };
    let now = crate::ui::media::unix_ms();
    let stand_in_song = (sample && page.media.playing.track.is_none()).then(|| cards::Playing {
        track: Some(cards::sample_track(now)),
        ..cards::Playing::default()
    });
    let feeds = Feeds {
        world: if stand_in_world.is_empty() {
            &page.world
        } else {
            &stand_in_world
        },
        weather: stand_in_weather.as_ref().or(page.weather.as_ref()),
        weather_loading: page.weather_loading,
        place_named: named || stand_in_weather.is_some(),
        seconds: widgets.seconds,
        playing: stand_in_song.as_ref().unwrap_or(&page.media.playing),
        now,
    };
    if let Some(content) = cards::built_in(id, units, inks, &feeds) {
        return content;
    }
    let installed = &view.panels.installed_widgets;
    let name = title(installed, id);
    let words = installed
        .iter()
        .find(|record| record.id == id)
        .map_or("", |record| record.description.as_str());
    let shown = match page.drawn.get(id) {
        Some(card) => Shown::Card { card, live: false },
        None if sample => Shown::Failed {
            title: if words.is_empty() { &name } else { words },
            words: "Draws itself once it is in your row",
        },
        None => Shown::Failed { title: &name, words },
    };
    let own = installed
        .iter()
        .find(|record| record.id == id)
        .and_then(WidgetRecord::picture);
    cards::extension(
        shown,
        own.as_ref(),
        units,
        (inks, colours),
        now,
        &|icon, size| card_icon(page, id, icon, size, icons, colours),
    )
}

/// The launcher's inks for the theme Settings wears.
fn colours_of(view: &SettingsView) -> RowColours {
    crate::ui::theme::row_colours(view.tokens.theme, view.prefs.appearance.glass_strength)
}

/// The stage: the launcher on a quiet ground, its row worked on in place, and beneath it what
/// the pointer can do and how much room is left. `across` is the page's width.
pub fn stage(view: &mut SettingsView, across: f32, cx: &mut Context<SettingsView>) -> Div {
    let icons = RefCell::new(std::mem::take(&mut view.icons));
    let drawn = stage_with(view, across, &icons, cx);
    view.icons = icons.into_inner();
    drawn
}

fn stage_with(
    view: &SettingsView,
    across: f32,
    icons: &RefCell<Icons>,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let colours = colours_of(view);
    let launcher = (across - 2.0 * STAGE_SIDE).min(LAUNCHER_WIDTH);
    let slab = launcher - 2.0 * (LAUNCHER_EDGE + LIST_INSET);
    let cards = drawn_row(view);
    let count = cards.len();
    let shown = view.prefs.widgets.in_root;
    let row = if cards.is_empty() {
        empty_row(&colours).into_any_element()
    } else {
        widget_row(view, &cards, slab, &colours, icons, cx).into_any_element()
    };
    let grey = |l: f32| hsla(0.0, 0.0, l, 1.0);
    let (top, foot) = if t.light {
        (grey(0.93), grey(0.80))
    } else {
        (grey(0.19), grey(0.085))
    };
    let bar = div()
        .debug_selector(|| "widget-stage-launcher".to_string())
        .w(px(launcher))
        .rounded(px(WINDOW_RADIUS))
        .bg(colours.fill)
        .border_1()
        .border_color(colours.hairline_strong)
        .shadow(popover_shadow(&colours))
        .flex()
        .flex_col()
        .pb(px(LIST_INSET))
        .child(search_bar(&colours))
        .child(div().when(!shown, |row| row.opacity(0.4)).child(row));
    let words = if cards.is_empty() {
        "Add a widget below to start your row."
    } else if !shown {
        "Widgets are hidden in the launcher. The row is kept."
    } else if count > 1 {
        "Click a widget to set it up. Drag it to move it, or drag the gap to resize."
    } else {
        "Click the widget to set it up."
    };
    div()
        .w_full()
        .mb(px(16.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .debug_selector(|| "widget-stage".to_string())
                .w_full()
                .py(px(STAGE_TOP))
                .rounded(px(STAGE_RADIUS))
                .border_1()
                .border_color(t.section_border)
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(top, 0.0),
                    linear_color_stop(foot, 1.0),
                ))
                .flex()
                .justify_center()
                .children(pointer_held(view, slab, cx))
                .child(bar),
        )
        .child(
            div()
                .w_full()
                .px(px(2.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .text_size(px(11.5))
                .text_color(t.text_muted)
                .child(div().min_w_0().child(words))
                .child(
                    div()
                        .flex_none()
                        .child(format!("{count} of {MOST_CARDS} widgets")),
                ),
        )
}

/// The launcher's search bar, as it stands with nothing typed.
fn search_bar(colours: &RowColours) -> Div {
    let quiet = colours.spectral.map_or(colours.meta, |s| s.heading);
    div()
        .h(px(SEARCH_HEIGHT))
        .flex_none()
        .px(px(SEARCH_INSET))
        .flex()
        .items_center()
        .gap(px(SEARCH_GAP))
        .child(
            div()
                .size(px(LEAD_BOX))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(LEAD_GLYPH))
                        .relative()
                        .top(px(MENU_MARK_DROP))
                        .child(mark_vector(colours.text, LEAD_GLYPH)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(QUERY_SIZE))
                .text_color(quiet)
                .child(PLACEHOLDER),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(px(13.0))
                .text_color(quiet)
                .child("Quick AI")
                .children(chord_caps(&["Tab".to_string()], *colours, CapSeat::Raised)),
        )
}

/// The place the row takes before it has a widget.
fn empty_row(colours: &RowColours) -> Div {
    div().h(px(cards::ROW_BAND)).px(px(LIST_INSET)).child(
        div()
            .debug_selector(|| "widget-stage-empty".to_string())
            .size_full()
            .rounded(px(cards::WIDGET_CARD_RADIUS))
            .border_1()
            .border_dashed()
            .border_color(colours.hairline_strong)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .text_color(colours.meta)
            .child("Your widgets go here"),
    )
}

fn widget_row(
    view: &SettingsView,
    cards: &[RowCard],
    slab: f32,
    colours: &RowColours,
    icons: &RefCell<Icons>,
    cx: &mut Context<SettingsView>,
) -> Div {
    let inks = cards::inks(colours);
    let page = &view.panels.widget_page;
    let gap = match &page.held {
        Some(Held::Gap(drag)) => Some(drag),
        _ => None,
    };
    let widths = RowDrag::widths(gap, cards);
    let tiles: Vec<(RowCard, Stateful<Div>)> = cards
        .iter()
        .zip(&widths)
        .enumerate()
        .map(|(at, (card, width))| {
            let tile = tile(view, at, card, drawn_units(*width, slab), colours, icons, cx);
            (card.clone(), tile)
        })
        .collect();
    let left = page.slab_left.clone();
    cards::row(tiles, &widths, slab, |at| {
        grip(view, at, slab, &inks, cx)
    })
    .child(
        canvas(
            move |bounds, _, _| left.set(f32::from(bounds.origin.x) + LIST_INSET),
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// One widget on the stage: ringed while its settings are open, lit under the pointer and while
/// it is moved, with a button in its corner that takes it out.
fn tile(
    view: &SettingsView,
    at: usize,
    card: &RowCard,
    units: u8,
    colours: &RowColours,
    icons: &RefCell<Icons>,
    cx: &mut Context<SettingsView>,
) -> Stateful<Div> {
    let inks = cards::inks(colours);
    let page = &view.panels.widget_page;
    let opened = page.open.as_deref() == Some(card.id.as_str());
    let moving = matches!(&page.held, Some(Held::Widget { id, moving: true, .. }) if *id == card.id);
    let over = page.held.is_none() && page.over_widget == Some(at);
    let removable = page.held.is_none() && (over || page.over_remove == Some(at));
    let weak = cx.entity().downgrade();
    let (pressed, stepped) = (card.id.clone(), card.id.clone());
    let stepping = weak.clone();
    let focused = register_kbd_control(
        Some(Rc::new(move |_, cx| {
            let _ = weak.update(cx, |view, cx| open(view, &pressed, cx));
        })),
        Some(Rc::new(move |step, _, cx| {
            let change = RowChange::Shift(stepped.clone(), step < 0);
            let _ = stepping.update(cx, |view, cx| change_row(view, &change, cx));
        })),
    );
    let held = card.id.clone();
    let id = card.id.clone();
    div()
        .id(("stage-widget", at))
        .debug_selector(move || format!("stage-widget-{at}"))
        .relative()
        .flex_none()
        .cursor(if moving {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::PointingHand
        })
        .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
            guard("the pointer over a widget on the stage", || {
                follow_pointer(&mut view.panels.widget_page.over_widget, at, *hovered);
                cx.notify();
            })
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                guard("a press on a widget on the stage", || {
                    view.panels.widget_page.held = Some(Held::Widget {
                        id: held.clone(),
                        from: f32::from(event.position.x),
                        moving: false,
                    });
                    cx.notify();
                })
            }),
        )
        .child(
            cards::surface(&inks, over || moving)
                .w_full()
                .when(opened || moving || focused, |face| face.border_color(inks.ring))
                .when(focused, |face| {
                    face.shadow(vec![glaze::shadow(inks.ring, 0.0, 0.0, 0.0, 1.0, false)])
                })
                .children(inside(view, &card.id, units, false, (&inks, colours), icons)),
        )
        .when(removable, |tile| {
            tile.child(remove_button(view, at, id, icons, cx))
        })
}

/// Keeps `over` the one the pointer is on, as it goes onto one (`hovered`) or off it.
fn follow_pointer(over: &mut Option<usize>, at: usize, hovered: bool) {
    if hovered {
        *over = Some(at);
    } else if *over == Some(at) {
        *over = None;
    }
}

fn remove_button(
    view: &SettingsView,
    at: usize,
    id: String,
    icons: &RefCell<Icons>,
    cx: &mut Context<SettingsView>,
) -> Stateful<Div> {
    let t = view.tokens;
    let cross = icons
        .try_borrow_mut()
        .ok()
        .and_then(|mut icons| render_phosphor_mark("x", 10.0, t.text_primary, t.light, &mut icons));
    div()
        .id(("stage-remove", at))
        .debug_selector(move || format!("stage-remove-{at}"))
        .absolute()
        .top(px(-REMOVE_OUT))
        .right(px(-REMOVE_OUT))
        .size(px(REMOVE))
        .rounded_full()
        .bg(t.popover_bg)
        .border_1()
        .border_color(t.control_border_lit)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
            guard("the pointer over a widget's remove button", || {
                follow_pointer(&mut view.panels.widget_page.over_remove, at, *hovered);
                cx.notify();
            })
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
            guard("a widget removed from the row", || {
                let page = &mut view.panels.widget_page;
                page.over_remove = None;
                page.over_widget = None;
                if page.open.as_deref() == Some(id.as_str()) {
                    page.open = None;
                }
                change_row(view, &RowChange::Remove(id.clone()), cx);
            })
        }))
        .children(cross)
}

/// The grip over the gap after widget `at`: a short line under the pointer and while held.
fn grip(
    view: &SettingsView,
    at: usize,
    slab: f32,
    inks: &CardInks,
    cx: &mut Context<SettingsView>,
) -> Stateful<Div> {
    let page = &view.panels.widget_page;
    let held = matches!(&page.held, Some(Held::Gap(drag)) if drag.at == at);
    let line = if held {
        cards::GRIP_HELD
    } else if page.held.is_none() && page.over_gap == Some(at) {
        cards::GRIP_HOVER
    } else {
        0.0
    };
    div()
        .id(("stage-gap", at))
        .debug_selector(move || format!("stage-gap-{at}"))
        .cursor(CursorStyle::ResizeLeftRight)
        .flex()
        .items_center()
        .justify_center()
        .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
            guard("the pointer over a gap on the stage", || {
                follow_pointer(&mut view.panels.widget_page.over_gap, at, *hovered);
                cx.notify();
            })
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                guard("a press on a gap on the stage", || {
                    cx.stop_propagation();
                    let x = f32::from(event.position.x);
                    let taken = RowDrag::taken(&drawn_row(view), at, x, slab);
                    view.panels.widget_page.held = taken.map(Held::Gap);
                    cx.notify();
                })
            }),
        )
        .child(
            div()
                .w(px(cards::GRIP_WIDTH))
                .h(px(cards::GRIP_LENGTH))
                .rounded(px(cards::GRIP_WIDTH / 2.0))
                .bg(inks.meta)
                .opacity(line),
        )
}

/// While something on the stage is held, every move and the release anywhere in the window are
/// its.
fn pointer_held(
    view: &SettingsView,
    slab: f32,
    cx: &mut Context<SettingsView>,
) -> Option<AnyElement> {
    let resizing = matches!(view.panels.widget_page.held.as_ref()?, Held::Gap(_));
    let weak = cx.entity().downgrade();
    Some(
        canvas(
            |_, _, _| (),
            move |_, _, window: &mut Window, _| {
                if resizing {
                    window.set_window_cursor_style(CursorStyle::ResizeLeftRight);
                }
                let moved = weak.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let pressed = event.pressed_button == Some(MouseButton::Left);
                    let x = f32::from(event.position.x);
                    let _ = moved.update(cx, |view, cx| {
                        guard("something on the stage dragged", || {
                            held_moved(view, x, pressed, slab, cx)
                        })
                    });
                });
                let up = weak.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let _ = up.update(cx, |view, cx| {
                        guard("something on the stage let go", || held_let_go(view, true, cx))
                    });
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element(),
    )
}

/// The gallery: every widget drawn as the row would draw it, a press putting it in or taking it
/// out.
pub fn gallery(view: &mut SettingsView, across: f32, cx: &mut Context<SettingsView>) -> Div {
    let icons = RefCell::new(std::mem::take(&mut view.icons));
    let drawn = gallery_with(view, across, &icons, cx);
    view.icons = icons.into_inner();
    drawn
}

/// FlashRail's own widgets, offered as the gallery offers them.
pub fn own_widgets(view: &mut SettingsView, across: f32, cx: &mut Context<SettingsView>) -> Div {
    let icons = RefCell::new(std::mem::take(&mut view.icons));
    let offers = offers(view, &offered(&[]), across, &icons, cx);
    view.icons = icons.into_inner();
    offers
}

/// The launcher as it opens, `wide` across, with a clock, the weather and a song in its row: a
/// picture of it, not a row to work on.
pub fn portrait(view: &mut SettingsView, wide: f32, _cx: &mut Context<SettingsView>) -> Div {
    let icons = RefCell::new(std::mem::take(&mut view.icons));
    let colours = colours_of(view);
    let inks = cards::inks(&colours);
    let slab = wide - 2.0 * (LAUNCHER_EDGE + LIST_INSET);
    let shown = [(CLOCK, 3), (WEATHER, 6), (NOW_PLAYING, 3)].map(|(id, units)| RowCard {
        id: id.to_string(),
        units,
    });
    let widths = RowDrag::widths(None, &shown);
    let tiles: Vec<(RowCard, Div)> = shown
        .iter()
        .map(|card| {
            let units = drawn_units(f32::from(card.units), slab);
            let tile = cards::surface(&inks, false).children(inside(
                view,
                &card.id,
                units,
                true,
                (&inks, &colours),
                &icons,
            ));
            (card.clone(), tile)
        })
        .collect();
    view.icons = icons.into_inner();
    div()
        .debug_selector(|| "launcher-portrait".to_string())
        .w(px(wide))
        .rounded(px(WINDOW_RADIUS))
        .bg(colours.fill)
        .border_1()
        .border_color(colours.hairline_strong)
        .shadow(popover_shadow(&colours))
        .flex()
        .flex_col()
        .pb(px(LIST_INSET))
        .child(search_bar(&colours))
        .child(cards::row(tiles, &widths, slab, |at| {
            div().id(("portrait-gap", at))
        }))
}

/// `ids` drawn as the row would draw each, a press putting it in or taking it out.
fn offers(
    view: &SettingsView,
    ids: &[String],
    across: f32,
    icons: &RefCell<Icons>,
    cx: &mut Context<SettingsView>,
) -> Div {
    let each = if across >= TWO_COLUMNS_FROM {
        (across - OFFER_GAP) / 2.0
    } else {
        across
    };
    let in_row: Vec<String> = view
        .prefs
        .widgets
        .row_or_pins()
        .into_iter()
        .map(|card| card.id)
        .collect();
    let full = in_row.len() >= MOST_CARDS;
    let drawn = ids
        .iter()
        .map(|id| offer(view, id, each, in_row.contains(id), full, icons, cx))
        .collect::<Vec<_>>();
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap(px(OFFER_GAP))
        .children(drawn)
}

fn gallery_with(
    view: &SettingsView,
    across: f32,
    icons: &RefCell<Icons>,
    cx: &mut Context<SettingsView>,
) -> Div {
    let full = view.prefs.widgets.row_or_pins().len() >= MOST_CARDS;
    let offers = offers(
        view,
        &offered(&view.panels.installed_widgets),
        across,
        icons,
        cx,
    );
    let words: SharedString = if full {
        FULL.into()
    } else {
        "Click one to add it to your row, or to take it out.".into()
    };
    let t = view.tokens;
    section_bare(
        "All widgets",
        Some(words),
        offers,
        &t,
    )
    .child(
        div()
            .px(px(2.0))
            .pt(px(12.0))
            .text_size(px(11.5))
            .text_color(t.text_muted)
            .child("More come with extensions: type Widget Store in the launcher."),
    )
}

fn offer(
    view: &SettingsView,
    id: &str,
    wide: f32,
    added: bool,
    full: bool,
    icons: &RefCell<Icons>,
    cx: &mut Context<SettingsView>,
) -> Stateful<Div> {
    let t = view.tokens;
    let colours = colours_of(view);
    let inks = cards::inks(&colours);
    let installed = &view.panels.installed_widgets;
    let shut = full && !added;
    let over = !shut && view.panels.widget_page.over_offer.as_deref() == Some(id);
    let units = drawn_units(
        f32::from(OFFER_UNITS) * (wide - 2.0 * OFFER_PAD) / (SLAB / 2.0),
        SLAB,
    )
    .min(OFFER_UNITS);
    let weak = cx.entity().downgrade();
    let (pressed, hovered, clicked) = (id.to_string(), id.to_string(), id.to_string());
    let focused = !shut
        && register_kbd_control(
            Some(Rc::new(move |_, cx| {
                let _ = weak.update(cx, |view, cx| toggle_offer(view, &pressed, cx));
            })),
            None,
        );
    let (mark, ink): (&str, Hsla) = if added {
        ("check", t.switch_on_thumb)
    } else {
        ("plus", t.text_secondary)
    };
    let badge = icons
        .try_borrow_mut()
        .ok()
        .and_then(|mut icons| render_phosphor_mark(mark, 12.0, ink, t.light, &mut icons));
    let rings: Vec<BoxShadow> = if focused {
        focus_ring_shadows(&t)
    } else {
        Vec::new()
    };
    let probe = id.to_string();
    div()
        .id(SharedString::from(format!("widget-offer-{id}")))
        .debug_selector(move || format!("widget-offer-{probe}"))
        .w(px(wide))
        .flex_none()
        .rounded(px(OFFER_RADIUS))
        .bg(if over { t.control_hover } else { t.section_bg })
        .border_1()
        .border_color(if added {
            t.control_border_lit
        } else {
            t.section_border
        })
        .shadow(rings)
        .flex()
        .flex_col()
        .when(shut, |this| this.opacity(0.5))
        .when(!shut, |this| {
            this.cursor_pointer()
                .on_hover(cx.listener(move |view, on: &bool, _, cx| {
                    guard("the pointer over a widget in the gallery", || {
                        let over = &mut view.panels.widget_page.over_offer;
                        if *on {
                            *over = Some(hovered.clone());
                        } else if over.as_deref() == Some(hovered.as_str()) {
                            *over = None;
                        }
                        cx.notify();
                    })
                }))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    guard("a press on a widget in the gallery", || {
                        toggle_offer(view, &clicked, cx)
                    })
                }))
        })
        .child(
            div()
                .w_full()
                .p(px(OFFER_PAD))
                .rounded_t(px(OFFER_RADIUS - 1.0))
                .bg(colours.fill)
                .child(
                    cards::surface(&inks, false)
                        .w_full()
                        .children(inside(view, id, units, true, (&inks, &colours), icons)),
                ),
        )
        .child(
            div()
                .w_full()
                .px(px(OFFER_PAD + 6.0))
                .py(px(10.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(title(installed, id)),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .text_color(t.text_secondary)
                                .child(about(installed, id)),
                        ),
                )
                .child(
                    div()
                        .size(px(20.0))
                        .flex_none()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(added, |this| this.bg(t.switch_on_track))
                        .when(!added, |this| {
                            this.border_1().border_color(t.control_border_lit)
                        })
                        .children(badge),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_widget_changes_places_once_the_pointer_is_past_its_neighbours_middle() {
        let spans = [(0.0, 100.0), (108.0, 200.0), (316.0, 100.0)];
        assert_eq!(toward(&spans, 1, 200.0), None);
        assert_eq!(toward(&spans, 1, 49.0), Some(true));
        assert_eq!(toward(&spans, 1, 51.0), None);
        assert_eq!(toward(&spans, 1, 367.0), Some(false));
        assert_eq!(toward(&spans, 0, -40.0), None, "nothing stands before the first");
        assert_eq!(toward(&spans, 2, 900.0), None, "nor after the last");
    }

    #[test]
    fn a_narrow_stage_draws_a_widget_as_a_narrower_one() {
        assert_eq!(drawn_units(6.0, SLAB), 6);
        assert_eq!(drawn_units(6.0, SLAB * 0.8), 5);
        assert_eq!(drawn_units(3.0, SLAB * 0.72), 2, "narrower than the launcher has");
        assert_eq!(drawn_units(6.0, SLAB * 2.0), 6, "never wider than it is");
    }

    #[test]
    fn the_gallery_offers_every_widget_there_is_once() {
        let installed = [WidgetRecord {
            id: "ext:pokedex/random".into(),
            extension: "pokedex".into(),
            extension_title: "Pokédex".into(),
            title: "Random Pokémon".into(),
            ..Default::default()
        }];
        let ids = offered(&installed);
        assert_eq!(ids, [CLOCK, WORLD_CLOCK, WEATHER, NOW_PLAYING, "ext:pokedex/random"]);
        assert_eq!(title(&installed, "ext:pokedex/random"), "Random Pokémon");
        assert_eq!(about(&installed, "ext:pokedex/random"), "Pokédex");
        assert_eq!(title(&installed, WEATHER), "Weather");
    }
}
