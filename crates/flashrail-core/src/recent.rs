//! Persistent recent captures store: the last [`KEEP`] pictures that left
//! FlashRail (copied, saved or pinned), unframed, stored as PNGs with small
//! thumbnails under `<data_dir>/recent` for the tray menu's Recent grid.
//!
//! Every disk mutation (`Write`, `Load`, `Enable`, `Clear`) runs serially on
//! [`WorkerKind::Recent`], lazily started on first use so `Core::build` spawns
//! zero threads. A second output of the same capture session replaces that
//! session's item instead of adding a duplicate.

use std::collections::HashMap;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use image::RgbaImage;

use crate::atomic_file::AtomicFiles;
use crate::core::Core;
use crate::threads::Threads;
use crate::workers::{AnswerGuard, WorkerKind, Workers};

/// How many recent captures are kept on disk and in the tray menu.
pub const KEEP: usize = 10;

/// Logical pixel box a recent thumbnail is drawn inside in the tray menu.
pub const THUMB_BOX: (u32, u32) = (96, 60);

/// Stored thumbnail bounds: twice [`THUMB_BOX`] so high-DPI displays stay sharp
/// up to 200% without upscaling.
pub const THUMB: (u32, u32) = (2 * THUMB_BOX.0, 2 * THUMB_BOX.1);

/// One kept recent capture.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentEntry {
    /// `<unix ms>-<pid>-<n>`: names its files and orders the list newest first.
    pub id: String,
    /// When it was taken, in Unix milliseconds.
    pub ms: u64,
    /// The full picture's dimensions.
    pub size: (u32, u32),
    /// Pre-scaled thumbnail fitting within [`THUMB`].
    pub thumb: RgbaImage,
}

impl RecentEntry {
    /// Local timestamp and dimensions caption (`"11:42  1280 x 720"`).
    pub fn caption(&self) -> String {
        let when = chrono::DateTime::from_timestamp_millis(self.ms as i64)
            .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
            .unwrap_or_default();
        format!("{when}  {} x {}", self.size.0, self.size.1)
    }
}

/// Ordered command executed on [`WorkerKind::Recent`].
#[derive(Debug)]
pub enum RecentCmd {
    /// Keep `img` for capture `session`, replacing any earlier picture of that session.
    Write { session: u64, img: RgbaImage },
    /// Delete every kept capture on disk and in memory.
    Clear,
    /// Read a kept full-resolution picture back, to copy (`edit: false`) or edit (`edit: true`).
    Load { id: String, edit: bool },
    /// Turn keeping on or off; turning off wipes `<data_dir>/recent` immediately.
    Enable(bool),
}

/// Reply emitted by [`WorkerKind::Recent`].
#[derive(Debug)]
pub enum RecentReply {
    /// Updated recent list, newest first.
    Changed(Vec<RecentEntry>),
    /// Full-resolution picture read back for copying (`edit: false`) or editing (`edit: true`).
    Loaded { img: RgbaImage, edit: bool },
    /// The requested capture was evicted or deleted before it could be loaded.
    Gone,
}

struct StoreState {
    initialized: bool,
    enabled: bool,
    entries: Vec<RecentEntry>,
    sessions: HashMap<u64, String>,
    last_ms: u64,
    n: u64,
}

impl StoreState {
    fn new(enabled: bool) -> Self {
        Self {
            initialized: false,
            enabled,
            entries: Vec::new(),
            sessions: HashMap::new(),
            last_ms: 0,
            n: 0,
        }
    }

    fn ensure_initialized(&mut self, dir: &Path, atomic: &AtomicFiles) -> bool {
        if self.initialized {
            return false;
        }
        if self.enabled {
            self.entries = load_entries_from_dir(dir, atomic);
            self.prune(dir);
        } else {
            clear_dir(dir);
            self.entries.clear();
            self.sessions.clear();
        }
        self.last_ms = self.entries.first().map_or(0, |e| e.ms);
        self.initialized = true;
        true
    }

