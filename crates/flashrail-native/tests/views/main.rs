//! The launcher's view in a window on GPUI's test platform, over a brain that records every call
//! and answers from what the case told it.
//!
//! Nothing here reaches a screen, the keyboard or the foreground: the window is GPUI's test
//! window, keys are GPUI's simulated keystrokes read from GPUI's own fields, and the brain is
//! `FakeBrain`. What needs a real window (focus, the foreground, Windows' keyboard state) is the
//! real-window suite's.

mod announce;
mod answer;
mod capture_aux;
mod capture_overlay;
mod chat_setup;
mod chip;
mod compact;
mod composer;
mod elsewhere;
mod footer;
mod hint;
mod history;
mod ime;
mod journey;
mod list;
mod look;
mod motion;
mod narrow;
mod not_drawn;
mod order;
mod panel;
mod pointer;
mod preview;
mod question;
mod rail;
mod route;
mod scrollbar;
mod settings_advanced_panels;
mod settings_ai;
mod settings_core_panels;
mod settings_notice;
mod settings_productivity_panels;
mod settings_shell;
mod settings_welcome;
mod tab;
mod wave1;
mod wave2;
mod wave3;
mod wave4a;
mod wave4b;
mod wave4c;
mod wave4d;
mod wave5;
mod widgets_playing;
mod widgets_row;

use std::sync::Arc;

use flashrail_core::launcher::rows::Row;
use flashrail_core::preferences::Theme;
use flashrail_native::shell::{Command, Receiver};
use flashrail_native::ui::brain::{Brain, BrainCall, FakeBrain};
use flashrail_native::ui::launcher::{gpui_key_input, LauncherView};
use gpui::{Entity, TestAppContext, VisualTestContext};

/// A launcher view in a test window, summoned, with its keys read and its first search answered.
pub struct Launcher<'a> {
    pub view: Entity<LauncherView>,
    pub cx: &'a mut VisualTestContext,
    pub brain: Arc<FakeBrain>,
    pub receive: Receiver,
}

/// Opens the launcher's view over `brain`, which answers every search with `rows`.
pub fn open(cx: &mut TestAppContext, rows: Vec<Row>) -> Launcher<'_> {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(rows);
    open_over(cx, brain)
}

/// Opens the launcher's view over `brain`, summoned, its first search and its keys answered.
pub fn open_over(cx: &mut TestAppContext, brain: Arc<FakeBrain>) -> Launcher<'_> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let look = flashrail_core::presenter::Look::of(
            &flashrail_core::preferences::Appearance::default(),
        );
        flashrail_native::ui::theme::apply(look, Default::default(), cx);
    });
    let (send, receive) = flashrail_native::shell::queue();
    let asked: Arc<dyn Brain> = brain.clone();
    let colours = flashrail_native::ui::theme::row_colours(Theme::Frost, 1.0);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = LauncherView::new(colours, asked, send, window, cx);
        view.read_keys_with(gpui_key_input);
        view
    });
    cx.update(|window, cx| {
        flashrail_native::ui::intercept_keys(&view, |_| true, cx);
        view.update(cx, |view, cx| view.summoned(window, cx));
    });
    // The pointer is over the window, as it is for somebody using it: GPUI's test window is
    // never hovered unless told.
    cx.simulate_window_hover(true);
    cx.run_until_parked();
    Launcher {
        view,
        cx,
        brain,
        receive,
    }
}

impl Launcher<'_> {
    /// Types `text` as keystrokes, each answered before the next.
    pub fn typed(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    /// Presses `keys`, GPUI's names separated by spaces (`down`, `alt-down`, `enter`).
    pub fn pressed(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
    }

    /// The text in the field.
    pub fn query(&mut self) -> String {
        self.view.read_with(self.cx, |view, cx| view.query(cx))
    }

    /// The index of the selected row.
    pub fn selected(&mut self) -> usize {
        self.view.read_with(self.cx, |view, _| view.rows().1)
    }

    /// The ids of the rows on screen, in order.
    pub fn ids(&mut self) -> Vec<String> {
        self.view.read_with(self.cx, |view, _| {
            view.rows().0.iter().map(|row| row.id.clone()).collect()
        })
    }

    /// The solid fills painted into exactly the bounds of the element the selector names, in
    /// the order they were painted (the last is on top), from the scene the last frame drew.
    /// What was drawn, not what the view meant to draw.
    pub fn painted_fills(&mut self, selector: &'static str) -> Vec<gpui::Hsla> {
        let Some(bounds) = self.cx.debug_bounds(selector) else {
            return Vec::new();
        };
        self.cx.update(|window, _| {
            let scale = window.scale_factor();
            let near = |a: f32, b: f32| (a - b * scale).abs() < 1.0;
            let quads = window.painted_quads();
            let hits: Vec<gpui::Hsla> = quads
                .iter()
                .filter(|quad| {
                    near(quad.bounds.origin.x.0, f32::from(bounds.origin.x))
                        && near(quad.bounds.origin.y.0, f32::from(bounds.origin.y))
                        && near(quad.bounds.size.width.0, f32::from(bounds.size.width))
                        && near(quad.bounds.size.height.0, f32::from(bounds.size.height))
                })
                .filter_map(|quad| quad.background.as_solid())
                .collect();
            if hits.is_empty() {
                let same_size: Vec<String> = quads
                    .iter()
                    .filter(|quad| near(quad.bounds.size.width.0, f32::from(bounds.size.width)))
                    .map(|quad| format!("{:?}", quad.bounds))
                    .collect();
                println!(
                    "painted_fills({selector}): no quad at {bounds:?} (scale {scale}); same width: {same_size:?}"
                );
            }
            hits
        })
    }

    /// Every call the brain saw.
    pub fn calls(&self) -> Vec<BrainCall> {
        self.brain.calls()
    }

    /// What the view asked the shell for, in order, since the last time this was read.
    pub fn commands(&self) -> Vec<Command> {
        let mut seen = Vec::new();
        while let Ok(command) = self.receive.try_recv() {
            seen.push(command);
        }
        seen
    }
}

/// A row of `mode` titled `title`, whose id is `<mode>:<title>`, from `source`, `kind`, filed
/// under its kind's heading and lettered.
pub fn row(mode: &str, title: &str, source: &str, kind: &str) -> Row {
    Row {
        id: format!("{mode}:{title}"),
        title: title.to_string(),
        source: source.to_string(),
        kind: kind.to_string(),
        mode: mode.to_string(),
        subtitle: source.to_string(),
        target: title.to_string(),
        group: flashrail_core::launcher::rows::group(None, mode, kind),
        icon: flashrail_core::launcher::marks::Icon::Letter(
            flashrail_core::launcher::marks::letter(title),
        ),
        ..Row::default()
    }
}
