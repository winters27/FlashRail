//! Flashrail's own tiles. The clock: the time, the days around today and a face. The world clock:
//! a face for each city, pale by day and navy by night. The weather: the sky now and over the
//! hours to come. What is playing is in `playing`.

use flashrail_core::weather::Weather;
use flashrail_core::widgets::row::{CLOCK, NOW_PLAYING, WEATHER, WORLD_CLOCK};
use flashrail_core::zones::Reading;
use gpui_kit::{div, prelude::*, px, white, AnyElement, Div, FontWeight};

use super::playing::{now_playing, Playing};
use super::{
    beside, has_right_side, label, line, reading, rule, sides, stack, title, waiting, CardInks,
    CARD_COLUMN_SIZE, CARD_FACE, CARD_LINE_GAP, CARD_PAD, CARD_PICTURE,
};
use crate::ui::faces::{self, Hue};
use crate::ui::sky::{self, Sky};
use crate::ui::widgets::{local_now, LocalNow};

/// What Flashrail's own cards draw from.
pub struct Feeds<'a> {
    pub world: &'a [(String, Option<Reading>)],
    pub weather: Option<&'a Result<Weather, String>>,
    pub weather_loading: bool,
    pub place_named: bool,
    pub seconds: bool,
    pub playing: &'a Playing,
    /// Milliseconds since the Unix epoch.
    pub now: f64,
}

/// A picture of the sky, over its words or an hour's reading.
pub const CARD_GLYPH: f32 = 16.0;
/// The weather card's words and range, on a tight line so three lines fit the tile.
const WEATHER_LINE: f32 = 14.0;
/// The narrowest weather card with the sky in words beside its picture.
const WEATHER_WORDS_FROM: u8 = 4;
/// An hour's column: the least it takes, the room it has over that, its text and its line.
const HOUR_COLUMN: f32 = 34.0;
const HOUR_AIR: f32 = 1.1;
const HOUR_AIR_WIDE: f32 = 1.4;
/// The narrowest weather card with its hours spread out.
const HOURS_WIDE_FROM: u8 = 11;
const HOUR_SIZE: f32 = 11.5;
const HOUR_LINE: f32 = 13.0;

/// The narrowest clock with the days around today, a day's column there, and today's disc.
const DAYS_FROM: u8 = 6;
const DAY_COLUMN: f32 = 21.0;
const DAY_COLUMN_WIDE: f32 = 32.0;
const DAY_DISC: f32 = 20.0;
const DAY_LETTER: f32 = 10.0;
/// Today's place among the seven days.
const TODAY: usize = 3;
/// The narrowest clock with its date in full, and its days spread out.
const DATE_FROM: u8 = 9;
/// The narrowest clock with its face beside the time, and beside one that counts the seconds.
const FACE_FROM: u8 = 3;
const SECONDS_FACE_FROM: u8 = 4;
/// The face and the gap before it where a clock is narrowest.
const SMALL_FACE: f32 = 34.0;
/// "AM" or "PM" beside the time.
const HALF_SIZE: f32 = 13.0;

/// A clock's face in a column of the world clock, and the units a city takes to show it.
const CITY_FACE: f32 = 34.0;
const CITY_UNITS: f32 = 2.0;
/// The sun or the moon before a city's name where its face has no room.
const CITY_SKY: f32 = 12.0;

/// How many cities a world clock `units` wide shows side by side.
pub fn cities_across(units: u8) -> usize {
    match units {
        0..=4 => 2,
        5..=8 => 3,
        _ => 4,
    }
}

/// How many hours to come a weather card `units` wide shows beside what it is now.
pub fn hours_across(units: u8) -> usize {
    match units {
        0..=5 => 0,
        6 => 2,
        7..=8 => 4,
        9..=10 => 5,
        _ => 7,
    }
}

