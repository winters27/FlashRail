//! Finisher abstraction for scanning MKV parts, combining trimmed segments via FFmpeg,
//! and producing final MP4/MKV or two-pass GIF files cleanly inside [`gif_work`] / work folders.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ffmpeg::{run_spec_quiet, VerifiedFfmpeg};
use crate::record::args::{FinishArgs, GifArgs, JoinPart, ScanArgs};
use crate::record::contract::RecordFormat;
use crate::record::journal::{CloseFs, FinishFormat, GifHand};
use crate::record::timeline::{part_facts, Scan};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scanned {
    Frames,
    NoFrames,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finished {
    Done,
    FreeSpace,
    Failed,
    Stopped,
}

/// Abstract finisher backend (real FFmpeg or fake copier for crash-model tests).
pub trait Finisher {
    fn room(&mut self, fs: &mut dyn CloseFs, parts: &[PathBuf], out_dir: &Path) -> bool;
    fn scan(&mut self, fs: &mut dyn CloseFs, parts: &[PathBuf], go: Option<Duration>) -> Scanned;
    fn finish(
        &mut self,
        fs: &mut dyn CloseFs,
        parts: &[PathBuf],
        role_dir: &Path,
        out: &Path,
        format: FinishFormat,
    ) -> Finished;
    fn gif(
        &mut self,
        fs: &mut dyn CloseFs,
        parts: &[PathBuf],
        role_dir: &Path,
        out: &Path,
        hand: GifHand,
    ) -> Finished;
}

/// Real FFmpeg-backed finisher with cancellation checks.
pub struct FfmpegFinisher<'a> {
    ffmpeg: VerifiedFfmpeg,
    fps: u32,
    kbps: u32,
    scratch: PathBuf,
    stop: &'a dyn Fn() -> bool,
    cancelled: Option<&'a dyn Fn() -> bool>,
    scans: Vec<Scan>,
}

impl<'a> FfmpegFinisher<'a> {
    pub fn new(
        ffmpeg: VerifiedFfmpeg,
        fps: u32,
        kbps: u32,
        scratch: PathBuf,
        stop: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            ffmpeg,
            fps,
            kbps,
            scratch,
            stop,
            cancelled: None,
            scans: Vec::new(),
        }
    }

    pub fn cancelled_by(mut self, cancelled: &'a dyn Fn() -> bool) -> Self {
        self.cancelled = Some(cancelled);
        self
    }

    fn stopped(&self) -> bool {
        (self.stop)() || self.cancelled.is_some_and(|f| f())
    }
}

