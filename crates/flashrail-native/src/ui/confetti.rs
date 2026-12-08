//! Native GPUI confetti overlay (`Window::Confetti`).
//!
//! Renders a borderless, transparent, click-through celebratory burst of vector
//! confetti ribbons over the launcher's screen at 60 fps using GPUI's vector
//! path renderer (`PathBuilder::fill` + `window.paint_path`), respecting
//! Windows' `reduce_motion` setting and closing itself cleanly once every piece
//! has fallen off screen or the hard 3.5-second safety cap expires.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{
    canvas, div, hsla, point, px, size, AnyWindowHandle, App, AppContext, Bounds, Context,
    DisplayId, Entity, Hsla, IntoElement, ParentElement, PathBuilder, Render, Styled,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::ui::guard::guard;

/// Window title for accessibility and diagnostics.
pub const CONFETTI_WINDOW_TITLE: &str = "FlashRail Confetti";

/// Total pieces launched per normal celebratory burst (half from each corner cannon).
pub const PARTICLE_COUNT: usize = 96;

/// Fewer pieces for the calm reduced-motion burst.
pub const REDUCED_PARTICLE_COUNT: usize = 36;

/// Hard upper bound (seconds) so the overlay can never linger on screen.
pub const MAX_DURATION_SECS: f32 = 3.5;

/// Shorter calm duration (seconds) when `reduce_motion` is enabled.
pub const REDUCED_DURATION_SECS: f32 = 1.2;

/// Soft fade-out window (seconds) before `max_duration` expires.
const FADE_OUT_SECS: f32 = 0.45;

/// Grace window (seconds) before off-bottom culling checks run, preventing
/// corner-launched particles from being culled before leaving the bottom edge.
const LAUNCH_GRACE_SECS: f32 = 0.25;

/// Festive confetti palette `(hue 0..1, saturation 0..1, base_lightness 0..1)`.
const PALETTE: &[(f32, f32, f32)] = &[
    (0.98, 0.88, 0.62), // coral red
    (0.09, 0.94, 0.60), // tangerine gold
    (0.14, 0.92, 0.62), // sunlit yellow
    (0.42, 0.78, 0.56), // emerald mint
    (0.54, 0.88, 0.60), // sky cyan
    (0.66, 0.84, 0.64), // cobalt blue
    (0.78, 0.82, 0.66), // electric violet
    (0.91, 0.86, 0.66), // rose pink
];

static NEXT_SEED: AtomicU64 = AtomicU64::new(0x51A5_C0FF_E771_2026);

/// Minimal deterministic SplitMix64 PRNG so confetti physics stay lightweight
/// and reproducible in unit tests without extra crate dependencies.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform float in `[0.0, 1.0)`.
    fn unit(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    /// Uniform float in `[lo, hi)`.
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + self.unit() * (hi - lo)
    }
}

/// One confetti ribbon or square in logical screen coordinates.
#[derive(Clone, Debug)]
pub struct Particle {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub width: f32,
    pub height: f32,
    pub angle: f32,
    pub spin: f32,
    pub tilt: f32,
    pub tilt_speed: f32,
    pub wobble: f32,
    pub wobble_speed: f32,
    pub color_idx: usize,
}

/// Pure physics & lifecycle state for one confetti burst.
#[derive(Clone, Debug)]
pub struct ConfettiBurst {
    pub width: f32,
    pub height: f32,
    pub reduce_motion: bool,
    pub elapsed: f32,
    pub particles: Vec<Particle>,
}

impl ConfettiBurst {
    /// Creates a new burst with a fresh non-repeating seed.
    pub fn new(width: f32, height: f32, reduce_motion: bool) -> Self {
        let seed = NEXT_SEED.fetch_add(0xD1B5_4A32_D192_ED03, Ordering::Relaxed);
        Self::with_seed(width, height, reduce_motion, seed)
    }

    /// Creates a deterministic burst from `seed` (used directly by unit tests).
    pub fn with_seed(width: f32, height: f32, reduce_motion: bool, seed: u64) -> Self {
        let width = width.max(320.0);
        let height = height.max(240.0);
        let mut rng = Rng::new(seed);
        let particles = if reduce_motion {
            Self::spawn_reduced(width, height, &mut rng)
        } else {
            Self::spawn_cannons(width, height, &mut rng)
        };
        Self {
            width,
            height,
            reduce_motion,
            elapsed: 0.0,
            particles,
        }
    }

