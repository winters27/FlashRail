//! `everything_ipc`: asking Everything for files over its window.

use crate::support::core_in;

/// A keystroke's search is answered through the thread the first search
/// starts in the core's register, and a quit ends that thread within the
/// bound. With no Everything running, nothing is started and the answer is
/// that it could not be asked.
#[test]
fn search_newest_answered() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let asking = |expected: bool| {
        built
            .core
            .threads
            .live()
            .iter()
            .any(|(name, _)| name == "flashrail-everything")
            == expected
    };

    let token = built.core.searching.begin();
    let answered =
        flashrail_core::everything_ipc::search_newest_answered(built.core, "*.rs", 5, 0, token);

    if !flashrail_core::everything_ipc::available() {
        assert!(answered.is_none(), "an Everything that is not running was not asked");
        assert!(asking(false), "nothing was started for it");
        return;
    }

    assert!(answered.is_some(), "a running Everything answers");
    assert!(asking(true), "the asking thread is in the core's register");

    let report = built.core.shutdown();
    assert!(
        !report.not_stopped.iter().any(|name| name == "flashrail-everything"),
        "a quit ends the asking thread: {report:?}"
    );
    assert!(asking(false));
}

/// Eight keystrokes against an Everything that answers none of its questions until the newest
/// is asked, and then every one, the stale ones first: the newest keystroke's question reaches
/// Everything while the first is still unanswered, not after the wait on the first runs out,
/// and the answer it takes is its own, not a stale question's answering late.
///
/// The first question is sent and held at Everything before the others are typed, so it is in
/// flight whatever the machine does. A search that waited behind it is held until the worker's
/// wait for an answer gives up, at 1.5 s and never before, which is the bound on how long the
/// newest question takes to arrive. Every time here is read by the stand-in's own thread.
#[test]
#[cfg(windows)]
fn the_newest_keystroke_never_waits_behind_a_stale_question() {
    // The worker's wait for one answer, `pump_until_reply`: what a newest question stuck
    // behind a held one waits at least.
    const STALE_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);
    // Only turns a hang into a failure.
    const HANG: std::time::Duration = std::time::Duration::from_secs(30);

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStub{}", std::process::id());
    let (seen_by, seen) = std::sync::mpsc::channel();
    let stub = stub::start(&class, stub::Release::Newest("keystroke7"), seen_by);
    built.core.everything.answering_as(&class);
    let core = built.core;
    let handle = core.threads.handle();

    let ask = |n: usize| {
        let token = core.searching.begin();
        handle.spawn(flashrail_core::commands::search::files_from_everything(
            core,
            token,
            format!("keystroke{n}"),
            10,
            (false, false, false),
        ))
    };

    let _first = ask(0);
    let (question, first_asked) = seen.recv_timeout(HANG).expect("the first question was asked");
    assert_eq!(question, "keystroke0");
    let mut last = None;
    for n in 1..8 {
        last = Some(ask(n));
    }
    let answer = last.expect("seven more keystrokes");
    let hits = handle.block_on(async { tokio::time::timeout(HANG, answer).await })
        .expect("the newest keystroke was answered")
        .expect("the search ran");
    let paths: Vec<String> = hits.into_iter().map(|hit| hit.path).collect();
    assert_eq!(paths, [r"C:\stub\keystroke7.txt"], "another question's answer was taken");

    let newest_asked = std::iter::from_fn(|| seen.try_recv().ok())
        .find(|(question, _)| question == "keystroke7")
        .map(|(_, at)| at)
        .expect("the newest question was asked");
    let waited = newest_asked.duration_since(first_asked);
    assert!(
        waited < STALE_WAIT,
        "the newest question was asked {waited:?} after the first, which is the wait on the first running out"
    );
    drop(stub);
    let _ = core.shutdown();
}

/// The paths of the hits a search found.
fn paths(hits: Vec<flashrail_core::files::FileHit>) -> Vec<String> {
    hits.into_iter().map(|hit| hit.path).collect()
}