impl Finisher for FfmpegFinisher<'_> {
    fn room(&mut self, _fs: &mut dyn CloseFs, parts: &[PathBuf], out_dir: &Path) -> bool {
        let total_src: u64 = parts
            .iter()
            .map(|p| std::fs::metadata(p).map_or(0, |m| m.len()))
            .sum();
        let need = total_src.saturating_mul(2).max(16 * 1024 * 1024);
        free_space_bytes(out_dir).is_none_or(|avail| avail >= need)
    }

    fn scan(&mut self, fs: &mut dyn CloseFs, parts: &[PathBuf], _go: Option<Duration>) -> Scanned {
        self.scans.clear();
        let mut total_frames = 0usize;
        for part in parts {
            if self.stopped() || fs.stop_requested() {
                return Scanned::NoFrames;
            }
            let mut spec = crate::ffmpeg::quiet_spec(&self.ffmpeg);
            spec.args(ScanArgs::build(part));
            if let Ok(out) = run_spec_quiet(spec, Duration::from_secs(30)) {
                if out.status.success() {
                    if let Ok(parsed) = Scan::read(&String::from_utf8_lossy(&out.stdout)) {
                        total_frames += parsed.video.len();
                        self.scans.push(parsed);
                        continue;
                    }
                }
            }
            self.scans.push(Scan::default());
        }
        if total_frames > 0 {
            Scanned::Frames
        } else {
            Scanned::NoFrames
        }
    }

    fn finish(
        &mut self,
        fs: &mut dyn CloseFs,
        parts: &[PathBuf],
        role_dir: &Path,
        out: &Path,
        format: FinishFormat,
    ) -> Finished {
        if self.stopped() || fs.stop_requested() {
            return Finished::Stopped;
        }
        if parts.is_empty() {
            return Finished::Failed;
        }
        let _ = std::fs::create_dir_all(&self.scratch);
        let _ = std::fs::create_dir_all(role_dir);

        if self.scans.len() != parts.len() {
            let _ = self.scan(fs, parts, None);
        }

        let mut join_parts = Vec::with_capacity(parts.len());
        let mut max_tracks = 0usize;
        for (idx, p) in parts.iter().enumerate() {
            let scan = self.scans.get(idx).cloned().unwrap_or_default();
            let pf = part_facts(&scan, self.fps, None);
            max_tracks = max_tracks.max(pf.audio_tracks);
            join_parts.push(JoinPart {
                path: p.clone(),
                cut_ticks: pf.cut_ticks,
                length_secs: pf.length_secs,
                audio_tracks: pf.audio_tracks,
            });
        }

        let graph_text = FinishArgs::graph(&join_parts, max_tracks);
        let graph_file = self.scratch.join("finish-graph.txt");
        if std::fs::write(&graph_file, graph_text).is_err() {
            return Finished::Failed;
        }

        let rec_fmt = match format {
            FinishFormat::Mp4 => RecordFormat::Mp4,
            FinishFormat::Mkv => RecordFormat::Mkv,
        };
        let mut spec = crate::ffmpeg::quiet_spec(&self.ffmpeg);
        spec.args(FinishArgs::build(
            &join_parts,
            max_tracks,
            &graph_file,
            self.kbps,
            rec_fmt,
            out,
        ));
        let res = run_spec_quiet(spec, Duration::from_secs(180));
        let _ = std::fs::remove_file(&graph_file);

        if self.stopped() || fs.stop_requested() {
            return Finished::Stopped;
        }
        match res {
            Ok(o) if o.status.success() && out.is_file() => Finished::Done,
            _ => {
                if free_space_bytes(out.parent().unwrap_or(out))
                    .is_some_and(|avail| avail < 4 * 1024 * 1024)
                {
                    Finished::FreeSpace
                } else {
                    Finished::Failed
                }
            }
        }
    }

    fn gif(
        &mut self,
        fs: &mut dyn CloseFs,
        parts: &[PathBuf],
        role_dir: &Path,
        out: &Path,
        hand: GifHand,
    ) -> Finished {
        if self.stopped() || fs.stop_requested() {
            return Finished::Stopped;
        }
        let work_dir = if hand.work_dir.as_os_str().is_empty() {
            self.scratch.clone()
        } else {
            hand.work_dir.clone()
        };
        let _ = std::fs::create_dir_all(&work_dir);
        let pre_mp4 = work_dir.join("gif-source.mp4");
        if self.finish(fs, parts, role_dir, &pre_mp4, FinishFormat::Mp4) != Finished::Done {
            let _ = std::fs::remove_file(&pre_mp4);
            return Finished::Failed;
        }

        let p1_graph = work_dir.join("gif-pass1.txt");
        let p2_graph = work_dir.join("gif-pass2.txt");
        let palette = work_dir.join("gif-palette.png");
        let fps = hand.fps.max(5);
        let width = hand.width;

        let ok_files = std::fs::write(&p1_graph, GifArgs::palette_graph(fps, width)).is_ok()
            && std::fs::write(&p2_graph, GifArgs::render_graph(fps, width)).is_ok();
        if !ok_files {
            let _ = std::fs::remove_file(&pre_mp4);
            return Finished::Failed;
        }

        let mut spec1 = crate::ffmpeg::quiet_spec(&self.ffmpeg);
        spec1.args(GifArgs::pass1(&pre_mp4, &p1_graph, &palette));
        let r1 = run_spec_quiet(spec1, Duration::from_secs(120));
        if self.stopped() || fs.stop_requested() {
            let _ = std::fs::remove_file(&pre_mp4);
            let _ = std::fs::remove_file(&p1_graph);
            let _ = std::fs::remove_file(&p2_graph);
            let _ = std::fs::remove_file(&palette);
            return Finished::Stopped;
        }
        let mut status = Finished::Failed;
        if r1.is_ok_and(|o| o.status.success() && palette.is_file()) {
            let mut spec2 = crate::ffmpeg::quiet_spec(&self.ffmpeg);
            spec2.args(GifArgs::pass2(&pre_mp4, &palette, &p2_graph, out));
            if let Ok(o2) = run_spec_quiet(spec2, Duration::from_secs(180)) {
                if o2.status.success() && out.is_file() {
                    status = Finished::Done;
                }
            }
        }
        let _ = std::fs::remove_file(&pre_mp4);
        let _ = std::fs::remove_file(&p1_graph);
        let _ = std::fs::remove_file(&p2_graph);
        let _ = std::fs::remove_file(&palette);
        status
    }
}

pub fn free_space_bytes(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let check = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        let wide: Vec<u16> = check.as_os_str().encode_wide().chain([0]).collect();
        let mut avail = 0u64;
        unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut avail), None, None) }
            .ok()
            .map(|()| avail)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}
