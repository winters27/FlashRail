//! Shared value contracts for recording, audio pumping, staging placement, and close/recovery.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub use crate::commands::system::Region;
pub use crate::preferences::{RecordArea, RecordEncoder, RecordFormat, RecordQuality, RecordSize};

/// Marker suffix on active recording segment files until muxed/renamed.
pub const PART_SUFFIX: &str = ".snapflare-part";

/// Marker suffix on staged destination placement temp files.
pub const PLACE_SUFFIX: &str = ".snapflare-place-part";

/// LocalAppData folder name for FlashRail machine-local state.
pub const LOCAL_FOLDER: &str = "FlashRail";

/// Seconds kept back for clean stop/shutdown flush before parking for recovery.
pub const FINISH_CAP_SECS: u64 = 3;

impl RecordFormat {
    pub fn label(self) -> &'static str {
        match self {
            RecordFormat::Mp4 => "MP4",
            RecordFormat::Mkv => "MKV",
            RecordFormat::Gif => "GIF",
        }
    }

    pub fn ext(self) -> &'static str {
        self.extension()
    }
}

impl RecordQuality {
    pub fn crf(self) -> u32 {
        match self {
            RecordQuality::High => 18,
            RecordQuality::Balanced => 23,
            RecordQuality::Small => 28,
        }
    }

    pub fn label(self) -> &'static str {
        self.name()
    }
}

/// Video codec picked for live capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EncoderKind {
    #[serde(alias = "nvenc", alias = "h264_nvenc")]
    H264Nvenc,
    #[serde(alias = "amf", alias = "h264_amf")]
    H264Amf,
    #[serde(alias = "qsv", alias = "h264_qsv")]
    H264Qsv,
    #[serde(alias = "mf", alias = "h264_mf")]
    H264Mf,
    #[default]
    #[serde(alias = "libx264")]
    Libx264,
}

impl EncoderKind {
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            EncoderKind::H264Nvenc => "h264_nvenc",
            EncoderKind::H264Amf => "h264_amf",
            EncoderKind::H264Qsv => "h264_qsv",
            EncoderKind::H264Mf => "h264_mf",
            EncoderKind::Libx264 => "libx264",
        }
    }

    pub fn pixel_format(self) -> &'static str {
        "yuv420p"
    }

    pub fn badge(self) -> &'static str {
        match self {
            EncoderKind::H264Nvenc => "NVENC",
            EncoderKind::H264Amf => "AMF",
            EncoderKind::H264Qsv => "QSV",
            EncoderKind::H264Mf => "MF",
            EncoderKind::Libx264 => "CPU",
        }
    }

    pub fn label(self) -> &'static str {
        self.badge()
    }

    pub fn hardware(self) -> bool {
        self != EncoderKind::Libx264
    }

    pub fn from_ffmpeg_name(name: &str) -> Option<Self> {
        match name {
            "h264_nvenc" => Some(EncoderKind::H264Nvenc),
            "h264_amf" => Some(EncoderKind::H264Amf),
            "h264_qsv" => Some(EncoderKind::H264Qsv),
            "h264_mf" => Some(EncoderKind::H264Mf),
            "libx264" => Some(EncoderKind::Libx264),
            _ => None,
        }
    }
}

/// Configuration for preparing a recording countdown and live capture session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordConfig {
    pub region: Option<Region>,
    pub format: RecordFormat,
    pub area: RecordArea,
    pub size: RecordSize,
    pub quality: RecordQuality,
    pub encoder: EncoderKind,
    pub fps: u32,
    pub gif_fps: u32,
    pub gif_width: u32,
    pub include_cursor: bool,
    pub countdown_seconds: u32,
    pub sound: Sound,
    pub mic_id: Option<String>,
    pub separate_tracks: bool,
    pub audio_kbps: u32,
    pub file_name_pattern: String,
    pub destination: Option<PathBuf>,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            region: None,
            format: RecordFormat::Mp4,
            area: RecordArea::Monitor,
            size: RecordSize::Source,
            quality: RecordQuality::Balanced,
            encoder: EncoderKind::Libx264,
            fps: 60,
            gif_fps: 15,
            gif_width: 1280,
            include_cursor: true,
            countdown_seconds: 3,
            sound: Sound::None,
            mic_id: None,
            separate_tracks: false,
            audio_kbps: 160,
            file_name_pattern: crate::file_name::DEFAULT_PATTERN.to_owned(),
            destination: None,
        }
    }
}

impl RecordConfig {
    pub fn capture_fps(&self) -> u32 {
        match self.format {
            RecordFormat::Gif => self.gif_fps.clamp(5, 30),
            RecordFormat::Mp4 | RecordFormat::Mkv => self.fps.clamp(15, 60),
        }
    }
}

