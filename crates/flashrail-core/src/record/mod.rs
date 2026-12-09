//! Native screen video & GIF recording engine backed by Snapflare's journaled capture/close
//! architecture, DXGI `ddagrab`/`gdigrab` planner, hardware probe cache, raw Win32 COM WASAPI
//! `--audio-pump`, and startup recovery.
//!
//! All mutable service state (`Seen`, `TICKET`, `ProbeCache`, `LISTS`, `JournalFiles`, `PartsLive`,
//! active session, seek slot) is owned directly inside [`RecordingService`] on `Core::recording`
//! (zero Rule 2 module-global mutable statics).

pub mod args;
pub mod awake;
pub mod burn;
pub mod capture;
pub mod close;
pub mod contract;
pub mod gif_work;
pub mod journal;
pub mod mics;
pub mod probe;
pub mod probe_worker;
pub mod pump;
pub mod pump_place;
pub mod pump_queue;
pub mod pump_win32;
pub mod session;
pub mod session_driver;
pub mod timeline;
pub mod video;

pub use contract::{
    pick_encoder_from_list, EncoderKind, ExitFlag, MicList, RecId, RecordArea, RecordConfig,
    RecordEncoder, RecordFormat, RecordPhase, RecordQuality, RecordSize, RecordSnapshot, RunToken,
    Sound,
};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::core::Core;
use crate::ffmpeg::{discover_candidates, verify_in, FfmpegSeen, TicketCounter};
use crate::record::awake::PartsLive;
use crate::record::capture::{cursor_position, plan, read_display_map, Target};
use crate::record::contract::even_dimension;
use crate::record::journal::JournalFiles;
use crate::record::mics::list_mics;
use crate::record::probe_worker::{pick_encoder, resolve_state_dir, ProbeCacheState};
use crate::record::session_driver::ActiveDriver;
use crate::record::video::VideoSeekSlot;
use crate::save::WriteFolder;
use crate::workers::WorkerKind;

/// Returns `%USERPROFILE%\Videos\FlashRail`, falling back to `<data_dir>\recordings`.
pub fn recordings_dir(data_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
        if let Ok(pw) = unsafe { SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None) } {
            let videos = unsafe { pw.to_string() }.ok();
            unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(pw.0.cast())) };
            if let Some(base) = videos.filter(|s| !s.is_empty()) {
                return PathBuf::from(base).join("FlashRail");
            }
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let videos = PathBuf::from(profile).join("Videos").join("FlashRail");
        if videos.parent().is_some_and(Path::is_dir) {
            return videos;
        }
    }
    data_dir.join("recordings")
}

/// Scratch directory holding pre-GIF MP4 intermediates cleanly separated from finished clips.
pub fn gif_work_dir(data_dir: &Path) -> PathBuf {
    gif_work::gif_work_dir(data_dir)
}

#[derive(Default)]
struct InnerState {
    phase: RecordPhase,
    config: RecordConfig,
    countdown_gen: u64,
    elapsed_ms: u64,
    bytes_written: u64,
    probed_encoder: Option<EncoderKind>,
    active: Option<ActiveDriver>,
    quitting: bool,
    last_mics: Option<MicList>,
}

/// Service owning all recording runtime state, child handles, probe caches, and recovery tokens.
pub struct RecordingService {
    seen: FfmpegSeen,
    tickets: TicketCounter,
    probe_cache: ProbeCacheState,
    mic_lists: AtomicU32,
    journal_files: JournalFiles,
    parts_live: Arc<PartsLive>,
    seek_slot: VideoSeekSlot,
    run_token: RunToken,
    exit_flag: ExitFlag,
    cancel_flag: Arc<AtomicBool>,
    part_serial: Arc<AtomicU64>,
    state: Mutex<InnerState>,
}

