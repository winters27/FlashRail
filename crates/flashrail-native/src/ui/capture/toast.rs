//! The toast model: layout, placement, fade schedule, and pixel painting for
//! passive copy, read, and notice pills.

use std::time::{Duration, Instant};

use flashrail_core::display_map::{sanitize_scale, to_device};

use crate::ui::capture::backdrop::look::{
    self,
    paint::{self as lp, BoxSpec, Mask, Rgba},
    spectral as sp,
};
use crate::ui::capture::pixels::{PixelWriter, Pixels, Scaled};
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

pub const FADE_IN: Duration = Duration::from_millis(120);
pub const HOLD: Duration = Duration::from_millis(1400);
pub const WARN_HOLD: Duration = Duration::from_millis(4000);
pub const FADE_OUT: Duration = Duration::from_millis(300);

/// The toast's geometry: 14 px top and bottom, 16 px at the sides, a 34 px
/// tile, 12 px to the words.
const PAD_X: i32 = 16;
const TILE: i32 = 34;
const TEXT_X: i32 = PAD_X + TILE + 12;
const HEIGHT: i32 = 14 + TILE + 14;
const MIN_W: i32 = 240;
const MAX_W: i32 = 380;
const MAX_W_WARN: i32 = 460;
pub const RADIUS: i32 = 10;

/// Distance from the bottom-right corner of the work area for fallback notices.
pub const CORNER_INSET: i32 = 12;

fn corners() -> i32 {
    corners_for(cfg!(windows))
}

pub fn corners_for(shapes: bool) -> i32 {
    if shapes {
        RADIUS
    } else {
        0
    }
}

fn title_style() -> Style {
    Style::new(13.5, Weight::SemiBold)
}

fn detail_style() -> Style {
    Style::new(12.0, Weight::Regular)
}

/// What a toast says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub detail: Option<String>,
    /// Nothing was done (no text found, the read failed): a warning tile.
    pub warn: bool,
}

impl Notice {
    /// A picture on the clipboard, `size` as it was copied (frame included).
    pub fn copied(size: (u32, u32)) -> Notice {
        Notice {
            title: "Copied to clipboard".to_owned(),
            detail: Some(format!("{} \u{00D7} {} PNG", size.0, size.1)),
            warn: false,
        }
    }

    /// A sentence alone: done, or `warn` when there was nothing to do.
    pub fn said(title: &str, warn: bool) -> Notice {
        Notice {
            title: title.to_owned(),
            detail: None,
            warn,
        }
    }

    /// A notice carrying a title and body, substituting "FlashRail" for "Snapflare".
    pub fn notify(title: &str, body: &str, warn: bool) -> Notice {
        Notice {
            title: title.replace("Snapflare", "FlashRail"),
            detail: Some(body.to_owned()),
            warn,
        }
    }
}

/// A toast's size in logical pixels.
pub fn logical_size(n: &Notice) -> (u32, u32) {
    let words = ui::width(&n.title, title_style()).max(
        n.detail
            .as_deref()
            .map_or(0.0, |d| ui::width(d, detail_style())),
    );
    let max_w = if n.warn { MAX_W_WARN } else { MAX_W };
    let w = (TEXT_X + words.ceil() as i32 + 18).clamp(MIN_W, max_w);
    (w as u32, HEIGHT as u32)
}

/// A toast's size in device pixels on a screen of `scale`.
pub fn size_for(n: &Notice, scale: f32) -> (u32, u32) {
    let (w, h) = logical_size(n);
    let d = |v: u32| to_device(v as f32, scale) as u32;
    (d(w), d(h))
}

/// The scale a toast takes on the screen under `anchor` (a device point).
pub fn scale_for(anchor: (i32, i32)) -> f32 {
    sanitize_scale(super::chrome::scale_at(anchor) as f32)
}

