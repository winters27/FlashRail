//! Whether Flashrail starts when the person signs in.
//!
//! The entry is the `Flashrail` value under `HKCU\...\CurrentVersion\Run`, the name
//! v0.4.8 wrote, holding the program's path in quotes. Task Manager records a
//! disable beside it, under `...\Explorer\StartupApproved\Run`, as twelve bytes
//! whose last eight are the time it was disabled; all zeros there means it runs.
//!
//! **Only the installed Flashrail writes either.** A development build, and the
//! developer's install copy, read the entry and leave it, so a build folder
//! never becomes what runs at the next sign-in: the shared name belongs to the
//! installed program. A Task Manager disable is the person's, and survives
//! every start; only the setting being switched on again lifts it.

use std::path::Path;

use crate::paths::Install;
use crate::platform::{Platform, PlatformError, RunEntry};

/// The value name under both keys.
pub const VALUE: &str = "Flashrail";
/// Where the login entry is.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Where Task Manager records whether the entry may run.
pub const APPROVED_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// What Task Manager writes for an entry it lets run.
pub const APPROVED_ON: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// What the login entry says about this program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    /// There is no entry.
    Off,
    /// The entry starts this program, and Task Manager lets it.
    On,
    /// The entry starts this program, and Task Manager has disabled it.
    DisabledByTaskManager,
    /// The entry starts something else: an older install, a moved one, the app without its supervisor.
    Stale(String),
}

/// Who is asking for the preference to be applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// Flashrail starting, making the entry match the preference.
    AtStart,
    /// The person switching the setting.
    BySetting,
}

/// What applying the preference did, and what the entry says afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Nothing needed writing.
    Unchanged(Login),
    /// The entry was written to match.
    Wrote(Login),
    /// This program does not own the entry, so nothing was written.
    NotOwned(Login),
}

/// The command the entry holds for `program`.
pub fn command_for(program: &Path) -> String {
    format!("\"{}\"", program.display())
}

/// Whether `command` starts `program`, quoted as Flashrail writes it or unquoted as v0.4.8 did.
pub fn names(command: &str, program: &Path) -> bool {
    let command = command.trim();
    let path = command
        .strip_prefix('"')
        .and_then(|rest| rest.split_once('"'))
        .map_or(command, |(path, _)| path);
    path.eq_ignore_ascii_case(&program.to_string_lossy())
}

/// Whether Task Manager lets the entry run: no bytes, or a last eight that are all zero.
pub fn task_manager_allows(approved: Option<&[u8]>) -> bool {
    match approved {
        Some(bytes) if bytes.len() >= 8 => bytes.iter().rev().take(8).all(|byte| *byte == 0),
        _ => true,
    }
}

/// What `entry` says about `program`.
pub fn read(entry: &RunEntry, program: &Path) -> Login {
    let Some(command) = entry.command.as_deref() else {
        return Login::Off;
    };
    if !names(command, program) {
        return Login::Stale(command.to_string());
    }
    if task_manager_allows(entry.approved.as_deref()) {
        Login::On
    } else {
        Login::DisabledByTaskManager
    }
}

/// The login entry as it stands for the running program.
pub fn current(core: &crate::core::Core) -> Result<Login, PlatformError> {
    Ok(read(&core.platform.read_run_entry()?, &flashrail_supervisor::program()))
}

/// Makes the login entry match the preference, as far as this program may.
pub fn apply(
    core: &crate::core::Core,
    enabled: bool,
    asked: Asked,
) -> Result<Applied, PlatformError> {
    apply_for(
        core.platform.as_ref(),
        core.paths.install(),
        &flashrail_supervisor::program(),
        enabled,
        asked,
    )
}

