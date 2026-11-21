//! `system`: ending the session.

use flashrail_core::helper::Spec;
use flashrail_core::system::Power;

use crate::support::core_in;

/// Each way of ending the session is one request to Windows' own shutdown
/// command, named by its full path and opening no window; a refusal reads as
/// what the command printed, or as Windows refusing when it printed nothing.
///
/// The requests are read, never run: running one ends this session. The
/// answers come from stand-in commands in the case's folder.
#[test]
fn ask_windows() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let shutdown = format!(r"{root}\System32\shutdown.exe");
    for (power, arguments) in [
        (Power::SignOut, vec!["/l"]),
        (Power::Restart, vec!["/r", "/t", "0"]),
        (Power::Shutdown, vec!["/s", "/t", "0"]),
    ] {
        let request = power.ends_the_session().expect("a request to Windows");
        assert_eq!(request.program().to_string_lossy(), shutdown, "{power:?}");
        assert_eq!(
            request
                .arguments()
                .iter()
                .map(|one| one.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            arguments,
            "{power:?}"
        );
        assert_eq!(request.flags(), flashrail_core::helper::CREATE_NO_WINDOW, "{power:?}");
    }
    assert!(Power::Sleep.ends_the_session().is_none(), "a suspend asks no program");
    assert!(Power::Hibernate.ends_the_session().is_none());

    let stand_in = |name: &str, body: &str| {
        let path = temp.path().join(name);
        std::fs::write(&path, body).expect("a stand-in command");
        let mut request = Spec::new(&path);
        request.creation_flags(flashrail_core::helper::CREATE_NO_WINDOW);
        request
    };

    let refused = stand_in(
        "refuses.cmd",
        "@echo A system shutdown is already scheduled. 1>&2\r\n@exit /b 1190\r\n",
    );
    let ask = flashrail_core::system::ask_windows;
    assert_eq!(
        ask(built.core, &refused),
        Err("A system shutdown is already scheduled.".to_string()),
        "the reason is what the command said"
    );

    let silent = stand_in("silent.cmd", "@exit /b 5\r\n");
    assert_eq!(ask(built.core, &silent), Err("Windows refused.".to_string()));

    let accepted = stand_in("accepts.cmd", "@exit /b 0\r\n");
    assert_eq!(ask(built.core, &accepted), Ok(()));
}