impl Default for RecordingService {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingService {
    pub fn new() -> Self {
        let raw_seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| (d.as_nanos() as u64) ^ (u64::from(std::process::id()) << 32))
            .unwrap_or(0x5eed);
        Self {
            seen: FfmpegSeen::new(),
            tickets: TicketCounter::new(),
            probe_cache: ProbeCacheState::new(),
            mic_lists: AtomicU32::new(0),
            journal_files: JournalFiles::new(),
            parts_live: Arc::new(PartsLive::new()),
            seek_slot: VideoSeekSlot::new(),
            run_token: RunToken::from_raw(raw_seed),
            exit_flag: ExitFlag::new(),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            part_serial: Arc::new(AtomicU64::new(1)),
            state: Mutex::new(InnerState::default()),
        }
    }

    pub fn ffmpeg_seen(&self) -> &FfmpegSeen {
        &self.seen
    }

    pub fn tickets(&self) -> &TicketCounter {
        &self.tickets
    }

    pub fn probe_cache(&self) -> &ProbeCacheState {
        &self.probe_cache
    }

    pub fn journal_files(&self) -> &JournalFiles {
        &self.journal_files
    }

    pub fn parts_live(&self) -> &Arc<PartsLive> {
        &self.parts_live
    }

    pub fn seek_slot(&self) -> &VideoSeekSlot {
        &self.seek_slot
    }

    pub fn run_token(&self) -> RunToken {
        self.run_token
    }

    pub fn exit_flag(&self) -> ExitFlag {
        self.exit_flag.clone()
    }

    pub fn is_quitting(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .quitting
    }

    pub fn resolve_recordings_dir(&self, core: &'static Core) -> PathBuf {
        let fallback = recordings_dir(core.paths.data_dir());
        let target = core
            .prefs
            .inner
            .try_lock()
            .ok()
            .map(|p| {
                p.screenshot
                    .folders
                    .recordings_target(fallback.clone())
            })
            .unwrap_or(WriteFolder {
                setting: String::new(),
                fallback,
            });
        crate::save::at_write(&target)
    }

    /// Returns a point-in-time snapshot of recording progress and polls any live child status.
    pub fn snapshot(&self, data_dir: &Path) -> RecordSnapshot {
        let ffmpeg_found = !discover_candidates(data_dir).is_empty();
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(g.phase, RecordPhase::Recording | RecordPhase::Paused) {
            let poll = g.active.as_mut().map(ActiveDriver::poll_status);
            match poll {
                Some(Ok((ms, bytes))) => {
                    g.elapsed_ms = ms;
                    g.bytes_written = bytes;
                }
                Some(Err(err)) => {
                    if let Some(driver) = g.active.take() {
                        driver.discard();
                    }
                    g.phase = RecordPhase::Failed(err);
                }
                None => {}
            }
        }
        let encoder = g.probed_encoder.unwrap_or(g.config.encoder);
        let output_path = match &g.phase {
            RecordPhase::Done { path } => Some(path.clone()),
            _ => None,
        };
        RecordSnapshot {
            phase: g.phase.clone(),
            config: g.config.clone(),
            elapsed_ms: g.elapsed_ms,
            bytes_written: g.bytes_written,
            encoder_badge: encoder.badge(),
            ffmpeg_found,
            output_path,
        }
    }

    /// Prepares a new recording countdown, rejecting overlapping sessions cleanly.
    pub fn prepare_countdown(
        &self,
        data_dir: &Path,
        mut config: RecordConfig,
    ) -> Result<(u64, u32), String> {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        match &g.phase {
            RecordPhase::Countdown { .. }
            | RecordPhase::Recording
            | RecordPhase::Paused
            | RecordPhase::Finalizing => {
                return Err(String::from("A recording is already active."));
            }
            _ => {}
        }
        if discover_candidates(data_dir).is_empty() {
            return Err(crate::ffmpeg::FfmpegFault::NotFound.words());
        }
        if let Some(probed) = g.probed_encoder {
            if config.encoder == EncoderKind::Libx264 {
                config.encoder = probed;
            }
        }
        g.countdown_gen += 1;
        let gen = g.countdown_gen;
        let secs = config.countdown_seconds.min(10);
        g.config = config;
        g.elapsed_ms = 0;
        g.bytes_written = 0;
        g.quitting = false;
        self.exit_flag.reset();
        self.cancel_flag.store(false, Ordering::SeqCst);
        g.phase = RecordPhase::Countdown { remaining: secs };
        Ok((gen, secs))
    }

