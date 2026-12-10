//! Floating recording indicator model: 268 x 56 logical px Spectral Secondary
//! panel with static red dot (no blink), fixed-x tabular clock that stops while
//! paused, Stop/Cancel button, sound/pause subline, and "Starting the recording..."
//! busy sweep.

use std::time::{Duration, Instant};

use flashrail_core::display_map::{to_device, to_device_rect};
use flashrail_core::record::{PauseReason, RecordConfig, RecordFormat, Sound};

use crate::ui::capture::backdrop::look::{
    base::{Expression, LightField},
    busy, icon,
    paint::{self as lp, BoxSpec, Mask, Rgba},
    spectral as sp,
};
use crate::ui::capture::chrome::Dpi;
use crate::ui::capture::pixels::{on_device, PixelWriter, Pixels, Scaled};
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

pub const PANEL_W: i32 = 268;
pub const PANEL_H: i32 = 56;
pub const SIZE: (u32, u32) = (PANEL_W as u32, PANEL_H as u32);
pub const STARTING_TEXT: &str = "Starting the recording...";

const PANEL_FILL: u32 = sp::snap::SECONDARY.tint;
const PANEL_EDGE: u32 = sp::BORDER;
const LABEL_INK: u32 = sp::TEXT;
const CLOCK_INK: u32 = sp::TEXT_2;
const DOT_LIT: u32 = sp::snap::REC_RED;
const PAUSED_INK: u32 = sp::snap::REC_PAUSED;
const BUTTON_FILL: u32 = sp::snap::REC_RED;
const BUTTON_HOVER: u32 = 0x00F8_6B6B;
const BUTTON_INK: u32 = sp::SURFACE;

const LABEL_TOP: i32 = 12;
const SOUND_TOP: i32 = LABEL_TOP + 17 + 2;

const DOT_CENTRE: (i32, i32) = (18, LABEL_TOP + 9);
const DOT_RADIUS: f32 = 4.0;

const PAUSE_BAR: (i32, i32) = (2, 8);
const PAUSE_GAP: i32 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(self, (px, py): (i32, i32)) -> bool {
        (self.x..self.x + self.w).contains(&px) && (self.y..self.y + self.h).contains(&py)
    }
}

pub const BUTTON: Rect = {
    let (w, h) = (60, 24);
    Rect {
        x: PANEL_W - w - 14,
        y: (PANEL_H - h) / 2,
        w,
        h,
    }
};

/// The panel's size in device pixels on a screen of `scale`.
pub fn size_at(scale: f32) -> (u32, u32) {
    let d = |v: u32| to_device(v as f32, scale) as u32;
    (d(SIZE.0), d(SIZE.1))
}

/// Recording clock that stands still while paused and resumes from where it stood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    started: Instant,
    paused_since: Option<Instant>,
    paused_total: Duration,
}

impl Clock {
    pub fn new(started: Instant) -> Clock {
        Clock {
            started,
            paused_since: None,
            paused_total: Duration::ZERO,
        }
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        let paused = self.paused_total
            + self
                .paused_since
                .map_or(Duration::ZERO, |p| now.saturating_duration_since(p));
        now.saturating_duration_since(self.started)
            .saturating_sub(paused)
    }

    pub fn pause(&mut self, now: Instant) {
        if self.paused_since.is_none() {
            self.paused_since = Some(now);
        }
    }

    pub fn resume(&mut self, now: Instant) {
        if let Some(p) = self.paused_since.take() {
            self.paused_total += now.saturating_duration_since(p);
        }
    }

    pub fn paused(&self) -> bool {
        self.paused_since.is_some()
    }
}

/// Extracts and capitalizes the reason clause after `"Paused: "`.
pub fn pause_line(toast: &str) -> String {
    let reason = toast.split_once(": ").map_or(toast, |(_, r)| r);
    let mut chars = reason.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Formats a core [`PauseReason`] for line 2 of the indicator panel.
pub fn pause_reason_line(reason: PauseReason) -> String {
    pause_line(reason.words())
}

/// Formats the sound description shown on line 2 while recording or counting down.
pub fn sound_line(config: &RecordConfig) -> String {
    if config.format == RecordFormat::Gif {
        return "GIF, no sound".to_owned();
    }
    match config.sound {
        Sound::None => "No sound".to_owned(),
        Sound::System => "PC sound".to_owned(),
        Sound::Mic => "Mic".to_owned(),
        Sound::Both => "Mic and PC sound".to_owned(),
    }
}

/// Cursor shape requested by the indicator panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndicatorCursor {
    Move,
    Pointer,
}

