//! The `VSyncProvider` park decision and every route that asks for a frame, run on the
//! vendored `vsync_park.rs` itself (hunk H2), included by path so it needs no GPU and no GPUI.
//! The real-window half, a frame within 50 ms of each route on a parked window, is a real-window case.

#[path = "../../../vendor/gpui-pre-windows/src/vsync_park.rs"]
mod vsync_park;

use std::collections::VecDeque;
use std::time::Duration;

use vsync_park::{
    Cause, DISPLAY_OFF, Host, IMMEDIATE_AFTER_REST, LOCKED, Step, Woke, drawable, msg,
    platform_route, should_park, step, wake_counts, window_route,
};

#[test]
fn message_numbers_match_the_windows_crate() {
    use windows::Win32::UI::WindowsAndMessaging as w;
    assert_eq!(msg::WM_SIZE, w::WM_SIZE);
    assert_eq!(msg::WM_SHOWWINDOW, w::WM_SHOWWINDOW);
    assert_eq!(msg::WM_WINDOWPOSCHANGED, w::WM_WINDOWPOSCHANGED);
    assert_eq!(msg::WM_DISPLAYCHANGE, w::WM_DISPLAYCHANGE);
    assert_eq!(msg::WM_MOUSEFIRST, w::WM_MOUSEFIRST);
    assert_eq!(msg::WM_MOUSELAST, w::WM_MOUSELAST);
    assert_eq!(msg::WM_POWERBROADCAST, w::WM_POWERBROADCAST);
    assert_eq!(msg::WM_POINTERUPDATE, w::WM_POINTERUPDATE);
    assert_eq!(msg::WM_POINTERUP, w::WM_POINTERUP);
    assert_eq!(msg::WM_WTSSESSION_CHANGE, w::WM_WTSSESSION_CHANGE);
    assert_eq!(msg::WM_DPICHANGED, w::WM_DPICHANGED);
    assert_eq!(msg::SIZE_RESTORED, w::SIZE_RESTORED as usize);
    assert_eq!(msg::SIZE_MAXIMIZED, w::SIZE_MAXIMIZED as usize);
    assert_eq!(msg::SWP_SHOWWINDOW, w::SWP_SHOWWINDOW.0);
    assert_eq!(msg::PBT_APMRESUMESUSPEND, w::PBT_APMRESUMESUSPEND as usize);
    assert_eq!(msg::PBT_APMRESUMEAUTOMATIC, w::PBT_APMRESUMEAUTOMATIC as usize);
    assert_eq!(msg::PBT_POWERSETTINGCHANGE, w::PBT_POWERSETTINGCHANGE as usize);
    assert_eq!(msg::WTS_SESSION_LOCK, w::WTS_SESSION_LOCK as usize);
    assert_eq!(msg::WTS_SESSION_UNLOCK, w::WTS_SESSION_UNLOCK as usize);
}

#[test]
fn show_window_asks_for_a_frame_and_hide_does_not() {
    assert_eq!(window_route(msg::WM_SHOWWINDOW, 1, 0), Some(Cause::ShowWindow));
    assert_eq!(window_route(msg::WM_SHOWWINDOW, 0, 0), None);
}

#[test]
fn a_show_by_position_asks_for_a_frame_and_a_plain_move_does_not() {
    assert_eq!(
        window_route(msg::WM_WINDOWPOSCHANGED, 0, msg::SWP_SHOWWINDOW),
        Some(Cause::ShownByPosition)
    );
    assert_eq!(window_route(msg::WM_WINDOWPOSCHANGED, 0, 0x0002), None);
}

#[test]
fn restore_and_maximise_ask_for_a_frame_and_minimise_does_not() {
    assert_eq!(
        window_route(msg::WM_SIZE, msg::SIZE_RESTORED, 0),
        Some(Cause::SizeRestored)
    );
    assert_eq!(
        window_route(msg::WM_SIZE, msg::SIZE_MAXIMIZED, 0),
        Some(Cause::SizeRestored)
    );
    assert_eq!(window_route(msg::WM_SIZE, 1, 0), None);
}

#[test]
fn a_dpi_change_asks_for_a_frame() {
    assert_eq!(
        window_route(msg::WM_DPICHANGED, 0x0060_0060, 0),
        Some(Cause::DpiChanged)
    );
}

