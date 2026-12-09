//! Which part of a window scrolls, for SCROLL mode's highlight: point at a
//! browser and the page lights up, not the tabs and address bar around it.
//!
//! Windows asks UI Automation, walking down from the window under the
//! pointer toward the pointer and keeping the innermost element that
//! scrolls up and down and is big enough to be a page. The capture screen
//! covers everything, so the window is asked by its handle, never by point.
//! Slow apps can take a while to answer, so [`probe`] asks a `--scroll-parts`
//! helper child it keeps for the capture session, so UI Automation never
//! loads into the UI process.

use std::io::{self, BufRead, BufReader, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::helper::{bind_stop, spawn_helper, Io, PipeHandles, Spec, CREATE_NO_WINDOW};
use crate::job::{Job, SessionJob};
use crate::threads::{Stop, Threads, Writes};

/// A screen rectangle, `(x, y, w, h)`, in virtual-screen device pixels.
pub type Rect = (i32, i32, i32, i32);

/// A question for the scroll-part probe: a window's handle and a
/// virtual-screen point in it.
pub type ScrollAsk = (isize, (i32, i32));

/// The longest one answer may take before the child is killed.
pub const PROBE_BOUND: Duration = Duration::from_secs(10);

/// Smaller than this is a list box or a code block, not the page.
pub const MIN_PART: (i32, i32) = (160, 120);

/// Build the helper specification for `--scroll-parts`.
pub fn scroll_parts_spec() -> Spec {
    let mut spec = Spec::new(flashrail_supervisor::app_program());
    spec.arg("--scroll-parts")
        .stdin(Io::Piped)
        .stdout(Io::Piped)
        .stderr(Io::Null)
        .creation_flags(CREATE_NO_WINDOW);
    spec
}

enum Turn {
    Ask(String, mpsc::Sender<io::Result<String>>),
    Close,
}

/// The child stopped answering (crashed, pipe broke, or exceeded the bound)
/// and was terminated.
#[derive(Debug, PartialEq, Eq)]
pub struct Broke;

/// Reusable handle to a live `--scroll-parts` child process and its pipe
/// owner thread.
pub struct PartsChild {
    turns: Option<mpsc::Sender<Turn>>,
    handles: PipeHandles,
    ended: mpsc::Receiver<()>,
    pipe_ended: bool,
}

impl PartsChild {
    /// Start the `--scroll-parts` helper process and its registered pipe-pump thread.
    pub fn start(
        threads: &Threads,
        session: Option<&SessionJob>,
        tree: Option<&Job>,
    ) -> io::Result<Self> {
        Self::start_with_spec(threads, session, tree, &scroll_parts_spec())
    }

    fn start_with_spec(
        threads: &Threads,
        session: Option<&SessionJob>,
        tree: Option<&Job>,
        spec: &Spec,
    ) -> io::Result<Self> {
        let helper = spawn_helper(session, tree, spec)
            .map_err(|e| io::Error::other(format!("scroll-parts start failed: {e}")))?;
        let mut handles = helper.into_pipe_handles();
        let (Some(stdin), Some(stdout)) = (handles.stdin.take(), handles.stdout.take()) else {
            let _ = handles.kill();
            let _ = handles.wait();
            return Err(io::Error::other("the scroll-parts child has no pipes"));
        };
        let stop_ender = match handles.ender() {
            Ok(e) => e,
            Err(e) => {
                let _ = handles.kill();
                let _ = handles.wait();
                return Err(e);
            }
        };
        let (turns, asked) = mpsc::channel::<Turn>();
        let (end_tx, ended) = mpsc::channel::<()>();
        let wake_turns = turns.clone();
        let started = threads.spawn("scroll-parts-pipe", Writes::No, move |stop| {
            stop.on_raise(move || {
                let _ = wake_turns.send(Turn::Close);
            });
            bind_stop(&stop, stop_ender);
            pump(stdin, stdout, asked, &stop);
            let _ = end_tx.send(());
        });
        if let Err(e) = started {
            let _ = handles.kill();
            let _ = handles.wait();
            return Err(io::Error::other(format!(
                "its pipe thread did not start: {e}"
            )));
        }
        Ok(PartsChild {
            turns: Some(turns),
            handles,
            ended,
            pipe_ended: false,
        })
    }

    pub fn pid(&self) -> u32 {
        self.handles.id()
    }

    /// Ask one scroll-part question within `bound`; on timeout or broken pipe
    /// the helper is terminated so subsequent asks spawn a clean replacement.
    pub fn ask(&mut self, question: ScrollAsk, bound: Duration) -> Result<Option<Rect>, Broke> {
        let (reply, got) = mpsc::channel();
        let sent = self
            .turns
            .as_ref()
            .is_some_and(|t| t.send(Turn::Ask(ask_line(question), reply)).is_ok());
        let line = if sent {
            got.recv_timeout(bound).ok().and_then(Result::ok)
        } else {
            None
        };
        match line {
            Some(line) => Ok(parse_part(&line)),
            None => {
                let _ = self.handles.kill();
                self.turns = None;
                Err(Broke)
            }
        }
    }

    /// Wait for the pipe-pump thread to drain up to `bound`.
    pub fn wait_pipe_end(&mut self, bound: Duration) -> bool {
        if !self.pipe_ended {
            self.pipe_ended = !matches!(
                self.ended.recv_timeout(bound),
                Err(RecvTimeoutError::Timeout)
            );
        }
        self.pipe_ended
    }

    /// Close stdin (prompting clean EOF exit), wait up to `bound`, and force
    /// termination if the helper has not exited.
    pub fn end(mut self, bound: Duration) {
        self.turns = None;
        let _ = self.wait_pipe_end(bound);
        let until = Instant::now() + bound;
        while Instant::now() < until {
            if self.handles.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.handles.kill();
        let _ = self.handles.wait();
    }
}

impl Drop for PartsChild {
    fn drop(&mut self) {
        self.turns = None;
        if matches!(self.handles.try_wait(), Ok(None)) {
            let _ = self.handles.kill();
            let _ = self.handles.wait();
        }
    }
}

fn pump(
    mut stdin: std::fs::File,
    stdout: std::fs::File,
    asked: mpsc::Receiver<Turn>,
    stop: &Stop,
) {
    let mut out = BufReader::new(stdout);
    for turn in asked {
        if stop.requested() {
            return;
        }
        let Turn::Ask(line, reply) = turn else {
            return;
        };
        let got = write_line(&mut stdin, &line)
            .and_then(|()| stdin.flush())
            .and_then(|()| read_line(&mut out));
        let broke = got.is_err();
        let _ = reply.send(got);
        if broke {
            return;
        }
    }
}

/// Answer scroll-part questions across a capture session, reusing one
/// `--scroll-parts` helper on Windows and restarting it if a question times out.
pub fn probe(
    threads: &Threads,
    stop: &Stop,
    session: Option<&SessionJob>,
    tree: Option<&Job>,
    asks: mpsc::Receiver<ScrollAsk>,
    answer: &dyn Fn(ScrollAsk, Option<Rect>) -> bool,
) {
    #[cfg(windows)]
    in_child(threads, stop, session, tree, asks, answer);
    #[cfg(not(windows))]
    {
        let _ = (threads, stop, session, tree);
        for ask in asks {
            if !answer(ask, part_at(ask.0, ask.1)) {
                break;
            }
        }
    }
}

#[cfg(windows)]
fn in_child(
    threads: &Threads,
    stop: &Stop,
    session: Option<&SessionJob>,
    tree: Option<&Job>,
    asks: mpsc::Receiver<ScrollAsk>,
    answer: &dyn Fn(ScrollAsk, Option<Rect>) -> bool,
) {
    let mut child: Option<PartsChild> = None;
    loop {
        if stop.requested() {
            break;
        }
        let ask = match asks.recv_timeout(Duration::from_millis(50)) {
            Ok(ask) => ask,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if stop.requested() {
            break;
        }
        if child.is_none() {
            child = PartsChild::start(threads, session, tree).ok();
        }
        let part = match child.as_mut().map(|c| c.ask(ask, PROBE_BOUND)) {
            Some(Ok(part)) => part,
            Some(Err(Broke)) => {
                if let Some(c) = child.as_mut() {
                    c.wait_pipe_end(Duration::from_secs(1));
                }
                child = None;
                None
            }
            None => None,
        };
        if !answer(ask, part) {
            break;
        }
    }
    if let Some(c) = child {
        c.end(Duration::from_secs(1));
    }
}

/// `--scroll-parts`: one question line in, one answer line out, until stdin
/// ends. Returns the child exit code without terminating the process directly.
pub fn run_scroll_parts_child() -> u32 {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Some((hwnd, p)) = line.ok().as_deref().and_then(parse_ask) else {
            return 1;
        };
        if flashrail_supervisor::identity().test_instance && hwnd == -1 {
            std::thread::sleep(Duration::from_secs(60));
        }
        if writeln!(out, "{}", part_line(part_at(hwnd, p)))
            .and_then(|()| out.flush())
            .is_err()
        {
            return 1;
        }
    }
    0
}

fn write_line(stdin: &mut std::fs::File, line: &str) -> io::Result<()> {
    stdin.write_all(line.as_bytes())?;
    stdin.write_all(b"\n")
}

fn read_line(out: &mut BufReader<std::fs::File>) -> io::Result<String> {
    let mut line = String::new();
    match out.read_line(&mut line)? {
        0 => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => Ok(line),
    }
}

pub(crate) fn ask_line((hwnd, (x, y)): ScrollAsk) -> String {
    serde_json::json!({ "hwnd": hwnd, "x": x, "y": y }).to_string()
}

pub(crate) fn parse_ask(line: &str) -> Option<ScrollAsk> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let n = |k: &str| v.get(k).and_then(serde_json::Value::as_i64);
    Some((n("hwnd")? as isize, (n("x")? as i32, n("y")? as i32)))
}

pub(crate) fn part_line(part: Option<Rect>) -> String {
    serde_json::json!({ "part": part.map(|(x, y, w, h)| [x, y, w, h]) }).to_string()
}

pub(crate) fn parse_part(line: &str) -> Option<Rect> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let r = v.get("part")?.as_array()?;
    let n = |i: usize| r.get(i).and_then(serde_json::Value::as_i64).map(|n| n as i32);
    Some((n(0)?, n(1)?, n(2)?, n(3)?))
}

