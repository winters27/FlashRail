//! Composed Windows [`Platform`](crate::engine::follow::Platform) wiring `WinStorage`,
//! `WinVolumes` (or a scratch-rooted unit), `WinLister`, `WinJournalSource`, `WinRootWatch`,
//! `WinClock`, `WinMemoryProbe`, `WinPowerSource`, `WinMappingFaults`, and `CompletionPort`.
//!
//! Used both by real-NTFS end-to-end tests in F1.5 and as the foundation for F1.6's core
//! integration (`FileIndex`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, GetWindowRect};

use super::clock::WinClock;
use super::faults::WinMappingFaults;
use super::handles::VolumeHandles;
use super::journal::WinJournalSource;
use super::lister::{WinLister, WinUnit};
use super::memory::WinMemoryProbe;
use super::port::CompletionPort;
use super::power::WinPowerSource;
use super::rootwatch::WinRootWatch;
use super::store::WinStorage;
use super::volumes::{RealVolumeOs, VolumeWatcher, WinVolumes};
use crate::engine::memory::{MemoryState, Rules};
use crate::platform::{
    Addressing, Arm, Change, ChangeSource, Clock, Cursor, EngineIo, FolderKey, Lister, Listing,
    MappingFaults, MemoryProbe, Point, Points, PowerSource, Probed, Reading, SourceKind, Storage,
    StoreError, Target, UnitId, UnitInfo, Volumes,
};

/// Custom IOCP wake keys for the `flashrail-index` thread loop (F1.6 C1).
pub const WAKE_MAILBOX: usize = 0x4D41_494C;
pub const WAKE_STOP: usize = 0x5354_4F50;
pub const WAKE_MEMORY_LOW: usize = 0x4D45_4D4C;
pub use super::journal::WAKE_JOURNAL_BASE;
pub use super::power::WAKE_POWER_CHANGED;
pub use super::rootwatch::WAKE_WATCH_BASE;
pub use super::volumes::{WAKE_PROBE_DONE, WAKE_VOLUME_EVENT};

/// Which change source a unit in [`WinPlatform`] routes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Journal,
    Watch,
}

/// Complete Windows platform implementation satisfying `EngineIo + Volumes + Lister + ChangeSource`.
pub struct WinPlatform {
    pub port: CompletionPort,
    pub storage: WinStorage,
    pub faults: WinMappingFaults,
    pub clock: WinClock,
    pub memory: WinMemoryProbe,
    pub power: WinPowerSource,
    memory_state: Arc<MemoryState>,
    pub volumes: WinVolumes<RealVolumeOs>,
    pub lister: Arc<WinLister>,
    pub journal: WinJournalSource,
    pub watch: WinRootWatch,
    /// Optional fixed unit list overriding `WinVolumes::derive` (for scratch-rooted real-NTFS
    /// tests that index a single temp directory instead of the entire machine).
    pinned_units: Option<Vec<UnitInfo>>,
    last_units: Vec<UnitInfo>,
    routes: HashMap<UnitId, Route>,
    volume_watcher: Option<VolumeWatcher>,
}

impl WinPlatform {
    /// Creates a production Windows platform rooted at `data_dir` (for `LOCK`, `CURRENT`, bases,
    /// and change logs).
    pub fn open(data_dir: &Path) -> Result<Self, StoreError> {
        let port = CompletionPort::new(1).map_err(|_| StoreError::Refused)?;
        let storage = WinStorage::open(data_dir)?;
        let faults = WinMappingFaults::new();
        let clock = WinClock::new();
        let memory = WinMemoryProbe;
        let power = WinPowerSource::new(Some(port.clone()));
        let volumes = WinVolumes::new(Some(port.clone()));
        let lister = Arc::new(WinLister::new());
        let journal = WinJournalSource::new(Some(port.clone()));
        let watch = WinRootWatch::new(Some(port.clone()));
        Ok(Self {
            port,
            storage,
            faults,
            clock,
            memory,
            power,
            memory_state: Arc::new(MemoryState::new(Rules::Windows)),
            volumes,
            lister,
            journal,
            watch,
            pinned_units: None,
            last_units: Vec::new(),
            routes: HashMap::new(),
            volume_watcher: None,
        })
    }

    /// Returns the most recent unit snapshot derived by [`sync_derived_units`] / `Volumes::derive`.
    pub fn current_units(&self) -> &[UnitInfo] {
        &self.last_units
    }

    /// Starts the hidden top-level `WM_DEVICECHANGE` volume watcher posting [`WAKE_VOLUME_EVENT`]
    /// to `self.port` (F1.6 M1). Stopped and joined cleanly on `Drop`.
    pub fn start_volume_watcher(&mut self) {
        if self.volume_watcher.is_none() {
            self.volume_watcher = VolumeWatcher::start(self.port.clone());
        }
    }