    /// Updates the countdown display while verifying it hasn't been superseded or cancelled.
    pub fn tick_countdown(&self, gen: u64, remaining: u32) -> bool {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.countdown_gen != gen {
            return false;
        }
        if !matches!(g.phase, RecordPhase::Countdown { .. }) {
            return false;
        }
        g.phase = RecordPhase::Countdown { remaining };
        true
    }

    /// Cancels an active countdown if `gen` matches (or unconditionally when `None`).
    pub fn cancel_countdown(&self, gen: Option<u64>) {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if gen.is_none_or(|wanted| g.countdown_gen == wanted)
            && matches!(g.phase, RecordPhase::Countdown { .. })
        {
            g.countdown_gen += 1;
            g.phase = RecordPhase::Idle;
        }
    }

    /// Warms FFmpeg verification and hardware encoder probe on a blocking worker during countdown.
    pub fn warm_encoder_probe(&self, core: &'static Core) {
        let data_dir = core.paths.data_dir().to_path_buf();
        let Ok(ff) = verify_in(&data_dir, &self.seen, self.tickets.as_atomic()) else {
            return;
        };
        let Ok(state) = resolve_state_dir(None) else {
            return;
        };
        let (area, prefer_cpu, box_size) = {
            let g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let map = read_display_map();
            let size = g
                .config
                .region
                .map(|r| {
                    (
                        even_dimension(r.width.max(2) as u32),
                        even_dimension(r.height.max(2) as u32),
                    )
                })
                .unwrap_or_else(|| plan(&map, Target::Monitor { at: cursor_position() }, (0, 0)).first.size());
            (g.config.area, g.config.encoder == EncoderKind::Libx264, size)
        };
        let probed = pick_encoder(
            &ff,
            &self.probe_cache,
            state.path(),
            area,
            box_size,
            prefer_cpu,
            &self.exit_flag,
        );
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        g.probed_encoder = Some(probed.encoder);
        if matches!(g.phase, RecordPhase::Countdown { .. }) {
            g.config.encoder = probed.encoder;
        }
    }

    /// Transitions countdown generation `gen` into live FFmpeg/audio capture.
    pub fn begin_capture(&self, core: &'static Core, gen: u64) -> Result<(), String> {
        let config = {
            let g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if g.countdown_gen != gen || !matches!(g.phase, RecordPhase::Countdown { .. }) {
                return Err(String::from("recording countdown was cancelled"));
            }
            let mut cfg = g.config.clone();
            if let Ok(prefs) = core.prefs.inner.try_lock() {
                let rec = &prefs.screenshot.record;
                cfg.sound = Sound::parse(&rec.sound);
                if !rec.mic_id.trim().is_empty() {
                    cfg.mic_id = Some(rec.mic_id.clone());
                }
                cfg.separate_tracks = rec.separate_tracks;
                cfg.audio_kbps = rec.audio_kbps.clamp(96, 320);
                cfg.include_cursor = rec.show_cursor;
                cfg.fps = rec.fps.clamp(15, 60);
                cfg.size = rec.resolved_size();
                cfg.quality = rec.resolved_quality();
                cfg.area = rec.resolved_area();
                cfg.file_name_pattern = prefs.screenshot.capture.file_name_pattern.clone();
            }
            cfg
        };

        let fallback = recordings_dir(core.paths.data_dir());
        let write_folder = config
            .destination
            .as_ref()
            .map(|p| WriteFolder {
                setting: p.to_string_lossy().into_owned(),
                fallback: fallback.clone(),
            })
            .unwrap_or_else(|| {
                core.prefs
                    .inner
                    .try_lock()
                    .ok()
                    .map(|p| {
                        p.screenshot
                            .folders
                            .recordings_target(fallback.clone())
                    })
                    .unwrap_or(WriteFolder {
                        setting: String::new(),
                        fallback,
                    })
            });

        let id_raw = (u128::from(self.run_token.raw()) << 64)
            | u128::from(self.part_serial.fetch_add(1, Ordering::Relaxed));
        let rec_id = RecId(id_raw);

        match ActiveDriver::start(
            core,
            rec_id,
            self.run_token,
            config.clone(),
            write_folder,
            &self.seen,
            self.tickets.as_atomic(),
            &self.probe_cache,
            self.parts_live.clone(),
            self.part_serial.clone(),
        ) {
            Ok(driver) => {
                let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if g.countdown_gen != gen || self.exit_flag.is_set() {
                    driver.discard();
                    return Err(String::from("recording countdown was cancelled"));
                }
                g.probed_encoder = Some(driver.profile.encoder);
                g.config.encoder = driver.profile.encoder;
                g.active = Some(driver);
                g.phase = RecordPhase::Recording;
                Ok(())
            }
            Err(err) => {
                let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if g.countdown_gen == gen {
                    g.phase = RecordPhase::Failed(err.clone());
                }
                Err(err)
            }
        }
    }