#[test]
fn pointer_input_asks_for_a_frame_and_keys_do_not() {
    for message in [0x0200, 0x0201, 0x0202, 0x020A, 0x020E, 0x0245, 0x0246, 0x0247] {
        assert_eq!(window_route(message, 0, 0), Some(Cause::Pointer), "{message:#x}");
    }
    assert_eq!(window_route(0x0100, 0, 0), None, "WM_KEYDOWN");
    assert_eq!(window_route(0x020F, 0, 0), None, "past WM_MOUSELAST");
}

#[test]
fn resume_asks_every_window_for_a_frame_and_suspend_does_not() {
    for code in [msg::PBT_APMRESUMEAUTOMATIC, msg::PBT_APMRESUMESUSPEND] {
        assert_eq!(
            platform_route(msg::WM_POWERBROADCAST, code, None, 0),
            (Some(Cause::Resume), 0)
        );
    }
    assert_eq!(platform_route(msg::WM_POWERBROADCAST, 0x0004, None, 0), (None, 0));
}

#[test]
fn a_display_change_asks_every_window_for_a_frame() {
    assert_eq!(
        platform_route(msg::WM_DISPLAYCHANGE, 32, None, 0),
        (Some(Cause::DisplayChange), 0)
    );
}

#[test]
fn the_session_lock_hides_and_the_unlock_shows_and_asks_for_a_frame() {
    assert_eq!(
        platform_route(msg::WM_WTSSESSION_CHANGE, msg::WTS_SESSION_LOCK, None, 0),
        (Some(Cause::SessionChange), LOCKED)
    );
    assert_eq!(
        platform_route(msg::WM_WTSSESSION_CHANGE, msg::WTS_SESSION_UNLOCK, None, LOCKED),
        (Some(Cause::SessionChange), 0)
    );
    assert_eq!(
        platform_route(msg::WM_WTSSESSION_CHANGE, 0x1, None, LOCKED),
        (None, LOCKED),
        "a console connect leaves the lock as it was"
    );
}

#[test]
fn the_display_turning_off_hides_and_on_or_dimmed_shows() {
    let change = msg::PBT_POWERSETTINGCHANGE;
    assert_eq!(
        platform_route(msg::WM_POWERBROADCAST, change, Some(0), 0),
        (Some(Cause::DisplayState), DISPLAY_OFF)
    );
    assert_eq!(
        platform_route(msg::WM_POWERBROADCAST, change, Some(1), DISPLAY_OFF | LOCKED),
        (Some(Cause::DisplayState), LOCKED)
    );
    assert_eq!(
        platform_route(msg::WM_POWERBROADCAST, change, Some(2), DISPLAY_OFF),
        (Some(Cause::DisplayState), 0)
    );
    assert_eq!(
        platform_route(msg::WM_POWERBROADCAST, change, None, DISPLAY_OFF),
        (None, DISPLAY_OFF),
        "another power setting changes nothing"
    );
}

#[test]
fn a_window_is_drawable_only_shown_unminimised_unlocked_and_with_the_display_on() {
    assert!(drawable(true, false, 0));
    assert!(!drawable(false, false, 0));
    assert!(!drawable(true, true, 0));
    assert!(!drawable(true, false, LOCKED));
    assert!(!drawable(true, false, DISPLAY_OFF));
}

#[test]
fn the_thread_parks_unless_a_drawable_window_wants_a_frame() {
    assert!(should_park([]));
    assert!(should_park([(true, false)]));
    assert!(should_park([(false, true)]));
    assert!(!should_park([(false, true), (true, true)]));
}

#[test]
fn the_first_demand_after_a_rest_is_answered_at_once() {
    assert_eq!(step(false, true, IMMEDIATE_AFTER_REST), Step::WaitForVblank);
    assert_eq!(
        step(false, true, IMMEDIATE_AFTER_REST + Duration::from_millis(1)),
        Step::DispatchNow
    );
    assert_eq!(step(false, false, Duration::from_secs(5)), Step::Park);
    assert_eq!(step(true, true, Duration::from_secs(5)), Step::Stop);
}

/// What a fake park does: change the world as a route would, then report what woke it.
enum Park {
    /// A window asked for a frame (`request_frame`): its demand is set, the wake event fires.
    Request(usize),
    /// The stop flag is set and the wake event fires (detach or drop).
    Stop,
    /// The device-removed event fired.
    DeviceRemoved,
}

#[derive(Default)]
struct Fake {
    stopped: bool,
    windows: Option<Vec<(bool, bool)>>,
    since: Duration,
    parks: VecDeque<Park>,
    stop_after_dispatch: bool,
    lost_once: bool,
    log: Vec<String>,
}