/// Outcome of handling one pointer or window event on [`RecordingIndicator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndicatorStep {
    pub repaint: bool,
    pub cursor: IndicatorCursor,
    pub stop_requested: bool,
    pub begin_drag: bool,
}

/// Pure stateful model driving the floating recording indicator window.
pub struct RecordingIndicator {
    dpi: Dpi,
    clock: Clock,
    paused: Option<String>,
    drawn: u64,
    pointer: (i32, i32),
    over_button: bool,
    sound: String,
    starting: bool,
    opened: Instant,
    drawn_sweep: u32,
    pub stop_requested: bool,
}

impl RecordingIndicator {
    pub fn new(scale: f64, sound: String, starting: bool, now: Instant) -> Self {
        Self {
            dpi: Dpi::plan(scale, SIZE, None),
            clock: Clock::new(now),
            paused: None,
            drawn: 0,
            pointer: (0, 0),
            over_button: false,
            sound,
            starting,
            opened: now,
            drawn_sweep: 0,
            stop_requested: false,
        }
    }

    pub fn dpi(&self) -> Dpi {
        self.dpi
    }

    pub fn device_size(&self) -> (u32, u32) {
        self.dpi.device()
    }

    pub fn rescale(&mut self, scale: f64) -> (u32, u32) {
        self.dpi.rescale(scale, None)
    }

    pub fn starting(&self) -> bool {
        self.starting
    }

    pub fn paused_line(&self) -> Option<&str> {
        self.paused.as_deref()
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        self.clock.elapsed(now)
    }

    pub fn started(&mut self, now: Instant) -> bool {
        if !self.starting {
            return false;
        }
        self.starting = false;
        self.clock = Clock::new(now);
        self.paused = None;
        true
    }

    pub fn set_sound(&mut self, sound: String) -> bool {
        if sound == self.sound {
            return false;
        }
        self.sound = sound;
        true
    }

    pub fn set_paused(&mut self, why: Option<&str>, now: Instant) -> bool {
        let next = why.map(pause_line);
        let was_paused = self.clock.paused();
        match &next {
            Some(_) => self.clock.pause(now),
            None => self.clock.resume(now),
        }
        if next == self.paused && was_paused == self.clock.paused() {
            return false;
        }
        self.paused = next;
        true
    }

    pub fn pointer_moved(&mut self, device_px: (i32, i32)) -> IndicatorStep {
        let at = self
            .dpi
            .to_logical((f64::from(device_px.0), f64::from(device_px.1)));
        self.pointer = at;
        let over = BUTTON.contains(at);
        let repaint = over != self.over_button;
        self.over_button = over;
        IndicatorStep {
            repaint,
            cursor: if over {
                IndicatorCursor::Pointer
            } else {
                IndicatorCursor::Move
            },
            stop_requested: false,
            begin_drag: false,
        }
    }

    pub fn pointer_left(&mut self) -> IndicatorStep {
        let repaint = self.over_button;
        self.over_button = false;
        IndicatorStep {
            repaint,
            cursor: IndicatorCursor::Move,
            stop_requested: false,
            begin_drag: false,
        }
    }

    pub fn left_pressed(&mut self, device_px: (i32, i32)) -> IndicatorStep {
        let at = self
            .dpi
            .to_logical((f64::from(device_px.0), f64::from(device_px.1)));
        self.pointer = at;
        if BUTTON.contains(at) {
            self.stop_requested = true;
            IndicatorStep {
                repaint: false,
                cursor: IndicatorCursor::Pointer,
                stop_requested: true,
                begin_drag: false,
            }
        } else {
            IndicatorStep {
                repaint: false,
                cursor: IndicatorCursor::Move,
                stop_requested: false,
                begin_drag: true,
            }
        }
    }

    pub fn close_requested(&mut self) -> IndicatorStep {
        self.stop_requested = true;
        IndicatorStep {
            repaint: false,
            cursor: IndicatorCursor::Move,
            stop_requested: true,
            begin_drag: false,
        }
    }

    pub fn needs_tick_redraw(&self, now: Instant) -> bool {
        if self.starting {
            return busy::frame_key(now.saturating_duration_since(self.opened)) != self.drawn_sweep;
        }
        !self.clock.paused() && frame_key(self.clock.elapsed(now)) != self.drawn
    }