/// The part of window `hwnd` under virtual-screen point `p` that scrolls,
/// or `None` when nothing there does (or the window doesn't say).
#[cfg(windows)]
pub fn part_at(hwnd: isize, p: (i32, i32)) -> Option<Rect> {
    imp::part_at(hwnd, p)
}

#[cfg(not(windows))]
pub fn part_at(_hwnd: isize, _p: (i32, i32)) -> Option<Rect> {
    None
}

/// From the path walked down toward the pointer (outermost first): each
/// element's rectangle and whether it scrolls up and down. The innermost
/// one that scrolls, holds the point and is big enough to be a page.
pub fn innermost_part(path: &[(Rect, bool)], p: (i32, i32)) -> Option<Rect> {
    path.iter()
        .rev()
        .find(|(r, scrolls)| {
            *scrolls && contains(*r, p) && r.2 >= MIN_PART.0 && r.3 >= MIN_PART.1
        })
        .map(|(r, _)| *r)
}

fn contains(r: Rect, p: (i32, i32)) -> bool {
    p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
}

#[cfg(windows)]
mod imp {
    use super::{contains, innermost_part, Rect};
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::Accessibility::{
        IUIAutomation, IUIAutomationElement, IUIAutomationScrollPattern, IUIAutomationTreeWalker,
        UIA_DocumentControlTypeId, UIA_ScrollPatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        ChildWindowFromPointEx, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT,
    };

