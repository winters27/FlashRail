//! Starting other programs, so nothing Flashrail starts inherits a handle it was not given.
//!
//! Two kinds of program are started, and they go through two functions:
//!
//! - **Helpers** are Flashrail's own workers: the extension host, the AI command
//!   lines, npm and esbuild, the speech engines, MCP servers, script commands
//!   and the small queries. [`spawn_helper`] creates each with `CreateProcessW`
//!   so it can start inside its jobs: the session job the supervisor made, and
//!   for most helpers a job of its own whose members die with it. A helper is
//!   never outside its jobs, not even for the instant between being created
//!   and being assigned, because the job list is part of the creation itself.
//! - **Launches for the person** are what somebody asked Flashrail to open.
//!   [`spawn_person`] is a thin wrapper over `std::process::Command`, so the
//!   standard library's program search and its escaping of batch-file
//!   arguments apply exactly as before. They go in no job, so they outlive Flashrail
//!   the way any program a person starts does.
//!
//! ## Why one lock
//!
//! A handle a child inherits stays open for as long as the child lives. A
//! helper's pipe ends have to be inheritable at the moment its process is
//! created, and if a second process were created at that same moment without
//! a handle list it would inherit them too, and a helper's output would never
//! reach its end while that other program ran. So helper pipe ends are created
//! non-inheritable, made inheritable only inside [`SPAWN_LOCK`], handed over by
//! an explicit handle list, and closed before the lock is released; and every
//! other start in this process takes the same lock. A source rule keeps
//! `Command::new` inside [`spawn_person`] and `CreateProcessW` inside this file.
//!
//! ## Batch programs
//!
//! `CreateProcessW` cannot run a `.cmd` or `.bat` file directly; it has to be
//! run through `cmd.exe` with its arguments escaped for `cmd.exe`'s own
//! parser, which is not the one every other program uses. An MCP server
//! configured as `npx` is `npx.cmd`. The escaping here is the standard
//! library's, carried over line for line with the cases it was written for,
//! so a batch helper is started the way `std::process::Command` would start it.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, SetHandleInformation, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, GENERIC_READ,
    GENERIC_WRITE, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileAttributesW, GetFullPathNameW, ReadFile, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::Pipes::{
    CreateNamedPipeW, CreatePipe, PeekNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, RegisterWaitForSingleObject, TerminateProcess,
    UnregisterWaitEx, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, WT_EXECUTEONLYONCE,
};

use crate::job::{Job, SessionJob};

/// Held while any process is being created, by either function in this file.
static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Taken through poisoning: the lock guards no data, only a moment.
fn spawn_lock() -> std::sync::MutexGuard<'static, ()> {
    SPAWN_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// No console window for a program whose streams are all redirected.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What one of a started program's standard streams is connected to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Io {
    /// The null device: reads end at once, writes vanish.
    Null,
    /// A pipe this process holds the other end of.
    Piped,
    /// This process's own stream. Only for a launch for the person.
    Inherit,
    /// The console the program is given: no stream is handed over at all, so the program's own
    /// are the console's, which `CREATE_NEW_CONSOLE` makes. All three streams or none, through
    /// [`spawn_helper`]; the start sets no `STARTF_USESTDHANDLES` and passes no handle, since a
    /// null device handed over in a console's place leaves a shell reading nothing.
    Console,
}

/// A console window of its own for the program, which stays while the program runs.
pub const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

/// Everything about a program to start, built the way `std::process::Command` is.
#[derive(Clone, Debug)]
pub struct Spec {
    program: OsString,
    args: Vec<OsString>,
    /// Appended to the command line as written, after every quoted argument.
    raw: Vec<OsString>,
    cwd: Option<PathBuf>,
    /// Changes to this process's environment: a value to set, or `None` to remove.
    env: Vec<(OsString, Option<OsString>)>,
    flags: u32,
    stdin: Io,
    stdout: Io,
    stderr: Io,
    kill_on_drop: bool,
}

impl Spec {
    /// A program with no arguments, every stream on the null device.
    pub fn new(program: impl AsRef<OsStr>) -> Spec {
        Spec {
            program: program.as_ref().to_os_string(),
            args: Vec::new(),
            raw: Vec::new(),
            cwd: None,
            env: Vec::new(),
            flags: 0,
            stdin: Io::Null,
            stdout: Io::Null,
            stderr: Io::Null,
            kill_on_drop: false,
        }
    }

    /// A launch for the person, for [`spawn_person`]: every stream this
    /// process's own, as `std::process::Command::spawn` leaves them.
    pub fn person(program: impl AsRef<OsStr>) -> Spec {
        let mut spec = Spec::new(program);
        spec.stdin(Io::Inherit)
            .stdout(Io::Inherit)
            .stderr(Io::Inherit);
        spec
    }