    /// Updates opt-in roots and exclusions used by [`WinVolumes::derive`].
    pub fn set_scope_hints(&mut self, opt_in_roots: &[String], excluded: &[String]) {
        self.volumes.set_scope_hints(opt_in_roots, excluded);
    }

    /// Shares an existing [`MemoryState`] with [`WinPlatform::list_workers`] so crawl worker count
    /// tracks the same hysteresis and OS low-memory signal as the engine.
    pub fn set_memory_state(&mut self, state: Arc<MemoryState>) {
        self.memory_state = state;
    }

    /// Attaches a shared shutdown flag to `WinStorage` (F1.6 M6).
    pub fn set_stop_flag(&mut self, stop: Arc<AtomicBool>) {
        self.storage.set_stop_flag(stop);
    }

    /// Posts a custom wake packet to the platform's completion port.
    pub fn post_wake(&self, key: usize) {
        let _ = self.port.post(key, 0, 0);
    }

    /// Notifies `WinJournalSource` that an overlapped journal arm completed on IOCP (Round 2 C1).
    pub fn on_journal_completion(&mut self, unit: UnitId, overlapped: usize) {
        self.journal.on_completion(unit, overlapped);
    }

    /// Creates a real-NTFS platform pinned to a single local folder `root_dir`, using either
    /// `SourceKind::Journal` (on the hosting volume's real USN journal) or `SourceKind::Watch`
    /// (`WinRootWatch` on `root_dir`).
    pub fn open_pinned(
        data_dir: &Path,
        unit_id: UnitId,
        root_dir: &Path,
        source: SourceKind,
    ) -> Result<(Self, UnitInfo), StoreError> {
        let mut this = Self::open(data_dir)?;
        let handles = Arc::new(VolumeHandles::new());
        let addressing = match source {
            SourceKind::Journal => Addressing::Key,
            SourceKind::Watch => Addressing::Path,
        };
        let win_unit = WinUnit::open_local(
            unit_id,
            root_dir,
            "NTFS",
            addressing,
            0,
            Arc::clone(&handles),
        )
        .map_err(|_| StoreError::Refused)?;
        let root_key = win_unit.root_key;
        let display = root_dir
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_string();
        this.lister.register(win_unit);

        match source {
            SourceKind::Journal => {
                // Open the hosting volume's root (`C:\`) for the real USN journal.
                let vol_root = volume_root_of(root_dir);
                this.journal
                    .register_volume(unit_id, &vol_root, Arc::clone(&handles))
                    .map_err(|_| StoreError::Refused)?;
                this.routes.insert(unit_id, Route::Journal);
            }
            SourceKind::Watch => {
                this.watch
                    .register_root(unit_id, root_dir, false, true, Arc::clone(&handles));
                this.routes.insert(unit_id, Route::Watch);
            }
        }

        let info = UnitInfo {
            id: unit_id,
            mounts: vec![display.clone()],
            display,
            fs: "NTFS".to_string(),
            fixed: true,
            addressing,
            source,
            present: true,
            root: root_key,
            time_bias: 0,
        };
        this.pinned_units = Some(vec![info.clone()]);
        Ok((this, info))
    }

