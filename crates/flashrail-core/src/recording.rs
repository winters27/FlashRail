//! Native screen video & GIF recording engine ported from Snapflare.
//!
//! Runs FFmpeg strictly through [`crate::helper::Spec`] and
//! [`Core::spawn_helper`] (never `Command::new` directly, keeping FlashRail's
//! pipe-inheritance invariant and session job cleanup intact).
//!
//! Key safety & physical-truth guarantees:
//! - **Real segment-based Pause / Resume:** pausing gracefully closes the
//!   active FFmpeg segment (`q\n`) so zero frames are filmed while paused;
//!   resuming starts a fresh segment and Stop concatenates all segments via
//!   FFmpeg's concat demuxer.
//! - **Real 1-frame hardware encoder probe:** validates each candidate GPU
//!   encoder (`h264_nvenc`, `h264_amf`, `h264_qsv`, `h264_mf`) with an actual
//!   1-frame null-sink encode before selecting it, falling back cleanly to
//!   `libx264`.
//! - **Early-exit watchdog & Drop cleanup:** `ActiveSession::drop` kills any
//!   live `Helper` child so FFmpeg can never be orphaned on cancel, `Alt+F4`,
//!   Private Mode, or shutdown; `snapshot()` polls `child.try_wait()` to report
//!   early FFmpeg crashes immediately instead of ticking forever at `0 B`.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::commands::system::Region;
use crate::helper::{Helper, Io, Spec, CREATE_NO_WINDOW};

// ---------------------------------------------------------------------------
// Configuration & State Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecordFormat {
    #[default]
    Mp4,
    Mkv,
    Gif,
}

impl RecordFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Gif => "gif",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
            Self::Gif => "GIF",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecordQuality {
    Low,
    #[default]
    Medium,
    High,
}

