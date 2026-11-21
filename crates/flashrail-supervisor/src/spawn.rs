//! One app process and its session job.
//!
//! Every spawn gets a new job, named `{id}-sij-<supervisor pid>-<random>` with a DACL for the
//! current user only, kill-on-close and silent breakaway. The app is created inside it by the
//! job list attribute, with a handle list naming only its two pipe ends and the job. After the
//! app exits, the job is tied to the supervisor's one completion port under the generation's
//! number, `TerminateJobObject`, then the port's `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO` (5 s) unless
//! the job is already empty, then one count read. Tied only then, so the helpers an app starts
//! and ends leave no packets queued for its whole life. A completion port is not a waitable
//! object, so a short-lived thread reads it and sets an event the main thread's pumping wait
//! includes.

use std::collections::hash_map::RandomState;
use std::ffi::c_void;
use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use flashrail_supervisor::frames::Frame;
use flashrail_supervisor::{app_program, command_line, flags, hresult, AppPid, BUILD, JOB_ZERO_BOUND};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::System::JobObjects::{
    CreateJobObjectW, JobObjectAssociateCompletionPortInformation,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
};
use windows::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED};

/// `winnt.h`'s `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO` (the `windows` crate has it only under
/// `Win32_System_SystemServices`).
const JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO: u32 = 4;
use windows::Win32::System::Threading::{
    CreateEventW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
    GetCurrentProcessId, InitializeProcThreadAttributeList, OpenProcessToken, SetEvent,
    UpdateProcThreadAttribute, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    STARTUPINFOEXW, STARTUPINFOW,
};

use crate::log;
use crate::pipes::{self, Threads};
use crate::state::{lock, sup};
use crate::sys::{wait_pumping, Wake, H};

/// Which flag the app is started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The first app, or a fresh app for forwards left at a quit: no flag.
    Plain,
    /// After 75 or a restart wish.
    Restarted,
    /// After an abnormal exit, counted.
    AfterCrash,
}

/// The running app of one generation.
pub struct Running {
    pub gen: u32,
    pub pid: u32,
    pub process: H,
    pub job: H,
    pub started: Instant,
    pub threads: Threads,
}

static PORT: OnceLock<H> = OnceLock::new();

/// The one completion port every session job reports to.
fn port() -> HANDLE {
    PORT.get_or_init(|| {
        unsafe { CreateIoCompletionPort(HANDLE(-1isize as *mut c_void), None, 0, 1) }
            .map(H::of)
            .unwrap_or(H(0))
    })
    .get()
}

/// `{id}-sij-<pid>-<16 hex digits>`; the random part comes from std's `RandomState`, which reads
/// `ProcessPrng` in `bcryptprimitives`, so nothing loads `bcrypt`.
fn job_name(gen: u32) -> String {
    let mut h = RandomState::new().build_hasher();
    h.write_u32(gen);
    format!(
        "{}{}-{:016x}",
        sup().ident.session_job_prefix(),
        unsafe { GetCurrentProcessId() },
        h.finish()
    )
}

/// The current user's SID as text, for the job's DACL.
fn user_sid() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        let mut buf = vec![0u8; size as usize];
        let got = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            size,
            &mut size,
        );
        H::of(token).close();
        got.ok()?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).ok()?;
        let s = text.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(text.0.cast())));
        s
    }
}

/// A new session job for generation `gen`.
pub fn create_job(gen: u32) -> windows::core::Result<(H, String)> {
    let name = job_name(gen);
    let sid = user_sid().ok_or_else(windows::core::Error::from_thread)?;
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(format!("D:P(A;;GA;;;{sid})")),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: true.into(),
        };
        let job = CreateJobObjectW(Some(&sa), &HSTRING::from(name.as_str()));
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        let job = job?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if let Err(e) = set {
            H::of(job).close();
            return Err(e);
        }
        // The port is tied to the job only in `end_job`; it is made here so a port that cannot be
        // made fails the spawn, not the end.
        if port().is_invalid() {
            let e = windows::core::Error::from_thread();
            H::of(job).close();
            return Err(e);
        }
        Ok((H::of(job), name))
    }
}

/// Ties job `gen` to the port. Done only when the job is ended: while a job is tied, every
/// process that enters or leaves it queues a packet that holds kernel memory until it is read,
/// and nothing reads the port while the app runs.
fn tie_to_port(job: &H, gen: u32) -> windows::core::Result<()> {
    let assoc = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
        CompletionKey: gen as usize as *mut c_void,
        CompletionPort: port(),
    };
    unsafe {
        SetInformationJobObject(
            job.get(),
            JobObjectAssociateCompletionPortInformation,
            &assoc as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
        )
    }
}

