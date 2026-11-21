//! The orphan check: before its first spawn, with its window already up so
//! peers queue, the supervisor makes sure no app of a dead supervisor still runs, and that no helper
//! of that app outlives it.

use std::ffi::c_void;

use flashrail_supervisor::{app_program, final_path, normalise, AppPid};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::JobObjects::{
    JobObjectBasicAccountingInformation, OpenJobObjectW, QueryInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
};

/// The job access rights `winnt.h` defines and the `windows` crate does not.
const JOB_OBJECT_QUERY: u32 = 0x0004;
const JOB_OBJECT_TERMINATE: u32 = 0x0008;
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenMutexW, OpenProcess, QueryFullProcessImageNameW, ReleaseMutex,
    TerminateProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, SYNCHRONIZATION_ACCESS_RIGHTS, SYNCHRONIZATION_SYNCHRONIZE,
};

use crate::log;
use crate::state::sup;
use crate::sys::{wait_pumping, Wake, H};

/// `MUTEX_MODIFY_STATE`, needed for `ReleaseMutex`.
const MUTEX_MODIFY_STATE: u32 = 0x0001;

/// `Err` carries the stop reason: a held app mutex whose holder does not match `app.pid`.
pub fn check() -> Result<(), String> {
    let ident = &sup().ident;
    let record = std::fs::read_to_string(ident.app_pid_path())
        .ok()
        .and_then(|t| AppPid::parse(&t));
    // Open the old job first and hold it through the wait, so it cannot vanish with the old app's
    // handle table before it is ended.
    let old_job = record.as_ref().and_then(|r| {
        unsafe {
            OpenJobObjectW(
                JOB_OBJECT_TERMINATE | JOB_OBJECT_QUERY,
                false,
                &HSTRING::from(r.job.as_str()),
            )
        }
        .ok()
        .map(H::of)
    });
    let access = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE);
    let app_mutex = unsafe { OpenMutexW(access, false, &HSTRING::from(ident.app_mutex_name())) };
    if let Ok(m) = app_mutex {
        let m = H::of(m);
        log::line("orphan: an app mutex exists; waiting for its holder to quit");
        match wait_pumping(&[m.get()], Some(sup().th.quit_bound), false) {
            Wake::Handle(_) => {
                // Owned now: released at once, so the next app's claim finds it free.
                unsafe {
                    let _ = ReleaseMutex(m.get());
                }
                log::line("orphan: the old app is gone");
            }
            _ => {
                let ended = record.as_ref().is_some_and(end_matching_app);
                if !ended {
                    m.close();
                    if let Some(j) = old_job {
                        j.close();
                    }
                    return Err(format!(
                        "a process that is not the app named in app.pid holds {}",
                        ident.app_mutex_name()
                    ));
                }
                // The old app was ended: its mutex is abandoned, and nobody may keep owning it.
                if let Wake::Handle(_) = wait_pumping(&[m.get()], Some(sup().th.quit_bound), false)
                {
                    unsafe {
                        let _ = ReleaseMutex(m.get());
                    }
                }
            }
        }
        m.close();
    }
    if let Some(j) = old_job {
        end_old_job(j);
    }
    let _ = std::fs::remove_file(ident.app_pid_path());
    Ok(())
}

/// At the bound: the pid in `app.pid`, if its image is `flashrail-app.exe` beside this supervisor and its
/// creation time matches, is ended and waited for. False when nothing matched.
fn end_matching_app(record: &AppPid) -> bool {
    let want = normalise(&final_path(&app_program()).unwrap_or_else(app_program));
    unsafe {
        let Ok(h) = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            false,
            record.pid,
        ) else {
            return false;
        };
        let h = H::of(h);
        let mut buf = vec![0u16; 1024];
        let mut n = buf.len() as u32;
        let image = QueryFullProcessImageNameW(
            h.get(),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut n,
        )
        .ok()
        .map(|_| std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])));
        let image = image.map(|p| normalise(&final_path(&p).unwrap_or(p)));
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let created = GetProcessTimes(h.get(), &mut c, &mut e, &mut k, &mut u)
            .ok()
            .map(|_| ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64);
        if image.as_deref() != Some(want.as_str()) || created != Some(record.created) {
            log::line(&format!(
                "orphan: pid {} does not match app.pid (image {image:?}, created {created:?})",
                record.pid
            ));
            h.close();
            return false;
        }
        log::line(&format!(
            "orphan: the old app pid={} did not quit within the bound: ending it",
            record.pid
        ));
        let _ = TerminateProcess(h.get(), 1);
        let _ = wait_pumping(&[h.get()], Some(sup().th.quit_bound), false);
        h.close();
        true
    }
}

/// The old app's session job: ended, and its count confirmed 0 by 10 ms checks bounded at 2 s. Its
/// completion port belonged to the dead supervisor, so this one path checks.
fn end_old_job(job: H) {
    unsafe {
        let _ = TerminateJobObject(job.get(), 1);
    }
    let start = std::time::Instant::now();
    loop {
        let mut acc = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                Some(job.get()),
                JobObjectBasicAccountingInformation,
                &mut acc as *mut _ as *mut c_void,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        };
        if ok.is_err()
            || acc.ActiveProcesses == 0
            || start.elapsed() >= std::time::Duration::from_secs(2)
        {
            log::line(&format!(
                "orphan: the old session job ended, active={} after {} ms",
                acc.ActiveProcesses,
                start.elapsed().as_millis()
            ));
            break;
        }
        let _ = wait_pumping(&[], Some(std::time::Duration::from_millis(10)), false);
    }
    job.close();
}
