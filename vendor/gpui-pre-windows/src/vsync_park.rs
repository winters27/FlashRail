// Modified for Flashrail (H2): new file. The `VSyncProvider` park decision, the messages that
// ask for a frame, and the always-compiled wake counters. Standard library only, so Flashrail's
// test `crates/flashrail-native/tests/vsync_park.rs` includes this file by `#[path]` and runs it without
// GPUI. Pristine and patched hashes are in vendor/gpui.json.
#![allow(dead_code)]

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

/// Demand arriving this long after the last frame request is answered at once, not at the next
/// vblank: the first `DwmFlush` after a rest returns early, and waiting for it cost a whole
/// interval (9 ms key to frame instead of 3.6 ms when measured).
pub(crate) const IMMEDIATE_AFTER_REST: Duration = Duration::from_millis(25);

/// Win32 message and flag numbers, written out so this file needs no `windows` crate. Flashrail's
/// test compares each one with the `windows` crate's constant.
pub(crate) mod msg {
    pub const WM_SIZE: u32 = 0x0005;
    pub const WM_SHOWWINDOW: u32 = 0x0018;
    pub const WM_WINDOWPOSCHANGED: u32 = 0x0047;
    pub const WM_DISPLAYCHANGE: u32 = 0x007E;
    pub const WM_MOUSEFIRST: u32 = 0x0200;
    pub const WM_MOUSELAST: u32 = 0x020E;
    pub const WM_POWERBROADCAST: u32 = 0x0218;
    pub const WM_POINTERUPDATE: u32 = 0x0245;
    pub const WM_POINTERUP: u32 = 0x0247;
    pub const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
    pub const WM_DPICHANGED: u32 = 0x02E0;
    pub const SIZE_RESTORED: usize = 0;
    pub const SIZE_MAXIMIZED: usize = 2;
    pub const SWP_SHOWWINDOW: u32 = 0x0040;
    pub const PBT_APMRESUMESUSPEND: usize = 0x0007;
    pub const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
    pub const PBT_POWERSETTINGCHANGE: usize = 0x8013;
    pub const WTS_SESSION_LOCK: usize = 0x7;
    pub const WTS_SESSION_UNLOCK: usize = 0x8;
}

/// Why a frame was asked for, or why the thread was woken. Each has a counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    Registration = 0,
    ShowWindow,
    ShownByPosition,
    SizeRestored,
    DpiChanged,
    Pointer,
    Resume,
    DisplayChange,
    SessionChange,
    DisplayState,
    InvalidateDevices,
    DrawDeferred,
    FrameWaker,
    ScheduleFrame,
    Stop,
}

const CAUSE_NAMES: [&str; 15] = [
    "request:registration",
    "request:show-window",
    "request:shown-by-position",
    "request:size-restored",
    "request:dpi-changed",
    "request:pointer",
    "request:resume",
    "request:display-change",
    "request:session-change",
    "request:display-state",
    "request:invalidate-devices",
    "request:draw-deferred",
    "request:frame-waker",
    "request:schedule-frame",
    "request:stop",
];

/// What the `VSyncProvider` thread and the main thread did, beside the requests above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    ThreadParked = 0,
    ThreadWokeByEvent,
    ThreadWokeByDeviceRemoved,
    ThreadWaitedForVblank,
    ThreadDispatched,
    WindowInvalidated,
    MainTaskRun,
    MainPost,
    Timer,
    PoolTask,
}

const EVENT_NAMES: [&str; 10] = [
    "thread:parked",
    "thread:woke-by-event",
    "thread:woke-by-device-removed",
    "thread:waited-for-vblank",
    "thread:dispatched",
    "thread:window-invalidated",
    "main:task-run",
    "main:post",
    "executor:timer",
    "executor:pool-task",
];

static CAUSE_COUNTS: [AtomicU64; 15] = [const { AtomicU64::new(0) }; 15];
static EVENT_COUNTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// Counts one request by its cause. Relaxed: the counters order nothing, they are read as totals.
pub(crate) fn count(cause: Cause) {
    CAUSE_COUNTS[cause as usize].fetch_add(1, Ordering::Relaxed);
}

/// Counts one thread or executor event.
pub(crate) fn note(event: Event) {
    EVENT_COUNTS[event as usize].fetch_add(1, Ordering::Relaxed);
}

/// Every counter by name, requests first, in a fixed order. Flashrail's idle-cost check takes two
/// readings and compares them; nothing here resets.
pub fn wake_counts() -> Vec<(&'static str, u64)> {
    let requests = CAUSE_NAMES
        .iter()
        .zip(CAUSE_COUNTS.iter())
        .map(|(name, count)| (*name, count.load(Ordering::Relaxed)));
    let events = EVENT_NAMES
        .iter()
        .zip(EVENT_COUNTS.iter())
        .map(|(name, count)| (*name, count.load(Ordering::Relaxed)));
    requests.chain(events).collect()
}

/// Bits of `SYSTEM_HIDDEN`: while either is set no window counts as drawable.
pub(crate) const LOCKED: u8 = 1;
pub(crate) const DISPLAY_OFF: u8 = 2;

/// The session lock and the console display state, process wide because both are.
pub(crate) static SYSTEM_HIDDEN: AtomicU8 = AtomicU8::new(0);

