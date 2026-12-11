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
/// one, the shell starts that program with the target as its one argument,
/// as v0.4.8's opener did: so a program that needs administrator rights asks
/// for them, a shortcut can be the program, and a bare name (`chrome.exe`,
/// `code`) is found where Windows records installed programs, then on `PATH`.
/// The target is quoted, so one holding a space reaches the program whole,
/// which v0.4.8's unquoted parameters split.
pub fn open(target: &str, with: Option<&str>) -> Result<(), PlatformError> {
    match with.map(str::trim).filter(|program| !program.is_empty()) {
        Some(program) => shell_start(&with_program(target, program)?),
        None => shell_open(target),
    }
}

/// What the shell is asked to run when a program is named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellStart {
    /// The program, as named: the shell resolves a bare name, a path and a shortcut.
    pub file: String,
    /// The target, quoted as the program's command line reads it back.
    pub parameters: String,
    /// The verb, or `None` for the program's default, which is to run it.
    pub verb: Option<&'static str>,
}

/// The request that starts `program` on `target`.
pub fn with_program(target: &str, program: &str) -> Result<ShellStart, PlatformError> {
    with_program_args(target, program, &[])
}

/// The request that starts `program` with `args` before `target`, each quoted as the program's
/// command line reads it back.
pub fn with_program_args(
    target: &str,
    program: &str,
    args: &[String],
) -> Result<ShellStart, PlatformError> {
    let quoted = |text: &str| {
        crate::helper::quoted_arg(std::ffi::OsStr::new(text))
            .map(|arg| arg.to_string_lossy().into_owned())
            .map_err(|err| PlatformError(format!("that cannot be handed to {program}: {err}")))
    };
    let mut parameters: Vec<String> = args
        .iter()
        .map(|arg| quoted(arg))
        .collect::<Result<_, _>>()?;
    parameters.push(quoted(target)?);
    Ok(ShellStart {
        file: program.to_string(),
        parameters: parameters.join(" "),
        verb: None,
    })
}

/// What the shell is asked to run for a program row: the program and Windows' parameter text,
/// passed whole (never split and quoted again), with the default verb.
pub fn start_request(program: &str, parameters: &str) -> ShellStart {
    ShellStart {
        file: program.to_string(),
        parameters: parameters.to_string(),
        verb: None,
    }
}

/// Starts `program` with `parameters` through the shell (`ShellExecuteExW`), so a program that
/// asks for administrator rights gets Windows' prompt. **Blocks** while that prompt is up
/// (`SEE_MASK_NOASYNC`): call it on the blocking pool, never on a runtime worker.
pub fn start(program: &str, parameters: &str) -> Result<(), PlatformError> {
    shell_start(&start_request(program, parameters))
}

/// Opens `target` with `program`, `args` before it on its command line.
pub fn open_with_args(target: &str, program: &str, args: &[String]) -> Result<(), PlatformError> {
    shell_start(&with_program_args(target, program, args)?)
}

/// Why a console program's path cannot be written into the line `cmd.exe` is given.
pub const CONSOLE_PATH_REFUSED: &str =
    "its path holds a quote or a percent sign, which the command prompt would read as part of \
     its own line";

/// What starts a console program in a console window of its own, left at a prompt.
///
/// `cmd.exe` from the system folder (`GetSystemDirectoryW`, never a `%SystemRoot%` that
/// `CreateProcessW` would not expand), run as `/v:off /s /k ""<path>""`: `/s` strips the one
/// outer pair of quotes and keeps the pair around the path, `/k` leaves the window at a prompt
/// when the program ends, `/v:off` turns delayed expansion off so a `!` in the path stays one.
/// No stream is redirected: [`crate::helper::Io::Console`] and `CREATE_NEW_CONSOLE` make the
/// program's the new window's own.
///
/// A path holding `"` or `%` is refused: the first ends the quoting early and the second is
/// expanded by `cmd.exe` inside quotes too. Neither can be escaped in a way `cmd.exe` keeps.
pub fn console_spec(path: &str) -> Result<crate::helper::Spec, String> {
    use crate::helper::{Io, Spec, CREATE_NEW_CONSOLE};

    if path.is_empty() || path.contains(['"', '%', '\n', '\r', '\0']) {
        return Err(CONSOLE_PATH_REFUSED.to_string());
    }
    let cmd = crate::helper::command_prompt_path()
        .ok_or_else(|| "Windows would not say where its system folder is".to_string())?;
    let mut spec = Spec::new(cmd);
    spec.raw_arg(format!("/v:off /s /k \"\"{path}\"\""))
        .creation_flags(CREATE_NEW_CONSOLE)
        .stdin(Io::Console)
        .stdout(Io::Console)
        .stderr(Io::Console);
    // The prompt the tool leaves behind starts where a terminal would, not in Flashrail's own
    // working folder.
    if let Some(home) = profile_folder() {
        spec.current_dir(home);
    }
    Ok(spec)
}

