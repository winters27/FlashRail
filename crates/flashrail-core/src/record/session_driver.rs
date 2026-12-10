//! Live session driver: spawns FFmpeg + `--audio-pump`, monitors child exit early,
//! settles/terminates children across panics via `Drop` guards (`SettleGuard`), journals live
//! recording parts, and finalizes via `close::queue`.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::core::Core;
use crate::ffmpeg::{stderr_tail, FfmpegSeen, VerifiedFfmpeg};
use crate::file_name::{self, NameFacts};
use crate::helper::{drain_available, Helper, Io, Spec, CREATE_NO_WINDOW};
use crate::job::Job;
use crate::record::args::{Profile, RecordArgs, Run, Sources};
use crate::record::awake::{Awake, PartsLive};
use crate::record::capture::{cursor_position, plan, read_display_map, Rect, Target};
use crate::record::close::finish::FfmpegFinisher;
use crate::record::close::probe_destination;
use crate::record::close::queue::{finish, resolve_write_dir, FinishAnswer};
use crate::record::contract::{
    even_dimension, record_rect_from_selection, EncoderKind, ExitFlag, PauseReason, PumpOpen,
    PumpSource, RecId, RecordArea, RecordConfig, RecordFormat, RunToken, StagedTarget, StateSub,
    WorkPlace,
};
use crate::record::gif_work::{cleanup_hand, make_hand};
use crate::record::journal::{
    Entry, EntryLog, EntryPlace, FileRef, FinishFormat, JournalPhase, RealFs, RealJournal,
    CloseFs,
};
use crate::record::mics::{mic_pipe_name, sys_pipe_name, PumpChild};
use crate::record::probe_worker::{resolve_state_dir, pick_encoder, ProbeCacheState};
use crate::record::session::{Action, PartSpec, Session};
use crate::save::WriteFolder;

const STDERR_TAIL_CAP: usize = 16 * 1024;

/// Tracks a live FFmpeg child process and its associated scratch graph files.
pub struct LiveFfmpeg {
    pub helper: Helper,
    pub work: PathBuf,
    pub graph: PathBuf,
    pub sound_graph: PathBuf,
    pub started_at: Instant,
    pub stderr_tail_buf: Vec<u8>,
}

impl LiveFfmpeg {
    pub fn drain_stderr(&mut self) {
        let _ = drain_available(self.helper.stderr.as_ref(), &mut self.stderr_tail_buf);
        if self.stderr_tail_buf.len() > STDERR_TAIL_CAP {
            let drop_n = self.stderr_tail_buf.len() - STDERR_TAIL_CAP;
            self.stderr_tail_buf.drain(..drop_n);
        }
    }

    pub fn stderr_summary(&mut self) -> String {
        self.drain_stderr();
        if let Some(mut se) = self.helper.stderr.take() {
            use std::io::Read as _;
            let mut rest = Vec::new();
            let _ = se.read_to_end(&mut rest);
            self.stderr_tail_buf.extend_from_slice(&rest);
            if self.stderr_tail_buf.len() > STDERR_TAIL_CAP {
                let drop_n = self.stderr_tail_buf.len() - STDERR_TAIL_CAP;
                self.stderr_tail_buf.drain(..drop_n);
            }
        }
        stderr_tail(&String::from_utf8_lossy(&self.stderr_tail_buf))
    }

    pub fn graceful_stop(&mut self, grace: Duration) -> Result<(), String> {
        if let Some(stdin) = self.helper.stdin.as_mut() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            self.drain_stderr();
            match self.helper.try_wait() {
                Ok(Some(status)) => {
                    self.drain_stderr();
                    self.cleanup_graphs();
                    if status.success() || self.work.is_file() {
                        return Ok(());
                    }
                    let tail = self.stderr_summary();
                    if tail.is_empty() {
                        return Err(format!("ffmpeg exited {}", status.0));
                    }
                    return Err(format!("ffmpeg exited {}: {tail}", status.0));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => {
                    self.cleanup_graphs();
                    return Err(format!("ffmpeg wait error: {e}"));
                }
            }
        }
        let _ = self.helper.kill();
        let _ = self.helper.wait();
        self.drain_stderr();
        self.cleanup_graphs();
        Ok(())
    }

