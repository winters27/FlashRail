//! The countdown overlay model: seconds left before a delayed capture or a
//! recording's go, centred on the target monitor.

use crate::ui::capture::backdrop::look::{
    paint::{self as lp, BoxSpec, Rgba},
    spectral as sp, text,
};
use crate::ui::capture::pixels::{PixelWriter, Pixels};
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

const W: f32 = 232.0;
const H: f32 = 184.0;
pub const RADIUS: f32 = 16.0;
const UNDER_NUMBER: f32 = 16.0;
const BETWEEN_LINES: f32 = 3.0;
const SIDE: f32 = 20.0;
const DIGIT_HEIGHT: f32 = 0.71;

/// The words shown while a part that ended before go waits.
pub const WAITING: &str = "Waiting for the screen";
const CANCEL_HINT: &str = "Esc cancels";

fn number_style(scale: f32) -> Style {
    Style::new(96.0 * scale, Weight::Bold).tabular()
}

fn line_style(scale: f32) -> Style {
    Style::new(13.0 * scale, Weight::Medium)
}

fn hint_style(scale: f32) -> Style {
    Style::new(11.5 * scale, Weight::Regular)
}

/// What the overlay shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The seconds left, at least 1.
    pub number: u32,
    /// The sound the recording takes ("Mic and PC sound"), none for a
    /// delayed capture.
    pub line: Option<String>,
    /// A part ended before go and the next waits for the screen.
    pub waiting: bool,
}

/// The overlay's size in device pixels at `scale`.
pub fn size_at(scale: f32) -> (u32, u32) {
    ((W * scale).round() as u32, (H * scale).round() as u32)
}

/// The corners drawn: rounded where the window can be cut to them.
pub fn corners(scale: f32) -> i32 {
    if cfg!(windows) {
        (RADIUS * scale).round() as i32
    } else {
        0
    }
}

/// The overlay's pixels for `shown` at `scale`, filling `out`.
pub fn paint(out: &mut dyn PixelWriter, shown: &Shown, scale: f32) {
    let (w, h) = out.size();
    let tint = sp::snap::SECONDARY.tint;
    for y in 0..h {
        out.fill_run(0, w, y, tint);
    }
    let face = Rgba::hex(tint);
    let mut g = BoxSpec::new(w as f32, h as f32, corners(scale) as f32, face, face);
    g.border = Some((Rgba::hex(sp::BORDER), Rgba::hex(sp::EDGE_LIT)));
    lp::blit(out, &g.render(), 0, 0, 1.0);

    let (ns, ls, hs) = (number_style(scale), line_style(scale), hint_style(scale));
    let lines: Vec<(&str, u32)> = shown
        .line
        .as_deref()
        .map(|l| (l, sp::TEXT))
        .into_iter()
        .collect();
    let (digit_top, line_tops) = layout(h as f32, scale, lines.len());
    let digits = shown.number.to_string();
    let nx = ((w as f32 - ui::width(&digits, ns)) / 2.0).round();
    let lead = 1.005 * ns.px - DIGIT_HEIGHT * ns.px;
    ui::draw_top(
        out,
        nx,
        (digit_top - lead).round() as i32,
        &digits,
        ns,
        sp::TEXT,
        Curve::Light,
    );
    let room = w as f32 - 2.0 * SIDE * scale;
    let mut band_start = digit_top + DIGIT_HEIGHT * ns.px;
    for ((text_str, ink), top) in lines.into_iter().zip(&line_tops) {
        let fitted = ui::fit_end(text_str, ls, room);
        let x = ((w as f32 - ui::width(&fitted, ls)) / 2.0).round();
        ui::draw_top(out, x, top.round() as i32, &fitted, ls, ink, Curve::Light);
        band_start = top + ui::line_height(ls);
    }
    let (caption, caption_style, caption_ink) = if shown.waiting {
        (WAITING, ls, sp::TEXT_2)
    } else {
        (CANCEL_HINT, hs, text::CAPTION)
    };
    let fitted = ui::fit_end(caption, caption_style, room);
    let cx = ((w as f32 - ui::width(&fitted, caption_style)) / 2.0).round();
    let caption_h = ui::line_height(caption_style);
    let bottom_pad = 12.0 * scale;
    let cy = ((band_start + (h as f32 - bottom_pad - band_start - caption_h) / 2.0)
        .max(band_start + 4.0 * scale))
    .min(h as f32 - bottom_pad - caption_h);
    ui::draw_top(
        out,
        cx,
        cy.round() as i32,
        &fitted,
        caption_style,
        caption_ink,
        Curve::Light,
    );
}

