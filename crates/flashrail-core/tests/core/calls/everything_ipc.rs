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

    let answered = flashrail_core::everything_ipc::search_newest_answered(built.core, "*.rs", 5, 0);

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
    let stub = stub::start(&class, "keystroke7", seen_by);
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

/// A window standing in for Everything: it holds every question until `newest` is asked, then
/// answers all it holds in the order they came, each with one hit named after the question.
/// Each question is told to `seen` with the time it arrived.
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

    /// A question waiting for its answer: whether it is due, where it goes, the reply's `dwData`
    /// and the question.
    struct Asked {
        due: bool,
        reply_to: isize,
        id: usize,
        query: String,
    }

    thread_local! {
        static WAITING: RefCell<Vec<Asked>> = const { RefCell::new(Vec::new()) };
        /// The question whose arrival releases every answer.
        static NEWEST: RefCell<&'static str> = const { RefCell::new("") };
        /// Where each question is told, with when it arrived.
        static SEEN: RefCell<Option<std::sync::mpsc::Sender<(String, Instant)>>> =
            const { RefCell::new(None) };
    }

    /// The stand-in's thread; dropping it ends the thread and its window.
    pub struct Stub {
        thread: u32,
        joined: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Stub {
        fn drop(&mut self) {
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
        newest: &'static str,
        seen: std::sync::mpsc::Sender<(String, Instant)>,
    ) -> Stub {
        let class: Vec<u16> = class.encode_utf16().chain(std::iter::once(0)).collect();
        let (ready, up) = std::sync::mpsc::channel();
        let joined = std::thread::spawn(move || {
            NEWEST.with(|it| *it.borrow_mut() = newest);
            SEEN.with(|it| *it.borrow_mut() = Some(seen));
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
            let releasing = query == NEWEST.with(|it| *it.borrow());
            WAITING.with(|waiting| {
                let mut waiting = waiting.borrow_mut();
                if releasing {
                    for held in waiting.iter_mut() {
                        held.due = true;
                    }
                }
                waiting.push(Asked {
                    due: releasing,
                    reply_to: dword(0) as isize,
                    id: dword(4) as usize,
                    query,
                })
            });
            return LRESULT(1);
        }
        if message == WM_TIMER {
            let due: Vec<Asked> = WAITING.with(|waiting| {
                let mut waiting = waiting.borrow_mut();
                let (due, later) = waiting.drain(..).partition(|one| one.due);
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
