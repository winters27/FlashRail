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
    assert_eq!(c.meta, c.text_2, "the secondary words change on the selected row");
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

/// In Spectral the selected row is a neutral slab lit along its top and left; with effects full
/// the slab's light splits into the fringe at its head, and grain lies only where that light
/// falls: a band under the slab's lit top edge, never over the window, the rows or the chin
/// (Brandon: "we only want grain where light comes in"). The window draws no edge of its own:
/// DWM's ring is its one edge.
#[gpui::test]
fn the_selected_row_is_a_neutral_slab_with_a_lit_top_and_left_edge(cx: &mut TestAppContext) {
    let rows = vec![
        crate::row("app", "Firefox", "", "Application"),
        crate::row("app", "Files", "", "Application"),
    ];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    for drawn in [
        "slab",
        "slab-edge-top",
        "slab-edge-left",
        "slab-fringe",
        "slab-grain",
    ] {
        assert!(
            launcher.cx.debug_bounds(drawn).is_some(),
            "{drawn} is not drawn"
        );
    }
    for gone in ["window-grain", "chin-grain", "window-edge-lit", "window-ring"] {
        assert!(launcher.cx.debug_bounds(gone).is_none(), "{gone} is drawn");
    }
    let grain = launcher.cx.debug_bounds("slab-grain").expect("the slab's grain");
    assert!(
        f32::from(grain.size.height) <= flashrail_native::ui::launcher::LIGHT_BAND,
        "the grain runs past the light's band: {grain:?}"
    );
    // The selected row is the slab (the slab's probe is the row's own): the first, a row above
    // the second.
    let slab = launcher.cx.debug_bounds("slab").expect("the slab");
    let second = launcher.cx.debug_bounds("row-1").expect("the second row");
    assert_eq!(slab.size, second.size, "the slab is not a row");
    assert!(slab.origin.y < second.origin.y, "the slab is not the first row");
    assert!(launcher.cx.debug_bounds("row-0").is_none(), "the first row is not the slab");
    let top = launcher.cx.debug_bounds("slab-edge-top").expect("its top edge");
    assert_eq!(
        (f32::from(top.size.height), top.origin.y),
        (1.0, slab.origin.y),
        "the top edge is one pixel along the slab's top"
    );
    let left = launcher.cx.debug_bounds("slab-edge-left").expect("its left edge");
    assert_eq!(
        (f32::from(left.size.width), left.origin.x),
        (1.0, slab.origin.x),
        "the left edge is one pixel along the slab's left"
    );
    // Moved off, the first row is no slab: no edge light on an unselected row.
    launcher.pressed("down");
    let moved = launcher.cx.debug_bounds("slab").expect("the slab moved");
    assert_eq!(moved.origin, second.origin, "the slab did not move with the selection");
    assert!(
        launcher.cx.debug_bounds("row-0").is_some(),
        "the first row is still the slab"
    );
    assert!(launcher.view.read_with(launcher.cx, |view, _| view.grain_held()));
}

/// "Reduce effects" draws no grain and no fringe and lets the grain's tile go; the slab keeps
/// its edges, each one solid line; the glass themes draw neither.
#[gpui::test]
fn reduced_effects_draw_no_grain_and_no_fringe(cx: &mut TestAppContext) {
    let rows = vec![crate::row("app", "Firefox", "", "Application")];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    assert!(launcher.view.read_with(launcher.cx, |view, _| view.grain_held()));
    spectral(&mut launcher, flashrail_core::preferences::Effects::Reduced);
    for gone in ["slab-fringe", "slab-grain"] {
        assert!(
            launcher.cx.debug_bounds(gone).is_none(),
            "{gone} drawn with effects reduced"
        );
    }
    for kept in ["slab", "slab-edge-top", "slab-edge-left"] {
        assert!(
            launcher.cx.debug_bounds(kept).is_some(),
            "{kept} is missing with effects reduced"
        );
    }
    assert!(
        !launcher.view.read_with(launcher.cx, |view, _| view.grain_held()),
        "the grain's tile is held with effects reduced"
    );
    restyled(
        &mut launcher,
        Appearance {
            theme: Theme::Frost,
            ..Appearance::default()
        },
    );
    for gone in ["slab", "slab-fringe", "slab-grain"] {
        assert!(launcher.cx.debug_bounds(gone).is_none(), "{gone} drawn in Frost");
    }
    assert!(
        launcher.cx.debug_bounds("window-ring").is_some(),
        "Frost draws its own ring"
    );
}

