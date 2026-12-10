//! Standalone native GPUI floating Dictation pill (`Window::Dictation`).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_core::bus::{Bus, Subscription};
use flashrail_core::dictation::panel::{DictationBands, DictationHidden, DictationStatus, PanelStatus};
use flashrail_core::presenter::Look;
use gpui_kit::{
    canvas, div, hsla, point, prelude::*, px, size, App, Bounds, BoxShadow, Context, DisplayId,
    FontWeight, Hsla, Point, Render, Size, TitlebarOptions, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions,
};

use crate::ui::guard::{guard, polled};
use crate::ui::settings::tokens::SettingsTokens;
use crate::ui::theme::Typeface;

pub const DICTATION_WINDOW_TITLE: &str = "FlashRail Dictation";
pub const COUNT: usize = 29;
pub const RISE: f32 = 0.55;
pub const FALL: f32 = 0.14;
pub const EDGE_FADE: f32 = 0.22;
pub const DOT_HEIGHT_RATIO: f32 = 0.92;
pub const REVEAL_LEAD: f32 = 0.55;
pub const INTRO_MS: f32 = 420.0;
pub const DOT_WIDTH: f32 = 1.5;
pub const DOT_GAP: f32 = 3.5;
pub const PILL_WIDTH: f32 = 142.0;
pub const PILL_HEIGHT: f32 = 38.0;
pub const SCAN_HEIGHT: f32 = 13.0;
pub const SCAN_MS: f32 = 1100.0;
pub const SCAN_SPREAD: f32 = 0.012;
pub const SCAN_PEAK: f32 = 0.85;
pub const SCAN_FLOOR: f32 = 0.08;
pub const SCAN_LEAD: f32 = 0.20;
pub const BOX_PAD_Y: f32 = 8.0;
pub const BOX_HEIGHT: f32 = PILL_HEIGHT + BOX_PAD_Y * 2.0;
pub const PILL_MIN_WIDTH: f32 = 174.0;
pub const WINDOW_WIDTH: f32 = 276.0;
pub const WINDOW_HEIGHT: f32 = 108.0;
pub const BOTTOM_MARGIN_PX: i32 = 10;

/// Coalesced bus event slots for the floating Dictation pill.
pub struct DictationEvents {
    status: Mutex<Option<PanelStatus>>,
    bands: Mutex<Option<Vec<f32>>>,
    hidden: Mutex<bool>,
    wake: async_channel::Sender<()>,
    woken: async_channel::Receiver<()>,
    subscriptions: Mutex<Vec<Subscription>>,
}

#[derive(Default)]
pub struct DictationChanges {
    pub status: Option<PanelStatus>,
    pub bands: Option<Vec<f32>>,
    pub hidden: bool,
}

impl DictationEvents {
    pub fn subscribe(bus: &Bus) -> Arc<Self> {
        let (wake, woken) = async_channel::bounded(1);
        let events = Arc::new(Self {
            status: Mutex::new(None),
            bands: Mutex::new(None),
            hidden: Mutex::new(false),
            wake,
            woken,
            subscriptions: Mutex::new(Vec::new()),
        });

        let w1 = Arc::downgrade(&events);
        let s1 = bus.subscribe::<DictationStatus>(move |status| {
            let Some(ev) = w1.upgrade() else { return };
            *ev.status.lock().unwrap_or_else(|p| p.into_inner()) = Some(*status);
            *ev.hidden.lock().unwrap_or_else(|p| p.into_inner()) = false;
            let _ = ev.wake.try_send(());
        });

        let w2 = Arc::downgrade(&events);
        let s2 = bus.subscribe::<DictationBands>(move |bands| {
            let Some(ev) = w2.upgrade() else { return };
            *ev.bands.lock().unwrap_or_else(|p| p.into_inner()) = Some(bands.clone());
            let _ = ev.wake.try_send(());
        });

        let w3 = Arc::downgrade(&events);
        let s3 = bus.subscribe::<DictationHidden>(move |_| {
            let Some(ev) = w3.upgrade() else { return };
            *ev.hidden.lock().unwrap_or_else(|p| p.into_inner()) = true;
            *ev.status.lock().unwrap_or_else(|p| p.into_inner()) = None;
            *ev.bands.lock().unwrap_or_else(|p| p.into_inner()) = None;
            let _ = ev.wake.try_send(());
        });

        *events
            .subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = vec![s1, s2, s3];
        events
    }

