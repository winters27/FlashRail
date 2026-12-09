//! Burns video annotations into an annotated MP4 beside the source clip.
//!
//! Writes output strictly to a same-directory `.part` temp file claimed via [`crate::save::claim`]
//! inside `video.parent()` (keeping `gif_work_dir()` exclusively for pre-GIF conversion MP4s),
//! commits via no-replace atomic rename (`MoveFileExW` without replacement) iterating
//! [`crate::file_name::candidate`], and cleans up `.part` cleanly on error, cancellation, or drop.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

use image::RgbaImage;

use crate::file_name::{self, NameFacts};
use crate::ffmpeg::{stderr_tail, temp_file, VerifiedFfmpeg};
use crate::helper::{spawn_person, Io, Spec, CREATE_NO_WINDOW};
use crate::record::args::{BurnArgs, OverlayWindow};
use crate::record::contract::CancelFlag;
use crate::record::journal::rename_no_replace_path;
use crate::record::video::extract_frame_at;

/// Overlay slice `(image, start_seconds, optional_end_seconds)`.
pub type OverlayGroup = (RgbaImage, f32, Option<f32>);

#[derive(Clone, Debug)]
pub struct BurnInk {
    pub frame: RgbaImage,
    pub frame_t: f32,
    pub duration: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct BurnJob {
    pub video: PathBuf,
    pub ink: BurnInk,
    pub facts: NameFacts,
    pub stop: CancelFlag,
}

struct PartCleanup(Option<PathBuf>);

impl Drop for PartCleanup {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Renders overlay PNGs via `compose`, burns them over `job.video`, and atomically claims the next
/// unused `<stem>_annotated*.mp4` beside the original file.
pub fn burn_with(
    ffmpeg: &VerifiedFfmpeg,
    tickets: &AtomicU64,
    job: &BurnJob,
    mut compose: impl FnMut(&BurnInk, &mut dyn FnMut(f32) -> Result<RgbaImage, String>) -> Vec<OverlayGroup>,
) -> Result<PathBuf, String> {
    if job.stop.is_cancelled() {
        return Err(String::from("cancelled"));
    }
    let dir = job
        .video
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let stem = job
        .video
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");

    let mut seek = |secs: f32| extract_frame_at(ffmpeg, &job.video, secs, tickets);
    let groups = compose(&job.ink, &mut seek);
    if job.stop.is_cancelled() {
        return Err(String::from("cancelled"));
    }

    let mut overlays = Vec::with_capacity(groups.len());
    let mut overlay_files = Vec::with_capacity(groups.len());
    for (img, start_secs, end_secs) in groups {
        let png = temp_file(tickets, "flashrail_burn_ov", "png");
        img.save(&png)
            .map_err(|e| format!("could not write overlay image: {e}"))?;
        overlay_files.push(png.clone());
        overlays.push(OverlayWindow {
            path: png,
            start_secs,
            end_secs,
        });
    }

    let (part_path, part_file) = crate::save::claim(
        &dir,
        &format!(".{stem}_annotated.{}", std::process::id()),
        &job.facts,
        "part",
    )
    .map_err(|e| format!("could not reserve staging part in {}: {e}", dir.display()))?;
    drop(part_file);
    let mut cleanup = PartCleanup(Some(part_path.clone()));

    let graph_file = temp_file(tickets, "flashrail_burn_graph", "txt");
    let graph_res = std::fs::write(&graph_file, BurnArgs::graph(&overlays));
    if let Err(e) = graph_res {
        cleanup_temps(&overlay_files, &graph_file);
        return Err(format!("could not write burn graph: {e}"));
    }

    let mut spec = Spec::new(ffmpeg.path());
    spec.args(BurnArgs::build(&job.video, &overlays, &graph_file, &part_path))
        .stdin(Io::Null)
        .stdout(Io::Null)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);

    let spawned = spawn_person(&spec).map_err(|e| {
        cleanup_temps(&overlay_files, &graph_file);
        format!("could not start ffmpeg for burn: {e}")
    });
    let mut child = spawned?;

    loop {
        if job.stop.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            cleanup_temps(&overlay_files, &graph_file);
            return Err(String::from("cancelled"));
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(e) => {
                cleanup_temps(&overlay_files, &graph_file);
                return Err(format!("burn wait failed: {e}"));
            }
        }
    }

