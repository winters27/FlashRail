//! Image and video format conversion jobs dispatched onto [`WorkerKind::Convert`].
//!
//! Image conversions read, optionally downscale with Lanczos3, and encode via the
//! `image` crate into a sibling `.part` file committed with a no-replace atomic rename.
//! Video and GIF conversions run FFmpeg exclusively through [`crate::ffmpeg`] and
//! [`crate::helper::spawn_helper`], reusing [`crate::record::args::GifArgs`] for two-pass
//! GIF palettes, honoring [`CancelFlag`], and cleaning up `.part` and temporary graph
//! files on error, cancel, or shutdown.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use image::imageops::FilterType;
use image::ImageFormat;

use crate::atomic_file::{RENAME_BACKOFF, RENAME_TRIES};
use crate::core::Core;
use crate::ffmpeg::{quiet_spec, stderr_tail, temp_file, verify_in, VerifiedFfmpeg};
use crate::file_name::CLAIM_TRIES;
use crate::helper::{Helper, Io, SpawnError, Spec};
use crate::record::args::GifArgs;
use crate::record::contract::{CancelFlag, MoveAnswer};
use crate::record::journal::rename_no_replace_path;
use crate::threads::Threads;
use crate::workers::{AnswerGuard, SettleGuard, WorkerKind, Workers};

/// The kinds of picture Convert image writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureKind {
    Png,
    Jpg,
    Webp,
    Bmp,
}

/// An image conversion job: `src` read, shrunk by `divisor` on both sides if
/// given, and written beside `src` to `dst` as `kind` (`quality` 0..=100 for JPG).
#[derive(Clone, Debug)]
pub struct ConvertImageJob {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub kind: PictureKind,
    pub quality: u8,
    pub divisor: Option<u32>,
    pub stop: CancelFlag,
}

/// A converter's answer, one per job: where the copy went, or why there is none.
#[derive(Debug)]
pub struct Converted(pub Result<PathBuf, String>);

/// Frame rate and size cap for a GIF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GifOpts {
    pub fps: u32,
    /// An FFmpeg `scale=` expression, or `None` for the source size.
    pub scale: Option<&'static str>,
}

/// What GIF recordings use: 15 fps, at most 1280 wide.
pub const GIF_RECORDING: GifOpts = GifOpts {
    fps: 15,
    scale: Some("scale='min(1280,iw)':-2:flags=lanczos"),
};

/// How Convert video makes its copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoPlan {
    /// One FFmpeg run with these arguments.
    Ffmpeg(Vec<String>),
    /// A GIF, in two FFmpeg runs (a palette, then the GIF).
    Gif(GifOpts),
}

/// A video conversion job: `src` turned into `dst` by `plan`. `stop` aborts FFmpeg
/// and deletes any `.part` staging file.
#[derive(Clone, Debug)]
pub struct ConvertJob {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub plan: VideoPlan,
    pub stop: CancelFlag,
}

/// Maximum wall-clock duration allowed for one FFmpeg conversion pass before termination.
const CONVERT_LIMIT: Duration = Duration::from_secs(60 * 60);

/// Where a converted copy of `src` goes: beside it, as
/// `<stem>.flashrail.<ext>`, so the original stays untouched.
pub fn output_beside(src: &Path, ext: &str) -> PathBuf {
    let stem = src
        .file_stem()
        .map_or_else(|| "flashrail".into(), |s| s.to_string_lossy());
    let folder = src
        .parent()
        .map_or_else(std::env::temp_dir, Path::to_path_buf);
    folder.join(format!("{stem}.flashrail.{ext}"))
}

/// Extracts the pixel width cap from a GIF `scale=` filter expression, or `0` for source size.
pub fn gif_width(scale: Option<&str>) -> u32 {
    let Some(expr) = scale else {
        return 0;
    };
    if let Some(after_min) = expr.split("min(").nth(1) {
        let digits: String = after_min
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(w) = digits.parse::<u32>() {
            return w;
        }
    }
    if let Some(after_scale) = expr.strip_prefix("scale=") {
        let digits: String = after_scale
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(w) = digits.parse::<u32>() {
            return w;
        }
    }
    0
}

/// Maps an output video file extension to its FFmpeg muxer name so `.part` staging works.
pub fn muxer_for_ext(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "mp4" => Some("mp4"),
        "mov" => Some("mov"),
        "webm" => Some("webm"),
        "mkv" => Some("matroska"),
        "gif" => Some("gif"),
        _ => None,
    }
}

