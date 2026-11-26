//! Helpers start inside their jobs, give back what they wrote, and are found the way std finds them.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flashrail_core::helper::{
    has_bat_extension, job_order, make_bat_command_line, resolve_exe, spawn_helper,
    spawn_helper_async, spawn_person, Io, Spec, CREATE_NO_WINDOW,
};
use flashrail_core::job::{Job, SessionJob};
use windows::Win32::Foundation::HANDLE;

use crate::support::SPAWNING;

fn in_job(process: std::os::windows::io::RawHandle, job: std::os::windows::io::RawHandle) -> bool {
    use windows::Win32::System::JobObjects::IsProcessInJob;
    let mut inside = windows::core::BOOL(0);
    // SAFETY: two live handles and one out-parameter.
    unsafe { IsProcessInJob(HANDLE(process), Some(HANDLE(job)), &mut inside) }
        .expect("IsProcessInJob answers");
    inside.as_bool()
}

fn cmd(script: &str) -> Spec {
    let mut spec = Spec::new("cmd.exe");
    spec.args(["/d", "/c", script]).creation_flags(CREATE_NO_WINDOW);
    spec
}

/// The variable that tells the child case below which job it was started in.
const CHILD_JOB: &str = "FLASHRAIL_TEST_SESSION_JOB";

/// Run only by the next case, inside a session job, as the app runs inside the supervisor's.
///
/// From inside the session job, a helper's job list must name the session
/// job first: Windows refuses the other order with error 5, and only a
/// process that is already in the session job can see that.
#[test]
#[ignore]
fn child_inside_the_session_job() {
    use windows::Win32::System::JobObjects::OpenJobObjectW;

    let Ok(name) = std::env::var(CHILD_JOB) else {
        return;
    };
    const JOB_OBJECT_ALL_ACCESS: u32 = 0x1F_001F;
    // SAFETY: a NUL-terminated name; the handle is owned by `SessionJob` below.
    let handle = unsafe { OpenJobObjectW(JOB_OBJECT_ALL_ACCESS, false, &windows::core::HSTRING::from(&name)) }
        .expect("the parent's session job opens by name");
    // SAFETY: a job handle just opened and owned by nothing else.
    let session = unsafe { SessionJob::from_raw(handle.0, name) };
    // SAFETY: the pseudo-handle of this process; nothing to close.
    #[allow(unused_unsafe)]
    let me = unsafe { windows::Win32::System::Threading::GetCurrentProcess() };
    assert!(in_job(me.0, session.as_raw_handle()), "the child is not inside the session job");

    let tree = Job::new().expect("a tree job");
    let mut helper = spawn_helper(Some(&session), Some(&tree), &cmd("ping -n 30 127.0.0.1 >nul"))
        .expect("from inside the session job, a helper starts with both jobs in its list");
    assert!(in_job(helper.as_raw_handle(), session.as_raw_handle()), "not in the session job");
    assert!(in_job(helper.as_raw_handle(), tree.as_raw_handle()), "not in its tree job");
    let _ = helper.kill();

    // A launch for the person, from inside the session job, leaves it: the
    // job allows silent breakaway and std asks for nothing else.
    let mut spec = cmd("ping -n 3 127.0.0.1 >nul");
    spec.stdout(Io::Null).stderr(Io::Null);
    let mut person = spawn_person(&spec).expect("std starts it");
    use std::os::windows::io::AsRawHandle;
    let outside = !in_job(person.as_raw_handle(), session.as_raw_handle());
    let _ = person.kill();
    let _ = person.wait();
    assert!(outside, "a launch for the person started inside the session job");
    println!("both jobs");
}