    pub fn kill_now(&mut self) {
        let _ = self.helper.kill();
        let _ = self.helper.wait();
        self.cleanup_graphs();
    }

    fn cleanup_graphs(&self) {
        let _ = std::fs::remove_file(&self.graph);
        let _ = std::fs::remove_file(&self.sound_graph);
    }
}

impl Drop for LiveFfmpeg {
    fn drop(&mut self) {
        let _ = self.helper.kill();
        self.cleanup_graphs();
    }
}

/// Panic-safe settle guard guaranteeing orphaned `ffmpeg` / `--audio-pump` children and power
/// requests are cleared even if begin/stop/close unwinds.
pub struct SettleGuard {
    pub settled: bool,
    pub job: Option<Job>,
    pub awake: Awake,
    pub parts_live: Arc<PartsLive>,
    pub holding_part: bool,
    pub child_exit: Arc<Mutex<Option<LiveFfmpeg>>>,
    pub pump: Arc<Mutex<Option<PumpChild>>>,
}

impl SettleGuard {
    pub fn new(parts_live: Arc<PartsLive>) -> Self {
        Self {
            settled: false,
            job: Job::new(),
            awake: Awake::new(),
            parts_live,
            holding_part: false,
            child_exit: Arc::new(Mutex::new(None)),
            pump: Arc::new(Mutex::new(None)),
        }
    }

    pub fn mark_settled(&mut self) {
        self.settled = true;
    }

    pub fn release_all(&mut self) {
        if self.holding_part {
            self.awake.part_ended(&self.parts_live);
            self.holding_part = false;
        }
        if let Ok(mut ff) = self.child_exit.lock() {
            if let Some(mut child) = ff.take() {
                child.kill_now();
            }
        }
        if let Ok(mut pm) = self.pump.lock() {
            if let Some(mut p) = pm.take() {
                p.stop();
            }
        }
        self.job = None;
    }
}

impl Drop for SettleGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.release_all();
        }
    }
}

/// Active recording session owned by [`crate::record::RecordingService`].
pub struct ActiveDriver {
    pub id: RecId,
    pub run: RunToken,
    pub config: RecordConfig,
    pub ffmpeg: VerifiedFfmpeg,
    pub profile: Profile,
    pub write_folder: WriteFolder,
    pub dest_dir: PathBuf,
    pub work_dir: PathBuf,
    pub base_stem: String,
    pub session: Session,
    pub guard: SettleGuard,
    pub accumulated_ms: u64,
    pub segment_started_at: Option<Instant>,
    pub serial_counter: Arc<AtomicU64>,
}