/// Renders `shown` into a fresh `0x00RRGGBB` pixel buffer at `scale`.
pub fn render(shown: &Shown, scale: f32) -> (Vec<u32>, (u32, u32)) {
    let (w, h) = size_at(scale);
    let mut buf = vec![0u32; (w * h) as usize];
    paint(
        &mut Pixels::new(&mut buf, w as usize, h as usize),
        shown,
        scale,
    );
    (buf, (w, h))
}

fn layout(h: f32, scale: f32, n: usize) -> (f32, Vec<f32>) {
    let (ns, ls) = (number_style(scale), line_style(scale));
    let digit = DIGIT_HEIGHT * ns.px;
    let lh = ui::line_height(ls);
    let lines = if n == 0 {
        0.0
    } else {
        UNDER_NUMBER * scale + n as f32 * lh + (n - 1) as f32 * BETWEEN_LINES * scale
    };
    let top = (h - digit - lines) / 2.0;
    let first = top + digit + UNDER_NUMBER * scale;
    (
        top,
        (0..n)
            .map(|i| first + i as f32 * (lh + BETWEEN_LINES * scale))
            .collect(),
    )
}

/// The overlay's top left for one of `size` centred on `monitor`.
pub fn centred(monitor: ((i32, i32), (u32, u32)), size: (u32, u32)) -> (i32, i32) {
    let ((x, y), (mw, mh)) = monitor;
    let half = |m: u32, s: u32| (i64::from(m) - i64::from(s)) / 2;
    (x + half(mw, size.0) as i32, y + half(mh, size.1) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_is_centred_on_its_monitor_at_its_scale() {
        assert_eq!(size_at(1.0), (232, 184));
        assert_eq!(size_at(1.5), (348, 276));
        assert_eq!(centred(((0, 0), (1920, 1080)), (232, 184)), (844, 448));
        assert_eq!(
            centred(((-2560, -200), (2560, 1440)), size_at(1.5)),
            (-2560 + 1106, -200 + 582)
        );
    }

    #[test]
    fn the_number_and_both_lines_fit_inside_the_glass_at_every_scale() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let (w, h) = size_at(scale);
            let (ns, ls) = (number_style(scale), line_style(scale));
            let (top, tops) = layout(h as f32, scale, 2);
            let bottom = tops[1] + ui::line_height(ls);
            assert!(
                (top - (h as f32 - bottom)).abs() < 1.0,
                "{scale}: {top} over, {} under",
                h as f32 - bottom
            );
            assert!(top >= 16.0 * scale, "{scale}: {top}");
            assert!(ui::width("5", ns) < w as f32 / 2.0);
            assert!(
                ui::width("Mic (PC sound unavailable)", ls) <= w as f32 - 2.0 * SIDE * scale,
                "{scale}"
            );
            assert!(ui::width(WAITING, ls) <= w as f32 - 2.0 * SIDE * scale);
        }
    }

    #[test]
    fn the_overlay_paints_its_number_on_the_glass() {
        let (w, h) = size_at(1.0);
        let mut buf = vec![0u32; (w * h) as usize];
        let shown = Shown {
            number: 3,
            line: Some("Mic".into()),
            waiting: true,
        };
        paint(
            &mut Pixels::new(&mut buf, w as usize, h as usize),
            &shown,
            1.0,
        );
        let tint = sp::snap::SECONDARY.tint;
        let lit = |y0: u32, y1: u32| {
            (y0..y1)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|&(x, y)| buf[(y * w + x) as usize] & 0xFF_FFFF != tint)
                .count()
        };
        assert!(lit(20, 120) > 500, "the number is drawn");
        assert!(lit(120, h - 6) > 100, "the lines under it are drawn");
    }
}