    pub fn mark_failed(&self, err: &str) {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        g.active = None;
        g.phase = RecordPhase::Failed(err.to_owned());
    }

    /// Toggles pause/resume cleanly via segment closing and fresh segment launch.
    pub fn toggle_pause(&self, core: &'static Core) -> RecordPhase {
        enum Op {
            Pause,
            Resume,
            None(RecordPhase),
        }
        let op = {
            let g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            match &g.phase {
                RecordPhase::Recording => Op::Pause,
                RecordPhase::Paused => Op::Resume,
                other => Op::None(other.clone()),
            }
        };
        match op {
            Op::None(p) => p,
            Op::Pause => {
                let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(driver) = g.active.as_mut() {
                    match driver.pause() {
                        Ok(()) => {
                            g.phase = RecordPhase::Paused;
                            RecordPhase::Paused
                        }
                        Err(e) => {
                            if let Some(d) = g.active.take() {
                                d.discard();
                            }
                            g.phase = RecordPhase::Failed(e.clone());
                            RecordPhase::Failed(e)
                        }
                    }
                } else {
                    g.phase.clone()
                }
            }
            Op::Resume => {
                let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(driver) = g.active.as_mut() {
                    match driver.resume(core) {
                        Ok(()) => {
                            g.phase = RecordPhase::Recording;
                            RecordPhase::Recording
                        }
                        Err(e) => {
                            if let Some(d) = g.active.take() {
                                d.discard();
                            }
                            g.phase = RecordPhase::Failed(e.clone());
                            RecordPhase::Failed(e)
                        }
                    }
                } else {
                    g.phase.clone()
                }
            }
        }
    }

    /// Stops live capture and finalizes pieces into the user's configured recordings folder.
    pub fn stop(&self, _core: &'static Core) -> Result<PathBuf, String> {
        let driver = {
            let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if matches!(g.phase, RecordPhase::Finalizing) {
                return Err(String::from("recording is already finalizing"));
            }
            if matches!(g.phase, RecordPhase::Countdown { .. }) {
                g.countdown_gen += 1;
                g.phase = RecordPhase::Idle;
                return Err(String::from("recording cancelled during countdown"));
            }
            let Some(active) = g.active.take() else {
                if !matches!(g.phase, RecordPhase::Finalizing) {
                    g.phase = RecordPhase::Idle;
                }
                return Err(String::from("no active recording"));
            };
            g.phase = RecordPhase::Finalizing;
            active
        };

        let result = driver.finish_and_close(&self.exit_flag, &self.cancel_flag);
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        g.quitting = false;
        match &result {
            Ok(path) => {
                g.phase = RecordPhase::Done { path: path.clone() };
            }
            Err(msg) => {
                g.phase = RecordPhase::Failed(msg.clone());
            }
        }
        result
    }

