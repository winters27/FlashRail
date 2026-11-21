//! `flashrail.exe --mcp`, step 0: start `flashrail-app.exe --mcp` with this process's three
//! standard handles inherited and nothing else, wait, and exit with its code. No mutex, no window,
//! no log (stderr only). The child runs in a kill-on-close job with no breakaway that only this
//! process holds, so a client that kills the supervisor ends the bridge too.

use std::ffi::c_void;

use flashrail_supervisor::{app_program, command_line, flags, self_exit};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
use windows::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::JobObjects::{
    CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, STARTUPINFOW,
};

use crate::sys::H;

pub fn run(rest: &[String]) -> ! {
    match unsafe { start(rest) } {
        Ok(code) => self_exit(code),
        Err(e) => {
            eprintln!(
                "flashrail: --mcp could not start the app: {}",
                flashrail_supervisor::hresult(&e)
            );
            self_exit(1)
        }
    }
}

/// An inheritable copy of a standard handle, or `None` when there is none.
unsafe fn inheritable(which: windows::Win32::System::Console::STD_HANDLE) -> Option<HANDLE> {
    let h = GetStdHandle(which).ok()?;
    if h.is_invalid() || h.0.is_null() {
        return None;
    }
    let mut dup = HANDLE::default();
    DuplicateHandle(
        GetCurrentProcess(),
        h,
        GetCurrentProcess(),
        &mut dup,
        0,
        true,
        DUPLICATE_SAME_ACCESS,
    )
    .ok()?;
    Some(dup)
}

unsafe fn start(rest: &[String]) -> windows::core::Result<u32> {
    let job = CreateJobObjectW(None, PCWSTR::null())?;
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        &info as *const _ as *const c_void,
        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    )?;
    let stdin = inheritable(STD_INPUT_HANDLE);
    let stdout = inheritable(STD_OUTPUT_HANDLE);
    let stderr = inheritable(STD_ERROR_HANDLE);
    let inherit: Vec<HANDLE> = [stdin, stdout, stderr].into_iter().flatten().collect();
    let mut args = vec![flags::MCP.to_string()];
    args.extend(rest.iter().cloned());
    let program = app_program();
    let mut wide: Vec<u16> = command_line(&program, &args)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // An empty handle list is refused (error 24): with no standard handles, inherit nothing.
    let count = if inherit.is_empty() { 1 } else { 2 };
    let mut size = 0usize;
    let _ = InitializeProcThreadAttributeList(None, count, None, &mut size);
    let mut buf = vec![0u8; size];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr().cast());
    InitializeProcThreadAttributeList(Some(list), count, None, &mut size)?;
    let jobs = [job];
    let mut si = STARTUPINFOEXW::default();
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.lpAttributeList = list;
    let r = (|| -> windows::core::Result<PROCESS_INFORMATION> {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            Some(jobs.as_ptr().cast()),
            std::mem::size_of_val(&jobs),
            None,
            None,
        )?;
        if !inherit.is_empty() {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                Some(inherit.as_ptr().cast()),
                std::mem::size_of_val(inherit.as_slice()),
                None,
                None,
            )?;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = stdin.unwrap_or_default();
            si.StartupInfo.hStdOutput = stdout.unwrap_or_default();
            si.StartupInfo.hStdError = stderr.unwrap_or_default();
        }
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessW(
            &HSTRING::from(program.as_os_str()),
            Some(PWSTR(wide.as_mut_ptr())),
            None,
            None,
            !inherit.is_empty(),
            EXTENDED_STARTUPINFO_PRESENT,
            None,
            PCWSTR::null(),
            &si as *const STARTUPINFOEXW as *const STARTUPINFOW,
            &mut pi,
        )?;
        Ok(pi)
    })();
    DeleteProcThreadAttributeList(list);
    for h in &inherit {
        H::of(*h).close();
    }
    let pi = r?;
    H::of(pi.hThread).close();
    WaitForSingleObject(pi.hProcess, INFINITE);
    let mut code = 1u32;
    let _ = GetExitCodeProcess(pi.hProcess, &mut code);
    Ok(code)
}