    pub fn clear_hidden(&self) {
        *self.hidden.lock().unwrap_or_else(|p| p.into_inner()) = false;
    }

    pub fn unsubscribe(&self) {
        self.subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.wake.close();
    }

    pub async fn wait(&self) -> bool {
        self.woken.recv().await.is_ok()
    }

    pub fn take(&self) -> DictationChanges {
        DictationChanges {
            status: self.status.lock().unwrap_or_else(|p| p.into_inner()).take(),
            bands: self.bands.lock().unwrap_or_else(|p| p.into_inner()).take(),
            hidden: std::mem::replace(
                &mut *self.hidden.lock().unwrap_or_else(|p| p.into_inner()),
                false,
            ),
        }
    }
}

/// Pure testable waveform physics for the 29-bar dictation pill.
#[derive(Clone, Debug)]
pub struct WaveformModel {
    pub live: [f32; COUNT],
    pub shown: [f32; COUNT],
    pub intro_ms: f32,
    pub elapsed_ms: f32,
}

impl Default for WaveformModel {
    fn default() -> Self {
        Self::new()
    }
}

impl WaveformModel {
    pub fn new() -> Self {
        Self {
            live: [0.0; COUNT],
            shown: [0.0; COUNT],
            intro_ms: 0.0,
            elapsed_ms: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.live = [0.0; COUNT];
        self.shown = [0.0; COUNT];
        self.intro_ms = 0.0;
        self.elapsed_ms = 0.0;
    }

    pub fn set_bands(&mut self, bands: &[f32]) {
        for (i, slot) in self.live.iter_mut().enumerate() {
            *slot = bands.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        }
    }

    pub fn step(&mut self, status: PanelStatus, reduce_motion: bool, dt_ms: f32) {
        self.intro_ms = (self.intro_ms + dt_ms).min(INTRO_MS);
        self.elapsed_ms += dt_ms;
        if status == PanelStatus::Transcribing {
            let head = if reduce_motion {
                0.5
            } else {
                let phase = (self.elapsed_ms / SCAN_MS).fract();
                (1.0 + SCAN_LEAD * 2.0) * phase - SCAN_LEAD
            };
            for i in 0..COUNT {
                let u = i as f32 / (COUNT - 1) as f32;
                let from = u - head;
                self.shown[i] = (-(from * from) / SCAN_SPREAD).exp() * SCAN_PEAK + SCAN_FLOOR;
            }
        } else {
            let listening = status == PanelStatus::Listening;
            for i in 0..COUNT {
                let target = if listening { self.live[i] } else { 0.0 };
                let k = if target > self.shown[i] { RISE } else { FALL };
                self.shown[i] += (target - self.shown[i]) * k;
            }
        }
    }

    pub fn bar_geometry(&self, index: usize, canvas_height: f32, scale: f32) -> (f32, f32, f32) {
        let u = index as f32 / (COUNT - 1) as f32;
        let e = (u.min(1.0 - u) / EDGE_FADE).clamp(0.0, 1.0);
        let edge = e * e * (3.0 - 2.0 * e);
        let intro = (self.intro_ms / INTRO_MS).clamp(0.0, 1.0);
        let wake_all = if intro < 0.5 {
            2.0 * intro * intro
        } else {
            1.0 - (-2.0 * intro + 2.0).powi(2) / 2.0
        };
        let distance = (u - 0.5).abs() * 2.0;
        let wake =
            ((wake_all * (1.0 + REVEAL_LEAD) - distance * REVEAL_LEAD) / 0.35).clamp(0.0, 1.0);
        let dot = (DOT_WIDTH * scale).round().max(1.0) / scale;
        let max_dot = canvas_height * DOT_HEIGHT_RATIO;
        let v = self.shown[index].clamp(0.0, 1.0);
        let height = (v * max_dot).max(dot) * wake;
        let snapped_h = ((height * scale).round().max(dot * scale)) / scale;
        let alpha = ((0.5 + 0.5 * v) * edge * wake).clamp(0.0, 1.0);
        (dot, snapped_h, alpha)
    }
}

/// Transparent, borderless, non-activating popup options for `Window::Dictation`.
pub fn dictation_window_options(display_id: Option<DisplayId>, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display_id,
            size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(DICTATION_WINDOW_TITLE.into()),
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

fn short_cancel_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("escape") {
        "Esc".to_string()
    } else {
        trimmed.to_string()
    }
}

pub struct DictationView {
    status: PanelStatus,
    visible: bool,
    reduce_motion: bool,
    cancel_key: String,
    look: Look,
    face: Typeface,
    tokens: SettingsTokens,
    model: WaveformModel,
    last_tick: Instant,
    tick_armed: bool,
    on_hide: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl DictationView {
    pub fn new(
        initial_status: PanelStatus,
        look: Look,
        face: Typeface,
        reduce_motion: bool,
        cancel_key: String,
        on_hide: Option<Arc<dyn Fn() + Send + Sync>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let tokens = SettingsTokens::of(&look, false);
        let mut view = Self {
            status: initial_status,
            visible: true,
            reduce_motion,
            cancel_key: short_cancel_key(&cancel_key),
            look,
            face,
            tokens,
            model: WaveformModel::new(),
            last_tick: Instant::now(),
            tick_armed: false,
            on_hide,
        };
        view.seed_static_state_if_needed();
        view.ensure_ticker(cx);
        view
    }

    pub fn new_preview(
        status: PanelStatus,
        bands: &[f32],
        look: Look,
        face: Typeface,
        reduce_motion: bool,
    ) -> Self {
        let tokens = SettingsTokens::of(&look, false);
        let mut model = WaveformModel::new();
        model.intro_ms = INTRO_MS;
        model.elapsed_ms = SCAN_MS * 0.48;
        model.set_bands(bands);
        for _ in 0..8 {
            model.step(status, reduce_motion, 16.0);
        }
        Self {
            status,
            visible: true,
            reduce_motion,
            cancel_key: "Esc".to_string(),
            look,
            face,
            tokens,
            model,
            last_tick: Instant::now(),
            tick_armed: false,
            on_hide: None,
        }
    }

    pub fn status(&self) -> PanelStatus {
        self.status
    }

    pub fn is_visible_state(&self) -> bool {
        self.visible
    }

    pub fn waveform_shown(&self) -> &[f32; COUNT] {
        &self.model.shown
    }

    fn seed_static_state_if_needed(&mut self) {
        if self.status == PanelStatus::Transcribing && self.reduce_motion {
            self.model.intro_ms = INTRO_MS;
            self.model.step(PanelStatus::Transcribing, true, 0.0);
        }
    }

    pub fn set_status(&mut self, status: PanelStatus, cx: &mut Context<Self>) {
        let was_hidden = !self.visible;
        self.status = status;
        self.visible = true;
        if was_hidden {
            self.model.intro_ms = 0.0;
            self.last_tick = Instant::now();
        }
        self.seed_static_state_if_needed();
        self.ensure_ticker(cx);
        cx.notify();
    }

    pub fn set_bands(&mut self, bands: &[f32], cx: &mut Context<Self>) {
        self.model.set_bands(bands);
        if self.visible && self.status == PanelStatus::Listening {
            self.ensure_ticker(cx);
            cx.notify();
        }
    }

    pub fn set_hidden(&mut self, cx: &mut Context<Self>) {
        self.visible = false;
        self.tick_armed = false;
        self.model.reset();
        if let Some(cb) = &self.on_hide {
            cb();
        }
        cx.notify();
    }

    pub fn apply_look(
        &mut self,
        look: Look,
        face: Typeface,
        reduce_motion: bool,
        cancel_key: String,
        cx: &mut Context<Self>,
    ) {
        self.look = look;
        self.face = face;
        self.reduce_motion = reduce_motion;
        self.cancel_key = short_cancel_key(&cancel_key);
        self.tokens = SettingsTokens::of(&self.look, false);
        self.seed_static_state_if_needed();
        self.ensure_ticker(cx);
        cx.notify();
    }

    pub fn attach_events(&mut self, events: Arc<DictationEvents>, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            polled("dictation pill bus listener", async move {
                while events.wait().await {
                    let changes = events.take();
                    let alive = view
                        .update(cx, |view, cx| {
                            if changes.hidden {
                                view.set_hidden(cx);
                            } else {
                                if let Some(status) = changes.status {
                                    view.set_status(status, cx);
                                }
                                if let Some(bands) = changes.bands {
                                    view.set_bands(&bands, cx);
                                }
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
                events.unsubscribe();
            })
            .await
        })
        .detach();
    }

    fn wants_animation(&self) -> bool {
        if !self.visible {
            return false;
        }
        match self.status {
            PanelStatus::Listening => true,
            PanelStatus::Transcribing => !self.reduce_motion,
            PanelStatus::Copied | PanelStatus::Saved | PanelStatus::Confirming => false,
        }
    }

    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self.tick_armed || !self.wants_animation() {
            return;
        }
        self.tick_armed = true;
        self.last_tick = Instant::now();
        cx.spawn(async move |view, cx| {
            polled("dictation waveform ticker", async move {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    let keep_going = view
                        .update(cx, |view, cx| {
                            if !view.wants_animation() {
                                view.tick_armed = false;
                                return false;
                            }
                            let now = Instant::now();
                            let dt_ms = now
                                .saturating_duration_since(view.last_tick)
                                .as_secs_f32()
                                * 1000.0;
                            view.last_tick = now;
                            view.model.step(
                                view.status,
                                view.reduce_motion,
                                dt_ms.clamp(1.0, 50.0),
                            );
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }
            })
            .await
        })
        .detach();
    }

    fn accent_color(&self) -> Hsla {
        if self.tokens.light {
            hsla(0.0, 0.0, 0.14, 1.0)
        } else {
            hsla(0.54, 0.28, 0.85, 1.0)
        }
    }

    fn render_bars(&self, height: f32) -> impl IntoElement {
        let model = self.model.clone();
        let accent = self.accent_color();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let scale = f32::from(window.scale_factor()).max(1.0);
                let dot_px = (DOT_WIDTH * scale).round().max(1.0);
                let pitch_px = ((DOT_WIDTH + DOT_GAP) * scale).round().max(2.0);
                let span_px = (COUNT as f32 - 1.0) * pitch_px + dot_px;
                let width_px = f32::from(bounds.size.width) * scale;
                let mut x_px = ((width_px - span_px) * 0.5).round();
                let center_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let canvas_h = f32::from(bounds.size.height);

                for i in 0..COUNT {
                    let (dot_w, bar_h, alpha) = model.bar_geometry(i, canvas_h, scale);
                    if alpha > 0.01 {
                        let x = f32::from(bounds.origin.x) + x_px / scale;
                        let y = ((center_y - bar_h * 0.5) * scale).round() / scale;
                        let fill = Hsla {
                            a: accent.a * alpha,
                            ..accent
                        };
                        window.paint_quad(
                            gpui_kit::fill(
                                Bounds {
                                    origin: Point::new(px(x), px(y)),
                                    size: Size::new(px(dot_w), px(bar_h)),
                                },
                                fill,
                            )
                            .corner_radii(px(dot_w * 0.5)),
                        );
                    }
                    x_px += pitch_px;
                }
            },
        )
        .w(px(PILL_WIDTH))
        .h(px(height))
    }
}

impl Render for DictationView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("render dictation pill", || {
            let _ = (window, cx);
            if !self.visible {
                return div().size_full().into_any_element();
            }

            let t = self.tokens;
            let pill_bg = if t.light {
                hsla(0.0, 0.0, 0.97, 0.97)
            } else {
                hsla(240.0 / 360.0, 0.08, 0.09, 0.96)
            };
            let pill_border = if t.light {
                hsla(0.0, 0.0, 0.0, 0.18)
            } else {
                hsla(0.0, 0.0, 1.0, 0.14)
            };
            let label_color = self.accent_color();
            let danger_color = t.danger_text;
            let confirm_text = format!("Press {} again to discard", self.cancel_key);

            let content = match self.status {
                PanelStatus::Listening => self.render_bars(PILL_HEIGHT).into_any_element(),
                PanelStatus::Transcribing => div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(label_color)
                            .child("Transcribing"),
                    )
                    .child(self.render_bars(SCAN_HEIGHT))
                    .into_any_element(),
                PanelStatus::Copied => div()
                    .text_size(px(12.0))
                    .line_height(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(label_color)
                    .child("Copied")
                    .into_any_element(),
                PanelStatus::Saved => div()
                    .text_size(px(12.0))
                    .line_height(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(label_color)
                    .child("Saved to history")
                    .into_any_element(),
                PanelStatus::Confirming => div()
                    .text_size(px(12.0))
                    .line_height(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(danger_color)
                    .child(confirm_text)
                    .into_any_element(),
            };

            let shadow = vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, if t.light { 0.16 } else { 0.52 }),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(20.0),
                spread_radius: px(-2.0),
                inset: false,
            }];

            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .font_family(self.face.display.clone())
                .child(
                    div()
                        .min_w(px(PILL_MIN_WIDTH))
                        .h(px(BOX_HEIGHT))
                        .px(px(18.0))
                        .py(px(BOX_PAD_Y))
                        .rounded(px(BOX_HEIGHT * 0.5))
                        .bg(pill_bg)
                        .border_1()
                        .border_color(pill_border)
                        .shadow(shadow)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(content),
                )
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waveform_rises_fast_falls_slow_and_fades_at_edges() {
        let mut model = WaveformModel::new();
        model.intro_ms = INTRO_MS;
        let mut bands = [0.0f32; COUNT];
        bands[14] = 1.0;
        model.set_bands(&bands);
        model.step(PanelStatus::Listening, false, 16.0);
        let rose = model.shown[14];
        assert!((rose - RISE).abs() < 1e-4);

        model.set_bands(&[0.0; COUNT]);
        model.step(PanelStatus::Listening, false, 16.0);
        let fell = model.shown[14];
        assert!((fell - rose * (1.0 - FALL)).abs() < 1e-4);

        let (_, _, edge_alpha) = model.bar_geometry(0, PILL_HEIGHT, 1.0);
        let (_, _, center_alpha) = model.bar_geometry(14, PILL_HEIGHT, 1.0);
        assert!(edge_alpha < 0.01);
        assert!(center_alpha > 0.5);
    }

    #[test]
    fn transcribing_reduced_motion_parks_pulse_in_center() {
        let mut model = WaveformModel::new();
        model.intro_ms = INTRO_MS;
        model.step(PanelStatus::Transcribing, true, 500.0);
        assert!(model.shown[14] > 0.85);
        assert!(model.shown[0] < 0.12);
        assert!(model.shown[COUNT - 1] < 0.12);
    }

    #[test]
    fn dictation_events_unsubscribe_clears_all_bus_subscriptions() {
        let bus = Bus::new();
        let events = DictationEvents::subscribe(&bus);
        assert_eq!(bus.subscribers::<DictationStatus>(), 1);
        assert_eq!(bus.subscribers::<DictationBands>(), 1);
        assert_eq!(bus.subscribers::<DictationHidden>(), 1);

        events.unsubscribe();
        drop(events);
        assert_eq!(bus.subscribers::<DictationStatus>(), 0);
        assert_eq!(bus.subscribers::<DictationBands>(), 0);
        assert_eq!(bus.subscribers::<DictationHidden>(), 0);
    }
}