impl ActiveDriver {
    pub fn start(
        core: &'static Core,
        id: RecId,
        run: RunToken,
        config: RecordConfig,
        prefer_cpu: bool,
        write_folder: WriteFolder,
        seen: &FfmpegSeen,
        tickets: &AtomicU64,
        probe_cache: &ProbeCacheState,
        parts_live: Arc<PartsLive>,
        serial_counter: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        let ffmpeg = crate::ffmpeg::verify_in(core.paths.data_dir(), seen, tickets)
            .map_err(|fault| fault.words())?;

        let state = resolve_state_dir(None)?;
        let dest_dir = resolve_write_dir(&write_folder);
        let work_place = probe_destination(&state.path().join(StateSub::RecWork.folder()), &dest_dir);
        let work_dir = match &work_place {
            WorkPlace::InPlace => dest_dir.clone(),
            WorkPlace::Staged { .. } => state.path().join(StateSub::RecWork.folder()),
        };
        let _ = std::fs::create_dir_all(&work_dir);

        let facts = NameFacts::at(
            chrono::Local::now(),
            config
                .region
                .map_or(0, |r| even_dimension(r.width.max(2) as u32)),
            config
                .region
                .map_or(0, |r| even_dimension(r.height.max(2) as u32)),
        );
        let base_stem = file_name::candidate(&config.file_name_pattern, &facts, 1);

        let map = read_display_map();
        let target = match config.region {
            Some(reg) => {
                let bounds = map.virtual_bounds();
                let clamped = record_rect_from_selection(
                    reg,
                    (bounds.left, bounds.top, bounds.width, bounds.height),
                );
                Target::Region(Rect::from_region(clamped))
            }
            None => match config.area {
                RecordArea::All => Target::All,
                RecordArea::Monitor => Target::Monitor {
                    at: cursor_position(),
                },
            },
        };
        let capture_plan = plan(&map, target, cursor_position());

        let probed = pick_encoder(
            &ffmpeg,
            probe_cache,
            state.path(),
            config.area,
            capture_plan.first.size(),
            prefer_cpu,
            &ExitFlag::new(),
        );
        let chosen_encoder = if prefer_cpu {
            EncoderKind::Libx264
        } else if config.encoder.hardware()
            && ffmpeg.has_encoder(config.encoder.ffmpeg_name())
        {
            config.encoder
        } else {
            probed.encoder
        };

        let profile = Profile {
            area: config.area,
            fps: config.capture_fps(),
            size: config.size,
            quality: config.quality,
            encoder: chosen_encoder,
            proven: crate::record::args::EncodeFacts {
                encoder: chosen_encoder,
                hw_verified: chosen_encoder.hardware(),
            },
            format: config.format,
            tracks: config.separate_tracks,
            kbps: config.audio_kbps,
            cursor: config.include_cursor,
            gif_fps: config.gif_fps,
            gif_width: config.gif_width,
        };

        let session = Session::new(
            id,
            capture_plan,
            chosen_encoder,
            work_dir.clone(),
            base_stem.clone(),
        );
        let guard = SettleGuard::new(parts_live);

        let mut driver = Self {
            id,
            run,
            config,
            ffmpeg,
            profile,
            write_folder,
            dest_dir,
            work_dir,
            base_stem,
            session,
            guard,
            accumulated_ms: 0,
            segment_started_at: None,
            serial_counter,
        };

        let first_act = driver.session.begin();
        if let Action::StartPart(spec) = first_act {
            driver.launch_part(core, &spec)?;
        }
        let _ = driver.write_initial_journal(&state);
        Ok(driver)
    }

    fn write_initial_journal(&self, state: &crate::record::contract::StateDir) -> Result<(), String> {
        let jpath = state
            .path()
            .join(StateSub::Journal.folder())
            .join(format!("{}.json", self.run));
        let mut journal = RealJournal::at(jpath).map_err(|e| e.to_string())?;
        let finish_format = match self.config.format {
            RecordFormat::Mkv => FinishFormat::Mkv,
            RecordFormat::Mp4 | RecordFormat::Gif => FinishFormat::Mp4,
        };
        let entry_place = EntryPlace::InPlace;
        let parts: Vec<FileRef> = self
            .session
            .parts
            .iter()
            .map(|p| FileRef::tokened(p.clone()))
            .collect();
        let entry = Entry {
            id: self.id.to_string(),
            run: self.run,
            format: finish_format,
            fps: self.profile.fps,
            go_us: None,
            kbps: self.profile.kbps,
            base: self.dest_dir.join(&self.base_stem),
            place: entry_place,
            phase: JournalPhase::Recording,
            cur: 0,
            pieces: vec![parts],
            placeholder: None,
            part: None,
            roles: Vec::new(),
            final_path: None,
            final_id: None,
            piece_stem: None,
            attempts: 0,
            scan: false,
            interrupted: false,
            redo: 0,
            gone: 0,
            placed: Vec::new(),
            work_deleted: Vec::new(),
            undeleted: Vec::new(),
            parked: None,
            keeping: None,
            staged: None,
            any_video: false,
            left: Vec::new(),
            answer: None,
            delivered: false,
            rev: 0,
            starts: 1,
            gif: None,
        };
        journal
            .put(&self.id.to_string(), Some(&entry))
            .map_err(|e| e.to_string())
    }

