//! The AI Chat window's bar and rail as Sill drew them: the window named by the open
//! conversation, the list grouped by calendar day, the bin that forgets on its second press and
//! lets go of the first, and the empty list saying so.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::chat::{local_midnight, Summary};
use flashrail_core::presenter::Look;
use flashrail_native::ui::ask::brain::{AskBrain, AskCall, FakeAskBrain};
use flashrail_native::ui::ask::AskView;
use gpui::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};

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
            v.shown_chat = None;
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

/// Pinned conversations sit first under a "Pinned" head, sorted newest-first, and keyboard
/// selection follows the row's id across pinning.
#[gpui::test]
fn the_rail_puts_pinned_conversations_first_in_a_pinned_group(cx: &mut TestAppContext) {
    let today = since_midnight();
    let mut old_pin = said("p1", "Pinned earlier", today + 86_400 + 600, false);
    old_pin.pinned = true;
    let mut newer_pin = said("p2", "Pinned yesterday", today + 600, false);
    newer_pin.pinned = true;
    let (view, vcx, fake) = open(
        cx,
        vec![
            old_pin,
            said("today", "Today's question", 30, true),
            newer_pin,
            said("earlier", "Unpinned earlier", today + 86_400 + 900, false),
        ],
    );
    vcx.update(|_, cx| flashrail_native::ui::ask::intercept_ask_keys(&view, |_| true, cx));
    assert!(vcx.debug_bounds("ask-rail-head-pinned").is_some());
    assert_eq!(
        view.read_with(vcx, |v, _| v.rail_days()),
        vec![
            (
                "Pinned",
                vec!["Pinned yesterday".to_string(), "Pinned earlier".to_string()]
            ),
            ("Today", vec!["Today's question".to_string()]),
            ("Earlier", vec!["Unpinned earlier".to_string()]),
        ]
    );

    vcx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.apply_intent(
                flashrail_core::commands::ai::AskOpen::Conversations,
                window,
                cx,
            )
        })
    });
    vcx.run_until_parked();
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("down");
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.sidebar_selected_id(), Some("today")));

    // Pinning another row ("earlier") moves it into Pinned while selection stays on "today".
    {
        let mut list = fake.conversations.lock().unwrap();
        if let Some(item) = list.iter_mut().find(|c| c.id == "earlier") {
            item.pinned = true;
        }
    }
    vcx.update(|_, cx| {
        let updated = fake.conversations.lock().unwrap().clone();
        view.update(cx, |v, cx| {
            v.conversations = updated;
            cx.notify();
        });
    });
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| assert_eq!(v.sidebar_selected_id(), Some("today")));
}

/// With the rail open, a long conversation title starts inside the main pane to the right
/// of the rail hairline and never crosses over the vertical divider.
#[gpui::test]
fn the_title_never_crosses_the_rail_hairline(cx: &mut TestAppContext) {
    let (_view, vcx, _) = open(
        cx,
        vec![said(
            "a",
            "how much space do i have on my ssd right now across every drive",
            60,
            true,
        )],
    );
    let rail = vcx
        .debug_bounds("ask-sidebar")
        .expect("rail is open by default");
    let title = vcx
        .debug_bounds("ask-title")
        .expect("title sits in the main pane header");
    let who = vcx
        .debug_bounds("ask-who")
        .expect("who capsule sits on the right");
    assert!(
        title.left() >= rail.right(),
        "title left ({:?}) must stay right of the rail hairline ({:?})",
        title.left(),
        rail.right()
    );
    assert!(
        title.right() <= who.left(),
        "title right ({:?}) must truncate before the who capsule ({:?})",
        title.right(),
        who.left()
    );
}

/// At the narrowest 560 px width with the rail open, the who capsule stays capped inside
/// the main pane and never overlaps the vertical rail hairline.
#[gpui::test]
fn narrow_ai_chat_caps_who_pill_inside_main_pane(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(
        cx,
        vec![said("a", "Short title", 60, true)],
    );
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.ready.model = "anthropic/claude-opus-4-6-extended-preview".into();
            cx.notify();
        });
    });
    vcx.simulate_resize(size(px(560.0), px(720.0)));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let rail = vcx
        .debug_bounds("ask-sidebar")
        .expect("rail is open");
    let who = vcx
        .debug_bounds("ask-who")
        .expect("who capsule sits in the bar");
    assert!(
        who.left() >= rail.right(),
        "narrow who capsule left ({:?}) must stay right of the rail hairline ({:?})",
        who.left(),
        rail.right()
    );
}