    /// One argument, quoted as the program's parser expects.
    ///
    /// Before any raw argument: the raw ones follow every quoted one.
    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Spec {
        debug_assert!(self.raw.is_empty(), "a quoted argument after a raw one");
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    /// Text appended to the command line as written, after a space, as
    /// `CommandExt::raw_arg` appends it.
    ///
    /// For a program that parses its own command line (`cmd /c`, an
    /// uninstall string as its vendor recorded it), where quoting would change
    /// what it reads. Refused for a batch file started as a helper, whose
    /// arguments are escaped one by one.
    pub fn raw_arg(&mut self, text: impl AsRef<OsStr>) -> &mut Spec {
        self.raw.push(text.as_ref().to_os_string());
        self
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Spec
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for arg in args {
            self.arg(arg);
        }
        self
    }

    pub fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Spec {
        self.cwd = Some(dir.as_ref().to_path_buf());
        self
    }

    pub fn env(&mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Spec {
        self.env
            .push((key.as_ref().to_os_string(), Some(value.as_ref().to_os_string())));
        self
    }

    pub fn env_remove(&mut self, key: impl AsRef<OsStr>) -> &mut Spec {
        self.env.push((key.as_ref().to_os_string(), None));
        self
    }

    /// `CreateProcessW`'s creation flags, such as [`CREATE_NO_WINDOW`].
    pub fn creation_flags(&mut self, flags: u32) -> &mut Spec {
        self.flags = flags;
        self
    }

    pub fn stdin(&mut self, io: Io) -> &mut Spec {
        self.stdin = io;
        self
    }

    pub fn stdout(&mut self, io: Io) -> &mut Spec {
        self.stdout = io;
        self
    }

    pub fn stderr(&mut self, io: Io) -> &mut Spec {
        self.stderr = io;
        self
    }

    /// An [`AsyncHelper`] dropped before its program ended ends the program.
    pub fn kill_on_drop(&mut self, yes: bool) -> &mut Spec {
        self.kill_on_drop = yes;
        self
    }

    /// The program as given, for messages.
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// The quoted arguments, in order.
    pub fn arguments(&self) -> &[OsString] {
        &self.args
    }

    /// The text appended after the quoted arguments, as written.
    pub fn raw_arguments(&self) -> &[OsString] {
        &self.raw
    }

    /// The folder it starts in, when one was given.
    pub fn dir(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// The changes to this process's environment, in order: a value to set,
    /// or `None` to remove.
    pub fn environment(&self) -> &[(OsString, Option<OsString>)] {
        &self.env
    }

    /// The creation flags.
    pub fn flags(&self) -> u32 {
        self.flags
    }

    /// The three streams, in order: stdin, stdout, stderr.
    pub fn streams(&self) -> [Io; 3] {
        [self.stdin, self.stdout, self.stderr]
    }

    /// Whether any stream is [`Io::Console`]. All three being so is what a start accepts.
    fn has_console(&self) -> bool {
        self.streams().contains(&Io::Console)
    }
}

/// Why a helper did not start.
#[derive(Debug)]
pub struct SpawnError {
    /// The jobs refused it: nothing ran, and the caller raises the `helper-job` trouble.
    pub jobs: bool,
    pub error: io::Error,
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.jobs {
            write!(f, "its jobs refused it: {}", self.error)
        } else {
            write!(f, "{}", self.error)
        }
    }
}

impl std::error::Error for SpawnError {}

impl From<SpawnError> for io::Error {
    fn from(err: SpawnError) -> io::Error {
        io::Error::new(err.error.kind(), err.to_string())
    }
}

fn start_error(error: io::Error) -> SpawnError {
    SpawnError { jobs: false, error }
}

/// How a program ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit(pub u32);

impl Exit {
    pub fn success(self) -> bool {
        self.0 == 0
    }

    pub fn code(self) -> u32 {
        self.0
    }
}

/// What a helper wrote, collected by [`Helper::wait_with_output`].
#[derive(Clone, Debug)]
pub struct Output {
    pub status: Exit,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Starts a launch for the person, through the standard library.
///
/// `std::process::Command` resolves the program and quotes batch arguments
/// the way Windows programs expect, and that is why this is not
/// `CreateProcessW`. It takes the spawn lock, so it never runs while a
/// helper's pipe ends are inheritable.
pub fn spawn_person(spec: &Spec) -> io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;

    if spec.has_console() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a console start is made by spawn_helper: the standard library hands streams over",
        ));
    }
    let mut command = std::process::Command::new(&spec.program);
    command.args(&spec.args);
    for raw in &spec.raw {
        command.raw_arg(raw);
    }
    if let Some(dir) = &spec.cwd {
        command.current_dir(dir);
    }
    for (key, value) in &spec.env {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    command.creation_flags(spec.flags);
    command.stdin(std_io(spec.stdin));
    command.stdout(std_io(spec.stdout));
    command.stderr(std_io(spec.stderr));

    let _held = spawn_lock();
    command.spawn()
}

fn std_io(io: Io) -> std::process::Stdio {
    match io {
        // Never reached with a console: `spawn_person` refuses one before it builds anything.
        Io::Null | Io::Console => std::process::Stdio::null(),
        Io::Piped => std::process::Stdio::piped(),
        Io::Inherit => std::process::Stdio::inherit(),
    }
}

/// A helper this process started, with the ends of its pipes.
pub struct Helper {
    process: OwnedHandle,
    pid: u32,
    pub stdin: Option<File>,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

/// Starts a helper inside `session` and then `tree`, in that order.
///
/// The order is the one Windows requires for nested jobs: the reverse is
/// refused with error 5 and creates nothing. `session` is the supervisor's
/// job, absent only where there is no supervisor (tests and the MCP bridge).
pub fn spawn_helper(
    session: Option<&SessionJob>,
    tree: Option<&Job>,
    spec: &Spec,
) -> Result<Helper, SpawnError> {
    let mut ends = Ends::default();
    let console = spec.has_console();
    if console {
        // All three or none: a console for one stream and a pipe for another is two
        // answers to what the program's streams are.
        if spec.streams() != [Io::Console; 3] {
            return Err(start_error(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a console is for all three streams or none",
            )));
        }
    } else {
        ends.stdin = sync_end(spec.stdin, Direction::ToChild)?;
        ends.stdout = sync_end(spec.stdout, Direction::FromChild)?;
        ends.stderr = sync_end(spec.stderr, Direction::FromChild)?;
    }

    let (process, pid) = create(session, tree, spec, &mut ends)?;

    Ok(Helper {
        process,
        pid,
        stdin: ends.stdin.parent.take().map(file),
        stdout: ends.stdout.parent.take().map(file),
        stderr: ends.stderr.parent.take().map(file),
    })
}

impl Helper {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn as_raw_handle(&self) -> RawHandle {
        self.process.as_raw_handle()
    }

    /// Waits for the program to end.
    pub fn wait(&mut self) -> io::Result<Exit> {
        wait_for(&self.process, INFINITE)?;
        exit_code(&self.process)
    }

    /// The program's exit, if it has ended.
    pub fn try_wait(&mut self) -> io::Result<Option<Exit>> {
        if wait_for(&self.process, 0)? {
            exit_code(&self.process).map(Some)
        } else {
            Ok(None)
        }
    }

    /// Ends the program. Ending one that already ended is not an error.
    pub fn kill(&mut self) -> io::Result<()> {
        terminate(&self.process)
    }

    /// A second handle on the program that can only end it, for another thread to hold.
    pub fn ender(&self) -> io::Result<Ender> {
        Ok(Ender(self.process.try_clone()?))
    }

    /// Closes stdin, then collects stdout and stderr until the program ends, for at most `limit`.
    ///
    /// The end is decided by the program's own handle, never by its pipes
    /// reaching their end: a child of the helper can hold a pipe open long
    /// after the helper itself is gone. Once the program has ended, what is
    /// left in the pipes is read for at most [`DRAIN`]. At `limit` the
    /// program is ended and the error is `TimedOut`.
    pub fn wait_with_output(self, limit: Duration) -> io::Result<Output> {
        self.wait_with_output_while(limit, &|| true)
    }

