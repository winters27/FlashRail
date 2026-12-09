//! Native GPUI screen-recording Countdown & floating REC HUD (`Window::Record`).
//!
//! Renders two clean always-on-top states in Spectral Monochrome Dark and Frost Light:
//! - **Countdown (`3 - 2 - 1`)**: Frosted countdown card with format/encoder
//!   badge, region size, and clickable Cancel (`Esc`)
//! - **Live REC HUD Pill**: Draggable compact floating bar (excluded from screen
//!   capture via `WDA_EXCLUDEFROMCAPTURE` and rounded cleanly by DWM) with
//!   pulsing crimson recording indicator (static when `reduce_motion` is active),
//!   tabular `MM:SS` timer, format & hardware encoder pill (`MP4 · NVENC` /
//!   `GIF · 15 fps`), real segment-based `Pause`/`Resume`, WCAG AA `Stop`, and
//!   `Discard`
//!
//! Owns a single `Option<Task<()>>` 250 ms refresh tick that stays alive through
//! `Finalizing` so errors surface cleanly and drops immediately on `Idle`,
//! `Done`, `Failed`, or window close (zero idle wakes).

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::commands::system;
use flashrail_core::presenter::Look;
use flashrail_core::recording::{RecordFormat, RecordPhase, RecordSnapshot};
use gpui_kit::{
    div, hsla, prelude::*, px, rgb, size, AnyWindowHandle, App, Bounds, Context, Entity,
    FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton, SharedString, Task,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::ui::capture::{action_glyph, ActionGlyph, CapturePalette};
use crate::ui::guard::{guard, polled};
use crate::ui::theme::{self, Loaded};

pub const RECORD_WINDOW_TITLE: &str = "FlashRail Recorder";
pub const RECORD_HUD_SIZE: (f64, f64) = (414.0, 52.0);
pub const RECORD_COUNTDOWN_SIZE: (f64, f64) = (280.0, 214.0);

pub struct OpenedRecord {
    pub window: AnyWindowHandle,
    pub view: Entity<RecordHudView>,
    pub hwnd: isize,
}

pub struct RecordHudView {
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    focus: FocusHandle,
    pub snapshot: RecordSnapshot,
    pub reduce_motion: bool,
    pub pulse_on: bool,
    pub hovered_control: Option<SharedString>,
    pausing: bool,
    was_countdown: bool,
    tick_task: Option<Task<()>>,
    hwnd: isize,
    on_layout_change: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
}

impl RecordHudView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        core: Option<&'static flashrail_core::core::Core>,
        look: Look,
        loaded: Loaded,
        reduce_motion: bool,
        on_layout_change: Option<Arc<dyn Fn(bool) + Send + Sync>>,
        on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = core
            .map(|c| c.recording.snapshot(c.paths.data_dir()))
            .unwrap_or_default();
        let was_countdown = matches!(snapshot.phase, RecordPhase::Countdown { .. });
        let mut view = Self {
            core,
            look,
            loaded,
            focus: cx.focus_handle(),
            snapshot,
            reduce_motion,
            pulse_on: true,
            hovered_control: None,
            pausing: false,
            was_countdown,
            tick_task: None,
            hwnd: 0,
            on_layout_change,
            on_close,
        };
        if core.is_some() {
            view.start_tick(cx);
        }
        view
    }

    pub fn set_hwnd(&mut self, hwnd: isize) {
        self.hwnd = hwnd;
    }

    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.look = look;
        cx.notify();
    }

    /// Re-syncs the view with `core.recording` (used when `OpenRecord` refreshes in-place).
    pub fn sync_from_core(&mut self, cx: &mut Context<Self>) {
        if let Some(core) = self.core {
            let snap = core.recording.snapshot(core.paths.data_dir());
            let is_countdown = matches!(snap.phase, RecordPhase::Countdown { .. });
            self.snapshot = snap;
            self.was_countdown = is_countdown;
            if self.tick_task.is_none()
                && !matches!(
                    self.snapshot.phase,
                    RecordPhase::Idle | RecordPhase::Done { .. } | RecordPhase::Failed(_)
                )
            {
                self.start_tick(cx);
            }
            cx.notify();
        }
    }

    /// Seeds a deterministic snapshot for `--wave3-shot` and unit/view tests.
    pub fn seed_snapshot(&mut self, snapshot: RecordSnapshot, cx: &mut Context<Self>) {
        self.tick_task = None;
        self.was_countdown = matches!(snapshot.phase, RecordPhase::Countdown { .. });
        self.snapshot = snapshot;
        self.pulse_on = true;
        cx.notify();
    }

    pub fn will_close(&mut self) {
        // Drop owned timer immediately -> zero idle wakes.
        self.tick_task = None;
    }

    fn start_tick(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core else {
            return;
        };
        let task = cx.spawn(async move |weak, cx| {
            polled("record hud tick", async move {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let snap = core.recording.snapshot(core.paths.data_dir());
                    let stop_loop = matches!(
                        snap.phase,
                        RecordPhase::Idle | RecordPhase::Done { .. } | RecordPhase::Failed(_)
                    );
                    let updated = weak.update(cx, |this, cx| {
                        let now_countdown = matches!(snap.phase, RecordPhase::Countdown { .. });
                        let layout_changed = now_countdown != this.was_countdown;
                        this.was_countdown = now_countdown;
                        this.snapshot = snap;
                        if !this.reduce_motion {
                            this.pulse_on = !this.pulse_on;
                        }
                        if layout_changed {
                            if let Some(cb) = &this.on_layout_change {
                                cb(now_countdown);
                            }
                        }
                        if stop_loop {
                            this.tick_task = None;
                        }
                        cx.notify();
                    });
                    if updated.is_err() || stop_loop {
                        break;
                    }
                }
            })
            .await;
        });
        self.tick_task = Some(task);
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if self.pausing
            || !matches!(
                self.snapshot.phase,
                RecordPhase::Recording | RecordPhase::Paused
            )
        {
            return;
        }
        if let Some(core) = self.core {
            self.pausing = true;
            let weak = cx.entity().downgrade();
            cx.spawn(async move |_, cx| {
                polled("record pause toggle", async move {
                    let _ = cx
                        .background_executor()
                        .spawn(async move { core.recording.toggle_pause(core) })
                        .await;
                    let snap = core.recording.snapshot(core.paths.data_dir());
                    if let Some(v) = weak.upgrade() {
                        let _ = v.update(cx, |this, cx| {
                            this.pausing = false;
                            this.snapshot = snap;
                            cx.notify();
                        });
                    }
                })
                .await;
            })
            .detach();
        } else {
            self.snapshot.phase = match self.snapshot.phase {
                RecordPhase::Recording => RecordPhase::Paused,
                RecordPhase::Paused => RecordPhase::Recording,
                ref other => other.clone(),
            };
        }
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.snapshot.phase,
            RecordPhase::Finalizing | RecordPhase::Idle | RecordPhase::Done { .. }
        ) {
            return;
        }
        if let Some(core) = self.core {
            // Keep `tick_task` running through `Finalizing` so `Failed(err)` surfaces cleanly.
            self.snapshot.phase = RecordPhase::Finalizing;
            core.run(async move {
                if let Err(err) = system::stop_recording(core).await {
                    flashrail_core::say!("stop recording failed: {err}");
                }
            });
        } else {
            self.tick_task = None;
            self.snapshot.phase = RecordPhase::Idle;
        }
        cx.notify();
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        self.tick_task = None;
        if let Some(core) = self.core {
            system::discard_recording(core);
        } else if let Some(cb) = &self.on_close {
            cb(self.hwnd);
        }
        self.snapshot.phase = RecordPhase::Idle;
        cx.notify();
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" => {
                if matches!(
                    self.snapshot.phase,
                    RecordPhase::Countdown { .. } | RecordPhase::Failed(_)
                ) {
                    self.discard(cx);
                }
            }
            "space"
                if matches!(
                    self.snapshot.phase,
                    RecordPhase::Recording | RecordPhase::Paused
                ) =>
            {
                self.toggle_pause(cx);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn hud_button(
        &self,
        id: &'static str,
        label: SharedString,
        glyph: ActionGlyph,
        danger: bool,
        primary: bool,
        disabled: bool,
        pal: &CapturePalette,
        cx: &mut Context<Self>,
        on_click: Box<dyn Fn(&mut Self, &mut Context<Self>) + 'static>,
    ) -> impl IntoElement {
        let key = SharedString::from(id);
        let hovered = !disabled && self.hovered_control.as_ref() == Some(&key);
        let kh = key.clone();
        let kl = key.clone();
        let icon_only = label.is_empty();
        // Stop primary CTA uses WCAG AA crimson (#DC2626 -> #B91C1C hover, >= 4.83:1 with white).
        let (bg, fg) = if disabled {
            (pal.control, pal.text_dim)
        } else if danger && primary {
            (
                if hovered {
                    rgb(0xB91C1C).into()
                } else {
                    rgb(0xDC2626).into()
                },
                rgb(0xFFFFFF).into(),
            )
        } else if primary {
            (
                if hovered {
                    pal.primary_hover
                } else {
                    pal.primary_bg
                },
                pal.primary_fg,
            )
        } else if danger && hovered {
            (pal.danger_bg, pal.danger_fg)
        } else if hovered {
            (pal.control_hover, pal.text)
        } else {
            (pal.control, pal.text_muted)
        };

        div()
            .id(key)
            .h(px(30.0))
            .when(icon_only, |d| d.w(px(30.0)).justify_center())
            .when(!icon_only, |d| d.px(px(11.0)).gap(px(6.0)))
            .rounded(px(8.0))
            .when(!disabled, |d| d.cursor_pointer())
            .flex()
            .items_center()
            .bg(bg)
            .text_size(px(12.0))
            .font_weight(if primary {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(fg)
            .when(!disabled, |d| {
                d.on_hover(cx.listener(move |this, is_hovered, _, cx| {
                    guard("record btn hover", || {
                        if *is_hovered {
                            this.hovered_control = Some(kh.clone());
                        } else if this.hovered_control.as_ref() == Some(&kl) {
                            this.hovered_control = None;
                        }
                        cx.notify();
                    });
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        guard("record btn click", || on_click(this, cx));
                        cx.stop_propagation();
                    }),
                )
            })
            .child(action_glyph(glyph, fg))
            .when(!icon_only, |d| d.child(label))
    }

    fn format_elapsed(ms: u64) -> String {
        let secs = ms / 1000;
        let mins = secs / 60;
        let rem = secs % 60;
        format!("{mins:02}:{rem:02}")
    }

    fn format_size(bytes: u64) -> String {
        if bytes < 1024 {
            format!("{bytes} B")
        } else if bytes < 1024 * 1024 {
            format!("{:.1} KB", bytes as f64 / 1024.0)
        } else {
            format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
        }
    }
}

impl Focusable for RecordHudView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RecordHudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("record hud render", || {
            let pal = CapturePalette::of(self.look);
            let body_font = theme::typeface(self.look.font, self.loaded).family;

            let format_badge = match self.snapshot.config.format {
                RecordFormat::Gif => format!("GIF · {} fps", self.snapshot.config.gif_fps),
                other => format!("{} · {}", other.label(), self.snapshot.encoder_badge),
            };

            let content = match &self.snapshot.phase {
                RecordPhase::Countdown { remaining } => {
                    let dims = self
                        .snapshot
                        .config
                        .region
                        .map(|r| format!("{} × {}", r.width, r.height))
                        .unwrap_or_else(|| "Full Desktop".to_string());
                    let cancel_key = SharedString::from("rec-cd-cancel");
                    let cancel_hovered = self.hovered_control.as_ref() == Some(&cancel_key);
                    let ckh = cancel_key.clone();
                    let ckl = cancel_key.clone();

                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.0))
                        .px(px(18.0))
                        .py(px(16.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border_strong)
                        .window_control_area(WindowControlArea::Drag)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(div().size(px(8.0)).rounded(px(4.0)).bg(rgb(0xDC2626)))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text_muted)
                                        .child("Starting"),
                                )
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .rounded(px(5.0))
                                        .bg(pal.control)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .child(format_badge),
                                ),
                        )
                        .child(
                            div()
                                .size(px(76.0))
                                .pb(px(2.0))
                                .rounded(px(38.0))
                                .bg(pal.control)
                                .border_2()
                                .border_color(rgb(0xDC2626))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(38.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text)
                                .child(remaining.to_string()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.text_muted)
                                        .child(dims),
                                )
                                .child(div().w(px(1.0)).h(px(12.0)).bg(pal.border))
                                .child(
                                    div()
                                        .id(cancel_key)
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .bg(if cancel_hovered {
                                            pal.danger_bg
                                        } else {
                                            pal.control
                                        })
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if cancel_hovered {
                                            pal.danger_fg
                                        } else {
                                            pal.text_muted
                                        })
                                        .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                                            guard("countdown cancel hover", || {
                                                if *is_hovered {
                                                    this.hovered_control = Some(ckh.clone());
                                                } else if this.hovered_control.as_ref()
                                                    == Some(&ckl)
                                                {
                                                    this.hovered_control = None;
                                                }
                                                cx.notify();
                                            });
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                guard("countdown cancel click", || {
                                                    this.discard(cx)
                                                });
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .child("Cancel (Esc)"),
                                ),
                        )
                        .into_any_element()
                }
                RecordPhase::Failed(err) => {
                    let shown = if err.chars().count() > 84 {
                        let cut: String = err.chars().take(81).collect();
                        format!("{cut}...")
                    } else {
                        err.clone()
                    };
                    div()
                        .size_full()
                        .pl(px(12.0))
                        .pr(px(10.0))
                        .py(px(6.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.danger)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .text_color(pal.danger_fg)
                                .child(shown),
                        )
                        .child(self.hud_button(
                            "rec-err-close",
                            SharedString::from("Close"),
                            ActionGlyph::Close,
                            false,
                            false,
                            false,
                            &pal,
                            cx,
                            Box::new(|this, cx| this.discard(cx)),
                        ))
                        .into_any_element()
                }
                RecordPhase::Recording | RecordPhase::Paused | RecordPhase::Finalizing => {
                    let paused = self.snapshot.phase == RecordPhase::Paused;
                    let finalizing = self.snapshot.phase == RecordPhase::Finalizing;
                    let dot_alpha = if paused {
                        0.55
                    } else if self.pulse_on || self.reduce_motion {
                        1.0
                    } else {
                        0.35
                    };
                    let timer_str = if finalizing {
                        "Saving...".to_string()
                    } else {
                        Self::format_elapsed(self.snapshot.elapsed_ms)
                    };
                    let size_str = Self::format_size(self.snapshot.bytes_written);

                    div()
                        .size_full()
                        .pl(px(14.0))
                        .pr(px(10.0))
                        .py(px(8.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border_strong)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            // Drag handle + REC dot + Timer + Encoder & Size badges
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .window_control_area(WindowControlArea::Drag)
                                .child(
                                    div()
                                        .size(px(10.0))
                                        .rounded(px(5.0))
                                        .bg(if paused {
                                            rgb(0xF59E0B).into()
                                        } else {
                                            hsla(0.0, 0.84, 0.50, dot_alpha)
                                        }),
                                )
                                .child(
                                    div()
                                        .min_w(px(46.0))
                                        .text_size(px(14.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.text)
                                        .child(timer_str),
                                )
                                .child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(3.0))
                                        .rounded(px(5.0))
                                        .bg(pal.control)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text_muted)
                                        .child(format_badge),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(pal.text_dim)
                                        .child(size_str),
                                ),
                        )
                        .child(
                            // Honest video/GIF controls: Pause/Resume | Stop, Discard
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(self.hud_button(
                                    "rec-pause",
                                    SharedString::from(""),
                                    if paused {
                                        ActionGlyph::Play
                                    } else {
                                        ActionGlyph::Pause
                                    },
                                    false,
                                    false,
                                    finalizing || self.pausing,
                                    &pal,
                                    cx,
                                    Box::new(|this, cx| this.toggle_pause(cx)),
                                ))
                                .child(div().w(px(1.0)).h(px(18.0)).mx(px(1.0)).bg(pal.border))
                                .child(self.hud_button(
                                    "rec-stop",
                                    SharedString::from(if finalizing { "Saving" } else { "Stop" }),
                                    ActionGlyph::Stop,
                                    true,
                                    true,
                                    finalizing || self.pausing,
                                    &pal,
                                    cx,
                                    Box::new(|this, cx| this.stop_recording(cx)),
                                ))
                                .child(self.hud_button(
                                    "rec-discard",
                                    SharedString::from(""),
                                    ActionGlyph::Close,
                                    true,
                                    false,
                                    finalizing,
                                    &pal,
                                    cx,
                                    Box::new(|this, cx| this.discard(cx)),
                                )),
                        )
                        .into_any_element()
                }
                RecordPhase::Idle | RecordPhase::Done { .. } => div()
                    .size_full()
                    .bg(pal.surface)
                    .into_any_element(),
            };

            div()
                .id("record-hud-root")
                .size_full()
                .bg(pal.surface)
                .font_family(body_font)
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, ev, window, cx| {
                    guard("record key", || this.on_key_down(ev, window, cx));
                }))
                .child(content)
        })
    }
}

