//! Video scrub frame extraction, clip opening/duration parsing, and coalesced `VideoSeek` dispatch.
//!
//! Rapid timeline scrubs go through `Workers`'s `WorkerKind::VideoSeek` slot, cancelling any stale
//! in-flight FFmpeg frame decode (`Helper::kill()`) so only the latest target timestamp runs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use image::RgbaImage;

use crate::core::Core;
use crate::ffmpeg::{stderr_tail, temp_file, VerifiedFfmpeg};
use crate::helper::{spawn_person, Ender, Io, Spec, CREATE_NO_WINDOW};
use crate::record::contract::{CancelFlag, PART_SUFFIX};
use crate::workers::{AnswerGuard, WorkerKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoOpenAnswer {
    Opened(PathBuf),
    NoRecording,
}

struct ActiveSeek {
    id: u64,
    cancel: CancelFlag,
    ender: Option<Ender>,
}

impl ActiveSeek {
    fn cancel_now(&self) {
        self.cancel.cancel();
        if let Some(ender) = self.ender.as_ref() {
            let _ = ender.end();
        }
    }
}

/// Coalesced seek slot cancellation handle stored on `Core::recording` (zero Rule 2 statics).
#[derive(Default)]
pub struct VideoSeekSlot {
    active_seek: Arc<Mutex<Option<ActiveSeek>>>,
    next_id: AtomicU64,
}

impl VideoSeekSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel_inflight(&self) {
        if let Ok(mut guard) = self.active_seek.lock() {
            if let Some(active) = guard.take() {
                active.cancel_now();
            }
        }
    }

    fn install_trigger(&self) -> (u64, CancelFlag) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = CancelFlag::new();
        let mut guard = self.active_seek.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = guard.replace(ActiveSeek {
            id,
            cancel: cancel.clone(),
            ender: None,
        }) {
            prev.cancel_now();
        }
        (id, cancel)
    }

    /// Dispatches a frame extraction on `WorkerKind::VideoSeek`, cancelling any stale in-flight seek.
    pub fn dispatch_seek(
        &self,
        core: &'static Core,
        ffmpeg: VerifiedFfmpeg,
        video: PathBuf,
        secs: f32,
        reply: mpsc::Sender<Result<RgbaImage, String>>,
    ) -> Result<(), String> {
        let (seek_id, cancel) = self.install_trigger();
        let active_slot = self.active_seek.clone();
        core.workers
            .dispatch(&core.threads, WorkerKind::VideoSeek, move || {
                let guard = AnswerGuard::new(reply, || Err(String::from("video seek stopped")));
                let res = extract_frame_with_slot(
                    core,
                    &ffmpeg,
                    &video,
                    secs,
                    &active_slot,
                    seek_id,
                    cancel,
                    core.recording.tickets().as_atomic(),
                );
                guard.answer(res);
            })
    }
}

pub fn is_finished_clip(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.contains(PART_SUFFIX) || name.ends_with(".part") {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "mkv" | "gif"
    )
}

pub fn newest_recording(dir: &Path) -> Option<PathBuf> {
    let read = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for item in read.flatten() {
        let p = item.path();
        if !p.is_file() || !is_finished_clip(&p) {
            continue;
        }
        let Ok(meta) = item.metadata() else {
            continue;
        };
        let mtime = meta
            .modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
            best = Some((mtime, p));
        }
    }
    best.map(|(_, p)| p)
}

pub fn opened(last: Option<PathBuf>, dir: &Path) -> VideoOpenAnswer {
    if let Some(p) = last.filter(|p| p.is_file() && is_finished_clip(p)) {
        return VideoOpenAnswer::Opened(p);
    }
    match newest_recording(dir) {
        Some(p) => VideoOpenAnswer::Opened(p),
        None => VideoOpenAnswer::NoRecording,
    }
}

pub fn parse_ffmpeg_duration(banner: &str) -> Option<f32> {
    for line in banner.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("Duration:") else {
            continue;
        };
        let value = rest.split(',').next()?.trim();
        if value.eq_ignore_ascii_case("N/A") {
            return None;
        }
        let parts: Vec<&str> = value.split(':').collect();
        if parts.len() != 3 {
            return None;
        }
        let h: f32 = parts[0].trim().parse().ok()?;
        let m: f32 = parts[1].trim().parse().ok()?;
        let s: f32 = parts[2].trim().parse().ok()?;
        return Some(h * 3600.0 + m * 60.0 + s);
    }
    None
}

pub fn probe_duration(ffmpeg: &VerifiedFfmpeg, video: &Path) -> Result<f32, String> {
    let mut spec = crate::ffmpeg::quiet_spec(ffmpeg);
    spec.arg("-i").arg(video);
    let out = crate::ffmpeg::run_spec_quiet(spec, Duration::from_secs(6))?;
    parse_ffmpeg_duration(&String::from_utf8_lossy(&out.stderr))
        .ok_or_else(|| format!("ffmpeg printed no duration for {}", video.display()))
}

