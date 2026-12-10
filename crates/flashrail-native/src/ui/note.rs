//! Standalone native GPUI Notes / Scratchpad window (`Window::Note`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::commands::settings::fit;
use flashrail_core::notes::Note;
use flashrail_core::presenter::Look;
use gpui_kit::base::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::{
    canvas, div, hsla, point, prelude::*, px, size, AnyWindowHandle, App, Bounds, ClickEvent,
    ClipboardItem, Context, DisplayId, Entity, FocusHandle, Focusable, FontWeight, Hsla,
    KeystrokeEvent, PathBuilder, Render, Subscription, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowKind, WindowOptions,
};

use crate::ui::guard::{guard, polled};
use crate::ui::settings::tokens::{
    SettingsTokens, CAPTION_BUTTON_WIDTH, CONTROL_RADIUS, TITLEBAR_HEIGHT,
};
use crate::ui::theme::Typeface;

pub const NOTE_WINDOW_TITLE: &str = "FlashRail Note";
pub const NOTE_SIZE: (f64, f64) = (480.0, 420.0);
pub const NOTE_LEAST: (f64, f64) = (360.0, 280.0);
pub const AFTER_TYPING_MS: u64 = 700;
pub const WORK_ROOM: f64 = 0.90;
const COPIED_FEEDBACK_MS: u64 = 1400;
const DELETE_ARM_MS: u64 = 4000;
const RETRY_BACKOFF_MS: [u64; 3] = [2000, 5000, 10000];

pub type NoteFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Backend contract for the native Note window.
pub trait NoteBrain: Send + Sync + 'static {
    fn read_note(&self, id: String) -> NoteFuture<Result<Option<Note>, String>>;
    fn write_note(&self, id: String, text: String) -> NoteFuture<Result<Note, String>>;
    fn forget_note(&self, id: String) -> NoteFuture<Result<bool, String>>;
}

pub struct CoreNoteBrain(pub &'static flashrail_core::core::Core);

impl NoteBrain for CoreNoteBrain {
    fn read_note(&self, id: String) -> NoteFuture<Result<Option<Note>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::notes::note_read(core, id));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err("FlashRail is stopping".to_string()))
        })
    }

    fn write_note(&self, id: String, text: String) -> NoteFuture<Result<Note, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::notes::note_write(core, id, text));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err("FlashRail is stopping".to_string()))
        })
    }

    fn forget_note(&self, id: String) -> NoteFuture<Result<bool, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::notes::note_forget(core, id));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err("FlashRail is stopping".to_string()))
        })
    }
}

/// Deterministic in-memory [`NoteBrain`] for tests and screenshot harnesses.
#[derive(Default)]
pub struct FakeNoteBrain {
    notes: Mutex<std::collections::HashMap<String, Note>>,
    fail_reads: Mutex<Option<String>>,
    fail_writes: Mutex<bool>,
    hold_writes: Mutex<Option<async_channel::Receiver<()>>>,
    next_id: Mutex<u64>,
}

impl FakeNoteBrain {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, id: impl Into<String>, text: impl Into<String>) {
        let id = id.into();
        self.notes.lock().unwrap_or_else(|p| p.into_inner()).insert(
            id.clone(),
            Note {
                id,
                text: text.into(),
                created: 1,
                updated: 1,
            },
        );
    }

    pub fn set_fail_reads(&self, err: Option<String>) {
        *self.fail_reads.lock().unwrap_or_else(|p| p.into_inner()) = err;
    }

    pub fn set_fail_writes(&self, fail: bool) {
        *self.fail_writes.lock().unwrap_or_else(|p| p.into_inner()) = fail;
    }

    pub fn hold_next_write(&self) -> async_channel::Sender<()> {
        let (tx, rx) = async_channel::bounded(1);
        *self.hold_writes.lock().unwrap_or_else(|p| p.into_inner()) = Some(rx);
        tx
    }

    pub fn stored_text(&self, id: &str) -> Option<String> {
        self.notes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .map(|n| n.text.clone())
    }
}

