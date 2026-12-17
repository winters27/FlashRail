//! Headless GPUI view tests for Wave 1 native views:
//! 1. Embedded Emoji Picker (`LauncherMode::Emoji`)
//! 2. Embedded Clipboard History (`LauncherMode::Clipboard`)
//! 3. Standalone AI Chat & Conversations (`AskView` + lossless `AskEvents`)

use std::sync::Arc;

use flashrail_core::ai::approval::Asking;
use flashrail_core::ai::chat::{Finished, Spent, Step, Summary, TurnBegun, Used};
use flashrail_core::ai::openai::Part;
use flashrail_core::clipboard::kind::Kind;
use flashrail_core::clipboard::monitor::Skipped;
use flashrail_core::clipboard::store::Entry;
use flashrail_core::commands::ai::AskOpen;
use flashrail_core::emoji::{emoji_shortcode, Primary, Tone};
use flashrail_core::presenter::{Look, Summon};
use flashrail_native::ui::ask::brain::{AskBrain, AskCall, FakeAskBrain};
use flashrail_native::ui::ask::events::{AskChanges, AskStreamEvent};
use flashrail_native::ui::ask::{intercept_ask_keys, AskView};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::clipboard::parse_css_color;
use flashrail_native::ui::launcher::LauncherMode;
use gpui::TestAppContext;

use crate::{open_over, Launcher};

fn summoned_for(launcher: &mut Launcher, request: Summon) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned_for(&request, window, cx)));
    launcher.cx.run_until_parked();
}

#[gpui::test]
fn emoji_picker_navigates_switches_tone_and_picks_cleanly(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_emoji_recent(vec!["emoji:\u{1F525}".into(), "emoji:\u{1F389}".into()]);
    let mut launcher = open_over(cx, brain.clone());

    summoned_for(&mut launcher, Summon::Run("flashrail:emoji".into()));
    let (in_emoji, count) = launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::Emoji(s) => (true, s.items.len()),
        _ => (false, 0),
    });
    assert!(in_emoji, "Summon::Run(flashrail:emoji) must enter Emoji mode");
    assert!(count > 100, "Emoji corpus should populate grid items");

    // ArrowRight moves selection in empty query; Ctrl+3 persists MediumLight tone.
    launcher.pressed("right");
    let sel_after_right = launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::Emoji(s) => s.selected,
        _ => 0,
    });
    assert_eq!(sel_after_right, 1);

    launcher.pressed("ctrl-3");
    assert!(
        launcher
            .calls()
            .contains(&BrainCall::EmojiSetTone(Tone::MediumLight)),
        "Ctrl+3 must persist MediumLight skin tone"
    );

    // Enter picks with default Primary (None), Ctrl+C explicitly copies (Some(Primary::Copy)).
    launcher.pressed("enter");
    assert!(
        launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::EmojiPick(_, _, None))),
        "Enter in Emoji Picker must pick with action=None (respecting Primary preference)"
    );
    launcher.pressed("ctrl-c");
    assert!(
        launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::EmojiPick(_, _, Some(Primary::Copy)))),
        "Ctrl+C in Emoji Picker must pick with action=Some(Primary::Copy)"
    );

    // O(1) shortcode lookup returns canonical shortcode for common emoji.
    assert_eq!(emoji_shortcode("emoji:\u{1F525}"), ":fire:");

    // Typing filters the grid; first Escape clears query, second Escape returns to Root.
    launcher.typed("fire");
    assert_eq!(launcher.query(), "fire");
    launcher.pressed("escape");
    assert_eq!(launcher.query(), "");
    assert!(matches!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Emoji(_))),
        true
    ));
    launcher.pressed("escape");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));

    // Hiding while in Emoji Picker returns cleanly to Root AND refreshes root rows (Finding #2).
    summoned_for(&mut launcher, Summon::Run("flashrail:emoji".into()));
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
    assert!(
        launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::Search(q) if q.is_empty())),
        "put_away from Emoji Picker must trigger an empty root search so next summon is fresh"
    );
}

