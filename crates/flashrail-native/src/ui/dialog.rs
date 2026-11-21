//! The dialogs the brain asks for: a message with its buttons, and Windows'
//! own file and folder pickers.
//!
//! Each is shown on a thread of its own, never on the UI thread: a modal
//! dialog runs its own message loop until it closes, and the pickers are COM
//! objects, which are never made on the UI thread. The thread is one the
//! brain's register does not wait for, so a quit while a dialog is up never
//! waits on the person; the process ending closes it. The answer goes back on
//! the request's own channel, and a dialog that could not be shown answers as
//! if the person had cancelled it.
//!
//! A message's own button labels are not drawn: Windows' message box has OK
//! and Cancel, which keep the meaning of the two labels asked for.

use flashrail_core::core::Core;
use flashrail_core::presenter::{DialogAnswer, DialogRequest, Filter, MessageButtons, MessageKind};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDOK, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_OKCANCEL,
    MB_SETFOREGROUND, MB_YESNO, MESSAGEBOX_STYLE,
};

/// Shows `request` over the launcher's window `owner` (0 for none) and sends
/// the answer on `answer`. Returns at once.
pub fn ask(
    core: Option<&'static Core>,
    owner: isize,
    request: DialogRequest,
    answer: async_channel::Sender<DialogAnswer>,
) {
    let Some(core) = core else {
        let _ = answer.try_send(request.cancelled());
        return;
    };
    // The owner only while it is on the screen: a dialog owned by a hidden
    // window would be hidden with it.
    let owner = if owner != 0 && crate::shell::is_visible(owner) {
        owner
    } else {
        0
    };
    let started =
        flashrail_core::threads::abandonable(&core.threads.quitting(), "flashrail-dialog", move || {
            let answered = show(owner, &request);
            let _ = answer.try_send(answered);
        });
    if let Err(why) = started {
        // The answer's sender went with the call: the asker reads a cancel.
        flashrail_core::say!("a dialog could not be shown: {why}");
    }
}

/// The dialog itself, on the calling thread, until the person answers.
pub fn show(owner: isize, request: &DialogRequest) -> DialogAnswer {
    let owner = (owner != 0).then(|| HWND(owner as *mut core::ffi::c_void));
    match request {
        DialogRequest::Message {
            title,
            text,
            kind,
            buttons,
        } => {
            let icon = match kind {
                MessageKind::Info => MB_ICONINFORMATION,
                MessageKind::Warning => MB_ICONWARNING,
                MessageKind::Error => MB_ICONERROR,
            };
            let choice = match buttons {
                MessageButtons::Ok => MB_OK,
                MessageButtons::OkCancel | MessageButtons::OkCancelCustom(..) => MB_OKCANCEL,
                MessageButtons::YesNo => MB_YESNO,
            };
            // SAFETY: two strings that outlive the call and a window or none.
            let pressed = unsafe {
                MessageBoxW(
                    owner,
                    &HSTRING::from(text.as_str()),
                    &HSTRING::from(title.as_str()),
                    MESSAGEBOX_STYLE(icon.0 | choice.0 | MB_SETFOREGROUND.0),
                )
            };
            DialogAnswer::Pressed(pressed == IDOK || pressed == IDYES)
        }
        DialogRequest::PickFiles {
            title,
            filters,
            multiple,
        } => DialogAnswer::Paths(in_apartment(|| {
            pick(owner, title, filters, false, *multiple)
        })),
        DialogRequest::PickFolders { title, multiple } => {
            DialogAnswer::Paths(in_apartment(|| pick(owner, title, &[], true, *multiple)))
        }
        DialogRequest::SaveFile {
            title,
            file_name,
            filters,
        } => DialogAnswer::Paths(in_apartment(|| {
            save(owner, title, file_name.as_deref(), filters)
        })),
    }
}

/// Runs `f` in a single-threaded apartment of this thread's own, answering
/// nothing chosen when the apartment cannot be entered or `f` fails.
fn in_apartment(
    f: impl FnOnce() -> windows::core::Result<Vec<std::path::PathBuf>>,
) -> Vec<std::path::PathBuf> {
    // SAFETY: entered and left on this thread, around everything that uses it.
    if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_err() {
        flashrail_core::say!("a picker could not enter an apartment");
        return Vec::new();
    }
    flashrail_core::com::note_initialised();
    let chosen = f().unwrap_or_else(|why| {
        // Cancelling is an error to the picker and nothing to report.
        if why.code() != windows::Win32::Foundation::ERROR_CANCELLED.to_hresult() {
            flashrail_core::say!("a picker failed: {why}");
        }
        Vec::new()
    });
    // SAFETY: pairs the initialisation above, after every object made in it is dropped.
    unsafe { CoUninitialize() };
    chosen
}

