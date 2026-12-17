//! A notice in Settings is a quiet well: a neutral surface of its own, a Phosphor glyph that says
//! what kind of notice it is, and words in the theme's inks. No bar runs down its side and nothing
//! in it is painted in a colour of its own, in the dark theme or the light one: the Scripts page's
//! note, the one band above a page that holds a failed save and the troubles with their ways to
//! the page that fixes each, and the failed save the welcome shows.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::status::Trouble;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::FakeSettingsBrain;
use flashrail_native::ui::settings::onboarding;
use flashrail_native::ui::settings::search::PanelId;
use flashrail_native::ui::settings::{intercept_settings_keys, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{px, size, Bounds, Entity, Hsla, Pixels, TestAppContext, VisualTestContext};

struct Page<'a> {
    view: Entity<SettingsView>,
    cx: &'a mut VisualTestContext,
}

/// A quad drawn inside a notice, in logical pixels, with its fill and the colour of its edges
/// when it has edges.
struct Drawn {
    at: Bounds<f32>,
    fill: Option<Hsla>,
    edge: Option<Hsla>,
}

/// The Scripts page in `theme_choice`, after a save that failed, with one trouble standing.
fn the_scripts_page_after_a_failed_save(cx: &mut TestAppContext, theme_choice: Theme) -> Page<'_> {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.set_troubles(vec![Trouble {
        id: "dictation-hook".into(),
        message: "The dictation shortcut could not be armed.".into(),
        section: Some("dictation".into()),
    }]);
    brain.with_state(|s| {
        s.prefs.appearance.theme = theme_choice;
        s.save_error = Some("the disk is full".into());
    });
    let look = Look::of(&Appearance {
        theme: theme_choice,
        ..Appearance::default()
    });
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(look, Loaded::default(), cx);
    });
    let face = theme::typeface(look.font, Loaded::default());
    let theirs = brain.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SettingsView::new(theirs, look, face, true, window, cx);
        view.read_keys_with(gpui_key_input);
        view
    });
    cx.update(|_, cx| intercept_settings_keys(&view, |_| true, cx));
    cx.simulate_resize(size(px(1240.0), px(840.0)));
    cx.run_until_parked();

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.select_panel(PanelId::Scripts, None, window, cx);
            view.update_prefs(|p| p.general.notes = !p.general.notes, cx);
        })
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(1500));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    Page { view, cx }
}