    fn write(&mut self, dir: &Path, atomic: &AtomicFiles, session: u64, img: &RgbaImage) -> bool {
        if !self.enabled || img.width() == 0 || img.height() == 0 {
            return false;
        }
        if let Some(old) = self.sessions.remove(&session) {
            self.remove(dir, &old);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let ms = now.max(self.last_ms + 1);
        self.last_ms = ms;
        self.n += 1;
        let id = format!("{ms:013}-{}-{}", std::process::id(), self.n);
        let _ = std::fs::create_dir_all(dir);
        let thumb = thumbnail(img);
        let ok = write_png_atomic(atomic, &dir.join(format!("{id}.png")), img)
            && write_png_atomic(atomic, &dir.join(format!("{id}.thumb.png")), &thumb);
        if !ok {
            remove_files(dir, &id);
            return false;
        }
        self.sessions.insert(session, id.clone());
        self.entries.insert(
            0,
            RecentEntry {
                id,
                ms,
                size: img.dimensions(),
                thumb,
            },
        );
        self.prune(dir);
        true
    }

    fn remove(&mut self, dir: &Path, id: &str) {
        self.entries.retain(|e| e.id != id);
        remove_files(dir, id);
    }

    fn prune(&mut self, dir: &Path) {
        while self.entries.len() > KEEP {
            if let Some(e) = self.entries.pop() {
                remove_files(dir, &e.id);
            }
        }
        let kept: Vec<String> = self.entries.iter().map(|e| e.id.clone()).collect();
        self.sessions.retain(|_, id| kept.contains(id));
    }

    fn clear(&mut self, dir: &Path) {
        self.entries.clear();
        self.sessions.clear();
        clear_dir(dir);
    }

    fn load_image(&self, dir: &Path, id: &str) -> Option<RgbaImage> {
        self.entries
            .iter()
            .any(|e| e.id == id)
            .then(|| {
                image::open(dir.join(format!("{id}.png")))
                    .ok()
                    .map(|i| i.to_rgba8())
            })
            .flatten()
    }
}

/// Core-owned handle to the persistent recent captures store.
///
/// Constructing [`Recent::new`] spawns zero threads and performs zero disk I/O.
pub struct Recent {
    dir: PathBuf,
    enabled: Arc<AtomicBool>,
    state: Arc<Mutex<StoreState>>,
    cached: Arc<Mutex<Arc<Vec<RecentEntry>>>>,
    revision: Arc<AtomicU64>,
    next_session: AtomicU64,
}

impl Recent {
    /// Creates the store handle for `dir` without spawning threads or touching disk.
    pub fn new(dir: PathBuf, enabled: bool) -> Self {
        Self {
            dir,
            enabled: Arc::new(AtomicBool::new(enabled)),
            state: Arc::new(Mutex::new(StoreState::new(enabled))),
            cached: Arc::new(Mutex::new(Arc::new(Vec::new()))),
            revision: Arc::new(AtomicU64::new(0)),
            next_session: AtomicU64::new(1),
        }
    }

    /// Directory on disk storing recent PNGs and thumbnails.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether keeping recent captures is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    /// Monotonic counter bumped whenever the cached recent list changes.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Allocates a distinct session id so multiple outputs of one capture replace each other.
    pub fn new_session(&self) -> u64 {
        self.next_session.fetch_add(1, Ordering::Relaxed)
    }