    const BUDGET: Duration = Duration::from_millis(1500);
    const MAX_DEPTH: usize = 40;
    const MAX_SIBLINGS: usize = 400;

    pub fn part_at(hwnd: isize, p: (i32, i32)) -> Option<Rect> {
        crate::uia::with_com(|| {
            let uia2 = crate::uia::client()?;
            let uia: IUIAutomation = uia2.cast()?;
            let top = HWND(hwnd as *mut _);
            let deadline = Instant::now() + BUDGET;
            // The child window under the pointer has the smaller tree; Chromium
            // layers a see-through HWND over its page, so fall back to `top`.
            // SAFETY: queries Win32 child windows and reads UIA elements bounded by `deadline`.
            Ok(unsafe {
                let host = deepest_child(top, p);
                let found = walk(&uia, host, p, deadline);
                if found.is_some() || host == top {
                    found
                } else {
                    walk(&uia, top, p, deadline)
                }
            })
        })
        .ok()
        .flatten()
    }

    unsafe fn walk(
        uia: &IUIAutomation,
        from: HWND,
        p: (i32, i32),
        deadline: Instant,
    ) -> Option<Rect> {
        let walker = uia.ControlViewWalker().ok()?;
        let el: IUIAutomationElement = uia.ElementFromHandle(from).ok()?;
        let mut found = Found::default();
        let mut path = Vec::new();
        down(&walker, &el, p, deadline, &mut path, &mut found);
        found.part.or(found.document).map(|(_, r)| r)
    }

    #[derive(Default)]
    struct Found {
        part: Option<(usize, Rect)>,
        document: Option<(usize, Rect)>,
    }

