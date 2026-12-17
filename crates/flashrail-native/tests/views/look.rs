//! The look: a theme's chroma wash drawn under the launcher's contents where the theme has one,
//! at its strength, and the face the preferences name.

use flashrail_core::preferences::{Appearance, InterfaceFont, Theme};
use flashrail_core::presenter::Look;
use flashrail_native::ui::theme::{typeface, Loaded};
use gpui::TestAppContext;

use crate::{open, Launcher};

/// The launcher restyled to `appearance`, then drawn.
fn restyled(launcher: &mut Launcher, appearance: Appearance) {
    let look = Look::of(&appearance);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_colours(flashrail_native::ui::theme::colours_of(&look), cx);
            view.set_look(look, typeface(look.font, Loaded::default()), cx);
        })
    });
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Oilslick and Aberration lay their wash under everything; a theme without one, or a strength
/// of nothing, draws none; the face follows the preferences.
#[gpui::test]
fn a_themes_wash_and_the_face_follow_the_look(cx: &mut TestAppContext) {
    let mut launcher = open(cx, Vec::new());
    let wash = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.wash_drawn())
    };
    assert_eq!(wash(&mut launcher), None, "frost has no wash");
    for theme in [Theme::Oilslick, Theme::Aberration] {
        restyled(
            &mut launcher,
            Appearance {
                theme,
                ..Appearance::default()
            },
        );
        assert_eq!(wash(&mut launcher), Some(theme));
        assert!(
            launcher.cx.debug_bounds("chroma").is_some(),
            "{theme:?}: no wash drawn"
        );
    }
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::Oilslick,
            chroma_strength: 0.0,
            ..Appearance::default()
        },
    );
    assert_eq!(
        wash(&mut launcher),
        None,
        "a strength of nothing drew a wash"
    );
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::Moss,
            font: InterfaceFont::System,
            ..Appearance::default()
        },
    );
    assert_eq!(wash(&mut launcher), None, "moss has no wash");
    let face = launcher
        .view
        .read_with(launcher.cx, |view, _| view.face().clone());
    assert_eq!(face.display.as_ref(), "Segoe UI Variable Display");
}

/// With Windows' own face, the field and an answer's title (and its `=`) take its display cut
/// while the rows' words take the text cut; the field and the answer's title are painted
/// tracked a hundredth of an em tighter, an alias chip two hundredths looser, as the stylesheet
/// sets them.
#[gpui::test]
fn the_answer_takes_the_querys_display_face_and_each_run_its_tracking(cx: &mut TestAppContext) {
    use flashrail_native::ui::launcher::{TRACK_MICRO, TRACK_TIGHT};
    let mut answer = crate::row("answer", "4", "2 + 2", "Answer");
    answer.answer = true;
    answer.icon = flashrail_core::launcher::marks::Icon::Equals;
    let mut aliased = crate::row("app", "Firefox", "", "Application");
    aliased.alias = Some("ff".into());
    let mut launcher = open(cx, vec![answer, aliased]);
    restyled(
        &mut launcher,
        Appearance {
            font: InterfaceFont::System,
            ..Appearance::default()
        },
    );
    let painted = |launcher: &mut Launcher, name: &str| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.painted_in(name))
            .unwrap_or_else(|| panic!("no {name} painted"))
    };
    // The letter-spacing feature as the vendored DirectWrite layer reads it.
    let face = typeface(InterfaceFont::System, Loaded::default());
    let spacing = |em: f32| {
        flashrail_native::ui::theme::tracked(&face, em)
            .0
            .last()
            .cloned()
            .expect("a spacing feature")
    };
    let field = painted(&mut launcher, "field");
    let title = painted(&mut launcher, "answer-title");
    let chip = painted(&mut launcher, "alias-chip");
    let equals = painted(&mut launcher, "answer-equals");
    assert_eq!(
        equals.family.as_ref(),
        "Segoe UI Variable Display",
        "the answer's `=` tile is not in the query's display face"
    );
    assert_eq!(field.family.as_ref(), "Segoe UI Variable Display");
    assert_eq!(
        title.family.as_ref(),
        "Segoe UI Variable Display",
        "the answer's title is not in the query's display face"
    );
    // The rows' words take the window's face (the app's root sets it; this test window has
    // GPUI's own), never the display cut.
    assert_ne!(chip.family.as_ref(), "Segoe UI Variable Display");
    assert!(
        field.features.contains(&spacing(TRACK_TIGHT)),
        "the field: {:?}",
        field.features
    );
    assert!(
        title.features.contains(&spacing(TRACK_TIGHT)),
        "the answer: {:?}",
        title.features
    );
    assert!(
        chip.features.contains(&spacing(TRACK_MICRO)),
        "the alias: {:?}",
        chip.features
    );
}

/// A font's row shows a line set in the face its title names, centred on the row whatever the
/// face's metrics and then moved down onto about the title's baseline, after the title; no other
/// row shows one.
#[gpui::test]
fn a_fonts_row_shows_a_line_in_its_own_face(cx: &mut TestAppContext) {
    let font = crate::row("font", "Consolas", "Installed font", "Font");
    let app = crate::row("app", "Firefox", "", "Application");
    let mut launcher = open(cx, vec![font, app]);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let painted = launcher
        .view
        .read_with(launcher.cx, |view, _| view.painted_in("font-sample"))
        .expect("the font's row drew no sample");
    assert_eq!(painted.family.as_ref(), "Consolas");
    let ids = launcher.ids();
    let at = ids
        .iter()
        .position(|id| id == "font:Consolas")
        .expect("the font's row is not listed");
    let other = 1 - at;
    let bounds = |launcher: &mut Launcher, name: String| {
        let name: &'static str = Box::leak(name.into_boxed_str());
        launcher.cx.debug_bounds(name)
    };
    let row = bounds(&mut launcher, format!("row-{at}")).expect("the font's row is not drawn");
    let sample = bounds(&mut launcher, format!("sample-{at}")).expect("the sample is not drawn");
    let source_starts = bounds(&mut launcher, format!("source-{at}"))
        .expect("the font's source is not drawn")
        .origin
        .x;
    assert!(
        sample.origin.x < source_starts,
        "the sample is not between the title and the source"
    );
    let middle =
        |b: gpui::Bounds<gpui::Pixels>| f32::from(b.origin.y) + f32::from(b.size.height) / 2.0;
    assert!(
        (middle(sample) - middle(row) - flashrail_native::ui::launcher::FONT_SAMPLE_DROP).abs()
            <= 0.5,
        "the sample is not just under the row's middle: {} against {}",
        middle(sample),
        middle(row)
    );
    assert_eq!(
        f32::from(row.size.height),
        40.0,
        "the sample changed the row's height"
    );
    assert!(bounds(&mut launcher, format!("sample-{other}")).is_none());
}