#[test]
fn from_inside_the_session_job_a_helper_starts_in_both_jobs() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let name = crate::support::unique("session");
    let session = SessionJob::create(&name).expect("a session job");
    let mut spec = Spec::new(std::env::current_exe().expect("this test binary"));
    spec.args([
        "helper::child_inside_the_session_job",
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env(CHILD_JOB, &name)
    .creation_flags(CREATE_NO_WINDOW)
    .stdout(Io::Piped)
    .stderr(Io::Piped);

    let output = spawn_helper(Some(&session), None, &spec)
        .expect("the child starts inside the session job")
        .wait_with_output(Duration::from_secs(60))
        .expect("the child finishes");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("both jobs"),
        "the child failed:\n{said}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_helper_starts_inside_the_session_job_and_its_tree_job() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let session = SessionJob::create(&crate::support::unique("session")).expect("a session job");
    let tree = Job::new().expect("a tree job");

    let mut helper = spawn_helper(Some(&session), Some(&tree), &cmd("ping -n 30 127.0.0.1 >nul"))
        .expect("the helper starts with two jobs in its list");

    assert!(in_job(helper.as_raw_handle(), session.as_raw_handle()), "not in the session job");
    assert!(in_job(helper.as_raw_handle(), tree.as_raw_handle()), "not in its tree job");

    drop(tree);
    let deadline = Instant::now() + Duration::from_secs(5);
    while helper.try_wait().expect("try_wait").is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        helper.try_wait().expect("try_wait").is_some(),
        "closing the tree job did not end its helper"
    );
}

#[test]
fn a_helper_inherits_no_handle_but_its_own() {
    use windows::Win32::Foundation::{CloseHandle, ERROR_BROKEN_PIPE};
    use windows::Win32::Security::SECURITY_ATTRIBUTES;
    use windows::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};

    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    // An inheritable handle this process holds and the helper is not given:
    // the write end of a pipe. If the helper inherits it, the pipe stays open
    // for as long as the helper lives after this process closes its own end.
    let mut read = HANDLE::default();
    let mut write = HANDLE::default();
    let inherit = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        bInheritHandle: true.into(),
        ..Default::default()
    };
    // SAFETY: two out-parameters and attributes that live for the call.
    unsafe { CreatePipe(&mut read, &mut write, Some(&inherit), 0) }.expect("a pipe");

    // Alive for 99 s, until the case ends it (its tree job takes the ping with it): a helper
    // that inherited the write end holds the pipe open for as long as that, so the pipe is seen
    // closed only if it was not given.
    let tree = Job::new().expect("a tree job");
    let mut helper = spawn_helper(None, Some(&tree), &cmd("ping -n 100 127.0.0.1 >nul"))
        .expect("the helper starts");
    // SAFETY: this process's own write end, closed once.
    unsafe {
        let _ = CloseHandle(write);
    }

    // A closed pipe is seen at the first look; the 20 s only turns a pipe that stays open into
    // a failure.
    let deadline = Instant::now() + Duration::from_secs(20);
    let closed = loop {
        let mut available = 0u32;
        // SAFETY: the read end, no buffer, one out-parameter.
        match unsafe { PeekNamedPipe(read, None, 0, None, Some(&mut available), None) } {
            Err(e) if e.code() == ERROR_BROKEN_PIPE.to_hresult() => break true,
            _ if Instant::now() >= deadline => break false,
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let _ = helper.kill();
    // SAFETY: the read end, closed once.
    unsafe {
        let _ = CloseHandle(read);
    }
    assert!(closed, "the helper inherited a handle it was not given");
}

#[test]
fn an_async_wait_dropped_early_leaves_the_next_wait_on_the_runtime() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    // One thread: a wait that blocks it instead of awaiting stops every task.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let mut helper = spawn_helper_async(None, None, &cmd("ping -n 2 127.0.0.1 >nul"))
            .expect("it starts");
        let first = tokio::time::timeout(Duration::from_millis(20), helper.wait()).await;
        assert!(first.is_err(), "a one-second helper ended within 20 ms");

        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counting = ticks.clone();
        let ticker = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                counting.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        });
        let exit = tokio::time::timeout(Duration::from_secs(10), helper.wait())
            .await
            .expect("the exit arrived")
            .expect("an exit code");
        ticker.abort();
        assert!(exit.success());
        assert!(
            ticks.load(std::sync::atomic::Ordering::Relaxed) >= 20,
            "the second wait blocked the runtime's only thread"
        );
    });
}

