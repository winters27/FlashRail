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

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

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
    static REPLY: RefCell<Option<Page>> = const { RefCell::new(None) };
    /// The `dwData` the query in progress asked Everything to answer with: a reply carrying
    /// another (a query given up before this one, answering late) is not taken for this one's.
    static WAITING_FOR: Cell<usize> = const { Cell::new(0) };
    /// The last `dwData` a query on this thread asked for.
    static LAST_ASKED: Cell<usize> = const { Cell::new(0) };
}

/// The first `dwData` a query asks to be answered with, clear of Everything's own message
/// numbers.
const FIRST_REPLY_ID: usize = 0x1_0000;

/// One page of Everything's answer: the hits from an offset, and how many there are in all.
#[derive(Debug, Clone, Default)]
pub struct Page {
    pub hits: Vec<FileHit>,
    pub total: usize,
}

/// One query waiting for the single worker thread.
struct Job {
    query: String,
    offset: usize,
    limit: usize,
    flags: u32,
    /// For a keystroke, its search's token (`commands::search::Searching`, taken when the
    /// keystroke's search began, so a higher one is a later keystroke whatever order the
    /// questions reach the worker in): it may be thrown away, or given up while it is
    /// answered, once the worker has received a later keystroke's ([`next_job`]). `None` for
    /// anybody else (the AI's `find_files`, a test), who is always answered.
    keystroke: Option<u64>,
    reply: Sender<Page>,
}

/// Everything's own window class.
const EVERYTHING_CLASS: &str = "EVERYTHING_TASKBAR_NOTIFICATION";

/// The channel into the thread that owns the reply window, held by the core.
///
/// Made by the first search that finds Everything running, which starts the thread in the
/// core's register. A search that finds it not running starts nothing and answers that it
/// could not be asked; the next search looks again (L1FIX7 M5: Flashrail and Everything both
/// start at sign-in, and a session whose first keystroke came before Everything's window stayed
/// on the command-line client for good).
#[derive(Default)]
pub struct Everything {
    queries: Mutex<Option<Sender<Job>>>,
    /// The window class asked: Everything's, or a stand-in's a case names.
    class: OnceLock<String>,
}

impl Everything {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the window of class `class` instead of Everything's, for a case that stands in
    /// for Everything; only before the first search.
    pub fn answering_as(&self, class: &str) {
        let _ = self.class.set(class.to_string());
    }

    fn class(&self) -> &str {
        self.class.get().map_or(EVERYTHING_CLASS, String::as_str)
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
    keystroke: u64,
) -> Vec<FileHit> {
    ask(core, query, limit, flags, Some(keystroke))
}

/// A search with Everything's own match flags applied.
pub fn search_with(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
) -> Vec<FileHit> {
    ask(core, query, limit, flags, None)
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
    keystroke: u64,
) -> Option<Vec<FileHit>> {
    search_newest_answered_while(core, query, limit, flags, keystroke, &|| true)
}

/// [`search_newest_answered`], whose wait for the answer ends, with nothing, as soon as
/// `still_wanted` says the keystroke was overtaken: a newer keystroke never waits behind a
/// stale one's answer, and the worker has already dropped the stale question.
pub fn search_newest_answered_while(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
    keystroke: u64,
    still_wanted: &dyn Fn() -> bool,
) -> Option<Vec<FileHit>> {
    page_newest_answered_while(core, query, 0, limit, flags, keystroke, still_wanted)
        .map(|page| page.hits)
}

/// [`search_newest_answered_while`] of the page of `limit` hits that starts at `offset`, with
/// how many hits there are in all, for the keystroke whose search's token is `keystroke`.
pub fn page_newest_answered_while(
    core: &'static crate::core::Core,
    query: &str,
    offset: usize,
    limit: usize,
    flags: u32,
    keystroke: u64,
    still_wanted: &dyn Fn() -> bool,
) -> Option<Page> {
    ask_answered(
        core,
        query,
        offset,
        limit,
        flags,
        Some(keystroke),
        still_wanted,
    )
}

/// [`search_with`] of the page of `limit` hits that starts at `offset`, with how many hits
/// there are in all; `None` when Everything could not be asked.
pub fn page_with(
    core: &'static crate::core::Core,
    query: &str,
    offset: usize,
    limit: usize,
    flags: u32,
) -> Option<Page> {
    ask_answered(core, query, offset, limit, flags, None, &|| true)
}

fn ask(
    core: &'static crate::core::Core,
    query: &str,
    limit: usize,
    flags: u32,
    keystroke: Option<u64>,
) -> Vec<FileHit> {
    ask_answered(core, query, 0, limit, flags, keystroke, &|| true)
        .unwrap_or_default()
        .hits
}

/// How long a caller waits for Everything's answer.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(2000);

/// The answer on `reply`, waited for [`PATIENCE`] at most and in short slices, ending with
/// nothing as soon as `still_wanted` says no.
fn answer_while(reply: &mpsc::Receiver<Page>, still_wanted: &dyn Fn() -> bool) -> Page {
    let slice = std::time::Duration::from_millis(25);
    let until = std::time::Instant::now() + PATIENCE;
    loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || !still_wanted() {
            return Page::default();
        }
        match reply.recv_timeout(left.min(slice)) {
            Ok(found) => return found,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Page::default(),
        }
    }
}

