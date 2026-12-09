//! Burns video annotations into an annotated MP4 beside the source clip.
//!
//! Writes output strictly to a same-directory `.part` temp file claimed via [`crate::save::claim`]
//! inside `video.parent()` (keeping `gif_work_dir()` exclusively for pre-GIF conversion MP4s),
//! commits via no-replace atomic rename (`MoveFileExW` without replacement) iterating
//! [`crate::file_name::candidate`], and cleans up `.part` cleanly on error, cancellation, or drop.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::mpsc;

use image::RgbaImage;

use crate::core::Core;
use crate::file_name::{self, NameFacts};
use crate::ffmpeg::{stderr_tail, temp_file, VerifiedFfmpeg};
use crate::helper::{spawn_person, Io, Spec, CREATE_NO_WINDOW};
use crate::markup::Annotation;
use crate::record::args::{BurnArgs, OverlayWindow};
use crate::record::contract::CancelFlag;
use crate::record::journal::rename_no_replace_path;
use crate::record::video::extract_frame_at;
use crate::threads::Threads;
use crate::workers::{AnswerGuard, SettleGuard, WorkerKind, Workers};

/// Overlay slice `(image, start_seconds, optional_end_seconds)`.
pub type OverlayGroup = (RgbaImage, f32, Option<f32>);

/// What the editor hands over to burn into a clip: the ink in draw order, each with its time
/// window, and the frame on screen at the finish (the background for runs that start at its
/// moment, and the fallback when a run's own seek fails).
#[derive(Clone, Debug)]
pub struct BurnInk {
    pub annotations: Vec<Annotation>,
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

/// Burns `ink` into `video` on the `Burn` lane and answers on `reply` with the claimed
/// `<stem>_annotated*.mp4`, or why there is none.
///
/// `stop` ends the burn early, ffmpeg killed and the `.part` removed; it is also raised when
/// Flashrail quits, through one small closure that stays registered until exit. A panic in the
/// job answers an error instead of leaving the caller waiting. Refused with an `Err` while
/// Flashrail is stopping, in which case nothing is answered.
pub fn dispatch_burn(
    core: &'static Core,
    video: PathBuf,
    ink: BurnInk,
    facts: NameFacts,
    compose: impl FnMut(&BurnInk, &mut dyn FnMut(f32) -> Result<RgbaImage, String>) -> Vec<OverlayGroup>
        + Send
        + 'static,
    stop: CancelFlag,
    reply: mpsc::Sender<Result<PathBuf, String>>,
) -> Result<(), String> {
    let tickets = core.recording.tickets().as_atomic();
    dispatch_burn_on(
        &core.workers,
        &core.threads,
        tickets,
        move || {
            crate::ffmpeg::verify_in(core.paths.data_dir(), core.recording.ffmpeg_seen(), tickets)
                .map_err(|fault| fault.words())
        },
        BurnJob {
            video,
            ink,
            facts,
            stop,
        },
        compose,
        reply,
    )
}

fn dispatch_burn_on(
    workers: &Workers,
    threads: &'static Threads,
    tickets: &'static AtomicU64,
    ffmpeg: impl FnOnce() -> Result<VerifiedFfmpeg, String> + Send + 'static,
    job: BurnJob,
    compose: impl FnMut(&BurnInk, &mut dyn FnMut(f32) -> Result<RgbaImage, String>) -> Vec<OverlayGroup>
        + Send
        + 'static,
    reply: mpsc::Sender<Result<PathBuf, String>>,
) -> Result<(), String> {
    let on_quit = job.stop.clone();
    workers.dispatch(threads, WorkerKind::Burn, move || {
        let answer = AnswerGuard::new(reply, || {
            Err(String::from("the annotated clip was not finished"))
        });
        let stop = job.stop.clone();
        let settle = SettleGuard::new(move || {
            stop.cancel();
            crate::say!("a burn ended without finishing");
        });
        let burned = ffmpeg().and_then(|ffmpeg| burn_with(&ffmpeg, tickets, &job, compose));
        settle.complete();
        answer.answer(burned);
    })?;
    threads.quitting().on_raise(move || on_quit.cancel());
    Ok(())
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
                annotations: Vec::new(),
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

    fn leaked_threads() -> &'static Threads {
        Box::leak(Box::new(Threads::new().expect("runtime")))
    }