/// Builds the FFmpeg argument list targeting a `.part` staging path instead of `dst`,
/// injecting `-f <muxer>` so FFmpeg does not try to infer format from `.part`.
pub fn ffmpeg_part_args(args: &[String], dst: &Path, part: &Path) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len() + 4);
    if !args.iter().any(|a| a == "-hide_banner") {
        out.push(OsString::from("-hide_banner"));
    }
    if !args.iter().any(|a| a == "-nostdin") {
        out.push(OsString::from("-nostdin"));
    }
    let body = if args.is_empty() {
        &[][..]
    } else {
        &args[..args.len() - 1]
    };
    for a in body {
        out.push(OsString::from(a));
    }
    let has_f = body.windows(2).any(|w| w[0] == "-f");
    if !has_f {
        if let Some(muxer) = muxer_for_ext(dst) {
            out.push(OsString::from("-f"));
            out.push(OsString::from(muxer));
        }
    }
    out.push(part.as_os_str().to_os_string());
    out
}

/// Staging `.part` path beside `dst` so the final rename stays on the same filesystem volume.
pub fn staging_part_path(dst: &Path, tickets: &AtomicU64) -> PathBuf {
    let name = dst.file_name().map_or_else(
        || "convert".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let n = tickets.fetch_add(1, Ordering::Relaxed);
    let staged = format!(".{name}.{}.{n}.part", std::process::id());
    match dst.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(staged),
        _ => Path::new(".").join(staged),
    }
}

/// RAII cleanup guard that deletes a `.part` or scratch file unless disarmed on success.
struct FileCleanup(Option<PathBuf>);