/// The footer's mark is Flashrail's vector, flat in the footer words' own ink: white at half on a
/// dark theme, black at 62 % on the light one.
#[gpui::test]
fn the_footer_mark_is_the_vector_in_the_themes_ink(cx: &mut TestAppContext) {
    use flashrail_native::ui::launcher::{MARK, MARK_32, MENU_MARK};
    let mut launcher = open(cx, Vec::new());
    let inks = |launcher: &mut Launcher| {
        launcher.view.read_with(launcher.cx, |view, _| {
            view.icons().inks_of(MARK, MENU_MARK as u32)
        })
    };
    for path in [MARK, MARK_32] {
        assert!(
            path.starts_with('M') && path.matches('M').count() == 3,
            "three strokes"
        );
    }
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::Frost,
            ..Appearance::default()
        },
    );
    assert_eq!(
        inks(&mut launcher),
        vec![[255, 255, 255, 127]],
        "dark: white at half"
    );
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::FrostLight,
            ..Appearance::default()
        },
    );
    assert_eq!(
        inks(&mut launcher),
        vec![[0, 0, 0, 158], [255, 255, 255, 127]],
        "light: black at 62 %, beside the dark ink drawn before"
    );
}

/// The empty list's mark reads as faintly on the light theme as on the dark ones: its ink at
/// the theme's opacity over the window's fill, by WCAG contrast, within a quarter step of the
/// dark themes' and never under 2:1.
#[test]
fn the_empty_marks_contrast_is_the_same_on_light_and_dark() {
    use flashrail_native::ui::launcher::empty_mark_opacity;
    use flashrail_native::ui::theme::row_colours;
    fn luminance(c: gpui::Rgba) -> f32 {
        let lin = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }
    let contrast = |theme: Theme| {
        let colours = row_colours(theme, 1.0);
        let (ink, face) = (colours.text.to_rgb(), colours.fill.to_rgb());
        let a = empty_mark_opacity(colours.light) * ink.a;
        let mixed = gpui::Rgba {
            r: face.r + (ink.r - face.r) * a,
            g: face.g + (ink.g - face.g) * a,
            b: face.b + (ink.b - face.b) * a,
            a: 1.0,
        };
        let (one, two) = (luminance(mixed), luminance(face));
        (one.max(two) + 0.05) / (one.min(two) + 0.05)
    };
    let dark = contrast(Theme::Frost);
    let light = contrast(Theme::FrostLight);
    assert!(
        dark >= 2.0 && light >= 2.0,
        "dark {dark:.2}:1, light {light:.2}:1"
    );
    assert!(
        (dark - light).abs() <= 0.25,
        "the mark reads at {light:.2}:1 on light against {dark:.2}:1 on dark"
    );
}

/// The launcher in Spectral with `effects`, drawn.
fn spectral(launcher: &mut Launcher, effects: flashrail_core::preferences::Effects) {
    restyled(
        launcher,
        Appearance {
            theme: Theme::Spectral,
            effects,
            ..Appearance::default()
        },
    );
}

/// Every Spectral ink is opaque and each role has one: titles in `--text-1`, a row's source
/// and kind in `--text-2` on every row, selected or not, headings in `--text-3`, matches light;
/// no accent anywhere (SECTION-CE 2.1, 3.2).
#[test]
fn spectral_inks_are_opaque_and_one_per_role() {
    use flashrail_native::ui::theme::row_colours;
    let c = row_colours(Theme::Spectral, 1.0);
    let s = c.spectral.expect("Spectral's own colours");
    let inks = [
        ("title", c.text),
        ("source and kind", c.meta),
        ("source and kind on the selected row", c.text_2),
        ("heading", s.heading),
        ("matched letters", c.matched),
        ("footer words", c.footer),
        ("keycap legend", s.legend),
    ];
    for (role, ink) in inks {
        assert_eq!(ink.a, 1.0, "{role} is not opaque");
    }
    assert_eq!(
        c.meta, c.text_2,
        "the secondary words change on the selected row"
    );
    assert_eq!(c.meta, c.footer);
    for (a, b) in [(c.text, c.meta), (c.meta, s.heading), (c.text, c.matched)] {
        assert_ne!(a, b, "two roles share an ink");
    }
    // Neutral: no channel more than six levels from another.
    for (role, ink) in inks {
        let rgb = ink.to_rgb();
        let spread = [rgb.r, rgb.g, rgb.b].iter().copied().fold(0.0f32, f32::max)
            - [rgb.r, rgb.g, rgb.b].iter().copied().fold(1.0f32, f32::min);
        assert!(spread * 255.0 <= 6.5, "{role} has a cast: {ink:?}");
    }
}

/// The specks of grain the last frame painted, as their device rectangles and colours: quads one
/// grain across, white or black, fainter than any fill.
fn grain_painted(launcher: &mut Launcher) -> Vec<(Speck, gpui::Hsla)> {
    launcher.cx.update(|window, _| {
        let scale = window.scale_factor();
        let side = flashrail_native::ui::material::MATERIAL.grain_scale;
        window
            .painted_quads()
            .iter()
            .filter_map(|quad| {
                let colour = quad.background.as_solid()?;
                let b = quad.bounds;
                let one = |length: f32| (length - side).abs() < 0.01;
                let grain = one(b.size.width.0)
                    && one(b.size.height.0)
                    && colour.s == 0.0
                    && (colour.l == 0.0 || colour.l == 1.0)
                    && colour.a > 0.0
                    && colour.a < 0.1;
                grain.then(|| {
                    let at = Speck {
                        y: b.origin.y.0 / scale,
                        side: b.size.height.0 / scale,
                    };
                    (at, colour)
                })
            })
            .collect()
    })
}