    fn launch_part(&mut self, core: &'static Core, spec: &PartSpec) -> Result<(), String> {
        let mut opens = Vec::new();
        if self.config.sound.has_system() {
            let s = self.serial_counter.fetch_add(1, Ordering::Relaxed);
            opens.push(PumpOpen {
                source: PumpSource::Sys,
                pipe: sys_pipe_name(s),
                device_id: None,
            });
        }
        if self.config.sound.has_mic() {
            let s = self.serial_counter.fetch_add(1, Ordering::Relaxed);
            opens.push(PumpOpen {
                source: PumpSource::Mic,
                pipe: mic_pipe_name(s),
                device_id: self.config.mic_id.clone(),
            });
        }

        let mut pump_child = if opens.is_empty() {
            None
        } else {
            let mut p = PumpChild::start(core, self.guard.job.as_ref(), opens)?;
            let _ = p.start_part(0);
            Some(p)
        };

        let sound_in = pump_child
            .as_ref()
            .map_or_else(Vec::new, PumpChild::sources_for_args);
        let sources = Sources {
            capture: spec.capture.clone(),
            sound: sound_in,
        };
        let mut profile = self.profile.clone();
        profile.encoder = spec.encoder;

        let run = Run {
            id: self.id,
            part: spec.part,
            base_wall_us: crate::record::contract::WallTime::now().as_millis() * 1000,
            go: None,
            work: spec.work.clone(),
            graph: spec.graph.clone(),
            size: None,
        };
        for (gpath, text) in RecordArgs::graphs(&profile, &run, &sources) {
            std::fs::write(&gpath, text)
                .map_err(|e| format!("could not write filter graph {}: {e}", gpath.display()))?;
        }
        let args = RecordArgs::build(&profile, &run, &sources);

        let mut ff_spec = Spec::new(self.ffmpeg.path());
        ff_spec
            .args(args)
            .stdin(Io::Piped)
            .stdout(Io::Null)
            .stderr(Io::Piped)
            .creation_flags(CREATE_NO_WINDOW);

        let mut helper = core
            .spawn_helper(&ff_spec, self.guard.job.as_ref())
            .map_err(|e| format!("ffmpeg start failed: {e}"))?;

        std::thread::sleep(Duration::from_millis(60));
        if let Ok(Some(status)) = helper.try_wait() {
            let mut err_buf = String::new();
            if let Some(mut se) = helper.stderr.take() {
                use std::io::Read as _;
                let _ = se.read_to_string(&mut err_buf);
            }
            if let Some(mut p) = pump_child.take() {
                p.stop();
            }
            let tail = stderr_tail(&err_buf);
            let msg = if tail.is_empty() {
                format!("ffmpeg exited immediately ({})", status.0)
            } else {
                format!("ffmpeg exited immediately ({}): {tail}", status.0)
            };
            return Err(msg);
        }

        if !self.guard.holding_part {
            self.guard.awake.part_started(&self.guard.parts_live);
            self.guard.holding_part = true;
        }
        if let Ok(mut pm) = self.guard.pump.lock() {
            *pm = pump_child;
        }
        if let Ok(mut ch) = self.guard.child_exit.lock() {
            *ch = Some(LiveFfmpeg {
                helper,
                work: spec.work.clone(),
                graph: spec.graph.clone(),
                sound_graph: run.sound_graph(),
                started_at: Instant::now(),
                stderr_tail_buf: Vec::new(),
            });
        }
        self.segment_started_at = Some(Instant::now());
        Ok(())
    }