/// How long an Everything with a large index or network drives (CB1 M6) takes over the first of
/// two questions at once, in the stand-in: under the worker's 1.5 s wait for one answer.
#[cfg(windows)]
const FIRST_HELD: std::time::Duration = std::time::Duration::from_millis(1050);

/// The second of two questions at once is let go once it has come and this long has passed since
/// its send (CB1B m3): past a 2 s wait counted from the send, inside one counted from its start.
#[cfg(windows)]
const SECOND_PAST_ITS_SEND: std::time::Duration = std::time::Duration::from_millis(2100);

/// Lets the stand-in answer two questions in turn, from the case's own events: the first
/// ([`FIRST_HELD`] after it came, `first_came`), then the second once it has come and more than
/// [`SECOND_PAST_ITS_SEND`] has passed since `second_sent`. Answers the second's question.
#[cfg(windows)]
fn let_two_go(
    stub: &stub::Stub,
    seen: &std::sync::mpsc::Receiver<(String, std::time::Instant)>,
    first_came: std::time::Instant,
    second_sent: std::time::Instant,
) -> String {
    const HANG: std::time::Duration = std::time::Duration::from_secs(30);
    std::thread::sleep(FIRST_HELD.saturating_sub(first_came.elapsed()));
    stub.let_go();
    let (second, _) = seen.recv_timeout(HANG).expect("the second question was asked");
    std::thread::sleep(SECOND_PAST_ITS_SEND.saturating_sub(second_sent.elapsed()));
    stub.let_go();
    second
}

/// **The AI's file search is never given up for typing** (L1FIX7 M4, CB1 M6): the AI's
/// `find_files` is asked, and a keystroke 100 ms later; the stand-in answers the AI's first and
/// the keystroke's past 2 s from its send; both get their own hits.
#[test]
#[cfg(windows)]
fn the_ais_file_search_is_answered_while_somebody_types() {
    const HANG: std::time::Duration = std::time::Duration::from_secs(30);
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStubAi{}", std::process::id());
    let (seen_by, seen) = std::sync::mpsc::channel();
    let stub = stub::start(&class, stub::Release::WhenLetGo, seen_by);
    built.core.everything.answering_as(&class);
    let core = built.core;
    let ai = std::thread::spawn(move || flashrail_core::files::search(core, "report", 5));
    let (question, came) = seen
        .recv_timeout(HANG)
        .expect("the AI's question was asked");
    assert_eq!(question, "report");
    std::thread::sleep(std::time::Duration::from_millis(100));
    let handle = core.threads.handle();
    let token = core.searching.begin();
    let sent = std::time::Instant::now();
    let typed = handle.spawn(flashrail_core::commands::search::files_from_everything(
        core,
        token,
        "rep".to_string(),
        10,
        (false, false, false),
    ));
    assert_eq!(let_two_go(&stub, &seen, came, sent), "rep");
    let typed = handle
        .block_on(async { tokio::time::timeout(HANG, typed).await })
        .expect("the keystroke was answered")
        .expect("the search ran");
    assert_eq!(
        paths(ai.join().expect("the AI's search")),
        [r"C:\stub\report.txt"],
        "the AI's search was given up for a keystroke"
    );
    assert_eq!(
        paths(typed),
        [r"C:\stub\rep.txt"],
        "the keystroke lost its hits"
    );
    drop(stub);
    let _ = core.shutdown();
}

