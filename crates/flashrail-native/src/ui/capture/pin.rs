//! Frameless always-on-top pinned screenshot window (`Window::Pin`).
//!
//! Displays a captured or marked-up screenshot floating above all other windows:
//! - Drag anywhere to reposition (`window.start_window_move()` on single click)
//! - Double-click anywhere or click `Edit` on the floating glass hover pill to
//!   reopen `Window::Markup` with live editable annotations intact
//! - Scroll wheel to scale (`25%..=200%`, matching `commands::system::fit_pin`)
//!   + clickable zoom badge to reset back to `1.0x`
//! - Real OS-level window opacity (`100% / 75% / 50%` via Win32 `WS_EX_LAYERED`
//!   + `SetLayeredWindowAttributes` through `Command::SetPinOpacity`)
//! - Quick `Copy`, `Save`, and `Close` (`Esc`) with compact mode on narrow pins

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::commands::system;
use flashrail_core::presenter::Look;
use gpui_kit::{
    div, hsla, img, prelude::*, px, size, AnyWindowHandle, App, Bounds, BoxShadow, Context, Entity,
    FocusHandle, Focusable, FontWeight, Image, ImageFormat, KeyDownEvent, MouseButton, ObjectFit,
    ScrollEvent, SharedString, Task, TitlebarOptions, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::ui::capture::{action_glyph, ActionGlyph, CapturePalette};
use crate::ui::guard::{guard, polled};
use crate::ui::theme::{self, Loaded};

pub const PIN_WINDOW_TITLE: &str = "FlashRail Pin";

pub struct OpenedPin {
    pub window: AnyWindowHandle,
    pub view: Entity<PinView>,
    pub hwnd: isize,
}

pub struct PinView {
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    focus: FocusHandle,
    png_bytes: Vec<u8>,
    image: Option<Arc<Image>>,
    stale_images: Vec<Arc<Image>>,
    pub width: i32,
    pub height: i32,
    pub initial_scale: f64,
    pub scale: f64,
    pub opacity: f32,
    pub has_editable: bool,
    pub show_controls: bool,
    pub hovered_control: Option<SharedString>,
    pub status: Option<SharedString>,
    status_task: Option<Task<()>>,
    hwnd: isize,
    on_resize: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
    on_opacity: Option<Arc<dyn Fn(u8) + Send + Sync>>,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
}

impl PinView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        core: Option<&'static flashrail_core::core::Core>,
        look: Look,
        loaded: Loaded,
        png_bytes: Vec<u8>,
        width: i32,
        height: i32,
        initial_scale: f64,
        has_editable: bool,
        on_resize: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
        on_opacity: Option<Arc<dyn Fn(u8) + Send + Sync>>,
        on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let image = (!png_bytes.is_empty())
            .then(|| Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes.clone())));
        let clamped = initial_scale.clamp(0.25, 2.0);
        Self {
            core,
            look,
            loaded,
            focus: cx.focus_handle(),
            png_bytes,
            image,
            stale_images: Vec::new(),
            width: width.max(1),
            height: height.max(1),
            initial_scale: clamped,
            scale: clamped,
            opacity: 1.0,
            has_editable,
            show_controls: false,
            hovered_control: None,
            status: None,
            status_task: None,
            hwnd: 0,
            on_resize,
            on_opacity,
            on_close,
        }
    }

    pub fn set_hwnd(&mut self, hwnd: isize) {
        self.hwnd = hwnd;
    }

    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.look = look;
        cx.notify();
    }

    /// Replaces the displayed pinned image in-place (when pinning a second shot).
    pub fn replace_image(
        &mut self,
        png_bytes: Vec<u8>,
        width: i32,
        height: i32,
        initial_scale: f64,
        has_editable: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(old) = self.image.take() {
            self.stale_images.push(old);
        }
        self.image = (!png_bytes.is_empty())
            .then(|| Arc::new(Image::from_bytes(ImageFormat::Png, png_bytes.clone())));
        self.png_bytes = png_bytes;
        self.width = width.max(1);
        self.height = height.max(1);
        let clamped = initial_scale.clamp(0.25, 2.0);
        self.initial_scale = clamped;
        self.scale = clamped;
        self.opacity = 1.0;
        if let Some(cb) = &self.on_opacity {
            cb(255);
        }
        self.has_editable = has_editable;
        cx.notify();
    }

    pub fn set_show_controls(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_controls = show;
        cx.notify();
    }

    pub fn will_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.status_task = None;
        if let Some(old) = self.image.take() {
            self.stale_images.push(old);
        }
        self.flush_stale_images(window, cx);
    }

    fn flush_stale_images(&mut self, window: &mut Window, cx: &mut App) {
        for image in self.stale_images.drain(..) {
            if let Some(render) = image.clone().get_render_image(window, cx) {
                cx.drop_image(render, Some(window));
            }
            image.remove_asset(cx);
        }
    }

    fn flash_status(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.status = Some(msg.into());
        let task = cx.spawn(async move |weak, cx| {
            polled("pin status clear", async move {
                cx.background_executor()
                    .timer(Duration::from_millis(2500))
                    .await;
                let _ = weak.update(cx, |this, cx| {
                    this.status = None;
                    this.status_task = None;
                    cx.notify();
                });
            })
            .await;
        });
        self.status_task = Some(task);
        cx.notify();
    }

    fn cycle_opacity(&mut self, cx: &mut Context<Self>) {
        self.opacity = if self.opacity > 0.9 {
            0.75
        } else if self.opacity > 0.6 {
            0.50
        } else {
            1.0
        };
        let alpha = (self.opacity * 255.0).round().clamp(40.0, 255.0) as u8;
        if let Some(cb) = &self.on_opacity {
            cb(alpha);
        }
        cx.notify();
    }

    fn apply_scale(&mut self, target: f64, cx: &mut Context<Self>) {
        let next = target.clamp(0.25, 2.0);
        if (next - self.scale).abs() < 0.001 {
            return;
        }
        self.scale = next;
        if let Some(core) = self.core {
            if let Ok(fit) = system::fit_pin(core, next) {
                self.scale = fit.scale;
                if let Some(cb) = &self.on_resize {
                    cb(fit.width as i32, fit.height as i32);
                }
            }
        }
        cx.notify();
    }

    fn apply_wheel_zoom(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let dy = f32::from(event.delta.pixel_delta(px(36.0)).y);
        let next = self.scale + if dy > 0.0 { 0.1 } else { -0.1 };
        self.apply_scale(next, cx);
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        let target = self.initial_scale;
        self.apply_scale(target, cx);
    }

    fn reopen_in_markup(&mut self, cx: &mut Context<Self>) {
        if let Some(core) = self.core {
            if let Err(err) = system::reopen_pin_in_markup(core) {
                self.flash_status(err, cx);
            }
        } else {
            self.flash_status("Opening in Markup studio", cx);
        }
    }

    fn copy_pin(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core else {
            self.flash_status("Copied", cx);
            return;
        };
        let bytes = self.png_bytes.clone();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            polled("pin copy", async move {
                let res = core
                    .run(async move {
                        let (bgra, w, h) = flashrail_core::ocr::bgra_from_png(&bytes)?;
                        let mut rgba = bgra;
                        for p in rgba.chunks_exact_mut(4) {
                            p.swap(0, 2);
                            p[3] = 255;
                        }
                        let img = flashrail_core::platform::ClipboardImage {
                            width: w.max(0) as usize,
                            height: h.max(0) as usize,
                            rgba,
                        };
                        core.platform
                            .set_clipboard_image(&img)
                            .map_err(|e| e.to_string())
                    })
                    .await;
                let msg = match res {
                    Ok(Some(Ok(()))) => "Copied".to_string(),
                    Ok(Some(Err(e))) => e,
                    _ => "Copy failed".to_string(),
                };
                if let Some(v) = weak.upgrade() {
                    let _ = v.update(cx, |this, cx| this.flash_status(msg, cx));
                }
            })
            .await;
        })
        .detach();
    }

    fn save_pin(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core else {
            self.flash_status("Saved PNG", cx);
            return;
        };
        let bytes = self.png_bytes.clone();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            polled("pin save", async move {
                let res = core.run(system::save_markup_bytes(core, bytes)).await;
                let msg = match res {
                    Ok(Some(Ok(Some(_)))) => Some("Saved".to_string()),
                    Ok(Some(Ok(None))) => None,
                    Ok(Some(Err(e))) => Some(e),
                    _ => Some("Save failed".to_string()),
                };
                if let Some(text) = msg {
                    if let Some(v) = weak.upgrade() {
                        let _ = v.update(cx, |this, cx| this.flash_status(text, cx));
                    }
                }
            })
            .await;
        })
        .detach();
    }

    fn close_pin(&mut self, cx: &mut Context<Self>) {
        if let Some(core) = self.core {
            system::unpin(core);
        } else if let Some(cb) = &self.on_close {
            cb(self.hwnd);
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_pin(cx),
            "c" if event.keystroke.modifiers.control => self.copy_pin(cx),
            "s" if event.keystroke.modifiers.control => self.save_pin(cx),
            "e" if event.keystroke.modifiers.control => self.reopen_in_markup(cx),
            "0" if event.keystroke.modifiers.control => self.reset_zoom(cx),
            _ => {}
        }
    }
}