impl RecordQuality {
    /// CRF/CQ value for H.264 encoding (lower is higher quality).
    pub fn crf(self) -> u32 {
        match self {
            Self::Low => 28,
            Self::Medium => 22,
            Self::High => 17,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EncoderKind {
    Nvenc,
    Amf,
    Qsv,
    MediaFoundation,
    #[default]
    Libx264,
}

impl EncoderKind {
    pub const HARDWARE_ORDER: [EncoderKind; 4] = [
        EncoderKind::Nvenc,
        EncoderKind::Amf,
        EncoderKind::Qsv,
        EncoderKind::MediaFoundation,
    ];

    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Nvenc => "h264_nvenc",
            Self::Amf => "h264_amf",
            Self::Qsv => "h264_qsv",
            Self::MediaFoundation => "h264_mf",
            Self::Libx264 => "libx264",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Nvenc => "NVENC",
            Self::Amf => "AMF",
            Self::Qsv => "QSV",
            Self::MediaFoundation => "MF",
            Self::Libx264 => "x264",
        }
    }

    pub fn pixel_format(self) -> &'static str {
        match self {
            Self::Libx264 => "yuv420p",
            _ => "nv12",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordConfig {
    pub region: Option<Region>,
    pub format: RecordFormat,
    pub fps: u32,
    pub quality: RecordQuality,
    pub encoder: EncoderKind,
    pub include_cursor: bool,
    pub countdown_secs: u8,
    pub click_rings: bool,
    pub gif_fps: u32,
    pub gif_width: u32,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            region: None,
            format: RecordFormat::Mp4,
            fps: 60,
            quality: RecordQuality::Medium,
            encoder: EncoderKind::Libx264,
            include_cursor: true,
            countdown_secs: 3,
            click_rings: true,
            gif_fps: 15,
            gif_width: 960,
        }
    }
}

impl RecordConfig {
    pub fn capture_fps(&self) -> u32 {
        match self.format {
            RecordFormat::Gif => self.gif_fps.clamp(5, 30),
            RecordFormat::Mp4 | RecordFormat::Mkv => self.fps.clamp(10, 120),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordPhase {
    Idle,
    Countdown { remaining: u8 },
    Recording,
    Paused,
    Finalizing,
    Done { path: PathBuf, bytes: u64 },
    Failed(String),
}

/// Snapshot read by the native GPUI Recording HUD on every tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordSnapshot {
    pub phase: RecordPhase,
    pub config: RecordConfig,
    pub elapsed_ms: u64,
    pub bytes_written: u64,
    pub encoder_badge: &'static str,
    pub ffmpeg_found: bool,
    pub output_path: Option<PathBuf>,
}

impl Default for RecordSnapshot {
    fn default() -> Self {
        Self {
            phase: RecordPhase::Idle,
            config: RecordConfig::default(),
            elapsed_ms: 0,
            bytes_written: 0,
            encoder_badge: EncoderKind::Libx264.badge(),
            ffmpeg_found: false,
            output_path: None,
        }
    }
}

// ---------------------------------------------------------------------------
// FFmpeg Discovery, Hardware Probing, and Argument Builders
// ---------------------------------------------------------------------------

/// Locates `ffmpeg.exe` beside FlashRail's data folder or `PATH`.
pub fn find_ffmpeg(data_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        data_dir.join("bin").join("ffmpeg.exe"),
        data_dir.join("ffmpeg.exe"),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let exe = dir.join("ffmpeg.exe");
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

/// Lists candidate encoders present in `ffmpeg -hide_banner -encoders` output in
/// priority order (`Nvenc -> Amf -> Qsv -> MediaFoundation -> Libx264`).
pub fn candidate_encoders_from_list(stdout: &str) -> Vec<EncoderKind> {
    let all = [
        EncoderKind::Nvenc,
        EncoderKind::Amf,
        EncoderKind::Qsv,
        EncoderKind::MediaFoundation,
        EncoderKind::Libx264,
    ];
    let mut found = Vec::new();
    for kind in all {
        let name = kind.ffmpeg_name();
        if stdout
            .lines()
            .any(|line| line.split_whitespace().any(|tok| tok == name))
        {
            found.push(kind);
        }
    }
    if found.is_empty() {
        found.push(EncoderKind::Libx264);
    }
    found
}

/// Picks the first encoder listed (pure helper for unit tests).
pub fn pick_encoder_from_list(stdout: &str) -> EncoderKind {
    candidate_encoders_from_list(stdout)
        .into_iter()
        .next()
        .unwrap_or(EncoderKind::Libx264)
}

/// Probes available H.264 encoders by verifying each listed hardware encoder
/// with a real 1-frame null-sink encode via [`Core::spawn_helper`].
/// Prevents selecting `h264_nvenc` on non-NVIDIA systems where standard FFmpeg
/// builds list NVENC in `-encoders` even though no NVIDIA GPU is installed.
pub fn probe_encoder(core: &'static crate::core::Core, ffmpeg: &Path) -> EncoderKind {
    let mut spec = Spec::new(ffmpeg);
    spec.arg("-hide_banner")
        .arg("-encoders")
        .stdout(Io::Piped)
        .stderr(Io::Null)
        .creation_flags(CREATE_NO_WINDOW);
    let listed = match core.spawn_helper(&spec, None) {
        Ok(child) => child
            .wait_with_output(Duration::from_secs(3))
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default(),
        Err(_) => return EncoderKind::Libx264,
    };

    for kind in candidate_encoders_from_list(&listed) {
        if kind == EncoderKind::Libx264 {
            return EncoderKind::Libx264;
        }
        if verify_encoder_one_frame(core, ffmpeg, kind) {
            return kind;
        }
    }
    EncoderKind::Libx264
}

fn verify_encoder_one_frame(
    core: &'static crate::core::Core,
    ffmpeg: &Path,
    kind: EncoderKind,
) -> bool {
    let mut spec = Spec::new(ffmpeg);
    for a in [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=256x256:d=0.04",
        "-frames:v",
        "1",
        "-c:v",
        kind.ffmpeg_name(),
        "-pix_fmt",
        kind.pixel_format(),
        "-f",
        "null",
        "-",
    ] {
        spec.arg(a);
    }
    spec.stdin(Io::Null)
        .stdout(Io::Null)
        .stderr(Io::Null)
        .creation_flags(CREATE_NO_WINDOW);
    let Ok(child) = core.spawn_helper(&spec, None) else {
        return false;
    };
    child
        .wait_with_output(Duration::from_secs(4))
        .is_ok_and(|o| o.status.success())
}

/// Builds the FFmpeg argument vector for recording one segment via `gdigrab`.
/// Rounds odd capture dimensions DOWN to even pixels so selections touching the
/// right or bottom screen edge never exceed desktop bounds (`gdigrab` refuses
/// rectangles extending even 1 px past desktop bounds).
pub fn build_record_args(config: &RecordConfig, work_path: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let push = |args: &mut Vec<OsString>, s: &str| args.push(OsString::from(s));

    push(&mut args, "-y");
    push(&mut args, "-hide_banner");
    push(&mut args, "-loglevel");
    push(&mut args, "error");
    push(&mut args, "-f");
    push(&mut args, "gdigrab");
    push(&mut args, "-framerate");
    push(&mut args, &config.capture_fps().to_string());
    push(&mut args, "-draw_mouse");
    push(&mut args, if config.include_cursor { "1" } else { "0" });

    let mut small_region = false;
    if let Some(r) = config.region {
        let w = (r.width.max(2) & !1).max(2);
        let h = (r.height.max(2) & !1).max(2);
        if w < 160 || h < 64 {
            small_region = true;
        }
        push(&mut args, "-offset_x");
        push(&mut args, &r.left.to_string());
        push(&mut args, "-offset_y");
        push(&mut args, &r.top.to_string());
        push(&mut args, "-video_size");
        push(&mut args, &format!("{w}x{h}"));
    }
    push(&mut args, "-i");
    push(&mut args, "desktop");

    push(&mut args, "-vf");
    push(&mut args, "pad=ceil(iw/2)*2:ceil(ih/2)*2");

    // Hardware encoders (NVENC/AMF/QSV) reject frames smaller than ~160x64.
    let enc = if small_region && config.encoder != EncoderKind::Libx264 {
        EncoderKind::Libx264
    } else {
        config.encoder
    };
    push(&mut args, "-c:v");
    push(&mut args, enc.ffmpeg_name());
    push(&mut args, "-pix_fmt");
    push(&mut args, enc.pixel_format());

    let q = config.quality.crf().to_string();
    match enc {
        EncoderKind::Nvenc => {
            push(&mut args, "-preset");
            push(&mut args, "p4");
            push(&mut args, "-rc");
            push(&mut args, "vbr");
            push(&mut args, "-cq");
            push(&mut args, &q);
        }
        EncoderKind::Amf => {
            push(&mut args, "-quality");
            push(&mut args, "balanced");
            push(&mut args, "-rc");
            push(&mut args, "cqp");
            push(&mut args, "-qp_p");
            push(&mut args, &q);
        }
        EncoderKind::Qsv => {
            push(&mut args, "-preset");
            push(&mut args, "veryfast");
            push(&mut args, "-global_quality");
            push(&mut args, &q);
        }
        EncoderKind::MediaFoundation => {
            push(&mut args, "-rate_control");
            push(&mut args, "quality");
            push(&mut args, "-quality");
            push(&mut args, "80");
        }
        EncoderKind::Libx264 => {
            push(&mut args, "-preset");
            push(&mut args, "veryfast");
            push(&mut args, "-crf");
            push(&mut args, &q);
        }
    }

    args.push(work_path.as_os_str().to_os_string());
    args
}

/// Builds the two-pass palettegen and paletteuse FFmpeg argument lists for high-quality GIFs.
pub fn build_gif_passes(
    input_video: &Path,
    palette_png: &Path,
    output_gif: &Path,
    fps: u32,
    width: u32,
) -> (Vec<OsString>, Vec<OsString>) {
    let fps = fps.clamp(5, 30);
    let scale = if width > 0 {
        format!("fps={fps},scale={width}:-1:flags=lanczos")
    } else {
        format!("fps={fps}")
    };

    let mut pass1: Vec<OsString> = Vec::new();
    for s in ["-y", "-nostdin", "-hide_banner", "-loglevel", "error", "-i"] {
        pass1.push(OsString::from(s));
    }
    pass1.push(input_video.as_os_str().to_os_string());
    pass1.push(OsString::from("-vf"));
    pass1.push(OsString::from(format!(
        "{scale},palettegen=stats_mode=diff"
    )));
    pass1.push(palette_png.as_os_str().to_os_string());

    let mut pass2: Vec<OsString> = Vec::new();
    for s in ["-y", "-nostdin", "-hide_banner", "-loglevel", "error", "-i"] {
        pass2.push(OsString::from(s));
    }
    pass2.push(input_video.as_os_str().to_os_string());
    pass2.push(OsString::from("-i"));
    pass2.push(palette_png.as_os_str().to_os_string());
    pass2.push(OsString::from("-lavfi"));
    pass2.push(OsString::from(format!(
        "{scale} [x]; [x][1:v] paletteuse=dither=sierra2_4a"
    )));
    pass2.push(output_gif.as_os_str().to_os_string());

    (pass1, pass2)
}

/// Output directory for recordings: `%USERPROFILE%\Videos\FlashRail`, falling
/// back to `<data_dir>\recordings`.
pub fn recordings_dir(data_dir: &Path) -> PathBuf {
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let dir = PathBuf::from(home).join("Videos").join("FlashRail");
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    let fallback = data_dir.join("recordings");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

// ---------------------------------------------------------------------------
// Recording Service (held on Core)
// ---------------------------------------------------------------------------

struct ActiveSession {
    gen: u64,
    child: Option<Helper>,
    ffmpeg: PathBuf,
    out_dir: PathBuf,
    stamp: String,
    part_index: u32,
    parts: Vec<PathBuf>,
    final_path: PathBuf,
    started_at: Instant,
    accumulated_ms: u64,
    paused: bool,
}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        // Synchronous `Helper` does not kill on drop; enforce cleanup here so
        // FFmpeg can never be orphaned on cancel, Alt+F4, or shutdown.
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
        }
    }
}

struct Inner {
    phase: RecordPhase,
    config: RecordConfig,
    ffmpeg_path: Option<PathBuf>,
    probed_encoder: Option<EncoderKind>,
    session: Option<ActiveSession>,
    last_output: Option<PathBuf>,
    countdown_gen: u64,
    /// True while `toggle_pause` is flushing or spawning an FFmpeg segment outside the lock.
    transitioning: bool,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            phase: RecordPhase::Idle,
            config: RecordConfig::default(),
            ffmpeg_path: None,
            probed_encoder: None,
            session: None,
            last_output: None,
            countdown_gen: 0,
            transitioning: false,
        }
    }
}