/// Phase reported to the native Recording HUD (`Window::Record`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RecordPhase {
    #[default]
    Idle,
    Countdown {
        remaining: u32,
    },
    Recording,
    Paused,
    Finalizing,
    Done {
        path: PathBuf,
    },
    Failed(String),
}

/// Live UI snapshot polled by `RecordHudView`.
#[derive(Clone, Debug, PartialEq, Eq)]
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

/// Picks the first preferred H.264 encoder name listed by FFmpeg.
pub fn pick_encoder_from_list(stdout: &str) -> EncoderKind {
    for kind in [
        EncoderKind::H264Nvenc,
        EncoderKind::H264Amf,
        EncoderKind::H264Qsv,
        EncoderKind::H264Mf,
        EncoderKind::Libx264,
    ] {
        let needle = kind.ffmpeg_name();
        if stdout
            .lines()
            .any(|line| line.split_whitespace().any(|tok| tok == needle))
        {
            return kind;
        }
    }
    EncoderKind::Libx264
}

/// Unique 128-bit identifier of one recording session across journal, parts, and recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RecId(pub u128);

impl fmt::Display for RecId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

/// Unique token identifying one FlashRail process run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RunToken(u64);

impl RunToken {
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl fmt::Display for RunToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// Epoch milliseconds wall timestamp used in persisted placement/journal records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WallTime(pub u64);

impl WallTime {
    pub fn now() -> Self {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self(ms)
    }

    pub fn from_raw(ms: u64) -> Self {
        Self(ms)
    }

    pub fn as_millis(self) -> u64 {
        self.0
    }
}

/// Lock-free stop flag propagated to close/rename/read-back operations.
#[derive(Clone, Debug, Default)]
pub struct ExitFlag(Arc<AtomicBool>);

impl ExitFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Per-job cancellation flag (User Cancel / Quit now).
#[derive(Clone, Debug, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Mutex wrapper that recovers through poisoning for state locks that never span awaits.
#[derive(Debug, Default)]
pub struct ShortLock<T>(Mutex<T>);

impl<T> ShortLock<T> {
    pub fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    pub fn hold<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut guard: MutexGuard<'_, T> = self.0.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut guard)
    }
}

/// Subfolders inside the machine-local state folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateSub {
    RecWork,
    Journal,
    Held,
    Places,
    Probe,
    GifWork,
}

impl StateSub {
    pub fn folder(self) -> &'static str {
        match self {
            StateSub::RecWork => "rec-work",
            StateSub::Journal => "journal",
            StateSub::Held => "held",
            StateSub::Places => "places",
            StateSub::Probe => "probe",
            StateSub::GifWork => "gif-work",
        }
    }
}

/// Machine-local state directory handle. Releases its OS handle cleanly on Drop.
#[derive(Debug)]
pub struct StateDir {
    path: PathBuf,
    #[cfg(windows)]
    dir: Option<std::os::windows::io::OwnedHandle>,
    durable: bool,
    deleted: Mutex<std::collections::HashMap<PathBuf, std::time::Instant>>,
    held_lock: ShortLock<()>,
}

impl StateDir {
    #[cfg(windows)]
    pub fn from_parts(
        path: PathBuf,
        dir: Option<std::os::windows::io::OwnedHandle>,
        durable: bool,
    ) -> Self {
        Self {
            path,
            dir,
            durable,
            deleted: Mutex::new(std::collections::HashMap::new()),
            held_lock: ShortLock::new(()),
        }
    }

    #[cfg(not(windows))]
    pub fn from_parts(path: PathBuf, durable: bool) -> Self {
        Self {
            path,
            durable,
            deleted: Mutex::new(std::collections::HashMap::new()),
            held_lock: ShortLock::new(()),
        }
    }

    pub fn new_plain(path: PathBuf, durable: bool) -> std::io::Result<Self> {
        std::fs::create_dir_all(&path)?;
        #[cfg(windows)]
        {
            Ok(Self::from_parts(path, None, durable))
        }
        #[cfg(not(windows))]
        {
            Ok(Self::from_parts(path, durable))
        }
    }

    pub fn held_lock(&self) -> &ShortLock<()> {
        &self.held_lock
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn durable(&self) -> bool {
        self.durable
    }

    pub fn deleted(
        &self,
    ) -> &Mutex<std::collections::HashMap<PathBuf, std::time::Instant>> {
        &self.deleted
    }

    /// Explicitly drops the directory handle so test temp cleanup can remove the directory.
    pub fn close_handle(&mut self) {
        #[cfg(windows)]
        {
            self.dir = None;
        }
    }
}

/// Screen capture method chosen for the recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureKind {
    Ddagrab,
    Gdigrab,
}

/// Phase reported during the recording start sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StartPhase {
    Checking,
    Starting,
    FirstFrame,
    Recording,
}

