//! Pre-GIF intermediate MP4 and two-pass palette conversion helpers inside `gif_work_dir`.

use std::path::{Path, PathBuf};

use crate::record::contract::{RecId, StateSub};
use crate::record::journal::GifHand;

/// Returns the scratch directory holding intermediate pre-GIF MP4 files, separate from finished files.
pub fn gif_work_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("recordings").join(StateSub::GifWork.folder())
}

pub fn make_hand(state_root: &Path, id: RecId, fps: u32, width: u32) -> GifHand {
    let work_dir = state_root
        .join(StateSub::GifWork.folder())
        .join(id.to_string());
    let _ = std::fs::create_dir_all(&work_dir);
    GifHand {
        fps: fps.clamp(5, 30),
        width,
        work_dir,
    }
}

pub fn cleanup_hand(hand: &GifHand) {
    if !hand.work_dir.as_os_str().is_empty() && hand.work_dir.exists() {
        let _ = std::fs::remove_dir_all(&hand.work_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_work_hand_isolates_per_recording_and_cleans_up() {
        let root = std::env::temp_dir().join(format!("fr-gif-work-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let hand = make_hand(&root, RecId(0x42), 15, 960);
        assert!(hand.work_dir.is_dir());
        std::fs::write(hand.work_dir.join("gif-source.mp4"), b"x").unwrap();
        cleanup_hand(&hand);
        assert!(!hand.work_dir.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