/// Process-wide screen recording coordinator stored on [`crate::core::Core`].
#[derive(Default)]
pub struct RecordingService {
    inner: Mutex<Inner>,
    transition_cv: Condvar,
    /// Monotonic session generation bumped on `prepare_countdown` and `discard`
    /// so in-flight concat/remux/GIF helpers abort promptly and never overwrite a newer session.
    session_gen: AtomicU64,
}

struct TransitionGuard<'a>(&'a RecordingService);

impl Drop for TransitionGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.0.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.transitioning = false;
        self.0.transition_cv.notify_all();
    }
}

fn spawn_segment(
    core: &'static crate::core::Core,
    ffmpeg: &Path,
    config: &RecordConfig,
    part_path: &Path,
) -> Result<Helper, String> {
    let argv = build_record_args(config, part_path);
    let mut spec = Spec::new(ffmpeg);
    for a in argv {
        spec.arg(a);
    }
    spec.stdin(Io::Piped)
        .stdout(Io::Null)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);
    core.spawn_helper(&spec, None)
        .map_err(|err| format!("could not start FFmpeg: {err}"))
}

/// Terminates an FFmpeg child and waits briefly (up to 250 ms) for Windows to
/// close its file handles so subsequent `remove_file` calls never hit `ERROR_SHARING_VIOLATION`.
fn kill_and_reap(mut child: Helper) {
    let _ = child.kill();
    for _ in 0..50 {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn finish_child_gracefully_while(
    mut child: Helper,
    timeout: Duration,
    still_wanted: &dyn Fn() -> bool,
) -> Option<String> {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"q\n");
        let _ = stdin.flush();
    }
    match child.wait_with_output_while(timeout, still_wanted) {
        Ok(out) => {
            if out.status.success() {
                None
            } else {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                (!err.is_empty()).then_some(err)
            }
        }
        Err(_) => None,
    }
}

