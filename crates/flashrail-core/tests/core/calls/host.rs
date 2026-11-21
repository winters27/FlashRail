//! `host`: the extension host lets go of what nobody can see.

use flashrail_core::action::ActionCtx;
use flashrail_core::exthost::UiEvent;

use crate::support::{core_in, EndsHost};

/// Node is the runtime the repository ships, and with none shipped the one on the
/// `PATH`, found by running it once and then remembered.
#[test]
fn node() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let shipped = flashrail_core::paths::workspace_root()
        .join("resources")
        .join("node")
        .join("node.exe");
    assert_eq!(
        flashrail_core::host::node(built.core),
        Some(shipped),
        "a development core runs extensions on the runtime the repository fetched"
    );

    // Nothing shipped: the search runs `node --version`, once.
    let asked = std::sync::Mutex::new(Vec::new());
    let remembered = std::sync::Mutex::new(None);
    let start = |spec: &flashrail_core::helper::Spec| {
        asked.lock().unwrap().push(spec.program().to_os_string());
        built.core.spawn_helper(spec, None)
    };
    let found = flashrail_core::host::node_exe(&remembered, None, &start);
    let again = flashrail_core::host::node_exe(&remembered, None, &start);

    assert_eq!(found, Some(std::path::PathBuf::from("node")), "the PATH's Node answers");
    assert_eq!(again, found);
    assert_eq!(
        *asked.lock().unwrap(),
        vec![std::ffi::OsString::from("node")],
        "one process to find it, and none to be told it again"
    );
}

/// The extension host is a helper inside the session job, so it cannot outlive Flashrail.
#[test]
fn the_host_runs_in_the_session_job() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::IsProcessInJob;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let session = flashrail_core::job::SessionJob::create(&crate::support::unique("host-session"))
        .expect("a session job");
    let job = HANDLE(session.as_raw_handle());
    assert!(core.set_session_job(session).is_ok());

    crate::support::within(
        core,
        "the command to open",
        flashrail_core::actions::open_extension_command(
            &ActionCtx::new(core),
            &crate::support::fixture_command("list-command.js", "fixture"),
            "Fixture",
            None,
        ),
    )
    .expect("the command opens");
    let _ends = EndsHost(core);
    let host = crate::support::within(core, "the host", flashrail_core::host::running_host(&core.host))
        .expect("the host is running");
    let pid = host.child_id().expect("the host has a process id");

    let mut inside = windows::core::BOOL(0);
    // SAFETY: a process handle opened and closed here, a job handle the core
    // holds for the life of the process, and one out-parameter.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .expect("the host process opens");
        IsProcessInJob(process, Some(job), &mut inside).expect("IsProcessInJob answers");
        let _ = CloseHandle(process);
    }
    assert!(inside.as_bool(), "the extension host started outside the session job");
}

/// A launcher put away for good closes every loaded view, and says so before the view is gone.
#[test]
fn release_views() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // Nothing running: nothing to let go of, and it returns at once.
    let (_s, events) = crate::support::extension_ui(core);
    flashrail_core::host::release_views(core);
    assert!(events.try_recv().is_err(), "a closing was said with no host running");

    let opened = core
        .threads
        .handle()
        .block_on(flashrail_core::actions::open_extension_command(
            &ActionCtx::new(core),
            &crate::support::fixture_command("list-command.js", "fixture"),
            "Fixture",
            None,
        ))
        .expect("the command opens");
    let _ends = EndsHost(core);
    let session = opened.session.expect("a running command");

    flashrail_core::host::release_views(core);

    let closed = crate::support::next_ui(&events, "the view being closed", |event| match event {
        UiEvent::Closed { session, reason } => Some((session.clone(), reason.clone())),
        _ => None,
    });
    assert_eq!(closed, (session.clone(), "the launcher was put away".to_string()));

    let host = core
        .threads
        .handle()
        .block_on(flashrail_core::host::running_host(&core.host))
        .expect("letting go of the views leaves the host running");
    assert!(host.view_session_ids().is_empty(), "the view was unloaded");
    assert_eq!(host.extension_of(&session), None);
}