    pub fn next_frame_change(&self, now: Instant) -> Option<Instant> {
        if self.starting {
            return busy::next_change(self.opened, now);
        }
        (!self.clock.paused()).then(|| now + next_change(self.clock.elapsed(now)))
    }

    pub fn render(&mut self, w: usize, h: usize, now: Instant) -> Vec<u32> {
        let elapsed = self.clock.elapsed(now);
        self.drawn = frame_key(elapsed);
        let since = now.saturating_duration_since(self.opened);
        self.drawn_sweep = busy::frame_key(since);
        let sweep = if self.starting {
            busy::sweep(since)
        } else {
            None
        };
        let line = Line {
            sound: &self.sound,
            paused: self.paused.as_deref(),
            starting: self.starting,
            sweep,
        };
        let mut px = vec![0u32; w * h];
        let mut dev = Pixels::new(&mut px, w, h);
        paint(
            &mut Scaled::at(&mut dev, self.dpi.s, (0, 0), (PANEL_W, PANEL_H)),
            elapsed,
            self.over_button,
            line,
        );
        px
    }
}

/// Renders a single deterministic indicator snapshot at `scale` into `0x00RRGGBB` pixels.
pub fn render_snapshot(
    elapsed: Duration,
    over_button: bool,
    sound: &str,
    paused: Option<&str>,
    starting: bool,
    sweep: Option<f32>,
    scale: f32,
) -> (Vec<u32>, (u32, u32)) {
    let (w, h) = size_at(scale);
    let mut px = vec![0u32; (w * h) as usize];
    let mut dev = Pixels::new(&mut px, w as usize, h as usize);
    let line = Line {
        sound,
        paused,
        starting,
        sweep,
    };
    paint(
        &mut Scaled::at(&mut dev, scale, (0, 0), (PANEL_W, PANEL_H)),
        elapsed,
        over_button,
        line,
    );
    (px, (w, h))
}

pub fn frame_key(elapsed: Duration) -> u64 {
    elapsed.as_secs()
}

pub fn next_change(elapsed: Duration) -> Duration {
    Duration::from_secs(1) - Duration::from_nanos(u64::from(elapsed.subsec_nanos()))
}

pub fn clock_text(elapsed: Duration) -> String {
    let (minutes, seconds) = (elapsed.as_secs() / 60, elapsed.as_secs() % 60);
    format!("{minutes:02}:{seconds:02}")
}

#[derive(Clone, Copy)]
pub struct Line<'a> {
    pub sound: &'a str,
    pub paused: Option<&'a str>,
    pub starting: bool,
    pub sweep: Option<f32>,
}

fn label_style() -> Style {
    Style::new(12.5, Weight::SemiBold)
}

fn label_x() -> f32 {
    (DOT_CENTRE.0 + DOT_RADIUS as i32 + 7) as f32
}

fn clock_x() -> f32 {
    label_x() + ui::width("Recording", label_style()) + 8.0
}

