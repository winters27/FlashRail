//! The app's end of the link to the supervisor: two one-way pipes.
//!
//! The supervisor starts the app with `--app <forward> <ack> <job>`: the read
//! end of the forward pipe, the write end of the acknowledgement pipe, and the
//! session job, each a handle value the app inherited. Two threads own the
//! pipes and the main thread never touches one:
//!
//! - **`flashrail-link-in`** reads frames from the forward pipe: the first, `Hello`,
//!   on a channel of its own that the start waits on; every later frame on the
//!   channel the UI thread reads, which wakes it. A pipe that ends, or breaks
//!   its framing, says so on the same channel, and the app quits.
//! - **`flashrail-link-out`** writes the frames the app sends, each whole, in one
//!   write: an `Ack` after each forward is handled, and one `Quitting`.
//!
//! A panic in either is caught in its body and said on the UI thread's
//! channel, which takes the caught-panic path.

use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::os::windows::io::FromRawHandle;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use flashrail_supervisor::frames::{read_frame, Frame, Origin, ReadError};
use flashrail_supervisor::{Identity, BUILD, HELLO_BOUND};
use windows::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT};
use windows::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
use windows::Win32::System::JobObjects::{
    JobObjectBasicAccountingInformation, QueryInformationJobObject,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
};

/// The three handles `--app` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handles {
    pub forward: isize,
    pub ack: isize,
    pub job: isize,
}

/// The handle values after `--app`, read and nothing more: three numbers.
pub fn read_handles(args: &[OsString]) -> Result<Handles, String> {
    let at = args
        .iter()
        .position(|a| a == flashrail_supervisor::flags::APP)
        .ok_or("the app was not started with --app")?;
    let number = |offset: usize, what: &str| -> Result<isize, String> {
        let text = args
            .get(at + offset)
            .and_then(|a| a.to_str())
            .ok_or_else(|| format!("--app has no {what} handle"))?;
        let value = text
            .parse::<usize>()
            .map_err(|_| format!("--app's {what} handle is not a number: {text}"))?;
        if value == 0 {
            return Err(format!("--app's {what} handle is 0"));
        }
        Ok(value as isize)
    };
    Ok(Handles {
        forward: number(1, "forward")?,
        ack: number(2, "acknowledgement")?,
        job: number(3, "job")?,
    })
}

