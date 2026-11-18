//! Sill's side of [`exthost::Bridge`].
//!
//! Every capability an extension has reaches the system through here, and
//! nowhere else. That is the point of the seam: it is one file to read to know
//! what an extension can do, one place to add a permission check, and one
//! place to log from when auditing arrives.
//!
//! Nothing here is clever. It is the launcher's existing behaviour, made
//! reachable by an extension instead of only by the person at the keyboard.

use std::sync::Arc;

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::core::Core;
use crate::exthost::{Alert, AppInfo, Bridge, Clip};

pub struct SillBridge {
    core: &'static Core,
}

impl SillBridge {
    pub fn new(core: &'static Core) -> Arc<Self> {
        Arc::new(Self { core })
    }

    /// The Tauri app, for a method still written against Tauri.
    ///
    /// Never run, for the reason `ActionCtx::app` gives: a bridge for code
    /// still written against Tauri gets its core through `core::of`, which is
    /// unreachable, and one built on a core alone is built by a call case of
    /// a method that no longer comes here. It leaves with the last method that
    /// calls it.
    fn app(&self) -> &AppHandle {
        unreachable!("an extension bridge method still written against Tauri ran on a core")
    }

    /// Puts the launcher away so an action lands where the user was.
    ///
    /// The same courtesy `launch_command` does for snippets: Sill is
    /// frontmost when an extension runs, so anything typed or pasted from one
    /// would otherwise arrive in the launcher rather than in the work.
    fn step_aside(&self) {
        if let Some(window) = self.app().get_webview_window("main") {
            crate::summon::hide(&window);
        }
    }

    fn write(&self, clip: &Clip) -> Result<(), String> {
        let platform = self.core.platform.as_ref();
        let put = || -> Result<(), String> {
            // HTML first when both are present, because it carries the plain
            // text alongside it and writing them separately would leave
            // whichever went last on the clipboard alone.
            if let Some(html) = clip.html.as_deref() {
                let plain = clip.text.as_deref().unwrap_or(html);
                return crate::selection::traced("extension write", || {
                    platform.set_clipboard_html(html, plain)
                })
                .map_err(|err| format!("could not copy: {err}"));
            }

            let text = clip
                .as_text()
                .ok_or_else(|| "that copy carried nothing to put on the clipboard".to_string())?;

            crate::selection::traced("extension write", || platform.set_clipboard_text(text))
                .map_err(|err| format!("could not copy: {err}"))
        };

        // Told before the write, not after. The clipboard listener fires on a
        // thread of its own the moment the contents change, so a flag set
        // afterwards is set too late and the secret is already recorded. The
        // reservation is taken back if the write fails, so it cannot swallow
        // the person's next real copy.
        if clip.concealed {
            return match &self.core.clipboard_history {
                Some(history) => history.own_write(put),
                None => put(),
            };
        }

        put()
    }
}

impl Bridge for SillBridge {
    fn clipboard_write(&self, clip: &Clip) -> Result<(), String> {
        self.write(clip)
    }

    fn clipboard_read(&self) -> Result<Clip, String> {
        // A clipboard holding an image, or nothing, is not an error. It is an
        // ordinary state, and an extension asking what is there should be told
        // "no text" rather than handed a failure to explain.
        let text = self.core.platform.clipboard_text().ok().flatten();

        Ok(Clip {
            text,
            ..Clip::default()
        })
    }

    fn clipboard_clear(&self) -> Result<(), String> {
        // The one place Sill empties the clipboard, and only because an
        // extension asked for exactly that. Traced like every other write, so
        // an emptied clipboard can be laid at the extension's door.
        crate::selection::traced("extension clear", || self.core.platform.clear_clipboard())
            .map_err(|err| format!("could not clear the clipboard: {err}"))
    }

    fn clipboard_paste(&self, clip: &Clip) -> Result<(), String> {
        self.write(clip)?;
        crate::dictation::paste::deliver(self.app());
        Ok(())
    }

    fn open(&self, target: &str, with: Option<&str>) -> Result<(), String> {
        // Third-party code asking the launcher to open something. An
        // extension may legitimately open a file it wrote and a page it found,
        // and neither of those is a scheme that runs. `reach::open` refuses
        // the schemes that do.
        self.step_aside();

        crate::reach::open(&target, with)
    }

    fn selected_text(&self) -> Result<Option<String>, String> {
        // The same capture the launcher's own text actions use, so an
        // extension asking what is selected gets exactly what a built-in
        // action would have acted on. Borrowed and given straight back: the
        // copy Sill's Ctrl+C leaves behind must not stay on the person's
        // clipboard, and the history must not record it.
        let held = crate::selection::Held::take(self.core);
        let text = held.capture();
        held.give_back();
        Ok(text)
    }