    /// Synchronous, non-blocking snapshot of the latest recent entries for UI/tray building.
    pub fn snapshot(&self) -> Arc<Vec<RecentEntry>> {
        self.cached
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Lazily loads existing entries from disk (or clears disk when disabled) on
    /// [`WorkerKind::Recent`].
    pub fn ensure_loaded(&self, core: &'static Core) -> Result<(), String> {
        let dir = self.dir.clone();
        let state = Arc::clone(&self.state);
        let cached = Arc::clone(&self.cached);
        let revision = Arc::clone(&self.revision);
        core.workers
            .dispatch(&core.threads, WorkerKind::Recent, move || {
                let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                if guard.ensure_initialized(&dir, &core.atomic_files) {
                    publish_snapshot(&cached, &revision, &guard.entries);
                }
            })
    }

    /// Records `img` for `session` on [`WorkerKind::Recent`], replacing any earlier
    /// picture from the same session and pruning past [`KEEP`].
    pub fn write(&self, core: &'static Core, session: u64, img: RgbaImage) -> Result<(), String> {
        self.send(core, RecentCmd::Write { session, img }, None)
    }

    /// Turns keeping on or off on [`WorkerKind::Recent`]; turning off wipes `<data_dir>/recent`.
    pub fn set_enabled(&self, core: &'static Core, on: bool) -> Result<(), String> {
        self.enabled.store(on, Ordering::Release);
        self.send(core, RecentCmd::Enable(on), None)
    }

    /// Deletes all kept captures from disk and memory on [`WorkerKind::Recent`].
    pub fn clear(&self, core: &'static Core) -> Result<(), String> {
        self.send(core, RecentCmd::Clear, None)
    }

    /// Asynchronously reads `<id>.png` on [`WorkerKind::Recent`] and sends
    /// [`RecentReply::Loaded`] or [`RecentReply::Gone`] on `reply`.
    pub fn load_full_png(
        &self,
        core: &'static Core,
        id: String,
        edit: bool,
        reply: mpsc::Sender<RecentReply>,
    ) -> Result<(), String> {
        self.send(core, RecentCmd::Load { id, edit }, Some(reply))
    }

    /// Synchronously ensures disk entries are loaded on [`WorkerKind::Recent`] and returns them.
    pub fn load_entries(&self, core: &'static Core) -> Result<Vec<RecentEntry>, String> {
        let dir = self.dir.clone();
        let state = Arc::clone(&self.state);
        let cached = Arc::clone(&self.cached);
        let revision = Arc::clone(&self.revision);
        core.workers
            .call(&core.threads, WorkerKind::Recent, move || {
                let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                if guard.ensure_initialized(&dir, &core.atomic_files) {
                    publish_snapshot(&cached, &revision, &guard.entries);
                }
                Ok(guard.entries.clone())
            })
    }

    /// Synchronously reads `<id>.png` on [`WorkerKind::Recent`], returning `None` if evicted.
    pub fn read_entry(&self, core: &'static Core, id: &str) -> Result<Option<RgbaImage>, String> {
        let dir = self.dir.clone();
        let state = Arc::clone(&self.state);
        let cached = Arc::clone(&self.cached);
        let revision = Arc::clone(&self.revision);
        let id = id.to_owned();
        core.workers
            .call(&core.threads, WorkerKind::Recent, move || {
                let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                if guard.ensure_initialized(&dir, &core.atomic_files) {
                    publish_snapshot(&cached, &revision, &guard.entries);
                }
                Ok(guard.load_image(&dir, &id))
            })
    }

    /// Dispatches an ordered [`RecentCmd`] onto [`WorkerKind::Recent`].
    pub fn send(
        &self,
        core: &'static Core,
        cmd: RecentCmd,
        reply: Option<mpsc::Sender<RecentReply>>,
    ) -> Result<(), String> {
        if let RecentCmd::Enable(on) = cmd {
            self.enabled.store(on, Ordering::Release);
        }
        self.dispatch_on(&core.workers, &core.threads, &core.atomic_files, cmd, reply)
    }

    fn dispatch_on(
        &self,
        workers: &Workers,
        threads: &Threads,
        atomic: &'static AtomicFiles,
        cmd: RecentCmd,
        reply: Option<mpsc::Sender<RecentReply>>,
    ) -> Result<(), String> {
        let dir = self.dir.clone();
        let state = Arc::clone(&self.state);
        let cached = Arc::clone(&self.cached);
        let revision = Arc::clone(&self.revision);
        let enabled_flag = Arc::clone(&self.enabled);
        workers.dispatch(threads, WorkerKind::Recent, move || {
            let guard_reply = reply.map(|tx| AnswerGuard::new(tx, || RecentReply::Gone));
            let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
            match cmd {
                RecentCmd::Write { session, img } => {
                    let mut changed = guard.ensure_initialized(&dir, atomic);
                    if guard.enabled && guard.write(&dir, atomic, session, &img) {
                        changed = true;
                    }
                    let list = guard.entries.clone();
                    if changed {
                        publish_snapshot(&cached, &revision, &list);
                    }
                    drop(guard);
                    if let Some(reply) = guard_reply {
                        reply.answer(RecentReply::Changed(list));
                    }
                }
                RecentCmd::Clear => {
                    guard.initialized = true;
                    guard.clear(&dir);
                    let list = guard.entries.clone();
                    publish_snapshot(&cached, &revision, &list);
                    drop(guard);
                    if let Some(reply) = guard_reply {
                        reply.answer(RecentReply::Changed(list));
                    }
                }
                RecentCmd::Load { id, edit } => {
                    if guard.ensure_initialized(&dir, atomic) {
                        publish_snapshot(&cached, &revision, &guard.entries);
                    }
                    let loaded = guard.load_image(&dir, &id);
                    drop(guard);
                    if let Some(reply) = guard_reply {
                        reply.answer(match loaded {
                            Some(img) => RecentReply::Loaded { img, edit },
                            None => RecentReply::Gone,
                        });
                    }
                }
                RecentCmd::Enable(on) => {
                    enabled_flag.store(on, Ordering::Release);
                    let mut changed = false;
                    if !guard.initialized {
                        guard.enabled = on;
                        changed = guard.ensure_initialized(&dir, atomic);
                    } else {
                        if !on {
                            guard.clear(&dir);
                            changed = true;
                        }
                        guard.enabled = on;
                    }
                    let list = guard.entries.clone();
                    if changed {
                        publish_snapshot(&cached, &revision, &list);
                    }
                    drop(guard);
                    if let Some(reply) = guard_reply {
                        reply.answer(RecentReply::Changed(list));
                    }
                }
            }
        })
    }
}

fn publish_snapshot(
    cached: &Mutex<Arc<Vec<RecentEntry>>>,
    revision: &AtomicU64,
    entries: &[RecentEntry],
) {
    *cached.lock().unwrap_or_else(|p| p.into_inner()) = Arc::new(entries.to_vec());
    revision.fetch_add(1, Ordering::Release);
}

/// Scales `img` down to fit within [`THUMB`] while preserving its aspect ratio.
pub fn thumbnail(img: &RgbaImage) -> RgbaImage {
    let (tw, th) = fitted(img.dimensions());
    image::imageops::thumbnail(img, tw, th)
}

/// Computes a thumbnail size fitted inside [`THUMB`], never enlarging small images.
pub fn fitted((w, h): (u32, u32)) -> (u32, u32) {
    let k = (THUMB.0 as f32 / w.max(1) as f32)
        .min(THUMB.1 as f32 / h.max(1) as f32)
        .min(1.0);
    (
        ((w as f32 * k).round() as u32).max(1),
        ((h as f32 * k).round() as u32).max(1),
    )
}

fn remove_files(dir: &Path, id: &str) {
    let _ = std::fs::remove_file(dir.join(format!("{id}.png")));
    let _ = std::fs::remove_file(dir.join(format!("{id}.thumb.png")));
}

fn write_png_atomic(atomic: &AtomicFiles, path: &Path, img: &RgbaImage) -> bool {
    atomic
        .write_atomic_by(path, |file| {
            let mut encoder = png::Encoder::new(BufWriter::new(file), img.width(), img.height());
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            writer
                .write_image_data(img.as_raw())
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            writer
                .finish()
                .map_err(|e| std::io::Error::other(e.to_string()))
        })
        .is_ok()
}

fn load_entries_from_dir(dir: &Path, atomic: &AtomicFiles) -> Vec<RecentEntry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for f in read.flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.starts_with(".tmp-") || (name.starts_with('.') && name.contains(".tmp-")) {
            let _ = std::fs::remove_file(f.path());
            continue;
        }
        let Some(id) = name.strip_suffix(".png").filter(|s| !s.ends_with(".thumb")) else {
            continue;
        };
        let Some(ms) = id.split('-').next().and_then(|m| m.parse::<u64>().ok()) else {
            continue;
        };
        let Ok(size) = image::image_dimensions(f.path()) else {
            continue;
        };
        let wanted = fitted(size);
        let kept = image::open(dir.join(format!("{id}.thumb.png")))
            .map(|i| i.to_rgba8())
            .ok()
            .filter(|t| t.dimensions() == wanted);
        let thumb = match kept {
            Some(t) => Ok(t),
            None => image::open(f.path()).map(|i| {
                let t = thumbnail(&i.to_rgba8());
                let _ = write_png_atomic(atomic, &dir.join(format!("{id}.thumb.png")), &t);
                t
            }),
        };
        let Ok(thumb) = thumb else {
            continue;
        };
        out.push(RecentEntry {
            id: id.to_owned(),
            ms,
            size,
            thumb,
        });
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

fn clear_dir(dir: &Path) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for f in read.flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.ends_with(".png")
            || name.starts_with(".tmp-")
            || (name.starts_with('.') && name.contains(".tmp-"))
        {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    struct Harness {
        _temp: tempfile::TempDir,
        dir: PathBuf,
        threads: Threads,
        workers: Workers,
        atomic: &'static AtomicFiles,
        recent: Recent,
    }

    impl Harness {
        fn new(enabled: bool) -> Self {
            let temp = tempfile::Builder::new()
                .prefix("flashrail-recent-")
                .tempdir()
                .expect("tempdir");
            let dir = temp.path().join("recent");
            Self::in_dir(temp, dir, enabled)
        }

        fn in_dir(temp: tempfile::TempDir, dir: PathBuf, enabled: bool) -> Self {
            let threads = Threads::new().expect("runtime");
            let workers = Workers::new();
            let atomic: &'static AtomicFiles = Box::leak(Box::new(AtomicFiles::new()));
            let recent = Recent::new(dir.clone(), enabled);
            Self {
                _temp: temp,
                dir,
                threads,
                workers,
                atomic,
                recent,
            }
        }

        fn send_sync(&self, cmd: RecentCmd) -> RecentReply {
            let (tx, rx) = mpsc::channel();
            self.recent
                .dispatch_on(&self.workers, &self.threads, self.atomic, cmd, Some(tx))
                .expect("dispatch");
            rx.recv_timeout(Duration::from_secs(5))
                .expect("worker answered")
        }

        fn record(&self, session: u64, img: RgbaImage) -> Vec<RecentEntry> {
            match self.send_sync(RecentCmd::Write { session, img }) {
                RecentReply::Changed(list) => list,
                other => panic!("expected Changed, got {other:?}"),
            }
        }

        fn shutdown(self) -> (tempfile::TempDir, PathBuf) {
            self.workers.close_all();
            let report = self
                .threads
                .stop_all(Instant::now() + Duration::from_secs(5));
            assert!(report.not_stopped.is_empty(), "{report:?}");
            (self._temp, self.dir)
        }
    }

    fn pic(w: u32, h: u32, v: u8) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba([v, v, v, 255]))
    }

