//! Scrolling capture's engine: you scroll the page, at your own pace and
//! either way, and it stitches what passes through the area (`stitch`).
//!
//! It runs on a worker thread, grabbing the area every 15 ms; a grab that
//! changed is matched to the last one and its new rows added. It scrolls
//! nothing itself (Brandon 2026-11-20: scrolling for you jumped the page and
//! stopped as soon as the mouse moved). A scroll too fast to line up is skipped,
//! and the indicator says to scroll back a little; the next grab that lines up
//! with the last one goes on from there.
//!
//! Enter or a left click finishes it, Esc cancels it. They are caught before
//! the page gets them through low-level `WH_MOUSE_LL` and `WH_KEYBOARD_LL`
//! hooks hosted on a registered thread (`core.threads.spawn`).

pub mod parts;
pub mod probe;
pub mod stitch;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use image::RgbaImage;

pub use parts::{
    probe, run_scroll_parts_child, scroll_parts_spec, PartsChild, Rect, ScrollAsk, MIN_PART,
    PROBE_BOUND,
};
pub use stitch::{MatchInfo, Step, Stitcher, CAP_PIXELS, IGNORE_RIGHT, MAX_HEIGHT};

use crate::privacy::Allowed;
use crate::threads::{Threads, Writes};
use crate::workers::SettleGuard;

/// How often the area is grabbed.
const EVERY: Duration = Duration::from_millis(15);

/// Changed grabs in a row that don't line up before the indicator says it
/// lost its place (one alone is a hover or a blink).
const LOST_AFTER: u32 = 3;

/// Cancellation flag shared between the capture caller and a running scroll session.
#[derive(Clone, Debug, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Why a scrolling capture ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollEnd {
    /// Enter, a click, or the capture key: keep it.
    Done,
    /// Esc: throw it away.
    Cancelled,
    /// The picture reached the most one picture holds.
    Cap,
    Failed(String),
}

impl ScrollEnd {
    /// What the notice says, if this end needs one.
    pub fn notice(&self, height: u32) -> Option<String> {
        match self {
            ScrollEnd::Done | ScrollEnd::Cancelled => None,
            ScrollEnd::Cap => Some(format!(
                "Stopped at {height} px, the most one picture holds."
            )),
            ScrollEnd::Failed(e) => Some(format!("Scrolling capture stopped: {e}")),
        }
    }
}

/// What a scrolling capture emits as it follows the page.
#[derive(Debug)]
pub enum ScrollEvent {
    /// How tall the stitched picture is so far.
    Progress(u32),
    /// The page moved too far to line up (`true`), or lined up again.
    Lost(bool),
    /// The end: the picture, and why.
    Done { img: RgbaImage, end: ScrollEnd },
}

/// A scrolling capture request: follow the page under `area` (desktop pixels)
/// until Enter, a click or Esc, or until `stop` is cancelled.
pub struct ScrollJob {
    pub area: (i32, i32, i32, i32),
    pub stop: CancelFlag,
    pub events: mpsc::Sender<ScrollEvent>,
}

/// Coordinates exclusive access to scrolling capture and tracks session generations.
#[derive(Debug, Default)]
pub struct ScrollGate {
    active: AtomicBool,
    generation: AtomicU64,
}

impl ScrollGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Acquire the single-active scrolling capture session lease.
    pub fn acquire(&self) -> Result<ScrollSession<'_>, String> {
        ScrollSession::acquire(Some(self))
    }
}

/// Active scroll-session lock guarded by [`SettleGuard`] so normal completion,
/// early returns, or panics always restore the hook/gate state cleanly.
pub struct ScrollSession<'a> {
    gate: Option<&'a ScrollGate>,
    generation: u64,
    released: AtomicBool,
}