    /// [`Helper::wait_with_output`], ending the program as soon as `still_wanted` says its
    /// answer is not wanted any more, asked between short waits: the error is then
    /// `Interrupted`.
    pub fn wait_with_output_while(
        mut self,
        limit: Duration,
        still_wanted: &dyn Fn() -> bool,
    ) -> io::Result<Output> {
        drop(self.stdin.take());
        let started = Instant::now();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let stdout = self.stdout.take();
        let stderr = self.stderr.take();

        loop {
            drain_available(stdout.as_ref(), &mut out)?;
            drain_available(stderr.as_ref(), &mut err)?;
            let Some(left) = limit.checked_sub(started.elapsed()) else {
                terminate(&self.process)?;
                let _ = wait_for(&self.process, 250);
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("the helper did not finish within {} ms", limit.as_millis()),
                ));
            };
            if !still_wanted() {
                terminate(&self.process)?;
                let _ = wait_for(&self.process, 250);
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "the helper's answer is not wanted any more",
                ));
            }
            // Short waits only while output may still be arriving, so a pipe
            // that fills is emptied before the program blocks on it.
            let slice = left.min(OUTPUT_SLICE);
            if wait_for(&self.process, slice.as_millis() as u32)? {
                break;
            }
        }

        let drained_by = Instant::now() + DRAIN;
        loop {
            let open_out = drain_available(stdout.as_ref(), &mut out)?;
            let open_err = drain_available(stderr.as_ref(), &mut err)?;
            if (!open_out && !open_err) || Instant::now() >= drained_by {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        Ok(Output {
            status: exit_code(&self.process)?,
            stdout: out,
            stderr: err,
        })
    }
    /// Consumes this helper and exposes its process handle and pipe ends for explicit
    /// loop ownership, keeping the caller able to bind shutdown termination via [`bind_stop`].
    pub fn into_pipe_handles(self) -> PipeHandles {
        PipeHandles {
            process: self.process,
            pid: self.pid,
            stdin: self.stdin,
            stdout: self.stdout,
            stderr: self.stderr,
        }
    }
}

/// Pipe ends and process handle extracted from a [`Helper`] for streaming loops.
pub struct PipeHandles {
    process: OwnedHandle,
    pid: u32,
    pub stdin: Option<File>,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
}

impl PipeHandles {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn as_raw_handle(&self) -> RawHandle {
        self.process.as_raw_handle()
    }

    /// Clones a terminate-only handle to bind against a [`crate::threads::Stop`].
    pub fn ender(&self) -> io::Result<Ender> {
        Ok(Ender(self.process.try_clone()?))
    }

    /// Consumes this handle bundle into its terminate-only [`Ender`].
    pub fn into_ender(self) -> Ender {
        Ender(self.process)
    }

    /// Waits for the program to end.
    pub fn wait(&mut self) -> io::Result<Exit> {
        wait_for(&self.process, INFINITE)?;
        exit_code(&self.process)
    }

    /// The program's exit, if it has ended.
    pub fn try_wait(&mut self) -> io::Result<Option<Exit>> {
        if wait_for(&self.process, 0)? {
            exit_code(&self.process).map(Some)
        } else {
            Ok(None)
        }
    }

    /// Ends the program immediately. Ending one that already ended is not an error.
    pub fn kill(&mut self) -> io::Result<()> {
        terminate(&self.process)
    }
}

/// Ends a [`Helper`] as soon as `stop` is raised so synchronous pipe readers never hang shutdown.
pub fn bind_stop(stop: &crate::threads::Stop, ender: Ender) {
    stop.on_raise(move || {
        let _ = ender.end();
    });
}

/// Ends a [`Helper`] from wherever it is held, as [`Helper::kill`] does.
pub struct Ender(OwnedHandle);

impl Ender {
    /// Ends the program. Ending one that already ended is not an error.
    pub fn end(&self) -> io::Result<()> {
        terminate(&self.0)
    }
}

/// How long the last of a finished helper's output is waited for.
pub const DRAIN: Duration = Duration::from_millis(100);

/// How often [`Helper::wait_with_output`] empties the pipes while the helper runs.
///
/// A look rather than an event: an anonymous pipe signals nothing a wait can
/// join with the process handle, and a reader thread per stream is two
/// threads per short query. The look runs only while a caller is already
/// blocked on its helper, never at rest, and with a 64 KiB pipe a helper
/// writes 4 MiB a second before it ever waits on one.
const OUTPUT_SLICE: Duration = Duration::from_millis(15);

/// Each synchronous pipe's buffer.
const PIPE_BUFFER: u32 = 64 * 1024;

/// Reads whatever `pipe` holds now, without waiting. Returns whether the pipe is still open.
pub fn drain_available(pipe: Option<&File>, into: &mut Vec<u8>) -> io::Result<bool> {
    let Some(pipe) = pipe else {
        return Ok(false);
    };
    let handle = HANDLE(pipe.as_raw_handle());
    loop {
        let mut available = 0u32;
        // SAFETY: a valid pipe handle, no buffer, one out-parameter.
        let peeked = unsafe { PeekNamedPipe(handle, None, 0, None, Some(&mut available), None) };
        if let Err(e) = peeked {
            if e.code() == ERROR_BROKEN_PIPE.to_hresult() {
                return Ok(false);
            }
            return Err(io::Error::from_raw_os_error(e.code().0 & 0xFFFF));
        }
        if available == 0 {
            return Ok(true);
        }
        let mut buffer = vec![0u8; available as usize];
        let mut read = 0u32;
        // SAFETY: the buffer is `available` bytes long and outlives the call.
        unsafe { ReadFile(handle, Some(&mut buffer), Some(&mut read), None) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))?;
        into.extend_from_slice(&buffer[..read as usize]);
    }
}

/// A helper whose pipes and exit are awaited on the tokio runtime.
///
/// The pipes are overlapped named pipes with random names, wrapped as
/// tokio's named-pipe ends; the exit arrives through
/// `RegisterWaitForSingleObject`, so no thread is parked per helper.
pub struct AsyncHelper {
    process: std::sync::Arc<OwnedHandle>,
    pid: u32,
    pub stdin: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
    pub stdout: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
    pub stderr: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
    exited: Option<tokio::sync::oneshot::Receiver<()>>,
    registration: Option<Registration>,
    status: Option<Exit>,
    kill_on_drop: bool,
}

/// The function a caller hands down to start an [`AsyncHelper`], with the
/// tree job it goes in: the core's `spawn_helper_async` in the app, and
/// [`spawn_helper_async`] with no session job where no supervisor runs.
pub type StartAsync<'a> =
    &'a (dyn Fn(&Spec, Option<&Job>) -> Result<AsyncHelper, SpawnError> + Send + Sync);