/// **The AI's file search waits its turn behind a keystroke's** (CB1 M6): a keystroke is asked,
/// and the AI's `find_files` 100 ms later while nobody types on; the stand-in answers the
/// keystroke's first and the AI's past 2 s from its send; both get their own hits.
#[test]
#[cfg(windows)]
fn the_ais_file_search_asked_during_a_keystrokes_is_answered() {
    const HANG: std::time::Duration = std::time::Duration::from_secs(30);
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStubAfter{}", std::process::id());
    let (seen_by, seen) = std::sync::mpsc::channel();
    let stub = stub::start(&class, stub::Release::WhenLetGo, seen_by);
    built.core.everything.answering_as(&class);
    let core = built.core;
    let handle = core.threads.handle();
    let token = core.searching.begin();
    let typed = handle.spawn(flashrail_core::commands::search::files_from_everything(
        core,
        token,
        "rep".to_string(),
        10,
        (false, false, false),
    ));
    let (question, came) = seen
        .recv_timeout(HANG)
        .expect("the keystroke's question was asked");
    assert_eq!(question, "rep");
    std::thread::sleep(std::time::Duration::from_millis(100));
    let sent = std::time::Instant::now();
    let ai = std::thread::spawn(move || flashrail_core::files::search(core, "report", 5));
    assert_eq!(let_two_go(&stub, &seen, came, sent), "report");
    let typed = handle
        .block_on(async { tokio::time::timeout(HANG, typed).await })
        .expect("the keystroke was answered")
        .expect("the search ran");
    assert_eq!(
        paths(typed),
        [r"C:\stub\rep.txt"],
        "the keystroke lost its hits"
    );
    assert_eq!(
        paths(ai.join().expect("the AI's search")),
        [r"C:\stub\report.txt"],
        "the AI's search behind a keystroke's was answered empty"
    );
    drop(stub);
    let _ = core.shutdown();
}

/// **Several askers at once are each answered** (CB1B M4): four askers that are not typing (two
/// MCP clients, the chat AI and one more, each on its own thread) and a keystroke ask together;
/// the stand-in answers each question a second after it comes, one after another, so the last
/// is started past 3.5 s from its send; every one gets its own hit.
#[test]
#[cfg(windows)]
fn several_askers_at_once_are_each_answered() {
    const HANG: std::time::Duration = std::time::Duration::from_secs(30);
    const HELD: std::time::Duration = std::time::Duration::from_millis(1000);
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStubMany{}", std::process::id());
    let (seen_by, seen) = std::sync::mpsc::channel();
    let stub = stub::start(&class, stub::Release::WhenLetGo, seen_by);
    built.core.everything.answering_as(&class);
    let core = built.core;
    let handle = core.threads.handle();
    let sent = std::time::Instant::now();
    let askers: Vec<_> = (0..4)
        .map(|n| std::thread::spawn(move || flashrail_core::files::search(core, &format!("asker{n}"), 5)))
        .collect();
    let token = core.searching.begin();
    let typed = handle.spawn(flashrail_core::commands::search::files_from_everything(
        core,
        token,
        "typed".to_string(),
        10,
        (false, false, false),
    ));
    let mut last_came = sent;
    for _ in 0..5 {
        let (_, came) = seen.recv_timeout(HANG).expect("a question was asked");
        last_came = came;
        std::thread::sleep(HELD.saturating_sub(came.elapsed()));
        stub.let_go();
    }
    assert!(
        last_came.duration_since(sent) > std::time::Duration::from_millis(3_500),
        "the last question was started {:?} after the first was sent",
        last_came.duration_since(sent)
    );
    for (n, asker) in askers.into_iter().enumerate() {
        assert_eq!(
            paths(asker.join().expect("an asker")),
            [format!(r"C:\stub\asker{n}.txt")],
            "asker {n} was answered empty while Everything answered"
        );
    }
    let typed = handle
        .block_on(async { tokio::time::timeout(HANG, typed).await })
        .expect("the keystroke was answered")
        .expect("the search ran");
    assert_eq!(paths(typed), [r"C:\stub\typed.txt"]);
    drop(stub);
    let _ = core.shutdown();
}