impl Focusable for PinView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PinView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("pin window render", || {
            self.flush_stale_images(window, cx);
            let pal = CapturePalette::of(self.look);
            let body_font = theme::typeface(self.look.font, self.loaded).family;
            let compact = f32::from(window.viewport_size().width) < 350.0;

            let mut root = div()
                .id("pin-window-root")
                .relative()
                .size_full()
                .overflow_hidden()
                .bg(pal.studio_bg)
                .border_1()
                .border_color(pal.border_strong)
                .font_family(body_font)
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, ev, window, cx| {
                    guard("pin key", || this.on_key_down(ev, window, cx));
                }))
                .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                    guard("pin wheel zoom", || this.apply_wheel_zoom(ev, cx));
                }))
                .on_hover(cx.listener(|this, is_hovered, _, cx| {
                    guard("pin hover", || {
                        this.show_controls = *is_hovered;
                        cx.notify();
                    });
                }));

            // Full-bleed image surface: single-click drags window, double-click reopens Markup.
            if let Some(image) = &self.image {
                root = root.child(
                    div()
                        .id("pin-image-drag")
                        .size_full()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                                guard("pin surface click", || {
                                    if ev.click_count >= 2 {
                                        this.reopen_in_markup(cx);
                                    } else {
                                        window.start_window_move();
                                    }
                                });
                            }),
                        )
                        .child(img(image.clone()).size_full().object_fit(ObjectFit::Contain)),
                );
            }

            // Floating glass hover pill (top-center) with Edit, Copy, Save, Opacity, Zoom, Close.
            if self.show_controls {
                let pill_btn = |id: &'static str,
                                label: SharedString,
                                glyph: Option<ActionGlyph>,
                                primary: bool,
                                danger: bool,
                                cx: &mut Context<Self>,
                                on_click: Box<dyn Fn(&mut Self, &mut Context<Self>) + 'static>| {
                    let key = SharedString::from(id);
                    let hovered = self.hovered_control.as_ref() == Some(&key);
                    let kh = key.clone();
                    let kl = key.clone();
                    let icon_only = label.is_empty();
                    let fg = if primary {
                        pal.primary_fg
                    } else if danger && hovered {
                        pal.danger_fg
                    } else {
                        pal.text
                    };
                    div()
                        .id(key)
                        .h(px(26.0))
                        .when(icon_only, |d| d.w(px(26.0)).justify_center())
                        .when(!icon_only, |d| d.px(px(8.0)).gap(px(5.0)))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .bg(if primary {
                            if hovered {
                                pal.primary_hover
                            } else {
                                pal.primary_bg
                            }
                        } else if danger && hovered {
                            pal.danger_bg
                        } else if hovered {
                            pal.control_hover
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .text_size(px(11.5))
                        .font_weight(if primary {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(fg)
                        .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                            guard("pin btn hover", || {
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
                                guard("pin btn click", || on_click(this, cx));
                                cx.stop_propagation();
                            }),
                        )
                        .when_some(glyph, |el, g| el.child(action_glyph(g, fg)))
                        .when(!icon_only, |el| el.child(label))
                };

                let zoom_label = SharedString::from(format!("{:.1}x", self.scale));
                let op_pct = SharedString::from(format!("{}%", (self.opacity * 100.0).round() as i32));
                let zoom_key = SharedString::from("pin-zoom-reset");
                let zoom_hovered = self.hovered_control.as_ref() == Some(&zoom_key);
                let zkh = zoom_key.clone();
                let zkl = zoom_key.clone();

                let bar = div()
                    .absolute()
                    .top(px(10.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(6.0))
                            .py(px(5.0))
                            .rounded(px(10.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border_strong)
                            .shadow(vec![BoxShadow {
                                color: hsla(0.0, 0.0, 0.0, 0.38),
                                offset: gpui_kit::point(px(0.0), px(6.0)),
                                blur_radius: px(18.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }])
                            .child(pill_btn(
                                "pin-edit",
                                SharedString::from("Edit"),
                                Some(ActionGlyph::Edit),
                                true,
                                false,
                                cx,
                                Box::new(|this, cx| this.reopen_in_markup(cx)),
                            ))
                            .child(pill_btn(
                                "pin-copy",
                                SharedString::from(if compact { "" } else { "Copy" }),
                                Some(ActionGlyph::Copy),
                                false,
                                false,
                                cx,
                                Box::new(|this, cx| this.copy_pin(cx)),
                            ))
                            .child(pill_btn(
                                "pin-save",
                                SharedString::from(if compact { "" } else { "Save" }),
                                Some(ActionGlyph::Save),
                                false,
                                false,
                                cx,
                                Box::new(|this, cx| this.save_pin(cx)),
                            ))
                            .child(pill_btn(
                                "pin-opacity",
                                op_pct,
                                Some(ActionGlyph::Opacity),
                                false,
                                false,
                                cx,
                                Box::new(|this, cx| this.cycle_opacity(cx)),
                            ))
                            .child(div().w(px(1.0)).h(px(14.0)).mx(px(2.0)).bg(pal.border))
                            .child(
                                div()
                                    .id(zoom_key)
                                    .h(px(26.0))
                                    .px(px(6.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .bg(if zoom_hovered {
                                        pal.control_hover
                                    } else {
                                        hsla(0.0, 0.0, 0.0, 0.0)
                                    })
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if zoom_hovered {
                                        pal.text
                                    } else {
                                        pal.text_muted
                                    })
                                    .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                                        guard("pin zoom hover", || {
                                            if *is_hovered {
                                                this.hovered_control = Some(zkh.clone());
                                            } else if this.hovered_control.as_ref() == Some(&zkl) {
                                                this.hovered_control = None;
                                            }
                                            cx.notify();
                                        });
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            guard("pin zoom reset", || this.reset_zoom(cx));
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .child(zoom_label),
                            )
                            .child(pill_btn(
                                "pin-close",
                                SharedString::from(""),
                                Some(ActionGlyph::Close),
                                false,
                                true,
                                cx,
                                Box::new(|this, cx| this.close_pin(cx)),
                            )),
                    );
                root = root.child(bar);
            }

            if let Some(msg) = &self.status {
                root = root.child(
                    div()
                        .absolute()
                        .bottom(px(10.0))
                        .left(px(0.0))
                        .right(px(0.0))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(7.0))
                                .bg(pal.surface_elevated)
                                .border_1()
                                .border_color(pal.border_strong)
                                .text_size(px(11.5))
                                .text_color(pal.text)
                                .child(msg.clone()),
                        ),
                );
            }

            root
        })
    }
}

