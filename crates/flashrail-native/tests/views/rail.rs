//! The AI Chat window's bar and rail as Sill drew them: the window named by the open
//! conversation, the list grouped by calendar day, the bin that forgets on its second press and
//! lets go of the first, and the empty list saying so.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::chat::{local_midnight, Summary};
use flashrail_core::presenter::Look;
use flashrail_native::ui::ask::brain::{AskBrain, AskCall, FakeAskBrain};
use flashrail_native::ui::ask::AskView;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

fn open(
    cx: &mut TestAppContext,
    list: Vec<Summary>,
) -> (Entity<AskView>, &mut VisualTestContext, Arc<FakeAskBrain>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let look = Look::of(&flashrail_core::preferences::Appearance::default());
        flashrail_native::ui::theme::apply(look, Default::default(), cx);
    });
    let fake = Arc::new(FakeAskBrain::new());
    *fake.conversations.lock().unwrap() = list;
    let brain: Arc<dyn AskBrain> = fake.clone();
    let look = Look::of(&flashrail_core::preferences::Appearance::default());
    let face = flashrail_native::ui::theme::typeface(look.font, Default::default());
    let (view, vcx) = cx.add_window_view(|window, cx| AskView::new(brain, look, face, false, window, cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    (view, vcx, fake)
}

fn said(id: &str, title: &str, age: i64, open: bool) -> Summary {
    Summary {
        id: id.into(),
        title: title.into(),
        replies: 2,
        age,
        open,
        ..Default::default()
    }
}

fn since_midnight() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0);
    now - local_midnight()
}

/// The window is called by the conversation open in it, and by its own name with none open.
#[gpui::test]
fn the_bar_names_the_open_conversation(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(
        cx,
        vec![
            said("a", "Draft release notes", 120, false),
            said("b", "Zero-copy PNG decoding", 60, true),
        ],
    );
    view.read_with(vcx, |v, _| assert_eq!(v.chat_title(), "Zero-copy PNG decoding"));
    assert!(vcx.debug_bounds("ask-title").is_some());
    assert!(vcx.debug_bounds("ask-who").is_some(), "who answers sits in the bar");

    vcx.update(|_, cx| {
        view.update(cx, |v, _| {
            for row in &mut v.conversations {
                row.open = false;
            }
        })
    });
    view.read_with(vcx, |v, _| assert_eq!(v.chat_title(), "AI Chat"));
}

/// A conversation from ten minutes before midnight is yesterday's, however few hours ago that
/// was, and the list reads newest first under each day.
#[gpui::test]
fn the_rail_groups_by_calendar_day(cx: &mut TestAppContext) {
    let today = since_midnight();
    let (view, vcx, _) = open(
        cx,
        vec![
            said("old", "Last week's question", today + 86_400 + 600, false),
            said("late", "Asked late last night", today + 600, false),
            said("now", "Just now", 30, false),
            said("hour", "An hour ago", 3_600.min(today.max(31) - 1), false),
        ],
    );
    let days = view.read_with(vcx, |v, _| v.rail_days());
    assert_eq!(
        days,
        vec![
            ("Today", vec!["Just now".to_string(), "An hour ago".to_string()]),
            ("Yesterday", vec!["Asked late last night".to_string()]),
            ("Earlier", vec!["Last week's question".to_string()]),
        ]
    );
}

/// The bin arms on its first press and forgets on the second; armed and left alone, it lets go.
#[gpui::test]
fn the_bin_forgets_on_its_second_press_and_lets_go_of_the_first(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, vec![said("a", "Draft release notes", 120, false)]);
    let bin = vcx.debug_bounds("ask-del-a").expect("the row has a bin");

    vcx.simulate_click(bin.center(), Modifiers::none());
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.forget_armed(), Some("a")));
    assert!(!fake.calls().contains(&AskCall::Forget("a".into())));

    vcx.executor().advance_clock(Duration::from_secs(5));
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.forget_armed(), None, "an armed bin lets go"));

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let bin = vcx.debug_bounds("ask-del-a").expect("the row has a bin");
    vcx.simulate_click(bin.center(), Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_click(bin.center(), Modifiers::none());
    vcx.run_until_parked();
    assert!(fake.calls().contains(&AskCall::Forget("a".into())));
    view.read_with(vcx, |v, _| assert!(v.rail_days().is_empty()));
}

/// With nothing kept, the rail says so instead of standing empty.
#[gpui::test]
fn an_empty_rail_says_nothing_has_been_asked(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, Vec::new());
    view.read_with(vcx, |v, _| assert!(v.rail_days().is_empty()));
    assert!(vcx.debug_bounds("ask-rail-empty").is_some());
}
