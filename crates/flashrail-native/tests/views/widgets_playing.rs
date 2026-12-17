//! The Now Playing card: when it reads the player, what its buttons, Enter and its panel press,
//! and what it shows until the player agrees.

use std::sync::Arc;

use flashrail_core::media::{Press, Track};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use gpui::TestAppContext;

use crate::widgets_row::{brain_with, card, hide, later, status, summon};
use crate::{open_over, Launcher};

const PLAYING: &str = "flashrail:nowplaying";

fn song(playing: bool) -> Track {
    Track {
        title: "Weightless".into(),
        artist: "Marconi Union".into(),
        playing,
        can_next: true,
        can_previous: false,
        rate: 1.0,
        duration: Some(480.0),
        ..Track::default()
    }
}

/// A brain with a song on, its row the card `units` wide and a clock beside it where there is room.
fn brain_playing(units: u8) -> Arc<FakeBrain> {
    let mut cards = vec![card(PLAYING, units)];
    if units < 12 {
        cards.push(card("flashrail:clock", 12 - units));
    }
    let brain = brain_with(cards);
    brain.set_media(Ok(Some(song(true))));
    brain
}

fn reads(brain: &FakeBrain) -> usize {
    let calls = brain.calls();
    calls.iter().filter(|call| **call == BrainCall::MediaNow).count()
}

fn presses(brain: &FakeBrain) -> Vec<Press> {
    let pressed = |call| match call {
        BrainCall::MediaPress(press) => Some(press),
        _ => None,
    };
    brain.calls().into_iter().filter_map(pressed).collect()
}

fn plays(launcher: &mut Launcher) -> Option<bool> {
    launcher.view.read_with(launcher.cx, |view, _| {
        let track = view.widgets().media.playing.track.as_ref();
        track.map(|track| track.playing)
    })
}

fn click(launcher: &mut Launcher, name: &'static str) {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let button = launcher.cx.debug_bounds(name).expect(name).center();
    launcher.cx.simulate_click(button, gpui::Modifiers::none());
    launcher.cx.run_until_parked();
}

#[gpui::test]
fn the_player_is_read_each_second_while_the_card_shows_and_never_while_hidden(
    cx: &mut TestAppContext,
) {
    let brain = brain_playing(12);
    let mut launcher = open_over(cx, brain.clone());
    assert_eq!(plays(&mut launcher), Some(true));
    let at_first = reads(&brain);
    later(&mut launcher, 1);
    later(&mut launcher, 1);
    assert_eq!(reads(&brain), at_first + 2);
    launcher.typed("a");
    later(&mut launcher, 5);
    assert_eq!(reads(&brain), at_first + 2, "typing hides the row");
    launcher.pressed("backspace");
    assert!(reads(&brain) > at_first + 2, "and the row back reads again");
    hide(&mut launcher);
    let hidden = reads(&brain);
    later(&mut launcher, 30);
    assert_eq!(reads(&brain), hidden, "a hidden launcher reads nothing");
    summon(&mut launcher);
    assert!(reads(&brain) > hidden);
}

#[gpui::test]
fn a_row_without_the_card_never_reads_the_player(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:clock", 12)]);
    let mut launcher = open_over(cx, brain.clone());
    later(&mut launcher, 5);
    assert_eq!(reads(&brain), 0);
}

#[gpui::test]
fn a_button_presses_the_player_and_leaves_the_card_unfocused(cx: &mut TestAppContext) {
    let brain = brain_playing(6);
    let mut launcher = open_over(cx, brain.clone());
    click(&mut launcher, "media-toggle");
    assert_eq!(presses(&brain), [Press::Toggle]);
    assert_eq!(plays(&mut launcher), Some(false), "paused before the player says so");
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.card_focused()),
        None
    );
    click(&mut launcher, "media-next");
    assert_eq!(presses(&brain), [Press::Toggle, Press::Next]);
}

#[gpui::test]
fn a_narrow_card_presses_its_cover(cx: &mut TestAppContext) {
    let brain = brain_playing(3);
    let mut launcher = open_over(cx, brain.clone());
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(launcher.cx.debug_bounds("media-next").is_none());
    assert!(launcher.cx.debug_bounds("media-cover-over").is_none());
    let cover = launcher.cx.debug_bounds("media-toggle").expect("the cover");
    let still = gpui::Modifiers::none();
    launcher.cx.simulate_mouse_move(cover.center(), None, still);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("media-cover-over").is_some(),
        "the pointer on the cover shows what a press does"
    );
    let aside = gpui::point(cover.right() + gpui::px(40.0), cover.center().y);
    launcher.cx.simulate_mouse_move(aside, None, still);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(launcher.cx.debug_bounds("media-cover-over").is_none());
    click(&mut launcher, "media-toggle");
    assert_eq!(presses(&brain), [Press::Toggle]);
}

#[gpui::test]
fn the_button_before_is_dead_where_the_player_has_nothing_before(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain_playing(12));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(launcher.cx.debug_bounds("media-next").is_some());
    assert!(launcher.cx.debug_bounds("media-previous").is_none());
}

