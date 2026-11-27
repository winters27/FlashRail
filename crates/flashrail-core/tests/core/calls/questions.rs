//! `questions`: the questions Flashrail asks a person, held in the core and drawn by the launcher.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::presenter::{Call, Summon, Window};
use flashrail_core::questions::{Answer, Asker, Question};

use crate::support::core_in;

fn question(title: &str) -> Question {
    Question::new(Asker::Flashrail("case"), title, "Some words.", "Do It")
}

/// A question waits for its answer; Confirm is the one yes, and Cancel, a withdrawal and the
/// quit are each a no.
#[test]
fn a_question_waits_for_its_answer_and_every_way_out_but_confirm_is_no() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    for (answer, yes) in [
        (Answer::Confirmed, true),
        (Answer::Cancelled, false),
        (Answer::Withdrawn, false),
    ] {
        let asked = core.questions.ask(core, question("Go?"), None);
        let id = asked.id;
        let waiting = runtime.spawn(asked);
        std::thread::sleep(Duration::from_millis(20));
        assert!(!waiting.is_finished(), "a question answered itself");
        assert!(core.questions.answer(core, id, answer));
        let heard = crate::support::within(core, "the asker's answer", waiting)
            .expect("the asker heard");
        assert_eq!((heard, heard.confirmed()), (answer, yes));
        assert!(
            !core.questions.answer(core, id, Answer::Confirmed),
            "answered twice"
        );
    }
    assert!(!Answer::Quit.confirmed(), "the quit is a yes");
    assert!(
        core.questions.front().is_none(),
        "an answered question stayed in front"
    );
}

/// One question is in front and the rest wait their turn, in the order they were asked; one
/// with a deadline goes to the front (m14). Each change is published after the queue's lock is
/// let go, with a generation that only rises (m8).
#[test]
fn one_question_is_in_front_and_the_next_waits_its_turn() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = seen.clone();
    let _heard = core
        .bus
        .subscribe::<flashrail_core::questions::QuestionChanged>(move |front| {
            // The queue answers from inside the publication: its lock is not held.
            into.lock().unwrap().push(front.clone());
        });

    let first = core.questions.ask(core, question("First"), None);
    let second = core.questions.ask(core, question("Second"), None);
    let front = core.questions.front().expect("a question in front");
    assert_eq!((front.title.as_str(), front.behind), ("First", 1));

    let counting = core.questions.ask(
        core,
        Question {
            deadline: Some(Instant::now() + Duration::from_secs(15)),
            ..question("Counting")
        },
        None,
    );
    assert_eq!(
        core.questions.front().map(|front| front.title),
        Some("Counting".to_string()),
        "a question with a deadline waited behind one without"
    );
    core.questions.answer(core, counting.id, Answer::Cancelled);
    core.questions.answer(core, first.id, Answer::Cancelled);
    assert_eq!(
        core.questions
            .front()
            .map(|front| (front.title, front.behind)),
        Some(("Second".to_string(), 0))
    );
    core.questions.answer(core, second.id, Answer::Cancelled);

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 6, "one publication per change: {seen:?}");
    assert_eq!(
        seen.last(),
        Some(&None),
        "the last change leaves nothing in front"
    );
    let generations: Vec<u64> = seen
        .iter()
        .flatten()
        .map(|front| front.generation)
        .collect();
    assert!(
        generations.windows(2).all(|pair| pair[0] < pair[1]),
        "a generation went back: {generations:?}"
    );
}

/// A withdrawn question leaves the front and answers Withdrawn; an asker that gives up by
/// dropping its ask withdraws it too (m9), and so does a session's end, a turn's stop and a
/// hide for one that lapses.
#[test]
fn a_withdrawn_question_leaves_the_front_and_answers_withdrawn() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    let asked = core.questions.ask(core, question("Withdrawn"), None);
    assert!(core.questions.withdraw(core, asked.id));
    assert!(core.questions.front().is_none());
    assert_eq!(
        crate::support::within(core, "the withdrawn answer", asked),
        Answer::Withdrawn
    );

    drop(core.questions.ask(core, question("Given up"), None));
    assert!(
        core.questions.front().is_none(),
        "a dropped ask left its card"
    );

    let extension = core.questions.ask(
        core,
        Question::new(
            Asker::Extension {
                session: "s1".into(),
            },
            "Delete this note?",
            "",
            "Delete",
        ),
        None,
    );
    let model = core.questions.ask(
        core,
        Question::new(Asker::Model, "Shut Down?", "", "Shut Down"),
        None,
    );
    let lapsing = core.questions.ask(
        core,
        Question {
            lapses: true,
            ..question("Empty Recycle Bin?")
        },
        None,
    );
    let stays = core.questions.ask(core, question("Keep?"), None);
    core.questions.withdraw_session(core, "s2");
    assert_eq!(
        core.questions.waiting(),
        4,
        "another session's end took this one's question"
    );
    core.questions.withdraw_session(core, "s1");
    flashrail_core::commands::ai::ai_stop(core);
    flashrail_core::summon::went_away(core);
    for gone in [extension, model, lapsing] {
        assert_eq!(
            crate::support::within(core, "a withdrawn answer", gone),
            Answer::Withdrawn
        );
    }
    assert_eq!(
        core.questions.front().map(|front| front.title),
        Some("Keep?".to_string()),
        "a question that stays through a hide went with it"
    );
    core.questions.answer(core, stays.id, Answer::Cancelled);
}