    pub fn poll_status(&mut self) -> Result<(u64, u64), String> {
        let seg_ms = self
            .segment_started_at
            .map_or(0, |t| t.elapsed().as_millis() as u64);
        let elapsed_ms = self.accumulated_ms + seg_ms;

        let mut ch = self.guard.child_exit.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(live) = ch.as_mut() {
            live.drain_stderr();
            if let Ok(Some(status)) = live.helper.try_wait() {
                let tail = live.stderr_summary();
                let msg = if tail.is_empty() {
                    format!("ffmpeg exited early ({})", status.0)
                } else {
                    format!("ffmpeg exited early ({}): {tail}", status.0)
                };
                return Err(msg);
            }
        }
        let bytes = self
            .session
            .parts
            .iter()
            .map(|p| std::fs::metadata(p).map_or(0, |m| m.len()))
            .sum();
        Ok((elapsed_ms, bytes))
    }

    pub fn pause(&mut self) -> Result<(), String> {
        if let Some(started) = self.segment_started_at.take() {
            self.accumulated_ms += started.elapsed().as_millis() as u64;
        }
        let Some(Action::StopCurrentPart { .. }) = self.session.pause(PauseReason::User) else {
            return Ok(());
        };
        self.stop_active_segment(Duration::from_secs(2))?;
        Ok(())
    }

    pub fn resume(&mut self, core: &'static Core) -> Result<(), String> {
        let Some(Action::StartPart(spec)) = self.session.resume() else {
            return Ok(());
        };
        if let Err(err) = self.launch_part(core, &spec) {
            if let Action::StartPart(fb) = self.session.on_part_failed(&err) {
                self.launch_part(core, &fb)?;
            } else {
                return Err(err);
            }
        }
        Ok(())
    }

    fn stop_active_segment(&mut self, grace: Duration) -> Result<(), String> {
        if self.guard.holding_part {
            self.guard.awake.part_ended(&self.guard.parts_live);
            self.guard.holding_part = false;
        }
        let live = {
            let mut ch = self.guard.child_exit.lock().unwrap_or_else(|p| p.into_inner());
            ch.take()
        };
        let res = match live {
            Some(mut child) => child.graceful_stop(grace),
            None => Ok(()),
        };
        if let Ok(mut pm) = self.guard.pump.lock() {
            if let Some(mut p) = pm.take() {
                p.stop();
            }
        }
        res
    }