#[gpui::test]
fn enter_plays_and_pauses_and_with_nothing_on_opens_the_settings(cx: &mut TestAppContext) {
    let brain = brain_playing(12);
    let settings = BrainCall::OpenSettings(Some(format!("widgets:{PLAYING}")));
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("enter");
    assert_eq!(presses(&brain), [Press::Toggle]);
    assert!(!brain.calls().contains(&settings));
    brain.set_media(Ok(None));
    later(&mut launcher, 1);
    assert_eq!(plays(&mut launcher), None);
    launcher.pressed("enter");
    assert_eq!(presses(&brain), [Press::Toggle]);
    assert!(brain.calls().contains(&settings));
}

#[gpui::test]
fn the_panel_offers_what_the_player_can_do_and_still_configures(cx: &mut TestAppContext) {
    let brain = brain_playing(12);
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("ctrl-k");
    let titles = launcher.view.read_with(launcher.cx, |view, _| {
        let (entries, _) = view.panel();
        entries.iter().map(|one| one.title.clone()).collect::<Vec<_>>()
    });
    assert_eq!(titles[..3], ["Pause", "Next Track", "Configure Widget"]);
    launcher.typed("next");
    launcher.pressed("enter");
    assert_eq!(presses(&brain), [Press::Next]);
    launcher.pressed("ctrl-k");
    launcher.typed("configure");
    launcher.pressed("enter");
    assert_eq!(presses(&brain), [Press::Next], "configuring presses nothing");
    let settings = BrainCall::OpenSettings(Some(format!("widgets:{PLAYING}")));
    assert!(brain.calls().contains(&settings));
}

#[gpui::test]
fn the_board_brings_its_last_tile_up_from_under_the_foot(cx: &mut TestAppContext) {
    let brain = brain_playing(12);
    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    let widgets = flashrail_core::presenter::Summon::Run("flashrail:widgets".into());
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned_for(&widgets, window, cx)));
    launcher
        .cx
        .simulate_resize(gpui::size(gpui::px(680.0), gpui::px(460.0)));
    launcher.cx.run_until_parked();
    for _ in 0..3 {
        launcher.pressed("tab");
    }
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let tall = launcher.cx.update(|window, _| window.viewport_size().height);
    let tile = launcher.cx.debug_bounds("widget-tile-nowplaying").expect("the tile");
    let foot = gpui::px(flashrail_native::ui::foot::FOOT_ROOM);
    assert!(tile.bottom() <= tall - foot, "{:?} of {tall:?}", tile.bottom());
    launcher.pressed("enter");
    assert!(brain
        .calls()
        .contains(&BrainCall::SetWidgetPinned("nowplaying".into(), false)));
}

#[gpui::test]
fn a_press_the_player_refuses_says_why_and_shows_how_it_stands(cx: &mut TestAppContext) {
    let brain = brain_playing(12);
    brain.set_media_press(Err("the player would not pause".into()));
    let mut launcher = open_over(cx, brain.clone());
    click(&mut launcher, "media-toggle");
    assert_eq!(plays(&mut launcher), Some(true));
    assert_eq!(status(&mut launcher), "the player would not pause");
}

fn solid_cover(shade: u8) -> Arc<flashrail_core::media::cover::Cover> {
    let side = flashrail_core::media::cover::SIDE;
    Arc::new(flashrail_core::media::cover::Cover {
        bgra: vec![shade; (side * side * 4) as usize],
        tone: [shade; 3],
    })
}

#[gpui::test]
fn an_app_icon_replaces_the_generic_note_when_no_cover_is_present(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card(PLAYING, 12)]);
    brain.set_media(Ok(Some(Track {
        title: "Playing VALORANT".into(),
        artist: "shroud".into(),
        app_name: "StreamNook".into(),
        cover: None,
        app_icon: Some(solid_cover(180)),
        ..song(true)
    })));
    let launcher = open_over(cx, brain);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("media-app-tile").is_some(),
        "app icon tile renders when cover is absent and app_icon is present"
    );
    assert!(
        launcher.cx.debug_bounds("media-app-badge").is_none(),
        "corner badge is not drawn when app icon is already the main tile"
    );
}

#[gpui::test]
fn a_cover_with_an_app_icon_draws_the_corner_badge(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card(PLAYING, 12)]);
    brain.set_media(Ok(Some(Track {
        title: "Midnight City".into(),
        artist: "M83".into(),
        app_name: "Spotify".into(),
        cover: Some(solid_cover(90)),
        app_icon: Some(solid_cover(200)),
        ..song(true)
    })));
    let launcher = open_over(cx, brain);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("media-app-badge").is_some(),
        "corner app-icon badge renders when both cover and app_icon are present"
    );
    assert!(
        launcher.cx.debug_bounds("media-app-tile").is_none(),
        "fallback app tile is not drawn when cover art is present"
    );
}
