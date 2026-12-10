//! The floating dictation panel.
//!
//! Its own pre-declared window (label `"dictation"`), not a mode of the
//! launcher: the launcher takes focus when it appears, and dictation has to
//! leave focus exactly where it found it or the paste lands in the wrong
//! application.
//!
//! It carries three things the interaction has nowhere else to put: that a
//! dictation is live, what the microphone is actually hearing, and which key
//! ends it. The middle one matters because a microphone blocked by Windows
//! privacy settings fails by returning digital silence rather than an error,
//! and a flat waveform is the only sign.

//!
//! The brain says what the panel shows and when it goes; whatever draws it
//! places it at the bottom of the screen the launcher would come up on (the
//! core's `placement`), above the taskbar, on top and never focused.

use crate::core::Core;
use crate::dictation::error::{DictationError, Result};
use serde::Serialize;
use std::sync::Mutex;

/// What the panel is currently doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelStatus {
    Listening,
    Transcribing,
    /// The transcript went to the clipboard rather than being pasted.
    Copied,
    /// The transcript was saved to history without modifying the clipboard.
    Saved,
    /// Cancel was pressed once and is waiting to be confirmed.
    Confirming,
}

/// Latest panel status, so the route can recover it on mount.
///
/// A window declared `visible: false` may not have its webview running when
/// the first `show` lands, and an event emitted to a window that is not
/// listening yet is simply gone. `routes/hud` hit exactly this and solved it
/// with a state getter; the same belt is needed here or the very first
/// dictation renders an empty, transparent pill.
#[derive(Default)]
pub struct PanelState(pub Mutex<Option<PanelStatus>>);

/// Shows the panel, or updates it if it is already up.
pub fn show(core: &'static Core, status: PanelStatus) -> Result<()> {
    let previous = core
        .dictation_panel
        .0
        .lock()
        .ok()
        .map(|mut current| current.replace(status))
        .flatten();

    if let Err(err) = core
        .shell
        .open(crate::presenter::Window::Dictation, "dictation")
    {
        if let Ok(mut current) = core.dictation_panel.0.lock() {
            *current = previous;
        }
        crate::say!("{err}");
        return Err(DictationError::NotFound("dictation panel window".to_string()));
    }

    core.bus.publish::<DictationStatus>(status);

    Ok(())
}

/// Pushes one frame of band energies, each 0.0 to 1.0.
///
/// Fire and forget: a dropped frame of a waveform is not worth interrupting
/// a recording over, and the next one is 33 ms away.
pub fn publish_bands(core: &crate::core::Core, bands: &[f32]) {
    core.bus.publish::<DictationBands>(bands.to_vec());
}

/// What the panel shows changed: listening, transcribing, copied, confirming.
pub struct DictationStatus;

impl crate::bus::Event for DictationStatus {
    const NAME: &'static str = "dictation:status";
    type Payload = PanelStatus;
}

/// One frame of the waveform: band energies, each 0.0 to 1.0.
pub struct DictationBands;

impl crate::bus::Event for DictationBands {
    const NAME: &'static str = "dictation:bands";
    type Payload = Vec<f32>;
}

/// The panel went away, and its waveform with it.
pub struct DictationHidden;

impl crate::bus::Event for DictationHidden {
    const NAME: &'static str = "dictation:hide";
    type Payload = ();
}

/// Hides the panel and clears its waveform.
///
/// The panel goes on `DictationHidden`, which whatever draws it acts on. When
/// one was up, the release is armed behind it as for every window that goes
/// away: the panel is built on demand and never closed.
pub fn hide(core: &'static Core) -> Result<()> {
    let was_up = core
        .dictation_panel
        .0
        .lock()
        .map(|mut current| current.take().is_some())
        .unwrap_or(false);
    core.bus.publish::<DictationHidden>(());

    if was_up {
        crate::sleep::sleep_soon(core);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_serializes_to_what_the_route_matches_on() {
        // The Svelte side compares against these exact strings; a rename on
        // either side silently leaves the panel stuck on "Listening".
        assert_eq!(
            serde_json::to_string(&PanelStatus::Listening).unwrap(),
            "\"listening\""
        );
        assert_eq!(
            serde_json::to_string(&PanelStatus::Transcribing).unwrap(),
            "\"transcribing\""
        );
        assert_eq!(
            serde_json::to_string(&PanelStatus::Copied).unwrap(),
            "\"copied\""
        );
        assert_eq!(
            serde_json::to_string(&PanelStatus::Saved).unwrap(),
            "\"saved\""
        );
        assert_eq!(
            serde_json::to_string(&PanelStatus::Confirming).unwrap(),
            "\"confirming\""
        );
    }
}
