//! The tooltip: shown once the pointer has rested on its element, gone as it leaves or presses,
//! placed above the element when there is room.

use std::time::Duration;

use gpui::{point, px, Modifiers, TestAppContext};
use flashrail_native::ui::brain::FakeBrain;
use flashrail_native::ui::launcher::HintOn;

use crate::{open_over, row, Launcher};

/// The tooltip on screen, drawn first so the elements it hangs from are where they are drawn.
pub fn tooltip(launcher: &mut Launcher) -> Option<(HintOn, String)> {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.hint_shown())
}

/// The clock moved on by `ms`, and everything waiting on it run.
pub fn later(launcher: &mut Launcher, ms: u64) {
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(ms));
    launcher.cx.run_until_parked();
}

/// The extension-updates row after a batch that failed, with its whole reason behind its line.
fn failed_batch(cx: &mut TestAppContext) -> Launcher<'_> {
    use flashrail_core::store::updates::{Failure, Standing};
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind, row("app", "Notepad", "", "Application")]);
    let launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.extension_updates(
                &Standing {
                    failed: vec![Failure {
                        title: "Git".into(),
                        why: "npm was not found\nInstall Node".into(),
                    }],
                    ..Standing::default()
                },
                cx,
            )
        })
    });
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
}

/// The updates row's second line shows the whole of what the batch left once the pointer has
/// rested on it for 220 ms, not a moment before, above the line; leaving it, or pressing it,
/// takes it down.
#[gpui::test]
fn the_updates_lines_tooltip_shows_after_a_rest_and_goes_on_leaving_or_pressing(
    cx: &mut TestAppContext,
) {
    let mut launcher = failed_batch(cx);
    assert_eq!(tooltip(&mut launcher), None);
    let line = launcher
        .cx
        .debug_bounds("update-line")
        .expect("the updates row's second line");
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 219);
    assert_eq!(tooltip(&mut launcher), None, "shown before its rest");
    later(&mut launcher, 1);
    let whole = "Git: npm was not found Git: npm was not found\nInstall Node".to_string();
    assert_eq!(
        tooltip(&mut launcher),
        Some((HintOn::UpdateOutcome, whole.clone()))
    );
    let drawn = launcher
        .cx
        .debug_bounds("tooltip")
        .expect("the tooltip drawn");
    assert!(
        f32::from(drawn.bottom()) <= f32::from(line.top()) - 6.0 + 0.5,
        "the tooltip ends at {:?}, not 6 above the line at {:?}",
        drawn.bottom(),
        line.top()
    );
    assert!(
        f32::from(drawn.size.width) <= 260.0,
        "wider than a tooltip may be"
    );
    // Off the line, onto the window's surface below the list's rows.
    launcher
        .cx
        .simulate_mouse_move(point(px(40.), px(400.)), None, Modifiers::none());
    assert_eq!(tooltip(&mut launcher), None, "leaving the line kept it");
    // Back again, and a press takes it down at once.
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 220);
    assert!(tooltip(&mut launcher).is_some());
    launcher
        .cx
        .simulate_mouse_down(line.center(), gpui::MouseButton::Left, Modifiers::none());
    assert_eq!(tooltip(&mut launcher), None, "a press kept it");
}

/// A break in a tooltip's words is a space, as v0.4.8's bubble (`white-space: normal`) sets it:
/// the bubble is as tall as the words shape to with the break collapsed, not with it kept.
#[gpui::test]
fn a_break_in_the_tooltips_words_is_a_space(cx: &mut TestAppContext) {
    use flashrail_core::launcher::hint::{INSET_X, INSET_Y, MAX_WIDTH};
    use flashrail_native::ui::launcher::{META_LINE, META_SIZE};
    let mut launcher = failed_batch(cx);
    let line = launcher
        .cx
        .debug_bounds("update-line")
        .expect("the updates row's second line");
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 220);
    let (_, words) = tooltip(&mut launcher).expect("the tooltip is shown");
    assert!(words.contains('\n'), "the fixture has no break: {words:?}");
    let drawn = launcher
        .cx
        .debug_bounds("tooltip")
        .expect("the tooltip drawn");
    let heights = launcher.cx.update(|window, _| {
        let tall = |text: String| {
            let run = window.text_style().to_run(text.len());
            let lines = window
                .text_system()
                .shape_text(
                    gpui::SharedString::from(text),
                    px(META_SIZE),
                    &[run],
                    Some(px(MAX_WIDTH - 2.0 * INSET_X)),
                    None,
                )
                .expect("shaped");
            lines
                .iter()
                .map(|line| f32::from(line.size(px(META_LINE)).height))
                .sum::<f32>()
                + 2.0 * INSET_Y
        };
        let collapsed = words.split_whitespace().collect::<Vec<_>>().join(" ");
        (tall(collapsed), tall(words.clone()))
    });
    assert_ne!(heights.0, heights.1, "the break changes nothing, so this proves nothing");
    assert_eq!(
        f32::from(drawn.size.height),
        heights.0,
        "the tooltip is not as tall as its words collapsed ({} kept)",
        heights.1
    );
}