impl Page<'_> {
    /// Every quad the last frame painted wholly inside `at`.
    fn drawn_inside(&mut self, at: Bounds<Pixels>) -> Vec<Drawn> {
        self.cx.update(|window, _| {
            let scale = window.scale_factor();
            let (left, top) = (f32::from(at.origin.x), f32::from(at.origin.y));
            let (right, bottom) = (
                left + f32::from(at.size.width),
                top + f32::from(at.size.height),
            );
            window
                .painted_quads()
                .iter()
                .filter_map(|quad| {
                    let b = quad.bounds;
                    let drawn = Bounds {
                        origin: gpui::point(b.origin.x.0 / scale, b.origin.y.0 / scale),
                        size: gpui::size(b.size.width.0 / scale, b.size.height.0 / scale),
                    };
                    let inside = drawn.origin.x >= left - 0.5
                        && drawn.origin.y >= top - 0.5
                        && drawn.origin.x + drawn.size.width <= right + 0.5
                        && drawn.origin.y + drawn.size.height <= bottom + 0.5;
                    if !inside {
                        return None;
                    }
                    let fill = quad.background.as_solid().filter(|c| c.a > 0.0);
                    let w = quad.border_widths;
                    let edged = [w.top.0, w.right.0, w.bottom.0, w.left.0]
                        .iter()
                        .any(|width| *width > 0.0);
                    let edge = (edged && quad.border_color.a > 0.0).then_some(quad.border_color);
                    Some(Drawn {
                        at: drawn,
                        fill,
                        edge,
                    })
                })
                .collect()
        })
    }

    /// What is wrong with how the notice `notice` was drawn, each said once.
    fn faults(&mut self, notice: &'static str, glyph: &'static str, what: &str) -> Vec<String> {
        let Some(at) = self.cx.debug_bounds(notice) else {
            return vec![format!("{what} is not drawn")];
        };
        let (width, height) = (f32::from(at.size.width), f32::from(at.size.height));
        let drawn = self.drawn_inside(at);
        let mut faults = Vec::new();

        for quad in &drawn {
            if quad.at.size.width <= 4.0 && quad.at.size.height >= height * 0.5 {
                faults.push(format!(
                    "a bar {:.1} px wide runs down the side of {what} at {:?}",
                    quad.at.size.width, quad.at.origin,
                ));
            }
            for (part, colour) in [("fill", quad.fill), ("edge", quad.edge)] {
                let Some(colour) = colour else { continue };
                if chroma(colour) > 6.5 {
                    faults.push(format!(
                        "{what} paints a {part} in a colour of its own ({colour:?}, {:.0} \
                         levels between its channels) at {:?}",
                        chroma(colour),
                        quad.at,
                    ));
                }
            }
        }
        let stands = drawn.iter().any(|quad| {
            quad.fill.is_some()
                && (quad.at.size.width - width).abs() < 1.0
                && (quad.at.size.height - height).abs() < 1.0
        });
        if !stands {
            faults.push(format!("{what} stands on no surface of its own"));
        }

        match self.cx.debug_bounds(glyph) {
            None => faults.push(format!("{what} says what it is with no glyph")),
            Some(mark) if !(at.contains(&mark.origin) && at.contains(&mark.bottom_right())) => {
                faults.push(format!(
                    "the glyph of {what} at {mark:?} lies outside it at {at:?}"
                ));
            }
            Some(_) => {}
        }
        faults
    }

    fn check_every_notice(&mut self, theme_choice: Theme) {
        assert!(
            self.view
                .read_with(&*self.cx, |view, _| view.save_error().is_some()),
            "{theme_choice:?}: the save failed and left its error"
        );
        let mut faults = self.faults(
            "settings-notice-info",
            "settings-notice-info-glyph",
            "the Scripts page's note",
        );
        faults.extend(self.faults(
            "settings-trouble",
            "settings-trouble-glyph",
            "the band above the page, the failed save and the trouble",
        ));
        if self.cx.debug_bounds("settings-notice-error").is_some() {
            faults.push("the failed save stands apart from the band above the page".to_string());
        }

        self.cx.update(|window, cx| {
            self.view.update(cx, |view, cx| {
                view.navigate_deep_link(onboarding::WELCOME, window, cx)
            })
        });
        self.cx.run_until_parked();
        self.cx
            .executor()
            .advance_clock(Duration::from_millis(1500));
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        faults.extend(self.faults(
            "settings-notice-error",
            "settings-notice-error-glyph",
            "the welcome's failed save",
        ));
        assert!(
            faults.is_empty(),
            "{theme_choice:?}:\n  {}",
            faults.join("\n  ")
        );
    }
}

/// The most levels between any two of a colour's channels, out of 255: a grey has none, and
/// Spectral's greys at most two.
fn chroma(colour: Hsla) -> f32 {
    let c = colour.to_rgb();
    let high = c.r.max(c.g).max(c.b);
    let low = c.r.min(c.g).min(c.b);
    (high - low) * 255.0
}

#[gpui::test]
fn a_notice_in_the_dark_theme_is_a_quiet_well_with_a_glyph_and_no_bar_down_its_side(
    cx: &mut TestAppContext,
) {
    let mut page = the_scripts_page_after_a_failed_save(cx, Theme::Spectral);
    page.check_every_notice(Theme::Spectral);
}

#[gpui::test]
fn a_notice_in_the_light_theme_is_a_quiet_well_with_a_glyph_and_no_bar_down_its_side(
    cx: &mut TestAppContext,
) {
    let mut page = the_scripts_page_after_a_failed_save(cx, Theme::FrostLight);
    page.check_every_notice(Theme::FrostLight);
}