    #[test]
    fn new_spawns_zero_threads_and_starts_lazily_on_first_op() {
        let h = Harness::new(true);
        assert!(
            h.threads.live().is_empty(),
            "Recent::new must spawn no threads"
        );
        assert!(h.recent.snapshot().is_empty());

        let list = h.record(1, pic(64, 48, 7));
        assert_eq!(list.len(), 1);
        assert_eq!(h.recent.snapshot().len(), 1);
        assert!(
            h.threads
                .live()
                .iter()
                .any(|(name, _)| name == WorkerKind::Recent.thread_name()),
            "live threads: {:?}",
            h.threads.live()
        );
        h.shutdown();
    }

    #[test]
    fn keeps_the_newest_ten_replaces_same_session_and_reloads_from_disk() {
        let h = Harness::new(true);
        let mut list = Vec::new();
        for i in 0..12u64 {
            list = h.record(i, pic(40 + i as u32, 30, i as u8));
        }
        assert_eq!(list.len(), KEEP);
        assert_eq!(list[0].size, (51, 30), "newest first");
        assert_eq!(list[KEEP - 1].size, (42, 30), "two oldest evicted");

        // Second output of the same session replaces that session's entry rather than adding.
        let list = h.record(11, pic(200, 100, 9));
        assert_eq!(list.len(), KEEP);
        assert_eq!(list[0].size, (200, 100));
        assert_eq!(
            list.iter().filter(|e| e.size == (51, 30)).count(),
            0,
            "replaced, not duplicated"
        );
        assert_eq!(h.recent.snapshot().as_ref(), &list);

        let files = std::fs::read_dir(&h.dir).unwrap().count();
        assert_eq!(files, 2 * KEEP, "one png and one thumb per kept capture");

        // Reload from disk in a fresh instance.
        let expected_ids: Vec<String> = list.iter().map(|e| e.id.clone()).collect();
        let (temp, dir) = h.shutdown();
        let h2 = Harness::in_dir(temp, dir, true);
        let loaded_id = expected_ids[0].clone();
        match h2.send_sync(RecentCmd::Load {
            id: loaded_id.clone(),
            edit: true,
        }) {
            RecentReply::Loaded { img, edit } => {
                assert_eq!(img.dimensions(), (200, 100));
                assert!(edit);
            }
            other => panic!("expected Loaded, got {other:?}"),
        }
        let reloaded = h2.recent.snapshot();
        assert_eq!(
            reloaded.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
            expected_ids
        );
        assert!(reloaded[0].thumb.width() <= THUMB.0 && reloaded[0].thumb.height() <= THUMB.1);

        match h2.send_sync(RecentCmd::Load {
            id: "missing-id".to_string(),
            edit: false,
        }) {
            RecentReply::Gone => {}
            other => panic!("expected Gone, got {other:?}"),
        }
        h2.shutdown();
    }