/// **A question queued behind a hung Everything is given up** (CB1B M4): Everything holds the
/// first question inside its message and never answers; a question queued behind it is answered
/// empty within 2.25 s of when the hung one was started, and not before about 2 s.
#[test]
#[cfg(windows)]
fn a_question_queued_behind_a_hung_everything_is_given_up() {
    const HANG: std::time::Duration = std::time::Duration::from_secs(30);
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStubHung{}", std::process::id());
    let (seen_by, seen) = std::sync::mpsc::channel();
    let stub = stub::start(&class, stub::Release::Hang, seen_by);
    built.core.everything.answering_as(&class);
    let core = built.core;
    let first = std::thread::spawn(move || flashrail_core::files::search(core, "hung", 5));
    let (_, hung_at) = seen.recv_timeout(HANG).expect("the first question was asked");
    let queued = std::thread::spawn(move || {
        let found = flashrail_core::everything_ipc::page_with(core, "queued", 0, 5, 0);
        (found, std::time::Instant::now())
    });
    let (found, answered_at) = queued.join().expect("the queued question");
    let waited = answered_at.duration_since(hung_at);
    assert!(
        found.is_some_and(|page| page.hits.is_empty()),
        "the queued question was not answered empty"
    );
    // The worker marks the start just before the stand-in sees the question.
    assert!(
        waited >= std::time::Duration::from_millis(1_900)
            && waited < std::time::Duration::from_millis(2_250),
        "the queued question was given up {waited:?} after the hung one started"
    );
    drop(stub);
    let _ = first.join();
    let _ = core.shutdown();
}

/// **A keystroke is overtaken only by a newer keystroke, newer by when its search began**
/// (L1FIX7 M4): two searches take their tokens, then (past a barrier) the newer one's question
/// reaches Everything first and the older one's after it. The newer keystroke still gets its
/// hit.
#[test]
#[cfg(windows)]
fn the_newest_keystroke_is_answered_whichever_question_comes_first() {
    const HANG: std::time::Duration = std::time::Duration::from_secs(30);
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStubOrder{}", std::process::id());
    let (seen_by, seen) = std::sync::mpsc::channel();
    let stub = stub::start(
        &class,
        stub::Release::After(std::time::Duration::from_millis(300)),
        seen_by,
    );
    built.core.everything.answering_as(&class);
    let core = built.core;
    let older = core.searching.begin();
    let newer = core.searching.begin();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let newest = {
        let barrier = std::sync::Arc::clone(&barrier);
        std::thread::spawn(move || {
            barrier.wait();
            flashrail_core::everything_ipc::search_newest_answered(core, "newer", 10, 0, newer)
        })
    };
    barrier.wait();
    let (first, _) = seen
        .recv_timeout(HANG)
        .expect("the newer question was asked");
    assert_eq!(first, "newer");
    let _stale =
        flashrail_core::everything_ipc::search_newest_answered(core, "older", 10, 0, older);
    let newest = newest
        .join()
        .expect("the newer search")
        .expect("Everything was asked");
    assert_eq!(
        paths(newest),
        [r"C:\stub\newer.txt"],
        "the newest keystroke lost its hit"
    );
    drop(stub);
    let _ = core.shutdown();
}

/// **Everything is looked for again until it is found** (L1FIX7 M5): a search made before
/// Everything's window exists could not ask it; once the window is there, the next search
/// does.
#[test]
#[cfg(windows)]
fn everything_started_after_the_first_search_is_asked_by_the_next() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStubLate{}", std::process::id());
    built.core.everything.answering_as(&class);
    let core = built.core;
    assert!(
        flashrail_core::everything_ipc::page_with(core, "early", 0, 5, 0).is_none(),
        "an Everything not running was asked"
    );
    let (seen_by, _seen) = std::sync::mpsc::channel();
    let stub = stub::start(
        &class,
        stub::Release::After(std::time::Duration::ZERO),
        seen_by,
    );
    let found = flashrail_core::everything_ipc::page_with(core, "later", 0, 5, 0)
        .expect("Everything, running now, was not asked");
    assert_eq!(paths(found.hits), [r"C:\stub\later.txt"]);
    drop(stub);
    let _ = core.shutdown();
}