    fn default_application(&self, target: &str) -> Result<Option<AppInfo>, String> {
        let Some(program) = default_program(target) else {
            return Ok(None);
        };

        // Named from the index where the index knows it, so an extension sees
        // "Visual Studio Code" rather than "Code.exe". Falling back to the
        // file name is still better than nothing.
        let name = named(&self.core.registry.index(), &program).unwrap_or_else(|| {
            std::path::Path::new(&program)
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| program.clone())
        });

        Ok(Some(AppInfo {
            name,
            path: program.clone(),
            bundle_id: Some(program),
        }))
    }

    fn applications(&self) -> Result<Vec<AppInfo>, String> {
        // Read out of the index the launcher already holds rather than
        // scanned. A scan is a PowerShell round trip and a few thousand
        // filesystem calls, and an extension asking what is installed must not
        // be able to cost that whenever it likes.
        // A snapshot, so an extension asking what is installed can never be
        // told the index is busy: there is nothing to be busy with.
        let index = self.core.registry.index();

        Ok(index
            .commands
            .iter()
            .filter(|command| command.mode == "app")
            .map(|command| AppInfo {
                name: command.title.clone(),
                path: command.entrypoint.clone(),
                bundle_id: None,
            })
            .collect())
    }

    fn confirm(&self, alert: &Alert) -> Result<bool, String> {
        let buttons = match (alert.primary.as_deref(), alert.dismiss.as_deref()) {
            (Some(yes), Some(no)) => {
                MessageDialogButtons::OkCancelCustom(yes.to_string(), no.to_string())
            }
            // Only one label given, so the other keeps the system's word for
            // it. Inventing "Cancel" in English would be wrong on a machine
            // that is not running in English.
            (Some(yes), None) => {
                MessageDialogButtons::OkCancelCustom(yes.to_string(), "Cancel".to_string())
            }
            _ => MessageDialogButtons::OkCancel,
        };

        let kind = if alert.destructive {
            MessageDialogKind::Warning
        } else {
            MessageDialogKind::Info
        };

        // Blocking is correct here and is why the API layer runs this off a
        // worker thread: the extension is awaiting an answer and there is
        // nothing to do until a person gives one.
        Ok(self
            .app()
            .dialog()
            .message(alert.message.clone().unwrap_or_default())
            .title(&alert.title)
            .buttons(buttons)
            .kind(kind)
            .blocking_show())
    }
}

/// What the index calls the program at this path, if it holds it at all.
fn named(registry: &crate::state::Index, program: &str) -> Option<String> {
    let wanted = program.to_lowercase();

    registry
        .commands
        .iter()
        .find(|command| command.entrypoint.to_lowercase() == wanted)
        .map(|command| command.title.clone())
}

/// The program Windows would use to open this path or address.
///
/// Asked of the shell rather than worked out from the registry by hand: file
/// associations live in several places that override each other, and the
/// answer people actually get is the one the shell gives.
#[cfg(windows)]
fn default_program(target: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_NONE, ASSOCSTR_EXECUTABLE};

    // An address is looked up by its scheme and a file by its extension, which
    // is what the shell wants in each case.
    let key = match target.split_once("://") {
        Some((scheme, _)) if !scheme.is_empty() && !scheme.contains(['\\', '/', '.']) => {
            scheme.to_string()
        }
        _ => format!(
            ".{}",
            std::path::Path::new(target).extension()?.to_string_lossy()
        ),
    };

    let wide: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
    let mut room = 0u32;

    // Asked twice: once for the length, once for the value. Passing a buffer
    // that is too small is the usual way to get a truncated path back.
    unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            None,
            &mut room,
        )
        .ok()
        .ok()?;
    }

    let mut buffer = vec![0u16; room as usize];

    unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            Some(windows::core::PWSTR(buffer.as_mut_ptr())),
            &mut room,
        )
        .ok()
        .ok()?;
    }

    let path = String::from_utf16_lossy(&buffer)
        .trim_end_matches('\0')
        .to_string();

    // The shell answers with this for anything it has no handler for, which
    // is a way of saying nothing rather than an application to open.
    if path.is_empty() || path.to_lowercase().ends_with("openwith.exe") {
        return None;
    }

    Some(path)
}

#[cfg(not(windows))]
fn default_program(_target: &str) -> Option<String> {
    None
}