/// Opens the borderless always-on-top Recording Countdown / REC HUD window.
#[allow(clippy::too_many_arguments)]
pub fn open_record_window(
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    reduce_motion: bool,
    logical_size: (f64, f64),
    on_layout_change: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    cx: &mut App,
) -> Result<OpenedRecord, String> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(logical_size.0 as f32), px(logical_size.1 as f32)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(RECORD_WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::PopUp,
        focus: true,
        show: false,
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    };

    let mut raw_hwnd: isize = 0;
    let close_for_view = on_close.clone();
    let handle = cx
        .open_window(options, |window, cx| {
            if let Ok(wh) = HasWindowHandle::window_handle(window) {
                if let RawWindowHandle::Win32(win32) = wh.as_raw() {
                    raw_hwnd = win32.hwnd.get();
                }
            }
            let view = cx.new(|cx| {
                let mut v = RecordHudView::new(
                    core,
                    look,
                    loaded,
                    reduce_motion,
                    on_layout_change,
                    close_for_view,
                    cx,
                );
                v.set_hwnd(raw_hwnd);
                v
            });
            let focus = view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            let close_cb = on_close;
            let view_weak = view.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                guard("record close", || {
                    if let Some(v) = view_weak.upgrade() {
                        v.update(cx, |view, _| view.will_close());
                    }
                    if let Some(cb) = &close_cb {
                        cb(raw_hwnd);
                    }
                });
                true
            });
            view
        })
        .map_err(|e| format!("could not open record window: {e}"))?;

    let view = handle
        .entity(cx)
        .map_err(|e| format!("record view handle lost: {e}"))?;
    Ok(OpenedRecord {
        window: handle.into(),
        view,
        hwnd: raw_hwnd,
    })
}
