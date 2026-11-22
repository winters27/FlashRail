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

/// Eight keystrokes 50 ms apart against an Everything that answers each question a second
/// after it is asked: the newest keystroke's answer comes about a second after it was typed,
/// not after the stale questions' answers, and is its own answer, not a stale question's
/// answering late.
#[test]
#[cfg(windows)]
fn the_newest_keystroke_never_waits_behind_a_stale_question() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let class = format!("FlashrailEverythingStub{}", std::process::id());
    let stub = stub::start(&class, std::time::Duration::from_millis(1000));
    built.core.everything.answering_as(&class);
    let core = built.core;
    let handle = core.threads.handle();

    let mut last = None;
    for n in 0..8 {
        let token = core.searching.begin();
        let asked = std::time::Instant::now();
        let answer = handle.spawn(flashrail_core::commands::search::files_from_everything(
            core,
            token,
            format!("keystroke{n}"),
            10,
            (false, false, false),
        ));
        last = Some((asked, answer));
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let (asked, answer) = last.expect("eight keystrokes");
    let hits = handle.block_on(answer).expect("the search ran");
    let took = asked.elapsed();
    let paths: Vec<String> = hits.into_iter().map(|hit| hit.path).collect();
    assert_eq!(paths, [r"C:\stub\keystroke7.txt"], "another question's answer was taken");
    assert!(
        took < std::time::Duration::from_millis(1400),
        "the newest keystroke waited {took:?} for an answer given a second after it was asked"
    );
    drop(stub);
    let _ = core.shutdown();
}

/// A window answering Everything's IPC questions a fixed time after each is asked, with one
/// hit named after the question.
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

    /// A question waiting for its answer: when it is due, where it goes, the reply's `dwData`
    /// and the question.
    struct Asked {
        due: Instant,
        reply_to: isize,
        id: usize,
        query: String,
    }

    thread_local! {
        static WAITING: RefCell<Vec<Asked>> = const { RefCell::new(Vec::new()) };
        static DELAY: RefCell<Duration> = const { RefCell::new(Duration::ZERO) };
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

    pub fn start(class: &str, delay: Duration) -> Stub {
        let class: Vec<u16> = class.encode_utf16().chain(std::iter::once(0)).collect();
        let (ready, up) = std::sync::mpsc::channel();
        let joined = std::thread::spawn(move || {
            DELAY.with(|it| *it.borrow_mut() = delay);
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
            let due = Instant::now() + DELAY.with(|it| *it.borrow());
            WAITING.with(|waiting| {
                waiting.borrow_mut().push(Asked {
                    due,
                    reply_to: dword(0) as isize,
                    id: dword(4) as usize,
                    query: String::from_utf16_lossy(&units),
                })
            });
            return LRESULT(1);
        }
        if message == WM_TIMER {
            let due: Vec<Asked> = WAITING.with(|waiting| {
                let mut waiting = waiting.borrow_mut();
                let (due, later) = waiting.drain(..).partition(|one| one.due <= Instant::now());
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