fn ask_answered(
    core: &'static crate::core::Core,
    query: &str,
    offset: usize,
    limit: usize,
    flags: u32,
    keystroke: Option<u64>,
    still_wanted: &dyn Fn() -> bool,
) -> Option<Page> {
    let query = query.trim();
    if query.is_empty() {
        return Some(Page::default());
    }

    // Not running: the one case a caller with a fallback should use it. Looked for again at
    // every search until it is found; the sender is kept only once a worker exists.
    let sender = {
        let mut queries = core
            .everything
            .queries
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if queries.is_none() {
            *queries = start_worker(core);
        }
        queries.clone()?
    };

    let (reply_tx, reply_rx) = mpsc::channel();
    let sent = sender.send(Job {
        query: query.to_string(),
        offset,
        limit,
        flags,
        keystroke,
        reply: reply_tx,
    });
    if sent.is_err() {
        // The worker is gone (it could not make its window): the next search starts another.
        *core
            .everything
            .queries
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        return None;
    }

    // Bounded so a wedged Everything cannot hang a keystroke. A timeout is an
    // answer of nothing rather than an absence: Everything is there, and the
    // client would wait on the same wedged window.
    Some(answer_while(&reply_rx, still_wanted))
}

/// Whether Everything is running and answering.
pub fn available() -> bool {
    everything_window(EVERYTHING_CLASS).is_some()
}

fn everything_window(class: &str) -> Option<HWND> {
    let class: Vec<u16> = class.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the class name is a live wide string for the call.
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) };
    hwnd.ok().filter(|h| !h.is_invalid())
}