/// Paints the full recording indicator panel into `canvas`.
pub fn paint(canvas: &mut dyn PixelWriter, elapsed: Duration, over_button: bool, line: Line<'_>) {
    let k = canvas.scale();
    let (cw, ch) = canvas.size();
    let whole = Rect {
        x: 0,
        y: 0,
        w: cw,
        h: ch,
    };
    let d = |v: i32| to_device(v as f32, k).max(0) as u32;
    let field = LightField::new(d(whole.w), d(whole.h), k, Expression::Secondary);
    field.draw(canvas, PANEL_FILL);
    frame_sides(canvas, whole, PANEL_EDGE);

    let (cx, cy) = DOT_CENTRE;
    let paused = line.paused.filter(|_| !line.starting);
    if paused.is_some() {
        let (bw, bh) = PAUSE_BAR;
        let left = cx - (2 * bw + PAUSE_GAP) / 2;
        for x in [left, left + bw + PAUSE_GAP] {
            fill(
                canvas,
                Rect {
                    x,
                    y: cy - bh / 2,
                    w: bw,
                    h: bh,
                },
                PAUSED_INK,
            );
        }
    } else {
        let reach = DOT_RADIUS.ceil() as i32 + 1;
        let mut dot = Mask::new_at(2 * reach as usize, 2 * reach as usize, k);
        icon::disc(&mut dot, reach as f32, reach as f32, DOT_RADIUS);
        let ink = if line.starting { PAUSED_INK } else { DOT_LIT };
        icon::blit_mask(canvas, &dot, cx - reach, cy - reach, ink);
    }

    let lx = label_x();
    let room = (BUTTON.x - 12) as f32 - lx;
    if line.starting {
        let words = ui::fit_end(STARTING_TEXT, label_style(), room);
        busy::draw_top(
            canvas,
            lx,
            LABEL_TOP,
            &words,
            label_style(),
            LABEL_INK,
            line.sweep,
        );
    } else {
        let word = if paused.is_some() {
            "Paused"
        } else {
            "Recording"
        };
        ui::draw_top(
            canvas,
            lx,
            LABEL_TOP,
            word,
            label_style(),
            LABEL_INK,
            Curve::Light,
        );
        let clock = Style::new(12.5, Weight::Medium).tabular();
        ui::draw_top(
            canvas,
            clock_x(),
            LABEL_TOP,
            &clock_text(elapsed),
            clock,
            CLOCK_INK,
            Curve::Light,
        );
    }

    let sound_style = Style::new(11.0, Weight::Regular);
    let words = paused.unwrap_or(line.sound);
    ui::draw_top(
        canvas,
        lx,
        SOUND_TOP,
        &ui::fit_end(words, sound_style, room),
        sound_style,
        CLOCK_INK,
        Curve::Light,
    );

    let face = Rgba::hex(if over_button {
        BUTTON_HOVER
    } else {
        BUTTON_FILL
    });
    let button = BoxSpec::new(BUTTON.w as f32, BUTTON.h as f32, 6.0, face, face)
        .at(k)
        .render();
    lp::blit(canvas, &button, BUTTON.x, BUTTON.y, 1.0);
    let word = Style::new(12.5, Weight::SemiBold);
    let action = if line.starting { "Cancel" } else { "Stop" };
    let tw = ui::width(action, word);
    ui::draw_top(
        canvas,
        BUTTON.x as f32 + ((BUTTON.w as f32 - tw) / 2.0).round(),
        BUTTON.y + ((BUTTON.h as f32 - ui::line_height(word)) / 2.0).round() as i32,
        action,
        word,
        BUTTON_INK,
        Curve::Light,
    );
}

fn fill(canvas: &mut dyn PixelWriter, r: Rect, rgb: u32) {
    for y in r.y..r.y + r.h {
        canvas.fill_run(r.x, r.x + r.w, y, rgb);
    }
}

fn frame_sides(canvas: &mut dyn PixelWriter, r: Rect, rgb: u32) {
    let line = |c: &mut dyn PixelWriter, (x, y, w, h): (i32, i32, i32, i32)| {
        for row in y..y + h {
            c.fill_run(x, x + w, row, rgb);
        }
    };
    let drawn = on_device(canvas, |dev, s, o| {
        let d = to_device_rect((r.x, r.y, r.w, r.h), s);
        let (x, y, w, h) = (d.0 + o.0, d.1 + o.1, d.2, d.3);
        let t = lp::hair(s) as i32;
        line(dev, (x, y + h - t, w, t));
        line(dev, (x, y, t, h));
        line(dev, (x + w - t, y, t, h));
    });
    if drawn.is_some() {
        return;
    }
    line(canvas, (r.x, r.y + r.h - 1, r.w, 1));
    line(canvas, (r.x, r.y, 1, r.h));
    line(canvas, (r.x + r.w - 1, r.y, 1, r.h));
}

#[cfg(test)]
mod checks {
    use super::*;