/// Starts a helper as [`spawn_helper`] does, its pipes on the current tokio runtime.
///
/// Must be called from inside the runtime: tokio registers each pipe end
/// with the runtime's completion port as it is wrapped.
pub fn spawn_helper_async(
    session: Option<&SessionJob>,
    tree: Option<&Job>,
    spec: &Spec,
) -> Result<AsyncHelper, SpawnError> {
    if tokio::runtime::Handle::try_current().is_err() {
        return Err(start_error(io::Error::other(
            "an async helper was started outside the runtime",
        )));
    }

    let mut ends = Ends::default();
    ends.stdin = async_end(spec.stdin, Direction::ToChild)?;
    ends.stdout = async_end(spec.stdout, Direction::FromChild)?;
    ends.stderr = async_end(spec.stderr, Direction::FromChild)?;

    let (process, pid) = create(session, tree, spec, &mut ends)?;
    let process = std::sync::Arc::new(process);
    let (tx, rx) = tokio::sync::oneshot::channel();
    // A helper that started but cannot be awaited is ended, never left running unwatched.
    let registration = match Registration::new(&process, tx) {
        Ok(registration) => registration,
        Err(err) => {
            let _ = terminate(&process);
            return Err(start_error(err));
        }
    };

    let wrap = |end: Option<OwnedHandle>| -> Result<_, SpawnError> {
        end.map(|h| {
            // SAFETY: an overlapped named-pipe server end this function owns.
            unsafe {
                tokio::net::windows::named_pipe::NamedPipeServer::from_raw_handle(h.into_raw_handle())
            }
        })
        .transpose()
        .map_err(start_error)
    };
    use std::os::windows::io::IntoRawHandle;

    let wrapped = (|| Ok((wrap(ends.stdin.parent.take())?, wrap(ends.stdout.parent.take())?, wrap(ends.stderr.parent.take())?)))();
    let (stdin, stdout, stderr) = match wrapped {
        Ok(ends) => ends,
        Err(err) => {
            let _ = terminate(&process);
            return Err(err);
        }
    };

    Ok(AsyncHelper {
        stdin,
        stdout,
        stderr,
        process,
        pid,
        exited: Some(rx),
        registration: Some(registration),
        status: None,
        kill_on_drop: spec.kill_on_drop,
    })
}

impl AsyncHelper {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn as_raw_handle(&self) -> RawHandle {
        self.process.as_raw_handle()
    }

    /// Waits for the program to end without holding a thread.
    pub async fn wait(&mut self) -> io::Result<Exit> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        if let Some(exited) = self.exited.as_mut() {
            // Awaited in place, so a wait dropped before the exit (a timeout
            // around it) leaves the receiver for the next one; taking it first
            // would send the next wait to a blocking wait on a runtime thread.
            // A dropped sender means the wait was unregistered, which only
            // `Drop` does; the handle still says whether the program ended.
            let _ = exited.await;
            self.exited = None;
        }
        wait_for(&self.process, INFINITE)?;
        let status = exit_code(&self.process)?;
        self.status = Some(status);
        Ok(status)
    }

    /// The program's exit, if it has ended.
    pub fn try_wait(&mut self) -> io::Result<Option<Exit>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        if wait_for(&self.process, 0)? {
            let status = exit_code(&self.process)?;
            self.status = Some(status);
            Ok(Some(status))
        } else {
            Ok(None)
        }
    }

    /// Asks Windows to end the program and returns at once.
    pub fn start_kill(&mut self) -> io::Result<()> {
        terminate(&self.process)
    }

    /// Ends the program and waits until it has.
    pub async fn kill(&mut self) -> io::Result<()> {
        self.start_kill()?;
        self.wait().await.map(|_| ())
    }
}

impl Drop for AsyncHelper {
    fn drop(&mut self) {
        if self.kill_on_drop && self.status.is_none() {
            let _ = terminate(&self.process);
        }
        // Unregistered before the context it points at can go: the
        // registration owns the sender's box until its callback has run or
        // been cancelled.
        drop(self.registration.take());
    }
}

/// One `RegisterWaitForSingleObject` on a helper's process handle.
struct Registration {
    wait: HANDLE,
    context: *mut Context,
}

// SAFETY: the wait handle is a kernel handle with no thread affinity, and the
// context is touched only by the callback and by `Drop` after unregistering.
unsafe impl Send for Registration {}
unsafe impl Sync for Registration {}

struct Context {
    tx: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    /// Keeps the process handle open until the wait is gone.
    _process: std::sync::Arc<OwnedHandle>,
}

impl Registration {
    fn new(
        process: &std::sync::Arc<OwnedHandle>,
        tx: tokio::sync::oneshot::Sender<()>,
    ) -> io::Result<Registration> {
        let context = Box::into_raw(Box::new(Context {
            tx: Mutex::new(Some(tx)),
            _process: process.clone(),
        }));
        let mut wait = HANDLE::default();
        // SAFETY: the process handle is alive (the context holds it), the
        // callback only reads the context, and the context outlives the wait
        // because `Drop` unregisters with a completion wait before freeing it.
        let registered = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                HANDLE(process.as_raw_handle()),
                Some(exited),
                Some(context.cast_const().cast()),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        };
        if let Err(e) = registered {
            // SAFETY: never handed to Windows, so this is the only owner.
            drop(unsafe { Box::from_raw(context) });
            return Err(io::Error::from_raw_os_error(e.code().0 & 0xFFFF));
        }
        Ok(Registration { wait, context })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // `INVALID_HANDLE_VALUE` makes this wait for a callback in flight, so
        // the context is never freed under it.
        // SAFETY: registered above and unregistered only here.
        unsafe {
            let _ = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE));
            drop(Box::from_raw(self.context));
        }
    }
}

/// The wait's callback: tells the awaiting task the program ended.
unsafe extern "system" fn exited(context: *mut std::ffi::c_void, _timed_out: bool) {
    // A callback Windows calls must not unwind into it.
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: the context is the box `Registration::new` made, alive until
        // `Drop` has unregistered this wait.
        let context = unsafe { &*(context as *const Context) };
        let sender = context
            .tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(sender) = sender {
            let _ = sender.send(());
        }
    });
}

#[derive(Clone, Copy)]
enum Direction {
    /// The child reads: its stdin.
    ToChild,
    /// The child writes: its stdout or stderr.
    FromChild,
}