    let out = child
        .wait_with_output()
        .map_err(|e| format!("burn output failed: {e}"))?;
    cleanup_temps(&overlay_files, &graph_file);
    if !out.status.success() {
        let why = stderr_tail(&String::from_utf8_lossy(&out.stderr));
        return Err(format!("ffmpeg burn failed: {why}"));
    }
    if job.stop.is_cancelled() {
        return Err(String::from("cancelled"));
    }

    let pattern = format!("{stem}_annotated");
    for i in 1..=file_name::CLAIM_TRIES {
        if job.stop.is_cancelled() {
            return Err(String::from("cancelled"));
        }
        let cand_stem = file_name::candidate(&pattern, &job.facts, i);
        let final_path = dir.join(format!("{cand_stem}.mp4"));
        match rename_no_replace_path(&part_path, &final_path) {
            crate::record::contract::MoveAnswer::Moved => {
                cleanup.0 = None;
                return Ok(final_path);
            }
            crate::record::contract::MoveAnswer::Taken => continue,
            other => {
                return Err(format!("could not place annotated clip: {other:?}"));
            }
        }
    }
    Err(String::from("no free filename for annotated clip"))
}

fn cleanup_temps(overlays: &[PathBuf], graph: &Path) {
    for p in overlays {
        let _ = std::fs::remove_file(p);
    }
    let _ = std::fs::remove_file(graph);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffmpeg::{verify_in, FfmpegSeen, TicketCounter};
    use crate::record::args::ScanArgs;
    use crate::record::timeline::Scan;
    use image::Rgba;

    #[test]
    fn a_burn_keeps_every_track_and_never_writes_over_a_copy() {
        let seen = FfmpegSeen::new();
        let tickets = TicketCounter::new();
        let Ok(ffmpeg) = verify_in(Path::new("."), &seen, tickets.as_atomic()) else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("fr-burn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("clip.mp4");

        let mut make = Spec::new(ffmpeg.path());
        make.args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x120:r=30:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=f=600:d=1",
            "-map",
            "0",
            "-map",
            "1",
            "-map",
            "2",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
        ])
        .arg(&clip)
        .stdin(Io::Null)
        .stdout(Io::Null)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);
        let out = spawn_person(&make).unwrap().wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

        let mut compose = |ink: &BurnInk, seek: &mut dyn FnMut(f32) -> Result<RgbaImage, String>| {
            let (w, h) = ink.frame.dimensions();
            assert_eq!(seek(0.5).unwrap().dimensions(), (w, h));
            let clear = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));
            vec![(clear, 0.0, Some(0.8))]
        };
        let job = |stop| BurnJob {
            video: clip.clone(),
            ink: BurnInk {
                frame: RgbaImage::new(160, 120),
                frame_t: 0.0,
                duration: Some(1.0),
            },
            facts: NameFacts::at(chrono::Local::now(), 0, 0),
            stop,
        };
        let first = burn_with(&ffmpeg, tickets.as_atomic(), &job(CancelFlag::new()), &mut compose)
            .unwrap();
        let second = burn_with(&ffmpeg, tickets.as_atomic(), &job(CancelFlag::new()), &mut compose)
            .unwrap();
        assert_eq!(first, dir.join("clip_annotated.mp4"));
        assert_ne!(first, second);
        for copy in [&first, &second] {
            let mut sc = Spec::new(ffmpeg.path());
            sc.args(ScanArgs::build(copy))
                .stdin(Io::Null)
                .stdout(Io::Piped)
                .stderr(Io::Null)
                .creation_flags(CREATE_NO_WINDOW);
            let sout = spawn_person(&sc).unwrap().wait_with_output().unwrap();
            let scan = Scan::read(&String::from_utf8_lossy(&sout.stdout)).unwrap();
            assert_eq!(scan.sound.len(), 2);
            assert!(!scan.video.is_empty());
        }
        let stopped = CancelFlag::new();
        stopped.cancel();
        let cancelled = burn_with(&ffmpeg, tickets.as_atomic(), &job(stopped), &mut compose);
        assert_eq!(cancelled.unwrap_err(), "cancelled");
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
