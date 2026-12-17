//! The Now Playing tile: the song's cover, its name, how far it has got, and the buttons the
//! keyboard's media keys are. Where there is no room for buttons the cover is one.

use std::rc::Rc;
use std::sync::Arc;

use flashrail_core::media::{Press, Track};
use gpui_kit::{
    div, hsla, img, prelude::*, px, AnyElement, App, Background, ClickEvent, Div, Hsla,
    MouseButton, ObjectFit, RenderImage, Window,
};

use super::templates::{bar, minutes};
use super::{
    beside, headline, label, stack, title, waiting, CardInks, CARD_FACE, CARD_PAD, PICTURE_GAP,
};
use crate::ui::faces;
use crate::ui::guard::guard;
use crate::ui::pen::{self, Pen};

/// What a press on one of the tile's buttons does, in the window that drew it.
pub type OnPress = Rc<dyn Fn(Press, &mut Window, &mut App)>;

/// The pointer came onto one of the tile's buttons, or left it.
pub type OnOver = Rc<dyn Fn(Press, bool, &mut Window, &mut App)>;

/// What the tile draws from: the track, its cover, and what its buttons do; without `press` they
/// are drawn but take no pointer. `over` is the button the pointer is on.
#[derive(Clone, Default)]
pub struct Playing {
    /// The player has answered at least once, so no track means nothing is playing.
    pub heard: bool,
    pub track: Option<Track>,
    pub cover: Option<Arc<RenderImage>>,
    pub app_icon: Option<Arc<RenderImage>>,
    pub press: Option<OnPress>,
    pub over: Option<Press>,
    pub on_over: Option<OnOver>,
}

/// The narrowest tile with buttons of its own, with the bar and the times beside the artist, and
/// with the button to the track before.
const BUTTONS_FROM: u8 = 5;
const BAR_FROM: u8 = 6;
const PREVIOUS_FROM: u8 = 8;
/// A cover's corners, and the app-icon badge / fallback tile geometry.
const COVER_RADIUS: f32 = 8.0;
const APP_BADGE_SIZE: f32 = 16.0;
const APP_BADGE_RADIUS: f32 = 4.5;
const APP_BADGE_RING: f32 = 1.5;
const APP_TILE_ICON: f32 = 26.0;
/// A skip button, and the one that plays and pauses.
const SKIP: f32 = 28.0;
const TOGGLE: f32 = 32.0;
/// How dim the cover stands under the glyph on it.
const COVER_DIM: f32 = 0.48;

/// The buttons a tile `units` wide has beside its words.
pub fn buttons_across(units: u8) -> &'static [Press] {
    match units {
        0..BUTTONS_FROM => &[],
        BUTTONS_FROM..PREVIOUS_FROM => &[Press::Toggle, Press::Next],
        _ => &[Press::Previous, Press::Toggle, Press::Next],
    }
}

/// The subtitle line under the track title: the artist, optionally paired with the playing
/// app's friendly name (`"Artist · App"`) when both are distinct and the tile has room.
pub fn subtitle_text(track: &Track, units: u8) -> String {
    let artist = track.artist.trim();
    let app = track.app_name.trim();
    if artist.is_empty() {
        return app.to_string();
    }
    if app.is_empty() || units < BAR_FROM {
        return artist.to_string();
    }
    if track.duration.is_some() && units < PREVIOUS_FROM {
        return artist.to_string();
    }
    let artist_lower = artist.to_ascii_lowercase();
    let title_lower = track.title.to_ascii_lowercase();
    let app_lower = app.to_ascii_lowercase();
    if artist_lower.contains(&app_lower) || title_lower.contains(&app_lower) {
        return artist.to_string();
    }
    format!("{artist} · {app}")
}

/// The tile's content `units` wide at `now` (milliseconds since the Unix epoch).
pub(crate) fn now_playing(
    inks: &CardInks,
    units: u8,
    playing: &Playing,
    now: f64,
) -> Vec<AnyElement> {
    let Some(track) = &playing.track else {
        let quiet = faces::quiet_cover(CARD_FACE, inks.light).into_any_element();
        let (what, next) = if playing.heard {
            ("Nothing playing", "Play something and it shows here")
        } else {
            ("Now Playing", "Asking what is playing")
        };
        return waiting(inks, Some(quiet), what, next);
    };
    let subtitle = subtitle_text(track, units);
    let under = if units >= BAR_FROM {
        progress(inks, track, subtitle, now)
    } else {
        label(inks, subtitle)
    };
    let words = stack(false, vec![headline(inks, track.title.clone()), under]).flex_1();
    let buttons = buttons_across(units);
    let cover = cover(inks, track, playing, buttons.is_empty());
    vec![div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(CARD_PAD))
        .child(beside(Some(cover), words).flex_1())
        .when(!buttons.is_empty(), |this| {
            this.child(controls(inks, track, playing, buttons))
        })
        .into_any_element()]
}