impl RecordingService {
    /// Current snapshot for the Recording HUD. Also checks `try_wait()` on the
    /// active FFmpeg child so early encoder crashes surface immediately instead
    /// of ticking forever at `0 B`.
    pub fn snapshot(&self, data_dir: &Path) -> RecordSnapshot {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.ffmpeg_path.is_none() {
            guard.ffmpeg_path = find_ffmpeg(data_dir);
        }

        // Detect early FFmpeg exit while supposedly recording.
        let mut early_err: Option<String> = None;
        if guard.phase == RecordPhase::Recording {
            if let Some(s) = guard.session.as_mut() {
                if let Some(child) = s.child.as_mut() {
                    if let Ok(Some(exit)) = child.try_wait() {
                        if !exit.success() {
                            let mut err_buf = Vec::new();
                            if let Some(mut stderr) = child.stderr.take() {
                                let _ = std::io::Read::read_to_end(&mut stderr, &mut err_buf);
                            }
                            let msg = String::from_utf8_lossy(&err_buf).trim().to_string();
                            early_err = Some(if msg.is_empty() {
                                format!("FFmpeg stopped unexpectedly (exit {:?})", exit.code())
                            } else {
                                msg.lines().last().unwrap_or(&msg).to_string()
                            });
                        }
                    }
                }
            }
        }
        if let Some(msg) = early_err {
            if let Some(s) = guard.session.take() {
                for p in &s.parts {
                    let _ = std::fs::remove_file(p);
                }
                let _ = std::fs::remove_file(&s.final_path);
            }
            guard.phase = RecordPhase::Failed(msg);
        }

        let (elapsed_ms, bytes_written, output_path) = if let Some(s) = guard.session.as_ref() {
            let live = if s.paused {
                s.accumulated_ms
            } else {
                s.accumulated_ms + s.started_at.elapsed().as_millis() as u64
            };
            let bytes: u64 = s
                .parts
                .iter()
                .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                .sum();
            (live, bytes, Some(s.final_path.clone()))
        } else {
            (0, 0, guard.last_output.clone())
        };

        RecordSnapshot {
            phase: guard.phase.clone(),
            config: guard.config.clone(),
            elapsed_ms,
            bytes_written,
            encoder_badge: guard
                .probed_encoder
                .unwrap_or(guard.config.encoder)
                .badge(),
            ffmpeg_found: guard.ffmpeg_path.is_some(),
            output_path,
        }
    }