/// One stream: the end the child gets and the end this process keeps.
#[derive(Default)]
struct End {
    child: Option<OwnedHandle>,
    parent: Option<OwnedHandle>,
}

#[derive(Default)]
struct Ends {
    stdin: End,
    stdout: End,
    stderr: End,
}

fn os_error(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(e.code().0 & 0xFFFF)
}

fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: every caller passes a handle it has just been given and owns.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

fn file(handle: OwnedHandle) -> File {
    File::from(handle)
}

/// The null device, opened non-inheritable.
fn null_device() -> io::Result<OwnedHandle> {
    let name: Vec<u16> = "NUL\0".encode_utf16().collect();
    // SAFETY: a NUL-terminated name and no security attributes, so the
    // handle is not inheritable.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .map_err(os_error)?;
    Ok(owned(handle))
}

fn sync_end(io: Io, direction: Direction) -> Result<End, SpawnError> {
    match io {
        Io::Null => Ok(End {
            child: Some(null_device().map_err(start_error)?),
            parent: None,
        }),
        Io::Inherit => Err(start_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a helper never shares this process's own streams",
        ))),
        Io::Console => Err(start_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a console is made by `spawn_helper`, for a program with no pipe of ours",
        ))),
        Io::Piped => {
            let mut read = HANDLE::default();
            let mut write = HANDLE::default();
            // SAFETY: two out-parameters and no security attributes, so
            // neither end is inheritable. 64 KiB, the size the asynchronous
            // pipes use, so a helper that writes in bursts rarely waits on
            // `wait_with_output`'s next look.
            unsafe { CreatePipe(&mut read, &mut write, None, PIPE_BUFFER) }
                .map_err(|e| start_error(os_error(e)))?;
            let (read, write) = (owned(read), owned(write));
            Ok(match direction {
                Direction::ToChild => End {
                    child: Some(read),
                    parent: Some(write),
                },
                Direction::FromChild => End {
                    child: Some(write),
                    parent: Some(read),
                },
            })
        }
    }
}

/// An overlapped named-pipe server end for this process and a plain client end for the child.
fn async_end(io: Io, direction: Direction) -> Result<End, SpawnError> {
    if io != Io::Piped {
        return sync_end(io, direction);
    }
    let name = pipe_name();
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let access = match direction {
        Direction::ToChild => PIPE_ACCESS_OUTBOUND,
        Direction::FromChild => PIPE_ACCESS_INBOUND,
    };
    // SAFETY: a NUL-terminated name; one instance only, so a second server
    // under the same name fails instead of sharing it; remote clients refused.
    let server = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            access | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            None,
        )
    };
    if server == INVALID_HANDLE_VALUE {
        return Err(start_error(io::Error::last_os_error()));
    }
    let server = owned(server);
    let client_access = match direction {
        Direction::ToChild => GENERIC_READ,
        Direction::FromChild => GENERIC_WRITE,
    };
    // SAFETY: the name of the pipe just created; no security attributes, so
    // the client end is not inheritable until the spawn makes it so.
    let client = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            client_access.0,
            windows::Win32::Storage::FileSystem::FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .map_err(|e| start_error(os_error(e)))?;
    Ok(End {
        child: Some(owned(client)),
        parent: Some(server),
    })
}

/// `\\.\pipe\flashrail-helper-<pid>-<count>-<random>`: unguessable, never reused in a process.
fn pipe_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(count);
    let random = hasher.finish();
    format!(
        r"\\.\pipe\flashrail-helper-{}-{count}-{random:016x}",
        std::process::id()
    )
}

/// Marks a handle inheritable or not.
fn set_inheritable(handle: &OwnedHandle, yes: bool) -> io::Result<()> {
    let flags = if yes {
        HANDLE_FLAG_INHERIT
    } else {
        HANDLE_FLAGS(0)
    };
    // SAFETY: a handle this process owns.
    unsafe { SetHandleInformation(HANDLE(handle.as_raw_handle()), HANDLE_FLAG_INHERIT.0, flags) }
        .map_err(os_error)
}

/// The attribute list `CreateProcessW` reads: the handle list and, when there are jobs, the job list.
struct Attributes {
    buffer: Vec<usize>,
    // Kept alive until the process is created: the list points into them.
    _handles: Vec<HANDLE>,
    _jobs: Vec<HANDLE>,
}

impl Attributes {
    fn new(handles: Vec<HANDLE>, jobs: Vec<HANDLE>) -> Result<Attributes, SpawnError> {
        // A handle list of no handles is refused by Windows, so a start that hands over
        // nothing (a console) names none.
        let count = u32::from(!handles.is_empty()) + u32::from(!jobs.is_empty());
        let mut size = 0usize;
        // SAFETY: the documented size query; it fails with the size set.
        let _ = unsafe { InitializeProcThreadAttributeList(None, count, None, &mut size) };
        let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr().cast());
        // SAFETY: a buffer of at least the size asked for.
        unsafe { InitializeProcThreadAttributeList(Some(list), count, None, &mut size) }
            .map_err(|e| start_error(os_error(e)))?;
        let mut attributes = Attributes {
            buffer,
            _handles: handles,
            _jobs: jobs,
        };
        let list = attributes.list();

        if !attributes._handles.is_empty() {
            // SAFETY: the value points at `_handles`, which lives as long as the list.
            unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    Some(attributes._handles.as_ptr().cast()),
                    std::mem::size_of_val(attributes._handles.as_slice()),
                    None,
                    None,
                )
            }
            .map_err(|e| start_error(os_error(e)))?;
        }

        if !attributes._jobs.is_empty() {
            // SAFETY: as above, for `_jobs`.
            unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                    Some(attributes._jobs.as_ptr().cast()),
                    std::mem::size_of_val(attributes._jobs.as_slice()),
                    None,
                    None,
                )
            }
            .map_err(|e| SpawnError {
                jobs: true,
                error: os_error(e),
            })?;
        }
        Ok(attributes)
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.buffer.as_mut_ptr().cast())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: initialised in `new`, deleted once.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// The job handles in the order Windows nests them: the session job first.
pub fn job_order(session: Option<HANDLE>, tree: Option<HANDLE>) -> Vec<HANDLE> {
    session.into_iter().chain(tree).collect()
}