impl<'a> ScrollSession<'a> {
    pub fn acquire(gate: Option<&'a ScrollGate>) -> Result<Self, String> {
        let generation = if let Some(g) = gate {
            if g.active
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return Err("a scrolling capture is already in progress".to_string());
            }
            g.generation.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            0
        };
        if !input::try_claim_hook_slot() {
            if let Some(g) = gate {
                g.active.store(false, Ordering::SeqCst);
            }
            return Err("a scrolling capture is already in progress".to_string());
        }
        Ok(ScrollSession {
            gate,
            generation,
            released: AtomicBool::new(false),
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn release(&self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            input::release_hook_slot();
            if let Some(g) = self.gate {
                g.active.store(false, Ordering::SeqCst);
            }
        }
    }
}

impl Drop for ScrollSession<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

/// Run a scrolling capture job on the current worker thread, streaming
/// [`ScrollEvent`] values on `job.events` and emitting `ScrollEvent::Done` last.
pub fn run(
    threads: &Threads,
    allowed: &Allowed,
    gate: Option<&ScrollGate>,
    job: ScrollJob,
) {
    let say = |ev| {
        let _ = job.events.send(ev);
    };
    let (img, end) = follow(threads, allowed, gate, job.area, &job.stop, &say);
    say(ScrollEvent::Done { img, end });
}

/// Follow the page until finished; returns the stitched image and why it ended.
pub fn follow(
    threads: &Threads,
    allowed: &Allowed,
    gate: Option<&ScrollGate>,
    area: (i32, i32, i32, i32),
    stop: &CancelFlag,
    say: &dyn Fn(ScrollEvent),
) -> (RgbaImage, ScrollEnd) {
    follow_with(threads, allowed, gate, area, stop, say, Duration::from_millis(150), None)
}

fn follow_with(
    threads: &Threads,
    allowed: &Allowed,
    gate: Option<&ScrollGate>,
    area: (i32, i32, i32, i32),
    stop: &CancelFlag,
    say: &dyn Fn(ScrollEvent),
    initial_settle: Duration,
    grab_override: Option<&dyn Fn() -> Result<RgbaImage, String>>,
) -> (RgbaImage, ScrollEnd) {
    let Ok(session) = ScrollSession::acquire(gate) else {
        return (
            RgbaImage::new(1, 1),
            ScrollEnd::Failed("a scrolling capture is already in progress".to_string()),
        );
    };
    let (x, y, w, h) = area;
    if w <= 0 || h <= 0 {
        session.release();
        return (
            RgbaImage::new(1, 1),
            ScrollEnd::Failed("that is not an area".to_string()),
        );
    }
    let hooks = input::watch(threads);
    let settle_guard = SettleGuard::new(|| {
        hooks.stop_and_wait(Duration::from_millis(500));
        session.release();
    });

    let grabber = if grab_override.is_none() {
        Some(AreaGrabber::open(allowed, x, y, w as u32, h as u32))
    } else {
        None
    };
    let grab = || -> Result<RgbaImage, String> {
        if let Some(over) = grab_override {
            over()
        } else {
            grabber
                .as_ref()
                .expect("grabber opened when no override is supplied")
                .grab()
        }
    };

    let mut trail = Trail::start(allowed, area);
    if !initial_settle.is_zero() {
        std::thread::sleep(initial_settle);
    }
    let first = match grab() {
        Ok(f) => f,
        Err(e) => {
            trail.last(format_args!("end: the first grab failed: {e}"));
            hooks.stop_and_wait(Duration::from_millis(500));
            session.release();
            settle_guard.complete();
            return (RgbaImage::new(1, 1), ScrollEnd::Failed(e));
        }
    };
    trail.line(format_args!(
        "first grab {} x {}",
        first.width(),
        first.height()
    ));
    let mut prev = first.clone();
    let mut s = Stitcher::new(first);
    let mut follow = Follow::default();
    let mut painting_streak = 0u32;
    let mut finishing: Option<Instant> = None;
    let app_quitting = threads.quitting();

    let end = loop {
        if matches!(hooks.said(), Some(input::Said::Cancel)) {
            break ScrollEnd::Cancelled;
        }
        let finish = matches!(hooks.said(), Some(input::Said::Finish))
            || stop.is_cancelled()
            || app_quitting.requested();
        if finish {
            let until =
                *finishing.get_or_insert_with(|| Instant::now() + Duration::from_millis(500));
            if Instant::now() >= until {
                break ScrollEnd::Done;
            }
        }
        std::thread::sleep(EVERY);
        let next = match grab() {
            Ok(n) => n,
            Err(e) => break ScrollEnd::Failed(e),
        };
        if next == prev {
            painting_streak = 0;
            if finish {
                break ScrollEnd::Done;
            }
            continue;
        }
        trail.changed += 1;
        let settled = match grab() {
            Ok(again) if again == next => {
                painting_streak = 0;
                next
            }
            Ok(again) => {
                painting_streak += 1;
                if (painting_streak >= 3 || finish) && mostly_still(&next, &again) {
                    painting_streak = 0;
                    again
                } else {
                    trail.painting += 1;
                    continue;
                }
            }
            Err(e) => break ScrollEnd::Failed(e),
        };
        prev = settled.clone();
        let step = s.push(settled);
        let info = s.last_info();
        match step {
            Step::Same => {
                trail.same += 1;
            }
            Step::Moved(_) => trail.line(format_args!(
                "{step:?}, {} rows (band {}..{}, score {:.2})",
                s.height(),
                info.top,
                info.bottom,
                info.score
            )),
            Step::NoMatch => trail.line(format_args!(
                "NoMatch, {} rows (band {}..{}, best {:.2})",
                s.height(),
                info.top,
                info.bottom,
                info.score
            )),
        }
        if finish {
            break ScrollEnd::Done;
        }
        if let Some(lost) = follow.after(step) {
            trail.line(if lost {
                "lost its place"
            } else {
                "found its place again"
            });
            say(ScrollEvent::Lost(lost));
        }
        if let Step::Moved(_) = step {
            say(ScrollEvent::Progress(s.height()));
            if s.at_pixel_cap() {
                break ScrollEnd::Cap;
            }
        }
    };

    let (changed, painting, same) = (trail.changed, trail.painting, trail.same);
    trail.last(format_args!(
        "end: {end:?}, {} rows; {changed} changed grabs, {painting} still painting, {same} in-place",
        s.height()
    ));
    hooks.let_go();
    hooks.stop_and_wait(Duration::from_millis(500));
    session.release();
    settle_guard.complete();
    (s.finish(), end)
}

/// Reusable fixed-rectangle grabber backed by GDI [`crate::capture::AreaReader`]
/// with fallback to [`crate::capture::region`].
pub struct AreaGrabber<'a> {
    #[cfg(windows)]
    gdi: Option<crate::capture::AreaReader>,
    allowed: &'a Allowed,
    area: (i32, i32, u32, u32),
}