/// [`apply`] for a given platform, install kind and program, so the rules are tested without a real one.
///
/// On: the entry is written quoted when it does not already hold exactly
/// that, so v0.4.8's unquoted value and a stale one are both rewritten; the
/// Task Manager bytes are written when there are none, and over a disable
/// only when the person switched the setting on. Off: the entry goes.
pub fn apply_for(
    platform: &dyn Platform,
    install: Install,
    program: &Path,
    enabled: bool,
    asked: Asked,
) -> Result<Applied, PlatformError> {
    let entry = platform.read_run_entry()?;
    if install != Install::Shipped {
        return Ok(Applied::NotOwned(read(&entry, program)));
    }

    let mut wrote = false;
    if enabled {
        let quoted = command_for(program);
        if entry.command.as_deref() != Some(quoted.as_str()) {
            platform.write_run_command(Some(&quoted))?;
            wrote = true;
        }
        let lift = match entry.approved.as_deref() {
            None => true,
            Some(bytes) => asked == Asked::BySetting && !task_manager_allows(Some(bytes)),
        };
        if lift {
            platform.write_run_approved(&APPROVED_ON)?;
            wrote = true;
        }
    } else if entry.command.is_some() {
        platform.write_run_command(None)?;
        wrote = true;
    }

    let now = read(&platform.read_run_entry()?, program);
    Ok(if wrote {
        Applied::Wrote(now)
    } else {
        Applied::Unchanged(now)
    })
}

/// The login entry in the registry, under keys a caller names, for the real platform.
///
/// The keys are arguments so the one case that touches the registry works
/// under a key of its own and never under `Run`.
#[cfg(windows)]
pub mod registry {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_BINARY,
        REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, REG_ROUTINE_FLAGS,
    };

    use crate::platform::{PlatformError, RunEntry};

    /// The entry and its Task Manager bytes, either absent when it is.
    pub fn read(run_key: &str, approved_key: &str, value: &str) -> Result<RunEntry, PlatformError> {
        let command = get(run_key, value, RRF_RT_REG_SZ)?.map(|bytes| {
            let wide: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|unit| *unit != 0)
                .collect();
            String::from_utf16_lossy(&wide)
        });
        let approved = get(approved_key, value, RRF_RT_REG_BINARY)?;
        Ok(RunEntry { command, approved })
    }

    /// Writes the command, or removes the value with `None`.
    pub fn write_command(run_key: &str, value: &str, command: Option<&str>) -> Result<(), PlatformError> {
        match command {
            Some(command) => {
                let bytes: Vec<u8> = command
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .flat_map(u16::to_le_bytes)
                    .collect();
                set(run_key, value, REG_SZ.0, &bytes)
            }
            None => {
                // SAFETY: both names are live wide strings for the call.
                let done = unsafe {
                    RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(run_key), &HSTRING::from(value))
                };
                if done == ERROR_FILE_NOT_FOUND {
                    return Ok(());
                }
                said(done, "remove", run_key)
            }
        }
    }

    /// Writes the Task Manager bytes.
    pub fn write_approved(approved_key: &str, value: &str, bytes: &[u8]) -> Result<(), PlatformError> {
        set(approved_key, value, REG_BINARY.0, bytes)
    }

    fn set(key: &str, value: &str, kind: u32, bytes: &[u8]) -> Result<(), PlatformError> {
        // SAFETY: the data pointer and its length describe `bytes`, live for
        // the call; the key is created when missing.
        let done = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(key),
                &HSTRING::from(value),
                kind,
                Some(bytes.as_ptr().cast()),
                bytes.len() as u32,
            )
        };
        said(done, "write", key)
    }

    fn get(key: &str, value: &str, kind: REG_ROUTINE_FLAGS) -> Result<Option<Vec<u8>>, PlatformError> {
        let (wide_key, wide_value) = (HSTRING::from(key), HSTRING::from(value));
        let mut size: u32 = 0;
        // SAFETY: a null buffer asks for the size, which `size` receives.
        let asked = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, &wide_key, &wide_value, kind, None, None, Some(&mut size))
        };
        if asked == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        said(asked, "read", key)?;
        let mut buffer = vec![0u8; size as usize];
        // SAFETY: the buffer is the size the call just asked for.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &wide_key,
                &wide_value,
                kind,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if read == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        said(read, "read", key)?;
        buffer.truncate(size as usize);
        Ok(Some(buffer))
    }

    fn said(code: WIN32_ERROR, what: &str, key: &str) -> Result<(), PlatformError> {
        if code.is_ok() {
            Ok(())
        } else {
            Err(PlatformError(format!(
                "could not {what} HKCU\\{key}: error {}",
                code.0
            )))
        }
    }
}