/// The content of a built-in card `units` wide, or `None` for a card this module does not draw.
pub fn built_in(id: &str, units: u8, inks: &CardInks, feeds: &Feeds) -> Option<Vec<AnyElement>> {
    match id {
        CLOCK => Some(vec![clock(inks, units, feeds.seconds, local_now())]),
        WORLD_CLOCK => Some(world_clock(inks, units, feeds.world)),
        NOW_PLAYING => Some(now_playing(inks, units, feeds.playing, feeds.now)),
        WEATHER => {
            let nothing = |why: &str| {
                let sky = sky::picture(Sky::Partly, CARD_PICTURE, inks.light);
                waiting(inks, Some(sky.into_any_element()), "Weather", why)
            };
            Some(match (feeds.place_named, feeds.weather) {
                (false, _) => nothing("Set your place in Settings"),
                (true, Some(Ok(w))) => vec![weather(inks, units, w)],
                (true, Some(Err(_))) => nothing("Couldn't refresh"),
                (true, None) if feeds.weather_loading => nothing("Loading…"),
                (true, None) => nothing("No reading yet"),
            })
        }
        _ => None,
    }
}

/// "Friday, December 11" as "Fri, Dec 11".
fn short_date(label: &str) -> String {
    let short = |word: &str| word.chars().take(3).collect::<String>();
    let words: Vec<&str> = label.split([',', ' ']).filter(|w| !w.is_empty()).collect();
    match words.as_slice() {
        [day, month, number] => format!("{}, {} {number}", short(day), short(month)),
        _ => label.to_string(),
    }
}

/// The days around today in columns `column` wide, their letters over their dates, today's on a
/// coral disc.
pub(crate) fn days(inks: &CardInks, days: &[(u8, u32); 7], column: f32) -> Div {
    const LETTERS: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];
    let columns = days.iter().enumerate().map(|(at, (weekday, date))| {
        let today = at == TODAY;
        let letter = LETTERS[usize::from(*weekday) % LETTERS.len()];
        let (weight, ink) = if today {
            (FontWeight::SEMIBOLD, white())
        } else {
            (FontWeight::MEDIUM, inks.text.opacity(0.82))
        };
        div()
            .w(px(column))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(CARD_LINE_GAP))
            .child(
                line(DAY_LETTER, FontWeight::MEDIUM, inks.meta, letter).line_height(px(HOUR_LINE)),
            )
            .child(
                div()
                    .size(px(DAY_DISC))
                    .rounded_full()
                    .when(today, |disc| disc.bg(Hue::Coral.ink(true)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(HOUR_SIZE))
                    .font_weight(weight)
                    .text_color(ink)
                    .child(date.to_string()),
            )
    });
    div()
        .debug_selector(|| "clock-days".to_string())
        .flex_none()
        .flex()
        .items_center()
        .children(columns)
}

/// "4:42 PM" with its half of the day set small beside it.
fn time_of_day(inks: &CardInks, time: String) -> Div {
    let (figures, half) = match time.split_once(' ') {
        Some((figures, half)) => (figures.to_string(), half.to_string()),
        None => (time, String::new()),
    };
    div()
        .flex_none()
        .flex()
        .items_baseline()
        .gap(px(CARD_LINE_GAP * 2.0))
        .child(reading(inks, figures))
        .when(!half.is_empty(), |this| {
            this.child(line(HALF_SIZE, FontWeight::SEMIBOLD, inks.meta, half).flex_none())
        })
}

/// Whether a clock `units` wide has room for its face beside a time that may count `seconds`.
pub fn clock_shows_face(units: u8, seconds: bool) -> bool {
    units
        >= if seconds {
            SECONDS_FACE_FROM
        } else {
            FACE_FROM
        }
}

/// The clock: the time and date, the days around today with the room for them, and its face.
fn clock(inks: &CardInks, units: u8, seconds: bool, now: LocalNow) -> AnyElement {
    let time = if seconds {
        now.time_with_seconds
    } else {
        now.time_short
    };
    let date = if units >= DATE_FROM {
        now.date_label
    } else {
        short_date(&now.date_label)
    };
    let second = seconds.then_some(now.second);
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(CARD_PAD))
        .child(stack(false, vec![time_of_day(inks, time), label(inks, date)]))
        .when(units >= DAYS_FROM, |this| {
            let column = if units >= DATE_FROM {
                DAY_COLUMN_WIDE
            } else {
                DAY_COLUMN
            };
            this.child(days(inks, &now.days, column).ml_auto())
                .child(rule(inks))
        })
        .when(clock_shows_face(units, seconds), |this| {
            let size = if units < SECONDS_FACE_FROM {
                SMALL_FACE
            } else {
                CARD_FACE
            };
            this.child(faces::dial(now.minute_of_day, second, size, inks.light))
        })
        .into_any_element()
}