#[test]
fn the_session_job_comes_first() {
    let session = HANDLE(1 as _);
    let tree = HANDLE(2 as _);
    assert_eq!(job_order(Some(session), Some(tree)), vec![session, tree]);
    assert_eq!(job_order(None, Some(tree)), vec![tree]);
    assert_eq!(job_order(Some(session), None), vec![session]);
}

#[test]
fn output_and_the_exit_code_come_back() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let mut spec = cmd("echo out& echo err 1>&2& exit /b 3");
    spec.stdout(Io::Piped).stderr(Io::Piped);
    let output = spawn_helper(None, None, &spec)
        .expect("the helper starts")
        .wait_with_output(Duration::from_secs(20))
        .expect("it finishes");

    assert_eq!(output.status.code(), 3);
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "out");
    assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "err");
}

#[test]
fn a_grandchild_holding_the_pipe_does_not_hold_the_wait() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let tree = Job::new().expect("a tree job");
    // `start /b` hands the ping every inheritable handle cmd holds, its stdout
    // pipe included, so the pipe stays open for the ping's 99 seconds after
    // cmd itself has gone (the tree job ends it with the case).
    let mut spec = cmd("start /b ping -n 100 127.0.0.1 >nul & echo done");
    spec.stdout(Io::Piped);
    let started = Instant::now();
    let output = spawn_helper(None, Some(&tree), &spec)
        .expect("the helper starts")
        .wait_with_output(Duration::from_secs(20))
        .expect("it finishes");

    // A wait that followed the pipe would hold until the ping ended, 99 s from its start and
    // never before.
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the wait followed the pipe instead of the helper: {:?}",
        started.elapsed()
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "done");
}

#[test]
fn a_helper_past_its_limit_is_ended() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    // In a tree job so that the ping under the helper goes when the case does.
    let tree = Job::new().expect("a tree job");
    let started = Instant::now();
    let err = match spawn_helper(None, Some(&tree), &cmd("ping -n 60 127.0.0.1 >nul"))
        .expect("the helper starts")
        .wait_with_output(Duration::from_millis(300))
    {
        Ok(output) => panic!("a 60 s helper finished in 300 ms: {output:?}"),
        Err(err) => err,
    };
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    // A limit that left the helper running and waited on it would answer after its 59 s.
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the limit waited for the helper: {:?}",
        started.elapsed()
    );
}

/// A helper whose answer stops being wanted is ended then, not at its limit (L1FIX7 M5: an
/// overtaken keystroke's `es.exe` page).
#[test]
fn a_helper_whose_answer_is_not_wanted_any_more_is_ended() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let tree = Job::new().expect("a tree job");
    let started = Instant::now();
    let wanted_until = started + Duration::from_millis(200);
    let err = match spawn_helper(None, Some(&tree), &cmd("ping -n 60 127.0.0.1 >nul"))
        .expect("the helper starts")
        .wait_with_output_while(Duration::from_secs(60), &|| Instant::now() < wanted_until)
    {
        Ok(output) => panic!("a 60 s helper finished: {output:?}"),
        Err(err) => err,
    };
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the wait ran on after the answer stopped being wanted: {:?}",
        started.elapsed()
    );
}

/// A batch file that prints its arguments the way a script reads them.
fn echo_script(dir: &Path) -> PathBuf {
    let script = dir.join("echo-args.cmd");
    std::fs::write(&script, "@echo off\r\necho [%1] [%2] [%3] [%4]\r\n").expect("a script");
    script
}

#[test]
fn a_batch_helper_gets_the_arguments_std_would_give_it() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let temp = tempfile::tempdir().expect("a temporary folder");
    let script = echo_script(temp.path());
    let args = ["a b", "%PATH%", "x&calc&", "quote\"d"];

    let mut spec = Spec::new(&script);
    spec.args(args).creation_flags(CREATE_NO_WINDOW).stdout(Io::Piped);
    let ours = spawn_helper(None, None, &spec)
        .expect("a batch helper starts")
        .wait_with_output(Duration::from_secs(20))
        .expect("it finishes");

    // `spawn_person` is the standard library's own start.
    let std_said = spawn_person(&spec)
        .expect("std starts the same script")
        .wait_with_output()
        .expect("std runs it");

    assert_eq!(
        String::from_utf8_lossy(&ours.stdout),
        String::from_utf8_lossy(&std_said.stdout),
        "the batch arguments differ from the standard library's"
    );
    assert!(!String::from_utf8_lossy(&ours.stdout).contains(';'), "%PATH% was expanded");
}