/// Where a speck of grain was painted, in logical pixels: its top and its side.
#[derive(Clone, Copy, Debug)]
struct Speck {
    y: f32,
    side: f32,
}

/// In Spectral the selected row is a clean slab, a touch brighter than the glass, with a
/// delicate edge and no light of its own: no grain on it or on any row, no fringe, no lit
/// head (brief 2, section 7). It moves with the selection and stays as distinct with effects
/// reduced. The window draws no ring of its own: DWM's is its one edge.
#[gpui::test]
fn the_selected_row_is_a_clean_slab_with_a_delicate_edge_and_no_light_of_its_own(
    cx: &mut TestAppContext,
) {
    let rows = vec![
        crate::row("app", "Firefox", "", "Application"),
        crate::row("app", "Files", "", "Application"),
    ];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    assert!(
        launcher.cx.debug_bounds("slab").is_some(),
        "the slab is not drawn"
    );
    for gone in [
        "slab-edge-top",
        "slab-edge-left",
        "slab-fringe",
        "slab-grain",
    ] {
        assert!(launcher.cx.debug_bounds(gone).is_none(), "{gone} is drawn");
    }
    assert!(
        launcher.cx.debug_bounds("window-ring").is_some(),
        "the page draws the window's rim, Windows draws none on the launcher"
    );
    // The selected row is the slab (the slab's probe is the row's own): the first, a row above
    // the second.
    let slab = launcher.cx.debug_bounds("slab").expect("the slab");
    let second = launcher.cx.debug_bounds("row-1").expect("the second row");
    assert_eq!(slab.size, second.size, "the slab is not a row");
    assert!(
        slab.origin.y < second.origin.y,
        "the slab is not the first row"
    );
    assert!(
        launcher.cx.debug_bounds("row-0").is_none(),
        "the first row is not the slab"
    );
    // One flat fill: a gradient is dithered, which reads as grain on a slab this quiet.
    assert_eq!(
        launcher.painted_fills("slab"),
        vec![flashrail_native::ui::theme::spectral().slab],
        "the slab is not one flat fill"
    );
    // No speck of grain on a row, the slab included: the grain stays above the search row's line.
    let grains = grain_painted(&mut launcher);
    assert!(!grains.is_empty(), "no grain in the light");
    let rows_top = f32::from(slab.origin.y);
    let window = launcher
        .cx
        .debug_bounds("window-light")
        .expect("the window's light");
    let chin_top = f32::from(window.origin.y + window.size.height)
        - flashrail_native::ui::foot::FOOT_ROOM;
    let on_rows: Vec<_> = grains
        .iter()
        .filter(|(at, _)| at.y + at.side > rows_top && at.y < chin_top)
        .collect();
    assert!(
        on_rows.is_empty(),
        "grain on the rows: {:?}",
        &on_rows[..on_rows.len().min(4)]
    );
    // Moved off, the first row is no slab.
    launcher.pressed("down");
    let moved = launcher.cx.debug_bounds("slab").expect("the slab moved");
    assert_eq!(
        moved.origin, second.origin,
        "the slab did not move with the selection"
    );
    assert!(
        launcher.cx.debug_bounds("row-0").is_some(),
        "the first row is still the slab"
    );
    // With effects reduced the slab is the same slab.
    spectral(&mut launcher, flashrail_core::preferences::Effects::Reduced);
    let reduced = launcher
        .cx
        .debug_bounds("slab")
        .expect("no slab with effects reduced");
    assert_eq!(reduced, moved, "the slab changed with effects reduced");
}

/// Spectral's window is lit at the top bevel's head: a soft spill under it, a one-pixel run just
/// inside DWM's ring, a fringe only at its brightest part, grain only in that light and above the
/// search row's line; the bottom bevel carries a weaker reflection inside the footer's band,
/// with less grain (brief 2, sections 3 and 4).
#[gpui::test]
fn the_window_is_lit_at_the_top_bevels_head_with_a_weaker_reflection_below(
    cx: &mut TestAppContext,
) {
    use flashrail_native::ui::launcher::SEARCH_HEIGHT;
    let rows = vec![crate::row("app", "Firefox", "", "Application")];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    for drawn in [
        "window-light",
        "light-spill",
        "light-grain",
        "bevel-top",
        "bevel-fringe",
        "window-reflection",
        "bevel-bottom",
    ] {
        assert!(
            launcher.cx.debug_bounds(drawn).is_some(),
            "{drawn} is not drawn"
        );
    }
    let scale = launcher.cx.update(|window, _| window.scale_factor());
    let run = launcher.cx.debug_bounds("bevel-top").expect("the top run");
    assert_eq!(
        (
            f32::from(run.origin.y) * scale,
            f32::from(run.size.height) * scale
        ),
        (1.0, 1.0),
        "the top run is not the device pixel row inside DWM's ring"
    );
    let foot = launcher
        .cx
        .debug_bounds("bevel-bottom")
        .expect("the bottom run");
    let window = launcher
        .cx
        .debug_bounds("window-light")
        .expect("the window's light");
    let bottom = f32::from(window.origin.y + window.size.height);
    // DWM's ring lies just under the client's last row: the bottom run is that last row.
    assert!(
        ((bottom - f32::from(foot.origin.y + foot.size.height)) * scale).abs() < 0.01
            && (f32::from(foot.size.height) * scale - 1.0).abs() < 0.01,
        "the bottom run is not the device pixel row inside DWM's ring: {foot:?} in {window:?}"
    );
    let grains = grain_painted(&mut launcher);
    let (upper, lower): (Vec<_>, Vec<_>) = grains.iter().partition(|(at, _)| at.y < bottom / 2.0);
    assert!(
        !upper.is_empty() && !lower.is_empty(),
        "{} and {}",
        upper.len(),
        lower.len()
    );
    assert!(
        upper
            .iter()
            .all(|(at, _)| at.y + at.side <= SEARCH_HEIGHT + 0.01),
        "grain past the search row's line"
    );
    assert!(
        lower
            .iter()
            .all(|(at, _)| at.y >= bottom - flashrail_native::ui::foot::FOOT_ROOM),
        "the reflection's grain outside the footer's band"
    );
    assert!(
        lower.len() * 3 < upper.len(),
        "the reflection grains as much as the light"
    );
    let held = launcher
        .view
        .read_with(launcher.cx, |view, _| view.grain_held());
    assert_eq!(
        held,
        (upper.len(), lower.len()),
        "painted grain is not the held grain"
    );
    // Mostly specks of light, some of shade.
    let light = upper.iter().filter(|(_, c)| c.l == 1.0).count();
    assert!(
        light * 2 > upper.len() && light < upper.len(),
        "{light} of {}",
        upper.len()
    );
}