fn active_processes(job: &H) -> u32 {
    let mut acc = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    unsafe {
        let _ = QueryInformationJobObject(
            Some(job.get()),
            JobObjectBasicAccountingInformation,
            &mut acc as *mut _ as *mut c_void,
            std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
            None,
        );
    }
    acc.ActiveProcesses
}

/// Creates the app of generation `gen` inside its new session job, then writes `Hello` and the
/// queue through a new `relay`. A failure is returned as text and spawns nothing.
pub fn spawn_app(
    gen: u32,
    kind: Kind,
    forwards_enabled: bool,
    previous_exit: Option<String>,
) -> Result<Running, String> {
    let (job, job_name) = create_job(gen)
        .map_err(|e| format!("the session job could not be created: {}", hresult(&e)))?;
    let pair = match pipes::create() {
        Ok(p) => p,
        Err(e) => {
            job.close();
            return Err(format!("the pipes could not be created: {}", hresult(&e)));
        }
    };
    let mut args = vec![
        flags::APP.to_string(),
        (pair.app_in.0 as usize).to_string(),
        (pair.app_out.0 as usize).to_string(),
        (job.0 as usize).to_string(),
    ];
    match kind {
        Kind::Plain => {}
        Kind::Restarted => args.push(flags::RESTARTED.to_string()),
        Kind::AfterCrash => args.push(flags::RESTARTED_AFTER_CRASH.to_string()),
    }
    let program = app_program();
    let line = command_line(&program, &args);
    // A handle named twice in the list is refused, so the list names each once.
    let mut inherit = vec![pair.app_in.get()];
    if pair.app_out != pair.app_in {
        inherit.push(pair.app_out.get());
    }
    inherit.push(job.get());
    let created = unsafe { create_in_job(&program, &line, &inherit, job.get()) };
    pair.app_in.close();
    if pair.app_out != pair.app_in {
        pair.app_out.close();
    }
    let pi = match created {
        Ok(pi) => pi,
        Err(e) => {
            pair.forward_write.close();
            pair.ack_read.close();
            job.close();
            return Err(format!(
                "CreateProcessW of {} failed: {}",
                program.display(),
                hresult(&e)
            ));
        }
    };
    let started = Instant::now();
    H::of(pi.hThread).close();
    let hands = {
        let mut st = lock();
        st.gen = flashrail_supervisor::decide::Generation::new(gen, pi.dwProcessId, job_name.clone());
        st.queue.hands_the_foreground()
    };
    // The launches waiting for this app (the first one, or those left by the last) reach it
    // before any later forward could hand it the right.
    if hands {
        crate::foreground::grant(Some(pi.dwProcessId), &format!("gen={gen}"));
    }
    let hello = Frame::Hello {
        build: BUILD.to_string(),
        identity: sup().ident.id.clone(),
        forwards_enabled,
        previous_exit,
        session_job: job_name.clone(),
    };
    let threads = match pipes::start(gen, pair.forward_write, pair.ack_read, hello) {
        Ok(t) => t,
        Err((e, partial)) => {
            unsafe {
                let _ = TerminateJobObject(job.get(), 1);
            }
            if let Some(partial) = partial {
                partial.finish(gen);
            }
            H::of(pi.hProcess).close();
            job.close();
            return Err(format!("the pipe threads could not start: {e}"));
        }
    };
    log::line(&format!(
        "gen={gen}: spawned app pid={} kind={kind:?} job={job_name}",
        pi.dwProcessId
    ));
    Ok(Running {
        gen,
        pid: pi.dwProcessId,
        process: H::of(pi.hProcess),
        job,
        started,
        threads,
    })
}