/// Whether each handle is what it is named: two pipes and a job.
pub fn check_handles(handles: Handles) -> Result<(), String> {
    for (raw, what) in [
        (handles.forward, "forward"),
        (handles.ack, "acknowledgement"),
    ] {
        // SAFETY: asks the type of a handle value; one that is not open answers unknown.
        if unsafe { GetFileType(handle(raw)) } != FILE_TYPE_PIPE {
            return Err(format!("--app's {what} handle is not a pipe"));
        }
    }
    let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: a read into a local sized as the call requires.
    unsafe {
        QueryInformationJobObject(
            Some(handle(handles.job)),
            JobObjectBasicAccountingInformation,
            (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            None,
        )
    }
    .map_err(|_| "--app's job handle is not a job".to_string())
}

/// Makes the three handles this process's alone, so nothing it starts inherits them.
pub fn disinherit(handles: Handles) {
    for raw in [handles.forward, handles.ack, handles.job] {
        // SAFETY: changes a flag on a handle this process holds.
        let _ =
            unsafe { SetHandleInformation(handle(raw), HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) };
    }
}

fn handle(raw: isize) -> HANDLE {
    HANDLE(raw as *mut core::ffi::c_void)
}

/// What reaches the UI thread from the link.
#[derive(Debug)]
pub enum In {
    /// A launch to hand on: `argv` from the payload, and where it came from.
    Forward {
        id: u64,
        origin: Origin,
        argv: Vec<String>,
    },
    /// The forward pipe ended or broke: the supervisor is gone, so Flashrail quits.
    Ended,
    /// A link thread panicked; its name.
    Panicked(&'static str),
}

/// The arguments a forward's payload carries: `"{cwd}|{argv0}|{args...}"`.
pub fn argv_of(payload: &str) -> Vec<String> {
    payload.split('|').skip(1).map(str::to_string).collect()
}

/// Whether a forwarded launch asks the running Flashrail to quit.
pub fn asks_to_quit(argv: &[String]) -> bool {
    argv.iter()
        .skip(1)
        .any(|a| a == flashrail_supervisor::flags::QUIT)
}

enum Out {
    Frame(Frame),
    Flush(mpsc::Sender<()>),
}

/// The running link: what `Hello` said, and the writer.
pub struct Link {
    pub session_job: String,
    pub previous_exit: Option<String>,
    pub forwards_enabled: bool,
    out: Mutex<Option<mpsc::Sender<Out>>>,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    quitting: AtomicBool,
}

/// Starts `flashrail-link-in` over the forward pipe, waits for `Hello` (at most
/// [`HELLO_BOUND`]) and checks it is this build's and this identity's, then
/// starts `flashrail-link-out` over the acknowledgement pipe. The receiver is the
/// UI thread's.
pub fn open(
    handles: Handles,
    identity: &Identity,
) -> Result<(Link, async_channel::Receiver<In>), String> {
    // SAFETY: the handles are this process's from here on, each owned by one File.
    let (forward, ack) = unsafe {
        (
            File::from_raw_handle(handles.forward as *mut core::ffi::c_void),
            File::from_raw_handle(handles.ack as *mut core::ffi::c_void),
        )
    };
    let (hello_send, hello) = mpsc::channel::<Frame>();
    let (to_ui, from_link) = async_channel::unbounded::<In>();
    let panicked = to_ui.clone();
    std::thread::Builder::new()
        .name("flashrail-link-in".into())
        .spawn(move || read(forward, hello_send, to_ui))
        .map_err(|e| format!("flashrail-link-in did not start: {e}"))?;
    let hello = hello
        .recv_timeout(HELLO_BOUND)
        .map_err(|_| format!("no Hello within {} s", HELLO_BOUND.as_secs()))?;
    let Frame::Hello {
        build,
        identity: id,
        forwards_enabled,
        previous_exit,
        session_job,
    } = hello
    else {
        return Err("the first frame was not Hello".to_string());
    };
    if build != BUILD || id != identity.id {
        return Err(format!(
            "Hello came from another build or identity ({build}, {id})"
        ));
    }
    let (out, outgoing) = mpsc::channel::<Out>();
    let writer = std::thread::Builder::new()
        .name("flashrail-link-out".into())
        .spawn(move || write(ack, outgoing, panicked))
        .map_err(|e| format!("flashrail-link-out did not start: {e}"))?;
    Ok((
        Link {
            session_job,
            previous_exit,
            forwards_enabled,
            out: Mutex::new(Some(out)),
            writer: Mutex::new(Some(writer)),
            quitting: AtomicBool::new(false),
        },
        from_link,
    ))
}

/// `flashrail-link-in`'s body.
fn read(mut forward: File, hello: mpsc::Sender<Frame>, to_ui: async_channel::Sender<In>) {
    match read_frame(&mut forward) {
        Ok(first) => {
            let _ = hello.send(first);
        }
        Err(why) => {
            flashrail_core::say!("the supervisor's Hello could not be read: {why:?}");
            let _ = to_ui.try_send(In::Ended);
            return;
        }
    }
    let ran = catch_unwind(AssertUnwindSafe(|| loop {
        match read_frame(&mut forward) {
            Ok(Frame::Forward {
                id,
                origin,
                payload,
            }) => {
                let _ = to_ui.try_send(In::Forward {
                    id,
                    origin,
                    argv: argv_of(&payload),
                });
            }
            Ok(other) => flashrail_core::say!("an unexpected frame from the supervisor: {other:?}"),
            Err(ReadError::End) => return,
            Err(why) => {
                flashrail_core::say!("the forward pipe broke its framing: {why:?}");
                return;
            }
        }
    }));
    let _ = to_ui.try_send(if ran.is_ok() {
        In::Ended
    } else {
        In::Panicked("flashrail-link-in")
    });
}

/// `flashrail-link-out`'s body: each frame whole, in one write, until the channel ends.
fn write(mut ack: File, outgoing: mpsc::Receiver<Out>, to_ui: async_channel::Sender<In>) {
    let ran = catch_unwind(AssertUnwindSafe(|| {
        for out in outgoing.iter() {
            match out {
                Out::Frame(frame) => {
                    if let Err(why) = ack.write_all(&frame.encode()) {
                        flashrail_core::say!("a write to the supervisor failed: {why}");
                    }
                }
                Out::Flush(done) => {
                    let _ = done.send(());
                }
            }
        }
    }));
    if ran.is_err() {
        let _ = to_ui.try_send(In::Panicked("flashrail-link-out"));
    }
}

impl Link {
    fn send(&self, out: Out) {
        if let Some(sender) = self.out.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            let _ = sender.send(out);
        }
    }

    /// Says forward `id` was handled.
    pub fn ack(&self, id: u64) {
        self.send(Out::Frame(Frame::Ack { id }));
    }

    /// Says Flashrail began quitting, once; later calls say nothing.
    pub fn quitting(&self, restart: bool, session_ending: bool) {
        if !self.quitting.swap(true, Ordering::SeqCst) {
            self.send(Out::Frame(Frame::Quitting {
                restart,
                session_ending,
            }));
        }
    }

    /// Whether `Quitting` was said.
    pub fn has_quit(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    /// Waits, at most `bound`, until everything sent so far is written.
    pub fn flush(&self, bound: Duration) -> bool {
        let (done, written) = mpsc::channel();
        self.send(Out::Flush(done));
        written.recv_timeout(bound).is_ok()
    }

    /// Ends the writer once it has written everything sent, waiting at most
    /// `bound` for it. Nothing is sent after.
    pub fn close(&self, bound: Duration) -> bool {
        let flushed = self.flush(bound);
        drop(self.out.lock().unwrap_or_else(|p| p.into_inner()).take());
        if flushed {
            if let Some(writer) = self.writer.lock().unwrap_or_else(|p| p.into_inner()).take() {
                let _ = writer.join();
            }
        }
        flushed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &[&str]) -> Vec<OsString> {
        text.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_three_handles_follow_app() {
        assert_eq!(
            read_handles(&args(&[
                "the-app.exe",
                "--app",
                "12",
                "16",
                "20",
                "--restarted"
            ])),
            Ok(Handles {
                forward: 12,
                ack: 16,
                job: 20
            })
        );
    }

    #[test]
    fn a_missing_or_unreadable_handle_refuses_the_start() {
        assert!(read_handles(&args(&["the-app.exe", "--app", "12", "16"])).is_err());
        assert!(read_handles(&args(&["the-app.exe", "--app", "12", "x", "20"])).is_err());
        assert!(read_handles(&args(&["the-app.exe", "--app", "0", "16", "20"])).is_err());
        assert!(read_handles(&args(&["the-app.exe"])).is_err());
    }

    /// Two real pipes and a real job pass; a file where a pipe belongs is refused by the pipe
    /// check, and a file where the job belongs by the job check, each with its own words.
    #[test]
    fn a_handle_that_is_not_a_pipe_or_not_a_job_is_refused() {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::System::JobObjects::CreateJobObjectW;
        let (read, write) = std::io::pipe().expect("a pipe");
        let path = std::env::temp_dir().join(format!("flashrail-link-test-{}", std::process::id()));
        let file = File::create(&path).expect("a file");
        // SAFETY: an unnamed job with default security; closed when the test process ends.
        let job = unsafe { CreateJobObjectW(None, None) }.expect("a job");
        let raw = |h: *mut core::ffi::c_void| h as isize;
        let (read, write, file) = (
            raw(read.as_raw_handle()),
            raw(write.as_raw_handle()),
            raw(file.as_raw_handle()),
        );
        let job = job.0 as isize;
        assert_eq!(
            check_handles(Handles {
                forward: read,
                ack: write,
                job
            }),
            Ok(())
        );
        assert_eq!(
            check_handles(Handles {
                forward: file,
                ack: write,
                job
            }),
            Err("--app's forward handle is not a pipe".to_string())
        );
        assert_eq!(
            check_handles(Handles {
                forward: read,
                ack: file,
                job
            }),
            Err("--app's acknowledgement handle is not a pipe".to_string())
        );
        assert_eq!(
            check_handles(Handles {
                forward: read,
                ack: write,
                job: file
            }),
            Err("--app's job handle is not a job".to_string())
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_payload_carries_the_launch_after_its_working_folder() {
        assert_eq!(
            argv_of("C:\\Users\\me|C:\\Sill\\flashrail.exe|flashrail://open|--quit"),
            ["C:\\Sill\\flashrail.exe", "flashrail://open", "--quit"]
        );
        assert!(argv_of("").is_empty());
        assert!(asks_to_quit(&argv_of("C:\\|flashrail.exe|--quit")));
        assert!(!asks_to_quit(&argv_of("C:\\|flashrail.exe|flashrail://open")));
    }
}