/// "Reduce effects" draws no light, no grain and no fringe, and lets the grain go; the slab
/// stays; the glass themes draw none of Spectral's light and keep their own ring.
#[gpui::test]
fn reduced_effects_draw_no_light_grain_or_fringe(cx: &mut TestAppContext) {
    let rows = vec![crate::row("app", "Firefox", "", "Application")];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    assert_ne!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.grain_held()),
        (0, 0)
    );
    spectral(&mut launcher, flashrail_core::preferences::Effects::Reduced);
    let light = [
        "window-light",
        "light-spill",
        "light-grain",
        "bevel-top",
        "bevel-fringe",
        "window-reflection",
        "bevel-bottom",
    ];
    for gone in light {
        assert!(
            launcher.cx.debug_bounds(gone).is_none(),
            "{gone} drawn with effects reduced"
        );
    }
    assert!(
        grain_painted(&mut launcher).is_empty(),
        "grain painted with effects reduced"
    );
    assert!(
        launcher.cx.debug_bounds("slab").is_some(),
        "the slab is missing with effects reduced"
    );
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.grain_held()),
        (0, 0),
        "the grain is held with effects reduced"
    );
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::Frost,
            ..Appearance::default()
        },
    );
    for gone in light.iter().chain(&["slab"]) {
        assert!(
            launcher.cx.debug_bounds(gone).is_none(),
            "{gone} drawn in Frost"
        );
    }
    assert!(
        launcher.cx.debug_bounds("window-ring").is_some(),
        "Frost draws its own ring"
    );
}

/// Spectral's footer is a row of key hints, each a cap and what it does now: on the right the
/// selected row's Enter words and Actions at the right edge, with no Escape hint (D279) and no
/// arrow-key hint on the left (D287); the status line sits beside the menu button while it shows
/// (SECTION-CE 4.6).
#[gpui::test]
fn the_hints_pair_each_key_with_its_word_and_no_arrow_hint_is_drawn(cx: &mut TestAppContext) {
    use flashrail_core::launcher::enter::{Follow, Opened};
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![crate::row("app", "Firefox", "", "Application")]);
    brain.set_opened(Ok(Opened {
        message: "Opening Firefox".to_string(),
        follow: Follow::Nothing,
    }));
    let mut launcher = crate::open_over(cx, brain);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    let hints = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.hints_drawn().to_vec())
    };
    let words = |hints: &[(&'static str, String)], id: &str| {
        hints
            .iter()
            .find(|(at, _)| *at == id)
            .map(|(_, words)| words.clone())
    };
    let empty = hints(&mut launcher);
    assert_eq!(
        words(&empty, "footer-navigate"),
        None,
        "an arrow-key hint is drawn"
    );
    assert!(launcher.cx.debug_bounds("footer-navigate").is_none());
    // Nothing beside the menu button with no status line or update chip to show.
    let side = launcher
        .cx
        .debug_bounds("footer-side")
        .expect("the footer's left side");
    let menu = launcher
        .cx
        .debug_bounds("flashrail-menu")
        .expect("the menu button");
    assert!(
        side.contains(&menu.center()),
        "the menu button left its side"
    );
    assert_eq!(
        words(&empty, "footer-open").as_deref(),
        Some("Open Application")
    );
    assert_eq!(words(&empty, "footer-esc"), None, "an Escape hint is drawn");
    assert!(launcher.cx.debug_bounds("footer-esc").is_none());
    // Enter, then Actions at the keys' capsule's right end, inset by the capsule's padding and
    // its 1 px edge; with nothing to act on Enter is the capsule's last control instead.
    let open = launcher
        .cx
        .debug_bounds("footer-open")
        .expect("the Enter hint");
    let last = launcher
        .cx
        .debug_bounds("footer-actions")
        .unwrap_or(open);
    assert!(open.origin.x <= last.origin.x, "Enter is not before Actions");
    let keys = launcher
        .cx
        .debug_bounds("footer-keys")
        .expect("the footer's keys");
    let inset =
        f32::from(keys.origin.x + keys.size.width) - f32::from(last.origin.x + last.size.width);
    assert!(
        (inset - (flashrail_native::ui::foot::CAPSULE_PAD + 1.0)).abs() < 0.5,
        "the last key control sits {inset} px in from its capsule's end"
    );
    launcher.pressed("enter");
    let said = hints(&mut launcher);
    assert_eq!(
        words(&said, "footer-navigate"),
        None,
        "an arrow-key hint beside the status line"
    );
    let status = launcher
        .cx
        .debug_bounds("footer-status")
        .expect("the status line");
    assert!(
        status.origin.x > menu.origin.x,
        "the status line is not after the menu button"
    );
}

/// With the action panel open the footer names its highlighted entry, which Enter runs; with it
/// closed an emoji's Enter words follow the person's preference (CHECK-DELTA-DIFF-CE m1, m2).
#[gpui::test]
fn the_footer_names_the_panels_entry_and_follows_the_emoji_preference(cx: &mut TestAppContext) {
    use flashrail_core::action::ActionInfo;
    let action = |id: &str, title: &str, primary| ActionInfo {
        id: id.to_string(),
        title: title.to_string(),
        icon: "Gear",
        primary,
        shortcut: None,
        destructive: false,
    };
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![crate::row("emoji", "Fire", "", "Emoji")]);
    brain.set_emoji(flashrail_core::emoji::Primary::Copy);
    brain.set_actions(
        vec![
            action("flashrail.emoji.paste", "Paste Emoji", true),
            action("flashrail.emoji.copy", "Copy Emoji", false),
        ],
        (String::new(), None),
    );
    let mut launcher = crate::open_over(cx, brain);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    let enter = |launcher: &mut Launcher| {
        launcher.view.read_with(launcher.cx, |view, _| {
            view.hints_drawn()
                .iter()
                .find(|(at, _)| *at == "footer-open")
                .map(|(_, words)| words.clone())
        })
    };
    assert_eq!(
        enter(&mut launcher).as_deref(),
        Some("Copy"),
        "the emoji preference"
    );
    launcher.pressed("ctrl-k");
    assert_eq!(
        enter(&mut launcher).as_deref(),
        Some("Paste Emoji"),
        "the panel's first entry"
    );
    launcher.pressed("down");
    assert_eq!(
        enter(&mut launcher).as_deref(),
        Some("Copy Emoji"),
        "the panel's highlighted entry"
    );
    launcher.pressed("escape");
    assert_eq!(
        enter(&mut launcher).as_deref(),
        Some("Copy"),
        "the row's again once it closes"
    );
}