/// A question asked while the launcher is hidden summons it: the person who asked is waiting.
/// One asked over a shown launcher summons nothing, and asks the presenter to bring it in front
/// (W1b, CHECK-DELTA-DIFF-CS3 m4): with dismissal on focus loss off it can be up behind another
/// window.
#[test]
fn a_question_asked_while_hidden_summons_the_launcher() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let hidden = core.questions.ask(core, question("Hidden"), None);
    let summoned = |calls: Vec<Call>| {
        calls
            .iter()
            .filter(|call| matches!(call, Call::Summon(Summon::Show { .. })))
            .count()
    };
    assert_eq!(
        summoned(built.shell.calls()),
        1,
        "a hidden launcher was not summoned"
    );

    built.shell.clear();
    built.shell.show(Window::Launcher);
    let shown = core.questions.ask(core, question("Shown"), None);
    assert_eq!(
        summoned(built.shell.calls()),
        0,
        "a shown launcher was summoned again"
    );
    assert!(
        built.shell.calls().contains(&Call::ForwardLauncher),
        "a question over a shown launcher, perhaps covered, did not bring it in front"
    );
    core.questions.withdraw(core, hidden.id);
    core.questions.withdraw(core, shown.id);
}

/// The quit ends every question, each asker hearing Quit, and what each owes at the quit runs
/// once, whichever of the asker and the quit takes it first.
#[test]
fn quit_ends_every_question_and_runs_each_at_quit_once() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle().clone();

    let reverts = Arc::new(AtomicUsize::new(0));
    let counted = reverts.clone();
    let at_quit = flashrail_core::questions::at_quit(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let asked = core
        .questions
        .ask(core, question("Keep?"), Some(at_quit.clone()));
    let other = core.questions.ask(core, question("Another"), None);
    let heard = runtime.spawn(async move { (asked.await, other.await) });

    // The asker's own deadline, racing the quit for the same revert.
    let racing = std::thread::spawn(move || {
        if let Some(revert) = flashrail_core::questions::take(&at_quit) {
            revert();
        }
    });
    core.shutdown();
    racing.join().expect("the asker's side ran");

    assert_eq!(
        reverts.load(Ordering::SeqCst),
        1,
        "the revert ran other than once"
    );
    assert!(
        core.questions.front().is_none(),
        "a question outlived the quit"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !heard.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        heard.is_finished(),
        "an asker was still waiting after the quit"
    );
}

/// What a question owes at the quit runs beside the threads' stop and never holds the shutdown
/// past its bound, however long it takes.
#[test]
fn a_slow_at_quit_does_not_hold_the_shutdown_past_its_bound() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let ran = Arc::new(AtomicUsize::new(0));
    let started = ran.clone();
    let asked = core.questions.ask(
        core,
        question("Slow"),
        Some(flashrail_core::questions::at_quit(move || {
            started.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(10));
        })),
    );
    let at = Instant::now();
    core.shutdown();
    let took = at.elapsed();
    assert!(
        took <= flashrail_core::core::SHUTDOWN_BOUND + Duration::from_millis(500),
        "the shutdown took {took:?}"
    );
    assert_eq!(
        ran.load(Ordering::SeqCst),
        1,
        "what the question owed never ran"
    );
    drop(asked);
}

/// An extension's question keeps its view through the release a hide arms (M2): the release
/// lets go of nothing while it waits, and is armed again once it is answered with the launcher
/// still hidden.
#[test]
fn an_extension_question_keeps_its_view_through_the_release() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    core.launcher.set_release_after(Duration::from_millis(50));

    let asked = core.questions.ask(
        core,
        Question::new(
            Asker::Extension {
                session: "s1".into(),
            },
            "Delete this note?",
            "",
            "Delete",
        ),
        None,
    );
    let release = flashrail_core::sleep::release_after(core, Duration::from_millis(50));
    assert!(
        !runtime.block_on(release).expect("the timer ran"),
        "the views were let go while an extension's question waited"
    );
    assert!(
        !built.shell.calls().contains(&Call::AnythingVisible),
        "the release went on past the waiting question"
    );

    built.shell.clear();
    core.questions.answer(core, asked.id, Answer::Cancelled);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !built.shell.calls().contains(&Call::AnythingVisible) {
        assert!(
            Instant::now() < deadline,
            "no release was armed once the question was answered"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