    unsafe fn down(
        walker: &IUIAutomationTreeWalker,
        el: &IUIAutomationElement,
        p: (i32, i32),
        deadline: Instant,
        path: &mut Vec<(Rect, bool)>,
        found: &mut Found,
    ) {
        if path.len() >= MAX_DEPTH || Instant::now() > deadline {
            return;
        }
        let Some(r) = rect_of(el) else { return };
        path.push((r, scrolls(el)));
        let depth = path.len();
        // Outermost document fallback for Firefox-family browsers whose showing
        // page document reports no scroll pattern and may report offscreen.
        if el
            .CurrentControlType()
            .is_ok_and(|t| t == UIA_DocumentControlTypeId)
            && innermost_part(&[(r, true)], p).is_some()
            && found.document.is_none_or(|(d, _)| depth < d)
        {
            found.document = Some((depth, r));
        }
        if let Some(part) = innermost_part(path, p) {
            let depth = path.iter().rposition(|(pr, _)| *pr == part).unwrap_or(0);
            if found.part.is_none_or(|(d, _)| depth > d) {
                found.part = Some((depth, part));
            }
        }
        let mut child = walker.GetFirstChildElement(el).ok();
        let mut seen = 0;
        while let Some(c) = child {
            if Instant::now() > deadline || seen >= MAX_SIBLINGS {
                break;
            }
            if rect_of(&c).is_some_and(|cr| contains(cr, p)) {
                down(walker, &c, p, deadline, path, found);
            }
            child = walker.GetNextSiblingElement(&c).ok();
            seen += 1;
        }
        path.pop();
    }

    unsafe fn deepest_child(top: HWND, p: (i32, i32)) -> HWND {
        let mut h = top;
        for _ in 0..16 {
            let mut pt = POINT { x: p.0, y: p.1 };
            if !ScreenToClient(h, &mut pt).as_bool() {
                break;
            }
            let c = ChildWindowFromPointEx(h, pt, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT);
            if c.is_invalid() || c == h {
                break;
            }
            h = c;
        }
        h
    }

    unsafe fn rect_of(el: &IUIAutomationElement) -> Option<Rect> {
        let r: RECT = el.CurrentBoundingRectangle().ok()?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        (w > 0 && h > 0).then_some((r.left, r.top, w, h))
    }

    unsafe fn scrolls(el: &IUIAutomationElement) -> bool {
        el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
            .and_then(|s| s.CurrentVerticallyScrollable())
            .is_ok_and(|b| b.as_bool())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_innermost_big_scrolling_part_under_the_point_wins() {
        let window = ((0, 0, 1200, 900), false);
        let page = ((0, 100, 1200, 800), true);
        let article = ((200, 150, 800, 700), true);
        let code_box = ((300, 400, 400, 80), true);
        let p = (350, 420);
        assert_eq!(
            innermost_part(&[window, page, article, code_box], p),
            Some(article.0),
            "a short code box is not the page"
        );
        assert_eq!(innermost_part(&[window, page], p), Some(page.0));
        assert_eq!(innermost_part(&[window], p), None, "nothing scrolls");
        assert_eq!(
            innermost_part(&[window, ((900, 0, 300, 900), true)], p),
            None
        );
    }

    #[test]
    fn questions_and_answers_read_back_as_written() {
        assert_eq!(
            parse_ask(&ask_line((-4, (10, -20)))),
            Some((-4, (10, -20)))
        );
        assert_eq!(
            parse_part(&part_line(Some((1, 2, 300, 400)))),
            Some((1, 2, 300, 400))
        );
        assert_eq!(parse_part(&part_line(None)), None);
        assert_eq!(parse_ask("not json"), None);
        assert_eq!(parse_part("{\"part\": null}"), None);
    }

    #[test]
    fn scroll_parts_spec_targets_app_program() {
        let spec = scroll_parts_spec();
        assert_eq!(
            spec.program(),
            flashrail_supervisor::app_program().as_os_str()
        );
        assert_eq!(
            spec.arguments(),
            &[std::ffi::OsString::from("--scroll-parts")]
        );
    }

    #[test]
    fn parts_child_stops_cleanly_when_threads_stop_all_fires() {
        let threads = Threads::new().expect("runtime");
        let mut spec = Spec::new("ping.exe");
        spec.args(["-n", "30", "127.0.0.1"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Io::Piped)
            .stdout(Io::Piped)
            .stderr(Io::Null);
        let child = PartsChild::start_with_spec(&threads, None, None, &spec).expect("parts child");
        std::thread::sleep(Duration::from_millis(40));

        let started = Instant::now();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        let elapsed = started.elapsed();

        assert!(
            report.not_stopped.is_empty(),
            "stop_all left pipe pump running: {report:?}"
        );
        assert!(
            elapsed < Duration::from_millis(1500),
            "PartsChild stop took too long ({elapsed:?})"
        );
        drop(child);
    }

    /// Asks a real window: FF_PART="hwnd,x,y" (decimal). Prints the part
    /// and how long the answer took.
    #[test]
    #[ignore]
    fn part_of_a_real_window() {
        let v: Vec<i64> = std::env::var("FF_PART")
            .unwrap()
            .split(',')
            .map(|s| s.trim().parse().unwrap())
            .collect();
        let t = Instant::now();
        let part = part_at(v[0] as isize, (v[1] as i32, v[2] as i32));
        println!("PART {part:?} in {:?}", t.elapsed());
    }
}