    #[test]
    fn turning_it_off_wipes_disk_immediately_and_stops_keeping() {
        let h = Harness::new(true);
        h.record(1, pic(10, 10, 1));
        h.record(2, pic(10, 10, 2));
        assert_eq!(h.recent.snapshot().len(), 2);

        match h.send_sync(RecentCmd::Enable(false)) {
            RecentReply::Changed(list) => assert!(list.is_empty()),
            other => panic!("expected empty Changed, got {other:?}"),
        }
        assert!(h.recent.snapshot().is_empty());
        assert_eq!(
            std::fs::read_dir(&h.dir).map(|i| i.count()).unwrap_or(0),
            0,
            "directory wiped immediately on disable"
        );

        let after_write = h.record(3, pic(10, 10, 3));
        assert!(after_write.is_empty());
        assert_eq!(std::fs::read_dir(&h.dir).map(|i| i.count()).unwrap_or(0), 0);

        let (temp, dir) = h.shutdown();

        // Off at start: leftover PNGs on disk are deleted on first worker op.
        std::fs::create_dir_all(&dir).unwrap();
        pic(5, 5, 1)
            .save(dir.join("0000000000001-1-1.png"))
            .unwrap();
        let h2 = Harness::in_dir(temp, dir, false);
        let _ = h2.send_sync(RecentCmd::Load {
            id: "0000000000001-1-1".to_string(),
            edit: false,
        });
        assert_eq!(std::fs::read_dir(&h2.dir).unwrap().count(), 0);
        h2.shutdown();
    }