    /// Stops live capture and closes cleanly via the journaled [`Close`] pipeline.
    pub fn finish_and_close(
        mut self,
        exit: &ExitFlag,
        cancel: &AtomicBool,
    ) -> Result<PathBuf, String> {
        if let Some(started) = self.segment_started_at.take() {
            self.accumulated_ms += started.elapsed().as_millis() as u64;
        }
        self.stop_active_segment(Duration::from_secs(3))?;

        let state = resolve_state_dir(None)?;
        let dest_dir = resolve_write_dir(&self.write_folder);
        let work_place = probe_destination(&self.work_dir, &dest_dir);

        let existing_parts: Vec<FileRef> = self
            .session
            .parts
            .iter()
            .filter(|p| p.is_file())
            .map(|p| {
                let mut fr = FileRef::tokened(p.clone());
                let mut fs = RealFs::new(exit);
                fr.id = fs.identity(p).ok();
                fr.len = std::fs::metadata(p).map_or(0, |m| m.len());
                fr
            })
            .collect();

        if existing_parts.is_empty() {
            let jpath = state
                .path()
                .join(StateSub::Journal.folder())
                .join(format!("{}.json", self.run));
            if let Ok(mut j) = RealJournal::at(jpath) {
                let _ = j.put(&self.id.to_string(), None);
            }
            self.guard.mark_settled();
            return Err(String::from("recording produced no frames"));
        }

        let jpath = state
            .path()
            .join(StateSub::Journal.folder())
            .join(format!("{}.json", self.run));
        let mut journal = RealJournal::at(jpath).map_err(|e| e.to_string())?;
        let gif_hand = (self.config.format == RecordFormat::Gif)
            .then(|| make_hand(state.path(), self.id, self.config.gif_fps, self.config.gif_width));

        let finish_format = match self.config.format {
            RecordFormat::Mkv => FinishFormat::Mkv,
            RecordFormat::Mp4 | RecordFormat::Gif => FinishFormat::Mp4,
        };
        let entry_place = match work_place {
            WorkPlace::InPlace => EntryPlace::InPlace,
            WorkPlace::Staged { volume, why, .. } => EntryPlace::Staged {
                target: Box::new(StagedTarget {
                    final_path: dest_dir.join(format!(
                        "{}.{}",
                        self.base_stem,
                        self.config.format.ext()
                    )),
                    work_dir: self.work_dir.clone(),
                    volume,
                    why,
                    own: self.run,
                    item: 1,
                }),
            },
        };

        let entry = Entry {
            id: self.id.to_string(),
            run: self.run,
            format: finish_format,
            fps: self.profile.fps,
            go_us: None,
            kbps: self.profile.kbps,
            base: dest_dir.join(&self.base_stem),
            place: entry_place,
            phase: JournalPhase::Remuxing,
            cur: 0,
            pieces: vec![existing_parts],
            placeholder: None,
            part: None,
            roles: Vec::new(),
            final_path: None,
            final_id: None,
            piece_stem: None,
            attempts: 0,
            scan: false,
            interrupted: false,
            redo: 0,
            gone: 0,
            placed: Vec::new(),
            work_deleted: Vec::new(),
            undeleted: Vec::new(),
            parked: None,
            keeping: None,
            staged: None,
            any_video: true,
            left: Vec::new(),
            answer: None,
            delivered: false,
            rev: 1,
            starts: 1,
            gif: gif_hand.clone(),
        };
        journal
            .put(&self.id.to_string(), Some(&entry))
            .map_err(|e| e.to_string())?;
        drop(journal);

        let scratch = state
            .path()
            .join(StateSub::RecWork.folder())
            .join(format!("{}.{}", self.run, self.id));
        let stop_fn = || exit.is_set();
        let cancel_fn = || cancel.load(Ordering::SeqCst);
        let mut finisher = FfmpegFinisher::new(
            self.ffmpeg.clone(),
            self.profile.fps,
            self.profile.kbps,
            scratch.clone(),
            &stop_fn,
        )
        .cancelled_by(&cancel_fn);

        let ans = finish(&state, self.run, &self.id.to_string(), &mut finisher, exit);
        let _ = std::fs::remove_dir_all(&scratch);
        if let Some(hand) = &gif_hand {
            cleanup_hand(hand);
        }
        self.guard.mark_settled();

        match ans {
            FinishAnswer::Saved { path, .. } => Ok(path),
            FinishAnswer::Kept { words } => Err(words),
            FinishAnswer::Parked { why } => Err(format!("recording kept in backups ({why:?})")),
            FinishAnswer::TooShort => Err(String::from("recording too short")),
            FinishAnswer::NoFrames => Err(String::from("recording produced no frames")),
            FinishAnswer::Discarded => Err(String::from("recording discarded")),
        }
    }

    pub fn discard(mut self) {
        self.guard.release_all();
        for p in &self.session.parts {
            let _ = std::fs::remove_file(p);
        }
        if let Ok(state) = resolve_state_dir(None) {
            let jpath = state
                .path()
                .join(StateSub::Journal.folder())
                .join(format!("{}.json", self.run));
            if let Ok(mut j) = RealJournal::at(jpath) {
                let _ = j.put(&self.id.to_string(), None);
            }
        }
        self.guard.mark_settled();
    }
}