pub fn extract_frame_at(
    ffmpeg: &VerifiedFfmpeg,
    video: &Path,
    secs: f32,
    tickets: &AtomicU64,
) -> Result<RgbaImage, String> {
    let png = temp_file(tickets, "flashrail_annotate_frame", "png");
    let mut spec = Spec::new(ffmpeg.path());
    spec.arg("-y");
    if secs > 0.0 {
        spec.args(["-ss", &format!("{secs:.3}")]);
    }
    spec.arg("-i")
        .arg(video)
        .args(["-frames:v", "1", "-update", "1"])
        .arg(&png)
        .stdin(Io::Null)
        .stdout(Io::Null)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);

    let child = spawn_person(&spec).map_err(|e| format!("ffmpeg extract failed: {e}"))?;
    let out = child
        .wait_with_output()
        .map_err(|e| format!("ffmpeg extract wait failed: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&png);
        let why = stderr_tail(&String::from_utf8_lossy(&out.stderr));
        return Err(format!("no frame could be read from {}: {why}", video.display()));
    }
    let decoded = image::open(&png);
    let _ = std::fs::remove_file(&png);
    let frame = decoded.map_err(|e| format!("the extracted frame would not decode: {e}"))?;
    Ok(frame.into_rgba8())
}

/// The frame a seek read, for the time it was asked at.
#[derive(Debug)]
pub struct Seeked {
    pub at: f32,
    pub frame: Result<RgbaImage, String>,
}

/// The editor video's frame at `at` seconds, answered with the time it was asked at. A plain
/// body: it never dispatches or waits on a lane, so a worker job may call it.
pub fn seek_frame(
    ffmpeg: &VerifiedFfmpeg,
    video: &Path,
    at: f32,
    tickets: &AtomicU64,
) -> Seeked {
    Seeked {
        at,
        frame: extract_frame_at(ffmpeg, video, at, tickets),
    }
}

struct SlotClearGuard<'a> {
    slot: &'a Arc<Mutex<Option<ActiveSeek>>>,
    id: u64,
}

impl Drop for SlotClearGuard<'_> {
    fn drop(&mut self) {
        let mut g = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        if g.as_ref().is_some_and(|active| active.id == self.id) {
            *g = None;
        }
    }
}