/// Creates the process. The child ends are inheritable only inside the lock.
fn create(
    session: Option<&SessionJob>,
    tree: Option<&Job>,
    spec: &Spec,
    ends: &mut Ends,
) -> Result<(OwnedHandle, u32), SpawnError> {
    let resolved = resolve_program(spec).map_err(start_error)?;
    let (application, mut command_line) =
        if is_batch(&resolved).map_err(start_error)? {
            if !spec.raw.is_empty() {
                return Err(start_error(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a batch file's arguments are escaped one by one, so it takes no raw ones",
                )));
            }
            (
                command_prompt().map_err(start_error)?,
                make_bat_command_line(&resolved, &spec.args).map_err(start_error)?,
            )
        } else {
            let mut line = make_command_line(&spec.program, &spec.args).map_err(start_error)?;
            for raw in &spec.raw {
                ensure_no_nuls(raw).map_err(start_error)?;
                line.push(' ' as u16);
                line.extend(raw.encode_wide());
            }
            (resolved, line)
        };
    command_line.push(0);
    let environment = environment_block(&spec.env).map_err(start_error)?;
    let cwd: Option<Vec<u16>> = spec
        .cwd
        .as_ref()
        .map(|dir| dir.as_os_str().encode_wide().chain([0]).collect());

    let child_handles: Vec<HANDLE> = {
        let mut list: Vec<HANDLE> = Vec::new();
        for end in [&ends.stdin, &ends.stdout, &ends.stderr] {
            if let Some(h) = &end.child {
                let h = HANDLE(h.as_raw_handle());
                if !list.contains(&h) {
                    list.push(h);
                }
            }
        }
        list
    };
    let jobs = job_order(session.map(SessionJob::raw), tree.map(Job::raw));
    let had_jobs = !jobs.is_empty();
    // A console start hands over no handle, and with no job either there is no list to make.
    let mut attributes = if child_handles.is_empty() && jobs.is_empty() {
        None
    } else {
        Some(Attributes::new(child_handles, jobs)?)
    };

    let std_handle = |end: &End| {
        end.child
            .as_ref()
            .map(|h| HANDLE(h.as_raw_handle()))
            .unwrap_or_default()
    };
    let mut info = STARTUPINFOEXW::default();
    let mut flags = PROCESS_CREATION_FLAGS(spec.flags) | CREATE_UNICODE_ENVIRONMENT;
    if let Some(attributes) = attributes.as_mut() {
        info.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        info.lpAttributeList = attributes.list();
        flags |= EXTENDED_STARTUPINFO_PRESENT;
    } else {
        info.StartupInfo.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    }
    // **Never for a console.** The flag makes the program's streams the three handles named
    // here, and a null one is a stream that is closed: the console's own are what it is
    // given only while the flag is absent.
    if !spec.has_console() {
        info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        info.StartupInfo.hStdInput = std_handle(&ends.stdin);
        info.StartupInfo.hStdOutput = std_handle(&ends.stdout);
        info.StartupInfo.hStdError = std_handle(&ends.stderr);
    }
    let mut process = PROCESS_INFORMATION::default();

    let held = spawn_lock();
    let mut marked = Ok(());
    for end in [&ends.stdin, &ends.stdout, &ends.stderr] {
        if let Some(h) = &end.child {
            if marked.is_ok() {
                marked = set_inheritable(h, true);
            }
        }
    }
    let created = marked.map_err(start_error).and_then(|()| {
        // SAFETY: every pointer is to a NUL-terminated buffer or a struct
        // that outlives the call; the attribute list names only the child
        // ends just made inheritable.
        unsafe {
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                Some(windows::core::PWSTR(command_line.as_mut_ptr())),
                None,
                None,
                // Nothing to inherit when nothing is handed over.
                !spec.has_console(),
                flags,
                Some(environment.as_ptr().cast()),
                cwd.as_ref()
                    .map(|c| PCWSTR(c.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                &info.StartupInfo,
                &mut process,
            )
        }
        .map_err(|e| {
            let error = os_error(e);
            SpawnError {
                // Error 5 with a job list attached is the jobs refusing the
                // nesting; the same error without one is the program.
                jobs: had_jobs && error.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32),
                error,
            }
        })
    });
    // Closed before the lock is released, so no later start inherits them.
    for end in [&mut ends.stdin, &mut ends.stdout, &mut ends.stderr] {
        drop(end.child.take());
    }
    drop(held);
    drop(attributes);
    created?;

    // SAFETY: the thread handle is ours and nothing else uses it.
    unsafe {
        let _ = CloseHandle(process.hThread);
    }
    Ok((owned(process.hProcess), process.dwProcessId))
}

fn wait_for(process: &OwnedHandle, millis: u32) -> io::Result<bool> {
    // SAFETY: a process handle this value owns.
    let result = unsafe { WaitForSingleObject(HANDLE(process.as_raw_handle()), millis) };
    if result == WAIT_OBJECT_0 {
        Ok(true)
    } else if result == WAIT_TIMEOUT {
        Ok(false)
    } else {
        Err(io::Error::last_os_error())
    }
}

fn exit_code(process: &OwnedHandle) -> io::Result<Exit> {
    let mut code = 0u32;
    // SAFETY: a process handle and one out-parameter.
    unsafe { GetExitCodeProcess(HANDLE(process.as_raw_handle()), &mut code) }.map_err(os_error)?;
    Ok(Exit(code))
}

fn terminate(process: &OwnedHandle) -> io::Result<()> {
    if wait_for(process, 0)? {
        return Ok(());
    }
    // SAFETY: a process handle this value owns.
    match unsafe { TerminateProcess(HANDLE(process.as_raw_handle()), 1) } {
        Ok(()) => Ok(()),
        // Access denied here is the process having ended between the check and the call.
        Err(_) if wait_for(process, 0)? => Ok(()),
        Err(e) => Err(os_error(e)),
    }
}

/// The environment block: this process's, with the spec's changes, sorted by name ignoring case.
fn environment_block(changes: &[(OsString, Option<OsString>)]) -> io::Result<Vec<u16>> {
    let mut vars: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (key, value) in changes {
        let upper = key.to_string_lossy().to_uppercase();
        vars.retain(|(k, _)| k.to_string_lossy().to_uppercase() != upper);
        if let Some(value) = value {
            vars.push((key.clone(), value.clone()));
        }
    }
    vars.sort_by_key(|(k, _)| k.to_string_lossy().to_uppercase());
    let mut block = Vec::new();
    for (key, value) in vars {
        ensure_no_nuls(&key)?;
        ensure_no_nuls(&value)?;
        block.extend(key.encode_wide());
        block.push('=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn ensure_no_nuls(s: &OsStr) -> io::Result<()> {
    if s.encode_wide().any(|c| c == 0) {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "nul byte found in provided data",
        ))
    } else {
        Ok(())
    }
}