/// Who it is by, then how far it has got, and the time when it has an end.
fn progress(inks: &CardInks, track: &Track, subtitle: String, now: f64) -> Div {
    let at = track.position_at(now);
    let ink = if track.playing {
        match track.cover.as_ref().or(track.app_icon.as_ref()) {
            Some(cover) => faces::lit(cover.tone, inks.light, inks.text),
            None => faces::Hue::of(&track.title).ink(inks.light),
        }
    } else {
        inks.meta
    };
    let length = track.duration;
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(PICTURE_GAP))
        .child(label(inks, subtitle).flex_shrink(1.))
        .children(length.map(|length| {
            div()
                .debug_selector(|| "media-bar".to_string())
                .flex_1()
                .min_w(px(CARD_PAD * 3.0))
                .child(bar((at / length) as f32, ink))
        }))
        .children(length.map(|length| {
            label(inks, format!("{} / {}", minutes(at), minutes(length))).flex_none()
        }))
}

/// The cover, the playing app's icon tile, or the song's own colours without either.
/// When both album art and an app icon exist, a crisp 16 px app-icon badge sits at the
/// bottom-right corner of the artwork. As the tile's only button it plays and pauses,
/// and says so under the pointer and while paused.
fn cover(inks: &CardInks, track: &Track, playing: &Playing, button: bool) -> AnyElement {
    let artwork = match (&playing.cover, &playing.app_icon) {
        (Some(picture), _) => div()
            .size_full()
            .rounded(px(COVER_RADIUS))
            .overflow_hidden()
            .child(
                img(picture.clone())
                    .size_full()
                    .rounded(px(COVER_RADIUS))
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element(),
        (None, Some(icon)) => {
            let (tile_bg, tile_border) = if inks.light {
                (hsla(0.0, 0.0, 0.0, 0.05), hsla(0.0, 0.0, 0.0, 0.08))
            } else {
                (hsla(0.0, 0.0, 1.0, 0.07), hsla(0.0, 0.0, 1.0, 0.09))
            };
            div()
                .debug_selector(|| "media-app-tile".to_string())
                .size_full()
                .rounded(px(COVER_RADIUS))
                .bg(tile_bg)
                .border_1()
                .border_color(tile_border)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(icon.clone())
                        .size(px(APP_TILE_ICON))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        }
        (None, None) => div()
            .size_full()
            .rounded(px(COVER_RADIUS))
            .overflow_hidden()
            .child(faces::cover(&track.title, CARD_FACE, false))
            .into_any_element(),
    };

    let badge = match (&playing.cover, &playing.app_icon) {
        (Some(_), Some(icon)) => {
            let (badge_bg, ring) = if inks.light {
                (hsla(0.0, 0.0, 0.98, 1.0), hsla(0.0, 0.0, 0.96, 0.98))
            } else {
                (hsla(0.0, 0.0, 0.11, 1.0), hsla(0.0, 0.0, 0.09, 0.98))
            };
            Some(
                div()
                    .debug_selector(|| "media-app-badge".to_string())
                    .absolute()
                    .right(px(-2.0))
                    .bottom(px(-2.0))
                    .size(px(APP_BADGE_SIZE))
                    .rounded(px(APP_BADGE_RADIUS))
                    .bg(badge_bg)
                    .border(px(APP_BADGE_RING))
                    .border_color(ring)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(icon.clone()).size_full().object_fit(ObjectFit::Contain)),
            )
        }
        _ => None,
    };

    let face = div()
        .size(px(CARD_FACE))
        .flex_none()
        .relative()
        .child(artwork)
        .children(badge);
    if !button {
        return face.into_any_element();
    }
    let white: Background = gpui_kit::white().into();
    let paused = !track.playing;
    let over = div()
        .debug_selector(|| "media-cover-over".to_string())
        .absolute()
        .inset_0()
        .rounded(px(COVER_RADIUS))
        .bg(hsla(0.0, 0.0, 0.0, COVER_DIM))
        .flex()
        .items_center()
        .justify_center()
        .child(glyph(Press::Toggle, paused, 18.0, white));
    pressed(
        face.when(paused || playing.over == Some(Press::Toggle), |face| face.child(over))
            .id(name_of(Press::Toggle)),
        Press::Toggle,
        playing,
    )
    .into_any_element()
}

/// A button's id.
fn name_of(press: Press) -> &'static str {
    match press {
        Press::Toggle => "media-toggle",
        Press::Next => "media-next",
        Press::Previous => "media-previous",
    }
}

/// `button` presses `press`, and keeps the pointer's press from the tile beneath it.
fn pressed(
    button: gpui_kit::Stateful<Div>,
    press: Press,
    playing: &Playing,
) -> gpui_kit::Stateful<Div> {
    let button = button.debug_selector(move || name_of(press).to_string());
    let Some(on_press) = playing.press.clone() else {
        return button;
    };
    let on_over = playing.on_over.clone();
    button
        .when_some(on_over, |button, on_over| {
            button.on_hover(move |over: &bool, window, cx| {
                guard("the pointer over a media button", || {
                    on_over(press, *over, window, cx)
                })
            })
        })
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_: &ClickEvent, window, cx| {
            guard("a press on the media widget", || {
                on_press(press, window, cx)
            })
        })
}

