//! Talking to Everything directly, over its IPC protocol.
//!
//! Everything exposes a window, `EVERYTHING_TASKBAR_NOTIFICATION`, that
//! accepts a query as a `WM_COPYDATA` message and replies the same way. That
//! is exactly what `Everything64.dll` does internally, so going straight to
//! the protocol costs one dependency less and one process spawn less than
//! either alternative:
//!
//! - **`es.exe`** spawns a process per query. Correct, but `CreateProcess` is
//!   tens of milliseconds, paid on every keystroke of a search-as-you-type
//!   box.
//! - **The SDK DLL** is a normal function call, but `Everything64.dll` does
//!   not ship with Everything. Using it means vendoring a third-party binary
//!   into Flashrail.
//!
//! This needs a window to receive the reply on, and a window needs a thread
//! pumping messages, so one dedicated thread owns both and queries reach it
//! over a channel.

#![cfg(windows)]

use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, PeekMessageW, RegisterClassExW,
    SendMessageW, TranslateMessage, HWND_MESSAGE, MSG, PM_REMOVE, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_COPYDATA, WNDCLASSEXW,
};

/// Prints protocol diagnostics when `FLASHRAIL_EVERYTHING_DEBUG` is set.
macro_rules! trace {
    ($($arg:tt)*) => {
        if std::env::var_os("FLASHRAIL_EVERYTHING_DEBUG").is_some() {
            eprintln!("[everything] {}", format!($($arg)*));
        }
    };
}

use crate::files::FileHit;

/// Everything's IPC message for a version 2 query, from its SDK headers.
const EVERYTHING_IPC_COPYDATA_QUERY2W: usize = 18;

/// Ask for the full path and file name in one field, which keeps the reply
/// parsing to a single variable-length record per item.
const REQUEST_FULL_PATH_AND_FILE_NAME: u32 = 0x0000_0004;

/// Sort by name ascending. Everything's IPC offers no relevance ordering, so
/// the ranking that matters is applied by the caller.
const SORT_NAME_ASCENDING: u32 = 1;

/// Item flag marking a folder rather than a file.
const ITEM_FOLDER: u32 = 1;

/// Search flags, from the same SDK headers.
pub const MATCH_CASE: u32 = 0x0000_0001;
pub const MATCH_PATH: u32 = 0x0000_0004;
pub const REGEX: u32 = 0x0000_0008;

/// Mirrors the Win32 struct.
///
/// Declared here rather than enabling `Win32_System_DataExchange`: it is three
/// fields, and this crate's features have already aborted a build once by
/// accumulating.
#[repr(C)]
struct CopyDataStruct {
    dw_data: usize,
    cb_data: u32,
    lp_data: *const core::ffi::c_void,
}

/// The query header, followed by the search string as UTF-16.
#[repr(C)]
struct Query2 {
    reply_hwnd: u32,
    reply_copydata_message: u32,
    search_flags: u32,
    offset: u32,
    max_results: u32,
    request_flags: u32,
    sort_type: u32,
}

thread_local! {
    /// Filled by the window procedure, drained by the query that is waiting.
    static REPLY: RefCell<Option<Vec<FileHit>>> = const { RefCell::new(None) };
}

/// One query waiting for the single worker thread.
///
/// The `bool` is whether this query may be thrown away when a newer one
/// arrives. See [`newest`].
type Job = (String, usize, u32, bool, Sender<Vec<FileHit>>);

/// The channel into the thread that owns the reply window, held by the core.
///
/// Made by the first search: with Everything running, that search starts the
/// thread in the core's register; without it, nothing is started and every
/// later search answers nothing the same way.
#[derive(Default)]
pub struct Everything {
    queries: OnceLock<Option<Sender<Job>>>,
}