/// Starts the thread that owns the reply window, if Everything is present.
///
/// In the core's register. A quit wakes its wait with a query nobody is owed
/// an answer to, and the window goes with the thread.
fn start_worker(core: &'static crate::core::Core) -> Option<Sender<Job>> {
    let class = core.everything.class().to_string();
    everything_window(&class)?;

    let (tx, rx) = mpsc::channel::<Job>();
    let wake = tx.clone();

    let started = core.threads.spawn(
        "flashrail-everything",
        crate::threads::Writes::No,
        move |stop| {
            stop.on_raise(move || {
                let (nobody, _) = mpsc::channel();
                let _ = wake.send(Job {
                    query: String::new(),
                    offset: 0,
                    limit: 0,
                    flags: 0,
                    keystroke: None,
                    reply: nobody,
                });
            });

            let Some(window) = create_reply_window() else {
                trace!("could not create the reply window");
                return;
            };
            trace!("reply window {:?}", window.0);

            // What has been received and not yet run, in the order it came.
            let waiting = RefCell::new(VecDeque::new());
            loop {
                // Its own statement, so the borrow ends before `overtaken` takes it.
                let next = next_job(&mut waiting.borrow_mut(), &rx);
                let Some(job) = next else { break };
                if stop.requested() {
                    let _ = job.reply.send(Page::default());
                    for left in waiting.borrow_mut().drain(..) {
                        let _ = left.reply.send(Page::default());
                    }
                    return;
                }
                // A keystroke's question is given up once a later keystroke's has been
                // received: only the newest is shown, and it would otherwise wait behind this
                // one's answer. Decided here, from what came, never from a count taken before
                // a send.
                let overtaken = || {
                    let mut waiting = waiting.borrow_mut();
                    waiting.extend(rx.try_iter());
                    stop.requested() || overtaken_by(&job, &waiting)
                };
                let page = run_query(
                    window,
                    &class,
                    &job.query,
                    job.offset,
                    job.limit,
                    job.flags,
                    &overtaken,
                );
                let _ = job.reply.send(page);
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
The next query worth answering, from what has been received (`waiting`, in the
order it came, with everything `rx` holds now added): the first, unless it is a
keystroke a later keystroke has overtaken; `None` once the channel has closed and
nothing is left.

One thread serves every search and each query pumps messages for up to a second
and a half, so typing eight characters queued eight of them and the eighth
waited behind seven answers nobody would ever look at. The window discards a
stale result already, which hides the cost without removing it: a wedged
Everything turned one slow keystroke into ten slow ones.

**Only a newer keystroke overtakes a keystroke** (L1FIX7 M4). A caller that is
not typing (the AI's `find_files`) asked a question of its own and is owed an
answer whatever anybody types, and is never itself overtaken; a keystroke is
newer by its search's token, so two keystrokes reaching the worker in the other
order still leave the newer one answered.

**A skipped job is answered, not dropped.** Its caller is sitting on a
two-second timeout, and an empty answer now is the same result it would have
got then, a great deal sooner. Dropping the sender would work too, and would
make every superseded keystroke look like a failure in the log.

Its own function so it can be tested: the loop it came out of needs a real
Everything window and a message pump, and this needs neither.
*/
fn next_job(waiting: &mut VecDeque<Job>, rx: &Receiver<Job>) -> Option<Job> {
    loop {
        if waiting.is_empty() {
            waiting.push_back(rx.recv().ok()?);
        }
        waiting.extend(rx.try_iter());
        let job = waiting.pop_front()?;
        if overtaken_by(&job, waiting) {
            let _ = job.reply.send(Page::default());
            continue;
        }
        return Some(job);
    }
}

/// Whether a keystroke's `job` is overtaken by one of `waiting`: a later keystroke's.
fn overtaken_by(job: &Job, waiting: &VecDeque<Job>) -> bool {
    job.keystroke.is_some_and(|mine| {
        waiting
            .iter()
            .any(|other| other.keystroke.is_some_and(|theirs| theirs > mine))
    })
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

/// Sends one query and pumps messages until the reply lands, or `overtaken` says it is no
/// longer wanted.
///
/// Each query asks to be answered with a `dwData` of its own, so a reply to one given up
/// earlier, arriving during this one's wait, is not taken for this one's.
fn run_query(
    reply_window: HWND,
    class: &str,
    query: &str,
    offset: usize,
    limit: usize,
    flags: u32,
    overtaken: &dyn Fn() -> bool,
) -> Page {
    let Some(everything) = everything_window(class) else {
        return Page::default();
    };

    let search: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
    let id = LAST_ASKED.with(|last| {
        let next = match last.get() {
            before if (FIRST_REPLY_ID..u32::MAX as usize).contains(&before) => before + 1,
            _ => FIRST_REPLY_ID,
        };
        last.set(next);
        next
    });

    let header = Query2 {
        reply_hwnd: reply_window.0 as u32,
        reply_copydata_message: id as u32,
        search_flags: flags,
        offset: offset as u32,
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
    WAITING_FOR.with(|waiting| waiting.set(id));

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
        WAITING_FOR.with(|waiting| waiting.set(0));
        return Page::default();
    }

    let page = pump_until_reply(overtaken);
    WAITING_FOR.with(|waiting| waiting.set(0));
    page
}

/// Runs the message loop until the window procedure has stored a reply, or `overtaken` says
/// the question is no longer wanted.
///
/// Everything answers with its own `WM_COPYDATA`, which only arrives once this
/// thread dispatches messages.
fn pump_until_reply(overtaken: &dyn Fn() -> bool) -> Page {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);

    loop {
        if let Some(page) = REPLY.with(|r| r.borrow_mut().take()) {
            return page;
        }

        if std::time::Instant::now() >= deadline {
            trace!("timed out waiting for a reply");
            return Page::default();
        }

        if overtaken() {
            trace!("given up for a newer keystroke");
            return Page::default();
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
        let waiting = WAITING_FOR.with(Cell::get);
        if !cds.is_null() && waiting != 0 && (*cds).dw_data == waiting {
            let bytes =
                std::slice::from_raw_parts((*cds).lp_data as *const u8, (*cds).cb_data as usize);
            let page = parse_list(bytes);
            REPLY.with(|r| *r.borrow_mut() = Some(page));
            return LRESULT(1);
        }
        // A reply to a question given up earlier: taken, and dropped.
        if !cds.is_null() && (*cds).dw_data >= FIRST_REPLY_ID {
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
fn parse_list(bytes: &[u8]) -> Page {
    let dword = |at: usize| -> Option<u32> {
        let slice = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    };

    // totitems, numitems, offset, request_flags, sort_type
    const HEADER: usize = 5 * 4;
    let (Some(total), Some(count)) = (dword(0), dword(4)) else {
        return Page::default();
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

    Page {
        hits: out,
        total: total as usize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wait for Everything's answer ends as soon as its keystroke is overtaken, and an
    /// answer that comes is taken whole.
    #[test]
    fn a_wait_for_an_answer_ends_when_its_keystroke_is_overtaken() {
        let (_keep, reply) = mpsc::channel::<Page>();
        let overtaken = std::time::Instant::now() + std::time::Duration::from_millis(100);
        let asked = std::time::Instant::now();
        let found = answer_while(&reply, &|| std::time::Instant::now() < overtaken);
        assert!(found.hits.is_empty());
        // A wait that did not look at its keystroke would run out its whole PATIENCE (nothing
        // answers, and the sender is kept), and never before it.
        assert!(
            asked.elapsed() < PATIENCE,
            "an overtaken keystroke waited {:?}",
            asked.elapsed()
        );
        let (send, reply) = mpsc::channel::<Page>();
        send.send(Page {
            hits: vec![FileHit {
                name: "a".into(),
                path: "C:\\a".into(),
                is_dir: false,
                snippet: None,
            }],
            total: 1,
        })
        .expect("the answer");
        assert_eq!(answer_while(&reply, &|| true).hits.len(), 1);
    }

    fn a_job(query: &str, keystroke: Option<u64>) -> (Job, mpsc::Receiver<Page>) {
        let (reply, rx) = mpsc::channel();
        (
            Job {
                query: query.to_string(),
                offset: 0,
                limit: 10,
                flags: 0,
                keystroke,
                reply,
            },
            rx,
        )
    }

    /// The keystroke whose search's token is `token`, which may be superseded.
    fn job(query: &str, token: u64) -> (Job, mpsc::Receiver<Page>) {
        a_job(query, Some(token))
    }

    /// Somebody who is not typing, and is owed an answer.
    fn asked(query: &str) -> (Job, mpsc::Receiver<Page>) {
        a_job(query, None)
    }

    /// [`next_job`] over a fresh list of what was received.
    fn newest(rx: &mpsc::Receiver<Job>) -> Job {
        next_job(&mut VecDeque::new(), rx).expect("a job")
    }

    /// Eight keystrokes queued, one search run.
    ///
    /// Every query pumps messages for up to a second and a half, so answering
    /// all of them in turn is how one slow keystroke becomes ten.
    #[test]
    fn only_the_newest_query_is_kept() {
        let (tx, rx) = mpsc::channel::<Job>();

        let mut waiting = Vec::new();
        for (token, query) in ["c", "cl", "cli", "clip", "clipb"].into_iter().enumerate() {
            let (one, reply) = job(query, token as u64 + 1);
            tx.send(one).expect("queued");
            waiting.push(reply);
        }

        let query = newest(&rx).query;

        assert_eq!(query, "clipb", "the newest query is the one that runs");

        // And every skipped caller was answered rather than left waiting out
        // its two-second timeout.
        for (n, reply) in waiting.iter().take(4).enumerate() {
            assert_eq!(
                reply.try_recv().map(|page| page.hits.len()),
                Ok(0),
                "the caller of keystroke {n} was left waiting"
            );
        }
    }

    /// One query on its own is still the newest, and is not answered early.
    #[test]
    fn a_lone_query_is_left_to_run() {
        let (tx, rx) = mpsc::channel::<Job>();

        let (one, reply) = job("clipboard", 1);
        tx.send(one).expect("queued");

        let kept = newest(&rx);

        assert_eq!(kept.query, "clipboard");
        assert!(
            reply.try_recv().is_err(),
            "it was answered before it ran, so the search never happened"
        );

        // The sender that came back is the live one, and answering it reaches
        // the caller.
        kept.reply
            .send(Page::default())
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

        let query = newest(&rx).query;

        assert_eq!(
            query, "*.md",
            "the first question is still the one that runs"
        );
        assert!(
            reply.try_recv().is_err(),
            "it was answered early, so its search never happened"
        );
    }

    /// **Only a newer keystroke overtakes a keystroke** (L1FIX7 M4): a question that is not a
    /// keystroke (the AI's) is never overtaken by keystrokes behind it, and does not overtake
    /// the keystroke before it; a keystroke received after a newer one (its search began
    /// earlier, its question came later) overtakes nothing, and is itself overtaken.
    #[test]
    fn only_a_newer_keystroke_overtakes_a_keystroke() {
        let (tx, rx) = mpsc::channel::<Job>();
        let (ai, _ai_reply) = asked("report");
        let (newer, _newer_reply) = job("rep", 6);
        let (older, older_reply) = job("re", 5);
        let queued = |jobs: Vec<Job>| -> VecDeque<Job> { jobs.into_iter().collect() };

        let ai_first = queued(vec![job("re", 7).0, newer]);
        assert!(
            !overtaken_by(&ai, &ai_first),
            "the AI's question was overtaken by typing"
        );
        let (keystroke, _) = job("r", 4);
        assert!(
            !overtaken_by(&keystroke, &queued(vec![asked("report").0])),
            "a question that is not a keystroke overtook one"
        );

        // The newer keystroke's question came first, the older one's after it.
        let (newer, newer_reply) = job("rep", 6);
        tx.send(newer).expect("queued");
        tx.send(older).expect("queued");
        let mut waiting = VecDeque::new();
        let running = next_job(&mut waiting, &rx).expect("a job");
        assert_eq!(
            running.query, "rep",
            "the newer keystroke was dropped for the older"
        );
        assert!(
            !overtaken_by(&running, &waiting),
            "an older keystroke overtook the newer one"
        );
        assert!(
            newer_reply.try_recv().is_err(),
            "the newer keystroke was answered empty"
        );
        drop(running);
        assert!(
            older_reply.try_recv().is_err(),
            "the older keystroke was answered before its turn"
        );
    }
}