impl Host for Fake {
    fn stopped(&self) -> bool {
        self.stopped
    }

    fn windows(&self) -> Option<Vec<(bool, bool)>> {
        self.windows.clone()
    }

    fn since_last_dispatch(&self) -> Duration {
        self.since
    }

    fn wait_vblank(&mut self) {
        self.log.push("vblank".into());
    }

    fn park(&mut self) -> Woke {
        self.log.push("park".into());
        match self.parks.pop_front() {
            Some(Park::Request(index)) => {
                self.windows.as_mut().unwrap()[index].1 = true;
                Woke::Event
            }
            Some(Park::DeviceRemoved) => Woke::DeviceRemoved,
            Some(Park::Stop) | None => {
                self.stopped = true;
                Woke::Event
            }
        }
    }

    fn device_lost(&mut self) -> bool {
        std::mem::take(&mut self.lost_once)
    }

    fn recover(&mut self) {
        self.log.push("recover".into());
    }

    fn dispatch(&mut self, paced: bool) -> bool {
        self.log.push(format!("dispatch paced={paced}"));
        for window in self.windows.as_mut().unwrap() {
            if window.0 {
                window.1 = false;
            }
        }
        if self.stop_after_dispatch {
            self.stopped = true;
        }
        true
    }
}

fn run(fake: &mut Fake) -> Vec<String> {
    vsync_park::run(fake);
    std::mem::take(&mut fake.log)
}

#[test]
fn an_idle_window_parks_the_thread_and_nothing_is_drawn() {
    let mut fake = Fake {
        windows: Some(vec![(true, false)]),
        since: Duration::from_secs(1),
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), ["park"]);
}

#[test]
fn a_request_while_parked_after_a_rest_draws_at_once_without_a_vblank() {
    let mut fake = Fake {
        windows: Some(vec![(true, false)]),
        since: Duration::from_secs(1),
        parks: VecDeque::from([Park::Request(0)]),
        stop_after_dispatch: true,
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), ["park", "dispatch paced=false"]);
}

#[test]
fn a_request_soon_after_a_frame_waits_for_the_vblank() {
    let mut fake = Fake {
        windows: Some(vec![(true, false)]),
        since: Duration::from_millis(5),
        parks: VecDeque::from([Park::Request(0)]),
        stop_after_dispatch: true,
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), ["park", "vblank", "dispatch paced=true"]);
}

#[test]
fn a_hidden_window_that_wants_a_frame_leaves_the_thread_parked() {
    let mut fake = Fake {
        windows: Some(vec![(false, true)]),
        since: Duration::from_secs(1),
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), ["park"]);
}

#[test]
fn stopping_a_parked_thread_ends_it_without_a_frame() {
    let mut fake = Fake {
        windows: Some(vec![(true, false)]),
        since: Duration::from_secs(1),
        parks: VecDeque::from([Park::Stop]),
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), ["park"]);
}

#[test]
fn a_device_removed_while_parked_is_recovered() {
    let mut fake = Fake {
        windows: Some(vec![(true, false)]),
        since: Duration::from_secs(1),
        parks: VecDeque::from([Park::DeviceRemoved, Park::Stop]),
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), ["park", "recover", "park"]);
}

#[test]
fn a_lost_device_is_recovered_before_the_frame_is_asked_for() {
    let mut fake = Fake {
        windows: Some(vec![(true, true)]),
        since: Duration::from_millis(5),
        lost_once: true,
        stop_after_dispatch: true,
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), ["vblank", "recover", "dispatch paced=true"]);
}

#[test]
fn the_loop_ends_when_the_window_list_is_gone() {
    let mut fake = Fake {
        windows: None,
        ..Fake::default()
    };
    assert_eq!(run(&mut fake), Vec::<String>::new());
}

#[test]
fn every_request_and_park_is_counted_by_its_cause() {
    let read = |name: &str| {
        wake_counts()
            .into_iter()
            .find(|(n, _)| *n == name)
            .unwrap_or_else(|| panic!("no counter {name}"))
            .1
    };
    let pointer = read("request:pointer");
    let parked = read("thread:parked");
    vsync_park::count(Cause::Pointer);
    let mut fake = Fake {
        windows: Some(vec![(true, false)]),
        since: Duration::from_secs(1),
        ..Fake::default()
    };
    run(&mut fake);
    assert!(read("request:pointer") > pointer);
    assert!(read("thread:parked") > parked);
    assert_eq!(wake_counts().len(), 25, "15 request causes and 10 events");
}
