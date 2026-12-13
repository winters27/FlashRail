//! The first-run welcome in the Settings window: its way from the first step into the launcher,
//! by keys and by pointer, what each step changes, and what leaving it early does.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::preferences::{Appearance, Preferences, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::widgets::row::WORLD_CLOCK;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, SettingsCall};
use flashrail_native::ui::settings::events::SettingsChanges;
use flashrail_native::ui::settings::onboarding::{self, Step};
use flashrail_native::ui::settings::search::PanelId;
use flashrail_native::ui::settings::{intercept_settings_keys, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};

struct Welcome<'a> {
    view: Entity<SettingsView>,
    cx: &'a mut VisualTestContext,
    brain: Arc<FakeSettingsBrain>,
}

fn settings(cx: &mut TestAppContext) -> Welcome<'_> {
    let brain = Arc::new(FakeSettingsBrain::new());
    let look = Look::of(&Appearance::default());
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
    cx.simulate_resize(size(px(1040.0), px(780.0)));
    cx.run_until_parked();
    Welcome { view, cx, brain }
}

fn first_run(cx: &mut TestAppContext) -> Welcome<'_> {
    let mut welcome = settings(cx);
    welcome.cx.update(|window, cx| {
        welcome.view.update(cx, |view, cx| {
            view.navigate_deep_link(onboarding::WELCOME, window, cx)
        })
    });
    welcome.stand();
    welcome
}

impl Welcome<'_> {
    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    /// Lets whatever is on its way arrive.
    fn stand(&mut self) {
        self.draw();
        self.cx.executor().advance_clock(Duration::from_millis(1500));
        self.draw();
    }

    fn press(&mut self, key: &str) {
        self.cx.simulate_keystrokes(key);
        self.stand();
    }

    fn click(&mut self, probe: &'static str) {
        let at = self
            .cx
            .debug_bounds(probe)
            .unwrap_or_else(|| panic!("{probe} is drawn"))
            .center();
        self.cx.simulate_click(at, Modifiers::none());
    }

    fn step(&self) -> Option<Step> {
        self.view
            .read_with(&*self.cx, |view, _| view.welcome().map(|open| open.step()))
    }

    fn prefs(&self) -> Preferences {
        self.view
            .read_with(&*self.cx, |view, _| view.prefs().clone())
    }

    fn opened(&self) -> Vec<Option<String>> {
        self.brain
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                SettingsCall::OpenLauncher(command) => Some(command),
                _ => None,
            })
            .collect()
    }
}

#[gpui::test]
fn enter_goes_through_every_step_and_into_the_launcher(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    for step in Step::ALL {
        assert_eq!(welcome.step(), Some(step));
        assert!(welcome.opened().is_empty());
        if step == Step::More {
            welcome.cx.simulate_keystrokes("enter");
        } else {
            welcome.press("enter");
        }
    }
    assert_eq!(welcome.opened(), [None]);
}

#[gpui::test]
fn the_buttons_and_the_steps_along_the_foot_lead_where_they_say(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    assert!(welcome.cx.debug_bounds("launcher-portrait").is_some());
    assert!(welcome.cx.debug_bounds("welcome-back").is_none(), "nothing before the first");
    welcome.click("welcome-next");
    welcome.stand();
    assert_eq!(welcome.step(), Some(Step::Shortcut));
    welcome.click("welcome-back");
    welcome.stand();
    assert_eq!(welcome.step(), Some(Step::Welcome));
    welcome.click("welcome-step-Widgets");
    welcome.stand();
    assert_eq!(welcome.step(), Some(Step::Widgets));
    welcome.click("welcome-skip");
    assert_eq!(welcome.opened(), [None], "skipping opens the launcher too");
}

#[gpui::test]
fn the_arrows_turn_the_steps_and_stop_at_both_ends(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    welcome.press("left");
    assert_eq!(welcome.step(), Some(Step::Welcome));
    for _ in 0..6 {
        welcome.press("right");
    }
    assert_eq!(welcome.step(), Some(Step::More), "only Enter or the button leaves");
    assert!(welcome.opened().is_empty());
    welcome.press("backspace");
    assert_eq!(welcome.step(), Some(Step::Widgets));
}

#[gpui::test]
fn tab_reaches_a_theme_and_enter_wears_it(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    welcome.press("right");
    welcome.press("right");
    assert_eq!(welcome.step(), Some(Step::Look));
    let before = welcome.prefs().appearance.theme;
    welcome.press("tab");
    welcome.press("tab");
    welcome.press("enter");
    let after = welcome.prefs().appearance.theme;
    assert_ne!(after, before);
    assert_eq!(after, Theme::Frost);
    assert_eq!(welcome.step(), Some(Step::Look), "Enter on a card stays on the step");
}