impl<'a> AreaGrabber<'a> {
    pub fn open(allowed: &'a Allowed, x: i32, y: i32, w: u32, h: u32) -> Self {
        let center = (x.saturating_add(w as i32 / 2), y.saturating_add(h as i32 / 2));
        let clipped = crate::display_map::enumerate_monitors(allowed)
            .into_iter()
            .find(|m| {
                crate::display_map::PhysicalRect::new(m.x, m.y, m.width, m.height).contains(center)
            })
            .and_then(|m| {
                let dx = (x - m.x).max(0) as u32;
                let dy = (y - m.y).max(0) as u32;
                let cw = w.min(m.width.saturating_sub(dx));
                let ch = h.min(m.height.saturating_sub(dy));
                (cw > 0 && ch > 0).then_some((m.x + dx as i32, m.y + dy as i32, cw, ch))
            });
        let grab_area = clipped.unwrap_or((x, y, w, h));
        #[cfg(windows)]
        let gdi = crate::capture::AreaReader::open(allowed, grab_area).ok();
        AreaGrabber {
            #[cfg(windows)]
            gdi,
            allowed,
            area: grab_area,
        }
    }

    pub fn grab(&self) -> Result<RgbaImage, String> {
        #[cfg(windows)]
        if let Some(ref gdi) = self.gdi {
            let (w, h) = gdi.dimensions();
            let mut raw = Vec::new();
            if gdi.grab_into(&mut raw).is_ok() {
                if let Some(img) = RgbaImage::from_raw(w, h, raw) {
                    return Ok(img);
                }
            }
        }
        let (x, y, w, h) = self.area;
        let shot = crate::capture::region(self.allowed, x, y, w as i32, h as i32)?;
        let mut rgba = shot.pixels;
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        RgbaImage::from_raw(shot.width as u32, shot.height as u32, rgba)
            .ok_or_else(|| "the screen grab did not form whole RGBA pixels".to_string())
    }
}