fn extract_frame_with_slot(
    core: &'static Core,
    ffmpeg: &VerifiedFfmpeg,
    video: &Path,
    secs: f32,
    active_slot: &Arc<Mutex<Option<ActiveSeek>>>,
    seek_id: u64,
    cancel: CancelFlag,
    tickets: &AtomicU64,
) -> Result<RgbaImage, String> {
    let _clear = SlotClearGuard {
        slot: active_slot,
        id: seek_id,
    };
    if cancel.is_cancelled() || core.threads.quitting().requested() {
        return Err(String::from("video seek superseded"));
    }

    let png = temp_file(tickets, "flashrail_seek_frame", "png");
    let mut spec = Spec::new(ffmpeg.path());
    spec.arg("-y");
    if secs > 0.0 {
        spec.args(["-ss", &format!("{secs:.3}")]);
    }
    spec.arg("-i")
        .arg(video)
        .args(["-frames:v", "1", "-update", "1"])
        .arg(&png)
        .stdin(Io::Null)
        .stdout(Io::Null)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);

    let mut helper = core
        .spawn_helper(&spec, None)
        .map_err(|e| format!("ffmpeg seek start failed: {e}"))?;

    let ender = helper.ender().ok();
    {
        let mut g = active_slot.lock().unwrap_or_else(|p| p.into_inner());
        if cancel.is_cancelled() || g.as_ref().is_none_or(|active| active.id != seek_id) {
            drop(g);
            let _ = helper.kill();
            let _ = helper.wait();
            let _ = std::fs::remove_file(&png);
            return Err(String::from("video seek superseded"));
        }
        if let Some(active) = g.as_mut() {
            active.ender = ender;
        }
    }

    let out = match helper.wait_with_output_while(Duration::from_secs(10), &|| {
        !cancel.is_cancelled() && !core.threads.quitting().requested()
    }) {
        Ok(out) => out,
        Err(e) => {
            let _ = std::fs::remove_file(&png);
            if e.kind() == std::io::ErrorKind::Interrupted || cancel.is_cancelled() {
                return Err(String::from("video seek superseded"));
            }
            return Err(format!("ffmpeg seek wait failed: {e}"));
        }
    };
    if !out.status.success() {
        let _ = std::fs::remove_file(&png);
        if cancel.is_cancelled() {
            return Err(String::from("video seek superseded"));
        }
        let why = stderr_tail(&String::from_utf8_lossy(&out.stderr));
        return Err(format!("video seek exited {}: {why}", out.status.0));
    }
    let decoded = image::open(&png);
    let _ = std::fs::remove_file(&png);
    let frame = decoded.map_err(|e| format!("the extracted frame would not decode: {e}"))?;
    Ok(frame.into_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fr-video-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_newest_clip_wins_and_work_files_and_pictures_do_not() {
        let dir = scratch_dir("newest");
        let first = dir.join("a.mp4");
        let second = dir.join("b.mp4");
        std::fs::write(&first, b"1").unwrap();
        std::fs::write(dir.join("c.png"), b"1").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(&second, b"2").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir.join(format!("d.mp4{PART_SUFFIX}")), b"3").unwrap();
        assert_eq!(newest_recording(&dir), Some(second));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_or_missing_folder_has_no_newest_clip() {
        let dir = scratch_dir("empty");
        assert_eq!(newest_recording(&dir), None);
        assert_eq!(newest_recording(&dir.join("not-here")), None);
        assert!(matches!(opened(None, &dir), VideoOpenAnswer::NoRecording));
        assert!(matches!(
            opened(Some(dir.join("gone.mp4")), &dir),
            VideoOpenAnswer::NoRecording
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_gif_counts_as_a_clip() {
        assert!(is_finished_clip(Path::new("clip.GIF")));
        assert!(is_finished_clip(Path::new("clip.mp4")));
        assert!(!is_finished_clip(Path::new("clip.png")));
        assert!(!is_finished_clip(Path::new(&format!("clip.gif{PART_SUFFIX}"))));
    }

    #[test]
    fn the_duration_is_read_from_the_input_banner() {
        let banner = "ffmpeg version 7.1.2\n\
            Input #0, mov,mp4, from 'clip.mp4':\n\
            \x20 Duration: 00:00:12.34, start: 0.000000, bitrate: 2048 kb/s\n";
        let secs = parse_ffmpeg_duration(banner).unwrap();
        assert!((secs - 12.34).abs() < 0.01);
        let long =
            parse_ffmpeg_duration("  Duration: 01:02:03.45, start: 0.000000, bitrate: 5 kb/s\n")
                .unwrap();
        assert!((long - 3723.45).abs() < 0.01);
    }

    #[test]
    fn a_seek_answers_with_the_time_it_was_asked_at() {
        use crate::ffmpeg::{verify_in, FfmpegSeen, TicketCounter};

        let seen = FfmpegSeen::new();
        let tickets = TicketCounter::new();
        let Ok(ffmpeg) = verify_in(Path::new("."), &seen, tickets.as_atomic()) else {
            return;
        };
        let dir = scratch_dir("seek");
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

        let got = seek_frame(&ffmpeg, &clip, 0.5, tickets.as_atomic());
        assert_eq!(got.at, 0.5);
        assert_eq!(got.frame.expect("a frame at half a second").dimensions(), (160, 120));

        let missing = seek_frame(&ffmpeg, &dir.join("gone.mp4"), 0.25, tickets.as_atomic());
        assert_eq!(missing.at, 0.25);
        assert!(missing.frame.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_duration_comes_back_for_na_or_a_missing_line() {
        let broken = "  Duration: N/A, start: 0.000000, bitrate: N/A\n";
        assert!(parse_ffmpeg_duration(broken).is_none());
        assert!(parse_ffmpeg_duration("").is_none());
    }

    #[test]
    fn cancel_inflight_cancels_live_seek_slot_trigger() {
        use crate::helper::spawn_helper;

        let slot = VideoSeekSlot::new();
        let (first_id, first_cancel) = slot.install_trigger();
        assert!(!first_cancel.is_cancelled());

        let (second_id, second_cancel) = slot.install_trigger();
        assert_ne!(first_id, second_id);
        assert!(
            first_cancel.is_cancelled(),
            "a newer seek must cancel the previous trigger"
        );
        assert!(!second_cancel.is_cancelled());

        let mut spec = Spec::new("cmd.exe");
        spec.args(["/C", "ping", "-n", "10", "127.0.0.1"])
            .stdin(Io::Null)
            .stdout(Io::Null)
            .stderr(Io::Piped)
            .creation_flags(CREATE_NO_WINDOW);
        let helper = spawn_helper(None, None, &spec).expect("spawn cmd ping");
        let ender = helper.ender().expect("ender");
        {
            let mut g = slot.active_seek.lock().unwrap();
            g.as_mut().expect("active slot").ender = Some(ender);
        }

        let active_clone = slot.active_seek.clone();
        let cancel_clone = second_cancel.clone();
        let waiter = std::thread::spawn(move || {
            let _clear = SlotClearGuard {
                slot: &active_clone,
                id: second_id,
            };
            helper.wait_with_output_while(Duration::from_secs(10), &|| !cancel_clone.is_cancelled())
        });

        std::thread::sleep(Duration::from_millis(60));
        let started = std::time::Instant::now();
        slot.cancel_inflight();
        assert!(second_cancel.is_cancelled());
        let res = waiter.join().expect("waiter joined");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "cancel_inflight must abort wait_with_output_while promptly"
        );
        assert!(
            res.is_err() || res.as_ref().is_ok_and(|o| !o.status.success()),
            "cancelled seek helper must not report success: {res:?}"
        );
        assert!(slot.active_seek.lock().unwrap().is_none());
    }
}
