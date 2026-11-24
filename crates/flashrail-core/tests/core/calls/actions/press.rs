//! `actions::press`: the press action answers at `controls::PRESS_WAIT` and presses nothing
//! after it.
//!
//! No real call can make a press outlive the bound, since each call under it is bounded by the
//! client's own timeouts, so the case drives the action's seam (`press_control_with`) with a press
//! that holds until the case lets it go, as a window that has stopped answering would, and that
//! invokes only while its deadline allows, as `controls::press_until` does.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use flashrail_core::action::ActionCtx;
use flashrail_core::controls::{Spot, PRESS_WAIT};
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::uia::Deadline;

use crate::support::core_in;

/// Only turns a press that is waited for, or never finishes, into a failure rather than a hang.
const HANG: Duration = Duration::from_secs(30);

static FINISHED: AtomicBool = AtomicBool::new(false);
static INVOKED: AtomicUsize = AtomicUsize::new(0);
/// Set by the case once the action has answered: the press's find ends then.
static RELEASED: Mutex<bool> = Mutex::new(false);
static RELEASE: Condvar = Condvar::new();

/// A press whose finding the control again holds until the case lets it go, which is after the
/// action's answer and so after `PRESS_WAIT`, and which invokes only if its deadline still
/// allows.
fn slow_press(_want: &Spot, until: &Deadline) -> Result<(), String> {
    let held = RELEASED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    drop(
        RELEASE
            .wait_timeout_while(held, HANG, |released| !*released)
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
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
        address: None,
        program: None,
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
    // A wait ends at its bound and never before; how soon after is the machine's.
    assert!(
        took >= PRESS_WAIT,
        "the action answered after {took:?}, before its bound of {PRESS_WAIT:?}"
    );
    // The press is held until the case lets it go, so it has not finished unless the action
    // waited on it (and then only by the press's own 30 s).
    assert!(
        !FINISHED.load(Ordering::SeqCst),
        "the press had finished when the action answered, so the answer waited for it"
    );

    // The press's own thread goes on, and presses nothing when it gets there.
    *RELEASED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
    RELEASE.notify_all();
    let by = Instant::now() + HANG;
    while !FINISHED.load(Ordering::SeqCst) && Instant::now() < by {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(FINISHED.load(Ordering::SeqCst), "the abandoned press never finished");
    assert_eq!(
        INVOKED.load(Ordering::SeqCst),
        0,
        "the abandoned press invoked the control after the action gave up on it"
    );
}