    /// Aborts any active recording/countdown/seek and cleans temporary segment files immediately.
    pub fn discard(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        self.seek_slot.cancel_inflight();
        let driver = {
            let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            g.countdown_gen += 1;
            g.elapsed_ms = 0;
            g.bytes_written = 0;
            g.phase = RecordPhase::Idle;
            g.quitting = false;
            g.active.take()
        };
        if let Some(active) = driver {
            active.discard();
        }
    }

    /// Interactive two-phase quit check: returns `false` on first press if actively finalizing so
    /// the UI can show `"Quit now"` / allow finalizing to land; second press or idle returns `true`.
    pub fn request_interactive_quit(&self) -> bool {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if !matches!(
            g.phase,
            RecordPhase::Recording | RecordPhase::Paused | RecordPhase::Finalizing
        ) {
            return true;
        }
        if g.quitting {
            drop(g);
            self.shutdown();
            return true;
        }
        g.quitting = true;
        false
    }

    /// Bounded shutdown hook called from [`Core::shutdown`]: signals exit flag and cleanly releases
    /// live capture/seek handles within `SHUTDOWN_BOUND`, leaving incomplete parts journaled for next start.
    pub fn shutdown(&self) {
        self.exit_flag.set();
        self.cancel_flag.store(true, Ordering::SeqCst);
        self.seek_slot.cancel_inflight();
        let active = {
            let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            g.countdown_gen += 1;
            g.quitting = true;
            g.active.take()
        };
        if let Some(mut drv) = active {
            if let Ok(mut ch) = drv.guard.child_exit.lock() {
                if let Some(mut live) = ch.take() {
                    let _ = live.graceful_stop(Duration::from_millis(400));
                }
            }
            drv.guard.release_all();
            drv.guard.mark_settled();
        }
    }

    /// Handles `WM_DEVICECHANGE` (`DBT_DEVICEARRIVAL`) by refreshing cached microphone/display inventory.
    pub fn device_arrived(&self, core: &'static Core) {
        let _ = core.workers.dispatch(&core.threads, WorkerKind::Record, move || {
            let _ = core.recording.probe_mics();
            let _ = read_display_map();
        });
    }

    /// Queries active microphones out-of-process via `--audio-pump --list mics`.
    pub fn probe_mics(&self) -> Result<MicList, String> {
        let list = list_mics(&self.mic_lists)?;
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        g.last_mics = Some(list.clone());
        Ok(list)
    }

    pub fn cached_mics(&self) -> Option<MicList> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last_mics
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_list_selection_prefers_nvenc_then_amf_then_cpu() {
        let sample = " V....D h264_nvenc           NVIDIA NVENC\n V..... libx264              H.264";
        assert_eq!(pick_encoder_from_list(sample), EncoderKind::H264Nvenc);
        let amd = " V....D h264_amf             AMD AMF\n V..... libx264";
        assert_eq!(pick_encoder_from_list(amd), EncoderKind::H264Amf);
        let cpu = " V..... libx264";
        assert_eq!(pick_encoder_from_list(cpu), EncoderKind::Libx264);
    }

    #[test]
    fn prepare_countdown_requires_verified_or_present_ffmpeg_and_guards_overlap() {
        let svc = RecordingService::new();
        let dir = std::env::temp_dir().join(format!("fr-rec-svc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake_ffmpeg = bin.join("ffmpeg.exe");
        std::fs::write(&fake_ffmpeg, b"stub").unwrap();

        let (gen, secs) = svc
            .prepare_countdown(&dir, RecordConfig::default())
            .unwrap();
        assert_eq!(secs, 3);
        assert!(svc.tick_countdown(gen, 2));
        assert!(svc
            .prepare_countdown(&dir, RecordConfig::default())
            .is_err());
        svc.cancel_countdown(Some(gen));
        assert_eq!(svc.snapshot(&dir).phase, RecordPhase::Idle);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