#[gpui::test]
fn clipboard_history_filters_pins_merges_and_persists_across_hide(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let now = 1_796_780_000i64;
    brain.set_clipboard_entries(vec![
        Entry {
            id: 1,
            kind: Kind::Text,
            text: "Hello from FlashRail clipboard".into(),
            first_seen: now - 120,
            last_seen: now - 60,
            uses: 2,
            pinned: true,
            app: Some("Code.exe".into()),
            app_path: None,
            bytes: 30,
            rich: true,
            title: None,
        },
        Entry {
            id: 2,
            kind: Kind::Color,
            text: "#7FE7FF".into(),
            first_seen: now - 300,
            last_seen: now - 180,
            uses: 1,
            pinned: false,
            app: Some("Figma.exe".into()),
            app_path: None,
            bytes: 7,
            rich: false,
            title: None,
        },
    ]);
    brain.set_clipboard_skipped(Some(Skipped {
        what: "API token".into(),
        length: 48,
    }));

    let mut launcher = open_over(cx, brain.clone());
    summoned_for(&mut launcher, Summon::Run("flashrail:clipboard".into()));

    let (in_clip, entry_count, has_skip) =
        launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
            LauncherMode::Clipboard(s) => (true, s.entries.len(), s.skipped.is_some()),
            _ => (false, 0, false),
        });
    assert!(in_clip, "Summon::Run(flashrail:clipboard) must enter Clipboard mode");
    assert_eq!(entry_count, 2);
    assert!(has_skip, "Skipped credential notice should load on open");

    // Ctrl+Delete protects pinned entry #1 from accidental deletion while pinned.
    launcher.pressed("ctrl-delete");
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::ClipboardDelete(1))),
        "Ctrl+Delete must not delete a pinned clipboard entry"
    );

    // Enter pastes, Ctrl+Shift+Enter pastes plain text, Ctrl+P toggles pin.
    launcher.pressed("enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::ClipboardPaste(1, true, false)));
    launcher.pressed("ctrl-shift-enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::ClipboardPaste(1, true, true)));
    launcher.pressed("ctrl-p");
    assert!(launcher
        .calls()
        .contains(&BrainCall::ClipboardPin(1, false)));

    // Shift+Down multi-picks entries 1 and 2, and Ctrl+M merges them.
    launcher.pressed("shift-down");
    launcher.pressed("ctrl-m");
    assert!(
        launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::ClipboardMerge(ids) if ids.len() == 2)),
        "Shift+Down + Ctrl+M must merge the two picked clipboard entries"
    );

    // Non-ASCII hex color strings never panic in parse_css_color (Finding #7).
    assert!(parse_css_color("#\u{1F525}").is_none());
    assert!(parse_css_color("#\u{00E9}a").is_none());
    assert!(parse_css_color("#7FE7FF").is_some());

    // Ctrl+T cycles kind filter from All -> Text.
    launcher.pressed("ctrl-t");
    assert!(launcher
        .calls()
        .contains(&BrainCall::ClipboardSearch(String::new(), Some("text".into()))));

    // Clipboard mode persists across hide (put_away).
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Clipboard(_))),
        "Clipboard History stays open across hide unless reset_on_summon runs"
    );
}