    #[test]
    fn clear_removes_entries_and_preserves_unrelated_files() {
        let h = Harness::new(true);
        h.record(1, pic(32, 32, 4));
        std::fs::write(h.dir.join("keep.txt"), b"note").unwrap();

        match h.send_sync(RecentCmd::Clear) {
            RecentReply::Changed(list) => assert!(list.is_empty()),
            other => panic!("expected empty Changed, got {other:?}"),
        }
        assert!(h.recent.snapshot().is_empty());
        let names: Vec<String> = std::fs::read_dir(&h.dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["keep.txt".to_string()]);
        h.shutdown();
    }

    #[test]
    fn a_thumbnail_fits_its_box_and_keeps_its_shape() {
        assert_eq!(thumbnail(&pic(1920, 1080, 0)).dimensions(), (192, 108));
        assert_eq!(thumbnail(&pic(300, 900, 0)).dimensions(), (40, 120));
        assert_eq!(
            thumbnail(&pic(40, 20, 0)).dimensions(),
            (40, 20),
            "never enlarged"
        );
    }

    #[test]
    fn caption_formats_local_time_and_dimensions() {
        let entry = RecentEntry {
            id: "0000000000001-1-1".to_string(),
            ms: 1_700_000_000_000,
            size: (1280, 720),
            thumb: pic(10, 10, 0),
        };
        let caption = entry.caption();
        assert!(caption.ends_with("  1280 x 720"), "{caption}");
        assert_eq!(caption.len(), "HH:MM  1280 x 720".len(), "{caption}");
    }
}
