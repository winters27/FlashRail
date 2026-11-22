//! The look: a theme's chroma wash drawn under the launcher's contents where the theme has one,
//! at its strength, and the face the preferences name.

use gpui::TestAppContext;
use flashrail_core::preferences::{Appearance, InterfaceFont, Theme};
use flashrail_core::presenter::Look;
use flashrail_native::ui::theme::{typeface, Loaded};

use crate::{open, Launcher};

/// The launcher restyled to `appearance`, then drawn.
fn restyled(launcher: &mut Launcher, appearance: Appearance) {
    let look = Look::of(&appearance);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_colours(
                flashrail_native::ui::theme::row_colours(look.theme, look.glass_strength),
                cx,
            );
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
        (middle(sample) - middle(row) - flashrail_native::ui::launcher::FONT_SAMPLE_DROP).abs() <= 0.5,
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
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.icons().inks_of(MARK, MENU_MARK as u32))
    };
    for path in [MARK, MARK_32] {
        assert!(path.starts_with('M') && path.matches('M').count() == 3, "three strokes");
    }
    restyled(&mut launcher, Appearance { theme: Theme::Frost, ..Appearance::default() });
    assert_eq!(inks(&mut launcher), vec![[255, 255, 255, 127]], "dark: white at half");
    restyled(&mut launcher, Appearance { theme: Theme::FrostLight, ..Appearance::default() });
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
    assert!(dark >= 2.0 && light >= 2.0, "dark {dark:.2}:1, light {light:.2}:1");
    assert!(
        (dark - light).abs() <= 0.25,
        "the mark reads at {light:.2}:1 on light against {dark:.2}:1 on dark"
    );
}