/// The buttons beside the words: play and pause on a solid disc, the skips bare until the
/// pointer is on them, and dim where the player has nothing to skip to.
fn controls(
    inks: &CardInks,
    track: &Track,
    playing: &Playing,
    buttons: &[Press],
) -> Div {
    let on_disc: Hsla = if inks.light {
        gpui_kit::white()
    } else {
        hsla(0.0, 0.0, 0.07, 1.0)
    };
    let made = buttons.iter().map(|press| {
        let (side, ink) = match press {
            Press::Toggle => (TOGGLE, on_disc),
            _ => (SKIP, inks.text),
        };
        let can = match press {
            Press::Toggle => true,
            Press::Next => track.can_next,
            Press::Previous => track.can_previous,
        };
        let button = div()
            .id(name_of(*press))
            .size(px(side))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .child(glyph(*press, !track.playing, 16.0, ink.into()));
        let lit = playing.over == Some(*press);
        let button = match press {
            Press::Toggle => button
                .bg(inks.text)
                .when(lit, |disc| disc.opacity(0.86)),
            _ if can => button.when(lit, |skip| skip.bg(inks.meta.opacity(0.18))),
            _ => button.opacity(0.32),
        };
        if can {
            pressed(button, *press, playing)
        } else {
            button
        }
    });
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.0))
        .children(made)
}

/// A button's glyph on a sixteen-unit square.
fn glyph(press: Press, paused: bool, size: f32, ink: Background) -> gpui_kit::Canvas<()> {
    pen::picture(size, 16.0, move |pen| match (press, paused) {
        (Press::Toggle, true) => wedge(pen, (5.4, 13.0), ink),
        (Press::Toggle, false) => pen.lines(
            2.6,
            &[((5.3, 4.1), (5.3, 11.9)), ((10.7, 4.1), (10.7, 11.9))],
            ink,
        ),
        (Press::Next, _) => {
            wedge(pen, (3.6, 10.2), ink);
            pen.lines(1.7, &[((12.6, 4.2), (12.6, 11.8))], ink);
        }
        (Press::Previous, _) => {
            wedge(pen, (12.4, 5.8), ink);
            pen.lines(1.7, &[((3.4, 4.2), (3.4, 11.8))], ink);
        }
    })
}

/// A triangle with round corners, its flat side at `from` and its point at `to` across.
fn wedge(pen: &mut Pen, (from, to): (f32, f32), ink: Background) {
    let (top, point, foot) = ((from, 4.0), (to, 8.0), (from, 12.0));
    let mut path = gpui_kit::PathBuilder::fill();
    path.move_to(pen.at(top.0, top.1));
    path.line_to(pen.at(point.0, point.1));
    path.line_to(pen.at(foot.0, foot.1));
    path.close();
    pen.fill(path, ink);
    pen.lines(1.6, &[(top, point), (point, foot), (foot, top)], ink);
}

/// A song for the gallery where nothing is playing.
pub fn sample_track(now: f64) -> Track {
    Track {
        title: "Midnight City".into(),
        artist: "M83".into(),
        app_name: String::new(),
        playing: true,
        can_next: true,
        can_previous: true,
        position: 82.0,
        observed_at: now,
        rate: 1.0,
        duration: Some(243.0),
        cover: None,
        app_icon: None,
    }
}

/// The cover as the window draws it.
pub fn cover_picture(cover: &flashrail_core::media::cover::Cover) -> Arc<RenderImage> {
    let side = flashrail_core::media::cover::SIDE;
    crate::ui::capture::pixels::bgra_to_render_image(side, side, cover.bgra.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wider_tile_has_more_buttons_and_the_narrowest_presses_its_cover() {
        assert!(buttons_across(3).is_empty());
        assert_eq!(buttons_across(5), [Press::Toggle, Press::Next]);
        assert_eq!(
            buttons_across(12),
            [Press::Previous, Press::Toggle, Press::Next]
        );
    }

    #[test]
    fn subtitle_pairs_artist_and_app_without_crowding_or_duplicating() {
        let mut live = Track {
            title: "Playing VALORANT".into(),
            artist: "shroud".into(),
            app_name: "StreamNook".into(),
            duration: None,
            ..Track::default()
        };
        assert_eq!(subtitle_text(&live, 4), "shroud", "narrow tile keeps artist alone");
        assert_eq!(
            subtitle_text(&live, 6),
            "shroud · StreamNook",
            "live stream at 6 units pairs artist and app"
        );
        live.duration = Some(240.0);
        assert_eq!(
            subtitle_text(&live, 6),
            "shroud",
            "timed track at 6 units leaves room for bar and timestamps"
        );
        assert_eq!(
            subtitle_text(&live, 8),
            "shroud · StreamNook",
            "wide timed track pairs artist and app"
        );
        live.artist = "StreamNook".into();
        assert_eq!(
            subtitle_text(&live, 12),
            "StreamNook",
            "does not duplicate app name already in artist"
        );
    }
}