/// Describe the monitor beneath the center of `area` for the diagnostic trail log.
pub fn monitor_named_at(allowed: &Allowed, (x, y, w, h): (i32, i32, i32, i32)) -> String {
    let center = (x.saturating_add(w / 2), y.saturating_add(h / 2));
    crate::display_map::enumerate_monitors(allowed)
        .into_iter()
        .find(|m| {
            crate::display_map::PhysicalRect::new(m.x, m.y, m.width, m.height).contains(center)
        })
        .map(|m| {
            format!(
                "the screen at ({}, {}) of {} x {} at {} %",
                m.x,
                m.y,
                m.width,
                m.height,
                (m.scale * 100.0).round()
            )
        })
        .unwrap_or_else(|| "no screen".to_string())
}

/// True when two consecutive grabs are stationary except for a small animated
/// patch (under 5 % of sampled pixels changed by more than 8 RGB).
fn mostly_still(a: &RgbaImage, b: &RgbaImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let (w, h) = (a.width() as usize, a.height() as usize);
    if w == 0 || h == 0 {
        return true;
    }
    let (ar, br) = (a.as_raw(), b.as_raw());
    let (sy, sx) = ((h / 180).max(1), (w / 180).max(1));
    let (mut total, mut diff) = (0usize, 0usize);
    let mut y = 0;
    while y < h {
        let row = y * w * 4;
        let mut x = 0;
        while x < w {
            let i = row + x * 4;
            let d = ar[i]
                .abs_diff(br[i])
                .max(ar[i + 1].abs_diff(br[i + 1]))
                .max(ar[i + 2].abs_diff(br[i + 2]));
            if d > 8 {
                diff += 1;
            }
            total += 1;
            x += sx;
        }
        y += sy;
    }
    total == 0 || diff * 20 < total
}

/// Diagnostic trail written immediately to `%TEMP%\flashrail-scroll.log` so
/// captures that fail or are killed retain per-frame match telemetry.
struct Trail {
    out: Option<std::io::BufWriter<std::fs::File>>,
    started: Instant,
    lines: u32,
    changed: u32,
    painting: u32,
    same: u32,
}

impl Trail {
    const MOST_LINES: u32 = 5000;

    fn start(allowed: &Allowed, area: (i32, i32, i32, i32)) -> Trail {
        Trail::start_at(
            &std::env::temp_dir().join("flashrail-scroll.log"),
            area,
            &monitor_named_at(allowed, area),
        )
    }

    fn start_at(path: &std::path::Path, area: (i32, i32, i32, i32), screen: &str) -> Trail {
        let out = std::fs::File::create(path)
            .ok()
            .map(std::io::BufWriter::new);
        let mut trail = Trail {
            out,
            started: Instant::now(),
            lines: 0,
            changed: 0,
            painting: 0,
            same: 0,
        };
        trail.line(format_args!(
            "scrolling capture of {area:?} (x, y, w, h in desktop pixels), on {screen}"
        ));
        trail
    }

    fn line(&mut self, text: impl std::fmt::Display) {
        if self.lines >= Self::MOST_LINES {
            return;
        }
        self.lines += 1;
        self.write(text);
        if self.lines == Self::MOST_LINES {
            self.write("(the steps stop here)");
        }
    }

    fn last(&mut self, text: impl std::fmt::Display) {
        self.write(text);
    }

    fn write(&mut self, text: impl std::fmt::Display) {
        use std::io::Write as _;
        let Some(out) = self.out.as_mut() else {
            return;
        };
        let _ = writeln!(
            out,
            "{:>7} ms  {text}",
            self.started.elapsed().as_millis()
        )
        .and_then(|()| out.flush());
    }
}

#[derive(Default)]
struct Follow {
    misses: u32,
    lost: bool,
}

impl Follow {
    fn after(&mut self, step: Step) -> Option<bool> {
        match step {
            Step::Moved(_) | Step::Same => {
                self.misses = 0;
                if self.lost {
                    self.lost = false;
                    return Some(false);
                }
            }
            Step::NoMatch => {
                self.misses += 1;
                if !self.lost && self.misses >= LOST_AFTER {
                    self.lost = true;
                    return Some(true);
                }
            }
        }
        None
    }
}