/// The program as `CreateProcessW` should be given it: an absolute path, NUL-terminated.
///
/// The standard library's order, so a helper finds the same program
/// `std::process::Command` would: a name with a folder in it is used as it
/// is; a bare name is looked for in the child's `PATH` when the spec sets
/// one, then beside Flashrail's own program, then the system folder, then the
/// Windows folder, then this process's `PATH`. Never the current folder,
/// which `CreateProcessW`'s own search would try second.
fn resolve_program(spec: &Spec) -> io::Result<Vec<u16>> {
    let child_path = spec
        .env
        .iter()
        .rev()
        .find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.clone());
    let app_dir = flashrail_supervisor::program()
        .parent()
        .map(Path::to_path_buf);
    resolve_exe(
        &spec.program,
        std::env::var_os("PATH"),
        child_path.as_ref().and_then(|v| v.as_deref()),
        app_dir.as_deref(),
        program_exists,
    )
}

const EXE_SUFFIX: &str = ".exe";

/// The search itself, with what it reads passed in, so its order is unit-tested.
pub fn resolve_exe(
    exe_path: &OsStr,
    parent_paths: Option<OsString>,
    child_paths: Option<&OsStr>,
    app_dir: Option<&Path>,
    exists: impl Fn(&Path) -> Option<Vec<u16>>,
) -> io::Result<Vec<u16>> {
    let bytes = exe_path.as_encoded_bytes();
    if bytes.is_empty() || matches!(bytes.last(), Some(b'\\' | b'/')) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "program path has no file name",
        ));
    }
    let has_exe_suffix = bytes.len() >= EXE_SUFFIX.len()
        && bytes[bytes.len() - EXE_SUFFIX.len()..].eq_ignore_ascii_case(EXE_SUFFIX.as_bytes());

    let is_file_name = !bytes.iter().any(|b| *b == b'\\' || *b == b'/');
    if !is_file_name {
        if has_exe_suffix {
            return Ok(wide(Path::new(exe_path)));
        }
        let mut with_suffix = exe_path.to_os_string();
        with_suffix.push(EXE_SUFFIX);
        if let Some(found) = exists(Path::new(&with_suffix)) {
            return Ok(found);
        }
        return Ok(wide(Path::new(exe_path)));
    }

    ensure_no_nuls(exe_path)?;
    let has_extension = bytes.contains(&b'.');
    let try_dir = |dir: &Path| {
        let mut candidate = dir.join(exe_path);
        if !has_extension {
            candidate.set_extension("exe");
        }
        exists(&candidate)
    };

    if let Some(paths) = child_paths {
        for dir in std::env::split_paths(paths).filter(|p| !p.as_os_str().is_empty()) {
            if let Some(found) = try_dir(&dir) {
                return Ok(found);
            }
        }
    }
    if let Some(dir) = app_dir {
        if let Some(found) = try_dir(dir) {
            return Ok(found);
        }
    }
    for dir in [system_directory(), windows_directory()].into_iter().flatten() {
        if let Some(found) = try_dir(&dir) {
            return Ok(found);
        }
    }
    if let Some(paths) = parent_paths {
        for dir in std::env::split_paths(&paths).filter(|p| !p.as_os_str().is_empty()) {
            if let Some(found) = try_dir(&dir) {
                return Ok(found);
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "program not found"))
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Whether a file is there, without following a link; the path NUL-terminated if so.
fn program_exists(path: &Path) -> Option<Vec<u16>> {
    let name = wide(path);
    // SAFETY: a NUL-terminated path.
    let attributes = unsafe { GetFileAttributesW(PCWSTR(name.as_ptr())) };
    (attributes != INVALID_FILE_ATTRIBUTES).then_some(name)
}

fn system_directory() -> Option<PathBuf> {
    let mut buffer = vec![0u16; 512];
    // SAFETY: a buffer of its stated length.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    (len > 0 && len < buffer.len())
        .then(|| PathBuf::from(OsString::from_wide(&buffer[..len])))
}

fn windows_directory() -> Option<PathBuf> {
    let mut buffer = vec![0u16; 512];
    // SAFETY: a buffer of its stated length.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buffer)) } as usize;
    (len > 0 && len < buffer.len())
        .then(|| PathBuf::from(OsString::from_wide(&buffer[..len])))
}

/// The full path of `cmd.exe` in the system folder, from `GetSystemDirectoryW`: never a
/// `%SystemRoot%` left for something else to expand, which `CreateProcessW` does not.
pub fn command_prompt_path() -> Option<PathBuf> {
    system_directory().map(|dir| dir.join("cmd.exe"))
}

/// `cmd.exe` in the system folder, NUL-terminated.
fn command_prompt() -> io::Result<Vec<u16>> {
    let dir = system_directory().ok_or_else(io::Error::last_os_error)?;
    Ok(wide(&dir.join("cmd.exe")))
}

/// Whether the resolved program, made full, ends in `.bat` or `.cmd`.
fn is_batch(program: &[u16]) -> io::Result<bool> {
    let mut buffer = vec![0u16; 32 * 1024];
    // SAFETY: a NUL-terminated name and a buffer of its stated length.
    let len =
        unsafe { GetFullPathNameW(PCWSTR(program.as_ptr()), Some(&mut buffer), None) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(has_bat_extension(&buffer[..len]))
}

/// A case-insensitive "ends with `.bat` or `.cmd`" over UTF-16.
pub fn has_bat_extension(program: &[u16]) -> bool {
    matches!(
        program.len().checked_sub(4).and_then(|i| program.get(i..)),
        Some([46, 98 | 66, 97 | 65, 116 | 84] | [46, 99 | 67, 109 | 77, 100 | 68])
    )
}

/// The command line for a program that is not a batch file: the standard library's.
pub fn make_command_line(argv0: &OsStr, args: &[OsString]) -> io::Result<Vec<u16>> {
    let mut cmd: Vec<u16> = Vec::new();
    // The program is always quoted, so the child parses its arguments without
    // ambiguity; a path cannot hold a quote.
    cmd.push('"' as u16);
    cmd.extend(argv0.encode_wide());
    cmd.push('"' as u16);
    for arg in args {
        cmd.push(' ' as u16);
        append_arg(&mut cmd, arg)?;
    }
    Ok(cmd)
}

/// One argument quoted for `CommandLineToArgvW`, as the standard library quotes it.
/// One argument quoted as a program's command line reads it back, for a
/// command line handed to something other than `CreateProcessW`.
pub(crate) fn quoted_arg(arg: &OsStr) -> io::Result<OsString> {
    let mut quoted = Vec::new();
    append_arg(&mut quoted, arg)?;
    Ok(OsString::from_wide(&quoted))
}

fn append_arg(cmd: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
    ensure_no_nuls(arg)?;
    let bytes = arg.as_encoded_bytes();
    // An empty argument is quoted or it would vanish.
    let quote = bytes.iter().any(|c| *c == b' ' || *c == b'\t') || bytes.is_empty();
    if quote {
        cmd.push('"' as u16);
    }
    let mut backslashes: usize = 0;
    for x in arg.encode_wide() {
        if x == '\\' as u16 {
            backslashes += 1;
        } else {
            if x == '"' as u16 {
                // n+1 backslashes, for a total of 2n+1 before an inner quote.
                cmd.extend((0..=backslashes).map(|_| '\\' as u16));
            }
            backslashes = 0;
        }
        cmd.push(x);
    }
    if quote {
        // n backslashes, for a total of 2n before the closing quote.
        cmd.extend((0..backslashes).map(|_| '\\' as u16));
        cmd.push('"' as u16);
    }
    Ok(())
}

/// The command line that runs a batch file through `cmd.exe`: the standard library's.
pub fn make_bat_command_line(script: &[u16], args: &[OsString]) -> io::Result<Vec<u16>> {
    // `/e:ON` turns on the command extensions the `%` escape below needs.
    // The whole command sits inside one more pair of quotes, closed at the end.
    let mut cmd: Vec<u16> = "cmd.exe /e:ON /v:OFF /d /c \"".encode_utf16().collect();
    cmd.push('"' as u16);
    let script = script.strip_suffix(&[0]).unwrap_or(script);
    // A Windows file name cannot hold a quote or end with a backslash.
    if script.contains(&('"' as u16)) || script.last() == Some(&('\\' as u16)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows file names may not contain `\"` or end with `\\`",
        ));
    }
    cmd.extend_from_slice(script);
    cmd.push('"' as u16);
    for arg in args {
        cmd.push(' ' as u16);
        let bytes = arg.as_encoded_bytes();
        // A carriage return or a line feed would end the command early.
        if bytes.iter().any(|c| *c == b'\r' || *c == b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "batch file arguments are invalid",
            ));
        }
        append_bat_arg(&mut cmd, arg)?;
    }
    cmd.push('"' as u16);
    Ok(cmd)
}