/// The minute of the day `offset` minutes ahead of `here`.
pub(crate) fn minute_there(here: u32, offset: i32) -> u32 {
    (here as i32 + offset).rem_euclid(24 * 60) as u32
}

fn clock_of(there: &Option<Reading>) -> String {
    there
        .as_ref()
        .map_or_else(|| "-".to_string(), |r| r.clock.clone())
}

/// How far ahead of this machine a place is, as a short label: "+8h", "-5h 30m", "Same time".
pub fn offset_words(minutes: i32) -> String {
    if minutes == 0 {
        return "Same time".to_string();
    }
    let sign = if minutes > 0 { '+' } else { '-' };
    let (hours, rest) = (minutes.abs() / 60, minutes.abs() % 60);
    match rest {
        0 => format!("{sign}{hours}h"),
        _ => format!("{sign}{hours}h {rest}m"),
    }
}

/// One of the world clock's cities: its face where there is room (`faced`), else the sun or the
/// moon before its name.
fn city_column(
    inks: &CardInks,
    city: &str,
    there: &Option<Reading>,
    here: u32,
    faced: bool,
) -> Div {
    let time = line(
        CARD_COLUMN_SIZE,
        FontWeight::SEMIBOLD,
        inks.text,
        clock_of(there),
    );
    let name = label(inks, city.to_string());
    let Some(there) = there else {
        return stack(false, vec![time, name]);
    };
    let minute = minute_there(here, there.offset_minutes);
    if faced {
        let face = faces::dial(minute, None, CITY_FACE, inks.light);
        return beside(
            Some(face.into_any_element()),
            stack(false, vec![time, name]),
        );
    }
    let sky = if faces::by_day(minute) {
        Sky::Clear
    } else {
        Sky::ClearNight
    };
    let named = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(CARD_LINE_GAP * 2.0))
        .child(sky::picture(sky, CITY_SKY, inks.light))
        .child(name);
    stack(false, vec![time, named])
}

fn world_clock(inks: &CardInks, units: u8, world: &[(String, Option<Reading>)]) -> Vec<AnyElement> {
    let here = local_now().minute_of_day;
    let face = |minute| faces::dial(minute, None, CARD_FACE, inks.light).into_any_element();
    match world {
        [] => waiting(
            inks,
            Some(face(here)),
            "World Clock",
            "Add a city in Settings",
        ),
        [(city, there)] => {
            let words = stack(
                false,
                vec![reading(inks, clock_of(there)), label(inks, city.clone())],
            );
            let face = there
                .as_ref()
                .map(|there| face(minute_there(here, there.offset_minutes)));
            let about = there
                .as_ref()
                .filter(|_| has_right_side(units))
                .map(|there| {
                    stack(
                        true,
                        vec![
                            title(inks, there.weekday.clone()),
                            label(inks, offset_words(there.offset_minutes)),
                        ],
                    )
                });
            vec![sides(beside(face, words), about)]
        }
        cities => {
            let shown = cities.len().min(cities_across(units));
            let faced = f32::from(units) / shown as f32 >= CITY_UNITS;
            let columns = cities.iter().take(shown).map(|(city, there)| {
                city_column(inks, city, there, here, faced)
                    .flex_1()
                    .min_w_0()
            });
            vec![div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(CARD_PAD))
                .children(columns)
                .into_any_element()]
        }
    }
}

