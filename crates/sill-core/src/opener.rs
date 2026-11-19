//! Opening an address or a path the way Windows would if somebody double-clicked it.
//!
//! What the real platform answers [`crate::platform::Platform::open`] with.
//! The brain never calls this directly: it calls the platform, so its tests
//! open nothing in the person's browser. Every target arrives checked by
//! [`crate::reach`], which is where the schemes that run are refused.

use crate::platform::PlatformError;

/// Opens `target` in whatever Windows has for it, or with the program `with` names.
///
/// With no program, the shell decides: an address goes to its protocol's
/// handler, a file to its default application, a folder to Explorer. With
/// one, the program is started with the target as its one argument, never
/// through the shell, so a target holding `&` or a space reaches it whole. A
/// bare program name (`chrome.exe`, `code`) is looked up where Windows records
/// installed programs, then on `PATH`.
pub fn open(target: &str, with: Option<&str>) -> Result<(), PlatformError> {
    match with.map(str::trim).filter(|program| !program.is_empty()) {
        Some(program) => {
            let program = program_path(program);
            crate::helper::spawn_person(crate::helper::Spec::person(&program).arg(target))
                .map(|_| ())
                .map_err(|err| PlatformError(format!("could not start {program}: {err}")))
        }
        None => shell_open(target),
    }
}

/// The program a name stands for: a path as it is, a bare name through App Paths.
fn program_path(program: &str) -> String {
    if program.contains(['\\', '/']) {
        return program.to_string();
    }
    let exe = if program.to_ascii_lowercase().ends_with(".exe") {
        program.to_string()
    } else {
        format!("{program}.exe")
    };
    crate::browsers::app_path(&exe)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.to_string())
}

/// Hands `target` to the shell's default verb.
#[cfg(windows)]
fn shell_open(target: &str) -> Result<(), PlatformError> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    // SAFETY: every pointer is a live wide string for the duration of the
    // call; a null owner window and a null verb are documented as allowed,
    // and the null verb is the shell's default for the target, as a
    // double-click would choose it. The process it may start inherits no
    // handle of Sill's.
    let answer = unsafe {
        ShellExecuteW(
            None,
            None,
            &HSTRING::from(target),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // Anything above 32 is success; the rest are the documented error codes.
    let code = answer.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(PlatformError(format!(
            "Windows could not open it ({})",
            shell_error(code)
        )))
    }
}

#[cfg(not(windows))]
fn shell_open(_target: &str) -> Result<(), PlatformError> {
    Err(PlatformError("there is no shell to open it with".to_string()))
}

/// What `ShellExecuteW`'s small numbers mean, in words a person can act on.
pub fn shell_error(code: isize) -> String {
    match code {
        0 | 8 => "out of memory".to_string(),
        2 => "the file was not found".to_string(),
        3 => "the path was not found".to_string(),
        5 => "access was denied".to_string(),
        26 => "a sharing violation".to_string(),
        27 | 31 => "nothing is set to open this kind of file".to_string(),
        32 => "a library it needs was not found".to_string(),
        other => format!("error {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shells_small_numbers_are_said_in_words() {
        assert_eq!(shell_error(2), "the file was not found");
        assert_eq!(shell_error(31), "nothing is set to open this kind of file");
        assert_eq!(shell_error(5), "access was denied");
        assert_eq!(shell_error(11), "error 11");
    }

    #[test]
    fn a_path_names_its_program_as_it_is() {
        assert_eq!(
            program_path(r"C:\Tools\viewer.exe"),
            r"C:\Tools\viewer.exe"
        );
        assert_eq!(program_path("tools/viewer"), "tools/viewer");
    }
}