    const SOUND: Line<'static> = Line {
        sound: "Mic and PC sound",
        paused: None,
        starting: false,
        sweep: None,
    };
    const STARTING: Line<'static> = Line {
        sound: "Mic and PC sound",
        paused: None,
        starting: true,
        sweep: Some(0.45),
    };

    fn painted_with(elapsed: Duration, over_button: bool, line: Line<'_>) -> Vec<u32> {
        let mut px = vec![0u32; (PANEL_W * PANEL_H) as usize];
        let mut canvas = Pixels::new(&mut px, PANEL_W as usize, PANEL_H as usize);
        paint(&mut canvas, elapsed, over_button, line);
        px
    }

    fn painted(elapsed: Duration, over_button: bool) -> Vec<u32> {
        painted_with(elapsed, over_button, SOUND)
    }

    fn at(px: &[u32], x: i32, y: i32) -> u32 {
        px[(y * PANEL_W + x) as usize]
    }

    #[test]
    fn the_panel_draws_at_every_scale() {
        let paused = Line {
            sound: "Mic",
            paused: Some("The screen was locked"),
            starting: false,
            sweep: None,
        };
        for s in [1.25f32, 1.5, 1.75, 2.0] {
            let (w, h) = size_at(s);
            for (over, line) in [
                (false, SOUND),
                (true, SOUND),
                (false, STARTING),
                (false, paused),
            ] {
                let mut px = vec![0u32; (w * h) as usize];
                let mut canvas = Pixels::new(&mut px, w as usize, h as usize);
                let mut out = Scaled::at(&mut canvas, s, (0, 0), (PANEL_W, PANEL_H));
                paint(&mut out, Duration::from_secs(75), over, line);
                assert_eq!(out.counts(), (0, 0), "at {s}");
                drop(out);
                let mid = (h / 2) as usize * w as usize;
                assert_eq!(
                    px[mid + w as usize - 1],
                    PANEL_EDGE,
                    "at {s}: the right edge's ring"
                );
            }
        }
    }

    #[test]
    fn the_clock_stops_while_paused() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let mut c = Clock::new(t0);
        assert_eq!(c.elapsed(t0 + s(10)), s(10));
        c.pause(t0 + s(10));
        assert!(c.paused());
        assert_eq!(c.elapsed(t0 + s(70)), s(10), "still while paused");
        c.pause(t0 + s(80));
        c.resume(t0 + s(90));
        assert!(!c.paused());
        assert_eq!(c.elapsed(t0 + s(95)), s(15), "on from where it stood");
        c.resume(t0 + s(100));
        assert_eq!(
            c.elapsed(t0 + s(100)),
            s(20),
            "a resume with no pause changes nothing"
        );
        assert_eq!(
            pause_line("Paused: the screen was locked"),
            "The screen was locked"
        );
        assert_eq!(
            pause_line("Paused for a moment: the computer stopped responding"),
            "The computer stopped responding"
        );
    }

    #[test]
    fn a_paused_panel_says_why_with_a_pause_mark() {
        let paused = painted_with(
            Duration::from_secs(12),
            false,
            Line {
                sound: "Mic",
                paused: Some("The screen was locked"),
                starting: false,
                sweep: None,
            },
        );
        let (cx, cy) = DOT_CENTRE;
        for y in cy - 4..cy + 4 {
            for x in [cx - 3, cx - 2, cx + 1, cx + 2] {
                assert_eq!(at(&paused, x, y), PAUSED_INK, "({x}, {y})");
            }
            for x in [cx - 4, cx - 1, cx, cx + 3] {
                assert_eq!(at(&paused, x, y), PANEL_FILL, "({x}, {y})");
            }
        }
        assert_eq!(at(&paused, cx - 2, cy - 5), PANEL_FILL);
        assert_eq!(at(&paused, cx - 2, cy + 4), PANEL_FILL);
        assert_eq!(PAUSED_INK, sp::HEADING);
        let running = painted(Duration::from_secs(12), false);
        assert_ne!(paused, running);
    }

    #[test]
    fn the_clock_stays_put_between_recording_and_paused() {
        let first_ink = |line: Line<'_>| {
            let px = painted_with(Duration::from_secs(83), false, line);
            (clock_x() as i32 - 2..BUTTON.x)
                .find(|&x| (LABEL_TOP..SOUND_TOP).any(|y| at(&px, x, y) != PANEL_FILL))
        };
        let paused = Line {
            sound: "Mic",
            paused: Some("The screen was locked"),
            starting: false,
            sweep: None,
        };
        let (running, still) = (first_ink(SOUND), first_ink(paused));
        assert!(running.is_some());
        assert_eq!(running, still);
    }

    #[test]
    fn a_starting_panel_says_so_and_offers_cancel() {
        let px = painted_with(Duration::from_secs(83), false, STARTING);
        let (cx, cy) = DOT_CENTRE;
        assert_eq!(at(&px, cx, cy), PAUSED_INK);
        assert!(
            ui::width(STARTING_TEXT, label_style()) <= (BUTTON.x - 12) as f32 - label_x(),
            "the words fit whole"
        );
        assert_ne!(px, painted(Duration::from_secs(83), false));
        assert_eq!(px, painted_with(Duration::from_secs(84), false, STARTING));
    }

    #[test]
    fn button_sits_where_the_layout_puts_it() {
        assert_eq!(
            BUTTON,
            Rect {
                x: 194,
                y: 16,
                w: 60,
                h: 24
            }
        );
        assert_eq!(SIZE, (268, 56));
    }

    #[test]
    fn button_hit_test_is_inclusive_left_and_top_only() {
        assert!(BUTTON.contains((194, 16)));
        assert!(BUTTON.contains((253, 39)));
        assert!(!BUTTON.contains((254, 20)));
        assert!(!BUTTON.contains((198, 40)));
        assert!(!BUTTON.contains((193, 20)));
        assert!(!BUTTON.contains((198, 15)));
    }

    #[test]
    fn the_sound_line_fits_left_of_stop() {
        let room = (BUTTON.x - 12) as f32 - (DOT_CENTRE.0 + DOT_RADIUS as i32 + 7) as f32;
        let style = Style::new(11.0, Weight::Regular);
        for words in [
            "Mic and PC sound",
            "PC sound (mic unavailable)",
            "Mic (PC sound unavailable)",
            "No sound",
        ] {
            assert!(
                ui::width(words, style) <= room,
                "{words}: {} of {room}",
                ui::width(words, style)
            );
        }
        let px = painted(Duration::ZERO, false);
        let lit = (SOUND_TOP..SOUND_TOP + 14)
            .flat_map(|y| (29..BUTTON.x).map(move |x| (x, y)))
            .filter(|&(x, y)| at(&px, x, y) != PANEL_FILL)
            .count();
        assert!(lit > 40, "{lit}");
    }

    #[test]
    fn the_panel_draws_only_when_its_clock_changes() {
        let ms = Duration::from_millis;
        let mut drawn = frame_key(Duration::ZERO);
        let mut wake = next_change(Duration::ZERO);
        let mut frames = Vec::new();
        for t in (10..3000).step_by(10).map(ms) {
            if frame_key(t) != drawn {
                assert_eq!(t, wake, "a change the loop would not have woken for");
                frames.push(t.as_millis());
                drawn = frame_key(t);
                wake = t + next_change(t);
            }
        }
        assert_eq!(frames, [1000, 2000]);
    }

    #[test]
    fn clock_shows_minutes_and_seconds() {
        assert_eq!(clock_text(Duration::ZERO), "00:00");
        assert_eq!(clock_text(Duration::from_millis(12_900)), "00:12");
        assert_eq!(clock_text(Duration::from_secs(61)), "01:01");
        assert_eq!(clock_text(Duration::from_secs(100 * 60 + 5)), "100:05");
    }

    #[test]
    fn panel_has_the_menus_frame() {
        let px = painted(Duration::from_millis(700), false);
        for (x, y) in [
            (0, 0),
            (PANEL_W - 1, 0),
            (0, 55),
            (PANEL_W - 1, 55),
            (100, 55),
            (0, 30),
            (PANEL_W - 1, 30),
        ] {
            assert_eq!(at(&px, x, y), PANEL_EDGE, "({x}, {y})");
        }
        let lum = |c: u32| ((c >> 16) & 0xFF) + ((c >> 8) & 0xFF) + (c & 0xFF);
        let (mid, quarter, near) = (
            at(&px, PANEL_W / 2, 0),
            at(&px, PANEL_W / 4, 0),
            at(&px, 10, 0),
        );
        assert!(
            lum(mid) > lum(quarter) && lum(quarter) > lum(near) && lum(near) >= lum(PANEL_FILL),
            "{mid:06x} {quarter:06x} {near:06x}"
        );
        assert_ne!(mid, PANEL_EDGE);
        assert_eq!(at(&px, 1, 1), PANEL_FILL);
        assert_eq!(at(&px, 120, 50), PANEL_FILL);
    }

    #[test]
    fn button_changes_colour_under_the_pointer() {
        let corner_inside = (BUTTON.x + 2, BUTTON.y + 2);
        let idle = painted(Duration::ZERO, false);
        let hovered = painted(Duration::ZERO, true);
        assert_eq!(at(&idle, corner_inside.0, corner_inside.1), BUTTON_FILL);
        assert_eq!(at(&hovered, corner_inside.0, corner_inside.1), BUTTON_HOVER);
        assert_ne!(at(&idle, BUTTON.x, BUTTON.y), BUTTON_FILL);
    }

    #[test]
    fn the_dot_is_lit_and_still_with_no_glow() {
        let (cx, cy) = DOT_CENTRE;
        for ms in [0u64, 100, 700, 61_250] {
            let px = painted(Duration::from_millis(ms), false);
            assert_eq!(at(&px, cx, cy), DOT_LIT, "{ms} ms");
            assert_eq!(at(&px, cx + 8, cy), PANEL_FILL, "glow at {ms} ms");
        }
    }

    #[test]
    fn the_dot_is_a_smooth_symmetric_disc() {
        let px = painted(Duration::ZERO, false);
        let (cx, cy) = DOT_CENTRE;
        let r = DOT_RADIUS as i32;
        for d in 0..r {
            for (x, y) in [
                (cx + d, cy),
                (cx - 1 - d, cy),
                (cx, cy + d),
                (cx, cy - 1 - d),
            ] {
                assert_eq!(at(&px, x, y), DOT_LIT, "({x}, {y})");
            }
        }
        for (x, y) in [
            (cx + r, cy),
            (cx - 1 - r, cy),
            (cx, cy + r),
            (cx, cy - 1 - r),
        ] {
            assert_eq!(at(&px, x, y), PANEL_FILL, "past the edge at ({x}, {y})");
        }
        for dy in -r - 1..=r {
            for dx in -r - 1..=r {
                let p = at(&px, cx + dx, cy + dy);
                assert_eq!(
                    p,
                    at(&px, cx - 1 - dx, cy + dy),
                    "left-right at ({dx}, {dy})"
                );
                assert_eq!(p, at(&px, cx + dx, cy - 1 - dy), "up-down at ({dx}, {dy})");
            }
        }
        let soft = (-r..r)
            .flat_map(|dy| (-r..r).map(move |dx| (dx, dy)))
            .map(|(dx, dy)| at(&px, cx + dx, cy + dy))
            .filter(|&p| p != DOT_LIT && p != PANEL_FILL)
            .count();
        assert!(soft >= 8, "{soft} soft pixels");
    }

    #[test]
    fn painting_a_smaller_window_clips_instead_of_panicking() {
        let mut px = vec![0u32; 30 * 10];
        let mut canvas = Pixels::new(&mut px, 30, 10);
        paint(
            &mut canvas,
            Duration::ZERO,
            true,
            Line {
                sound: "Mic",
                paused: None,
                starting: false,
                sweep: None,
            },
        );
        assert_eq!(px[0], PANEL_EDGE);
    }

    #[test]
    fn model_transitions_handle_starting_pause_stop_and_drag() {
        let t0 = Instant::now();
        let mut model = RecordingIndicator::new(1.0, "Mic and PC sound".to_owned(), true, t0);
        assert!(model.starting());
        let drag = model.left_pressed((40, 20));
        assert!(drag.begin_drag);
        assert!(!drag.stop_requested);

        let moved = model.pointer_moved((BUTTON.x + 10, BUTTON.y + 10));
        assert!(moved.repaint);
        assert_eq!(moved.cursor, IndicatorCursor::Pointer);

        assert!(model.started(t0 + Duration::from_secs(1)));
        assert!(!model.starting());
        assert_eq!(
            model.elapsed(t0 + Duration::from_secs(6)),
            Duration::from_secs(5)
        );

        assert!(model.set_paused(
            Some(&pause_reason_line(PauseReason::Sleep)),
            t0 + Duration::from_secs(6)
        ));
        assert_eq!(model.paused_line(), Some("The computer went to sleep"));
        assert_eq!(
            model.elapsed(t0 + Duration::from_secs(26)),
            Duration::from_secs(5)
        );
        assert_eq!(model.next_frame_change(t0 + Duration::from_secs(26)), None);

        assert!(model.set_paused(None, t0 + Duration::from_secs(26)));
        assert_eq!(
            model.elapsed(t0 + Duration::from_secs(30)),
            Duration::from_secs(9)
        );
        assert!(model
            .next_frame_change(t0 + Duration::from_secs(30))
            .is_some());

        let stop = model.left_pressed((BUTTON.x + 10, BUTTON.y + 10));
        assert!(stop.stop_requested);
        assert!(model.stop_requested);
    }
}