#[gpui::test]
fn settings_own_shortcuts_do_not_reach_the_page_behind(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    for key in ["/", "a", "down", "up"] {
        welcome.press(key);
    }
    assert_eq!(welcome.step(), Some(Step::Welcome));
    welcome.press("enter");
    assert_eq!(
        welcome.step(),
        Some(Step::Shortcut),
        "the search field of the page behind took the keyboard"
    );
}

#[gpui::test]
fn the_shortcut_step_says_what_windows_answered_and_follows_a_change(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    let headline = |welcome: &Welcome| {
        welcome.view.read_with(&*welcome.cx, |view, _| {
            view.welcome()
                .and_then(|open| open.said())
                .map(|said| (said.opening.headline.clone(), said.summon_taken))
        })
    };
    assert_eq!(
        headline(&welcome),
        Some(("Tap the Windows key to open FlashRail".to_string(), false))
    );
    let changed = welcome.brain.with_state(|state| {
        state.prefs.hotkey.open = vec!["Alt+Space".into()];
        state.conflicts = vec!["Alt+Space".into()];
        state.prefs.clone()
    });
    welcome.view.update(welcome.cx, |view, cx| {
        view.apply_changes(
            SettingsChanges {
                preferences: Some(changed),
                ..Default::default()
            },
            cx,
        )
    });
    welcome.draw();
    assert_eq!(
        headline(&welcome),
        Some(("Press Alt+Space to open FlashRail".to_string(), true))
    );
}

#[gpui::test]
fn a_widget_that_needs_setting_up_is_set_up_on_the_spot(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    for _ in 0..3 {
        welcome.press("right");
    }
    let in_row = |welcome: &Welcome, id: &str| {
        welcome
            .prefs()
            .widgets
            .row_or_pins()
            .iter()
            .any(|card| card.id == id)
    };
    assert!(!in_row(&welcome, WORLD_CLOCK));
    welcome.click("widget-offer-flashrail:worldclock");
    welcome.stand();
    assert!(in_row(&welcome, WORLD_CLOCK));
    assert!(
        welcome.cx.debug_bounds("widget-open-title").is_some(),
        "its cities are asked for here"
    );
    welcome.press("escape");
    assert!(welcome.cx.debug_bounds("widget-open-title").is_none());
    assert_eq!(welcome.step(), Some(Step::Widgets), "and Escape goes back one thing only");
}

#[gpui::test]
fn the_last_step_opens_the_store_or_the_ai_settings(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    for _ in 0..4 {
        welcome.press("right");
    }
    welcome.click("welcome-ai");
    welcome.stand();
    assert_eq!(welcome.step(), None);
    assert_eq!(
        welcome.view.read_with(&*welcome.cx, |view, _| view.active_panel()),
        PanelId::Ai
    );
    welcome.cx.update(|window, cx| {
        welcome
            .view
            .update(cx, |view, cx| onboarding::open(view, false, window, cx))
    });
    welcome.stand();
    for _ in 0..4 {
        welcome.press("right");
    }
    welcome.click("welcome-store");
    assert_eq!(welcome.opened(), [Some("flashrail:store".to_string())]);
}

#[gpui::test]
fn seen_again_from_about_it_goes_back_there(cx: &mut TestAppContext) {
    let mut welcome = settings(cx);
    welcome.cx.update(|window, cx| {
        welcome.view.update(cx, |view, cx| {
            view.select_panel(PanelId::About, None, window, cx);
            onboarding::open(view, true, window, cx);
        })
    });
    welcome.stand();
    welcome.press("right");
    welcome.press("escape");
    assert_eq!(welcome.step(), None);
    assert_eq!(
        welcome.view.read_with(&*welcome.cx, |view, _| view.active_panel()),
        PanelId::About
    );
    assert!(welcome.opened().is_empty());
}

#[gpui::test]
fn the_way_on_stays_in_the_smallest_window(cx: &mut TestAppContext) {
    let mut welcome = first_run(cx);
    welcome.cx.simulate_resize(size(px(620.0), px(500.0)));
    welcome.stand();
    for step in Step::ALL {
        let next = welcome.cx.debug_bounds("welcome-next").expect("drawn");
        let first = welcome
            .cx
            .debug_bounds("welcome-step-Welcome")
            .expect("drawn");
        let leftmost = welcome
            .cx
            .debug_bounds("welcome-skip")
            .or_else(|| welcome.cx.debug_bounds("welcome-back"))
            .expect("drawn");
        let last = welcome
            .cx
            .debug_bounds("welcome-step-Extras")
            .expect("drawn");
        assert!(next.right() <= px(620.0) && next.bottom() <= px(500.0), "{step:?}");
        assert!(first.left() >= px(0.0));
        assert!(last.right() <= leftmost.left(), "{step:?}: the steps run under the buttons");
        if step != Step::More {
            welcome.press("right");
        }
    }
}