    /// Prepares a recording session and enters the countdown phase. Refuses if
    /// another countdown, recording, pause, or finalization is already active.
    pub fn prepare_countdown(
        &self,
        data_dir: &Path,
        mut config: RecordConfig,
    ) -> Result<(u64, u8), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.session.is_some()
            || guard.transitioning
            || matches!(
                guard.phase,
                RecordPhase::Countdown { .. }
                    | RecordPhase::Recording
                    | RecordPhase::Paused
                    | RecordPhase::Finalizing
            )
        {
            return Err("a recording is already in progress".to_string());
        }
        if let Some(enc) = guard.probed_encoder {
            config.encoder = enc;
        }
        if guard.ffmpeg_path.is_none() {
            guard.ffmpeg_path = find_ffmpeg(data_dir);
        }
        let secs = config.countdown_secs;
        guard.countdown_gen = guard.countdown_gen.wrapping_add(1);
        let generation = guard.countdown_gen;
        self.session_gen.fetch_add(1, Ordering::SeqCst);
        guard.config = config;
        guard.phase = if secs > 0 {
            RecordPhase::Countdown { remaining: secs }
        } else {
            RecordPhase::Recording
        };
        Ok((generation, secs))
    }

    /// Updates the countdown display if `generation` is still active.
    pub fn tick_countdown(&self, generation: u64, remaining: u8) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.countdown_gen != generation {
            return false;
        }
        guard.phase = RecordPhase::Countdown { remaining };
        true
    }

    /// Cancels an active countdown before FFmpeg starts.
    pub fn cancel_countdown(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.countdown_gen = guard.countdown_gen.wrapping_add(1);
        self.session_gen.fetch_add(1, Ordering::SeqCst);
        if matches!(guard.phase, RecordPhase::Countdown { .. })
            || (guard.phase == RecordPhase::Recording && guard.session.is_none())
        {
            guard.phase = RecordPhase::Idle;
        }
    }

    /// Probes encoders eagerly (callable during countdown so recording starts instantly at 0).
    pub fn warm_encoder_probe(&self, core: &'static crate::core::Core) {
        let ffmpeg = {
            let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.probed_encoder.is_some() {
                return;
            }
            guard
                .ffmpeg_path
                .clone()
                .or_else(|| find_ffmpeg(core.paths.data_dir()))
        };
        let Some(ffmpeg) = ffmpeg else {
            return;
        };
        let found = probe_encoder(core, &ffmpeg);
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.probed_encoder = Some(found);
        guard.config.encoder = found;
    }

    /// Re-checks Private Mode, spawns FFmpeg segment 1, and enters `RecordPhase::Recording`.
    pub fn begin_capture(
        &self,
        core: &'static crate::core::Core,
        generation: u64,
    ) -> Result<(), String> {
        if let Err(err) = crate::privacy::allow(&core.privacy) {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.countdown_gen == generation {
                guard.phase = RecordPhase::Failed(err.clone());
            }
            return Err(err);
        }

        let (config, ffmpeg) = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.countdown_gen != generation {
                return Err("recording was cancelled".to_string());
            }
            let Some(ffmpeg) = guard
                .ffmpeg_path
                .clone()
                .or_else(|| find_ffmpeg(core.paths.data_dir()))
            else {
                let msg =
                    "FFmpeg not found: add ffmpeg.exe to PATH or FlashRail's bin folder."
                        .to_string();
                guard.phase = RecordPhase::Failed(msg.clone());
                return Err(msg);
            };
            guard.ffmpeg_path = Some(ffmpeg.clone());
            (guard.config.clone(), ffmpeg)
        };

        let encoder = {
            let cached = self
                .inner
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .probed_encoder;
            match cached {
                Some(e) => e,
                None => {
                    let found = probe_encoder(core, &ffmpeg);
                    let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    guard.probed_encoder = Some(found);
                    guard.config.encoder = found;
                    found
                }
            }
        };

        let mut run_config = config;
        run_config.encoder = encoder;

        let out_dir = recordings_dir(core.paths.data_dir());
        let stamp = crate::bundle::filed();
        let final_path = out_dir.join(format!("flashrail-{stamp}.{}", run_config.format.ext()));
        let part1 = out_dir.join(format!(".flashrail-{stamp}.part1.mkv"));

        let child = match spawn_segment(core, &ffmpeg, &run_config, &part1) {
            Ok(c) => c,
            Err(msg) => {
                let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if guard.countdown_gen == generation {
                    guard.phase = RecordPhase::Failed(msg.clone());
                }
                return Err(msg);
            }
        };

        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.countdown_gen != generation {
            drop(guard);
            kill_and_reap(child);
            let _ = std::fs::remove_file(&part1);
            return Err("recording was cancelled".to_string());
        }
        if let Err(err) = crate::privacy::allow(&core.privacy) {
            guard.phase = RecordPhase::Failed(err.clone());
            drop(guard);
            kill_and_reap(child);
            let _ = std::fs::remove_file(&part1);
            return Err(err);
        }
        let my_gen = self.session_gen.fetch_add(1, Ordering::SeqCst) + 1;
        guard.phase = RecordPhase::Recording;
        guard.session = Some(ActiveSession {
            gen: my_gen,
            child: Some(child),
            ffmpeg,
            out_dir,
            stamp,
            part_index: 1,
            parts: vec![part1],
            final_path,
            started_at: Instant::now(),
            accumulated_ms: 0,
            paused: false,
        });
        Ok(())
    }

    /// True segment-based Pause / Resume:
    /// - Serialized via `transitioning` + `Condvar` so overlapping Resume calls
    ///   never orphan an FFmpeg child and `stop()` waits for any active pause flush.
    /// - Pausing stops FFmpeg cleanly (`q\n`) so zero screen frames are filmed
    ///   while paused.
    /// - Resuming spawns a fresh FFmpeg segment (`partN.mkv`) to continue.
    pub fn toggle_pause(&self, core: &'static crate::core::Core) -> RecordPhase {
        enum Action {
            Pause {
                my_gen: u64,
                child: Helper,
                parts: Vec<PathBuf>,
            },
            Resume {
                my_gen: u64,
                ffmpeg: PathBuf,
                config: RecordConfig,
                next_part: PathBuf,
                next_idx: u32,
            },
            None(RecordPhase),
        }

        let action = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if guard.transitioning {
                return guard.phase.clone();
            }
            let cfg = guard.config.clone();
            let Some(s) = guard.session.as_mut() else {
                return guard.phase.clone();
            };
            if !s.paused {
                s.accumulated_ms += s.started_at.elapsed().as_millis() as u64;
                s.paused = true;
                let my_gen = s.gen;
                let parts = s.parts.clone();
                let child = s.child.take();
                guard.phase = RecordPhase::Paused;
                match child {
                    Some(c) => {
                        guard.transitioning = true;
                        Action::Pause {
                            my_gen,
                            child: c,
                            parts,
                        }
                    }
                    None => Action::None(RecordPhase::Paused),
                }
            } else {
                let my_gen = s.gen;
                let ffmpeg = s.ffmpeg.clone();
                let next_idx = s.part_index + 1;
                let next_part = s
                    .out_dir
                    .join(format!(".flashrail-{}.part{next_idx}.mkv", s.stamp));
                guard.transitioning = true;
                Action::Resume {
                    my_gen,
                    ffmpeg,
                    config: cfg,
                    next_part,
                    next_idx,
                }
            }
        };

        match action {
            Action::Pause {
                my_gen,
                child,
                parts,
            } => {
                let _done = TransitionGuard(self);
                let still_wanted = || self.session_gen.load(Ordering::SeqCst) == my_gen;
                // Gracefully finalize current segment outside the mutex; abort promptly if discarded.
                let _ = finish_child_gracefully_while(child, Duration::from_secs(4), &still_wanted);
                if !still_wanted() {
                    // Discarded or Private Mode enabled while flushing: remove now-closed segment files.
                    for p in &parts {
                        let _ = std::fs::remove_file(p);
                    }
                }
                self.inner
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .phase
                    .clone()
            }
            Action::Resume {
                my_gen,
                ffmpeg,
                config,
                next_part,
                next_idx,
            } => {
                let _done = TransitionGuard(self);
                if let Err(err) = crate::privacy::allow(&core.privacy) {
                    self.discard();
                    let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    guard.phase = RecordPhase::Failed(err);
                    return guard.phase.clone();
                }
                match spawn_segment(core, &ffmpeg, &config, &next_part) {
                    Ok(child) => {
                        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                        let valid_target = guard.session.as_ref().is_some_and(|s| {
                            s.gen == my_gen && s.paused && s.child.is_none()
                        });
                        if valid_target && crate::privacy::allow(&core.privacy).is_ok() {
                            if let Some(s) = guard.session.as_mut() {
                                s.child = Some(child);
                                s.part_index = next_idx;
                                s.parts.push(next_part);
                                s.started_at = Instant::now();
                                s.paused = false;
                                guard.phase = RecordPhase::Recording;
                                return RecordPhase::Recording;
                            }
                        }
                        let phase = guard.phase.clone();
                        drop(guard);
                        kill_and_reap(child);
                        let _ = std::fs::remove_file(&next_part);
                        phase
                    }
                    Err(msg) => {
                        let (dead, phase) = {
                            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                            let dead = if guard.session.as_ref().is_some_and(|s| s.gen == my_gen) {
                                guard.phase = RecordPhase::Failed(msg);
                                guard.session.take()
                            } else {
                                None
                            };
                            (dead, guard.phase.clone())
                        };
                        if let Some(s) = dead {
                            for p in &s.parts {
                                let _ = std::fs::remove_file(p);
                            }
                            let _ = std::fs::remove_file(&s.final_path);
                        }
                        phase
                    }
                }
            }
            Action::None(phase) => phase,
        }
    }

    /// Gracefully stops the active recording, joins all pause/resume segments
    /// via FFmpeg concat/remux, runs two-pass GIF conversion when configured,
    /// copies the saved path to clipboard, and cleans up every temp part file.
    pub fn stop(&self, core: &'static crate::core::Core) -> Result<PathBuf, String> {
        let (mut session, config) = {
            let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            // Wait for any in-flight Pause/Resume segment flush/spawn so we never
            // remux a `.partN.mkv` whose FFmpeg child still holds the file open.
            let mut guard = self
                .transition_cv
                .wait_while(guard, |g| g.transitioning)
                .unwrap_or_else(|p| p.into_inner());
            let Some(session) = guard.session.take() else {
                if !matches!(guard.phase, RecordPhase::Finalizing | RecordPhase::Countdown { .. }) {
                    guard.phase = RecordPhase::Idle;
                }
                return Err("no recording is running".to_string());
            };
            guard.phase = RecordPhase::Finalizing;
            (session, guard.config.clone())
        };

        let my_gen = session.gen;
        let still_wanted = || self.session_gen.load(Ordering::SeqCst) == my_gen;

        if let Some(child) = session.child.take() {
            let _ = finish_child_gracefully_while(child, Duration::from_secs(6), &still_wanted);
        }

        let fail = |msg: String, parts: &[PathBuf], extras: &[PathBuf]| -> Result<PathBuf, String> {
            for p in parts.iter().chain(extras.iter()) {
                let _ = std::fs::remove_file(p);
            }
            if !still_wanted() {
                let _ = std::fs::remove_file(&session.final_path);
                return Err("recording was discarded".to_string());
            }
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if self.session_gen.load(Ordering::SeqCst) == my_gen {
                guard.phase = RecordPhase::Failed(msg.clone());
            }
            Err(msg)
        };

        if !still_wanted() {
            return fail("recording was discarded".to_string(), &session.parts, &[]);
        }

        // Keep only non-empty recorded segments.
        let valid_parts: Vec<PathBuf> = session
            .parts
            .iter()
            .filter(|p| std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
            .cloned()
            .collect();

        if valid_parts.is_empty() {
            return fail(
                "recording produced an empty file".to_string(),
                &session.parts,
                &[],
            );
        }

        let joined_mkv = session
            .out_dir
            .join(format!(".flashrail-{}.joined.mkv", session.stamp));
        let concat_txt = session
            .out_dir
            .join(format!(".flashrail-{}.concat.txt", session.stamp));

        // Step 1: obtain one continuous video file (`source_video`).
        let source_video = if valid_parts.len() == 1 {
            valid_parts[0].clone()
        } else {
            let mut list_body = String::new();
            for p in &valid_parts {
                let escaped = p.to_string_lossy().replace('\'', "'\\''");
                list_body.push_str(&format!("file '{escaped}'\n"));
            }
            if let Err(e) = std::fs::write(&concat_txt, list_body) {
                return fail(
                    format!("could not prepare segment join list: {e}"),
                    &session.parts,
                    &[concat_txt, joined_mkv],
                );
            }
            let mut spec = Spec::new(&session.ffmpeg);
            for a in [
                "-y",
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "concat",
                "-safe",
                "0",
                "-i",
            ] {
                spec.arg(a);
            }
            spec.arg(&concat_txt)
                .arg("-c")
                .arg("copy")
                .arg(&joined_mkv)
                .stdin(Io::Null)
                .stdout(Io::Null)
                .stderr(Io::Piped)
                .creation_flags(CREATE_NO_WINDOW);
            let ok = core
                .spawn_helper(&spec, None)
                .map_err(|e| format!("segment join failed to start: {e}"))
                .and_then(|c| {
                    c.wait_with_output_while(Duration::from_secs(30), &still_wanted)
                        .map_err(|e| format!("segment join aborted: {e}"))
                })
                .and_then(|o| {
                    if o.status.success() {
                        Ok(())
                    } else {
                        Err(format!(
                            "segment join failed: {}",
                            String::from_utf8_lossy(&o.stderr).trim()
                        ))
                    }
                });
            let _ = std::fs::remove_file(&concat_txt);
            if let Err(msg) = ok {
                return fail(msg, &session.parts, &[joined_mkv]);
            }
            joined_mkv.clone()
        };

        // Step 2: produce final container (`MP4` with faststart, `MKV`, or 2-pass `GIF`).
        let mut extras = vec![joined_mkv.clone()];
        match config.format {
            RecordFormat::Gif => {
                let palette = session
                    .out_dir
                    .join(format!(".flashrail-{}.palette.png", session.stamp));
                extras.push(palette.clone());
                let (p1, p2) = build_gif_passes(
                    &source_video,
                    &palette,
                    &session.final_path,
                    config.gif_fps,
                    config.gif_width,
                );
                for pass in [p1, p2] {
                    if !still_wanted() {
                        return fail("recording was discarded".to_string(), &session.parts, &extras);
                    }
                    let mut spec = Spec::new(&session.ffmpeg);
                    for a in pass {
                        spec.arg(a);
                    }
                    spec.stdin(Io::Null)
                        .stdout(Io::Null)
                        .stderr(Io::Piped)
                        .creation_flags(CREATE_NO_WINDOW);
                    let res = core
                        .spawn_helper(&spec, None)
                        .map_err(|e| format!("GIF encode failed to start: {e}"))
                        .and_then(|c| {
                            c.wait_with_output_while(Duration::from_secs(60), &still_wanted)
                                .map_err(|e| format!("GIF encode aborted: {e}"))
                        });
                    match res {
                        Ok(o) if o.status.success() => {}
                        Ok(o) => {
                            return fail(
                                format!(
                                    "GIF encode failed: {}",
                                    String::from_utf8_lossy(&o.stderr).trim()
                                ),
                                &session.parts,
                                &extras,
                            );
                        }
                        Err(msg) => return fail(msg, &session.parts, &extras),
                    }
                }
            }
            RecordFormat::Mkv => {
                if let Err(e) = std::fs::rename(&source_video, &session.final_path) {
                    if let Err(e2) = std::fs::copy(&source_video, &session.final_path) {
                        return fail(
                            format!("could not finalize MKV ({e}; {e2})"),
                            &session.parts,
                            &extras,
                        );
                    }
                }
            }
            RecordFormat::Mp4 => {
                let mut spec = Spec::new(&session.ffmpeg);
                for a in [
                    "-y",
                    "-nostdin",
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-i",
                ] {
                    spec.arg(a);
                }
                spec.arg(&source_video)
                    .arg("-c")
                    .arg("copy")
                    .arg("-movflags")
                    .arg("+faststart")
                    .arg(&session.final_path)
                    .stdin(Io::Null)
                    .stdout(Io::Null)
                    .stderr(Io::Piped)
                    .creation_flags(CREATE_NO_WINDOW);
                let res = core
                    .spawn_helper(&spec, None)
                    .map_err(|e| format!("MP4 remux failed to start: {e}"))
                    .and_then(|c| {
                        c.wait_with_output_while(Duration::from_secs(30), &still_wanted)
                            .map_err(|e| format!("MP4 remux aborted: {e}"))
                    });
                match res {
                    Ok(o) if o.status.success() => {}
                    Ok(o) => {
                        return fail(
                            format!(
                                "MP4 remux failed: {}",
                                String::from_utf8_lossy(&o.stderr).trim()
                            ),
                            &session.parts,
                            &extras,
                        );
                    }
                    Err(msg) => return fail(msg, &session.parts, &extras),
                }
            }
        }

        // Clean up temporary segment and palette files.
        for p in session.parts.iter().chain(extras.iter()) {
            if *p != session.final_path {
                let _ = std::fs::remove_file(p);
            }
        }

        if !still_wanted() {
            let _ = std::fs::remove_file(&session.final_path);
            return Err("recording was discarded".to_string());
        }

        let bytes = std::fs::metadata(&session.final_path)
            .map(|m| m.len())
            .unwrap_or(0);
        if bytes == 0 {
            return fail("recording produced an empty file".to_string(), &[], &[]);
        }

        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if self.session_gen.load(Ordering::SeqCst) != my_gen {
            drop(guard);
            let _ = std::fs::remove_file(&session.final_path);
            return Err("recording was discarded".to_string());
        }
        guard.last_output = Some(session.final_path.clone());
        guard.phase = RecordPhase::Done {
            path: session.final_path.clone(),
            bytes,
        };
        drop(guard);

        let path_str = session.final_path.to_string_lossy().into_owned();
        let _ = crate::selection::traced("copy recording path", || {
            core.platform.set_clipboard_text(&path_str)
        });
        Ok(session.final_path.clone())
    }

    /// Stops and deletes the active recording and all segment files cleanly.
    pub fn discard(&self) {
        let session = {
            let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            guard.countdown_gen = guard.countdown_gen.wrapping_add(1);
            self.session_gen.fetch_add(1, Ordering::SeqCst);
            guard.phase = RecordPhase::Idle;
            self.transition_cv.notify_all();
            guard.session.take()
        };
        if let Some(mut s) = session {
            if let Some(child) = s.child.take() {
                kill_and_reap(child);
            }
            for p in &s.parts {
                let _ = std::fs::remove_file(p);
            }
            let _ = std::fs::remove_file(&s.final_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_best_hardware_encoder_in_priority_order() {
        let sample = " V..... libx264 H.264\n V..... h264_nvenc NVIDIA NVENC\n V..... h264_mf MF\n";
        assert_eq!(pick_encoder_from_list(sample), EncoderKind::Nvenc);

        let amd = " V..... h264_amf AMD AMF\n V..... libx264 H.264\n";
        assert_eq!(pick_encoder_from_list(amd), EncoderKind::Amf);

        let cpu_only = " V..... libx264 H.264\n";
        assert_eq!(pick_encoder_from_list(cpu_only), EncoderKind::Libx264);
    }

    #[test]
    fn record_args_round_region_down_to_even_and_set_encoder_flags() {
        let cfg = RecordConfig {
            region: Some(Region {
                left: 100,
                top: 50,
                width: 801,
                height: 601,
            }),
            format: RecordFormat::Mp4,
            fps: 60,
            quality: RecordQuality::High,
            encoder: EncoderKind::Nvenc,
            include_cursor: false,
            ..RecordConfig::default()
        };
        let args: Vec<String> = build_record_args(&cfg, Path::new("part1.mkv"))
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"gdigrab".to_string()));
        assert!(args.contains(&"800x600".to_string()));
        assert!(args.contains(&"h264_nvenc".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("part1.mkv"));

        // Sub-minimum hardware encoder dimensions (< 160x64) fall back to libx264 cleanly.
        let tiny = RecordConfig {
            region: Some(Region {
                left: 0,
                top: 0,
                width: 120,
                height: 48,
            }),
            encoder: EncoderKind::Nvenc,
            ..RecordConfig::default()
        };
        let tiny_args: Vec<String> = build_record_args(&tiny, Path::new("tiny.mkv"))
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(tiny_args.contains(&"libx264".to_string()));
        assert!(!tiny_args.contains(&"h264_nvenc".to_string()));
    }

    #[test]
    fn gif_two_pass_args_include_palettegen_and_paletteuse() {
        let (p1, p2) = build_gif_passes(
            Path::new("work.mkv"),
            Path::new("pal.png"),
            Path::new("clip.gif"),
            15,
            800,
        );
        let j1: Vec<String> = p1.into_iter().map(|s| s.to_string_lossy().into_owned()).collect();
        let j2: Vec<String> = p2.into_iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert!(j1.iter().any(|a| a.contains("palettegen")));
        assert!(j2.iter().any(|a| a.contains("paletteuse")));
        assert!(j1.iter().any(|a| a.contains("scale=800:-1")));
    }

    #[test]
    fn countdown_cancellation_invalidates_generation() {
        let svc = RecordingService::default();
        let (gen, secs) = svc
            .prepare_countdown(Path::new("."), RecordConfig::default())
            .expect("prepares");
        assert_eq!(secs, 3);
        // Rejects overlapping countdown while one is active.
        assert!(svc
            .prepare_countdown(Path::new("."), RecordConfig::default())
            .is_err());
        assert!(svc.tick_countdown(gen, 2));
        svc.cancel_countdown();
        assert!(!svc.tick_countdown(gen, 1));
        let snap = svc.snapshot(Path::new("."));
        assert_eq!(snap.phase, RecordPhase::Idle);
    }
}