#[cfg(windows)]
mod input {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
        UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    use super::{Threads, Writes};

    pub enum Said {
        Finish,
        Cancel,
    }

    const IDLE: u8 = 0;
    const NOTHING: u8 = 1;
    const FINISH: u8 = 2;
    const CANCEL: u8 = 3;

    static SAID: AtomicU8 = AtomicU8::new(IDLE);
    static BUTTON_HELD: AtomicBool = AtomicBool::new(false);

    pub(super) fn try_claim_hook_slot() -> bool {
        let claimed = SAID
            .compare_exchange(IDLE, NOTHING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        if claimed {
            BUTTON_HELD.store(false, Ordering::SeqCst);
        }
        claimed
    }

    pub(super) fn release_hook_slot() {
        BUTTON_HELD.store(false, Ordering::SeqCst);
        SAID.store(IDLE, Ordering::SeqCst);
    }

    pub(super) struct ScrollHooks {
        thread_id: Arc<AtomicU32>,
        stopped: Arc<AtomicBool>,
        done: Arc<(Mutex<bool>, Condvar)>,
    }

    pub(super) fn watch(threads: &Threads) -> ScrollHooks {
        BUTTON_HELD.store(false, Ordering::SeqCst);
        let thread_id = Arc::new(AtomicU32::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let done = Arc::new((Mutex::new(false), Condvar::new()));

        let thread_id_bg = Arc::clone(&thread_id);
        let stopped_bg = Arc::clone(&stopped);
        let done_bg = Arc::clone(&done);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let started = threads.spawn("scroll-hooks", Writes::No, move |stop| {
            // SAFETY: installs thread-local low-level hooks and runs a dedicated Win32 message queue.
            unsafe {
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                let tid = GetCurrentThreadId();
                let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0);
                let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), None, 0);

                if stop.requested() || stopped_bg.load(Ordering::SeqCst) {
                    if let Ok(h) = mouse {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    if let Ok(h) = keys {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    let _ = ready_tx.send(tid);
                    mark_done(&done_bg);
                    return;
                }

                thread_id_bg.store(tid, Ordering::Release);
                stop.on_raise(move || {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                });
                let _ = ready_tx.send(tid);

                if !(stop.requested() || stopped_bg.load(Ordering::SeqCst)) {
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
                }

                if let Ok(h) = mouse {
                    let _ = UnhookWindowsHookEx(h);
                }
                if let Ok(h) = keys {
                    let _ = UnhookWindowsHookEx(h);
                }
                mark_done(&done_bg);
            }
        });

        if started.is_err() {
            mark_done(&done);
        } else {
            let _ = ready_rx.recv_timeout(Duration::from_secs(2));
        }
        ScrollHooks {
            thread_id,
            stopped,
            done,
        }
    }

    fn mark_done(done: &(Mutex<bool>, Condvar)) {
        *done.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        done.1.notify_all();
    }

    impl ScrollHooks {
        pub(super) fn thread_id(&self) -> u32 {
            self.thread_id.load(Ordering::Acquire)
        }

        pub(super) fn said(&self) -> Option<Said> {
            match SAID.load(Ordering::Relaxed) {
                FINISH => Some(Said::Finish),
                CANCEL => Some(Said::Cancel),
                _ => None,
            }
        }

        pub(super) fn let_go(&self) {
            let until = Instant::now() + Duration::from_millis(600);
            while BUTTON_HELD.load(Ordering::Relaxed) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        pub(super) fn wait_finished(&self, timeout: Duration) -> bool {
            let guard = self.done.0.lock().unwrap_or_else(|e| e.into_inner());
            let (guard, _) = self
                .done
                .1
                .wait_timeout_while(guard, timeout, |done| !*done)
                .unwrap_or_else(|e| e.into_inner());
            *guard
        }

        pub(super) fn stop_and_wait(&self, timeout: Duration) -> bool {
            self.stopped.store(true, Ordering::SeqCst);
            let tid = self.thread_id();
            if tid != 0 {
                // SAFETY: `tid` is a live hook thread with an initialized message queue.
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            self.wait_finished(timeout)
        }
    }

    impl Drop for ScrollHooks {
        fn drop(&mut self) {
            let _ = self.stop_and_wait(Duration::from_millis(500));
        }
    }

    unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        let ours = std::panic::catch_unwind(|| {
            if code >= 0 && SAID.load(Ordering::Relaxed) != IDLE {
                match w.0 as u32 {
                    WM_LBUTTONDOWN => {
                        let _ = SAID.compare_exchange(
                            NOTHING,
                            FINISH,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        );
                        BUTTON_HELD.store(true, Ordering::Relaxed);
                        return true;
                    }
                    WM_LBUTTONUP if BUTTON_HELD.swap(false, Ordering::Relaxed) => return true,
                    _ => {}
                }
            }
            false
        });
        if matches!(ours, Ok(true)) {
            return LRESULT(1);
        }
        unsafe { CallNextHookEx(None, code, w, l) }
    }

    unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
        let ours = std::panic::catch_unwind(|| {
            if code >= 0 && SAID.load(Ordering::Relaxed) != IDLE {
                let vk = unsafe { (*(l.0 as *const KBDLLHOOKSTRUCT)).vkCode };
                let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let up = matches!(w.0 as u32, WM_KEYUP | WM_SYSKEYUP);
                let said = if vk == VK_RETURN.0 as u32 {
                    FINISH
                } else if vk == VK_ESCAPE.0 as u32 {
                    CANCEL
                } else {
                    NOTHING
                };
                if said != NOTHING && (down || up) {
                    if down {
                        let _ =
                            SAID.compare_exchange(NOTHING, said, Ordering::Relaxed, Ordering::Relaxed);
                    }
                    return true;
                }
            }
            false
        });
        if matches!(ours, Ok(true)) {
            return LRESULT(1);
        }
        unsafe { CallNextHookEx(None, code, w, l) }
    }
}

#[cfg(not(windows))]
mod input {
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::time::Duration;