    fn spawn_cannons(width: f32, height: f32, rng: &mut Rng) -> Vec<Particle> {
        let mut particles = Vec::with_capacity(PARTICLE_COUNT);
        let per_side = PARTICLE_COUNT / 2;
        // Scale launch velocity cleanly with viewport dimensions so 1080p, 1440p,
        // 4K, and portrait displays all get a balanced celebratory arc.
        let v_scale_y = (height / 1080.0).sqrt().clamp(0.75, 1.45);
        let v_scale_x = (width / 1920.0).sqrt().clamp(0.65, 1.45);

        for side in 0..2 {
            let from_left = side == 0;
            let origin_x = if from_left {
                width * 0.03
            } else {
                width * 0.97
            };
            let origin_y = height * 0.90;
            for i in 0..per_side {
                // Aim upward and inward in a broad 44-degree fan.
                let deg = if from_left {
                    rng.range(-74.0, -26.0)
                } else {
                    rng.range(-154.0, -106.0)
                };
                let rad = deg.to_radians();
                let speed = rng.range(920.0, 1720.0);
                let vx = rad.cos() * speed * v_scale_x;
                let vy = rad.sin() * speed * v_scale_y;
                let ribbon = i % 3 != 0;
                let piece_w = if ribbon {
                    rng.range(10.0, 16.0)
                } else {
                    rng.range(7.0, 11.0)
                };
                let piece_h = if ribbon {
                    rng.range(4.5, 7.5)
                } else {
                    piece_w * rng.range(0.85, 1.15)
                };
                particles.push(Particle {
                    x: origin_x + rng.range(-18.0, 18.0),
                    y: origin_y + rng.range(-24.0, 12.0),
                    vx,
                    vy,
                    width: piece_w,
                    height: piece_h,
                    angle: rng.range(0.0, std::f32::consts::TAU),
                    spin: rng.range(-9.0, 9.0),
                    tilt: rng.range(0.0, std::f32::consts::TAU),
                    tilt_speed: rng.range(5.0, 12.0),
                    wobble: rng.range(0.0, std::f32::consts::TAU),
                    wobble_speed: rng.range(3.5, 7.5),
                    color_idx: (rng.next_u64() as usize) % PALETTE.len(),
                });
            }
        }
        particles
    }

    fn spawn_reduced(width: f32, height: f32, rng: &mut Rng) -> Vec<Particle> {
        let mut particles = Vec::with_capacity(REDUCED_PARTICLE_COUNT);
        for _ in 0..REDUCED_PARTICLE_COUNT {
            particles.push(Particle {
                x: rng.range(width * 0.14, width * 0.86),
                y: rng.range(height * 0.18, height * 0.58),
                vx: rng.range(-14.0, 14.0),
                vy: rng.range(18.0, 44.0),
                width: rng.range(8.0, 13.0),
                height: rng.range(5.0, 8.0),
                angle: rng.range(-0.4, 0.4),
                spin: 0.0,
                tilt: 0.0,
                tilt_speed: 0.0,
                wobble: 0.0,
                wobble_speed: 0.0,
                color_idx: (rng.next_u64() as usize) % PALETTE.len(),
            });
        }
        particles
    }

    /// Maximum lifetime for this burst in seconds.
    pub fn max_duration(&self) -> f32 {
        if self.reduce_motion {
            REDUCED_DURATION_SECS
        } else {
            MAX_DURATION_SECS
        }
    }

    /// Advances physics by `dt` seconds (clamped to avoid huge frame jumps).
    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.05);
        if dt <= 0.0 {
            return;
        }
        self.elapsed += dt;

        if self.reduce_motion {
            for p in &mut self.particles {
                p.x += p.vx * dt;
                p.y += p.vy * dt;
            }
            return;
        }

        let gravity = 1120.0 * (self.height / 1080.0).clamp(0.75, 1.45);
        let drag_x = (-1.45 * dt).exp();
        let drag_y = (-0.55 * dt).exp();
        for p in &mut self.particles {
            p.vx *= drag_x;
            p.vy = p.vy * drag_y + gravity * dt;
            p.wobble += p.wobble_speed * dt;
            p.x += p.vx * dt + p.wobble.sin() * 52.0 * dt;
            p.y += p.vy * dt;
            p.angle += p.spin * dt;
            p.tilt += p.tilt_speed * dt;
        }
    }

    /// Overall opacity envelope `[0.0, 1.0]` for smooth fade-in (reduced motion)
    /// and soft fade-out before the burst finishes.
    pub fn opacity(&self) -> f32 {
        let max_dur = self.max_duration();
        if self.elapsed >= max_dur {
            return 0.0;
        }
        if self.reduce_motion {
            let fade_in = (self.elapsed / 0.20).clamp(0.0, 1.0);
            let remaining = (max_dur - self.elapsed).max(0.0);
            let fade_out = (remaining / 0.55).clamp(0.0, 1.0);
            fade_in * fade_out
        } else {
            let remaining = (max_dur - self.elapsed).max(0.0);
            (remaining / FADE_OUT_SECS).clamp(0.0, 1.0)
        }
    }

    /// Returns `true` once the hard duration cap has elapsed or every piece has
    /// fallen cleanly below the bottom edge.
    pub fn is_done(&self) -> bool {
        if self.elapsed >= self.max_duration() {
            return true;
        }
        if self.reduce_motion || self.elapsed < LAUNCH_GRACE_SECS {
            return false;
        }
        let cull_y = self.height + 40.0;
        self.particles.iter().all(|p| p.y > cull_y)
    }

    /// Color for particle `p` including subtle 3D flip shimmer and burst fade.
    fn color_for(&self, p: &Particle, burst_alpha: f32) -> Hsla {
        let (h, s, base_l) = PALETTE[p.color_idx % PALETTE.len()];
        let flip = if self.reduce_motion {
            1.0
        } else {
            p.tilt.cos().abs()
        };
        let l = (base_l + (flip - 0.5) * 0.14).clamp(0.32, 0.88);
        hsla(h, s, l, (0.94 * burst_alpha).clamp(0.0, 1.0))
    }
}