/// `CreateProcessW` with `STARTUPINFOEXW`: the handle list `inherit` and the job list `[job]`.
unsafe fn create_in_job(
    program: &std::path::Path,
    line: &str,
    inherit: &[HANDLE],
    job: HANDLE,
) -> windows::core::Result<PROCESS_INFORMATION> {
    let mut size = 0usize;
    let _ = InitializeProcThreadAttributeList(None, 2, None, &mut size);
    let mut buf = vec![0u8; size];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr().cast());
    InitializeProcThreadAttributeList(Some(list), 2, None, &mut size)?;
    let jobs = [job];
    let r = (|| -> windows::core::Result<PROCESS_INFORMATION> {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(inherit.as_ptr().cast()),
            std::mem::size_of_val(inherit),
            None,
            None,
        )?;
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            Some(jobs.as_ptr().cast()),
            std::mem::size_of_val(&jobs),
            None,
            None,
        )?;
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = list;
        let mut wide: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessW(
            &HSTRING::from(program.as_os_str()),
            Some(PWSTR(wide.as_mut_ptr())),
            None,
            None,
            true,
            EXTENDED_STARTUPINFO_PRESENT,
            None,
            PCWSTR::null(),
            &si as *const STARTUPINFOEXW as *const STARTUPINFOW,
            &mut pi,
        )?;
        Ok(pi)
    })();
    DeleteProcThreadAttributeList(list);
    r
}

/// Ties job `gen` to the port, ends it, and waits for its active count to reach 0 through the
/// port alone: no polling. A job already empty once tied is not waited for: the count reached 0
/// before the tie, so no packet says so. A timeout is logged and the next step goes ahead: a
/// process `TerminateJobObject` ended runs no more user code.
pub fn end_job(job: H, gen: u32, pid: u32) {
    let t = Instant::now();
    let tied = tie_to_port(&job, gen);
    unsafe {
        let _ = TerminateJobObject(job.get(), 1);
    }
    let (reached, packets) = match tied {
        Err(e) => {
            log::line(&format!(
                "gen={gen}: the job could not be tied to the port ({}): its end is not waited for",
                hresult(&e)
            ));
            (false, 0)
        }
        Ok(()) if active_processes(&job) == 0 => (true, 0),
        Ok(()) => wait_for_zero(gen),
    };
    // Whatever else is queued (a zero that came after the tie, the exits of the end) is read now,
    // so nothing stays on the port between apps.
    let packets = packets + drain_port();
    log::line(&format!(
        "gen={gen}: job zero reached={reached} active={} after {} ms, {packets} port packets read",
        active_processes(&job),
        t.elapsed().as_millis()
    ));
    job.close();
    // `app.pid` is deleted once that app's job is empty, and only if it is that app's.
    let path = sup().ident.app_pid_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if AppPid::parse(&text).is_some_and(|p| p.pid == pid) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Reads every packet already queued on the port, without waiting; how many.
fn drain_port() -> usize {
    let mut packets = 0;
    loop {
        let (mut msg, mut key, mut ov) = (0u32, 0usize, std::ptr::null_mut::<OVERLAPPED>());
        let ok = unsafe { GetQueuedCompletionStatus(port(), &mut msg, &mut key, &mut ov, 0) };
        if ok.is_err() {
            return packets;
        }
        packets += 1;
    }
}

/// Reads the port until job `gen`'s `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO` (bounded). A completion
/// port is not waitable, so a short-lived thread reads it and sets an event the main thread's
/// pumping wait includes. Whether it came, and how many packets were read.
fn wait_for_zero(gen: u32) -> (bool, usize) {
    let zero = unsafe { CreateEventW(None, true, false, None) }
        .map(H::of)
        .unwrap_or(H(0));
    let port = H::of(port());
    let waiter = std::thread::Builder::new()
        .name("job-zero".into())
        .spawn(move || {
            let deadline = Instant::now() + JOB_ZERO_BOUND;
            let mut packets = 0usize;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return packets;
                }
                let (mut msg, mut key, mut ov) = (0u32, 0usize, std::ptr::null_mut::<OVERLAPPED>());
                let ok = unsafe {
                    GetQueuedCompletionStatus(
                        port.get(),
                        &mut msg,
                        &mut key,
                        &mut ov,
                        left.as_millis() as u32,
                    )
                };
                if ok.is_err() {
                    return packets;
                }
                packets += 1;
                if key == gen as usize && msg == JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO {
                    unsafe {
                        let _ = SetEvent(zero.get());
                    }
                    return packets;
                }
            }
        });
    let (reached, packets) = match waiter {
        Ok(handle) => {
            let woke = wait_pumping(
                &[zero.get()],
                Some(JOB_ZERO_BOUND + Duration::from_millis(500)),
                false,
            );
            let packets = handle.join().unwrap_or(0);
            (woke == Wake::Handle(0), packets)
        }
        Err(_) => (false, 0),
    };
    zero.close();
    (reached, packets)
}