/// The person's profile folder: `FOLDERID_Profile`, else `USERPROFILE`; `None` when neither
/// names a folder that exists.
pub fn profile_folder() -> Option<std::path::PathBuf> {
    known_profile()
        .or_else(|| std::env::var_os("USERPROFILE").map(std::path::PathBuf::from))
        .filter(|path| path.is_dir())
}

#[cfg(windows)]
fn known_profile() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Profile, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    // SAFETY: a known folder id and no token; the returned string is the caller's to free,
    // which happens once it is copied.
    let path = unsafe { SHGetKnownFolderPath(&FOLDERID_Profile, KF_FLAG_DEFAULT, None) }.ok()?;
    // SAFETY: `path` is the NUL-terminated wide string the call returned.
    let text = unsafe { path.to_string() };
    // SAFETY: allocated by the shell with the COM allocator, freed once.
    unsafe { CoTaskMemFree(Some(path.0.cast())) };
    text.ok().map(std::path::PathBuf::from)
}

#[cfg(not(windows))]
fn known_profile() -> Option<std::path::PathBuf> {
    None
}

/// Starts a spec [`console_spec`] made: through `CreateProcessW` in a console of its own, or,
/// elevated, through the shell's `runas` verb on the same program and the same line.
pub fn start_console(spec: &crate::helper::Spec, elevated: bool) -> Result<(), PlatformError> {
    if elevated {
        return shell_start(&elevated_start(spec));
    }
    crate::helper::spawn_helper(None, None, spec)
        .map(drop)
        .map_err(|err| {
            PlatformError(format!(
                "could not start {}: {err}",
                spec.program().to_string_lossy()
            ))
        })
}

/// The shell request that runs `spec`'s program elevated on the line it was given: the
/// program as the file, its raw arguments as the parameters, the `runas` verb. The shell makes
/// the console window, so the creation flags and streams are not part of it.
pub fn elevated_start(spec: &crate::helper::Spec) -> ShellStart {
    ShellStart {
        file: spec.program().to_string_lossy().into_owned(),
        parameters: spec
            .raw_arguments()
            .iter()
            .map(|part| part.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" "),
        verb: Some("runas"),
    }
}

/// Hands a [`ShellStart`] to the shell.
#[cfg(windows)]
fn shell_start(request: &ShellStart) -> Result<(), PlatformError> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let file = HSTRING::from(request.file.as_str());
    let parameters = HSTRING::from(request.parameters.as_str());
    let verb = request.verb.map(HSTRING::from);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // Returns once the start is done, since the caller may be a thread
        // that ends straight afterwards.
        fMask: SEE_MASK_NOASYNC,
        lpVerb: verb.as_ref().map_or(PCWSTR::null(), |verb| PCWSTR(verb.as_ptr())),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every pointer is a live wide string held above for the call,
    // the struct is sized as the call asks, and no owner window is named.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(()),
        // `ERROR_CANCELLED` as an `HRESULT`: the person said no to the
        // administrator prompt.
        Err(err) if err.code().0 as u32 == 0x8007_04C7 => Err(
            PlatformError(format!("{} was not started: the request for administrator rights was declined", request.file)),
        ),
        Err(err) => Err(PlatformError(format!("could not start {}: {}", request.file, err.message()))),
    }
}

#[cfg(not(windows))]
fn shell_start(request: &ShellStart) -> Result<(), PlatformError> {
    Err(PlatformError(format!("there is no shell to start {} with", request.file)))
}

