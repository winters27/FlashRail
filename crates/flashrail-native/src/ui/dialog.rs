//! Windows' own file and folder pickers, the brain's only dialogs: a question with buttons is a
//! card in the launcher (`flashrail_core::questions`).
//!
//! Each is shown on a thread of its own, never on the UI thread: the pickers are COM objects,
//! which are never made on the UI thread, and a modal picker runs its own message loop until it
//! closes. Each is unowned, shown after the brain put the launcher away (`pickers::pick`): an
//! owned picker would disable the launcher behind it. The thread is one the brain's register
//! does not wait for, so a quit while a picker is up never waits on the person; the process
//! ending closes it, and its asker has changed nothing yet. The answer goes back on the
//! request's own channel, and a picker that could not be shown answers as if the person had
//! cancelled it.

use flashrail_core::core::Core;
use flashrail_core::presenter::{DialogAnswer, DialogRequest, Filter};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

/// Shows `request`, unowned, and sends the answer on `answer`. Returns at once.
pub fn ask(
    core: Option<&'static Core>,
    request: DialogRequest,
    answer: async_channel::Sender<DialogAnswer>,
) {
    let Some(core) = core else {
        let _ = answer.try_send(request.cancelled());
        return;
    };
    let started =
        flashrail_core::threads::abandonable(&core.threads.quitting(), "flashrail-dialog", move || {
            let answered = show(&request);
            let _ = answer.try_send(answered);
        });
    if let Err(why) = started {
        // The answer's sender went with the call: the asker reads a cancel.
        flashrail_core::say!("a picker could not be shown: {why}");
    }
}

/// The picker itself, unowned, on the calling thread, until the person answers.
pub fn show(request: &DialogRequest) -> DialogAnswer {
    match request {
        DialogRequest::PickFiles {
            title,
            filters,
            multiple,
        } => DialogAnswer::Paths(in_apartment(|| pick(title, filters, false, *multiple))),
        DialogRequest::PickFolders { title, multiple } => {
            DialogAnswer::Paths(in_apartment(|| pick(title, &[], true, *multiple)))
        }
        DialogRequest::SaveFile {
            title,
            file_name,
            filters,
        } => DialogAnswer::Paths(in_apartment(|| save(title, file_name.as_deref(), filters))),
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
        dialog.Show(None)?;
        let chosen = dialog.GetResults()?;
        let mut paths = Vec::new();
        for at in 0..chosen.GetCount()? {
            paths.push(path_of(&chosen.GetItemAt(at)?)?);
        }
        Ok(paths)
    }
}

fn save(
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
        dialog.Show(None)?;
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