impl Everything {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Runs a search, or returns nothing if Everything is not available.
///
/// File search is an enhancement: a launcher that refused to work because a
/// third-party indexer is missing would be worse than one that quietly offers
/// less.
pub fn search(core: &'static crate::core::Core, query: &str, limit: usize) -> Vec<FileHit> {
    search_with(core, query, limit, 0)
}

/**
A search that may be abandoned if another starts before it runs.

For the keystroke path, and **only** for it. Typing eight characters queues
eight of these and each pumps messages for up to a second and a half, so
answering all of them in turn is how one slow keystroke becomes ten; the window
throws away every answer but the last regardless.

Anything that is not a keystroke uses [`search_with`] and is answered. The
distinction is the whole point: "only the newest matters" is true of somebody
typing and false of two unrelated callers, and the worker is shared. Two tests
running in parallel found that immediately.
*/
pub fn search_newest(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
) -> Vec<FileHit> {
    ask(core, query, limit, flags, true)
}

/// A search with Everything's own match flags applied.
pub fn search_with(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
) -> Vec<FileHit> {
    ask(core, query, limit, flags, false)
}

/**
The keystroke search, or `None` when Everything could not be asked at all.

Separate from [`search_newest`] because "nothing" means two different things
to the caller that has a fallback. An answer with no files in it, a keystroke
thrown away because a newer one arrived, and a reply that took too long are all
Everything having been asked, and asking again some other way would only repeat
the question: the fallback spawned Everything's command-line client once for
every superseded keystroke and every query that matched nothing. Only an
Everything that is not there at all is a reason to try something else.
*/
pub fn search_newest_answered(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
) -> Option<Vec<FileHit>> {
    search_newest_answered_while(core, query, limit, flags, &|| true)
}

/// [`search_newest_answered`], whose wait for the answer ends, with nothing, as soon as
/// `still_wanted` says the keystroke was overtaken: a newer keystroke never waits behind a
/// stale one's answer, and the worker has already dropped the stale question.
pub fn search_newest_answered_while(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
    still_wanted: &dyn Fn() -> bool,
) -> Option<Vec<FileHit>> {
    ask_answered(core, query, limit, flags, true, still_wanted)
}

fn ask(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
    supersedable: bool,
) -> Vec<FileHit> {
    ask_answered(core, query, limit, flags, supersedable, &|| true).unwrap_or_default()
}

/// How long a caller waits for Everything's answer.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(2000);

/// The answer on `reply`, waited for [`PATIENCE`] at most and in short slices, ending with
/// nothing as soon as `still_wanted` says no.
fn answer_while(
    reply: &mpsc::Receiver<Vec<FileHit>>,
    still_wanted: &dyn Fn() -> bool,
) -> Vec<FileHit> {
    let slice = std::time::Duration::from_millis(25);
    let until = std::time::Instant::now() + PATIENCE;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || !still_wanted() {
            return Vec::new();
        }
        match reply.recv_timeout(left.min(slice)) {
            Ok(found) => return found,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Vec::new(),
        }
    }
}

fn ask_answered(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
    supersedable: bool,
    still_wanted: &dyn Fn() -> bool,
) -> Option<Vec<FileHit>> {
    let query = query.trim();
    if query.is_empty() {
        return Some(Vec::new());
    }

    // Not running: the one case a caller with a fallback should use it.
    let sender = core
        .everything
        .queries
        .get_or_init(|| start_worker(core))
        .as_ref()?;

    let (reply_tx, reply_rx) = mpsc::channel();
    sender
        .send((query.to_string(), limit, flags, supersedable, reply_tx))
        .ok()?;

    // Bounded so a wedged Everything cannot hang a keystroke. A timeout is an
    // answer of nothing rather than an absence: Everything is there, and the
    // client would wait on the same wedged window.
    Some(answer_while(&reply_rx, still_wanted))
}

/// Whether Everything is running and answering.
pub fn available() -> bool {
    everything_window().is_some()
}

fn everything_window() -> Option<HWND> {
    // SAFETY: both arguments are static wide literals.
    let hwnd = unsafe { FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), PCWSTR::null()) };
    hwnd.ok().filter(|h| !h.is_invalid())
}