    use super::Threads;

    pub enum Said {
        Finish,
        Cancel,
    }

    const IDLE: u8 = 0;
    const NOTHING: u8 = 1;

    static SAID: AtomicU8 = AtomicU8::new(IDLE);
    static BUTTON_HELD: AtomicBool = AtomicBool::new(false);

    pub(super) fn try_claim_hook_slot() -> bool {
        let claimed = SAID
            .compare_exchange(IDLE, NOTHING, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        if claimed {
            BUTTON_HELD.store(false, Ordering::SeqCst);
        }
        claimed
    }

    pub(super) fn release_hook_slot() {
        BUTTON_HELD.store(false, Ordering::SeqCst);
        SAID.store(IDLE, Ordering::SeqCst);
    }

    pub(super) struct ScrollHooks;

    pub(super) fn watch(_threads: &Threads) -> ScrollHooks {
        ScrollHooks
    }

    impl ScrollHooks {
        pub(super) fn thread_id(&self) -> u32 {
            0
        }

        pub(super) fn said(&self) -> Option<Said> {
            None
        }

        pub(super) fn let_go(&self) {}

        pub(super) fn wait_finished(&self, _timeout: Duration) -> bool {
            true
        }

        pub(super) fn stop_and_wait(&self, _timeout: Duration) -> bool {
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(test)] static SCROLL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_trail_says_where_it_looked_what_each_step_did_and_stops_growing() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("fr-scroll-trail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("flashrail-scroll.log");
        {
            let mut trail = Trail::start_at(
                &path,
                (-1800, 40, 900, 600),
                "the screen at (-1800, 0) of 1800 x 2880 at 200 %",
            );
            trail.line(format_args!("{:?}, {} rows", Step::Moved(42), 642));
            trail.line(format_args!("{:?}, {} rows", Step::NoMatch, 642));
            for _ in 0..Trail::MOST_LINES + 50 {
                trail.line("again");
            }
            trail.last("end: Done");
            let so_far = std::fs::read_to_string(&path).unwrap();
            assert!(
                so_far.trim_end().ends_with("end: Done"),
                "the end line is on disk"
            );
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            text.lines().next().unwrap().contains("(-1800, 40, 900, 600)"),
            "{}",
            &text[..200.min(text.len())]
        );
        assert!(text.contains("Moved(42), 642 rows") && text.contains("NoMatch, 642 rows"));
        assert_eq!(text.lines().count() as u32, Trail::MOST_LINES + 2);
        assert!(text.contains("(the steps stop here)"));
    }

    #[test]
    fn it_says_it_lost_its_place_only_after_a_few_misses_and_found_it_again() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = Follow::default();
        assert_eq!(
            f.after(Step::NoMatch),
            None,
            "one miss is a hover or a blink"
        );
        assert_eq!(f.after(Step::Moved(40)), None);
        for _ in 1..LOST_AFTER {
            assert_eq!(f.after(Step::NoMatch), None);
        }
        assert_eq!(f.after(Step::NoMatch), Some(true), "lost");
        assert_eq!(f.after(Step::NoMatch), None, "said once");
        assert_eq!(f.after(Step::Moved(30)), Some(false), "lined up again");
    }

    #[test]
    fn ends_that_need_a_notice_say_why() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(ScrollEnd::Done.notice(900), None);
        assert_eq!(ScrollEnd::Cancelled.notice(900), None);
        assert!(ScrollEnd::Cap
            .notice(31_000)
            .unwrap()
            .contains("31000 px"));
        assert!(ScrollEnd::Failed("x".into()).notice(0).unwrap().contains('x'));
    }