impl NoteBrain for FakeNoteBrain {
    fn read_note(&self, id: String) -> NoteFuture<Result<Option<Note>, String>> {
        if let Some(err) = self
            .fail_reads
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            return Box::pin(std::future::ready(Err(err)));
        }
        let found = self
            .notes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id)
            .cloned();
        Box::pin(std::future::ready(Ok(found)))
    }

    fn write_note(&self, id: String, text: String) -> NoteFuture<Result<Note, String>> {
        let gate = self
            .hold_writes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if *self.fail_writes.lock().unwrap_or_else(|p| p.into_inner()) {
            return Box::pin(std::future::ready(Err("disk full".to_string())));
        }
        let assigned = if id.is_empty() {
            let mut n = self.next_id.lock().unwrap_or_else(|p| p.into_inner());
            *n += 1;
            format!("note-{}", *n)
        } else {
            id
        };
        let note = Note {
            id: assigned.clone(),
            text,
            created: 1,
            updated: 2,
        };
        if let Some(rx) = gate {
            let notes_ptr = self.notes.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let _ = notes_ptr;
            self.notes
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(assigned, note.clone());
            return Box::pin(async move {
                let _ = rx.recv().await;
                Ok(note)
            });
        }
        self.notes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(assigned, note.clone());
        Box::pin(std::future::ready(Ok(note)))
    }

    fn forget_note(&self, id: String) -> NoteFuture<Result<bool, String>> {
        let removed = self
            .notes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id)
            .is_some();
        Box::pin(std::future::ready(Ok(removed)))
    }
}

/// Detached final save work that outlives `NoteView` when closing or quitting.
pub struct DeferredNoteSave {
    brain: Arc<dyn NoteBrain>,
    id: String,
    text: Option<String>,
    in_flight_id: Option<async_channel::Receiver<String>>,
}

impl DeferredNoteSave {
    pub async fn run(self) {
        let mut target_id = self.id;
        if let Some(rx) = self.in_flight_id {
            if let Ok(resolved) = rx.recv().await {
                if !resolved.is_empty() {
                    target_id = resolved;
                }
            }
        }
        if let Some(text) = self.text {
            let _ = self.brain.write_note(target_id, text).await;
        }
    }
}

/// Honest persistence status for the active note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Saved,
    Saving,
    Unsaved,
    Failed,
}

impl Standing {
    pub fn label(self) -> &'static str {
        match self {
            Self::Saved => "Saved",
            Self::Saving => "Saving...",
            Self::Unsaved => "Not saved yet",
            Self::Failed => "Could not save. It will try again.",
        }
    }
}

/// Pure testable save state machine mirroring `src/lib/notes.ts`.
#[derive(Clone, Debug)]
pub struct NoteSaver {
    written: Option<String>,
    pending: Option<String>,
    in_flight: Option<String>,
    standing: Standing,
}

impl Default for NoteSaver {
    fn default() -> Self {
        Self::new()
    }
}

impl NoteSaver {
    pub fn new() -> Self {
        Self {
            written: None,
            pending: None,
            in_flight: None,
            standing: Standing::Saved,
        }
    }