    /// Re-syncs derived OS volumes into `lister`, `journal`, and `watch`, unregistering departed
    /// (`!present` or absent) units so OS volume handles release cleanly for safe eject (F1.6 M1).
    pub fn sync_derived_units(&mut self) -> Vec<UnitInfo> {
        let units = self.volumes.derive();
        let present_ids: HashSet<UnitId> =
            units.iter().filter(|u| u.present).map(|u| u.id).collect();
        let departed: Vec<(UnitId, Route)> = self
            .routes
            .iter()
            .filter(|(id, _)| !present_ids.contains(id))
            .map(|(&id, &route)| (id, route))
            .collect();
        for (id, route) in departed {
            match route {
                Route::Journal => self.journal.unregister(id),
                Route::Watch => self.watch.unregister(id),
            }
            self.lister.unregister(id);
            self.routes.remove(&id);
        }
        for u in &units {
            if !u.present {
                continue;
            }
            if let Some(handles) = self.volumes.handles_of(u.id) {
                let route = match u.source {
                    SourceKind::Journal => Route::Journal,
                    SourceKind::Watch => Route::Watch,
                };
                if !self.routes.contains_key(&u.id) {
                    let mount_str = if u.display.len() == 2 && u.display.ends_with(':') {
                        format!(r"{}\", u.display)
                    } else {
                        u.display.clone()
                    };
                    if let Ok(wu) = WinUnit::open_local(
                        u.id,
                        Path::new(&mount_str),
                        &u.fs,
                        u.addressing,
                        u.time_bias,
                        Arc::clone(&handles),
                    ) {
                        self.lister.register(wu);
                    }
                    match route {
                        Route::Journal => {
                            let _ = self.journal.register_volume(
                                u.id,
                                Path::new(&mount_str),
                                Arc::clone(&handles),
                            );
                        }
                        Route::Watch => {
                            let is_net = u.display.starts_with(r"\\");
                            self.watch.register_root(
                                u.id,
                                Path::new(&mount_str),
                                is_net,
                                false,
                                Arc::clone(&handles),
                            );
                        }
                    }
                    self.routes.insert(u.id, route);
                }
            }
        }
        self.last_units = units.clone();
        units
    }
}

fn volume_root_of(path: &Path) -> std::path::PathBuf {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        std::path::PathBuf::from(format!(r"{}:\", bytes[0] as char))
    } else {
        path.to_path_buf()
    }
}

impl Points for WinPlatform {
    fn reach(&mut self, _point: Point) {}
    fn begin_batch(&mut self) {}
}

impl EngineIo for WinPlatform {
    fn storage(&mut self) -> &mut dyn Storage {
        &mut self.storage
    }

    fn stored(&self) -> &dyn Storage {
        &self.storage
    }

    fn storage_and_faults(&mut self) -> (&mut dyn Storage, Option<&mut dyn MappingFaults>) {
        (&mut self.storage, Some(&mut self.faults))
    }

    fn storage_and_memory(&mut self) -> (&mut dyn Storage, &dyn MemoryProbe) {
        (&mut self.storage, &self.memory)
    }

    fn clock_now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    fn set_retry_timer(&mut self, at_ms: Option<u64>) {
        self.clock.set_timer(at_ms);
    }

    fn memory_reading(&self) -> Reading {
        self.memory.read()
    }

    fn power_saver(&self) -> bool {
        self.power.saver()
    }

    fn idle_for(&mut self) -> Duration {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if unsafe { GetLastInputInfo(&mut lii) }.as_bool() {
            let now = unsafe { GetTickCount() };
            Duration::from_millis(u64::from(now.wrapping_sub(lii.dwTime)))
        } else {
            Duration::ZERO
        }
    }

    fn full_screen(&mut self) -> bool {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return false;
        }
        let mut class_buf = [0u16; 64];
        let class_len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
        if class_len > 0 {
            let class = String::from_utf16_lossy(&class_buf[..class_len as usize]);
            if matches!(
                class.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }
        let mut win_rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut win_rect) }.is_err() {
            return false;
        }
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if monitor.0.is_null() {
            return false;
        }
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        win_rect.left <= m.left
            && win_rect.top <= m.top
            && win_rect.right >= m.right
            && win_rect.bottom >= m.bottom
    }
}

impl Volumes for WinPlatform {
    fn derive(&mut self) -> Vec<UnitInfo> {
        if let Some(ref pinned) = self.pinned_units {
            return pinned.clone();
        }
        self.sync_derived_units()
    }

    fn root_alive(&mut self, unit: UnitId) -> bool {
        if let Some(ref pinned) = self.pinned_units {
            return pinned
                .iter()
                .find(|u| u.id == unit)
                .is_some_and(|u| u.present && Path::new(&u.display).is_dir());
        }
        self.volumes.root_alive(unit)
    }
}

impl Lister for WinPlatform {
    fn list(&mut self, unit: UnitId, target: &Target) -> Listing {
        self.lister.list_shared(unit, target)
    }

    fn list_workers(&self) -> usize {
        let state = self.memory_state.read(&self.memory);
        super::crawler::thread_count(state, self.power.saver())
    }

    fn list_batch(&mut self, unit: UnitId, targets: &[Target]) -> Vec<Listing> {
        let workers = self.list_workers();
        self.lister.list_batch_shared(unit, targets, workers)
    }

    fn read(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Option<Vec<u8>> {
        self.lister.read_shared(unit, folder, name)
    }

    fn links(&mut self, unit: UnitId, file: u128) -> Vec<FolderKey> {
        self.lister.links_shared(unit, file)
    }

    fn probe(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Probed {
        self.lister.probe_shared(unit, folder, name)
    }
}

impl ChangeSource for WinPlatform {
    fn resume(&mut self, unit: UnitId, cursor: Option<Cursor>) {
        match self.routes.get(&unit).copied() {
            Some(Route::Journal) => self.journal.resume(unit, cursor),
            Some(Route::Watch) => self.watch.resume(unit, cursor),
            None => {}
        }
    }

    fn step(&mut self, unit: UnitId, budget: usize) -> Change {
        match self.routes.get(&unit).copied() {
            Some(Route::Journal) => self.journal.step(unit, budget),
            Some(Route::Watch) => self.watch.step(unit, budget),
            None => Change::Unavailable(21),
        }
    }

    fn arm(&mut self, unit: UnitId, mode: Arm) {
        match self.routes.get(&unit).copied() {
            Some(Route::Journal) => self.journal.arm(unit, mode),
            Some(Route::Watch) => self.watch.arm(unit, mode),
            None => {}
        }
    }
}
