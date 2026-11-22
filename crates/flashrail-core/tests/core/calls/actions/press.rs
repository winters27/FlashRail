//! `actions::press`: the press action answers at `controls::PRESS_WAIT` and presses nothing
//! after it.
//!
//! No real call can make a press outlive the bound, since each call under it is bounded by the
//! client's own timeouts, so the case drives the action's seam (`press_control_with`) with a press
//! that takes longer, as a window that has stopped answering would, and that invokes only while
//! its deadline allows, as `controls::press_until` does.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use flashrail_core::action::ActionCtx;
use flashrail_core::controls::{Spot, PRESS_WAIT};
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::uia::Deadline;

use crate::support::core_in;

/// How long past the bound the stand-in's find takes.
const OVERRUN: Duration = Duration::from_millis(1500);
/// How late past the bound the action may answer (its poll, and a loaded machine).
const SLACK: Duration = Duration::from_millis(750);

static FINISHED: AtomicBool = AtomicBool::new(false);
static INVOKED: AtomicUsize = AtomicUsize::new(0);

/// A press whose finding the control again takes `PRESS_WAIT` and then some, and which invokes
/// only if its deadline still allows.
fn slow_press(_want: &Spot, until: &Deadline) -> Result<(), String> {
    std::thread::sleep(PRESS_WAIT + OVERRUN);
    let outcome = if until.allows() {
        INVOKED.fetch_add(1, Ordering::SeqCst);
        Ok(())
    } else {
        Err("that window is not answering".to_string())
    };
    FINISHED.store(true, Ordering::SeqCst);
    outcome
}

#[test]
fn a_press_that_outlives_its_wait_is_answered_at_the_bound_and_presses_nothing_after() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let action = flashrail_core::actions::press_control_with(slow_press);
    let object = Object {
        kind: ObjectKind::ScreenControl,
        id: "control:1".into(),
        target: "1:1.2.3:Save".into(),
        title: "Save".into(),
        mode: String::new(),
    };

    let began = Instant::now();
    let answer = core
        .threads
        .handle()
        .block_on(action.run(&ActionCtx::new(core), &object));
    let took = began.elapsed();

    assert_eq!(
        answer.err().as_deref(),
        Some("that window is not answering"),
        "a press past its wait is said to be not answering"
    );
    assert!(
        took >= PRESS_WAIT && took < PRESS_WAIT + SLACK,
        "the action answered after {took:?}, not at its bound of {PRESS_WAIT:?} (the press itself takes {:?})",
        PRESS_WAIT + OVERRUN
    );
    assert!(
        !FINISHED.load(Ordering::SeqCst),
        "the press had not finished when the action answered, so the answer did not wait for it"
    );

    // The press's own thread goes on, and presses nothing when it gets there.
    let by = Instant::now() + 2 * OVERRUN;
    while !FINISHED.load(Ordering::SeqCst) && Instant::now() < by {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(FINISHED.load(Ordering::SeqCst), "the abandoned press never finished");
    assert_eq!(
        INVOKED.load(Ordering::SeqCst),
        0,
        "the abandoned press invoked the control after the action gave up on it"
    );
}