/// Sound sources captured into a recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sound {
    #[default]
    None,
    System,
    Mic,
    Both,
}

impl Sound {
    pub fn parse(s: &str) -> Self {
        let lower = s.trim().to_ascii_lowercase();
        match lower.as_str() {
            "system" | "sys" | "desktop" => Sound::System,
            "mic" | "microphone" => Sound::Mic,
            "both" | "all" => Sound::Both,
            _ => Sound::None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Sound::None => "None",
            Sound::System => "System",
            Sound::Mic => "Mic",
            Sound::Both => "Both",
        }
    }

    pub fn has_system(self) -> bool {
        matches!(self, Sound::System | Sound::Both)
    }

    pub fn has_mic(self) -> bool {
        matches!(self, Sound::Mic | Sound::Both)
    }
}

/// How sound should start for one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartRoute {
    Silent,
    Audio {
        sys: bool,
        mic: Option<String>,
        mic_label: Option<String>,
    },
}

pub fn start_sound(sound: Sound, mic_id: Option<&str>, mic_label: Option<&str>) -> StartRoute {
    if sound == Sound::None {
        return StartRoute::Silent;
    }
    StartRoute::Audio {
        sys: sound.has_system(),
        mic: sound.has_mic().then(|| mic_id.unwrap_or_default().to_owned()),
        mic_label: sound.has_mic().then(|| mic_label.unwrap_or("Microphone").to_owned()),
    }
}