/// A window standing in for Everything: it holds every question until it is released (the
/// question `Newest` names is asked, which releases all it holds, or `After` a time from when
/// each came), then answers in the order they came, each with one hit named after the
/// question. Each question is told to `seen` with the time it arrived.
#[cfg(windows)]
mod stub {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        PostThreadMessageW, RegisterClassExW, SendMessageTimeoutW, SetTimer, MSG,
        SMTO_ABORTIFHUNG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA, WM_QUIT, WM_TIMER,
        WNDCLASSEXW,
    };

    #[repr(C)]
    struct CopyData {
        dw_data: usize,
        cb_data: u32,
        lp_data: *const core::ffi::c_void,
    }

    /// When the stand-in answers what it holds.
    #[derive(Clone, Copy)]
    pub enum Release {
        /// Everything held, once this question is asked.
        Newest(&'static str),
        /// Each question, this long after it came.
        After(Duration),
        /// The oldest question held, each time the case lets one go ([`Stub::let_go`]).
        WhenLetGo,
        /// Never: the first question is held inside its `WM_COPYDATA`, so the worker's
        /// `SendMessageW` does not return (a hung Everything), until the stand-in is dropped.
        Hang,
    }

    /// Posted to the stand-in's thread: let the oldest question held go.
    const LET_GO: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

    /// A question waiting for its answer: when it came, whether it is due, where it goes, the
    /// reply's `dwData` and the question.
    struct Asked {
        came: Instant,
        due: bool,
        reply_to: isize,
        id: usize,
        query: String,
    }

    thread_local! {
        static WAITING: RefCell<Vec<Asked>> = const { RefCell::new(Vec::new()) };
        /// When the answers are given.
        static RELEASE: RefCell<Release> = const { RefCell::new(Release::Newest("")) };
        /// Where each question is told, with when it arrived.
        static SEEN: RefCell<Option<std::sync::mpsc::Sender<(String, Instant)>>> =
            const { RefCell::new(None) };
        /// How many questions the case has let go and none was answered for yet.
        static LET_GO_LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// Raised when the stand-in is dropped, which ends a hang.
        static HANG_ENDS: RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
            const { RefCell::new(None) };
    }

    /// The stand-in's thread; dropping it ends the thread and its window.
    pub struct Stub {
        thread: u32,
        joined: Option<std::thread::JoinHandle<()>>,
        hang_ends: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl Stub {
        /// Lets the oldest question held go ([`Release::WhenLetGo`]).
        pub fn let_go(&self) {
            // SAFETY: posts to a thread id this value started.
            unsafe {
                let _ = PostThreadMessageW(self.thread, LET_GO, WPARAM(0), LPARAM(0));
            }
        }
    }

    impl Drop for Stub {
        fn drop(&mut self) {
            self.hang_ends
                .store(true, std::sync::atomic::Ordering::Release);
            // SAFETY: posts to a thread id this value started.
            unsafe {
                let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(joined) = self.joined.take() {
                let _ = joined.join();
            }
        }
    }

    pub fn start(
        class: &str,
        release: Release,
        seen: std::sync::mpsc::Sender<(String, Instant)>,
    ) -> Stub {
        let class: Vec<u16> = class.encode_utf16().chain(std::iter::once(0)).collect();
        let (ready, up) = std::sync::mpsc::channel();
        let hang_ends = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ends = std::sync::Arc::clone(&hang_ends);
        let joined = std::thread::spawn(move || {
            RELEASE.with(|it| *it.borrow_mut() = release);
            SEEN.with(|it| *it.borrow_mut() = Some(seen));
            HANG_ENDS.with(|it| *it.borrow_mut() = Some(ends));
            // SAFETY: the class name outlives the window; the procedure has the signature;
            // the window is destroyed on this thread before it ends.
            unsafe {
                let register = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(procedure),
                    lpszClassName: PCWSTR(class.as_ptr()),
                    ..Default::default()
                };
                RegisterClassExW(&register);
                let window = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(class.as_ptr()),
                    PCWSTR::null(),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
                .expect("the stand-in's window");
                SetTimer(Some(window), 1, 10, None);
                let _ = ready.send(windows::Win32::System::Threading::GetCurrentThreadId());
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    if message.hwnd.is_invalid() && message.message == LET_GO {
                        LET_GO_LEFT.with(|left| left.set(left.get() + 1));
                        continue;
                    }
                    DispatchMessageW(&message);
                }
                let _ = DestroyWindow(window);
            }
        });
        let thread = up
            .recv_timeout(Duration::from_secs(5))
            .expect("the stand-in started");
        Stub {
            thread,
            joined: Some(joined),
            hang_ends,
        }
    }

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_COPYDATA {
            let data = &*(lparam.0 as *const CopyData);
            let bytes = std::slice::from_raw_parts(data.lp_data as *const u8, data.cb_data as usize);
            let dword = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
            let units: Vec<u16> = bytes[28..]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();
            let query = String::from_utf16_lossy(&units);
            let arrived = Instant::now();
            SEEN.with(|seen| {
                if let Some(seen) = &*seen.borrow() {
                    let _ = seen.send((query.clone(), arrived));
                }
            });
            if matches!(RELEASE.with(|it| *it.borrow()), Release::Hang) {
                let ends = HANG_ENDS.with(|it| it.borrow().clone());
                while ends
                    .as_ref()
                    .is_some_and(|ends| !ends.load(std::sync::atomic::Ordering::Acquire))
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                return LRESULT(1);
            }
            let releasing = matches!(
                RELEASE.with(|it| *it.borrow()),
                Release::Newest(newest) if query == newest
            );
            WAITING.with(|waiting| {
                let mut waiting = waiting.borrow_mut();
                if releasing {
                    for held in waiting.iter_mut() {
                        held.due = true;
                    }
                }
                waiting.push(Asked {
                    came: arrived,
                    due: releasing,
                    reply_to: dword(0) as isize,
                    id: dword(4) as usize,
                    query,
                })
            });
            return LRESULT(1);
        }
        if message == WM_TIMER {
            let release = RELEASE.with(|it| *it.borrow());
            let due: Vec<Asked> = WAITING.with(|waiting| {
                let mut waiting = waiting.borrow_mut();
                if matches!(release, Release::WhenLetGo) {
                    let count = LET_GO_LEFT.with(|left| left.get()).min(waiting.len());
                    LET_GO_LEFT.with(|left| left.set(left.get() - count));
                    return waiting.drain(..count).collect();
                }
                let (due, later) = waiting.drain(..).partition(|one| match release {
                    Release::Newest(_) => one.due,
                    Release::After(wait) => one.came.elapsed() >= wait,
                    Release::WhenLetGo | Release::Hang => false,
                });
                *waiting = later;
                due
            });
            for one in due {
                answer(window, &one);
            }
            return LRESULT(0);
        }
        DefWindowProcW(window, message, wparam, lparam)
    }

    /// One hit, `C:\stub\<question>.txt`, in `EVERYTHING_IPC_LIST2`'s layout.
    unsafe fn answer(window: HWND, one: &Asked) {
        let path: Vec<u16> = format!(r"C:\stub\{}.txt", one.query).encode_utf16().collect();
        let mut list = Vec::new();
        for field in [1u32, 1, 0, 4, 1, 0, 28] {
            list.extend_from_slice(&field.to_le_bytes());
        }
        list.extend_from_slice(&(path.len() as u32).to_le_bytes());
        for unit in path.iter().chain(std::iter::once(&0)) {
            list.extend_from_slice(&unit.to_le_bytes());
        }
        let data = CopyData {
            dw_data: one.id,
            cb_data: list.len() as u32,
            lp_data: list.as_ptr().cast(),
        };
        let _ = SendMessageTimeoutW(
            HWND(one.reply_to as *mut _),
            WM_COPYDATA,
            WPARAM(window.0 as usize),
            LPARAM(&data as *const CopyData as isize),
            SMTO_ABORTIFHUNG,
            200,
            None,
        );
    }
}
