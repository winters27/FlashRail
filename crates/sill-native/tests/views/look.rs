//! The look: a theme's chroma wash drawn under the launcher's contents where the theme has one,
//! at its strength, and the face the preferences name.

use gpui::TestAppContext;
use sill_core::preferences::{Appearance, InterfaceFont, Theme};
use sill_core::presenter::Look;
use sill_native::ui::theme::{typeface, Loaded};

use crate::{open, Launcher};

/// The launcher restyled to `appearance`, then drawn.
fn restyled(launcher: &mut Launcher, appearance: Appearance) {
    let look = Look::of(&appearance);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_colours(
                sill_native::ui::theme::row_colours(look.theme, look.glass_strength),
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
