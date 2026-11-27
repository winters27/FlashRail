//! Windows' own file and folder pickers, shown with the launcher put away first (D258).
//!
//! One rule for every picker: the launcher goes away, then the picker is shown unowned. An owned
//! modal picker disables its owner, and a click away then leaves a launcher that cannot be typed
//! into in front of a picker hidden behind other windows (R2-SOURCES M14). Unowned, with the
//! launcher away, a click away leaves an ordinary Windows window: in the taskbar and in Alt+Tab,
//! answerable whenever.
//!
//! A picker's asker changes nothing before its answer, so one open at quit closes with the
//! process and nothing is owed.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::core::Core;
use crate::presenter::{DialogAnswer, DialogRequest};

/// Where the launcher goes once a picker answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Back {
    /// Nowhere of its own: the answer goes where it goes.
    Stay,
    /// An extension's form, by its session: the launcher comes back to it while the session runs.
    ToView(String),
}

/// How many pickers an extension's form opened are open: while one is, its view and the extension
/// host are not let go (M2). A picker of Flashrail's own (Export or Import Settings, Install
/// Extension, Save Screenshot) holds neither, so one left open keeps nothing resident.
#[derive(Default)]
pub struct Open(AtomicUsize);

impl Open {
    pub fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// Counts one picker open until dropped; the last to close arms the release again.
struct Opened(&'static Core);

impl Drop for Opened {
    fn drop(&mut self) {
        self.0.pickers.0.fetch_sub(1, Ordering::SeqCst);
        crate::sleep::waited_on(self.0);
    }
}

/// Puts the launcher away, shows `request` unowned, and answers what was chosen; then goes `back`.
pub async fn pick(core: &'static Core, request: DialogRequest, back: Back) -> DialogAnswer {
    let opened = matches!(back, Back::ToView(_)).then(|| {
        core.pickers.0.fetch_add(1, Ordering::SeqCst);
        Opened(core)
    });
    crate::dismiss_main(core);
    let answer = core.shell.dialog(request).await;
    if let Back::ToView(session) = &back {
        let running = crate::host::extension_of(&core.host, session)
            .await
            .is_some();
        if running && !core.shell.visible(crate::presenter::Window::Launcher) {
            crate::summon::show_with(core, None);
        }
    }
    drop(opened);
    answer
}