/// A list long enough to scroll, in Spectral with its effects on.
fn a_long_spectral_list(cx: &mut TestAppContext) -> Launcher<'_> {
    let rows = (0..60)
        .map(|n| crate::row("app", &format!("Program {n:02}"), "", "Application"))
        .collect();
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    launcher
}

/// The list's fade under the foot lies along the window's whole foot, edge to edge, in Spectral
/// and in Frost: it is the one child that reaches the window's two lower corners, and is rounded
/// as they are.
#[gpui::test]
fn the_foot_fade_lies_along_the_windows_foot(cx: &mut TestAppContext) {
    let mut launcher = a_long_spectral_list(cx);
    for theme in [None, Some(Theme::Frost)] {
        if let Some(theme) = theme {
            restyled(
                &mut launcher,
                Appearance {
                    theme,
                    ..Appearance::default()
                },
            );
        }
        let glass = launcher.cx.debug_bounds("window-glass").expect("the glass");
        let fade = launcher
            .cx
            .debug_bounds("list-fade-foot")
            .expect("the foot fade");
        assert_eq!(
            (fade.left(), fade.right(), fade.bottom()),
            (glass.left(), glass.right(), glass.bottom()),
            "{theme:?}: the fade does not lie along the window's foot"
        );
    }
}

/// The scrollbar's thumb and track lie beside the rows, never over them: the selected row's slab
/// and its kind label end before the track starts, in Spectral and in Frost (D287).
#[gpui::test]
fn the_scrollbar_never_lies_over_the_selected_row(cx: &mut TestAppContext) {
    let mut launcher = a_long_spectral_list(cx);
    let right = |b: gpui::Bounds<gpui::Pixels>| f32::from(b.origin.x + b.size.width);
    for (theme, highlight) in [(Theme::Spectral, "slab"), (Theme::Frost, "row-0")] {
        restyled(
            &mut launcher,
            Appearance {
                theme,
                ..Appearance::default()
            },
        );
        let track = launcher
            .cx
            .debug_bounds("scroll-track")
            .expect("the list scrolls");
        let thumb = launcher.cx.debug_bounds("scroll-thumb").expect("the thumb");
        let lit = launcher
            .cx
            .debug_bounds(highlight)
            .unwrap_or_else(|| panic!("{theme:?}: the selected row's {highlight}"));
        let kind = launcher
            .cx
            .debug_bounds("kind-0")
            .expect("the selected row's kind");
        let start = f32::from(track.origin.x);
        assert!(
            right(lit) <= start,
            "{theme:?}: the selected row runs under the scrollbar ({} against its track at {start})",
            right(lit)
        );
        assert!(
            right(kind) <= start,
            "{theme:?}: the kind label runs under the scrollbar ({} against {start})",
            right(kind)
        );
        assert!(
            f32::from(thumb.origin.x) >= start && right(thumb) <= right(track),
            "{theme:?}: the thumb leaves its track"
        );
    }
}

/// Both Spectral and the glass themes dissolve overflowing rows softly at the bottom edge so no
/// row is cut hard at the footer hairline (R1).
#[gpui::test]
fn the_footer_casts_no_shadow_over_the_list(cx: &mut TestAppContext) {
    let mut launcher = a_long_spectral_list(cx);
    assert!(
        launcher.cx.debug_bounds("scroll-thumb").is_some(),
        "the list does not run on"
    );
    assert!(
        launcher.cx.debug_bounds("list-fade-foot").is_some(),
        "Spectral should fade overflowing rows softly into its smoked-glass fill"
    );
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::Frost,
            ..Appearance::default()
        },
    );
    assert!(
        launcher.cx.debug_bounds("list-fade-foot").is_some(),
        "Frost lost its fade into the footer"
    );
}

/// The Enter hint names what Enter does on the row selected now, from the brain's words for its
/// kind, and follows the selection: an application, a Windows page, a Control Panel item, a
/// Flashrail command, a file, a folder, an answer, a remembered page, a web search and Quick AI.
#[gpui::test]
fn the_enter_hint_names_each_rows_action_as_the_selection_moves(cx: &mut TestAppContext) {
    let kinds = [
        (
            crate::row("app", "Firefox", "", "Application"),
            "Open Application",
        ),
        (
            crate::row("setting", "Display", "System", "Windows Setting"),
            "Open Setting",
        ),
        (
            crate::row("setting", "Mouse", "Hardware", "Control Panel"),
            "Open Control Panel Item",
        ),
        (
            crate::row("builtin", "Lock Screen", "", "Command"),
            "Run Command",
        ),
        (crate::row("file", "notes.txt", "", "File"), "Open File"),
        (crate::row("file", "Projects", "", "Folder"), "Open Folder"),
        (crate::row("answer", "4", "2+2", "Answer"), "Copy"),
        (
            {
                let mut page = crate::row("url", "Rust docs", "", "Bookmark");
                page.id = "browser:https://doc.rust-lang.org".into();
                page.verb = Some("Open in Browser");
                page
            },
            "Open Page",
        ),
        (
            {
                let mut google =
                    crate::row("websearch", "Google Search", "Web Searches", "Command");
                google.id = "fallback:google".into();
                google
            },
            "Search Google",
        ),
        (
            {
                let mut ai = crate::row("websearch", "Quick AI", "AI Chat", "Command");
                ai.id = "fallback:quickAi".into();
                ai
            },
            "Ask Quick AI",
        ),
    ];
    let rows: Vec<_> = kinds.iter().map(|(row, _)| row.clone()).collect();
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    for (at, (row, said)) in kinds.iter().enumerate() {
        if at > 0 {
            launcher.pressed("down");
        }
        assert_eq!(launcher.selected(), at);
        let drawn = launcher.view.read_with(launcher.cx, |view, _| {
            view.hints_drawn()
                .iter()
                .find(|(id, _)| *id == "footer-open")
                .map(|(_, words)| words.clone())
        });
        assert_eq!(
            drawn.as_deref(),
            Some(*said),
            "{} ({})",
            row.title,
            row.kind
        );
    }
}