/// The filters as the picker takes them: the names and patterns stay alive in
/// the first half while the second half points at them.
fn filter_specs(filters: &[Filter]) -> (Vec<(HSTRING, HSTRING)>, Vec<COMDLG_FILTERSPEC>) {
    let owned: Vec<(HSTRING, HSTRING)> = filters
        .iter()
        .map(|filter| {
            let pattern = filter
                .extensions
                .iter()
                .map(|extension| format!("*.{extension}"))
                .collect::<Vec<_>>()
                .join(";");
            (HSTRING::from(filter.name.as_str()), HSTRING::from(pattern))
        })
        .collect();
    let specs = owned
        .iter()
        .map(|(name, pattern)| COMDLG_FILTERSPEC {
            pszName: PCWSTR(name.as_ptr()),
            pszSpec: PCWSTR(pattern.as_ptr()),
        })
        .collect();
    (owned, specs)
}

/// The file system path of a chosen item.
fn path_of(item: &IShellItem) -> windows::core::Result<std::path::PathBuf> {
    // SAFETY: the name is the shell's allocation, read and then freed here.
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = name
            .to_string()
            .map_err(|_| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL));
        CoTaskMemFree(Some(name.0 as *const core::ffi::c_void));
        Ok(std::path::PathBuf::from(path?))
    }
}

fn pick(
    owner: Option<HWND>,
    title: &str,
    filters: &[Filter],
    folders: bool,
    multiple: bool,
) -> windows::core::Result<Vec<std::path::PathBuf>> {
    let dialog: IFileOpenDialog = flashrail_core::com::create(&FileOpenDialog, CLSCTX_INPROC_SERVER)?;
    let (_owned, specs) = filter_specs(filters);
    // SAFETY: calls on an object made above on this thread, with arguments that outlive them.
    unsafe {
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
        if folders {
            options |= FOS_PICKFOLDERS;
        }
        if multiple {
            options |= FOS_ALLOWMULTISELECT;
        }
        dialog.SetOptions(options)?;
        dialog.SetTitle(&HSTRING::from(title))?;
        if !specs.is_empty() {
            dialog.SetFileTypes(&specs)?;
        }
        dialog.Show(owner)?;
        let chosen = dialog.GetResults()?;
        let mut paths = Vec::new();
        for at in 0..chosen.GetCount()? {
            paths.push(path_of(&chosen.GetItemAt(at)?)?);
        }
        Ok(paths)
    }
}

fn save(
    owner: Option<HWND>,
    title: &str,
    file_name: Option<&str>,
    filters: &[Filter],
) -> windows::core::Result<Vec<std::path::PathBuf>> {
    let dialog: IFileSaveDialog = flashrail_core::com::create(&FileSaveDialog, CLSCTX_INPROC_SERVER)?;
    let (_owned, specs) = filter_specs(filters);
    // SAFETY: calls on an object made above on this thread, with arguments that outlive them.
    unsafe {
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM)?;
        dialog.SetTitle(&HSTRING::from(title))?;
        if !specs.is_empty() {
            dialog.SetFileTypes(&specs)?;
        }
        if let Some(name) = file_name {
            dialog.SetFileName(&HSTRING::from(name))?;
        }
        dialog.Show(owner)?;
        Ok(vec![path_of(&dialog.GetResult()?)?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_filter_becomes_one_pattern_list() {
        let (owned, specs) = filter_specs(&[Filter {
            name: "Pictures".into(),
            extensions: vec!["png".into(), "jpg".into()],
        }]);
        assert_eq!(specs.len(), 1);
        assert_eq!(owned[0].1.to_string(), "*.png;*.jpg");
    }

    #[test]
    fn with_no_brain_a_request_is_answered_as_cancelled() {
        let (answer, answered) = async_channel::bounded(1);
        ask(
            None,
            0,
            DialogRequest::PickFolders {
                title: "x".into(),
                multiple: false,
            },
            answer,
        );
        assert_eq!(
            answered.try_recv().ok(),
            Some(DialogAnswer::Paths(Vec::new()))
        );
    }
}