    #[test]
    fn mostly_still_accepts_localized_animation_and_rejects_scrolling() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let base = RgbaImage::from_fn(400, 400, |x, y| {
            let v = ((x * 7 + y * 13) % 256) as u8;
            image::Rgba([v, v.wrapping_mul(3), 255 - v, 255])
        });
        let mut animated = base.clone();
        for y in 40..64 {
            for x in 40..140 {
                animated.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        assert!(
            mostly_still(&base, &animated),
            "small animated patch counts as settled"
        );
        let scrolled = RgbaImage::from_fn(400, 400, |x, y| *base.get_pixel(x, (y + 20) % 400));
        assert!(
            !mostly_still(&base, &scrolled),
            "active scroll is not settled"
        );
    }

    #[test]
    fn single_session_rejects_concurrent_scroll_run_and_recovers_after_drop() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let threads = Threads::new().expect("threads runtime");
        let allowed = crate::privacy::allowed_regardless();
        let gate = ScrollGate::new();

        let first = ScrollSession::acquire(Some(&gate)).expect("first session acquires gate");
        assert_eq!(first.generation(), 1);
        assert!(gate.is_active());

        let (tx, rx) = mpsc::channel();
        run(
            &threads,
            &allowed,
            Some(&gate),
            ScrollJob {
                area: (0, 0, 200, 200),
                stop: CancelFlag::new(),
                events: tx,
            },
        );

        let ev = rx.recv_timeout(Duration::from_secs(2)).expect("done event");
        match ev {
            ScrollEvent::Done { end, .. } => match end {
                ScrollEnd::Failed(msg) => assert!(msg.contains("already")),
                other => panic!("expected Failed rejection, got {other:?}"),
            },
            other => panic!("expected Done event, got {other:?}"),
        }

        drop(first);
        assert!(!gate.is_active());
        let second = ScrollSession::acquire(Some(&gate)).expect("gate free after first drop");
        assert_eq!(second.generation(), 2);
        drop(second);
    }

    #[test]
    fn scroll_hooks_stop_on_raise_exits_via_wm_quit_under_500ms() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let threads = Threads::new().expect("threads runtime");
        assert!(input::try_claim_hook_slot());
        let hooks = input::watch(&threads);
        if cfg!(windows) {
            assert_ne!(hooks.thread_id(), 0, "hook thread published tid");
        }

        let started = Instant::now();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(2));
        let elapsed = started.elapsed();