/// Spectral's Quick AI control has no fill, says "Set up AI" with the Tab key on an empty field,
/// and wears the sparkle split into cyan and magenta with effects on, the white alone with
/// effects reduced (SECTION-CE 4.7).
#[gpui::test]
fn the_quick_ai_control_has_no_fill_and_always_offers_tab(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_ai(Ok(flashrail_core::launcher::chip::Asker {
        why_not: "Nothing is set up to answer yet.".into(),
        ..Default::default()
    }));
    let mut launcher = crate::open_over(cx, brain);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    assert_eq!(launcher.query(), "");
    assert!(
        launcher.cx.debug_bounds("ai-chip-tab").is_some(),
        "no Tab key on an empty field"
    );
    assert!(launcher.cx.debug_bounds("ai-chip-label").is_some());
    assert!(
        launcher.painted_fills("ai-chip").is_empty(),
        "the control has a fill"
    );
    assert!(launcher.cx.debug_bounds("sparkle-split").is_some());
    spectral(&mut launcher, flashrail_core::preferences::Effects::Reduced);
    assert!(launcher.cx.debug_bounds("sparkle").is_some());
    assert!(
        launcher.cx.debug_bounds("sparkle-split").is_none(),
        "the sparkle split with effects reduced"
    );
}

/// The summon's light rises over 120 ms and asks for frames only while it does: past it,
/// nothing in Spectral moves at rest (SECTION-CE 5.3).
#[gpui::test]
fn nothing_animates_at_rest_in_spectral(cx: &mut TestAppContext) {
    let rows = vec![crate::row("app", "Firefox", "", "Application")];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    let rising = |launcher: &mut Launcher| {
        let view = launcher.view.clone();
        launcher.cx.update(|_, cx| {
            let now = cx.background_executor().now();
            view.read(cx).light_rising(now)
        })
    };
    assert!(
        rising(&mut launcher),
        "the light did not rise at the summon"
    );
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(130));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        !rising(&mut launcher),
        "the light still rising after 120 ms"
    );
    assert!(
        !launcher
            .view
            .read_with(launcher.cx, |view, _| view.state_moving()),
        "something still moving at rest"
    );
}

/// A row with a shortcut of its own shows it as one cap ending 12 px before its kind label, the
/// kind still on the rows' right edge; a row without one shows none (SECTION-CE 4.9).
#[gpui::test]
fn a_shortcut_chip_sits_left_of_the_kind_and_gives_way_last(cx: &mut TestAppContext) {
    let mut explorer = crate::row("app", "File Explorer", "", "Application");
    explorer.shortcut = Some("Win+E".into());
    let notepad = crate::row("app", "Notepad", "", "Application");
    let mut launcher = open(cx, vec![explorer, notepad]);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    let chip = launcher
        .cx
        .debug_bounds("shortcut-0")
        .expect("the shortcut chip");
    let kind = launcher.cx.debug_bounds("kind-0").expect("the kind label");
    let gap = f32::from(kind.origin.x) - f32::from(chip.origin.x + chip.size.width);
    assert!(
        (gap - 12.0).abs() < 0.5,
        "the chip ends {gap} px before the kind"
    );
    assert_eq!(
        f32::from(chip.size.height),
        flashrail_native::ui::launcher::KEY_HEIGHT,
        "the chip is not one quiet cap"
    );
    let other = launcher.cx.debug_bounds("kind-1").expect("the second kind");
    assert_eq!(
        kind.origin.x + kind.size.width,
        other.origin.x + other.size.width,
        "the kind labels are not on one right edge"
    );
    assert!(launcher.cx.debug_bounds("shortcut-1").is_none());
}

/// In Spectral the field leads with Flashrail's mark in place of the magnifier, in `--legend`,
/// and the footer's menu button is a vector menu glyph in `--text-3`: the mark is drawn once,
/// never in the footer (D281).
#[gpui::test]
fn the_field_leads_with_the_mark_and_the_menu_button_is_a_menu_glyph(cx: &mut TestAppContext) {
    use flashrail_native::ui::launcher::{LEAD_GLYPH, MARK, MENU_MARK};
    let mut launcher = open(cx, vec![crate::row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    assert!(
        launcher.cx.debug_bounds("lead-mark").is_some(),
        "no mark leads the field"
    );
    assert!(
        launcher.cx.debug_bounds("menu-lines").is_some(),
        "no menu glyph in the footer"
    );
    let s = flashrail_native::ui::theme::spectral();
    let ink = |colour: gpui::Hsla| {
        let (r, g, b, a) = flashrail_native::ui::launcher::fill_of(colour);
        [r, g, b, (a * 255.0) as u8]
    };
    // The mark is a vector path in the field, no picture of it anywhere: the footer draws none.
    let marks = launcher.view.read_with(launcher.cx, |view, _| {
        view.icons().inks_of(MARK, MENU_MARK as u32)
    });
    let lines = launcher.painted_fills("menu-line");
    let lead = launcher.cx.debug_bounds("lead-mark").expect("the mark");
    assert_eq!(
        f32::from(lead.size.width),
        LEAD_GLYPH,
        "the mark is not at the lead's size"
    );
    assert_eq!(
        LEAD_GLYPH, MENU_MARK,
        "the mark is drawn at the footer's old size"
    );
    assert!(
        !marks.contains(&ink(s.heading)),
        "the mark is drawn in the footer too: {marks:?}"
    );
    assert_eq!(lines, vec![s.heading], "the menu glyph's line is not quiet");
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::Frost,
            ..Appearance::default()
        },
    );
    assert!(
        launcher.cx.debug_bounds("lead-mark").is_none(),
        "Frost lost its magnifier"
    );
}