    fn leaked_tickets() -> &'static AtomicU64 {
        Box::leak(Box::new(AtomicU64::new(1)))
    }

    fn quiet_compose(
        _ink: &BurnInk,
        _seek: &mut dyn FnMut(f32) -> Result<RgbaImage, String>,
    ) -> Vec<OverlayGroup> {
        Vec::new()
    }

    fn job_for(video: &str, stop: CancelFlag) -> BurnJob {
        BurnJob {
            video: PathBuf::from(video),
            ink: BurnInk {
                annotations: Vec::new(),
                frame: RgbaImage::new(2, 2),
                frame_t: 0.0,
                duration: None,
            },
            facts: NameFacts::at(chrono::Local::now(), 0, 0),
            stop,
        }
    }

    #[test]
    fn a_panic_in_a_burn_answers_an_error_and_keeps_the_lane() {
        let threads = leaked_threads();
        let workers = Workers::new();
        let stop = CancelFlag::new();
        let (reply, answered) = mpsc::channel();
        dispatch_burn_on(
            &workers,
            threads,
            leaked_tickets(),
            || -> Result<VerifiedFfmpeg, String> { panic!("simulated burn panic") },
            job_for("clip.mp4", stop.clone()),
            quiet_compose,
            reply,
        )
        .expect("the burn starts");

        let got = answered
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a panic still answers");
        assert!(got.is_err(), "{got:?}");
        assert!(stop.is_cancelled(), "the settle guard ended the burn");

        let next = workers
            .call(threads, WorkerKind::Burn, || Ok(3usize))
            .expect("the lane survives the panic");
        assert_eq!(next, 3);
        workers.close_all();
        let report = threads.stop_all(std::time::Instant::now() + std::time::Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
    }

    #[test]
    fn a_burn_is_refused_while_flashrail_is_stopping() {
        let threads = leaked_threads();
        let workers = Workers::new();
        let report = threads.stop_all(std::time::Instant::now() + std::time::Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");

        let (reply, answered) = mpsc::channel();
        let refused = dispatch_burn_on(
            &workers,
            threads,
            leaked_tickets(),
            || Err(String::from("never asked")),
            job_for("clip.mp4", CancelFlag::new()),
            quiet_compose,
            reply,
        );
        assert!(refused.is_err());
        assert!(answered.recv().is_err(), "nothing is answered for a refused burn");
    }

    #[test]
    fn quitting_cancels_a_burn_that_is_running() {
        let threads = leaked_threads();
        let workers = Workers::new();
        let stop = CancelFlag::new();
        let waiting_on = stop.clone();
        let (reply, answered) = mpsc::channel();
        let (started, running) = mpsc::channel();
        dispatch_burn_on(
            &workers,
            threads,
            leaked_tickets(),
            move || {
                let _ = started.send(());
                let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !waiting_on.is_cancelled() && std::time::Instant::now() < until {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(String::from("cancelled"))
            },
            job_for("clip.mp4", stop.clone()),
            quiet_compose,
            reply,
        )
        .expect("the burn starts");
        running
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the burn is running");

        workers.close_all();
        let report = threads.stop_all(std::time::Instant::now() + std::time::Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
        assert!(stop.is_cancelled(), "quit raised the burn's stop");
        assert_eq!(
            answered.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(Err(String::from("cancelled")))
        );
    }

    #[test]
    fn a_cancelled_burn_leaves_no_part_file_beside_the_clip() {
        use crate::ffmpeg::{verify_in, FfmpegSeen, TicketCounter};

        let seen = FfmpegSeen::new();
        let tickets = TicketCounter::new();
        let Ok(ffmpeg) = verify_in(Path::new("."), &seen, tickets.as_atomic()) else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("fr-burn-part-{}", std::process::id()));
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
            "testsrc2=s=160x120:r=30:d=3",
            "-c:v",
            "libx264",
        ])
        .arg(&clip)
        .stdin(Io::Null)
        .stdout(Io::Null)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);
        let out = spawn_person(&make).unwrap().wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

        let threads = leaked_threads();
        let workers = Workers::new();
        let stop = CancelFlag::new();
        let (reply, answered) = mpsc::channel();
        let mut job = job_for("", stop.clone());
        job.video = clip.clone();
        dispatch_burn_on(
            &workers,
            threads,
            leaked_tickets(),
            move || Ok(ffmpeg),
            job,
            |ink: &BurnInk, _seek: &mut dyn FnMut(f32) -> Result<RgbaImage, String>| {
                let (w, h) = ink.frame.dimensions();
                vec![(RgbaImage::new(w.max(1), h.max(1)), 0.0, None)]
            },
            reply,
        )
        .expect("the burn starts");

        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let has_part = |dir: &Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".part"))
        };
        while !has_part(&dir) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        stop.cancel();
        let got = answered
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the burn answers");

        assert!(!has_part(&dir), "no staging part is left: {got:?}");
        if got.is_err() {
            let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
            assert_eq!(left.len(), 1, "only the clip remains");
        }
        workers.close_all();
        let _ = threads.stop_all(std::time::Instant::now() + std::time::Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