/// Starts the thread that owns the reply window, if Everything is present.
///
/// In the core's register. A quit wakes its wait with a query nobody is owed
/// an answer to, and the window goes with the thread.
fn start_worker(core: &'static crate::core::Core) -> Option<Sender<Job>> {
    everything_window()?;

    let (tx, rx) = mpsc::channel::<Job>();
    let wake = tx.clone();

    let started = core.threads.spawn(
        "flashrail-everything",
        crate::threads::Writes::No,
        move |stop| {
            stop.on_raise(move || {
                let (nobody, _) = mpsc::channel();
                let _ = wake.send((String::new(), 0, 0, true, nobody));
            });

            let Some(window) = create_reply_window() else {
                trace!("could not create the reply window");
                return;
            };
            trace!("reply window {:?}", window.0);

            while let Ok(job) = rx.recv() {
                let (query, limit, flags, _, reply) = newest(job, &rx);
                if stop.requested() {
                    let _ = reply.send(Vec::new());
                    return;
                }
                let hits = run_query(window, &query, limit, flags);
                let _ = reply.send(hits);
            }
        },
    );
    if let Err(err) = started {
        crate::say!("file search through Everything did not start: {err}");
        return None;
    }

    Some(tx)
}

/**
The only query worth answering: the newest one waiting.

One thread serves every search and each query pumps messages for up to a second
and a half, so typing eight characters queued eight of them and the eighth
waited behind seven answers nobody would ever look at. The window discards a
stale result already, which hides the cost without removing it: a wedged
Everything turned one slow keystroke into ten slow ones.

**A skipped job is answered, not dropped.** Its caller is sitting on a
two-second timeout, and an empty answer now is the same result it would have
got then, a great deal sooner. Dropping the sender would work too, and would
make every superseded keystroke look like a failure in the log.

Its own function so it can be tested: the loop it came out of needs a real
Everything window and a message pump, and this needs neither.
*/
fn newest(mut job: Job, rx: &Receiver<Job>) -> Job {
    // Only a keystroke may be thrown away. A caller that is not typing asked a
    // question of its own and is owed an answer, and this worker is shared by
    // everything, so it runs and whatever is queued behind it waits its turn.
    while job.3 {
        let Ok(newer) = rx.try_recv() else { break };

        let _ = job.4.send(Vec::new());
        job = newer;
    }

    job
}

/// A message-only window, which exists purely to receive the reply.
fn create_reply_window() -> Option<HWND> {
    // SAFETY: the class name is a static literal, the procedure has the
    // required signature, and a null instance registers against this module.
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            lpszClassName: w!("FlashrailEverythingReply"),
            ..Default::default()
        };

        // A second registration of the same class fails harmlessly; the window
        // creation below is what actually matters.
        RegisterClassExW(&class);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("FlashrailEverythingReply"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .ok()?;

        (!hwnd.is_invalid()).then_some(hwnd)
    }
}

/// Sends one query and pumps messages until the reply lands.
fn run_query(reply_window: HWND, query: &str, limit: usize, flags: u32) -> Vec<FileHit> {
    let Some(everything) = everything_window() else {
        return Vec::new();
    };

    let search: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();

    let header = Query2 {
        reply_hwnd: reply_window.0 as u32,
        reply_copydata_message: EVERYTHING_IPC_COPYDATA_QUERY2W as u32,
        search_flags: flags,
        offset: 0,
        max_results: limit as u32,
        request_flags: REQUEST_FULL_PATH_AND_FILE_NAME,
        sort_type: SORT_NAME_ASCENDING,
    };

    // The header and the search string travel as one contiguous block.
    let mut payload = Vec::with_capacity(std::mem::size_of::<Query2>() + search.len() * 2);
    // SAFETY: reading a #[repr(C)] struct as its own bytes.
    payload.extend_from_slice(unsafe {
        std::slice::from_raw_parts(
            &header as *const Query2 as *const u8,
            std::mem::size_of::<Query2>(),
        )
    });
    for unit in &search {
        payload.extend_from_slice(&unit.to_le_bytes());
    }

    let cds = CopyDataStruct {
        dw_data: EVERYTHING_IPC_COPYDATA_QUERY2W,
        cb_data: payload.len() as u32,
        lp_data: payload.as_ptr() as *const core::ffi::c_void,
    };

    REPLY.with(|r| *r.borrow_mut() = None);

    // SAFETY: the payload outlives the call, which is synchronous.
    let accepted = unsafe {
        SendMessageW(
            everything,
            WM_COPYDATA,
            Some(WPARAM(reply_window.0 as usize)),
            Some(LPARAM(&cds as *const CopyDataStruct as isize)),
        )
    };

    trace!(
        "query {:?} sent to {:?}, accepted={}",
        query,
        everything.0,
        accepted.0
    );

    if accepted.0 == 0 {
        return Vec::new();
    }

    pump_until_reply()
}