/// Where `n` goes, by `spot_for` (a spot for a device size): worked out once
/// at 100 % to find its screen, then at that screen's scale.
pub fn placed(
    n: &Notice,
    spot_for: impl Fn((u32, u32)) -> Option<(i32, i32)>,
) -> Option<(i32, i32)> {
    let first = spot_for(size_for(n, 1.0))?;
    let s = scale_for(first);
    if s == 1.0 {
        return Some(first);
    }
    spot_for(size_for(n, s))
}

/// Bottom-right corner of the work area of the monitor holding `anchor`, inset by [`CORNER_INSET`].
pub fn bottom_right_spot(anchor: (i32, i32), size: (u32, u32)) -> Option<(i32, i32)> {
    let (l, t, r, b) = super::chrome::work_area_at(anchor)?;
    let x = (r - CORNER_INSET - size.0 as i32).max(l);
    let y = (b - CORNER_INSET - size.1 as i32).max(t);
    Some((x, y))
}

pub fn hold_for(warn: bool) -> Duration {
    if warn {
        WARN_HOLD
    } else {
        HOLD
    }
}

/// How opaque the toast is `t` after it opened, 0 to 1: up quickly, held,
/// then down slowly. `None` once it is over.
pub fn opacity(t: Duration) -> Option<f32> {
    opacity_for(t, false)
}

pub fn opacity_for(t: Duration, warn: bool) -> Option<f32> {
    let hold = hold_for(warn);
    if t < FADE_IN {
        return Some(t.as_secs_f32() / FADE_IN.as_secs_f32());
    }
    if t < FADE_IN + hold {
        return Some(1.0);
    }
    let out = t.checked_sub(FADE_IN + hold).filter(|o| *o < FADE_OUT)?;
    Some(1.0 - out.as_secs_f32() / FADE_OUT.as_secs_f32())
}

/// The fade's next step after `now` for a toast opened at `opened`.
pub fn next_fade_step(opened: Instant, now: Instant) -> Option<Instant> {
    next_fade_step_for(opened, now, false)
}

pub fn next_fade_step_for(opened: Instant, now: Instant, warn: bool) -> Option<Instant> {
    let hold = hold_for(warn);
    let (shown, fading_out, end) = (
        opened + FADE_IN,
        opened + FADE_IN + hold,
        opened + FADE_IN + hold + FADE_OUT,
    );
    if now >= end {
        return None;
    }
    let step = (now + super::schedule::FRAME_STEP).min(end);
    Some(if now < shown {
        step.min(shown)
    } else if now < fading_out {
        fading_out
    } else {
        step
    })
}

/// The toast's pixels for `n`, filling `out`.
pub fn paint(out: &mut dyn PixelWriter, n: &Notice) {
    let (w, h) = out.size();
    let k = out.scale();
    let tint = sp::snap::SECONDARY.tint;
    for y in 0..h {
        out.fill_run(0, w, y, tint);
    }
    let face = Rgba::hex(tint);
    let mut g = BoxSpec::new(w as f32, h as f32, corners() as f32, face, face).at(k);
    g.border = Some((Rgba::hex(sp::BORDER), Rgba::hex(sp::EDGE_LIT)));
    lp::blit(out, &g.render(), 0, 0, 1.0);

    let (tx, ty) = (PAD_X, (h - TILE) / 2);
    let mut t = BoxSpec::new(
        TILE as f32,
        TILE as f32,
        6.0,
        Rgba::hex(sp::SELECTED),
        Rgba::hex(sp::SELECTED),
    )
    .at(k);
    t.border = Some((Rgba::hex(sp::BORDER), Rgba::hex(sp::EDGE_LIT)));
    lp::blit(out, &t.render(), tx, ty, 1.0);
    if n.warn {
        super::mark::mark(out, tx + 10, ty + 10, 14, true, look::Scheme::Mono.warn());
    } else {
        let mut m = Mask::new_at(16, 16, k);
        look::strip::stroke(&mut m, (3.5, 8.5), (6.5, 11.5), 1.6);
        look::strip::stroke(&mut m, (6.5, 11.5), (12.5, 4.5), 1.6);
        look::icon::blit_mask(out, &m, tx + 9, ty + 9, sp::TEXT);
    }

    let room = (w - TEXT_X - 18) as f32;
    let (ts, ds) = (title_style(), detail_style());
    let block = ui::line_height(ts) + n.detail.as_ref().map_or(0.0, |_| 2.0 + ui::line_height(ds));
    let top = ((h as f32 - block) / 2.0).round() as i32;
    ui::draw_top(
        out,
        TEXT_X as f32,
        top,
        &ui::fit_end(&n.title, ts, room),
        ts,
        look::text::PRIMARY,
        Curve::Light,
    );
    if let Some(d) = &n.detail {
        let dy = top + (ui::line_height(ts) + 2.0).round() as i32;
        ui::draw_top(
            out,
            TEXT_X as f32,
            dy,
            &ui::fit_end(d, ds, room),
            ds,
            look::text::SUBLINE,
            Curve::Light,
        );
    }
}

