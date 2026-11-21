//! The app's own claim: the `{id}-app` mutex held for the app's whole life,
//! and `app.pid`, which says which process holds it.
//!
//! A supervisor that starts while an app from before is still running waits
//! on the mutex, and, past the quit bound, ends that app only if `app.pid`
//! still names it, so the file is written whole: to a temporary file first,
//! then renamed over the old one.

use flashrail_supervisor::{AppPid, Identity};
use windows::core::HSTRING;
use windows::Win32::Foundation::{HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetProcessTimes, WaitForSingleObject,
};

/// The mutex, held until the process ends. Never released by hand: the
/// process ending releases it, after everything else is done.
pub struct AppClaim {
    _mutex: HANDLE,
}

// SAFETY: a mutex handle owned by this process; nothing calls through it.
unsafe impl Send for AppClaim {}
unsafe impl Sync for AppClaim {}

/// Takes `{id}-app`, or says it is held: another app of this Flashrail still runs.
pub fn claim(identity: &Identity) -> Result<AppClaim, String> {
    let name = HSTRING::from(identity.app_mutex_name());
    // SAFETY: a named mutex this process opens; the handle lives in the claim.
    let mutex = unsafe { CreateMutexW(None, false, &name) }
        .map_err(|e| format!("the app mutex could not be made: {e}"))?;
    // SAFETY: a wait of no time on a handle this process holds.
    let wait = unsafe { WaitForSingleObject(mutex, 0) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        Ok(AppClaim { _mutex: mutex })
    } else {
        Err(format!(
            "{} is held by another app",
            identity.app_mutex_name()
        ))
    }
}

/// This process's creation time, as `app.pid` records it.
fn created() -> u64 {
    use windows::Win32::Foundation::FILETIME;
    let (mut c, mut e, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: four locals the call writes into, for this process.
    let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64
}

/// The record for this process in the session job `job`.
pub fn record(job: &str) -> AppPid {
    AppPid {
        pid: std::process::id(),
        created: created(),
        job: job.to_string(),
    }
}

/// Writes `app.pid` whole: a temporary file, then a rename over the old one.
pub fn write_pid(identity: &Identity, job: &str) -> std::io::Result<()> {
    let path = identity.app_pid_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, record(job).to_line())?;
    std::fs::rename(&temporary, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(name: &str) -> Identity {
        let data_dir = std::env::temp_dir()
            .join("flashrail-claim-cases")
            .join(format!("{name}-{}", std::process::id()));
        Identity {
            install: flashrail_supervisor::Install::Development,
            id: format!("app.winters.flashrail.test-claim-{name}-{}", std::process::id()),
            data_dir,
            test_instance: true,
        }
    }

    #[test]
    fn the_record_names_this_process_and_its_job() {
        let one = record("job-1");
        assert_eq!(one.pid, std::process::id());
        assert!(one.created > 0);
        assert_eq!(AppPid::parse(&one.to_line()), Some(one));
    }

    #[test]
    fn app_pid_is_written_whole_with_no_temporary_left() {
        let me = identity("pid");
        write_pid(&me, "job-2").expect("written");
        let text = std::fs::read_to_string(me.app_pid_path()).expect("read");
        assert_eq!(
            AppPid::parse(&text).map(|r| r.job),
            Some("job-2".to_string())
        );
        assert!(!me.app_pid_path().with_extension("tmp").exists());
        let _ = std::fs::remove_dir_all(&me.data_dir);
    }

    #[test]
    fn a_second_claim_from_another_thread_is_refused_while_the_first_holds() {
        let me = identity("mutex");
        let _first = claim(&me).expect("the first claim");
        let other = me.clone();
        let second = std::thread::spawn(move || claim(&other).map(|_| ()))
            .join()
            .expect("the thread");
        assert!(second.is_err(), "two apps held the app mutex");
    }
}