/// Live handle to an open native GPUI confetti overlay window.
pub struct OpenedConfetti {
    pub window: AnyWindowHandle,
    pub view: Entity<ConfettiView>,
    pub hwnd: isize,
}

/// Transparent fullscreen GPUI view animating a [`ConfettiBurst`].
pub struct ConfettiView {
    burst: ConfettiBurst,
    last_tick: Instant,
    finished: bool,
    on_finished: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ConfettiView {
    pub fn new(
        width: f32,
        height: f32,
        reduce_motion: bool,
        on_finished: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            burst: ConfettiBurst::new(width, height, reduce_motion),
            last_tick: Instant::now(),
            finished: false,
            on_finished,
        }
    }

    /// Starts a fresh celebratory burst in the existing overlay window without
    /// allocating a second Win32 window.
    pub fn restart(
        &mut self,
        width: f32,
        height: f32,
        reduce_motion: bool,
        cx: &mut Context<Self>,
    ) {
        self.burst = ConfettiBurst::new(width, height, reduce_motion);
        self.last_tick = Instant::now();
        self.finished = false;
        cx.notify();
    }

    /// Installs the completion callback fired once when the burst finishes.
    pub fn set_on_finished(&mut self, cb: Arc<dyn Fn() + Send + Sync>) {
        self.on_finished = Some(cb);
    }
}

impl Render for ConfettiView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        guard("confetti render", || {
            let now = Instant::now();
            let dt = now.saturating_duration_since(self.last_tick).as_secs_f32();
            self.last_tick = now;

            if !self.finished {
                let vp = window.viewport_size();
                let vp_w = f32::from(vp.width);
                let vp_h = f32::from(vp.height);
                if vp_w > 64.0 && vp_h > 64.0 {
                    self.burst.width = vp_w;
                    self.burst.height = vp_h;
                }
                self.burst.step(dt);
                if self.burst.is_done() {
                    self.finished = true;
                    if let Some(cb) = self.on_finished.as_ref() {
                        cb();
                    }
                } else {
                    window.request_animation_frame();
                }
            }

            let burst_alpha = self.burst.opacity();
            let snapshot: Vec<(f32, f32, f32, f32, f32, Hsla)> = if burst_alpha > 0.005 {
                let max_y = self.burst.height + 32.0;
                let max_x = self.burst.width + 32.0;
                self.burst
                    .particles
                    .iter()
                    .filter(|p| p.y >= -32.0 && p.y <= max_y && p.x >= -32.0 && p.x <= max_x)
                    .map(|p| {
                        let half_w = p.width * 0.5;
                        let tilt_scale = if self.burst.reduce_motion {
                            1.0
                        } else {
                            0.26 + 0.74 * p.tilt.cos().abs()
                        };
                        let half_h = (p.height * 0.5) * tilt_scale;
                        let colour = self.burst.color_for(p, burst_alpha);
                        (p.x, p.y, half_w, half_h, p.angle, colour)
                    })
                    .collect()
            } else {
                Vec::new()
            };

            div().size_full().child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        for &(x, y, hw, hh, angle, colour) in &snapshot {
                            let (s, c) = angle.sin_cos();
                            let cx = ox + x;
                            let cy = oy + y;
                            let corner = |dx: f32, dy: f32| {
                                point(px(cx + dx * c - dy * s), px(cy + dx * s + dy * c))
                            };
                            let mut path = PathBuilder::fill();
                            path.move_to(corner(-hw, -hh));
                            path.line_to(corner(hw, -hh));
                            path.line_to(corner(hw, hh));
                            path.line_to(corner(-hw, hh));
                            path.close();
                            if let Ok(built) = path.build() {
                                window.paint_path(built, colour);
                            }
                        }
                    },
                )
                .size_full(),
            )
        })
    }
}