/// A column of the weather card's hours: when, the sky's picture, and how warm.
fn hour_column(inks: &CardInks, when: String, sky: Sky, warm: f64, now: bool) -> Div {
    let ink = if now { inks.text } else { inks.meta };
    let warm = format!("{:.0}°", warm.round());
    div()
        .flex_1()
        .min_w(px(HOUR_COLUMN))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(CARD_LINE_GAP))
        .child(line(HOUR_SIZE, FontWeight::MEDIUM, ink, when).line_height(px(HOUR_LINE)))
        .child(sky::picture(sky, CARD_GLYPH, inks.light))
        .child(line(HOUR_SIZE, FontWeight::MEDIUM, inks.text, warm).line_height(px(HOUR_LINE)))
}

/// Now, then the first `shown` of the hours to come, side by side.
pub(crate) fn hours(inks: &CardInks, w: &Weather, shown: usize) -> Div {
    let sky = sky::of_code(w.code, w.is_day).1;
    let now = hour_column(inks, "Now".into(), sky, w.temperature, true);
    let later = w.hours.iter().take(shown).map(|hour| {
        hour_column(
            inks,
            sky::hour_words(hour.hour),
            sky::of_code(hour.code, hour.is_day).1,
            hour.temperature,
            false,
        )
    });
    div()
        .debug_selector(|| "weather-hours".to_string())
        .flex()
        .items_center()
        .child(now)
        .children(later)
}

/// The weather card: how warm and where, then the sky's picture over its words and the day's
/// range, then, with the room for it, the hours from now on past a hairline.
fn weather(inks: &CardInks, units: u8, w: &Weather) -> AnyElement {
    let (words, sky) = sky::of_code(w.code, w.is_day);
    let town = w.place.split(", ").next().unwrap_or_default().to_string();
    let range = label(
        inks,
        format!("H:{:.0}° L:{:.0}°", w.high.round(), w.low.round()),
    )
    .line_height(px(WEATHER_LINE));
    let mut about = vec![div().child(sky::picture(sky, CARD_GLYPH, inks.light))];
    if units >= WEATHER_WORDS_FROM {
        about.push(title(inks, words).line_height(px(WEATHER_LINE)));
    }
    about.push(range);
    let shown = hours_across(units).min(w.hours.len());
    let warm = reading(inks, format!("{:.0}°", w.temperature.round()));
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(CARD_PAD))
        .child(stack(false, vec![warm, label(inks, town)]).flex_shrink(1.))
        .child(
            stack(true, about)
                .flex_none()
                .when(shown > 0, |this| this.ml_auto()),
        )
        .when(shown > 0, |this| {
            let air = if units >= HOURS_WIDE_FROM {
                HOUR_AIR_WIDE
            } else {
                HOUR_AIR
            };
            let across = HOUR_COLUMN * (shown as f32 + 1.0) * air;
            this.child(rule(inks))
                .child(hours(inks, w, shown).flex_none().w(px(across)))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_tile_shortens_its_date_and_shows_fewer_cities() {
        assert_eq!(short_date("Friday, December 11"), "Fri, Dec 11");
        assert_eq!(short_date("Today"), "Today");
        assert_eq!(cities_across(3), 2);
        assert_eq!(cities_across(6), 3);
        assert_eq!(cities_across(12), 4);
    }

    #[test]
    fn the_narrowest_clock_gives_its_seconds_the_faces_room() {
        assert!(clock_shows_face(3, false));
        assert!(!clock_shows_face(2, false), "a preview squeezed below a tile's least");
        assert!(!clock_shows_face(3, true));
        assert!(clock_shows_face(4, true));
    }

    #[test]
    fn an_offset_reads_as_hours_ahead_or_behind() {
        assert_eq!(offset_words(480), "+8h");
        assert_eq!(offset_words(-330), "-5h 30m");
        assert_eq!(offset_words(0), "Same time");
    }

    #[test]
    fn a_city_across_midnight_keeps_a_time_of_day() {
        assert_eq!(minute_there(17 * 60, 9 * 60), 2 * 60);
        assert_eq!(minute_there(60, -5 * 60), 20 * 60);
        assert_eq!(minute_there(30, 0), 30);
    }
}
