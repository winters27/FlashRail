//! What the app does when somebody starts it directly: it hands the launch to the supervisor
//! beside it. Only the supervisor is Flashrail's program to the outside; the app runs under it.

use std::path::Path;

/// The arguments part of a Windows command line: everything after the program name, leading
/// whitespace included, exactly as typed. The program name is cut by the rule
/// `CommandLineToArgvW` applies to it, which is not the rule for later arguments: a name that
/// starts with a quote ends at the next quote, any other at the first space or tab. Passing the
/// rest on unparsed gives the supervisor the same arguments, quoting and all.
pub fn arguments_tail(line: &[u16]) -> &[u16] {
    const QUOTE: u16 = b'"' as u16;
    const SPACE: u16 = b' ' as u16;
    const TAB: u16 = b'\t' as u16;
    let mut i = 0;
    if line.first() == Some(&QUOTE) {
        i = 1;
        while i < line.len() && line[i] != QUOTE {
            i += 1;
        }
        if i < line.len() {
            i += 1;
        }
    } else {
        while i < line.len() && line[i] != SPACE && line[i] != TAB {
            i += 1;
        }
    }
    &line[i..]
}

/// The command line that starts `program` with `tail` as its arguments, NUL-terminated.
pub fn command_line(program: &Path, tail: &[u16]) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let mut line: Vec<u16> = Vec::new();
    line.push(b'"' as u16);
    line.extend(program.as_os_str().encode_wide());
    line.push(b'"' as u16);
    line.extend_from_slice(tail);
    line.push(0);
    line
}

/// Starts `program` with this process's own arguments, inheriting no handle, and returns once it
/// is created. The child is not waited for.
pub fn start_with_my_arguments(program: &Path) -> windows::core::Result<()> {
    use windows::{
        core::PWSTR,
        Win32::{
            Foundation::CloseHandle,
            System::{
                Environment::GetCommandLineW,
                Threading::{
                    CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
                },
            },
        },
    };
    // SAFETY: GetCommandLineW returns this process's command line, NUL-terminated, valid for the
    // life of the process; it is only read.
    let tail: Vec<u16> = unsafe {
        let line = GetCommandLineW();
        arguments_tail(line.as_wide()).to_vec()
    };
    let mut line = command_line(program, &tail);
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: every pointer is to a local that outlives the call; `line` is writable and
    // NUL-terminated as CreateProcessW requires; no handle is inherited.
    unsafe {
        CreateProcessW(
            None,
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            None,
            &startup,
            &mut info,
        )?;
        let _ = CloseHandle(info.hThread);
        let _ = CloseHandle(info.hProcess);
    }
    Ok(())
}

/// Tells the person Flashrail cannot start because a file of it is missing or would not run. A message
/// box, because the app has no window or log of its own yet; under `FLASHRAIL_TEST_INSTANCE` a line on
/// stderr instead, so no test ever waits on a dialog (the supervisor's rule, applied here).
pub fn say_incomplete(what: &str) {
    if std::env::var_os("FLASHRAIL_TEST_INSTANCE").is_some() {
        eprintln!("{what}");
        return;
    }
    use windows::{
        core::{w, HSTRING},
        Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK},
    };
    // SAFETY: both strings outlive the call; no owner window.
    unsafe {
        MessageBoxW(None, &HSTRING::from(what), w!("Flashrail"), MB_OK | MB_ICONERROR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn a_quoted_program_name_ends_at_its_closing_quote() {
        let line = wide(r#""C:\Program Files\Flashrail\app.exe" --toggle "a b""#);
        assert_eq!(
            String::from_utf16(arguments_tail(&line)).unwrap(),
            r#" --toggle "a b""#
        );
    }

    #[test]
    fn a_bare_program_name_ends_at_the_first_space_or_tab() {
        let line = wide("app.exe\t--x");
        assert_eq!(String::from_utf16(arguments_tail(&line)).unwrap(), "\t--x");
        let line = wide(r"C:\x\app.exe --y");
        assert_eq!(String::from_utf16(arguments_tail(&line)).unwrap(), " --y");
    }

    #[test]
    fn no_arguments_leaves_nothing() {
        assert!(arguments_tail(&wide(r#""C:\a b\app.exe""#)).is_empty());
        assert!(arguments_tail(&wide("app.exe")).is_empty());
        assert!(arguments_tail(&[]).is_empty());
    }

    #[test]
    fn an_unclosed_quote_takes_the_whole_line_as_the_name() {
        assert!(arguments_tail(&wide(r#""C:\a b\app.exe --z"#)).is_empty());
    }

    #[test]
    fn the_new_command_line_quotes_the_program_and_keeps_the_tail() {
        let line = command_line(Path::new(r"C:\a b\sup.exe"), &wide(r#" --toggle "x y""#));
        assert_eq!(line.last(), Some(&0));
        assert_eq!(
            String::from_utf16(&line[..line.len() - 1]).unwrap(),
            r#""C:\a b\sup.exe" --toggle "x y""#
        );
    }
}