#[test]
fn a_batch_command_line_is_the_standard_librarys() {
    let script: Vec<u16> = r"C:\tools\run.cmd".encode_utf16().chain([0]).collect();
    let line = make_bat_command_line(&script, &[OsString::from("100%"), OsString::from("")])
        .expect("a command line");
    assert_eq!(
        String::from_utf16_lossy(&line),
        r#"cmd.exe /e:ON /v:OFF /d /c ""C:\tools\run.cmd" "100%%cd:~,%" """"#
    );
    assert!(make_bat_command_line(&script, &[OsString::from("a\nb")]).is_err());
    assert!(has_bat_extension(&"x.BAT".encode_utf16().collect::<Vec<_>>()));
    assert!(has_bat_extension(&"x.Cmd".encode_utf16().collect::<Vec<_>>()));
    assert!(!has_bat_extension(&"x.exe".encode_utf16().collect::<Vec<_>>()));
}

#[test]
fn a_bare_name_is_searched_in_the_standard_order_and_never_in_the_current_folder() {
    let looked = std::sync::Mutex::new(Vec::new());
    let exists = |path: &Path| {
        looked.lock().unwrap().push(path.to_path_buf());
        None
    };
    let found = resolve_exe(
        std::ffi::OsStr::new("npx"),
        Some(OsString::from(r"C:\parent")),
        Some(std::ffi::OsStr::new(r"C:\child")),
        Some(Path::new(r"C:\app")),
        exists,
    );
    assert_eq!(found.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    let looked = looked.into_inner().unwrap();
    assert_eq!(looked.first(), Some(&PathBuf::from(r"C:\child\npx.exe")));
    assert_eq!(looked.get(1), Some(&PathBuf::from(r"C:\app\npx.exe")));
    assert_eq!(looked.last(), Some(&PathBuf::from(r"C:\parent\npx.exe")));
    let cwd = std::env::current_dir().expect("a current folder");
    assert!(
        !looked.iter().any(|p| p.parent() == Some(cwd.as_path())),
        "the current folder was searched: {looked:?}"
    );
}

#[test]
fn an_async_helper_streams_and_is_awaited_without_a_thread() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let session = SessionJob::create(&crate::support::unique("session")).expect("a session job");
        let mut spec = Spec::new("findstr.exe");
        spec.args(["/r", "^"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Io::Piped)
            .stdout(Io::Piped);
        let mut helper = spawn_helper_async(Some(&session), None, &spec).expect("it starts");
        assert!(in_job(helper.as_raw_handle(), session.as_raw_handle()));

        let mut stdin = helper.stdin.take().expect("stdin was piped");
        stdin.write_all(b"one\r\ntwo\r\n").await.expect("written");
        drop(stdin);

        let mut said = String::new();
        helper
            .stdout
            .take()
            .expect("stdout was piped")
            .read_to_string(&mut said)
            .await
            .expect("read to the end");
        let exit = tokio::time::timeout(Duration::from_secs(10), helper.wait())
            .await
            .expect("the exit arrived")
            .expect("an exit code");

        assert_eq!(said, "one\r\ntwo\r\n");
        assert!(exit.success());
    });
}

#[test]
fn an_async_helper_dropped_with_kill_on_drop_ends() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let tree = Job::new().expect("a tree job");
    let pid = runtime.block_on(async {
        let mut spec = cmd("ping -n 30 127.0.0.1 >nul");
        spec.kill_on_drop(true);
        let helper = spawn_helper_async(None, Some(&tree), &spec).expect("it starts");
        helper.id()
    });

    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: a pid and a synchronise-only right.
    let opened = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) };
    if let Ok(handle) = opened {
        // SAFETY: the handle just opened.
        let ended = unsafe { WaitForSingleObject(handle, 5_000) };
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        assert_eq!(ended, windows::Win32::Foundation::WAIT_OBJECT_0, "the dropped helper lived on");
    }
}