/// Opens the frameless always-on-top Pin window.
#[allow(clippy::too_many_arguments)]
pub fn open_pin_window(
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    png_bytes: Vec<u8>,
    width: i32,
    height: i32,
    initial_scale: f64,
    logical_size: (f32, f32),
    has_editable: bool,
    on_resize: Option<Arc<dyn Fn(i32, i32) + Send + Sync>>,
    on_opacity: Option<Arc<dyn Fn(u8) + Send + Sync>>,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    cx: &mut App,
) -> Result<OpenedPin, String> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(logical_size.0.max(240.0)), px(logical_size.1.max(160.0))),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(PIN_WINDOW_TITLE.into()),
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
                let mut v = PinView::new(
                    core,
                    look,
                    loaded,
                    png_bytes,
                    width,
                    height,
                    initial_scale,
                    has_editable,
                    on_resize,
                    on_opacity,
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
            window.on_window_should_close(cx, move |window, cx| {
                guard("pin close", || {
                    if let Some(v) = view_weak.upgrade() {
                        v.update(cx, |view, cx| view.will_close(window, cx));
                    }
                    if let Some(cb) = &close_cb {
                        cb(raw_hwnd);
                    }
                });
                true
            });
            view
        })
        .map_err(|e| format!("could not open pin window: {e}"))?;

    let view = handle
        .entity(cx)
        .map_err(|e| format!("pin view handle lost: {e}"))?;
    Ok(OpenedPin {
        window: handle.into(),
        view,
        hwnd: raw_hwnd,
    })
}
