//! `autostart`: only the installed Flashrail writes the login entry, and a Task Manager disable is the person's.

use std::path::Path;

use flashrail_core::autostart::{apply_for, read, Applied, Asked, Login, APPROVED_ON};
use flashrail_core::paths::Install;
use flashrail_core::platform::{FakePlatform, PlatformCall, RunEntry};

const PROGRAM: &str = r"C:\Program Files\Flashrail\flashrail.exe";
const QUOTED: &str = r#""C:\Program Files\Flashrail\flashrail.exe""#;
/// What Task Manager writes when somebody disables the entry: 3, then the time.
const DISABLED: [u8; 12] = [3, 0, 0, 0, 0x10, 0x2f, 0x51, 0x7a, 0x9c, 0x58, 0xdb, 0x01];

fn holding(command: Option<&str>, approved: Option<&[u8]>) -> FakePlatform {
    let platform = FakePlatform::new();
    platform.set_run_entry(RunEntry {
        command: command.map(str::to_string),
        approved: approved.map(<[u8]>::to_vec),
    });
    platform
}

/// What the entry says: v0.4.8's unquoted value and Flashrail's quoted one both start this program.
#[test]
fn reads() {
    let program = Path::new(PROGRAM);
    let entry = |command: Option<&str>, approved: Option<&[u8]>| RunEntry {
        command: command.map(str::to_string),
        approved: approved.map(<[u8]>::to_vec),
    };

    assert_eq!(read(&entry(None, None), program), Login::Off);
    assert_eq!(read(&entry(Some(QUOTED), None), program), Login::On);
    assert_eq!(
        read(&entry(Some(r"c:\program files\flashrail\FLASHRAIL.EXE "), Some(&APPROVED_ON)), program),
        Login::On,
        "v0.4.8 wrote the path unquoted, with a trailing space, and Windows ignores case"
    );
    assert_eq!(
        read(&entry(Some(QUOTED), Some(&DISABLED)), program),
        Login::DisabledByTaskManager
    );
    let app = concat!(r#""C:\Program Files\Flashrail\flashrail"#, "-app.exe\"");
    assert_eq!(
        read(&entry(Some(app), None), program),
        Login::Stale(app.to_string()),
        "the app without its supervisor is not this program"
    );
}

/// A development build and the developer's install copy read the entry and never write it.
#[test]
fn not_owned() {
    for install in [Install::Development, Install::DevInstall] {
        let platform = holding(Some(r"C:\Old\flashrail.exe"), None);
        assert_eq!(
            apply_for(&platform, install, Path::new(PROGRAM), true, Asked::BySetting),
            Ok(Applied::NotOwned(Login::Stale(r"C:\Old\flashrail.exe".into())))
        );
        assert_eq!(platform.calls(), vec![], "{install:?} wrote to the login entry");
    }
}

/// The installed Flashrail writes the entry quoted, and Task Manager's bytes only where there are none.
#[test]
fn apply() {
    let program = Path::new(PROGRAM);

    let fresh = holding(None, None);
    assert_eq!(
        apply_for(&fresh, Install::Shipped, program, true, Asked::AtStart),
        Ok(Applied::Wrote(Login::On))
    );
    assert_eq!(
        fresh.calls(),
        vec![
            PlatformCall::WriteRunCommand(Some(QUOTED.into())),
            PlatformCall::WriteRunApproved(APPROVED_ON.to_vec())
        ]
    );

    let old = holding(Some(r"C:\Program Files\Flashrail\flashrail.exe "), Some(&APPROVED_ON));
    assert_eq!(
        apply_for(&old, Install::Shipped, program, true, Asked::AtStart),
        Ok(Applied::Wrote(Login::On))
    );
    assert_eq!(
        old.calls(),
        vec![PlatformCall::WriteRunCommand(Some(QUOTED.into()))],
        "v0.4.8's unquoted value is rewritten quoted, and its approval kept"
    );

    let set = holding(Some(QUOTED), Some(&APPROVED_ON));
    assert_eq!(
        apply_for(&set, Install::Shipped, program, true, Asked::AtStart),
        Ok(Applied::Unchanged(Login::On))
    );
    assert_eq!(set.calls(), vec![]);

    let off = holding(Some(QUOTED), Some(&APPROVED_ON));
    assert_eq!(
        apply_for(&off, Install::Shipped, program, false, Asked::BySetting),
        Ok(Applied::Wrote(Login::Off))
    );
    assert_eq!(off.calls(), vec![PlatformCall::WriteRunCommand(None)]);
}

/// A Task Manager disable survives every start, and only switching the setting on lifts it.
#[test]
fn task_manager() {
    let program = Path::new(PROGRAM);

    let started = holding(Some(QUOTED), Some(&DISABLED));
    assert_eq!(
        apply_for(&started, Install::Shipped, program, true, Asked::AtStart),
        Ok(Applied::Unchanged(Login::DisabledByTaskManager))
    );
    assert_eq!(started.calls(), vec![]);

    let switched = holding(Some(QUOTED), Some(&DISABLED));
    assert_eq!(
        apply_for(&switched, Install::Shipped, program, true, Asked::BySetting),
        Ok(Applied::Wrote(Login::On))
    );
    assert_eq!(
        switched.calls(),
        vec![PlatformCall::WriteRunApproved(APPROVED_ON.to_vec())]
    );
}

/// The registry half, under a key of this case's own, never under `Run`, removed after.
#[test]
fn registry() {
    use flashrail_core::autostart::registry;
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};

    struct Removed(String);
    impl Drop for Removed {
        fn drop(&mut self) {
            // SAFETY: a live wide string naming this case's own key.
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.0.as_str()));
            }
        }
    }

    // One level under Software, so removing it leaves nothing behind.
    let root = format!(r"Software\Flashrail test autostart {}", std::process::id());
    let _removed = Removed(root.clone());
    let run = format!(r"{root}\Run");
    let approved = format!(r"{root}\StartupApproved");

    assert_eq!(
        registry::read(&run, &approved, "Flashrail"),
        Ok(RunEntry {
            command: None,
            approved: None
        })
    );
    registry::write_command(&run, "Flashrail", Some(QUOTED)).expect("the command is written");
    registry::write_approved(&approved, "Flashrail", &DISABLED).expect("the bytes are written");
    assert_eq!(
        registry::read(&run, &approved, "Flashrail"),
        Ok(RunEntry {
            command: Some(QUOTED.into()),
            approved: Some(DISABLED.to_vec())
        })
    );
    registry::write_command(&run, "Flashrail", None).expect("the command is removed");
    registry::write_command(&run, "Flashrail", None).expect("removing what is gone is no failure");
    assert_eq!(
        registry::read(&run, &approved, "Flashrail").map(|entry| entry.command),
        Ok(None)
    );
}