/// Runs the message loop until the window procedure has stored a reply.
///
/// Everything answers with its own `WM_COPYDATA`, which only arrives once this
/// thread dispatches messages.
fn pump_until_reply() -> Vec<FileHit> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);

    loop {
        if let Some(hits) = REPLY.with(|r| r.borrow_mut().take()) {
            return hits;
        }

        if std::time::Instant::now() >= deadline {
            trace!("timed out waiting for a reply");
            return Vec::new();
        }

        /*
         * Peek rather than Get.
         *
         * `GetMessageW` blocks until a message arrives, so if Everything never
         * replies the deadline above is never reached and the thread waits
         * forever. Peeking keeps the loop alive so the timeout can fire.
         */
        let mut msg = MSG::default();
        // SAFETY: standard message pump over an owned MSG.
        let had_message = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() };

        if had_message {
            // SAFETY: msg was filled by PeekMessageW.
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        } else {
            // Nothing pending; yield rather than spin the core.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// Receives Everything's reply.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA {
        let cds = lparam.0 as *const CopyDataStruct;
        trace!(
            "WM_COPYDATA dwData={} cbData={}",
            if cds.is_null() { 0 } else { (*cds).dw_data },
            if cds.is_null() { 0 } else { (*cds).cb_data }
        );
        if !cds.is_null() && (*cds).dw_data == EVERYTHING_IPC_COPYDATA_QUERY2W {
            let bytes =
                std::slice::from_raw_parts((*cds).lp_data as *const u8, (*cds).cb_data as usize);
            let hits = parse_list(bytes);
            REPLY.with(|r| *r.borrow_mut() = Some(hits));
            return LRESULT(1);
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Parses `EVERYTHING_IPC_LIST2`.
///
/// Layout: a five-DWORD header, then one `{flags, data_offset}` pair per item,
/// then the item data. Each requested field is stored at `data_offset` as a
/// length in characters followed by that many UTF-16 units plus a terminator.
fn parse_list(bytes: &[u8]) -> Vec<FileHit> {
    let dword = |at: usize| -> Option<u32> {
        let slice = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    };

    // totitems, numitems, offset, request_flags, sort_type
    const HEADER: usize = 5 * 4;
    let Some(count) = dword(4) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(count as usize);

    for i in 0..count as usize {
        let entry = HEADER + i * 8;
        let (Some(flags), Some(offset)) = (dword(entry), dword(entry + 4)) else {
            break;
        };

        let at = offset as usize;
        let Some(len) = dword(at) else { break };

        let start = at + 4;
        let end = start + len as usize * 2;
        let Some(raw) = bytes.get(start..end) else {
            break;
        };

        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();

        let path = String::from_utf16_lossy(&units);
        if path.is_empty() {
            continue;
        }

        let name = std::path::Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());

        out.push(FileHit {
            name,
            path,
            is_dir: flags & ITEM_FOLDER != 0,
            snippet: None,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wait for Everything's answer ends as soon as its keystroke is overtaken, and an
    /// answer that comes is taken whole.
    #[test]
    fn a_wait_for_an_answer_ends_when_its_keystroke_is_overtaken() {
        let (_keep, reply) = mpsc::channel::<Vec<FileHit>>();
        let overtaken = std::time::Instant::now() + std::time::Duration::from_millis(100);
        let asked = std::time::Instant::now();
        let found = answer_while(&reply, &|| std::time::Instant::now() < overtaken);
        assert!(found.is_empty());
        assert!(
            asked.elapsed() < std::time::Duration::from_millis(400),
            "an overtaken keystroke waited {:?}",
            asked.elapsed()
        );
        let (send, reply) = mpsc::channel::<Vec<FileHit>>();
        send.send(vec![FileHit {
            name: "a".into(),
            path: "C:\\a".into(),
            is_dir: false,
            snippet: None,
        }])
        .expect("the answer");
        assert_eq!(answer_while(&reply, &|| true).len(), 1);
    }

    /// A keystroke, which may be superseded.
    fn job(query: &str) -> (Job, mpsc::Receiver<Vec<FileHit>>) {
        let (tx, rx) = mpsc::channel();
        ((query.to_string(), 10, 0, true, tx), rx)
    }

    /// Somebody who is not typing, and is owed an answer.
    fn asked(query: &str) -> (Job, mpsc::Receiver<Vec<FileHit>>) {
        let (tx, rx) = mpsc::channel();
        ((query.to_string(), 10, 0, false, tx), rx)
    }

    /// Eight keystrokes queued, one search run.
    ///
    /// Every query pumps messages for up to a second and a half, so answering
    /// all of them in turn is how one slow keystroke becomes ten.
    #[test]
    fn only_the_newest_query_is_kept() {
        let (tx, rx) = mpsc::channel::<Job>();

        let mut waiting = Vec::new();
        for query in ["c", "cl", "cli", "clip", "clipb"] {
            let (one, reply) = job(query);
            tx.send(one).expect("queued");
            waiting.push(reply);
        }

        let first = rx.recv().expect("something was queued");
        let (query, _, _, _, _) = newest(first, &rx);

        assert_eq!(query, "clipb", "the newest query is the one that runs");

        // And every skipped caller was answered rather than left waiting out
        // its two-second timeout.
        for (n, reply) in waiting.iter().take(4).enumerate() {
            assert_eq!(
                reply.try_recv().map(|hits| hits.len()),
                Ok(0),
                "the caller of keystroke {n} was left waiting"
            );
        }
    }

    /// One query on its own is still the newest, and is not answered early.
    #[test]
    fn a_lone_query_is_left_to_run() {
        let (tx, rx) = mpsc::channel::<Job>();

        let (one, reply) = job("clipboard");
        tx.send(one).expect("queued");

        let (query, _, _, _, keep) = newest(rx.recv().expect("queued"), &rx);

        assert_eq!(query, "clipboard");
        assert!(
            reply.try_recv().is_err(),
            "it was answered before it ran, so the search never happened"
        );

        // The sender that came back is the live one, and answering it reaches
        // the caller.
        keep.send(Vec::new())
            .expect("the reply channel is still open");
        assert!(reply.try_recv().is_ok());
    }

    /**
    A caller that is not typing is never thrown away.

    The worker is one thread shared by everything, and "only the newest
    matters" is true of somebody typing and false of two unrelated callers.
    Two tests running in parallel proved it the moment this was added: one
    asked for `*.md`, the other asked for something else at the same instant,
    and the first got an empty answer in two milliseconds.
    */
    #[test]
    fn a_query_that_is_not_a_keystroke_is_answered() {
        let (tx, rx) = mpsc::channel::<Job>();

        let (mine, reply) = asked("*.md");
        tx.send(mine).expect("queued");

        let (other, _theirs) = asked("*.rs");
        tx.send(other).expect("queued");

        let (query, _, _, _, _) = newest(rx.recv().expect("queued"), &rx);

        assert_eq!(
            query, "*.md",
            "the first question is still the one that runs"
        );
        assert!(
            reply.try_recv().is_err(),
            "it was answered early, so its search never happened"
        );
    }
}