/// Renders `notice` into a fresh `0x00RRGGBB` pixel buffer at `scale`.
pub fn render(notice: &Notice, scale: f32) -> (Vec<u32>, (u32, u32)) {
    let (w, h) = size_for(notice, scale);
    let (lw, lh) = logical_size(notice);
    let mut buf = vec![0u32; (w * h) as usize];
    let mut dev = Pixels::new(&mut buf, w as usize, h as usize);
    paint(
        &mut Scaled::at(&mut dev, scale, (0, 0), (lw as i32, lh as i32)),
        notice,
    );
    (buf, (w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toast_fades_in_quickly_holds_and_fades_out() {
        assert_eq!(opacity(Duration::ZERO), Some(0.0));
        assert_eq!(opacity(FADE_IN), Some(1.0));
        assert_eq!(opacity(FADE_IN + HOLD / 2), Some(1.0));
        let half_out = opacity(FADE_IN + HOLD + FADE_OUT / 2).unwrap();
        assert!((half_out - 0.5).abs() < 0.01);
        assert_eq!(opacity(FADE_IN + HOLD + FADE_OUT), None);
    }

    #[test]
    fn the_fade_wakes_the_loop_only_while_it_moves() {
        let t0 = Instant::now();
        let mut wakes = Vec::new();
        let mut now = t0;
        while let Some(next) = next_fade_step(t0, now) {
            assert!(next > now);
            wakes.push(next - t0);
            now = next;
        }
        let total = FADE_IN + HOLD + FADE_OUT;
        assert_eq!(*wakes.last().unwrap(), total);
        assert!(wakes.contains(&FADE_IN) && wakes.contains(&(FADE_IN + HOLD)));
        let holding = wakes
            .iter()
            .filter(|w| **w > FADE_IN && **w < FADE_IN + HOLD)
            .count();
        assert_eq!(holding, 0, "no wake while it holds");
        assert!(wakes.len() < 20, "{wakes:?}");
    }

    #[test]
    fn the_toast_is_square_where_windows_cannot_be_shaped() {
        assert_eq!(corners_for(true), 10);
        assert_eq!(corners_for(false), 0);
    }

    #[test]
    fn a_copy_says_its_framed_size() {
        let n = Notice::copied((1280, 840));
        assert_eq!(n.title, "Copied to clipboard");
        assert_eq!(n.detail.as_deref(), Some("1280 \u{00D7} 840 PNG"));
        assert!(!n.warn);
        let (w, h) = size_for(&n, 1.0);
        assert_eq!(h, 62);
        assert!((240..=380).contains(&w), "{w}");
        let long = Notice::said(
            &"Copied a very long link to somewhere.example ".repeat(4),
            false,
        );
        assert_eq!(
            size_for(&long, 1.0).0,
            380,
            "capped, the words cut with an ellipsis"
        );
        assert_eq!(size_for(&long, 1.5), (570, 93));
    }

    #[test]
    fn each_toast_keeps_its_pixels_and_draws_at_every_scale() {
        let kinds = [
            Notice::copied((1280, 840)),
            Notice::said("Copied 3 lines of text", false),
            Notice::said("No text found there", true),
        ];
        let at = |n: &Notice, s: f32| {
            let (w, h) = size_for(n, s);
            let (lw, lh) = logical_size(n);
            let mut buf = vec![0u32; (w * h) as usize];
            let mut dev = Pixels::new(&mut buf, w as usize, h as usize);
            let mut out = Scaled::at(&mut dev, s, (0, 0), (lw as i32, lh as i32));
            paint(&mut out, n);
            let counts = out.counts();
            (look::fingerprint(&buf), counts)
        };
        let golden: Vec<u64> = kinds
            .iter()
            .map(|n| {
                let (w, h) = size_for(n, 1.0);
                let mut buf = vec![0u32; (w * h) as usize];
                paint(&mut Pixels::new(&mut buf, w as usize, h as usize), n);
                look::fingerprint(&buf)
            })
            .collect();
        for (n, g) in kinds.iter().zip(&golden) {
            assert_eq!(
                at(n, 1.0).0,
                *g,
                "a 1x frame through the scaled writer is the frame itself"
            );
        }
        assert_eq!(
            golden,
            [TOAST_GOLDEN[0], TOAST_GOLDEN[1], TOAST_GOLDEN[2]],
            "the toasts' pixels changed"
        );
        for n in &kinds {
            for s in [1.25f32, 1.5, 1.75, 2.0] {
                assert_eq!(at(n, s).1, (0, 0), "{n:?} at {s}");
            }
        }
    }

    const TOAST_GOLDEN: [u64; 3] = [
        11368366884890196162,
        6608855140837624715,
        7672278858436503122,
    ];

    #[test]
    fn a_warning_has_its_mark_and_a_copy_its_check() {
        let draw = |n: &Notice| {
            let (w, h) = size_for(n, 1.0);
            let mut buf = vec![0u32; (w * h) as usize];
            paint(&mut Pixels::new(&mut buf, w as usize, h as usize), n);
            let (cx, cy) = (PAD_X + TILE / 2, h as i32 / 2);
            (cx - 6..cx + 6)
                .flat_map(|x| (cy - 6..cy + 6).map(move |y| (x, y)))
                .map(|(x, y)| buf[(y * w as i32 + x) as usize])
                .collect::<Vec<_>>()
        };
        let check = draw(&Notice::copied((10, 10)));
        assert!(
            check
                .iter()
                .any(|&p| p >> 16 & 0xFF > 0xC0 && p & 0xFF > 0xC0),
            "a light check"
        );
        let warn = draw(&Notice::said("No text found there", true));
        assert!(
            warn.iter()
                .any(|&p| p >> 16 & 0xFF > 0xC0 && p & 0xFF < 0x60),
            "an amber mark"
        );
    }

    #[test]
    fn notify_replaces_snapflare_with_flashrail() {
        let n = Notice::notify("Snapflare: couldn't read it", "No text", true);
        assert_eq!(n.title, "FlashRail: couldn't read it");
        assert_eq!(n.detail.as_deref(), Some("No text"));
        assert!(n.warn);
    }

    #[test]
    fn warning_toasts_hold_longer_and_allow_wider_copy() {
        assert_eq!(hold_for(false), HOLD);
        assert_eq!(hold_for(true), WARN_HOLD);
        assert_eq!(opacity_for(FADE_IN + HOLD + FADE_OUT, true), Some(1.0));
        assert_eq!(opacity_for(FADE_IN + WARN_HOLD + FADE_OUT, true), None);
        let long_warn = Notice::notify(
            "FlashRail: capture failed",
            "Could not write screenshot to the chosen directory because permission was denied",
            true,
        );
        assert_eq!(logical_size(&long_warn).0, MAX_W_WARN as u32);
    }
}