#[gpui::test]
fn ask_view_streams_ordered_parts_and_guards_approval_settle(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let look = Look::of(&flashrail_core::preferences::Appearance::default());
        flashrail_native::ui::theme::apply(look, Default::default(), cx);
    });

    let fake = Arc::new(FakeAskBrain::new());
    *fake.conversations.lock().unwrap() = vec![Summary {
        id: "c1".into(),
        title: "Refactor build pipeline".into(),
        replies: 2,
        age: 120,
        open: true,
        ..Default::default()
    }];
    let brain: Arc<dyn AskBrain> = fake.clone();
    let look = Look::of(&flashrail_core::preferences::Appearance::default());
    let face = flashrail_native::ui::theme::typeface(look.font, Default::default());

    let (view, vcx) = cx.add_window_view(|window, cx| {
        let mut v = AskView::new(brain, look, face, false, window, cx);
        v.apply_intent(AskOpen::Ask("Check status".into()), window, cx);
        v
    });
    vcx.update(|_, cx| intercept_ask_keys(&view, |_| true, cx));
    vcx.run_until_parked();

    assert!(fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Ask(_, q) if q == "Check status")));

    // Feed interleaved streaming events: Turn -> Thinking -> Using -> Used -> Said -> Done.
    let token = fake.last_token();
    let mut done = Finished::default();
    done.spent = Spent {
        input: 400,
        output: 120,
        cost: Some(0.0024),
        unpriced: 0,
        rate: Some(64.0),
        answers: 1,
        generating_ms: 1875,
        ..Default::default()
    };
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream: vec![
                        AskStreamEvent::Turn(TurnBegun {
                            token,
                            conversation: "c1".into(),
                        }),
                        AskStreamEvent::Thinking("Checking repo state...".into()),
                        AskStreamEvent::Using(Step {
                            id: "s1".into(),
                            tool: "git_status".into(),
                            subject: "worktree".into(),
                        }),
                        AskStreamEvent::Used(Used {
                            id: "s1".into(),
                            ok: true,
                        }),
                        AskStreamEvent::Said("All clean.".into()),
                        AskStreamEvent::Done(done),
                    ],
                    preferences: None,
                    system_settings: None,
                    catalog: None,
                },
                cx,
            );
        });
    });
    vcx.run_until_parked();

    view.read_with(vcx, |v, _| {
        assert!(!v.streaming);
        assert_eq!(v.turns.len(), 2);
        assert_eq!(v.turns[1].role, "assistant");
        assert_eq!(v.turns[1].text, "All clean.");
        assert_eq!(v.turns[1].parts.len(), 3);
        assert!(matches!(v.turns[1].parts[0], Part::Thinking { .. }));
        assert!(matches!(
            v.turns[1].parts[1],
            Part::Step { ok: Some(true), .. }
        ));
        assert!(matches!(v.turns[1].parts[2], Part::Text { .. }));
        assert_eq!(v.spent.answers, 1);
    });

    // Approval card 700 ms settle guard: immediate Enter must NOT allow.
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream: vec![AskStreamEvent::Asking(Some(Asking {
                        id: "ask:1".into(),
                        title: "Run shell command".into(),
                        subject: "git status".into(),
                        touches: "Reads repository state".into(),
                        instead: None,
                        lasting: None,
                    }))],
                    preferences: None,
                    system_settings: None,
                    catalog: None,
                },
                cx,
            );
        });
    });
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(
        !fake.calls().contains(&AskCall::Decide("ask:1".into(), true)),
        "Premature Enter before 700 ms settle must not approve"
    );

    // Once settled, Enter approves.
    vcx.update(|_, cx| view.update(cx, |v, _| v.mark_approval_settled_for_test()));
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert!(
        fake.calls().contains(&AskCall::Decide("ask:1".into(), true)),
        "Settled Enter must approve the waiting card"
    );

    // Escape denies an unsettled approval card immediately.
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream: vec![AskStreamEvent::Asking(Some(Asking {
                        id: "ask:deny".into(),
                        title: "Delete temp file".into(),
                        subject: "rm tmp.txt".into(),
                        touches: "Deletes temp file".into(),
                        instead: None,
                        lasting: None,
                    }))],
                    preferences: None,
                    system_settings: None,
                    catalog: None,
                },
                cx,
            );
        });
    });
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(
        fake.calls().contains(&AskCall::Decide("ask:deny".into(), false)),
        "Escape must immediately deny an unsettled approval card"
    );

    // Partial streamed answer is preserved if an active stream subsequently fails.
    vcx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.apply_intent(AskOpen::Ask("Second question".into()), window, cx);
        });
    });
    vcx.run_until_parked();
    let token = fake.last_token();
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream: vec![
                        AskStreamEvent::Turn(TurnBegun {
                            token,
                            conversation: "c1".into(),
                        }),
                        AskStreamEvent::Said("Partial answer before drop.".into()),
                        AskStreamEvent::Failed("Connection reset".into()),
                    ],
                    preferences: None,
                    system_settings: None,
                    catalog: None,
                },
                cx,
            );
        });
    });
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert!(!v.streaming);
        assert_eq!(v.error.as_deref(), Some("Connection reset"));
        assert_eq!(
            v.turns.last().map(|t| t.text.as_str()),
            Some("Partial answer before drop.")
        );
    });

    // Cross-conversation stream isolation (Finding #1): start a stream, press Ctrl+N
    // for a New Chat, then deliver stale trailing Said/Done events from the stopped turn.
    vcx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.apply_intent(AskOpen::Ask("Streaming turn A".into()), window, cx);
        });
    });
    vcx.run_until_parked();
    vcx.simulate_keystrokes("ctrl-n");
    vcx.run_until_parked();
    assert!(fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::StopTurn(_))));
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream: vec![
                        AskStreamEvent::Said("Stale chunk from Chat A".into()),
                        AskStreamEvent::Done(Finished::default()),
                    ],
                    preferences: None,
                    system_settings: None,
                    catalog: None,
                },
                cx,
            );
        });
    });
    vcx.run_until_parked();
    view.read_with(vcx, |v, _| {
        assert!(!v.streaming, "Stale chunk must not resurrect streaming after New Chat");
        assert!(v.turns.is_empty(), "Stale Done must not inject Chat A into blank New Chat");
    });

    // Closing calls ai_refuse_pending.
    vcx.update(|window, cx| view.update(cx, |v, cx| v.will_close(window, cx)));
    assert!(fake.calls().contains(&AskCall::RefusePending));
}