/// [`WindowOptions`] for the borderless, transparent, non-activating confetti overlay.
pub fn confetti_options(
    width_logical: f32,
    height_logical: f32,
    display_id: Option<DisplayId>,
    cx: &App,
) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display_id,
            size(px(width_logical.max(320.0)), px(height_logical.max(240.0))),
            cx,
        ))),
        display_id,
        titlebar: Some(TitlebarOptions {
            title: Some(CONFETTI_WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::PopUp,
        focus: false,
        show: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// Opens the transparent GPUI confetti overlay window on the UI thread (still hidden;
/// `drain.rs` applies click-through Win32 styles, exact physical screen bounds, and
/// `SW_SHOWNOACTIVATE` outside any GPUI update).
pub fn open_confetti_window(
    width_logical: f32,
    height_logical: f32,
    display_id: Option<DisplayId>,
    reduce_motion: bool,
    on_finished: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    cx: &mut App,
) -> Result<OpenedConfetti, String> {
    let mut hwnd = 0isize;
    let (window, view) = gpui_kit::open_window(
        confetti_options(width_logical, height_logical, display_id, cx),
        cx,
        |window, cx| {
            hwnd = crate::ui::hwnd_of(window).unwrap_or(0);
            cx.new(|_| ConfettiView::new(width_logical, height_logical, reduce_motion, None))
        },
    )
    .map_err(|e| e.to_string())?;

    if hwnd == 0 {
        return Err("GPUI's Confetti window has no Win32 handle".to_string());
    }

    let mine = hwnd;
    if let Some(cb) = on_finished {
        let cb_finish = cb.clone();
        view.update(cx, |view, _| {
            view.set_on_finished(Arc::new(move || cb_finish(mine)));
        });
        let cb_close = cb;
        let _ = window.update(cx, |_, window, cx| {
            window.on_window_should_close(cx, move |_, _| {
                guard("confetti close", || {
                    cb_close(mine);
                    true
                })
            })
        });
    }

    Ok(OpenedConfetti { window, view, hwnd })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confetti_particles_launch_on_screen_fall_with_gravity_and_finish_within_cap() {
        let mut burst = ConfettiBurst::with_seed(1920.0, 1080.0, false, 42);
        assert_eq!(burst.particles.len(), PARTICLE_COUNT);
        assert!(!burst.is_done());

        // Every piece begins near the lower corners within or right at screen bounds,
        // launched upward (`vy < 0`).
        for p in &burst.particles {
            assert!(p.x >= -30.0 && p.x <= 1950.0, "x out of range: {}", p.x);
            assert!(p.y >= 0.0 && p.y <= 1080.0, "y out of range: {}", p.y);
            assert!(p.vy < 0.0, "expected upward launch velocity, got {}", p.vy);
        }

        // After 0.15s, pieces have risen cleanly into the viewport.
        for _ in 0..9 {
            burst.step(1.0 / 60.0);
        }
        let risen = burst.particles.iter().filter(|p| p.y < 850.0).count();
        assert!(
            risen > PARTICLE_COUNT / 2,
            "expected particles to rise into view, only {risen} rose"
        );
        assert!(!burst.is_done());

        // Stepping at 60 fps must always terminate cleanly within the 3.5s hard cap.
        let mut frames = 0usize;
        while !burst.is_done() && frames < 400 {
            burst.step(1.0 / 60.0);
            frames += 1;
        }
        assert!(burst.is_done(), "burst did not finish within safety cap");
        assert!(
            burst.elapsed <= MAX_DURATION_SECS + 0.05,
            "elapsed exceeded hard cap: {}",
            burst.elapsed
        );
    }

    #[test]
    fn reduced_motion_confetti_is_calm_and_finishes_within_short_cap() {
        let mut burst = ConfettiBurst::with_seed(1280.0, 720.0, true, 7);
        assert_eq!(burst.particles.len(), REDUCED_PARTICLE_COUNT);
        assert!(burst.particles.iter().all(|p| p.spin == 0.0));
        assert!(!burst.is_done());

        for _ in 0..80 {
            burst.step(1.0 / 60.0);
        }
        assert!(
            burst.is_done(),
            "reduced-motion burst should finish within {REDUCED_DURATION_SECS}s"
        );
        assert_eq!(burst.opacity(), 0.0);
    }
}