pub fn sound_words(route: &StartRoute) -> String {
    match route {
        StartRoute::Silent => "Silent".to_owned(),
        StartRoute::Audio { sys: true, mic: None, .. } => "System audio".to_owned(),
        StartRoute::Audio { sys: false, mic: Some(_), mic_label } => {
            mic_label.clone().unwrap_or_else(|| "Microphone".to_owned())
        }
        StartRoute::Audio { sys: true, mic: Some(_), mic_label } => {
            format!("System + {}", mic_label.as_deref().unwrap_or("Mic"))
        }
        StartRoute::Audio { sys: false, mic: None, .. } => "Silent".to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Capture(CaptureKind),
    Sound(PumpSource),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DropReason {
    Stop,
    Discard,
    PausedTooLong,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndWhy {
    User,
    Discard,
    Exit,
    Fault(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CancelReason {
    User,
    PrivateMode,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailWhy {
    FfmpegMissing,
    FfmpegExited,
    PipeClosed,
    WriteError,
    NoFrames,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FallbackWhy {
    DdaUnsupported,
    EncoderRejected,
    GpuStalled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PauseReason {
    User,
    Sleep,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishJob {
    pub id: RecId,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionEvent {
    Phase(StartPhase),
    Running { capture: CaptureKind, encoder: EncoderKind },
    Fallback(FallbackWhy),
    Paused(PauseReason),
    Resumed,
    Finished(FinishJob),
    Failed(String),
    Cancelled(CancelReason),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionCmd {
    Pause,
    Resume,
    Stop(EndWhy),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GifEnd {
    Done,
    KeptMp4,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GifReport {
    pub end: GifEnd,
    pub path: Option<PathBuf>,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GifFault {
    Cancelled,
    FfmpegFailed,
    NoRoom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaitWhy {
    Recording,
    Finishing,
    GifConverting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParkAction {
    TryAgain,
    SaveElsewhere,
    PutBack,
    Discard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CloseWhy {
    Done,
    Stopped,
    Parked,
    Discarded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PumpSource {
    Sys,
    Mic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PumpOpen {
    pub source: PumpSource,
    pub pipe: String,
    pub device_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PumpArg {
    pub build: String,
    pub rate: u32,
    pub channels: u16,
    pub opens: Vec<PumpOpen>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildLine {
    pub build: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedLine {
    pub expected: String,
    pub got: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum PumpRequest {
    StartPart { base_ns: i64 },
    EndPart { end_ns: i64 },
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PumpOpenWhy {
    First,
    DeviceChange,
    Reopen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartEndWhy {
    Requested,
    PipeBroken,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PumpReport {
    Ready {
        sources: Vec<PumpSource>,
    },
    Refused(RefusedLine),
    SourceState {
        source: PumpSource,
        live: bool,
        device_name: Option<String>,
        why: PumpOpenWhy,
    },
    PartEnded {
        why: PartEndWhy,
    },
    Fatal {
        message: String,
    },
}

/// One active Windows capture microphone entry returned by `--audio-pump --list mics`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mic {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicList {
    pub mics: Vec<Mic>,
    pub default_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProbeStatus {
    Fresh,
    Cached,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub encoder: EncoderKind,
    pub status: ProbeStatus,
}

pub fn words(items: &[&str]) -> String {
    items.join(" ")
}

pub fn words_v(items: Vec<String>) -> String {
    items.join(" ")
}

/// Unique identity of a destination volume (`\\?\Volume{...}\` or UNC share key).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VolumeId(pub String);

/// Stable OS file identity used to detect whether a file on disk is still ours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    pub volume_serial: u64,
    pub file_id: u128,
    pub len: u64,
    pub birth_ns: Option<u64>,
    pub modified_ns: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityMatch {
    Same,
    Changed,
    Unknown,
}

pub trait FileIdentityCheck {
    fn same_file(&self, other: &Self) -> bool;
}

impl FileIdentityCheck for FileIdentity {
    fn same_file(&self, other: &Self) -> bool {
        self.volume_serial == other.volume_serial
            && self.file_id == other.file_id
            && self.len == other.len
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetProtocol {
    Smb,
    WebDav,
    Nfs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DestKind {
    Local,
    Network { protocol: NetProtocol },
    Memory,
    Virtual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaceCap {
    Rename,
    LinkUnlink,
    CreateCopy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestVolume {
    pub kind: DestKind,
    pub volume: VolumeId,
    pub durable: bool,
    pub cap: PlaceCap,
    pub max_file: Option<u64>,
    pub synced: bool,
    pub same_volume_as_work: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StagedWhy {
    Network,
    Cloud,
    Virtual,
    Unlisted,
    Untried,
    ReadOnly,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkPlace {
    InPlace,
    Staged {
        dir: PathBuf,
        volume: DestVolume,
        why: StagedWhy,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeniedWhy {
    Folder,
    ControlledFolder,
    NoDelete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MoveAnswer {
    Moved,
    Taken,
    Busy,
    Unsupported,
    Denied { why: DeniedWhy },
    TargetFolderGone,
    SourceGone,
    Stopped,
    Io { why: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedTarget {
    pub final_path: PathBuf,
    pub work_dir: PathBuf,
    pub volume: DestVolume,
    pub why: StagedWhy,
    pub own: RunToken,
    pub item: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub target: PathBuf,
    pub len: u64,
    pub sha256: [u8; 32],
    pub nonce: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    pub path: PathBuf,
    pub id: Option<FileIdentity>,
    pub verified: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedState {
    pub named: Option<Named>,
    pub target_id: Option<FileIdentity>,
    pub old_aside: Option<(PathBuf, Option<FileIdentity>)>,
    pub placed: Option<Placed>,
    pub read_back_failed: u8,
    pub hold_nonce: Option<u64>,
    pub verified: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdoptAnswer {
    Same { len: u64, sha256: [u8; 32] },
    Different,
    Busy,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeldWhy {
    UnprovenReadBack,
    UnlistedVolume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeldState {
    Live,
    PutBack,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldRecord {
    pub nonce: u64,
    pub rec_id: String,
    pub run: RunToken,
    pub placed_path: PathBuf,
    pub final_id: Option<FileIdentity>,
    pub len: u64,
    pub sha256: [u8; 32],
    pub why: HeldWhy,
    pub created: WallTime,
    pub state: HeldState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldNotice {
    pub nonce: u64,
    pub title: String,
    pub body: String,
    pub path: PathBuf,
}

/// Pure integer QPC-tick difference to nanoseconds.
pub fn qpc_to_ns(delta_ticks: i64, freq_hz: i64) -> Option<i64> {
    if freq_hz <= 0 {
        return None;
    }
    i64::try_from((delta_ticks as i128 * 1_000_000_000i128) / freq_hz as i128).ok()
}

/// Pure integer 100-nanosecond unit difference to nanoseconds.
pub fn hns_to_ns(hns: i64) -> Option<i64> {
    hns.checked_mul(100)
}

/// Rounds a coordinate/extent down to an even positive integer >= 2 for YUV420p codecs.
pub fn even_dimension(px: u32) -> u32 {
    (px.max(2) & !1).max(2)
}

/// Maps a user selection rectangle onto valid physical even capture bounds.
pub fn record_rect_from_selection(region: Region, desktop: (i32, i32, u32, u32)) -> Region {
    let min_x = desktop.0;
    let min_y = desktop.1;
    let max_x = desktop.0 + desktop.2 as i32;
    let max_y = desktop.1 + desktop.3 as i32;

    let left = region.left.clamp(min_x, max_x.saturating_sub(2));
    let top = region.top.clamp(min_y, max_y.saturating_sub(2));
    let avail_w = (max_x - left).max(2) as u32;
    let avail_h = (max_y - top).max(2) as u32;

    let req_w = region.width.max(2) as u32;
    let req_h = region.height.max(2) as u32;

    Region {
        left,
        top,
        width: even_dimension(req_w.min(avail_w)) as i32,
        height: even_dimension(req_h.min(avail_h)) as i32,
    }
}
