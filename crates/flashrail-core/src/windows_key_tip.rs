//! The Windows-key tip (E5b, SECTION-CE 4.10): one quiet line under the search row that says a
//! tap of the Windows key opens Flashrail, while a person is still learning it.
//!
//! Shown on a summon not made with the Windows key, while the tap is an open binding, in the
//! first [`SUMMONS`] summons since it became one, until Flashrail has been opened with the
//! Windows key [`TAP_OPENS`] times. The launcher adds its own conditions (an empty field, not the
//! compact bar, no question card). Counted here, in two numbers kept in
//! `windows-key-tip.json`, each written only when it changes and never again once the tip has
//! retired: at most 23 writes in the life of an install, and nothing at rest.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::core::Core;

/// The summons the tip is shown in, at most.
pub const SUMMONS: u32 = 20;
/// The Windows-key opens after which it is never shown again.
pub const TAP_OPENS: u32 = 3;

const SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Around,
    layout: crate::json_store::Layout::Readable,
    unreadable: crate::json_store::Unreadable::KeepAside,
    what: "the Windows-key tip",
};

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("windows-key-tip.json")
}

/// How far the tip has come.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Counts {
    /// Summons since the Windows-key tap became an open binding.
    pub summons: u32,
    /// Of those, the ones made with the Windows key.
    pub tap_opens: u32,
}

impl Counts {
    /// Whether the tip has done its work and is never shown again.
    pub fn retired(&self) -> bool {
        self.summons >= SUMMONS || self.tap_opens >= TAP_OPENS
    }

    /// The launcher is shown, made with the Windows key or not, while the tap is or is not an open
    /// binding (`on`). Answers whether the tip shows on this summon, and whether the counts
    /// changed (and so are written).
    pub fn shown(&mut self, on: bool, by_windows_key: bool) -> (bool, bool) {
        if !on || self.retired() {
            return (false, false);
        }
        self.summons += 1;
        if by_windows_key {
            self.tap_opens += 1;
        }
        (!by_windows_key, true)
    }
}

/// The tip's state in a running Flashrail.
pub struct Tip {
    counts: Mutex<Counts>,
    file: PathBuf,
    /// The summon on its way was asked for with the Windows key.
    by_windows_key: AtomicBool,
    /// The tip shows on the summon on screen now.
    showing: AtomicBool,
    /// The counts changed since they were last written.
    unwritten: AtomicBool,
}

impl Tip {
    /// The counts kept in `data_dir`.
    pub fn of(data_dir: &Path) -> Self {
        let file = path(data_dir);
        Self {
            counts: Mutex::new(crate::json_store::load(&file, &SCHEMA)),
            file,
            by_windows_key: AtomicBool::new(false),
            showing: AtomicBool::new(false),
            unwritten: AtomicBool::new(false),
        }
    }

    /// Writes the counts when they changed since the last write. Blocking: the hide's own
    /// blocking task calls it (`summon::save_icons`), so a summon starts no task of its own.
    pub fn write_if_changed(&self) {
        if !self.unwritten.swap(false, Ordering::Relaxed) {
            return;
        }
        let counts = self.counts();
        if let Err(why) = crate::json_store::save_atomic(&self.file, &counts, &SCHEMA) {
            crate::say!("the Windows-key tip's counts were not written: {why}");
        }
    }

    /// Whether the tip shows on the summon on screen now.
    pub fn showing(&self) -> bool {
        self.showing.load(Ordering::Relaxed)
    }

    pub fn counts(&self) -> Counts {
        *self.counts.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A summon was asked for, `heard` saying how: the show it becomes counts as the Windows key's
/// only when it was the Windows key's.
pub fn heard(core: &'static Core, heard: crate::hotkeys::Heard) {
    core.tip.by_windows_key.store(
        heard == crate::hotkeys::Heard::ByWindowsKey,
        Ordering::Relaxed,
    );
}

/// The launcher was put away: a Windows-key tap that put it away is spent with it.
pub fn went_away(core: &'static Core) {
    core.tip.by_windows_key.store(false, Ordering::Relaxed);
}

/// The launcher is about to be shown: whether the tip shows on it, decided and counted. Counts
/// that changed are written when the launcher is put away, with the icons (`summon::went_away`).
pub fn shown(core: &'static Core) {
    let tip = &core.tip;
    let by_windows_key = tip.by_windows_key.swap(false, Ordering::Relaxed);
    let on = core.expander.windows_key();
    let (shows, changed) = tip
        .counts
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .shown(on, by_windows_key);
    tip.showing.store(shows, Ordering::Relaxed);
    if changed {
        tip.unwritten.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tip_retires_after_three_windows_key_opens() {
        let mut counts = Counts::default();
        assert_eq!(counts.shown(true, false), (true, true));
        for _ in 0..TAP_OPENS {
            assert_eq!(counts.shown(true, true), (false, true), "shown on a Windows-key summon");
        }
        assert!(counts.retired());
        assert_eq!(counts.shown(true, false), (false, false), "shown, or written, once retired");
    }

    #[test]
    fn the_tip_retires_after_twenty_summons() {
        let mut counts = Counts::default();
        for summon in 0..SUMMONS {
            assert_eq!(counts.shown(true, false), (true, true), "summon {summon}");
        }
        assert_eq!(counts.shown(true, false), (false, false));
        assert_eq!(counts.summons, SUMMONS, "a retired tip kept counting");
    }

    #[test]
    fn with_the_windows_key_off_the_tip_neither_shows_nor_counts() {
        let mut counts = Counts::default();
        assert_eq!(counts.shown(false, false), (false, false));
        assert_eq!(counts, Counts::default());
    }
}