        assert!(
            report.not_stopped.is_empty(),
            "hook thread failed to exit cleanly on stop_all: {report:?}"
        );
        assert!(
            hooks.wait_finished(Duration::from_millis(500)),
            "hook thread finished event observed"
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "hook shutdown took {elapsed:?}, expected < 500ms"
        );
        drop(hooks);
        input::release_hook_slot();
    }

    #[test]
    fn settle_guard_panic_cleanup_releases_hook_and_session_lock() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let threads = Threads::new().expect("threads runtime");
        let allowed = crate::privacy::allowed_regardless();
        let gate = ScrollGate::new();

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let cancel = CancelFlag::new();
            let panic_grab = || -> Result<RgbaImage, String> {
                panic!("simulated capture panic inside scroll session");
            };
            follow_with(
                &threads,
                &allowed,
                Some(&gate),
                (0, 0, 200, 200),
                &cancel,
                &|_| {},
                Duration::ZERO,
                Some(&panic_grab),
            )
        }));
        assert!(panicked.is_err(), "grab panic must surface cleanly");
        assert!(!gate.is_active(), "SettleGuard cleared ScrollGate active bit");
        let wait_dead = Instant::now() + Duration::from_millis(250);
        while !threads.live().is_empty() && Instant::now() < wait_dead {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            threads.live().is_empty(),
            "SettleGuard posted WM_QUIT and waited for hook thread exit: {:?}",
            threads.live()
        );

        let cancel_after = CancelFlag::new();
        cancel_after.cancel();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let static_frame = RgbaImage::from_pixel(120, 120, image::Rgba([40, 42, 46, 255]));
        let recovered_grab = || -> Result<RgbaImage, String> {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(static_frame.clone())
        };
        let (img, end) = follow_with(
            &threads,
            &allowed,
            Some(&gate),
            (0, 0, 120, 120),
            &cancel_after,
            &|_| {},
            Duration::ZERO,
            Some(&recovered_grab),
        );
        assert_eq!(end, ScrollEnd::Done);
        assert_eq!(img.dimensions(), (120, 120));
        assert!(!gate.is_active());
    }

    #[test]
    fn follow_stops_at_32mp_cap_with_end_cap() {
        let _guard = SCROLL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let threads = Threads::new().expect("threads runtime");
        let allowed = crate::privacy::allowed_regardless();
        let gate = ScrollGate::new();

        let w = 32_000u32;
        let frame_h = 600u32;
        let total_h = 1200u32;
        let mut raw = vec![0u8; (w as usize) * (total_h as usize) * 4];
        for y in 0..total_h as usize {
            let mut r = (y as u32).wrapping_mul(0x9E37_79B9);
            r ^= r >> 16;
            r = r.wrapping_mul(0x85EB_CA6B);
            r ^= r >> 13;
            let row = &mut raw[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
            for (chunk_i, px) in row.chunks_exact_mut(4).enumerate() {
                let x_bin = (chunk_i as u32) / 500;
                let v = (r.wrapping_add(x_bin.wrapping_mul(0x045D_9F3B)) >> 24) as u8;
                px[0] = v;
                px[1] = v.wrapping_mul(3);
                px[2] = 255 - v;
                px[3] = 255;
            }
        }
        let f0 = RgbaImage::from_raw(
            w,
            frame_h,
            raw[..(frame_h as usize) * (w as usize) * 4].to_vec(),
        )
        .unwrap();
        let start1 = 450usize * (w as usize) * 4;
        let f1 = RgbaImage::from_raw(
            w,
            frame_h,
            raw[start1..start1 + (frame_h as usize) * (w as usize) * 4].to_vec(),
        )
        .unwrap();

        let step_count = std::sync::atomic::AtomicUsize::new(0);
        let feed = || -> Result<RgbaImage, String> {
            let n = step_count.fetch_add(1, Ordering::Relaxed);
            Ok(if n == 0 { f0.clone() } else { f1.clone() })
        };

        let progress = std::sync::Mutex::new(Vec::new());
        let (img, end) = follow_with(
            &threads,
            &allowed,
            Some(&gate),
            (0, 0, w as i32, frame_h as i32),
            &CancelFlag::new(),
            &|ev| {
                if let ScrollEvent::Progress(h) = ev {
                    progress.lock().unwrap_or_else(|e| e.into_inner()).push(h);
                }
            },
            Duration::ZERO,
            Some(&feed),
        );
        assert_eq!(end, ScrollEnd::Cap);
        assert_eq!(img.height(), 1050);
        assert_eq!(*progress.lock().unwrap_or_else(|e| e.into_inner()), vec![1050]);
        assert!(!gate.is_active());
    }
}