/// Hands `target` to the shell's default verb.
#[cfg(windows)]
fn shell_open(target: &str) -> Result<(), PlatformError> {
    use windows::core::HSTRING;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: balances a successful `CoInitializeEx` on this exact thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    // SAFETY: `ShellExecuteW` (especially `ms-settings:` protocol activation) expects STA COM
    // on worker threads; if the thread already belongs to another apartment (`RPC_E_CHANGED_MODE`),
    // `hr.is_ok()` is false and `ComGuard` leaves that apartment untouched.
    let _com = ComGuard(
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok(),
    );

    // SAFETY: every pointer is a live wide string for the duration of the
    // call; a null owner window and a null verb are documented as allowed,
    // and the null verb is the shell's default for the target, as a
    // double-click would choose it. The process it may start inherits no
    // handle of Flashrail's.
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

    /// A named program goes to the shell as named, with the target quoted
    /// when it holds a space and the program's own verb.
    #[test]
    fn a_named_program_is_started_by_the_shell_with_the_target_quoted() {
        assert_eq!(
            with_program(r"C:\My Notes\plan.txt", "notepad.exe"),
            Ok(ShellStart {
                file: "notepad.exe".to_string(),
                parameters: r#""C:\My Notes\plan.txt""#.to_string(),
                verb: None,
            })
        );
        assert_eq!(
            with_program("https://example.org/?a=1&b=2", r"C:\Tools\Browser.lnk")
                .expect("a request")
                .parameters,
            "https://example.org/?a=1&b=2",
            "a target with no space is passed as it is"
        );
        assert_eq!(
            with_program(r#"say "hi""#, "echo.exe").expect("a request").parameters,
            r#""say \"hi\"""#,
            "an inner quote is escaped"
        );
    }

    /// Arguments go before the target, each quoted on its own (CB2 m6: a Chromium profile's
    /// folder, which may hold a space).
    #[test]
    fn arguments_go_before_the_target_each_quoted() {
        assert_eq!(
            with_program_args(
                "https://example.org/a",
                r"C:\Edge\msedge.exe",
                &["--profile-directory=Profile 1".to_string()]
            )
            .expect("a request")
            .parameters,
            r#""--profile-directory=Profile 1" https://example.org/a"#
        );
    }

    /// A console tool's start, as handed to `CreateProcessW`: `cmd.exe` by its full path out of
    /// the system folder, the one line `/v:off /s /k ""<path>""` written as it is (so a path with
    /// `&`, spaces and brackets reaches `cmd.exe` inside one pair of quotes), a console of its own,
    /// and no stream of ours.
    #[test]
    fn a_console_tool_starts_in_cmd_with_one_quoted_line_and_a_console_of_its_own() {
        use crate::helper::{Io, CREATE_NEW_CONSOLE};

        let spec = console_spec(r"C:\Temp\a&b (c)\rg.exe").expect("a path it can hold");
        let program = std::path::PathBuf::from(spec.program());
        assert_eq!(program, crate::helper::command_prompt_path().expect("a system folder"));
        assert!(program.is_absolute(), "{program:?} is not a full path");
        assert!(!program.to_string_lossy().contains('%'), "{program:?} was left unexpanded");
        assert!(program.ends_with("cmd.exe"));
        assert_eq!(
            spec.raw_arguments(),
            [std::ffi::OsString::from(r#"/v:off /s /k ""C:\Temp\a&b (c)\rg.exe"""#)]
        );
        assert!(spec.arguments().is_empty(), "nothing is quoted for cmd.exe but the one line");
        assert_eq!(spec.flags(), CREATE_NEW_CONSOLE);
        assert_eq!(spec.streams(), [Io::Console; 3]);
        // CS1 m2: the prompt starts in the profile folder, not Flashrail's working folder.
        let home = profile_folder().expect("a profile folder");
        assert_eq!(spec.dir(), Some(home.as_path()), "the console starts in the profile folder");
        assert_ne!(
            Some(home.as_path()),
            std::env::current_dir().ok().as_deref(),
            "the test's own working folder is not the profile folder"
        );
    }

    /// A quote ends the quoting early and `%` is expanded inside it: neither can be written into
    /// the line, so the path is refused and nothing is built to start.
    #[test]
    fn a_path_cmd_would_read_as_its_own_line_is_refused() {
        for path in [
            r#"C:\Temp\say "hi".exe"#,
            r"C:\Temp\100%.exe",
            r"C:\Temp\%PATH%\x.exe",
            "",
        ] {
            assert_eq!(console_spec(path).err().as_deref(), Some(CONSOLE_PATH_REFUSED), "{path:?}");
        }
    }

    /// Elevating asks the shell for `runas` on the same program and the same line.
    #[test]
    fn an_elevated_console_tool_runs_the_same_line_through_runas() {
        let spec = console_spec(r"C:\Temp\a&b (c)\rg.exe").expect("a path it can hold");
        let asked = elevated_start(&spec);
        assert_eq!(asked.verb, Some("runas"));
        assert_eq!(asked.file, spec.program().to_string_lossy());
        assert_eq!(asked.parameters, r#"/v:off /s /k ""C:\Temp\a&b (c)\rg.exe"""#);
    }
}