/// Spectral's keys are quiet caps, one a chord, 20 px tall: the footer's `Ctrl + K` is one cap,
/// and every hint pairs its cap with its words (D274).
#[gpui::test]
fn keycaps_are_one_quiet_cap_per_chord(cx: &mut TestAppContext) {
    use flashrail_native::ui::launcher::{chord_caps, CapSeat};
    let rows = vec![crate::row("app", "Firefox", "", "Application")];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    let cap = launcher.cx.debug_bounds("keycap").expect("a keycap");
    let expected = flashrail_native::ui::launcher::KEY_HEIGHT;
    assert_eq!(
        f32::from(cap.size.height),
        expected,
        "a keycap is {expected} px tall"
    );
    assert!(f32::from(cap.size.width) >= expected);
    let capsule = launcher
        .cx
        .debug_bounds("footer-keys")
        .expect("the footer's keys");
    assert!(
        launcher.cx.debug_bounds("footer-actions").is_none(),
        "the capsule holds more than the Enter hint"
    );
    let beside = f32::from(cap.origin.x - capsule.origin.x);
    let over = f32::from(cap.origin.y - capsule.origin.y);
    assert!(
        (beside - over).abs() < 0.5,
        "the key is {beside} px from the capsule's round end and {over} px from its top"
    );
    let chord = ["Ctrl".to_string(), "K".to_string()];
    let colours = flashrail_native::ui::theme::row_colours(Theme::Spectral, 1.0);
    assert_eq!(
        chord_caps(&chord, colours, CapSeat::Foot).len(),
        1,
        "a chord is more than one cap"
    );
    let frost = flashrail_native::ui::theme::row_colours(Theme::Frost, 1.0);
    assert_eq!(
        chord_caps(&chord, frost, CapSeat::Foot).len(),
        2
    );
}

/// A web search row's icon is its engine's logo, the size of any row's icon: Google's G in its
/// four colours and the others in theirs on a white tile, DuckDuckGo's duck on its own disc. An
/// engine with no logo to draw (Bing, one of the person's own) keeps the browser's icon under a
/// globe badge; Quick AI's row has neither. Every built-in engine but Bing has a mark, each a
/// path the launcher's reader takes, from the version the notices name.
#[gpui::test]
fn a_web_search_wears_its_engines_logo_and_a_custom_one_the_globe(cx: &mut TestAppContext) {
    use flashrail_native::ui::engine_art::art;
    use flashrail_native::ui::engines::{MARKS, VERSION};
    use flashrail_native::ui::launcher::{badge_ring, BADGE, BADGE_INSET, TILE};
    let web = |key: &str, title: &str| {
        let mut row = crate::row("websearch", title, "Web Searches", "Command");
        row.id = format!("fallback:{key}");
        row
    };
    let custom = "custom:https://example.org/?q={query}";
    let rows = vec![
        web("bing", "Bing Search"),
        web("google", "Google Search"),
        web("duckduckgo", "DuckDuckGo Search"),
        web(custom, "Example Search"),
        web("quickAi", "Quick AI"),
    ];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    let mut drawn = |what: &str, key: &str| {
        let selector: &'static str = Box::leak(format!("{what}-{key}").into_boxed_str());
        launcher.cx.debug_bounds(selector)
    };
    for key in ["google", "duckduckgo"] {
        let icon = drawn("engine-icon", key).unwrap_or_else(|| panic!("{key}: no logo"));
        assert_eq!(
            (f32::from(icon.size.width), f32::from(icon.size.height)),
            (TILE, TILE),
            "{key}: the logo is not the row's icon"
        );
        assert!(
            drawn("engine-badge", key).is_none(),
            "{key}: a badge as well"
        );
    }
    for key in ["bing", custom] {
        assert!(
            drawn("engine-icon", key).is_none(),
            "{key}: a logo it has not got"
        );
        let badge = drawn("engine-badge", key).unwrap_or_else(|| panic!("{key}: no globe"));
        assert_eq!(
            (f32::from(badge.size.width), f32::from(badge.size.height)),
            (BADGE, BADGE),
            "{key}: the badge's size"
        );
    }
    for what in ["engine-icon", "engine-badge"] {
        assert!(
            drawn(what, "quickAi").is_none(),
            "Quick AI wears an engine's {what}"
        );
    }
    // The globe at the icon's bottom right: its centre BADGE_INSET inside the icon's corner.
    let globe = drawn("engine-badge", "bing").expect("Bing's globe");
    let row = launcher.cx.debug_bounds("slab").expect("the selected row");
    let centre = f32::from(globe.origin.x) + BADGE / 2.0;
    let corner = f32::from(row.origin.x) + flashrail_native::ui::launcher::ROW_INSET + TILE;
    assert!(
        (centre - (corner - BADGE_INSET)).abs() < 0.5,
        "the badge is not at the icon's bottom right: {globe:?} in {row:?}"
    );
    let google = art("google").expect("Google's logo");
    let colours: Vec<u32> = google.layers.iter().map(|(colour, _)| *colour).collect();
    assert_eq!(google.tile, Some(0xffffff));
    assert_eq!(colours, [0x4285f4, 0x34a853, 0xfbbc05, 0xea4335]);
    let duck = art("duckduckgo").expect("DuckDuckGo's logo");
    assert_eq!(duck.tile, None, "the duck's disc is its own ground");
    assert_eq!(duck.layers.last().map(|(colour, _)| *colour), Some(0xde5833));
    let pin = art("googlemaps").expect("the Maps pin").layers;
    assert_eq!(pin.len(), 5, "a piece of the Maps pin is not drawn");
    assert!(art("bing").is_none() && art(custom).is_none());
    for (_, path) in MARKS
        .iter()
        .flat_map(|mark| art(mark.id).expect("a mark's art").layers)
    {
        assert!(
            path.chars().all(|c| "MLCZ0123456789.,- ".contains(c)),
            "a command the reader does not take: {path}"
        );
    }
    // Ringed in the ground it sits on: the slab over the glass on the selected row.
    let colours = flashrail_native::ui::theme::row_colours(Theme::Spectral, 1.0);
    let s = colours.spectral.expect("Spectral");
    let glass = colours.fill.opacity(1.0);
    assert_eq!(badge_ring(colours, false), glass);
    assert_eq!(
        badge_ring(colours, true),
        flashrail_native::ui::theme::over(s.slab, glass),
        "the selected row's badge is ringed in the glass, a dark halo on the slab"
    );
    let unmarked: Vec<&str> = flashrail_core::websearch::ENGINES
        .iter()
        .map(|engine| engine.id)
        .filter(|id| !MARKS.iter().any(|mark| mark.id == *id))
        .collect();
    assert_eq!(unmarked, ["bing"], "an engine lost or gained its mark");
    for mark in MARKS {
        assert!(
            mark.path.starts_with('M') && mark.path.ends_with('Z'),
            "{}",
            mark.id
        );
        assert!(
            mark.path.chars().all(|c| "MLCZ0123456789.,- ".contains(c)),
            "{}: a command the reader does not take",
            mark.id
        );
    }
    let notice = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../resources/NOTICE"
    ))
    .expect("the notices");
    assert!(
        notice.contains(&format!("Search engine marks (Simple Icons {VERSION},")),
        "the notices do not name Simple Icons {VERSION}"
    );
}