    pub fn standing(&self) -> Standing {
        self.standing
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn opened(&mut self, text: &str) {
        self.written = Some(text.to_string());
        self.pending = None;
        self.in_flight = None;
        self.standing = Standing::Saved;
    }

    pub fn changed(&mut self, text: &str) {
        self.pending = Some(text.to_string());
        if self.written.as_deref() == Some(text) {
            self.standing = Standing::Saved;
        } else if self.in_flight.is_none() {
            self.standing = Standing::Unsaved;
        }
    }

    pub fn take_next_write(&mut self) -> Option<String> {
        if self.in_flight.is_some() {
            return None;
        }
        let next = self.pending.clone()?;
        if self.written.as_deref() == Some(next.as_str()) {
            self.pending = None;
            self.standing = Standing::Saved;
            return None;
        }
        self.in_flight = Some(next.clone());
        self.standing = Standing::Saving;
        Some(next)
    }

    pub fn finish_ok(&mut self, saved_text: &str) -> bool {
        let going = self.in_flight.take();
        self.written = Some(saved_text.to_string());
        if self.pending.as_deref() == going.as_deref() {
            self.pending = None;
            self.standing = Standing::Saved;
            false
        } else {
            self.standing = Standing::Unsaved;
            self.pending.is_some()
        }
    }

    pub fn finish_err(&mut self) {
        self.in_flight = None;
        self.standing = Standing::Failed;
    }

    pub fn has_pending(&self) -> bool {
        self.pending
            .as_deref()
            .is_some_and(|p| self.written.as_deref() != Some(p))
            || self.in_flight.is_some()
    }

    pub fn unsubmitted_text(&self) -> Option<String> {
        let pending = self.pending.as_deref()?;
        if self.in_flight.as_deref() == Some(pending) || self.written.as_deref() == Some(pending) {
            return None;
        }
        Some(pending.to_string())
    }

    pub fn stop(&mut self) {
        self.pending = None;
        self.in_flight = None;
    }
}

pub fn word_and_char_summary(text: &str) -> String {
    let words = text.split_whitespace().count();
    let chars = text.chars().count();
    let w_unit = if words == 1 { "word" } else { "words" };
    format!("{words} {w_unit} · {chars} chars")
}

#[derive(Clone, Copy)]
enum CaptionKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn caption_glyph(kind: CaptionKind, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 10.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut stroke = PathBuilder::stroke(unit * 1.1);
            match kind {
                CaptionKind::Minimize => {
                    stroke.move_to(at(0.5, 5.0));
                    stroke.line_to(at(9.5, 5.0));
                }
                CaptionKind::Maximize => {
                    stroke.move_to(at(1.0, 1.0));
                    stroke.line_to(at(9.0, 1.0));
                    stroke.line_to(at(9.0, 9.0));
                    stroke.line_to(at(1.0, 9.0));
                    stroke.close();
                }
                CaptionKind::Restore => {
                    stroke.move_to(at(1.0, 3.0));
                    stroke.line_to(at(7.0, 3.0));
                    stroke.line_to(at(7.0, 9.0));
                    stroke.line_to(at(1.0, 9.0));
                    stroke.close();
                    stroke.move_to(at(3.0, 3.0));
                    stroke.line_to(at(3.0, 1.0));
                    stroke.line_to(at(9.0, 1.0));
                    stroke.line_to(at(9.0, 7.0));
                    stroke.line_to(at(7.0, 7.0));
                }
                CaptionKind::Close => {
                    stroke.move_to(at(1.0, 1.0));
                    stroke.line_to(at(9.0, 9.0));
                    stroke.move_to(at(9.0, 1.0));
                    stroke.line_to(at(1.0, 9.0));
                }
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(10.0))
}

pub fn note_window_options(
    work: Option<(f64, f64)>,
    display_id: Option<DisplayId>,
    cx: &App,
) -> WindowOptions {
    let (w, h) = match work {
        Some((ww, wh)) => fit(NOTE_SIZE, (ww * WORK_ROOM, wh * WORK_ROOM), NOTE_LEAST),
        None => NOTE_SIZE,
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display_id,
            size(px(w as f32), px(h as f32)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(NOTE_WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::Normal,
        focus: true,
        show: false,
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        window_min_size: Some(size(px(NOTE_LEAST.0 as f32), px(NOTE_LEAST.1 as f32))),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

pub struct NoteView {
    brain: Arc<dyn NoteBrain>,
    window_handle: AnyWindowHandle,
    look: Look,
    face: Typeface,
    frosted: bool,
    tokens: SettingsTokens,
    focus_handle: FocusHandle,
    editor: Entity<TextareaState>,
    _editor_sub: Subscription,
    _key_sub: Option<Subscription>,
    id: String,
    missing: bool,
    load_error: Option<String>,
    retry_target: Option<String>,
    save_error: Option<String>,
    retry_attempt: u8,
    retry_gen: u64,
    saver: NoteSaver,
    in_flight_done: Option<async_channel::Receiver<String>>,
    session_gen: u64,
    debounce_gen: u64,
    load_gen: u64,
    copied_until: Option<u64>,
    copied_gen: u64,
    delete_armed: Option<u64>,
    delete_gen: u64,
    pending_open: Option<String>,
    suppress_change: bool,
    hovered_btn: Option<&'static str>,
    closed: bool,
    on_closed: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Focusable for NoteView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl NoteView {
    pub fn new(
        brain: Arc<dyn NoteBrain>,
        initial_id: String,
        look: Look,
        face: Typeface,
        frosted: bool,
        on_closed: Option<Arc<dyn Fn() + Send + Sync>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tokens = SettingsTokens::of(&look, frosted);
        let focus_handle = cx.focus_handle();
        let window_handle = window.window_handle();
        let editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .placeholder("Write something.")
        });
        let editor_sub = cx.subscribe_in(
            &editor,
            window,
            |view: &mut NoteView, field, event: &InputEvent, _, cx| {
                guard("note editor event", || match event {
                    InputEvent::Change => {
                        if view.suppress_change || view.load_error.is_some() {
                            return;
                        }
                        let text = field.read(cx).value().to_string();
                        view.on_text_changed(text, cx);
                    }
                    InputEvent::Blur => {
                        view.delete_armed = None;
                        if view.load_error.is_none() {
                            view.flush_now(cx);
                        }
                        cx.notify();
                    }
                    _ => {}
                })
            },
        );

        let mut view = Self {
            brain,
            window_handle,
            look,
            face,
            frosted,
            tokens,
            focus_handle,
            editor,
            _editor_sub: editor_sub,
            _key_sub: None,
            id: String::new(),
            missing: false,
            load_error: None,
            retry_target: None,
            save_error: None,
            retry_attempt: 0,
            retry_gen: 0,
            saver: NoteSaver::new(),
            in_flight_done: None,
            session_gen: 0,
            debounce_gen: 0,
            load_gen: 0,
            copied_until: None,
            copied_gen: 0,
            delete_armed: None,
            delete_gen: 0,
            pending_open: None,
            suppress_change: false,
            hovered_btn: None,
            closed: false,
            on_closed,
        };
        view.open_note(initial_id, window, cx);
        view
    }

    pub fn install_key_interceptor(&mut self, mine_hwnd: isize, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let sub = cx.intercept_keystrokes(move |event: &KeystrokeEvent, window, cx| {
            guard("note key interceptor", || {
                if mine_hwnd == 0 || crate::ui::hwnd_of(window) != Some(mine_hwnd) {
                    return;
                }
                let m = &event.keystroke.modifiers;
                if !m.control || m.alt || m.shift || m.platform {
                    return;
                }
                let key = event.keystroke.key.as_str();
                if key == "s" {
                    let _ = weak.update(cx, |view, cx| {
                        if view.load_error.is_none() {
                            view.flush_now(cx);
                        }
                    });
                    cx.stop_propagation();
                } else if key == "w" {
                    let deferred = weak
                        .update(cx, |view, cx| view.will_close_with_save(cx))
                        .ok()
                        .flatten();
                    if let Some(save) = deferred {
                        cx.background_executor()
                            .spawn(async move {
                                save.run().await;
                            })
                            .detach();
                    }
                    window.remove_window();
                    cx.stop_propagation();
                }
            })
        });
        self._key_sub = Some(sub);
    }

    pub fn new_preview(
        id: String,
        text: String,
        standing: Standing,
        missing: bool,
        look: Look,
        face: Typeface,
        frosted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fake = Arc::new(FakeNoteBrain::new());
        if !id.is_empty() && !missing {
            fake.insert(id.clone(), text.clone());
        }
        let mut view = Self::new(fake, String::new(), look, face, frosted, None, window, cx);
        view.load_gen += 1;
        view.id = id;
        view.missing = missing;
        view.suppress_change = true;
        view.editor.update(cx, |ed, cx| {
            ed.set_value(text.clone(), window, cx);
        });
        view.suppress_change = false;
        view.saver.opened(&text);
        match standing {
            Standing::Saved => {}
            Standing::Unsaved => view.saver.changed(&format!("{text} ")),
            Standing::Saving => {
                view.saver.changed(&format!("{text} "));
                let _ = view.saver.take_next_write();
            }
            Standing::Failed => {
                view.saver.changed(&format!("{text} "));
                let _ = view.saver.take_next_write();
                view.saver.finish_err();
            }
        }
        view
    }

    pub fn standing(&self) -> Standing {
        self.saver.standing()
    }

    pub fn theme(&self) -> flashrail_core::preferences::Theme {
        self.look.theme
    }

    pub fn note_id(&self) -> &str {
        &self.id
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn is_delete_armed(&self) -> bool {
        self.delete_armed.is_some()
    }

    pub fn current_text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    pub fn set_editor_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.suppress_change = true;
        self.editor.update(cx, |ed, cx| {
            ed.set_value(text.to_string(), window, cx);
        });
        self.suppress_change = false;
        self.on_text_changed(text.to_string(), cx);
    }

    pub fn trigger_delete_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_delete_click(window, cx);
    }

    pub fn apply_look(&mut self, look: Look, face: Typeface, frosted: bool, cx: &mut Context<Self>) {
        self.look = look;
        self.face = face;
        self.frosted = frosted;
        self.tokens = SettingsTokens::of(&self.look, frosted);
        cx.notify();
    }

    pub fn open_note(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_armed = None;
        if self.load_error.is_none() && self.saver.has_pending() {
            self.pending_open = Some(id);
            self.flush_now_in(Some(window), cx);
            return;
        }
        self.load_note_now(id, Some(window), cx);
    }

    fn load_note_now(&mut self, id: String, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.pending_open = None;
        self.debounce_gen += 1;
        self.retry_gen += 1;
        self.retry_attempt = 0;
        self.session_gen += 1;
        self.load_gen += 1;
        self.delete_armed = None;
        self.save_error = None;
        self.in_flight_done = None;
        let gen = self.load_gen;
        let handle = self.window_handle;
        if id.is_empty() {
            self.id.clear();
            self.missing = false;
            self.load_error = None;
            self.retry_target = None;
            self.saver.opened("");
            self.suppress_change = true;
            if let Some(window) = window {
                self.editor.update(cx, |ed, cx| {
                    ed.set_value("", window, cx);
                    ed.focus(window, cx);
                });
            } else {
                let editor = self.editor.clone();
                let _ = handle.update(cx, |_, window, cx| {
                    editor.update(cx, |ed, cx| {
                        ed.set_value("", window, cx);
                        ed.focus(window, cx);
                    });
                });
            }
            self.suppress_change = false;
            cx.notify();
            return;
        }

        let target_id = id.clone();
        let fut = self.brain.read_note(id);
        cx.spawn(async move |view, cx| {
            polled("note read", async move {
                let result = fut.await;
                let _ = view.update(cx, |view, cx| {
                    if view.load_gen != gen {
                        return;
                    }
                    match result {
                        Ok(Some(note)) => {
                            view.id = note.id;
                            view.missing = false;
                            view.load_error = None;
                            view.retry_target = None;
                            view.saver.opened(&note.text);
                            let editor = view.editor.clone();
                            let h = view.window_handle;
                            view.suppress_change = true;
                            let _ = h.update(cx, |_, window, cx| {
                                editor.update(cx, |ed, cx| {
                                    ed.set_value(note.text, window, cx);
                                    ed.focus(window, cx);
                                });
                            });
                            view.suppress_change = false;
                        }
                        Ok(None) => {
                            view.id.clear();
                            view.missing = true;
                            view.load_error = None;
                            view.retry_target = None;
                            view.saver.opened("");
                            let editor = view.editor.clone();
                            let h = view.window_handle;
                            view.suppress_change = true;
                            let _ = h.update(cx, |_, window, cx| {
                                editor.update(cx, |ed, cx| {
                                    ed.set_value("", window, cx);
                                    ed.focus(window, cx);
                                });
                            });
                            view.suppress_change = false;
                        }
                        Err(err) => {
                            view.id.clear();
                            view.missing = false;
                            view.load_error = Some(err);
                            view.retry_target = Some(target_id);
                            view.saver.stop();
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn on_text_changed(&mut self, text: String, cx: &mut Context<Self>) {
        self.missing = false;
        self.save_error = None;
        self.delete_armed = None;
        self.retry_gen += 1;
        self.retry_attempt = 0;
        self.saver.changed(&text);
        self.debounce_gen += 1;
        let gen = self.debounce_gen;
        cx.notify();
        cx.spawn(async move |view, cx| {
            polled("note save debounce", async move {
                cx.background_executor()
                    .timer(Duration::from_millis(AFTER_TYPING_MS))
                    .await;
                let _ = view.update(cx, |view, cx| {
                    if view.debounce_gen == gen && !view.closed {
                        view.flush_now(cx);
                    }
                });
            })
            .await
        })
        .detach();
    }

    pub fn flush_now(&mut self, cx: &mut Context<Self>) {
        self.flush_now_in(None, cx);
    }

    fn flush_now_in(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.closed || self.load_error.is_some() {
            return;
        }
        self.debounce_gen += 1;
        self.retry_gen += 1;
        let Some(going) = self.saver.take_next_write() else {
            if !self.saver.has_pending() {
                if let Some(next_id) = self.pending_open.take() {
                    self.load_note_now(next_id, window, cx);
                }
            }
            cx.notify();
            return;
        };
        let id = self.id.clone();
        let session = self.session_gen;
        let (done_tx, done_rx) = async_channel::bounded::<String>(1);
        self.in_flight_done = Some(done_rx);
        let fut = self.brain.write_note(id, going);
        cx.notify();
        cx.spawn(async move |view, cx| {
            polled("note write", async move {
                let res = fut.await;
                let resolved_id = res.as_ref().map(|n| n.id.clone()).unwrap_or_default();
                let _ = done_tx.try_send(resolved_id);
                let _ = view.update(cx, |view, cx| {
                    if view.session_gen != session {
                        return;
                    }
                    view.in_flight_done = None;
                    match res {
                        Ok(saved) => {
                            view.id = saved.id;
                            view.save_error = None;
                            view.retry_attempt = 0;
                            let more = view.saver.finish_ok(&saved.text);
                            if more {
                                view.flush_now(cx);
                                return;
                            }
                            if let Some(next_id) = view.pending_open.take() {
                                view.load_note_now(next_id, None, cx);
                            }
                        }
                        Err(err) => {
                            view.save_error = Some(err);
                            view.saver.finish_err();
                            view.schedule_retry(cx);
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn schedule_retry(&mut self, cx: &mut Context<Self>) {
        let idx = usize::from(self.retry_attempt).min(RETRY_BACKOFF_MS.len() - 1);
        if (self.retry_attempt as usize) < RETRY_BACKOFF_MS.len() {
            self.retry_attempt = self.retry_attempt.saturating_add(1);
        }
        let delay = Duration::from_millis(RETRY_BACKOFF_MS[idx]);
        self.retry_gen += 1;
        let gen = self.retry_gen;
        cx.spawn(async move |view, cx| {
            polled("note save retry", async move {
                cx.background_executor().timer(delay).await;
                let _ = view.update(cx, |view, cx| {
                    if view.retry_gen == gen
                        && !view.closed
                        && view.saver.standing() == Standing::Failed
                    {
                        view.flush_now(cx);
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// Idempotent close hook: notifies shell once and returns any detached final save to await.
    pub fn will_close_with_save(&mut self, cx: &mut Context<Self>) -> Option<DeferredNoteSave> {
        if self.closed {
            return None;
        }
        self.closed = true;
        self.session_gen += 1;
        self.debounce_gen += 1;
        self.retry_gen += 1;
        if let Some(cb) = self.on_closed.take() {
            cb();
        }
        if self.load_error.is_some() {
            return None;
        }
        let text_now = self.editor.read(cx).value().to_string();
        if self.saver.has_pending() {
            self.saver.changed(&text_now);
        }
        let in_flight_id = self.in_flight_done.take();
        let unsubmitted = self.saver.unsubmitted_text();
        if in_flight_id.is_none() && unsubmitted.is_none() {
            return None;
        }
        Some(DeferredNoteSave {
            brain: self.brain.clone(),
            id: self.id.clone(),
            text: unsubmitted,
            in_flight_id,
        })
    }

    fn handle_delete_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.id.is_empty() {
            return;
        }
        if self.delete_armed.is_none() {
            self.delete_gen += 1;
            let gen = self.delete_gen;
            self.delete_armed = Some(gen);
            cx.notify();
            cx.spawn(async move |view, cx| {
                polled("note delete disarm", async move {
                    cx.background_executor()
                        .timer(Duration::from_millis(DELETE_ARM_MS))
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        if view.delete_armed == Some(gen) {
                            view.delete_armed = None;
                            cx.notify();
                        }
                    });
                })
                .await
            })
            .detach();
            return;
        }

        self.delete_armed = None;
        self.debounce_gen += 1;
        self.retry_gen += 1;
        self.session_gen += 1;
        self.saver.stop();
        let pending_write = self.in_flight_done.take();
        let target = std::mem::take(&mut self.id);
        self.missing = false;
        self.save_error = None;
        self.suppress_change = true;
        self.editor.update(cx, |ed, cx| {
            ed.set_value("", window, cx);
            ed.focus(window, cx);
        });
        self.suppress_change = false;
        self.saver.opened("");
        cx.notify();
        let session = self.session_gen;
        let brain = self.brain.clone();
        cx.spawn(async move |view, cx| {
            polled("note forget", async move {
                if let Some(rx) = pending_write {
                    let _ = rx.recv().await;
                }
                if let Err(err) = brain.forget_note(target).await {
                    let _ = view.update(cx, |view, cx| {
                        if view.session_gen == session {
                            view.save_error = Some(format!("Could not delete note: {err}"));
                            cx.notify();
                        }
                    });
                }
            })
            .await
        })
        .detach();
    }

    fn copy_note(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value().to_string();
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied_gen += 1;
        let gen = self.copied_gen;
        self.copied_until = Some(gen);
        cx.notify();
        cx.spawn(async move |view, cx| {
            polled("note copied feedback", async move {
                cx.background_executor()
                    .timer(Duration::from_millis(COPIED_FEEDBACK_MS))
                    .await;
                let _ = view.update(cx, |view, cx| {
                    if view.copied_until == Some(gen) {
                        view.copied_until = None;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }
}

impl Render for NoteView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("render note window", || {
            let t = self.tokens;
            let maximized = window.is_maximized();
            let text_now = self.editor.read(cx).value().to_string();
            let stats = word_and_char_summary(&text_now);
            let standing = self.saver.standing();
            let standing_text = if let Some(err) = &self.load_error {
                format!("Could not open note: {err}")
            } else if let Some(err) = &self.save_error {
                if standing == Standing::Failed {
                    format!("Could not save ({err}). Retrying...")
                } else {
                    err.clone()
                }
            } else if self.missing {
                "That note is gone. What you type here will be a new one.".to_string()
            } else {
                standing.label().to_string()
            };
            let standing_is_err = self.load_error.is_some()
                || standing == Standing::Failed
                || self.save_error.is_some();
            let standing_color = if standing_is_err {
                t.danger_text
            } else {
                t.text_muted
            };
            let can_delete = !self.id.is_empty() && self.load_error.is_none();
            let can_copy = !text_now.is_empty() && self.load_error.is_none();
            let copied = self.copied_until.is_some();
            let delete_armed = self.delete_armed.is_some();
            let show_retry = self.load_error.is_some() || standing == Standing::Failed;

            let caption_hover = if t.light {
                hsla(0.0, 0.0, 0.0, 0.06)
            } else {
                hsla(0.0, 0.0, 1.0, 0.08)
            };
            let close_hover = hsla(0.0, 0.72, 0.48, 1.0);
            let close_hover_fg = hsla(0.0, 0.0, 1.0, 1.0);
            let min_hov = self.hovered_btn == Some("min");
            let max_hov = self.hovered_btn == Some("max");
            let close_hov = self.hovered_btn == Some("close");
            let copy_hov = self.hovered_btn == Some("copy");
            let retry_hov = self.hovered_btn == Some("retry");
            let del_hov = self.hovered_btn == Some("delete");

            let titlebar = div()
                .flex_none()
                .h(px(TITLEBAR_HEIGHT))
                .w_full()
                .bg(t.window_bg)
                .border_b_1()
                .border_color(t.row_hairline)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .window_control_area(WindowControlArea::Drag)
                        .flex_1()
                        .h_full()
                        .px(px(16.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child("Note"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.text_muted)
                                .child(stats),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .h_full()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .id("note-min")
                                .w(px(CAPTION_BUTTON_WIDTH))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(min_hov, |s| s.bg(caption_hover))
                                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                    guard("hover note min", || {
                                        if *over {
                                            view.hovered_btn = Some("min");
                                        } else if view.hovered_btn == Some("min") {
                                            view.hovered_btn = None;
                                        }
                                        cx.notify();
                                    })
                                }))
                                .on_click(|_, window, _| {
                                    guard("note minimize", || window.minimize_window())
                                })
                                .child(caption_glyph(CaptionKind::Minimize, t.text_secondary)),
                        )
                        .child(
                            div()
                                .id("note-max")
                                .w(px(CAPTION_BUTTON_WIDTH))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(max_hov, |s| s.bg(caption_hover))
                                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                    guard("hover note max", || {
                                        if *over {
                                            view.hovered_btn = Some("max");
                                        } else if view.hovered_btn == Some("max") {
                                            view.hovered_btn = None;
                                        }
                                        cx.notify();
                                    })
                                }))
                                .on_click(|_, window, _| {
                                    guard("note zoom", || window.zoom_window())
                                })
                                .child(caption_glyph(
                                    if maximized {
                                        CaptionKind::Restore
                                    } else {
                                        CaptionKind::Maximize
                                    },
                                    t.text_secondary,
                                )),
                        )
                        .child(
                            div()
                                .id("note-close")
                                .w(px(CAPTION_BUTTON_WIDTH))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(close_hov, |s| s.bg(close_hover))
                                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                    guard("hover note close", || {
                                        if *over {
                                            view.hovered_btn = Some("close");
                                        } else if view.hovered_btn == Some("close") {
                                            view.hovered_btn = None;
                                        }
                                        cx.notify();
                                    })
                                }))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    guard("note close", || {
                                        if let Some(save) = view.will_close_with_save(cx) {
                                            cx.background_executor()
                                                .spawn(async move {
                                                    save.run().await;
                                                })
                                                .detach();
                                        }
                                        window.remove_window();
                                    })
                                }))
                                .child(caption_glyph(
                                    CaptionKind::Close,
                                    if close_hov {
                                        close_hover_fg
                                    } else {
                                        t.text_secondary
                                    },
                                )),
                        ),
                );

            let footer = div()
                .flex_none()
                .h(px(40.0))
                .w_full()
                .px(px(16.0))
                .bg(t.window_bg)
                .border_t_1()
                .border_color(t.row_hairline)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(standing_color)
                        .truncate()
                        .child(standing_text),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .when(show_retry, |bar| {
                            bar.child(
                                div()
                                    .id("note-retry")
                                    .h(px(24.0))
                                    .px(px(10.0))
                                    .rounded(px(CONTROL_RADIUS))
                                    .bg(if retry_hov {
                                        t.control_hover
                                    } else {
                                        t.control_bg
                                    })
                                    .border_1()
                                    .border_color(t.control_border)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .cursor_pointer()
                                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                        guard("hover note retry", || {
                                            if *over {
                                                view.hovered_btn = Some("retry");
                                            } else if view.hovered_btn == Some("retry") {
                                                view.hovered_btn = None;
                                            }
                                            cx.notify();
                                        })
                                    }))
                                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                        guard("note retry", || {
                                            if let Some(target) = view.retry_target.clone() {
                                                view.load_note_now(target, Some(window), cx);
                                            } else {
                                                view.flush_now(cx);
                                            }
                                        })
                                    }))
                                    .child("Retry"),
                            )
                        })
                        .child(
                            div()
                                .id("note-copy")
                                .h(px(24.0))
                                .px(px(10.0))
                                .rounded(px(CONTROL_RADIUS))
                                .bg(if can_copy && copy_hov {
                                    t.control_hover
                                } else {
                                    t.control_bg
                                })
                                .border_1()
                                .border_color(t.control_border)
                                .flex()
                                .items_center()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if !can_copy {
                                    t.text_muted.opacity(0.45)
                                } else if copy_hov {
                                    t.text_primary
                                } else {
                                    t.text_secondary
                                })
                                .when(can_copy, |el| {
                                    el.cursor_pointer()
                                        .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                            guard("hover note copy", || {
                                                if *over {
                                                    view.hovered_btn = Some("copy");
                                                } else if view.hovered_btn == Some("copy") {
                                                    view.hovered_btn = None;
                                                }
                                                cx.notify();
                                            })
                                        }))
                                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                            guard("note copy", || view.copy_note(cx))
                                        }))
                                })
                                .child(if copied { "Copied" } else { "Copy" }),
                        )
                        .child(
                            div()
                                .id("note-delete")
                                .h(px(24.0))
                                .px(px(10.0))
                                .rounded(px(CONTROL_RADIUS))
                                .bg(if delete_armed || (can_delete && del_hov) {
                                    t.danger_fill
                                } else {
                                    t.control_bg
                                })
                                .border_1()
                                .border_color(if delete_armed || (can_delete && del_hov) {
                                    t.danger_border
                                } else {
                                    t.control_border
                                })
                                .flex()
                                .items_center()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if can_delete {
                                    t.danger_text
                                } else {
                                    t.danger_text.opacity(0.35)
                                })
                                .when(can_delete, |el| {
                                    el.cursor_pointer()
                                        .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                            guard("hover note delete", || {
                                                if *over {
                                                    view.hovered_btn = Some("delete");
                                                } else if view.hovered_btn == Some("delete") {
                                                    view.hovered_btn = None;
                                                }
                                                cx.notify();
                                            })
                                        }))
                                        .on_click(cx.listener(
                                            |view, _: &ClickEvent, window, cx| {
                                                guard("note delete", || {
                                                    view.handle_delete_click(window, cx)
                                                })
                                            },
                                        ))
                                })
                                .child(if delete_armed { "Delete note?" } else { "Delete" }),
                        ),
                );

            let body = if let Some(err) = &self.load_error {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(16.0))
                    .py(px(20.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.danger_text)
                            .child("Could not load this note"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.text_muted)
                            .child(err.clone()),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(16.0))
                    .py(px(14.0))
                    .text_size(px(13.5))
                    .line_height(px(22.0))
                    .text_color(t.text_primary)
                    .child(Textarea::new(&self.editor))
                    .into_any_element()
            };

            div()
                .track_focus(&self.focus_handle)
                .size_full()
                .bg(t.canvas_bg)
                .text_color(t.text_primary)
                .font_family(self.face.display.clone())
                .flex()
                .flex_col()
                .child(titlebar)
                .child(body)
                .child(footer)
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_saver_skips_untouched_note_and_retains_text_on_failure() {
        let mut s = NoteSaver::new();
        s.opened("hello");
        assert_eq!(s.standing(), Standing::Saved);
        assert!(s.take_next_write().is_none());

        s.changed("hello world");
        assert_eq!(s.standing(), Standing::Unsaved);
        let going = s.take_next_write().expect("write scheduled");
        assert_eq!(going, "hello world");
        assert_eq!(s.standing(), Standing::Saving);
        assert!(s.take_next_write().is_none());

        s.finish_err();
        assert_eq!(s.standing(), Standing::Failed);
        assert!(s.has_pending());

        let retry = s.take_next_write().expect("retry carries full text");
        assert_eq!(retry, "hello world");
        s.changed("hello world!");
        assert!(s.finish_ok("hello world"));
        assert_eq!(s.standing(), Standing::Unsaved);

        let final_write = s.take_next_write().expect("follow-up write");
        assert_eq!(final_write, "hello world!");
        assert!(!s.finish_ok("hello world!"));
        assert_eq!(s.standing(), Standing::Saved);
    }

    #[test]
    fn word_and_char_summary_handles_singular_and_plural() {
        assert_eq!(word_and_char_summary(""), "0 words · 0 chars");
        assert_eq!(word_and_char_summary("hello"), "1 word · 5 chars");
        assert_eq!(
            word_and_char_summary("one two\nthree"),
            "3 words · 13 chars"
        );
    }
}
