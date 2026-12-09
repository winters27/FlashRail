//! The flash that shows where the tools are (Brandon 2026-11-29: "we need
//! something to draw our eyes to the tool panels. maybe a flash of the white
//! grain through the tools really quickly?"): as the panels come up, a band
//! of white grain runs once down the column and along the row to where the
//! two stand together, lighting their edges as it passes; the capture type
//! bar has the same as a capture opens. Once, under three quarters of a
//! second, and not at all with Windows' animations off.

use std::time::Duration;

use crate::ui::capture::pixels::{mix, PixelWriter};

use super::geometry::Rect4;
use super::panels::PANEL_RADIUS;
use crate::ui::capture::backdrop::look::grain;
use crate::ui::capture::backdrop::look::paint::Mask;
use crate::ui::capture::backdrop::look::spectral::{Material, MATERIAL};

/// The whole flash.
pub(super) const FLASH: Duration = Duration::from_millis(700);
/// Half the band's length, as a share of the panel's.
const REACH: f32 = 0.34;
/// The grain at the band's middle: how strong a speck is, and how many of
/// the pixels carry one.
const GRAIN: (f32, f32) = (0.95, 0.62);
/// The smooth light under the grain, and on the panel's edge, at the
/// band's middle.
const LIGHT: f32 = 0.16;
const EDGE: f32 = 0.75;

/// How far through a flash begun at `since` is, 0 to 1, while it runs.
pub(super) fn running(since: Option<std::time::Instant>) -> Option<f32> {
    let t = since?.elapsed().as_secs_f32() / FLASH.as_secs_f32();
    (t < 1.0 && crate::ui::capture::backdrop::look::busy::animations_on()).then_some(t)
}

/// Which way the band runs through a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    Down,
    Right,
    Left,
}

/// How bright the band is `along` a panel (0 at its start, 1 at its end) at
/// `t` of the flash: it comes in from before the start and leaves past the
/// end, so the first and last frames show nothing.
pub(super) fn band(along: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let eased = t * t * (3.0 - 2.0 * t);
    let head = -REACH + (1.0 + 2.0 * REACH) * eased;
    let off = ((along - head) / REACH).abs();
    if off >= 1.0 {
        0.0
    } else {
        (1.0 - off * off).powi(2)
    }
}

/// Which way the band runs through the row: toward the column.
#[cfg(test)]
pub(super) fn row_way(row: Rect4, column: Option<Rect4>) -> Way {
    match column {
        Some(c) if c.0 + c.2 / 2 < row.0 + row.2 / 2 => Way::Left,
        _ => Way::Right,
    }
}

/// The band at `t` over the panel `r` (chrome space), inside its rounded
/// corners, drawn per device pixel.
pub(super) fn draw(out: &mut dyn PixelWriter, r: Rect4, way: Way, t: f32) {
    let lay = |dev: &mut dyn PixelWriter, s: f32, o: (i32, i32)| {
        let b = flashrail_core::display_map::to_device_box(r, s);
        let (x0, y0, w, h) = (b.0 + o.0, b.1 + o.1, b.2, b.3);
        if w <= 0 || h <= 0 {
            return;
        }
        let line = crate::ui::capture::backdrop::look::paint::hair(s);
        let (fw, fh) = dev.size();
        let body = Mask::rrect(
            w as usize,
            h as usize,
            (0.0, 0.0, w as f32, h as f32),
            PANEL_RADIUS as f32 * s,
        );
        let inner = Mask::rrect(
            w as usize,
            h as usize,
            (line, line, w as f32 - 2.0 * line, h as f32 - 2.0 * line),
            PANEL_RADIUS as f32 * s - line,
        );
        let m = Material {
            grain_intensity: GRAIN.0,
            grain_density: GRAIN.1,
            ..MATERIAL
        };
        for y in 0..h {
            // The band's light is one value along a row of the column.
            let down = if way == Way::Down {
                band((y as f32 + 0.5) / h as f32, t)
            } else {
                0.0
            };
            if way == Way::Down && down <= 0.0 {
                continue;
            }
            for x in 0..w {
                let (px, py) = (x0 + x, y0 + y);
                if px < 0 || py < 0 || px >= fw || py >= fh {
                    continue;
                }
                let share = match way {
                    Way::Down => down,
                    Way::Right => band((x as f32 + 0.5) / w as f32, t),
                    Way::Left => band(1.0 - (x as f32 + 0.5) / w as f32, t),
                };
                let cover = body.at(x, y);
                if share <= 0.0 || cover <= 0.0 {
                    continue;
                }
                let edge = (cover - inner.at(x, y)).max(0.0);
                let mut a = LIGHT * share + EDGE * edge * share;
                if let Some(speck) = grain::speck_at(px as u32, py as u32, share, &m) {
                    a = a.max(speck.alpha);
                }
                let under = dev.read(px, py);
                dev.put(
                    px,
                    py,
                    mix(
                        under,
                        0xFF_FFFF,
                        ((a * cover).min(1.0) * 255.0).round() as u32,
                    ),
                );
            }
        }
    };
    if crate::ui::capture::pixels::on_device(out, lay).is_none() {
        lay(out, 1.0, (0, 0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::capture::pixels::Pixels;

    #[test]
    fn the_band_passes_once_and_is_gone_at_both_ends() {
        for along in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert_eq!(band(along, 0.0), 0.0, "{along}");
            assert_eq!(band(along, 1.0), 0.0, "{along}");
            let lit: Vec<f32> = (0..=100).map(|i| band(along, i as f32 / 100.0)).collect();
            assert!(
                lit.iter().copied().fold(0.0, f32::max) > 0.95,
                "{along} is lit at its turn"
            );
            // Up, then down, once.
            let top = lit
                .iter()
                .position(|v| *v == lit.iter().copied().fold(0.0, f32::max))
                .unwrap();
            assert!(
                lit[..=top].windows(2).all(|w| w[0] <= w[1])
                    && lit[top..].windows(2).all(|w| w[0] >= w[1]),
                "{along}"
            );
        }
    }

    #[test]
    fn it_runs_toward_the_column_and_stays_inside_the_panel() {
        let (row, column) = ((100, 300, 200, 40), (310, 20, 50, 320));
        assert_eq!(row_way(row, Some(column)), Way::Right);
        assert_eq!(row_way(row, Some((20, 20, 50, 320))), Way::Left);
        assert_eq!(row_way(row, None), Way::Right);
        let (w, h) = (400usize, 360usize);
        for (r, way) in [(column, Way::Down), (row, Way::Right), (row, Way::Left)] {
            let mut px = vec![0x18181Au32; w * h];
            draw(&mut Pixels::new(&mut px, w, h), r, way, 0.5);
            let mut changed = 0;
            for (i, c) in px.iter().enumerate() {
                if *c == 0x18181A {
                    continue;
                }
                changed += 1;
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                assert!(
                    x >= r.0 && y >= r.1 && x < r.0 + r.2 && y < r.1 + r.3,
                    "({x}, {y}) is off the panel"
                );
            }
            assert!(
                changed * 4 > (r.2 * r.3) as usize,
                "{way:?} barely shows: {changed}"
            );
            // Its corners stay round.
            assert_eq!(px[r.1 as usize * w + r.0 as usize], 0x18181A);
        }
    }
}