/// The tooltip goes with the line it describes: rows that change with no key and no pointer
/// move (the index read again) take the updates row away, and with it the tooltip, though no
/// leave ever came for the line.
#[gpui::test]
fn the_tooltip_goes_when_its_line_is_no_longer_drawn(cx: &mut TestAppContext) {
    let mut launcher = failed_batch(cx);
    let line = launcher
        .cx
        .debug_bounds("update-line")
        .expect("the updates row's second line");
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 220);
    assert!(tooltip(&mut launcher).is_some(), "the tooltip is not shown");
    launcher
        .brain
        .set_rows(vec![row("app", "Notepad", "", "Application")]);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.index_changed(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(
        launcher.ids(),
        ["app:Notepad"],
        "the updates row is still drawn"
    );
    // The very frame drawn without the line (the test window draws it as the rows change)
    // draws no tooltip and lets it go: no later frame is needed, and none may come.
    assert!(
        launcher.cx.debug_bounds("tooltip").is_none(),
        "the frame drawn after the rows changed drew the tooltip"
    );
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.hint_shown()),
        None,
        "the frame drawn after the rows changed kept the tooltip"
    );
    assert_eq!(
        tooltip(&mut launcher),
        None,
        "the tooltip outlived the frame that stopped drawing its line"
    );
    assert!(
        launcher.cx.debug_bounds("tooltip").is_none(),
        "the tooltip was drawn over rows it does not describe"
    );
}

/// A rest the pointer leaves before its time shows nothing, even once its time has passed; a
/// rest begun again counts from its own start, not the first one's.
#[gpui::test]
fn a_rest_cut_short_shows_no_tooltip(cx: &mut TestAppContext) {
    let mut launcher = failed_batch(cx);
    let line = launcher
        .cx
        .debug_bounds("update-line")
        .expect("the updates row's second line");
    let away = point(px(40.), px(400.));
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 100);
    launcher
        .cx
        .simulate_mouse_move(away, None, Modifiers::none());
    later(&mut launcher, 300);
    assert_eq!(tooltip(&mut launcher), None);
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 100);
    launcher
        .cx
        .simulate_mouse_move(away, None, Modifiers::none());
    later(&mut launcher, 50);
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 100);
    assert_eq!(
        tooltip(&mut launcher),
        None,
        "the first rest's time showed the second rest's tooltip early"
    );
    later(&mut launcher, 120);
    assert!(
        tooltip(&mut launcher).is_some(),
        "the second rest never showed it"
    );
}

/// A host for one tooltip and the element it describes, drawn or not.
struct Host {
    line_at: Option<f32>,
    noted: flashrail_native::ui::placed::Noted,
    gone: std::rc::Rc<std::cell::Cell<usize>>,
}

impl gpui::Render for Host {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{div, prelude::*};
        self.noted.borrow_mut().clear();
        let noted = self.noted.clone();
        let gone = self.gone.clone();
        let line = self.line_at.map(|top| {
            let noted = noted.clone();
            gpui::canvas(
                move |bounds, _, _| noted.borrow_mut().push((HintOn::UpdateOutcome, bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .left(px(40.))
            .top(px(top))
            .w(px(100.))
            .h(px(20.))
        });
        div()
            .size_full()
            .relative()
            .children(line)
            .child(flashrail_native::ui::placed::Placed::new(
                div()
                    .debug_selector(|| "placed".to_string())
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(50.))
                    .h(px(20.)),
                HintOn::UpdateOutcome,
                noted,
                (50., 20.),
                move |_, _| gone.set(gone.get() + 1),
            ))
    }
}

/// The tooltip is placed from where its element is drawn in the same frame, and in the frame
/// that no longer draws its element it draws nothing and lets go: no second frame is needed.
#[gpui::test]
fn the_tooltip_follows_its_element_within_the_frame(cx: &mut TestAppContext) {
    use flashrail_core::launcher::hint::GAP;
    let gone = std::rc::Rc::new(std::cell::Cell::new(0));
    let host = Host {
        line_at: Some(200.),
        noted: Default::default(),
        gone: gone.clone(),
    };
    let (view, cx) = cx.add_window_view(|_, _| host);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let drawn = cx.debug_bounds("placed").expect("the tooltip is drawn");
    assert_eq!(
        f32::from(drawn.origin.y),
        200. - 20. - GAP,
        "not above its line"
    );
    // The line moves down; the very frame that moves it places the tooltip over it.
    cx.update(|window, cx| {
        view.update(cx, |host, _| host.line_at = Some(300.));
        window.draw(cx).clear(cx)
    });
    let drawn = cx.debug_bounds("placed").expect("the tooltip is drawn");
    assert_eq!(
        f32::from(drawn.origin.y),
        300. - 20. - GAP,
        "placed from the frame before"
    );
    // The line goes; the very frame without it draws no tooltip and lets it go.
    cx.update(|window, cx| {
        view.update(cx, |host, _| host.line_at = None);
        window.draw(cx).clear(cx)
    });
    assert!(
        cx.debug_bounds("placed").is_none(),
        "drawn in the frame that no longer draws its element"
    );
    assert_eq!(gone.get(), 1, "the tooltip was not let go");
}