/// Spectral's footer is a row of key hints, each a cap and what it does now: Navigate on the
/// left, then on the right the selected row's Enter words and Actions at the right edge, with no
/// Escape hint (D279); the status line takes Navigate's room while it shows (SECTION-CE 4.6).
#[gpui::test]
fn the_hints_pair_each_key_with_its_word_and_the_status_takes_navigates_room(
    cx: &mut TestAppContext,
) {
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
    assert_eq!(words(&empty, "footer-navigate").as_deref(), Some("Navigate"));
    assert_eq!(words(&empty, "footer-open").as_deref(), Some("Open Application"));
    assert_eq!(words(&empty, "footer-esc"), None, "an Escape hint is drawn");
    assert!(launcher.cx.debug_bounds("footer-esc").is_none());
    // Enter, then Actions at the right edge, the room for Actions kept with nothing to act on.
    let open = launcher.cx.debug_bounds("footer-open").expect("the Enter hint");
    let actions = launcher
        .cx
        .debug_bounds("footer-actions")
        .or_else(|| launcher.cx.debug_bounds("footer-actions-room"))
        .expect("the Actions hint or its room");
    assert!(open.origin.x < actions.origin.x, "Enter is not before Actions");
    let keys = launcher.cx.debug_bounds("footer-keys").expect("the footer's keys");
    assert_eq!(
        actions.origin.x + actions.size.width,
        keys.origin.x + keys.size.width,
        "Actions is not at the right edge"
    );
    launcher.pressed("enter");
    let said = hints(&mut launcher);
    assert_eq!(words(&said, "footer-navigate"), None, "Navigate beside the status line");
    assert!(launcher.cx.debug_bounds("footer-status").is_some());
}

/// The Enter hint names what Enter does on the row selected now, from the brain's words for its
/// kind, and follows the selection: an application, a Windows page, a Control Panel item, a
/// Flashrail command, a file, a folder, an answer, a remembered page, a web search and Quick AI.
#[gpui::test]
fn the_enter_hint_names_each_rows_action_as_the_selection_moves(cx: &mut TestAppContext) {
    let kinds = [
        (crate::row("app", "Firefox", "", "Application"), "Open Application"),
        (crate::row("setting", "Display", "System", "Windows Setting"), "Open Setting"),
        (crate::row("setting", "Mouse", "Hardware", "Control Panel"), "Open Control Panel Item"),
        (crate::row("builtin", "Lock Screen", "", "Command"), "Run Command"),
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
                let mut google = crate::row("websearch", "Google Search", "Web Searches", "Command");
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
        assert_eq!(drawn.as_deref(), Some(*said), "{} ({})", row.title, row.kind);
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
    assert!(rising(&mut launcher), "the light did not rise at the summon");
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(130));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(!rising(&mut launcher), "the light still rising after 120 ms");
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
    let chip = launcher.cx.debug_bounds("shortcut-0").expect("the shortcut chip");
    let kind = launcher.cx.debug_bounds("kind-0").expect("the kind label");
    let gap = f32::from(kind.origin.x) - f32::from(chip.origin.x + chip.size.width);
    assert!((gap - 12.0).abs() < 0.5, "the chip ends {gap} px before the kind");
    assert_eq!(f32::from(chip.size.height), 20.0, "the chip is not one quiet cap");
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
    assert!(launcher.cx.debug_bounds("lead-mark").is_some(), "no mark leads the field");
    assert!(launcher.cx.debug_bounds("menu-lines").is_some(), "no menu glyph in the footer");
    let s = flashrail_native::ui::theme::spectral();
    let ink = |colour: gpui::Hsla| {
        let (r, g, b, a) = flashrail_native::ui::launcher::fill_of(colour);
        [r, g, b, (a * 255.0) as u8]
    };
    // The mark is a vector path in the field, no picture of it anywhere: the footer draws none.
    let marks = launcher
        .view
        .read_with(launcher.cx, |view, _| view.icons().inks_of(MARK, MENU_MARK as u32));
    let lines = launcher.painted_fills("menu-line");
    let lead = launcher.cx.debug_bounds("lead-mark").expect("the mark");
    assert_eq!(f32::from(lead.size.width), LEAD_GLYPH, "the mark is not at the lead's size");
    assert_eq!(LEAD_GLYPH, MENU_MARK, "the mark is drawn at the footer's old size");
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
    assert!(launcher.cx.debug_bounds("lead-mark").is_none(), "Frost lost its magnifier");
}

/// Spectral's keys are quiet caps, one a chord, 20 px tall: the footer's `Ctrl + K` is one cap,
/// and every hint pairs its cap with its words (D274).
#[gpui::test]
fn keycaps_are_one_quiet_cap_per_chord(cx: &mut TestAppContext) {
    let rows = vec![crate::row("app", "Firefox", "", "Application")];
    let mut launcher = open(cx, rows);
    spectral(&mut launcher, flashrail_core::preferences::Effects::Full);
    let cap = launcher.cx.debug_bounds("keycap").expect("a keycap");
    assert_eq!(f32::from(cap.size.height), 20.0, "a keycap is 20 px tall");
    assert!(f32::from(cap.size.width) >= 20.0);
    let chord = ["Ctrl".to_string(), "K".to_string()];
    let colours = flashrail_native::ui::theme::row_colours(Theme::Spectral, 1.0);
    assert_eq!(
        flashrail_native::ui::launcher::chord_caps(&chord, colours, false).len(),
        1,
        "a chord is more than one cap"
    );
    let frost = flashrail_native::ui::theme::row_colours(Theme::Frost, 1.0);
    assert_eq!(flashrail_native::ui::launcher::chord_caps(&chord, frost, false).len(), 2);
}