/// The route a window's own message takes: `Some(cause)` when it asks for a frame.
pub(crate) fn window_route(message: u32, wparam: usize, swp_flags: u32) -> Option<Cause> {
    match message {
        msg::WM_SHOWWINDOW if wparam == 1 => Some(Cause::ShowWindow),
        msg::WM_WINDOWPOSCHANGED if swp_flags & msg::SWP_SHOWWINDOW != 0 => {
            Some(Cause::ShownByPosition)
        }
        msg::WM_SIZE if wparam == msg::SIZE_RESTORED || wparam == msg::SIZE_MAXIMIZED => {
            Some(Cause::SizeRestored)
        }
        msg::WM_DPICHANGED => Some(Cause::DpiChanged),
        m if (msg::WM_MOUSEFIRST..=msg::WM_MOUSELAST).contains(&m)
            || (msg::WM_POINTERUPDATE..=msg::WM_POINTERUP).contains(&m) =>
        {
            Some(Cause::Pointer)
        }
        _ => None,
    }
}

/// The route a platform-window message takes: the cause when every window should be asked for
/// a frame, and the value `SYSTEM_HIDDEN` holds after it. `display_state` is the console display
/// state (0 off, 1 on, 2 dimmed) when the message is a `PBT_POWERSETTINGCHANGE` for it.
pub(crate) fn platform_route(
    message: u32,
    wparam: usize,
    display_state: Option<u32>,
    hidden: u8,
) -> (Option<Cause>, u8) {
    match message {
        msg::WM_POWERBROADCAST
            if wparam == msg::PBT_APMRESUMEAUTOMATIC || wparam == msg::PBT_APMRESUMESUSPEND =>
        {
            (Some(Cause::Resume), hidden)
        }
        msg::WM_POWERBROADCAST if wparam == msg::PBT_POWERSETTINGCHANGE => match display_state {
            Some(0) => (Some(Cause::DisplayState), hidden | DISPLAY_OFF),
            Some(_) => (Some(Cause::DisplayState), hidden & !DISPLAY_OFF),
            None => (None, hidden),
        },
        msg::WM_DISPLAYCHANGE => (Some(Cause::DisplayChange), hidden),
        msg::WM_WTSSESSION_CHANGE if wparam == msg::WTS_SESSION_LOCK => {
            (Some(Cause::SessionChange), hidden | LOCKED)
        }
        msg::WM_WTSSESSION_CHANGE if wparam == msg::WTS_SESSION_UNLOCK => {
            (Some(Cause::SessionChange), hidden & !LOCKED)
        }
        _ => (None, hidden),
    }
}

/// Whether a window can consume a frame: shown, not minimised, the session unlocked and the
/// display on.
pub(crate) fn drawable(visible: bool, iconic: bool, system_hidden: u8) -> bool {
    system_hidden == 0 && visible && !iconic
}

/// Whether the thread parks: no drawable window wants a frame. Each item is
/// `(drawable, demand)`.
pub(crate) fn should_park(windows: impl IntoIterator<Item = (bool, bool)>) -> bool {
    !windows.into_iter().any(|(drawable, demand)| drawable && demand)
}

/// One turn of the loop, decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Stop,
    DispatchNow,
    WaitForVblank,
    Park,
}

pub(crate) fn step(stopped: bool, frame_wanted: bool, since_last_dispatch: Duration) -> Step {
    if stopped {
        Step::Stop
    } else if !frame_wanted {
        Step::Park
    } else if since_last_dispatch > IMMEDIATE_AFTER_REST {
        Step::DispatchNow
    } else {
        Step::WaitForVblank
    }
}

/// What ended a park.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Woke {
    Event,
    DeviceRemoved,
}

/// The loop's view of the world, so the loop itself runs in a test with a fake.
pub(crate) trait Host {
    /// The stop flag (the GPU detached or the platform dropped).
    fn stopped(&self) -> bool;
    /// Every tracked window as `(drawable, demand)`; `None` when the window list is gone.
    fn windows(&self) -> Option<Vec<(bool, bool)>>;
    fn since_last_dispatch(&self) -> Duration;
    /// Blocks until the next vblank.
    fn wait_vblank(&mut self);
    /// Blocks until the wake event or the device-removed event is set.
    fn park(&mut self) -> Woke;
    /// The device-lost check and the invalidate flag (which it clears).
    fn device_lost(&mut self) -> bool;
    /// Recreates the devices and re-registers the device-removed event.
    fn recover(&mut self);
    /// Asks each drawable window that wants a frame for one, clearing its demand. `paced` is
    /// whether a vblank was waited for. Returns false when the window list is gone.
    fn dispatch(&mut self, paced: bool) -> bool;
}

/// The `VSyncProvider` loop. Parks while no drawable window wants a frame; an event set between
/// the check and the park is kept by the event, so no wake is lost.
pub(crate) fn run(host: &mut impl Host) {
    loop {
        if host.stopped() {
            break;
        }
        let Some(windows) = host.windows() else {
            break;
        };
        let wanted = !should_park(windows);
        let mut removed = false;
        let paced = match step(false, wanted, host.since_last_dispatch()) {
            Step::Stop => break,
            Step::DispatchNow => Some(false),
            Step::WaitForVblank => {
                note(Event::ThreadWaitedForVblank);
                host.wait_vblank();
                Some(true)
            }
            Step::Park => {
                note(Event::ThreadParked);
                match host.park() {
                    Woke::Event => note(Event::ThreadWokeByEvent),
                    Woke::DeviceRemoved => {
                        note(Event::ThreadWokeByDeviceRemoved);
                        removed = true;
                    }
                }
                None
            }
        };
        if host.stopped() {
            break;
        }
        if removed || host.device_lost() {
            host.recover();
        }
        if let Some(paced) = paced {
            note(Event::ThreadDispatched);
            if !host.dispatch(paced) {
                break;
            }
        }
    }
}
