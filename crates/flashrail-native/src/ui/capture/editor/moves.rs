//! The pointer's in-between points while a freehand stroke is drawn.
//!
//! Windows posts one `WM_MOUSEMOVE` for however far the mouse went since the
//! window last read its queue, so while a frame is being drawn the moves in
//! between are lost and a fast stroke gets a point a frame (about 60 a
//! second against the mouse's hundreds). The system keeps the last 64
//! positions the mouse reported (`GetMouseMovePointsEx`); each move takes
//! the ones it skipped since the previous move, so the stroke has the
//! points the hand actually passed through.
//!
//! The history is in screen pixels. A point it does not hold (a stroke
//! faster than 64 reports, or a history kept in another space than this
//! window's pixels) recovers nothing: the stroke keeps the moves it got, as
//! it always did.

use super::host::HostFacts;

/// What the previous move left: its place in the history, and where it was
/// in the window, to keep recovered points near the path between moves.
#[derive(Debug, Default)]
pub(super) struct Moves {
    #[cfg(windows)]
    last: Option<(windows::Win32::UI::Input::KeyboardAndMouse::MOUSEMOVEPOINT, (i32, i32))>,
}

impl Moves {
    /// A stroke starts at `client` (window pixels): later moves recover the
    /// points from here on.
    pub(super) fn start(&mut self, host: &HostFacts, client: (i32, i32)) {
        #[cfg(windows)]
        { self.last = None; let _ = self.since_last(host, client); }
        #[cfg(not(windows))]
        { let _ = (host, client); }
    }

    /// The points the mouse passed through after the previous move and
    /// before this one at `client`, oldest first, in window pixels; none
    /// when they can't be told.
    pub(super) fn since_last(&mut self, host: &HostFacts, client: (i32, i32)) -> Vec<(i32, i32)> {
        #[cfg(windows)]
        { self.since_last_windows(host, client).unwrap_or_default() }
        #[cfg(not(windows))]
        { let _ = (host, client); Vec::new() }
    }

    #[cfg(windows)]
    fn since_last_windows(&mut self, host: &HostFacts, client: (i32, i32)) -> Option<Vec<(i32, i32)>> {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetMouseMovePointsEx, GMMP_USE_DISPLAY_POINTS, MOUSEMOVEPOINT};

        let previous = self.last.take();
        if host.hwnd == 0 { return None; }
        let hwnd = HWND(host.hwnd as *mut core::ffi::c_void);
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: `origin` outlives the call; `hwnd` is this window's.
        if !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() { return None; }
        // The history wants and gives 16-bit screen coordinates; a screen
        // left of or above the main one wraps (as the docs' sample does).
        let here = MOUSEMOVEPOINT { x: (client.0 + origin.x) & 0xFFFF, y: (client.1 + origin.y) & 0xFFFF, time: 0, dwExtraInfo: 0 };
        let mut buf = [MOUSEMOVEPOINT::default(); 64];
        // SAFETY: `here` outlives the call and `buf` is the slice it fills.
        let n = unsafe { GetMouseMovePointsEx(std::mem::size_of::<MOUSEMOVEPOINT>() as u32, &here, &mut buf, GMMP_USE_DISPLAY_POINTS) };
        // Newest first: `buf[0]` is this move itself.
        let found = usize::try_from(n).ok().filter(|&n| n > 0)?;
        let history: Vec<Report> = buf[..found].iter().map(|m| (m.x, m.y, m.time)).collect();
        self.last = Some((buf[0], client));
        let (before, from) = previous?;
        let points = between(&history, (before.x, before.y, before.time), (origin.x, origin.y))?;
        near_the_path(&points, from, client).then_some(points)
    }
}

/// One mouse report as the history gives it: 16-bit wrapped screen
/// coordinates and its time in milliseconds.
type Report = (i32, i32, u32);

/// The reports in `history` (newest first, `history[0]` this move) that
/// came after `before`, oldest first, in window pixels (the window's client
/// corner at the screen point `origin`). When `before` has already left a
/// full history (a long frame, a very fast mouse), every report in it is
/// newer, so all but this move are taken. `None` when nothing between can
/// be told.
fn between(history: &[Report], before: Report, origin: (i32, i32)) -> Option<Vec<(i32, i32)>> {
    const FULL: usize = 64;
    let k = match history.iter().position(|r| *r == before) {
        Some(k) => k,
        // Gone from a full history, and the oldest still in it came after.
        None if history.len() == FULL && history[FULL - 1].2.wrapping_sub(before.2) as i32 >= 0 => FULL,
        None => return None,
    };
    // The same report again (a move the loop repeats): nothing between.
    if k <= 1 { return None; }
    let unwrap = |v: i32| if v > 32767 { v - 65536 } else { v };
    Some(history[1..k].iter().rev().map(|&(x, y, _)| (unwrap(x) - origin.0, unwrap(y) - origin.1)).collect())
}

/// Whether every recovered point lies near the way from `from` to `to`: a
/// hand may curve between two moves, but not wander further than the
/// distance it covered (plus a little), so a history kept in another space
/// than the window's pixels is never drawn.
fn near_the_path(points: &[(i32, i32)], from: (i32, i32), to: (i32, i32)) -> bool {
    let d = |a: (i32, i32), b: (i32, i32)| (((a.0 - b.0) as f32).powi(2) + ((a.1 - b.1) as f32).powi(2)).sqrt();
    let reach = d(from, to) + 24.0;
    points.iter().all(|&p| d(p, from) <= reach && d(p, to) <= reach)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovered_points_must_lie_near_the_way_between_two_moves() {
        // An arc between two moves 60 px apart: kept.
        assert!(near_the_path(&[(20, 10), (40, 12)], (0, 0), (60, 0)));
        // Points from another space (a history in scaled pixels): dropped.
        assert!(!near_the_path(&[(400, 300)], (600, 450), (640, 450)));
        assert!(near_the_path(&[], (0, 0), (0, 0)));
    }

    #[test]
    fn the_history_gives_the_reports_between_two_moves_oldest_first() {
        // Newest first; the window's corner at screen (-1800, 0), the left screen.
        let wrap = |v: i32| v & 0xFFFF;
        let at = |x: i32, y: i32, t: u32| (wrap(x), wrap(y), t);
        let history = [at(-1700, 50, 40), at(-1710, 48, 38), at(-1720, 46, 36), at(-1730, 44, 34), at(-1740, 42, 30)];
        let before = at(-1730, 44, 34);
        assert_eq!(between(&history, before, (-1800, 0)), Some(vec![(80, 46), (90, 48)]));
        // The same report again, or the one just before: nothing between.
        assert_eq!(between(&history, at(-1700, 50, 40), (-1800, 0)), None);
        assert_eq!(between(&history, at(-1710, 48, 38), (-1800, 0)), None);
        // Not in a short history: nothing told.
        assert_eq!(between(&history, at(5, 5, 1), (-1800, 0)), None);
        // Gone from a full one whose oldest report came after it: all but this move.
        let full: Vec<Report> = (0..64).map(|i| at(1000 - i, 10, 500 - i as u32)).collect();
        let got = between(&full, at(1, 1, 400), (0, 0)).unwrap();
        assert_eq!((got.len(), got.first().copied(), got.last().copied()), (63, Some((937, 10)), Some((999, 10))));
        // Gone, but older than the oldest report could be: no guess.
        assert_eq!(between(&full, at(1, 1, 450), (0, 0)), None);
    }
}