/// A raw argument reaches the program as written, from a helper and from a
/// launch for the person alike; a batch file refuses one.
#[test]
fn a_raw_argument_reaches_the_program_as_written() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let mut spec = Spec::new("cmd.exe");
    spec.raw_arg(r#"/d /c echo "two words"&echo second"#)
        .stdout(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);
    let lines = |bytes: &[u8]| -> Vec<String> {
        String::from_utf8_lossy(bytes)
            .lines()
            .map(|line| line.trim().to_string())
            .collect()
    };
    let wanted = vec!["\"two words\"".to_string(), "second".to_string()];

    let helper = spawn_helper(None, None, &spec)
        .expect("the helper starts")
        .wait_with_output(Duration::from_secs(10))
        .expect("it answers");
    assert_eq!(lines(&helper.stdout), wanted, "the helper's command line was rewritten");

    let person = spawn_person(&spec)
        .expect("std starts it")
        .wait_with_output()
        .expect("it answers");
    assert_eq!(lines(&person.stdout), wanted, "the person's command line was rewritten");

    let folder = tempfile::tempdir().expect("a folder");
    let script = folder.path().join("raw.cmd");
    std::fs::write(&script, "@echo off\r\n").expect("a batch file");
    let mut batch = Spec::new(&script);
    batch.raw_arg("anything");
    assert!(
        spawn_helper(None, None, &batch).is_err(),
        "a batch file took a raw argument its escaping cannot cover"
    );
}

/// Names the file the next case's child writes what its three streams are to.
const CHILD_CONSOLE: &str = "FLASHRAIL_TEST_CONSOLE_STREAMS";

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
    fn GetConsoleMode(handle: *mut std::ffi::c_void, mode: *mut u32) -> i32;
}

/// Run only by the next case: writes whether each of its own standard streams is a console.
#[test]
#[ignore]
fn child_reporting_its_streams() {
    let Ok(out) = std::env::var(CHILD_CONSOLE) else {
        return;
    };
    // STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE.
    let report: Vec<String> = [-10i32, -11, -12]
        .into_iter()
        .map(|which| {
            let mut mode = 0u32;
            // SAFETY: the process's own standard handle, and one out-parameter.
            let console =
                unsafe { GetConsoleMode(GetStdHandle(which as u32), &mut mode) } != 0;
            console.to_string()
        })
        .collect();
    std::fs::write(out, report.join(" ")).expect("the report is written");
}

/// `Io::Console` gives the program the console's own streams: with no stream of ours handed
/// over, all three of the child's are a console's, where handing over the null device (what
/// `Io::Null` does) leaves none. The start sets no `STARTF_USESTDHANDLES` for it.
#[test]
fn a_console_start_gives_the_program_the_consoles_own_streams() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let folder = tempfile::tempdir().expect("a folder");
    let report = folder.path().join("streams.txt");

    let child = |io: Io| {
        let mut spec = Spec::new(std::env::current_exe().expect("this test binary"));
        spec.args([
            "helper::child_reporting_its_streams",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_CONSOLE, &report)
        // A console of the child's own that no window shows: the flag the product's start sets
        // is checked where the spec is built.
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(io)
        .stdout(io)
        .stderr(io);
        let _ = std::fs::remove_file(&report);
        let mut helper = spawn_helper(None, None, &spec).expect("the child starts");
        helper.wait().expect("the child ends");
        std::fs::read_to_string(&report).expect("the child wrote its report")
    };

    assert_eq!(child(Io::Console), "true true true", "a console's streams are the child's own");
    assert_eq!(child(Io::Null), "false false false", "the null device is not a console");

    // All three or none: one of them a console is refused, and so is the standard library's start.
    let mut mixed = Spec::new("cmd.exe");
    mixed.stdin(Io::Console);
    assert!(spawn_helper(None, None, &mixed).is_err(), "one console stream among others");
    let mut whole = Spec::new("cmd.exe");
    whole.stdin(Io::Console).stdout(Io::Console).stderr(Io::Console);
    assert!(spawn_person(&whole).is_err(), "std cannot start a console program as asked");
}