impl FileCleanup {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for FileCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn candidate_path(dst: &Path, attempt: u32) -> PathBuf {
    if attempt <= 1 {
        return dst.to_path_buf();
    }
    let stem = dst.file_stem().map_or_else(
        || "flashrail".to_owned(),
        |s| s.to_string_lossy().into_owned(),
    );
    let ext = dst.extension().and_then(|e| e.to_str());
    let file_name = match ext {
        Some(e) if !e.is_empty() => format!("{stem} ({attempt}).{e}"),
        _ => format!("{stem} ({attempt})"),
    };
    match dst.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

/// Commits `part` into `dst` (or `<stem> (2).<ext>`, ...) via atomic no-replace rename.
fn commit_part_no_replace(part: &Path, dst: &Path, stop: &CancelFlag) -> Result<PathBuf, String> {
    for attempt in 1..=CLAIM_TRIES {
        if stop.is_cancelled() {
            return Err("cancelled".to_owned());
        }
        let target = candidate_path(dst, attempt);
        let mut busy_tries = 0u32;
        loop {
            match rename_no_replace_path(part, &target) {
                MoveAnswer::Moved => return Ok(target),
                MoveAnswer::Taken => break,
                MoveAnswer::Busy if busy_tries + 1 < RENAME_TRIES => {
                    busy_tries += 1;
                    if stop.is_cancelled() {
                        return Err("cancelled".to_owned());
                    }
                    std::thread::sleep(RENAME_BACKOFF);
                }
                other => {
                    return Err(format!(
                        "Couldn't place the converted file at {}: {other:?}",
                        target.display()
                    ));
                }
            }
        }
    }
    Err("No free output file name was available.".to_owned())
}

/// Converts an image synchronously into a sibling `.part` file and commits via no-replace rename.
pub fn write_converted_with(job: &ConvertImageJob, tickets: &AtomicU64) -> Result<PathBuf, String> {
    if job.stop.is_cancelled() {
        return Err("cancelled".to_owned());
    }
    let mut picture = image::open(&job.src).map_err(|e| format!("Couldn't read the image: {e}"))?;
    if job.stop.is_cancelled() {
        return Err("cancelled".to_owned());
    }
    if let Some(d) = job.divisor {
        let d = d.max(1);
        let (w, h) = ((picture.width() / d).max(1), (picture.height() / d).max(1));
        picture = picture.resize(w, h, FilterType::Lanczos3);
    }
    if job.stop.is_cancelled() {
        return Err("cancelled".to_owned());
    }
    let part = staging_part_path(&job.dst, tickets);
    let mut cleanup = FileCleanup::new(part.clone());
    let saved = (|| -> Result<(), String> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|e| e.to_string())?;
        let mut writer = BufWriter::new(file);
        match job.kind {
            PictureKind::Png => picture
                .write_to(&mut writer, ImageFormat::Png)
                .map_err(|e| e.to_string())?,
            PictureKind::Bmp => picture
                .write_to(&mut writer, ImageFormat::Bmp)
                .map_err(|e| e.to_string())?,
            PictureKind::Webp => picture
                .write_to(&mut writer, ImageFormat::WebP)
                .map_err(|e| e.to_string())?,
            PictureKind::Jpg => {
                let rgb = picture.to_rgb8();
                let mut encoder =
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, job.quality);
                encoder
                    .encode(
                        rgb.as_raw(),
                        rgb.width(),
                        rgb.height(),
                        image::ExtendedColorType::Rgb8,
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        writer.flush().map_err(|e| e.to_string())?;
        writer
            .into_inner()
            .map_err(|e| e.into_error().to_string())?
            .sync_all()
            .map_err(|e| e.to_string())
    })();
    if let Err(e) = saved {
        return Err(format!("Couldn't save the image: {e}"));
    }
    let landed = commit_part_no_replace(&part, &job.dst, &job.stop)?;
    cleanup.disarm();
    Ok(landed)
}

/// Runs one FFmpeg pass through `spawn` (`Core::spawn_helper` / `helper::spawn_helper`),
/// honoring `stop` by killing the helper cleanly.
pub fn run_ffmpeg_with(
    spawn: &dyn Fn(&Spec) -> Result<Helper, SpawnError>,
    ffmpeg: &VerifiedFfmpeg,
    args: &[OsString],
    stop: &CancelFlag,
) -> Result<(), String> {
    if stop.is_cancelled() {
        return Err("cancelled".to_owned());
    }
    let mut spec = quiet_spec(ffmpeg);
    spec.args(args)
        .stdin(Io::Null)
        .stdout(Io::Null)
        .stderr(Io::Piped);
    let helper = spawn(&spec).map_err(|e| format!("ffmpeg couldn't start: {e}"))?;
    let out = match helper.wait_with_output_while(CONVERT_LIMIT, &|| !stop.is_cancelled()) {
        Ok(out) => out,
        Err(e) if stop.is_cancelled() || e.kind() == std::io::ErrorKind::Interrupted => {
            return Err("cancelled".to_owned());
        }
        Err(e) => return Err(format!("ffmpeg failed: {e}")),
    };
    if stop.is_cancelled() {
        return Err("cancelled".to_owned());
    }
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail = stderr_tail(&stderr);
        let msg = if tail.is_empty() {
            "failed".to_owned()
        } else {
            tail
        };
        Err(format!("ffmpeg: {msg}"))
    }
}

/// Runs a video or two-pass GIF conversion into a sibling `.part` file and commits via no-replace rename.
pub fn convert_video_with(
    spawn: &dyn Fn(&Spec) -> Result<Helper, SpawnError>,
    ffmpeg: &VerifiedFfmpeg,
    tickets: &AtomicU64,
    job: &ConvertJob,
) -> Result<PathBuf, String> {
    if job.stop.is_cancelled() {
        return Err("cancelled".to_owned());
    }
    let part = staging_part_path(&job.dst, tickets);
    let mut part_guard = FileCleanup::new(part.clone());
    match &job.plan {
        VideoPlan::Gif(opts) => {
            let width = gif_width(opts.scale);
            let p1_graph = temp_file(tickets, "flashrail_convert_gif_p1", "txt");
            let p2_graph = temp_file(tickets, "flashrail_convert_gif_p2", "txt");
            let palette = temp_file(tickets, "flashrail_convert_gif_pal", "png");
            let _g1 = FileCleanup::new(p1_graph.clone());
            let _g2 = FileCleanup::new(p2_graph.clone());
            let _pal = FileCleanup::new(palette.clone());
            std::fs::write(&p1_graph, GifArgs::palette_graph(opts.fps, width))
                .map_err(|e| format!("Couldn't write the GIF palette filter: {e}"))?;
            std::fs::write(&p2_graph, GifArgs::render_graph(opts.fps, width))
                .map_err(|e| format!("Couldn't write the GIF render filter: {e}"))?;
            let pass1 = GifArgs::pass1(&job.src, &p1_graph, &palette);
            run_ffmpeg_with(spawn, ffmpeg, &pass1, &job.stop)?;
            let pass2 = GifArgs::pass2(&job.src, &palette, &p2_graph, &part);
            run_ffmpeg_with(spawn, ffmpeg, &pass2, &job.stop)?;
        }
        VideoPlan::Ffmpeg(args) => {
            let staged_args = ffmpeg_part_args(args, &job.dst, &part);
            run_ffmpeg_with(spawn, ffmpeg, &staged_args, &job.stop)?;
        }
    }
    let landed = commit_part_no_replace(&part, &job.dst, &job.stop)?;
    part_guard.disarm();
    Ok(landed)
}

/// Dispatches an image conversion job onto `WorkerKind::Convert`. If the worker pool is
/// stopping, answers immediately on `reply` and calls `wake`.
pub fn dispatch_image(
    core: &'static Core,
    job: ConvertImageJob,
    reply: mpsc::Sender<Converted>,
    wake: impl Fn() + Send + Sync + 'static,
) {
    let tickets = core.recording.tickets().as_atomic();
    dispatch_image_on(&core.workers, &core.threads, tickets, job, reply, wake);
}

struct WakeOnDrop<F: Fn()>(std::sync::Arc<F>);

impl<F: Fn()> Drop for WakeOnDrop<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn dispatch_image_on(
    workers: &Workers,
    threads: &Threads,
    tickets: &'static AtomicU64,
    job: ConvertImageJob,
    reply: mpsc::Sender<Converted>,
    wake: impl Fn() + Send + Sync + 'static,
) {
    let wake = std::sync::Arc::new(wake);
    let fail_reply = reply.clone();
    let fail_wake = wake.clone();
    let on_quit = job.stop.clone();
    let started = workers.dispatch(threads, WorkerKind::Convert, move || {
        // Declared before `answer` so reverse drop order delivers the answer before waking.
        let _wake = WakeOnDrop(wake);
        let answer = AnswerGuard::new(reply, || {
            Converted(Err("The conversion stopped unexpectedly.".to_owned()))
        });
        let stop = job.stop.clone();
        let settle = SettleGuard::new(move || {
            stop.cancel();
            crate::say!("image conversion ended without finishing");
        });
        let made = write_converted_with(&job, tickets);
        settle.complete();
        answer.answer(Converted(made));
    });
    match started {
        Ok(()) => {
            threads.quitting().on_raise(move || on_quit.cancel());
        }
        Err(why) => {
            let _ = fail_reply.send(Converted(Err(why)));
            fail_wake();
        }
    }
}

/// Dispatches a video or GIF conversion job onto `WorkerKind::Convert`. Verifies FFmpeg on
/// the worker thread, honors `job.stop`, and cancels automatically on `Core` shutdown.
pub fn dispatch_video(
    core: &'static Core,
    job: ConvertJob,
    reply: mpsc::Sender<Converted>,
    wake: impl Fn() + Send + Sync + 'static,
) {
    let tickets = core.recording.tickets().as_atomic();
    let wake = std::sync::Arc::new(wake);
    let fail_reply = reply.clone();
    let fail_wake = wake.clone();
    let on_quit = job.stop.clone();
    let started = core
        .workers
        .dispatch(&core.threads, WorkerKind::Convert, move || {
            let _wake = WakeOnDrop(wake);
            let answer = AnswerGuard::new(reply, || {
                Converted(Err("The conversion stopped unexpectedly.".to_owned()))
            });
            let stop = job.stop.clone();
            let settle = SettleGuard::new(move || {
                stop.cancel();
                crate::say!("video conversion ended without finishing");
            });
            let spawn = |spec: &Spec| core.spawn_helper(spec, None);
            let made = verify_in(core.paths.data_dir(), core.recording.ffmpeg_seen(), tickets)
                .map_err(|fault| fault.words())
                .and_then(|ffmpeg| convert_video_with(&spawn, &ffmpeg, tickets, &job));
            settle.complete();
            answer.answer(Converted(made));
        });
    match started {
        Ok(()) => {
            core.threads.quitting().on_raise(move || on_quit.cancel());
        }
        Err(why) => {
            let _ = fail_reply.send(Converted(Err(why)));
            fail_wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffmpeg::TicketCounter;
    use std::time::Instant;

    #[test]
    fn output_beside_uses_flashrail_tag_and_temp_fallback() {
        let src = Path::new("shots").join("cat.final.png");
        assert_eq!(
            output_beside(&src, "webp"),
            Path::new("shots").join("cat.final.flashrail.webp")
        );
        assert_eq!(
            output_beside(Path::new(""), "jpg"),
            std::env::temp_dir().join("flashrail.flashrail.jpg")
        );
    }

    #[test]
    fn every_image_kind_round_trips_shrinks_and_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("fr-convert-image-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.png");
        image::RgbaImage::from_fn(16, 12, |x, y| {
            image::Rgba([x as u8 * 15, y as u8 * 20, 90, 255])
        })
        .save(&src)
        .unwrap();

        let tickets = TicketCounter::new();
        for (kind, ext, divisor, want, format) in [
            (PictureKind::Png, "png", None, (16, 12), ImageFormat::Png),
            (PictureKind::Jpg, "jpg", Some(2), (8, 6), ImageFormat::Jpeg),
            (
                PictureKind::Webp,
                "webp",
                Some(2),
                (8, 6),
                ImageFormat::WebP,
            ),
            (PictureKind::Bmp, "bmp", Some(4), (4, 3), ImageFormat::Bmp),
        ] {
            let dst = output_beside(&src, ext);
            let job = ConvertImageJob {
                src: src.clone(),
                dst: dst.clone(),
                kind,
                quality: 90,
                divisor,
                stop: CancelFlag::new(),
            };
            let landed = write_converted_with(&job, tickets.as_atomic()).unwrap();
            assert_eq!(landed, dst);
            let bytes = std::fs::read(&landed).unwrap();
            assert_eq!(
                image::guess_format(&bytes).unwrap(),
                format,
                "{kind:?} wrote the wrong format"
            );
            let back = image::load_from_memory(&bytes).unwrap();
            assert_eq!((back.width(), back.height()), want, "{kind:?}");
        }

        // Running PNG -> WebP /2 a second time must not overwrite the existing copy.
        let webp_dst = output_beside(&src, "webp");
        let second = write_converted_with(
            &ConvertImageJob {
                src: src.clone(),
                dst: webp_dst.clone(),
                kind: PictureKind::Webp,
                quality: 90,
                divisor: Some(2),
                stop: CancelFlag::new(),
            },
            tickets.as_atomic(),
        )
        .unwrap();
        assert_eq!(second, dir.join("in.flashrail (2).webp"));

        // Zero `.part` files left behind.
        let parts: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "part"))
            .collect();
        assert!(parts.is_empty(), "leftover .part files: {parts:?}");

        let missing = write_converted_with(
            &ConvertImageJob {
                src: dir.join("gone.png"),
                dst: dir.join("gone.flashrail.png"),
                kind: PictureKind::Png,
                quality: 90,
                divisor: None,
                stop: CancelFlag::new(),
            },
            tickets.as_atomic(),
        );
        assert!(missing.unwrap_err().starts_with("Couldn't read the image"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gif_and_video_args_reuse_record_palette_args_and_inject_muxer_for_part() {
        assert_eq!(gif_width(GIF_RECORDING.scale), 1280);
        assert_eq!(gif_width(Some("scale='min(1920,iw)':'-2'")), 1920);
        assert_eq!(gif_width(Some("scale='min(854,iw)':'-2'")), 854);
        assert_eq!(gif_width(None), 0);

        let p1 = GifArgs::palette_graph(12, gif_width(Some("scale='min(1280,iw)':'-2'")));
        assert!(p1.contains("fps=12") && p1.contains("scale=1280:") && p1.contains("palettegen"));
        let p2 = GifArgs::render_graph(12, gif_width(Some("scale='min(1280,iw)':'-2'")));
        assert!(p2.contains("fps=12") && p2.contains("[1:v]paletteuse=dither=sierra2_4a"));

        let pass1 = GifArgs::pass1(Path::new("in.mp4"), Path::new("g1.txt"), Path::new("p.png"));
        assert!(pass1.iter().any(|a| a == "-/filter_complex"));
        let pass2 = GifArgs::pass2(
            Path::new("in.mp4"),
            Path::new("p.png"),
            Path::new("g2.txt"),
            Path::new(".out.gif.part"),
        );
        let f_pos = pass2.iter().position(|a| a == "-f").unwrap();
        assert_eq!(pass2[f_pos + 1], "gif");
        assert_eq!(pass2.last().unwrap(), ".out.gif.part");

        for (ext, want_muxer) in [
            ("mp4", "mp4"),
            ("mov", "mov"),
            ("webm", "webm"),
            ("mkv", "matroska"),
        ] {
            let dst = PathBuf::from(format!("clip.flashrail.{ext}"));
            let part = PathBuf::from(format!(".clip.flashrail.{ext}.1.part"));
            let raw = vec![
                "-y".to_owned(),
                "-i".to_owned(),
                "clip.mp4".to_owned(),
                "-c".to_owned(),
                "copy".to_owned(),
                dst.to_string_lossy().into_owned(),
            ];
            let staged = ffmpeg_part_args(&raw, &dst, &part);
            let idx = staged.iter().position(|a| a == "-f").unwrap();
            assert_eq!(staged[idx + 1], want_muxer);
            assert_eq!(staged.last().unwrap(), part.as_os_str());
        }
    }

    #[test]
    fn cancel_kills_helper_and_deletes_part_cleanly() {
        let dir = std::env::temp_dir().join(format!("fr-convert-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("in.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]))
            .save(&src)
            .unwrap();
        let tickets = TicketCounter::new();

        // Pre-cancelled image job writes neither `.part` nor final file.
        let stop = CancelFlag::new();
        stop.cancel();
        let dst = output_beside(&src, "webp");
        let res = write_converted_with(
            &ConvertImageJob {
                src: src.clone(),
                dst: dst.clone(),
                kind: PictureKind::Webp,
                quality: 90,
                divisor: Some(2),
                stop,
            },
            tickets.as_atomic(),
        );
        assert_eq!(res.unwrap_err(), "cancelled");
        assert!(!dst.exists());

        // Mid-flight helper cancellation kills child process promptly and removes `.part`.
        let part_dst = dir.join("clip.flashrail.mp4");
        let mid_stop = CancelFlag::new();
        let trigger = mid_stop.clone();
        let part_created = staging_part_path(&part_dst, tickets.as_atomic());
        std::fs::write(&part_created, b"partial-video-bytes").unwrap();
        let guard_check = part_created.clone();

        let fake_ffmpeg = VerifiedFfmpeg::checked(PathBuf::from("cmd.exe"));
        let spawn = |spec: &Spec| crate::helper::spawn_helper(None, None, spec);
        let started = Instant::now();
        let cancel_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            trigger.cancel();
        });
        let run_res = {
            let _cleanup = FileCleanup::new(part_created);
            run_ffmpeg_with(
                &spawn,
                &fake_ffmpeg,
                &[
                    OsString::from("/c"),
                    OsString::from("ping -n 30 127.0.0.1 >nul"),
                ],
                &mid_stop,
            )
        };
        cancel_thread.join().unwrap();
        assert_eq!(run_res.unwrap_err(), "cancelled");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "helper took too long to terminate on cancel: {:?}",
            started.elapsed()
        );
        assert!(
            !guard_check.exists(),
            ".part file must be deleted on cancel"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn convert_dispatch_runs_on_convert_lane_and_answers_failure_when_stopping() {
        let dir = std::env::temp_dir().join(format!("fr-convert-lane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("shot.png");
        image::RgbaImage::from_pixel(12, 8, image::Rgba([50, 100, 150, 255]))
            .save(&src)
            .unwrap();
        let dst = output_beside(&src, "webp");

        let threads = Threads::new().expect("threads");
        let workers = Workers::new();
        let tickets: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(1)));
        let (tx, rx) = mpsc::channel();
        let (wake_tx, wake_rx) = mpsc::channel();
        dispatch_image_on(
            &workers,
            &threads,
            tickets,
            ConvertImageJob {
                src: src.clone(),
                dst: dst.clone(),
                kind: PictureKind::Webp,
                quality: 90,
                divisor: Some(2),
                stop: CancelFlag::new(),
            },
            tx,
            move || {
                let _ = wake_tx.send(());
            },
        );
        let Converted(done) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(done.unwrap(), dst);
        wake_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("wake callback ran");
        assert!(threads
            .live()
            .iter()
            .any(|(name, _)| name == WorkerKind::Convert.thread_name()));

        workers.close_all();
        let report = threads.stop_all(Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");

        // Dispatching after stop must immediately answer with Err on its channel.
        let (tx2, rx2) = mpsc::channel();
        dispatch_image_on(
            &workers,
            &threads,
            tickets,
            ConvertImageJob {
                src,
                dst,
                kind: PictureKind::Jpg,
                quality: 90,
                divisor: None,
                stop: CancelFlag::new(),
            },
            tx2,
            || {},
        );
        assert!(matches!(rx2.try_recv(), Ok(Converted(Err(_)))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