/// While the FlashRail footer menu is open, the footer Enter hint follows the highlighted menu
/// entry and hides Actions; Calculator answers wear a monochrome rounded tile and Windows Setting
/// rows render monochrome glyph tiles instead of raw Control Panel bitmaps (R1 Batch 2).
#[gpui::test]
fn footer_menu_drives_enter_hint_and_tiles_stay_monochrome(cx: &mut TestAppContext) {
    use flashrail_core::launcher::marks::Icon;
    let mut answer = crate::row("answer", "4", "2+2", "Answer");
    answer.answer = true;
    answer.icon = Icon::Equals;
    let mut setting = crate::row(
        "setting",
        "Mouse Properties",
        "Control Panel",
        "Control Panel",
    );
    setting.icon = Icon::Letter("M".into());
    let mut launcher = open(cx, vec![answer, setting]);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    assert!(
        launcher.cx.debug_bounds("answer-equals-tile").is_some(),
        "calculator equals should render inside a matching monochrome tile"
    );
    assert!(
        launcher.cx.debug_bounds("mono-tile").is_some(),
        "Windows Setting row without a file icon should render as a monochrome glyph tile"
    );
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    launcher.cx.run_until_parked();
    let hints = launcher
        .view
        .read_with(launcher.cx, |view, _| view.hints_drawn().to_vec());
    let enter = hints
        .iter()
        .find(|(id, _)| *id == "footer-open")
        .map(|(_, words)| words.as_str());
    assert_eq!(enter, Some("Settings"));
    assert!(
        launcher.cx.debug_bounds("footer-actions").is_none(),
        "Actions hint must hide while the footer menu is open"
    );
}

/// Modern Windows Settings (`ms-settings:*`) and Windows Security (`windowsdefender:*`) render
/// their native Windows 11 `Icon::File` icons (`SystemSettings.exe`, `SecurityHealthSystray.exe`)
/// instead of FlashRail's generic monochrome tile, while legacy Control Panel rows stay on the
/// monochrome tile without issuing dead file-icon requests.
#[gpui::test]
fn windows_settings_and_security_render_native_file_icons_while_control_panel_uses_tile(
    cx: &mut TestAppContext,
) {
    use flashrail_core::launcher::marks::Icon;
    use flashrail_native::ui::brain::BrainCall;

    let sys_settings_path = r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe";
    let defender_path = r"C:\Windows\System32\SecurityHealthSystray.exe";
    let cpl_path = r"C:\Windows\System32\main.cpl";

    let mut ms_setting = crate::row(
        "setting",
        "Personalization",
        "Windows Settings",
        "Windows Settings",
    );
    ms_setting.target = "ms-settings:personalization-start".into();
    ms_setting.icon = Icon::File {
        path: sys_settings_path.into(),
        letter: "P".into(),
    };

    let mut security = crate::row(
        "setting",
        "Virus & threat protection",
        "Windows Security",
        "Windows Settings",
    );
    security.target = "windowsdefender://Threat".into();
    security.icon = Icon::File {
        path: defender_path.into(),
        letter: "V".into(),
    };

    let mut launcher = open(cx, vec![ms_setting, security]);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    assert!(
        launcher.cx.debug_bounds("mono-tile").is_none(),
        "ms-settings and windowsdefender rows must not be overwritten with mono-tile"
    );
    let icon_asks: Vec<String> = launcher
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            BrainCall::Icon(path) => Some(path),
            _ => None,
        })
        .collect();
    assert!(
        icon_asks.iter().any(|p| p == sys_settings_path),
        "expected SystemSettings.exe icon request, got {icon_asks:?}"
    );
    assert!(
        icon_asks.iter().any(|p| p == defender_path),
        "expected SecurityHealthSystray.exe icon request, got {icon_asks:?}"
    );

    let mut cpl = crate::row(
        "setting",
        "Mouse Properties",
        "Control Panel",
        "Control Panel",
    );
    cpl.target = "control.exe /name Microsoft.Mouse".into();
    cpl.icon = Icon::File {
        path: cpl_path.into(),
        letter: "M".into(),
    };
    let mut cpl_launcher = open(cx, vec![cpl]);
    spectral(&mut cpl_launcher, flashrail_core::preferences::Effects::Full);
    assert!(
        cpl_launcher.cx.debug_bounds("mono-tile").is_none(),
        "Control Panel row with a native .cpl icon must render its real file icon instead of mono-tile"
    );
    assert!(
        cpl_launcher
            .calls()
            .into_iter()
            .any(|call| matches!(call, BrainCall::Icon(ref p) if p == cpl_path)),
        "Control Panel row with a native .cpl icon must request its file icon"
    );

    let mut cpl_fallback = crate::row(
        "setting",
        "Fallback Control Panel",
        "Control Panel",
        "Control Panel",
    );
    cpl_fallback.target = "control.exe".into();
    cpl_fallback.icon = Icon::Letter("F".into());
    let mut fallback_launcher = open(cx, vec![cpl_fallback]);
    spectral(
        &mut fallback_launcher,
        flashrail_core::preferences::Effects::Full,
    );
    assert!(
        fallback_launcher.cx.debug_bounds("mono-tile").is_some(),
        "Control Panel row without a file icon must still fall back to a monochrome tile"
    );
}