/// One argument quoted for `cmd.exe`, as the standard library quotes it.
fn append_bat_arg(cmd: &mut Vec<u16>, arg: &OsStr) -> io::Result<()> {
    ensure_no_nuls(arg)?;
    // Empty, or ending in a backslash (which would escape a closing quote
    // in a script's `"%~2"`): quoted.
    let mut quote = arg.is_empty() || arg.as_encoded_bytes().last() == Some(&b'\\');
    for c in arg.to_string_lossy().chars() {
        // Every ASCII symbol is quoted unless known to be harmless, and so is
        // every control character.
        const UNQUOTED: &str = r"#$*+-./:?@\_";
        let ascii_needs_quotes =
            c.is_ascii() && !(c.is_ascii_alphanumeric() || UNQUOTED.contains(c));
        if ascii_needs_quotes || c.is_control() {
            quote = true;
        }
    }
    if quote {
        cmd.push('"' as u16);
    }
    // A backslash is escaped only before a quote; a quote is escaped by doubling.
    let mut backslashes: usize = 0;
    for x in arg.encode_wide() {
        if x == '\\' as u16 {
            backslashes += 1;
        } else {
            if x == '"' as u16 {
                cmd.extend((0..backslashes).map(|_| '\\' as u16));
                cmd.push('"' as u16);
            } else if x == '%' as u16 || x == '\r' as u16 {
                // `%` becomes `%%cd:~,%`, an empty substring of the current
                // folder's variable, so `%NAME%` in an argument is never
                // expanded by `cmd.exe`.
                cmd.extend_from_slice(&[
                    '%' as u16, '%' as u16, 'c' as u16, 'd' as u16, ':' as u16, '~' as u16,
                    ',' as u16,
                ]);
            }
            backslashes = 0;
        }
        cmd.push(x);
    }
    if quote {
        cmd.extend((0..backslashes).map(|_| '\\' as u16));
        cmd.push('"' as u16);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn bind_stop_terminates_blocked_pipe_reader_on_shutdown() {
        let threads = crate::threads::Threads::new().expect("runtime");
        let mut spec = Spec::new("ping.exe");
        spec.args(["-n", "30", "127.0.0.1"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Io::Piped);
        let helper = spawn_helper(None, None, &spec).expect("spawn ping helper");
        let mut handles = helper.into_pipe_handles();
        let ender = handles.ender().expect("clone ender");
        let stdout = handles.stdout.take().expect("piped stdout");

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        threads
            .spawn("flashrail-test-helper-pipe", crate::threads::Writes::No, move |stop| {
                bind_stop(&stop, ender);
                let _ = ready_tx.send(());
                let mut buf = [0u8; 64];
                let mut reader = stdout;
                let res = reader.read(&mut buf);
                let _ = done_tx.send(res.map(|n| n));
            })
            .expect("spawn reader");

        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader started");
        std::thread::sleep(Duration::from_millis(40));

        let started = Instant::now();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        let elapsed = started.elapsed();

        assert!(
            report.not_stopped.is_empty(),
            "stop_all left helper reader alive: {report:?}"
        );
        assert!(
            elapsed < Duration::from_millis(1500),
            "bind_stop took too long ({elapsed:?}) to unblock ReadFile"
        );
        let _ = done_rx.recv_timeout(Duration::from_secs(1));
        let _ = handles.wait();
    }

    #[test]
    fn into_pipe_handles_preserves_pid_and_streams() {
        let mut spec = Spec::new("cmd.exe");
        spec.args(["/d", "/c", "echo hi"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Io::Piped);
        let helper = spawn_helper(None, None, &spec).expect("spawn echo helper");
        let pid = helper.id();
        let mut handles = helper.into_pipe_handles();
        assert_eq!(handles.id(), pid);
        let mut text = String::new();
        handles
            .stdout
            .take()
            .expect("stdout")
            .read_to_string(&mut text)
            .expect("read");
        assert_eq!(text.trim(), "hi");
        let exit = handles.wait().expect("wait");
        assert!(exit.success());
    }
}
