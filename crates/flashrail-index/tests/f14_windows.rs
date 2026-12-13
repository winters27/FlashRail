//! Card F1.4 integration and unit tests: Windows volumes, counted handles, completion port,
//! memory probe, mapping faults, NTFS/path lister, multi-threaded crawler, cloud placeholders,
//! and scope spellings / exclusions on real NTFS.

#![cfg(windows)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_index::engine::memory::{MemoryState, Rules as MemRules, State as MemState};
use flashrail_index::engine::scope;
use flashrail_index::platform::windows::clock::WinClock;
use flashrail_index::platform::windows::crawler::{
    crawl_unit, resume_crawl, thread_count, CrawlOptions, CALM_THREADS, REDUCED_THREADS,
};
use flashrail_index::platform::windows::faults::{
    record_fault_for_address, WinMappingFaults, MAX_RANGES,
};
use flashrail_index::platform::windows::handles::{CountedHandle, VolumeHandles};
use flashrail_index::platform::windows::lister::{
    bytes_to_kib, classify_child, filetime_to_unix_secs, WinLister, WinUnit,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, IO_REPARSE_TAG_PROJFS,
};
use flashrail_index::platform::windows::memory::WinMemoryProbe;
use flashrail_index::platform::windows::port::{CompletionPort, WaitResult};
use flashrail_index::platform::windows::spellings::{
    canonical_spelling, default_exclusions_v2, expand_env, lexical, resolve_windows_scope,
    DEFAULTS_VERSION,
};
use flashrail_index::platform::windows::volumes::{
    display_mount, extent_bus_admitted, fat_times_equal, DiskExtentBus, KeptRoots, OsVolume,
    ProbeAnswer, VolumeEvent, VolumeOs, WinVolumes, BUS_FILE_BACKED_VIRTUAL, BUS_MMC, BUS_NVME,
    BUS_SATA, BUS_SD, BUS_SPACES, BUS_USB, DRIVE_CDROM, DRIVE_FIXED,
};
use flashrail_index::platform::{
    Addressing, ChildKind, Clock, MappingFaults, MemoryProbe, Outcome, Probed, SourceKind,
    Target, Volumes,
};
use flashrail_match::scope::folded;

/// RAII temp folder under `%TEMP%` (never inside `C:\Sill`), removed automatically on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let temp = std::fs::canonicalize(std::env::temp_dir()).expect("the temp folder's whole name");
        let temp = temp.to_str().expect("a name in Unicode").trim_start_matches(r"\\?\");
        let path = Path::new(temp).join(format!("flashrail-f14-{tag}-{pid}-{n}"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Creates an NTFS directory junction `link -> target` via `cmd /C mklink /J` (unelevated).
fn make_junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link.to_string_lossy(),
            &target.to_string_lossy(),
        ])
        .output()
        .expect("run mklink /J");
    assert!(
        status.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

// ------------------------------------------------------------------ fake OS for T-volumes / T-remove

struct FakeOsState {
    volumes: Vec<OsVolume>,
    sys_guid: Option<String>,
    home_guid: Option<String>,
    local_bias: i32,
    probes: HashMap<String, ProbeBehavior>,
    probe_calls: HashMap<String, usize>,
    root_alive: HashMap<u32, bool>,
    open_fails: HashMap<String, bool>,
    net_present: HashMap<String, bool>,
}

#[derive(Clone)]
enum ProbeBehavior {
    Immediate(ProbeAnswer),
    HangUntilCancelled { release: Arc<AtomicBool> },
}

struct FakeVolumeOs {
    state: Mutex<FakeOsState>,
}

impl FakeVolumeOs {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeOsState {
                volumes: Vec::new(),
                sys_guid: None,
                home_guid: None,
                local_bias: 28_800,
                probes: HashMap::new(),
                probe_calls: HashMap::new(),
                root_alive: HashMap::new(),
                open_fails: HashMap::new(),
                net_present: HashMap::new(),
            }),
        })
    }
}

impl VolumeOs for FakeVolumeOs {
    fn enumerate(&self) -> Vec<OsVolume> {
        self.state.lock().unwrap().volumes.clone()
    }

    fn system_volume_guid(&self) -> Option<String> {
        self.state.lock().unwrap().sys_guid.clone()
    }

    fn home_volume_guid(&self) -> Option<String> {
        self.state.lock().unwrap().home_guid.clone()
    }

    fn local_time_bias_secs(&self) -> i32 {
        self.state.lock().unwrap().local_bias
    }

    fn is_mount_hidden(&self, _mount: &str) -> bool {
        false
    }

    fn probe_volume(
        &self,
        guid: &str,
        pool: &Arc<VolumeHandles>,
        deadline: Duration,
    ) -> ProbeAnswer {
        let key = guid.to_ascii_lowercase();
        let behavior = {
            let mut g = self.state.lock().unwrap();
            *g.probe_calls.entry(key.clone()).or_insert(0) += 1;
            g.probes
                .get(&key)
                .cloned()
                .unwrap_or(ProbeBehavior::Immediate(ProbeAnswer::Refused(1)))
        };
        let Ok(_counted) = pool.register_synthetic() else {
            return ProbeAnswer::Refused(21);
        };
        match behavior {
            ProbeBehavior::Immediate(ans) => ans,
            ProbeBehavior::HangUntilCancelled { release } => {
                let start = Instant::now();
                while start.elapsed() < deadline {
                    if pool.is_draining() || release.load(Ordering::Acquire) {
                        return ProbeAnswer::TimedOut;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                ProbeAnswer::TimedOut
            }
        }
    }

    fn open_roots(
        &self,
        guid: &str,
        is_ntfs: bool,
        pool: &Arc<VolumeHandles>,
    ) -> Result<KeptRoots, u32> {
        let key = guid.to_ascii_lowercase();
        if self
            .state
            .lock()
            .unwrap()
            .open_fails
            .get(&key)
            .copied()
            .unwrap_or(false)
        {
            return Err(21);
        }
        let sync_root = pool.register_synthetic()?;
        let overlapped_root = if is_ntfs {
            Some(pool.register_synthetic()?)
        } else {
            None
        };
        Ok(KeptRoots {
            sync_root,
            overlapped_root,
            root_key: 5,
        })
    }

    fn check_root_alive(&self, _handle: &CountedHandle, expected_serial: u32) -> bool {
        self.state
            .lock()
            .unwrap()
            .root_alive
            .get(&expected_serial)
            .copied()
            .unwrap_or(true)
    }

    fn probe_network_root(&self, unc: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .net_present
            .get(&unc.to_ascii_lowercase())
            .copied()
            .unwrap_or(false)
    }
}

// ------------------------------------------------------------------ 1. memory, faults, port, clock

#[test]
fn win_memory_probe_reads_real_physical_and_commit() {
    let probe = WinMemoryProbe;
    let reading = probe.read();
    assert!(reading.total > 0, "total physical memory must be positive");
    assert!(reading.available <= reading.total);
    assert!(reading.load.is_some_and(|l| l <= 100));
    let commit = reading.commit.expect("Windows reading has commit headroom");
    assert!(commit.limit >= reading.total);
    let state = MemoryState::new(MemRules::Windows);
    let _ = state.read(&probe);
}

#[test]
fn win_mapping_faults_records_and_clears_256_ranges() {
    WinMappingFaults::clear_breadcrumb();
    let mut faults = WinMappingFaults::new();
    let r1 = faults.register(0x1000_0000, 4096).expect("register r1");
    let r2 = faults.register(0x2000_0000, 8192).expect("register r2");
    assert_eq!(faults.register(0x3000_0000, 0), None, "zero-len refused");

    // Fault outside every range leaves breadcrumb empty.
    assert_eq!(record_fault_for_address(0x0500_0000, 0xC000_009C), None);
    assert_eq!(faults.breadcrumb(), None);

    // Fault inside r2 records (r2, status).
    assert_eq!(record_fault_for_address(0x2000_1234, 0xC000_009C), Some(r2));
    assert_eq!(faults.breadcrumb(), Some((r2, 0xC000_009C)));

    // Clearing r2 clears its breadcrumb.
    faults.clear(r2);
    assert_eq!(faults.breadcrumb(), None);
    assert_eq!(record_fault_for_address(0x2000_1234, 0xC000_009C), None);

    // Fill up to MAX_RANGES (r1 is already 1 slot); next registration fails gracefully.
    let mut ids = vec![r1];
    for i in 1..MAX_RANGES {
        let id = faults
            .register(0x4000_0000 + i * 0x1000, 0x1000)
            .expect("slot available");
        ids.push(id);
    }
    assert_eq!(faults.register(0x9000_0000, 0x1000), None, "257th slot refused");
    drop(faults);
    // Drop cleared all owned slots so a fresh registrar can register again.
    let mut fresh = WinMappingFaults::new();
    assert!(fresh.register(0x1000_0000, 4096).is_some());
}

#[test]
fn win_port_and_waitable_timer_wake_alertable() {
    let port = CompletionPort::new(1).expect("create IOCP");
    port.post(0xCAFE, 42, 0x1234).expect("post packet");
    match port.wait(500, 4, true) {
        WaitResult::Packets(pkts) => {
            assert_eq!(pkts.len(), 1);
            assert_eq!(pkts[0].key, 0xCAFE);
            assert_eq!(pkts[0].bytes, 42);
            assert_eq!(pkts[0].overlapped, 0x1234);
        }
        other => panic!("expected packet, got {other:?}"),
    }

    // Waitable timer APC wakes alertable wait, does NOT run during non-alertable wait.
    let mut clock = WinClock::new();
    let now = clock.now_ms();
    clock.set_timer_with_tolerance(Some(now + 40), Some(4));

    // Non-alertable wait times out without firing the APC.
    assert_eq!(port.wait(120, 4, false), WaitResult::Timeout);
    assert!(!clock.take_fired(), "non-alertable wait must not run APC");

    // Next alertable wait runs the queued APC immediately (`WaitResult::Apc`).
    assert_eq!(port.wait(500, 4, true), WaitResult::Apc);
    assert!(clock.take_fired(), "alertable wait must run APC");

    // Cancelled timer does not fire.
    let now2 = clock.now_ms();
    clock.set_timer_with_tolerance(Some(now2 + 40), Some(4));
    clock.set_timer(None);
    assert_eq!(port.wait(120, 4, true), WaitResult::Timeout);
    assert!(!clock.take_fired());
}

// ------------------------------------------------------------------ 2. T-volumes & T-remove

#[test]
fn t_volumes_real_machine_derives_c_and_root_alive() {
    let mut vols = WinVolumes::new(None);
    let units = vols.derive();
    let c = units
        .iter()
        .find(|u| u.display.eq_ignore_ascii_case("C:"))
        .expect("C: must be derived on first call (system volume)");
    assert!(c.fixed, "C: is always a fixed member");
    assert!(c.present, "C: is present");
    assert_eq!(c.fs.to_ascii_uppercase(), "NTFS");
    assert_eq!(c.addressing, Addressing::Key);
    assert_eq!(c.source, SourceKind::Journal);
    assert_eq!(c.time_bias, 0);
    assert!(vols.root_alive(c.id), "C: root handle must be alive");
}

#[test]
fn t_volumes_system_and_home_always_members_even_on_bus15_and_folder_mount() {
    let os = FakeVolumeOs::new();
    let g_sys = r"\\?\volume{11111111-0000-0000-0000-000000000001}\".to_string();
    let g_home = r"\\?\volume{22222222-0000-0000-0000-000000000002}\".to_string();
    {
        let mut s = os.state.lock().unwrap();
        s.sys_guid = Some(g_sys.clone());
        s.home_guid = Some(g_home.clone());
        s.volumes = vec![
            OsVolume {
                guid: g_sys.clone(),
                mounts: vec![r"C:\".into()],
                serial: 0x1111,
                fs: "NTFS".into(),
                drive_type: DRIVE_FIXED,
            },
            OsVolume {
                guid: g_home.clone(),
                mounts: vec![r"C:\Users\Brandon\".into()],
                serial: 0x2222,
                fs: "NTFS".into(),
                drive_type: DRIVE_FIXED,
            },
        ];
        // Even if probes would refuse or report bus 15, system and home are always members!
        s.probes.insert(
            g_sys.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![DiskExtentBus {
                disk_number: 0,
                bus_type: BUS_FILE_BACKED_VIRTUAL,
                removable_media: false,
                pool_disks: Vec::new(),
            }])),
        );
        s.probes.insert(
            g_home.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![DiskExtentBus {
                disk_number: 1,
                bus_type: BUS_FILE_BACKED_VIRTUAL,
                removable_media: false,
                pool_disks: Vec::new(),
            }])),
        );
    }

    let mut vols = WinVolumes::with_os(Arc::clone(&os), None);
    let units = vols.derive();
    assert_eq!(units.len(), 2, "system and home are members immediately");
    assert!(units.iter().any(|u| u.display == "C:" && u.fixed && u.present));
    assert!(units
        .iter()
        .any(|u| u.display == r"C:\Users\Brandon" && u.fixed && u.present));
}

#[test]
fn t_volumes_multi_extent_bus15_emmc_and_spaces_rules() {
    // Pure bus admission checks (M10, m9):
    assert!(extent_bus_admitted(
        DRIVE_FIXED,
        &DiskExtentBus {
            disk_number: 0,
            bus_type: BUS_FILE_BACKED_VIRTUAL,
            removable_media: false,
            pool_disks: Vec::new(),
        }
    ));
    assert!(!extent_bus_admitted(
        DRIVE_CDROM,
        &DiskExtentBus {
            disk_number: 0,
            bus_type: BUS_FILE_BACKED_VIRTUAL,
            removable_media: false,
            pool_disks: Vec::new(),
        }
    ));
    assert!(extent_bus_admitted(
        DRIVE_FIXED,
        &DiskExtentBus {
            disk_number: 0,
            bus_type: BUS_MMC,
            removable_media: false,
            pool_disks: Vec::new(),
        }
    ));
    assert!(!extent_bus_admitted(
        DRIVE_FIXED,
        &DiskExtentBus {
            disk_number: 0,
            bus_type: BUS_SD,
            removable_media: true,
            pool_disks: Vec::new(),
        }
    ));
    assert!(extent_bus_admitted(
        DRIVE_FIXED,
        &DiskExtentBus {
            disk_number: 0,
            bus_type: BUS_SPACES,
            removable_media: false,
            pool_disks: vec![(BUS_SATA, false), (BUS_NVME, false)],
        }
    ));
    assert!(!extent_bus_admitted(
        DRIVE_FIXED,
        &DiskExtentBus {
            disk_number: 0,
            bus_type: BUS_SPACES,
            removable_media: false,
            pool_disks: vec![(BUS_SATA, false), (BUS_USB, true)],
        }
    ));

    // Display mount: lowest drive letter, else shortest folder mount in byte order.
    assert_eq!(
        display_mount(&[r"Z:\".into(), r"C:\mnt\a".into(), r"D:\".into()]),
        Some("D:".into())
    );
    assert_eq!(
        display_mount(&[r"C:\mnt\longer".into(), r"C:\mnt\b".into(), r"C:\mnt\a".into()]),
        Some(r"C:\mnt\a".into())
    );

    // End-to-end WinVolumes derivation with 2-extent SATA (member), 2-extent SATA+USB (out),
    // bus-15 fixed VHDX Dev Drive (member), and bus-15 CDROM ISO (out).
    let os = FakeVolumeOs::new();
    let g_sata2 = r"\\?\volume{aaaa0001-0000-0000-0000-000000000001}\".to_string();
    let g_mixed = r"\\?\volume{aaaa0002-0000-0000-0000-000000000002}\".to_string();
    let g_vhdx = r"\\?\volume{aaaa0003-0000-0000-0000-000000000003}\".to_string();
    let g_iso = r"\\?\volume{aaaa0004-0000-0000-0000-000000000004}\".to_string();
    {
        let mut s = os.state.lock().unwrap();
        s.volumes = vec![
            OsVolume {
                guid: g_sata2.clone(),
                mounts: vec![r"D:\".into()],
                serial: 1,
                fs: "NTFS".into(),
                drive_type: DRIVE_FIXED,
            },
            OsVolume {
                guid: g_mixed.clone(),
                mounts: vec![r"E:\".into()],
                serial: 2,
                fs: "NTFS".into(),
                drive_type: DRIVE_FIXED,
            },
            OsVolume {
                guid: g_vhdx.clone(),
                mounts: vec![r"F:\".into()],
                serial: 3,
                fs: "ReFS".into(),
                drive_type: DRIVE_FIXED,
            },
            OsVolume {
                guid: g_iso.clone(),
                mounts: vec![r"G:\".into()],
                serial: 4,
                fs: "NTFS".into(),
                drive_type: DRIVE_CDROM,
            },
        ];
        s.probes.insert(
            g_sata2.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![
                DiskExtentBus {
                    disk_number: 1,
                    bus_type: BUS_SATA,
                    removable_media: false,
                    pool_disks: Vec::new(),
                },
                DiskExtentBus {
                    disk_number: 2,
                    bus_type: BUS_SATA,
                    removable_media: false,
                    pool_disks: Vec::new(),
                },
            ])),
        );
        s.probes.insert(
            g_mixed.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![
                DiskExtentBus {
                    disk_number: 1,
                    bus_type: BUS_SATA,
                    removable_media: false,
                    pool_disks: Vec::new(),
                },
                DiskExtentBus {
                    disk_number: 3,
                    bus_type: BUS_USB,
                    removable_media: true,
                    pool_disks: Vec::new(),
                },
            ])),
        );
        s.probes.insert(
            g_vhdx.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![DiskExtentBus {
                disk_number: 4,
                bus_type: BUS_FILE_BACKED_VIRTUAL,
                removable_media: false,
                pool_disks: Vec::new(),
            }])),
        );
        s.probes.insert(
            g_iso.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![DiskExtentBus {
                disk_number: 5,
                bus_type: BUS_FILE_BACKED_VIRTUAL,
                removable_media: false,
                pool_disks: Vec::new(),
            }])),
        );
    }

    let port = CompletionPort::new(1).expect("port");
    let mut vols = WinVolumes::with_os(Arc::clone(&os), Some(port.clone()));
    let _ = vols.derive(); // Spawns probes off-thread.

    // Wait for probes to post completion packets.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut units = Vec::new();
    while Instant::now() < deadline {
        let _ = port.wait(50, 8, false);
        units = vols.derive();
        if units.len() == 2 {
            break;
        }
    }
    let displays: Vec<&str> = units.iter().map(|u| u.display.as_str()).collect();
    assert_eq!(displays, vec!["D:", "F:"], "only 2-extent SATA and fixed VHDX Dev Drive admitted");
    let f = units.iter().find(|u| u.display == "F:").unwrap();
    assert_eq!(f.addressing, Addressing::Path, "ReFS is path-addressed until F1.5b");
    assert_eq!(f.source, SourceKind::Watch);
}

#[test]
fn t_volumes_hanging_probe_on_non_system_d_never_blocks_derive() {
    // Platform m4: hang on non-system fake D:; C: answers immediately while D: stays out.
    let os = FakeVolumeOs::new();
    let release = Arc::new(AtomicBool::new(false));
    let g_c = r"\\?\volume{bbbb0001-0000-0000-0000-000000000001}\".to_string();
    let g_d = r"\\?\volume{bbbb0002-0000-0000-0000-000000000002}\".to_string();
    {
        let mut s = os.state.lock().unwrap();
        s.sys_guid = Some(g_c.clone());
        s.home_guid = Some(g_c.clone());
        s.volumes = vec![
            OsVolume {
                guid: g_c.clone(),
                mounts: vec![r"C:\".into()],
                serial: 10,
                fs: "NTFS".into(),
                drive_type: DRIVE_FIXED,
            },
            OsVolume {
                guid: g_d.clone(),
                mounts: vec![r"D:\".into()],
                serial: 20,
                fs: "NTFS".into(),
                drive_type: DRIVE_FIXED,
            },
        ];
        s.probes.insert(
            g_d.clone(),
            ProbeBehavior::HangUntilCancelled {
                release: Arc::clone(&release),
            },
        );
    }

    let mut vols = WinVolumes::with_os(Arc::clone(&os), None);
    vols.set_probe_deadline(Duration::from_millis(250));

    let t0 = Instant::now();
    let units = vols.derive();
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "derive() must never wait on D:'s hanging probe (took {elapsed:?})"
    );
    assert_eq!(units.len(), 1);
    assert_eq!(units[0].display, "C:");

    // Sabotage check: waiting on the probe WOULD block until the 250 ms deadline!
    vols.sabotage_wait_on_probe = true;
    // Force a fresh arrival for D:
    vols.on_event(&g_d, VolumeEvent::Arrival);
    let t_sab = Instant::now();
    let _ = vols.derive();
    assert!(
        t_sab.elapsed() >= Duration::from_millis(200),
        "sabotage_wait_on_probe must block on D:'s probe"
    );
    release.store(true, Ordering::Release);
}

#[test]
fn t_volumes_cached_sata_arriving_on_usb_leaves_membership() {
    // Platform m2: start is an arrival; plain summon uses cache (no re-probe); re-arrival on USB
    // re-probes and drops membership.
    let os = FakeVolumeOs::new();
    let g_d = r"\\?\volume{cccc0001-0000-0000-0000-000000000001}\".to_string();
    {
        let mut s = os.state.lock().unwrap();
        s.volumes = vec![OsVolume {
            guid: g_d.clone(),
            mounts: vec![r"D:\".into()],
            serial: 0xDEAD,
            fs: "NTFS".into(),
            drive_type: DRIVE_FIXED,
        }];
        s.probes.insert(
            g_d.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![DiskExtentBus {
                disk_number: 1,
                bus_type: BUS_SATA,
                removable_media: false,
                pool_disks: Vec::new(),
            }])),
        );
    }

    let port = CompletionPort::new(1).expect("port");
    let mut vols = WinVolumes::with_os(Arc::clone(&os), Some(port.clone()));
    let _ = vols.derive();
    let _ = port.wait(500, 4, false);
    let units = vols.derive();
    assert_eq!(units.len(), 1, "SATA D: is a member after initial arrival probe");
    let calls_after_start = *os.state.lock().unwrap().probe_calls.get(&g_d).unwrap_or(&0);
    assert_eq!(calls_after_start, 1);

    // Plain summon (`derive()` while present): must NOT re-probe.
    let _ = vols.derive();
    assert_eq!(
        *os.state.lock().unwrap().probe_calls.get(&g_d).unwrap_or(&0),
        1,
        "plain summon must read cached probe"
    );

    // Disk moved into USB dock and re-arrives: bus is now USB.
    {
        let mut s = os.state.lock().unwrap();
        s.probes.insert(
            g_d.clone(),
            ProbeBehavior::Immediate(ProbeAnswer::Extents(vec![DiskExtentBus {
                disk_number: 1,
                bus_type: BUS_USB,
                removable_media: true,
                pool_disks: Vec::new(),
            }])),
        );
    }
    vols.on_event(&g_d, VolumeEvent::Arrival);
    let _ = vols.derive();
    let _ = port.wait(500, 4, false);
    let units = vols.derive();
    assert!(units.is_empty(), "SATA disk re-arriving on USB must leave membership");
    assert_eq!(
        *os.state.lock().unwrap().probe_calls.get(&g_d).unwrap_or(&0),
        2
    );
}

#[test]
fn t_remove_drains_counted_handles_and_reopens_with_identity_check() {
    let os = FakeVolumeOs::new();
    let g_d = r"\\?\volume{dddd0001-0000-0000-0000-000000000001}\".to_string();
    {
        let mut s = os.state.lock().unwrap();
        s.sys_guid = Some(g_d.clone());
        s.volumes = vec![OsVolume {
            guid: g_d.clone(),
            mounts: vec![r"D:\".into()],
            serial: 0x1001,
            fs: "NTFS".into(),
            drive_type: DRIVE_FIXED,
        }];
    }

    let mut vols = WinVolumes::with_os(Arc::clone(&os), None);
    vols.set_reopen_after(Duration::from_millis(60));
    let u1 = vols.derive();
    assert_eq!(u1.len(), 1);
    let id1 = u1[0].id;
    assert!(vols.root_alive(id1));

    // Hold a counted op on another thread that releases promptly when draining starts.
    let pool = vols.handles_of(id1).expect("pool");
    let worker_handle = pool.register_synthetic().expect("counted handle");
    let pool_bg = Arc::clone(&pool);
    let releaser = std::thread::spawn(move || {
        while !pool_bg.is_draining() {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(worker_handle);
    });

    let outcome = vols
        .on_event(&g_d, VolumeEvent::QueryRemove)
        .expect("drain outcome");
    releaser.join().unwrap();
    assert!(outcome.drained, "drain must finish cleanly once handles release");
    assert_eq!(outcome.remaining, 0);
    assert!(pool.is_draining());
    assert!(pool.register_synthetic().is_err(), "new counts refused while draining");
    assert!(!vols.root_alive(id1), "root_alive must be false while Closing");

    let during_close = vols.derive();
    assert!(!during_close[0].present, "Closing volume answers not present");

    // After reopen_after (> 5 s in prod, 60 ms here), derivation reopens the same identity.
    std::thread::sleep(Duration::from_millis(80));
    let reopened = vols.derive();
    assert_eq!(reopened[0].id, id1, "same identity keeps UnitId");
    assert!(reopened[0].present);
    assert!(vols.root_alive(id1));

    // If volume serial changes on the same GUID (formatted / different stick), it gets a new UnitId!
    os.state.lock().unwrap().volumes[0].serial = 0x2002;
    let reformatted = vols.derive();
    assert_ne!(reformatted[0].id, id1, "changed serial is a brand-new volume identity");
}

#[test]
fn fat_time_zone_change_writes_nothing() {
    // Platform m6: FAT32 shifts by DST (3600 s) compare equal; exFAT keeps UTC so 3600 s differs.
    assert!(fat_times_equal("FAT32", 1_700_000_000, 1_700_003_600, 28_800, 25_200));
    assert!(fat_times_equal("FAT16", 1_700_000_000, 1_699_996_400, 25_200, 28_800));
    assert!(!fat_times_equal("FAT32", 1_700_000_000, 1_700_000_123, 28_800, 25_200));
    assert!(!fat_times_equal("exFAT", 1_700_000_000, 1_700_003_600, 28_800, 25_200));
    assert!(fat_times_equal("exFAT", 1_700_000_000, 1_700_000_000, 28_800, 25_200));
    assert!(!fat_times_equal("NTFS", 1_700_000_000, 1_700_003_600, 28_800, 25_200));

    // Verify `filetime_to_unix_secs` applies bias for FAT32 and leaves exFAT/NTFS untouched.
    let ft_2024: i64 = 133_485_000_000_000_000;
    let ntfs_t = filetime_to_unix_secs(ft_2024, "NTFS", 28_800);
    let exfat_t = filetime_to_unix_secs(ft_2024, "exFAT", 28_800);
    let fat32_t = filetime_to_unix_secs(ft_2024, "FAT32", 28_800);
    assert_eq!(ntfs_t, exfat_t);
    assert_eq!(ntfs_t - fat32_t, 28_800);
}

// ------------------------------------------------------------------ 3. Real NTFS lister & crawler

#[test]
fn crawl_real_ntfs_key_and_path_match_links_probe_and_hardlinks() {
    let dir = TempDir::new("lister");
    let root = dir.path();
    let sub = root.join("alpha");
    let target_dir = root.join("real_target");
    let link_dir = root.join("junc_link");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();
    std::fs::write(sub.join("hello.txt"), vec![b'a'; 2050]).unwrap();
    std::fs::write(sub.join(".gitignore"), b"*.log\n").unwrap();
    std::fs::write(target_dir.join("inside.txt"), b"x").unwrap();
    make_junction(&link_dir, &target_dir);

    // Create a real NTFS hard link of `hello.txt` inside `real_target`.
    let hl_path = target_dir.join("hello_link.txt");
    std::fs::hard_link(sub.join("hello.txt"), &hl_path).unwrap();

    // Test both `Addressing::Key` (NTFS FileIdExtdDirectoryInfo) and `Addressing::Path`
    // (FindFirstFileExW) against the exact same real NTFS tree.
    let pool = Arc::new(VolumeHandles::new());
    let lister = WinLister::new();
    let u_key = WinUnit::open_local(1, root, "NTFS", Addressing::Key, 0, Arc::clone(&pool))
        .expect("open NTFS key unit");
    let root_key = u_key.root_key;
    lister.register(u_key);
    let u_path = WinUnit::open_local(2, root, "FAT32", Addressing::Path, 0, Arc::clone(&pool))
        .expect("open path unit");
    lister.register(u_path);

    let key_root_list = lister.list_shared(1, &Target::Key(root_key));
    assert_eq!(key_root_list.outcome, Outcome::Listed);
    assert_eq!(key_root_list.key, Some(root_key));
    assert!(key_root_list.path.is_empty());

    // Junction must be classified as `ChildKind::Link`, never `ChildKind::Folder`.
    let junc_child = key_root_list
        .children
        .iter()
        .find(|c| String::from_utf16_lossy(&c.name).eq_ignore_ascii_case("junc_link"))
        .expect("junc_link child");
    assert_eq!(junc_child.kind, ChildKind::Link);

    // Listing the junction itself returns `Listed` with 0 children and `kind: Some(ChildKind::Link)`.
    let junc_list = lister.list_shared(1, &Target::Path(vec![wide("junc_link")]));
    assert_eq!(junc_list.outcome, Outcome::Listed);
    assert_eq!(junc_list.kind, Some(ChildKind::Link));
    assert!(junc_list.children.is_empty(), "name surrogate must never be enumerated");

    // `alpha` listed by key: check file KiB rounding (`2050 -> 3 KiB`) and rule file `read()`.
    let alpha_child = key_root_list
        .children
        .iter()
        .find(|c| String::from_utf16_lossy(&c.name) == "alpha")
        .expect("alpha");
    let alpha_key = alpha_child.key.expect("folder key");
    let alpha_list = lister.list_shared(1, &Target::Key(alpha_key));
    assert_eq!(alpha_list.outcome, Outcome::Listed);
    assert_eq!(alpha_list.parent, Some((root_key, wide("alpha"))));
    let hello = alpha_list
        .children
        .iter()
        .find(|c| String::from_utf16_lossy(&c.name) == "hello.txt")
        .expect("hello.txt");
    assert_eq!(hello.kind, ChildKind::File);
    assert_eq!(hello.kib, bytes_to_kib(false, 2050));
    assert_eq!(hello.kib, 3);

    // Rule file `read()` by folder key.
    let gi = lister
        .read_shared(1, &Target::Key(alpha_key), &wide(".gitignore"))
        .expect("read .gitignore");
    assert_eq!(gi, b"*.log\n");

    // `probe()` opens `alpha` and returns the same key and canonical path.
    match lister.probe_shared(1, &Target::Key(root_key), &wide("alpha")) {
        Probed::Opened { key, path } => {
            assert_eq!(key, alpha_key);
            assert_eq!(path, vec![wide("alpha")]);
        }
        other => panic!("expected Opened, got {other:?}"),
    }

    // `links()` on `hello.txt` returns BOTH parent folder keys (`alpha` and `real_target`).
    let target_child = key_root_list
        .children
        .iter()
        .find(|c| String::from_utf16_lossy(&c.name) == "real_target")
        .expect("real_target");
    let target_key = target_child.key.expect("real_target key");
    let file_id = file_id_of(&sub.join("hello.txt"));
    let link_parents = lister.links_shared(1, file_id);
    assert!(
        link_parents.contains(&(alpha_key as u64 as u128))
            || link_parents.contains(&alpha_key),
        "links must include alpha parent ({alpha_key:#x}), got {link_parents:#x?}"
    );
    assert!(
        link_parents.contains(&(target_key as u64 as u128))
            || link_parents.contains(&target_key),
        "links must include real_target parent ({target_key:#x}), got {link_parents:#x?}"
    );

    // Path-addressed unit lists the exact same children and marks `junc_link` as `ChildKind::Link`.
    let path_root_list = lister.list_shared(2, &Target::Path(Vec::new()));
    assert_eq!(path_root_list.outcome, Outcome::Listed);
    assert_eq!(path_root_list.children.len(), key_root_list.children.len());
    let path_junc = path_root_list
        .children
        .iter()
        .find(|c| String::from_utf16_lossy(&c.name) == "junc_link")
        .unwrap();
    assert_eq!(path_junc.kind, ChildKind::Link);
}

fn file_id_of(path: &Path) -> u128 {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FileIdInfo, GetFileInformationByHandleEx, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let h = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .expect("open for id");
    let mut info = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            h,
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO) as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
        .expect("FileIdInfo");
        let _ = CloseHandle(h);
    }
    u128::from_le_bytes(info.FileId.Identifier)
}

#[test]
fn crawl_classify_recall_and_projfs_as_partial() {
    const DIR: u32 = 0x10;
    const REPARSE: u32 = 0x400;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;

    // Name surrogate (junction) -> Link
    assert_eq!(
        classify_child(DIR | REPARSE, IO_REPARSE_TAG_MOUNT_POINT),
        ChildKind::Link
    );
    // Cloud recall-on-open / recall-on-data-access directory -> Partial
    assert_eq!(
        classify_child(DIR | REPARSE | FILE_ATTRIBUTE_RECALL_ON_OPEN, IO_REPARSE_TAG_CLOUD),
        ChildKind::Partial
    );
    assert_eq!(
        classify_child(
            DIR | REPARSE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            IO_REPARSE_TAG_CLOUD
        ),
        ChildKind::Partial
    );
    // ProjFS placeholder directory -> Partial (never triggers provider callback)
    assert_eq!(
        classify_child(DIR | REPARSE, IO_REPARSE_TAG_PROJFS),
        ChildKind::Partial
    );
    // Dehydrated cloud file -> File (answers as a file row; data is never opened)
    assert_eq!(
        classify_child(REPARSE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, IO_REPARSE_TAG_CLOUD),
        ChildKind::File
    );
}

#[test]
fn crawl_installs_past_a_busy_folder() {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
        FILE_SHARE_MODE, OPEN_EXISTING,
    };

    let dir = TempDir::new("busy");
    let root = dir.path();
    let busy_dir = root.join("busy_locked");
    std::fs::create_dir_all(root.join("good_a")).unwrap();
    std::fs::create_dir_all(root.join("good_b")).unwrap();
    std::fs::create_dir_all(&busy_dir).unwrap();
    std::fs::write(root.join("good_a\\one.txt"), b"1").unwrap();
    std::fs::write(root.join("good_b\\two.txt"), b"2").unwrap();
    std::fs::write(busy_dir.join("hidden_while_busy.txt"), b"3").unwrap();

    // Hold `busy_locked` exclusively (share mode = 0) so opening it for listing returns real
    // `ERROR_SHARING_VIOLATION` (32 -> `Outcome::Busy`) on NTFS!
    let busy_wide: Vec<u16> = busy_dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let exclusive = unsafe {
        CreateFileW(
            PCWSTR(busy_wide.as_ptr()),
            FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .expect("open busy_dir with share=0");

    let pool = Arc::new(VolumeHandles::new());
    let lister = Arc::new(WinLister::new());
    let u = WinUnit::open_local(1, root, "NTFS", Addressing::Key, 0, Arc::clone(&pool))
        .expect("open unit");
    let root_key = u.root_key;
    lister.register(u);

    let opts = CrawlOptions::new(1, Addressing::Key, Target::Key(root_key));
    let out = crawl_unit(&lister, &opts, |_| {});

    // Release the exclusive handle before asserting so TempDir cleanup always succeeds.
    unsafe {
        let _ = CloseHandle(exclusive);
    }

    let names: Vec<String> = out
        .listings
        .iter()
        .flat_map(|l| l.children.iter())
        .map(|c| String::from_utf16_lossy(&c.name))
        .collect();
    assert!(names.contains(&"one.txt".to_string()));
    assert!(names.contains(&"two.txt".to_string()));
    assert!(
        !out.busy_targets.is_empty(),
        "exclusive share=0 folder must be recorded in busy_targets"
    );
    assert!(
        out.listings.iter().any(|l| l.outcome == Outcome::Busy),
        "exclusive share=0 folder must produce real Outcome::Busy (32)"
    );
    assert!(out.remaining.is_empty());

    // Once released, resuming `busy_targets` lists the previously busy folder cleanly.
    let retry = resume_crawl(&lister, &opts, out.busy_targets);
    let retry_names: Vec<String> = retry
        .listings
        .iter()
        .flat_map(|l| l.children.iter())
        .map(|c| String::from_utf16_lossy(&c.name))
        .collect();
    assert!(
        retry_names.contains(&"hidden_while_busy.txt".to_string()),
        "resuming freed busy target must recover its children"
    );
}

#[test]
fn home_answers_before_the_full_base() {
    let dir = TempDir::new("home-first");
    let root = dir.path();
    // Simulate a volume root with `Users\Brandon\Documents\notes.txt` plus large sibling subtrees.
    std::fs::create_dir_all(root.join(r"Users\Brandon\Documents")).unwrap();
    std::fs::write(root.join(r"Users\Brandon\Documents\notes.txt"), b"hello").unwrap();
    for i in 0..8 {
        let sib = root.join(format!("Other_{i}\\sub"));
        std::fs::create_dir_all(&sib).unwrap();
        std::fs::write(sib.join("file.txt"), b"x").unwrap();
    }

    let pool = Arc::new(VolumeHandles::new());
    let lister = Arc::new(WinLister::new());
    let u = WinUnit::open_local(1, root, "NTFS", Addressing::Key, 0, Arc::clone(&pool))
        .expect("open unit");
    let root_key = u.root_key;
    lister.register(u);

    let mut opts = CrawlOptions::new(1, Addressing::Key, Target::Key(root_key));
    opts.home_path = Some(vec!["Users".into(), "Brandon".into()]);

    let mut saw_home_before_siblings = false;
    let full = crawl_unit(&lister, &opts, |home_out| {
        let home_files: Vec<String> = home_out
            .listings
            .iter()
            .flat_map(|l| l.children.iter())
            .map(|c| String::from_utf16_lossy(&c.name))
            .collect();
        let home_paths: Vec<String> = home_out
            .listings
            .iter()
            .map(|l| {
                l.path
                    .iter()
                    .map(|p| String::from_utf16_lossy(p))
                    .collect::<Vec<_>>()
                    .join("\\")
            })
            .collect();
        assert!(
            home_files.contains(&"notes.txt".to_string()),
            "home callback must already include notes.txt"
        );
        assert!(
            !home_paths.iter().any(|p| p.starts_with("Other_")),
            "home callback must fire BEFORE crawling sibling Other_* subtrees: {home_paths:?}"
        );
        saw_home_before_siblings = true;
    });
    assert!(saw_home_before_siblings);

    // Full crawl afterwards must also include the sibling subtrees.
    let full_paths: Vec<String> = full
        .listings
        .iter()
        .map(|l| {
            l.path
                .iter()
                .map(|p| String::from_utf16_lossy(p))
                .collect::<Vec<_>>()
                .join("\\")
        })
        .collect();
    assert!(
        full_paths.iter().any(|p| p.starts_with("Other_0")),
        "full crawl must crawl the rest of the volume after home"
    );
}

#[test]
fn crawl_thread_count_reduces_under_pressure_and_battery_saver() {
    assert_eq!(thread_count(MemState::Calm, false), CALM_THREADS);
    assert_eq!(thread_count(MemState::Pressure, false), REDUCED_THREADS);
    assert_eq!(thread_count(MemState::Critical, false), REDUCED_THREADS);
    assert_eq!(thread_count(MemState::Calm, true), REDUCED_THREADS);
}

// ------------------------------------------------------------------ 4. Scope spellings & exclusions

#[test]
fn exclusion_through_a_junction_made_later_and_retarget_moves_exclusion() {
    let dir = TempDir::new("junc-excl");
    let root = dir.path();
    let target_a = root.join("TargetA");
    let target_b = root.join("TargetB");
    let junc = root.join("LinkToTarget");
    std::fs::create_dir_all(&target_a).unwrap();
    std::fs::create_dir_all(&target_b).unwrap();
    make_junction(&junc, &target_a);

    // Exclude `LinkToTarget\FutureSecret` BEFORE `FutureSecret` exists!
    let excl = junc.join("FutureSecret").to_string_lossy().into_owned();
    let r1 = resolve_windows_scope(
        &[root.to_string_lossy().into_owned()],
        None,
        &[],
        &[excl.clone()],
        false,
        1,
        DEFAULTS_VERSION,
    );

    // Canonical spelling must exclude `TargetA\FutureSecret` and anything inside it!
    let in_a = target_a.join("FutureSecret\\doc.pdf").to_string_lossy().into_owned();
    assert!(
        r1.predicate.excludes(&in_a),
        "exclusion through junction must exclude final target path before creation"
    );
    // And `tracker` must fire on the junction's folder key AND on the first missing component!
    let junc_key = file_id_of(&junc);
    assert!(
        r1.tracker.hits_key(junc_key),
        "tracker must record junction key so retarget triggers re-resolution"
    );
    assert!(
        r1.tracker
            .hits_path(&target_a.to_string_lossy(), Some("FutureSecret")),
        "tracker must record first missing component (search m2)"
    );

    // Retarget junction from TargetA -> TargetB.
    std::fs::remove_dir(&junc).unwrap();
    make_junction(&junc, &target_b);

    let r2 = resolve_windows_scope(
        &[root.to_string_lossy().into_owned()],
        None,
        &[],
        &[excl],
        false,
        1,
        DEFAULTS_VERSION,
    );
    assert!(
        !r2.predicate.excludes(&in_a),
        "retargeted junction no longer excludes TargetA\\FutureSecret"
    );
    let in_b = target_b.join("FutureSecret\\doc.pdf").to_string_lossy().into_owned();
    assert!(
        r2.predicate.excludes(&in_b),
        "retargeted junction now excludes TargetB\\FutureSecret"
    );
}

#[test]
fn exclusion_in_8dot3_or_verbatim_for_folder_made_later_and_named_roots() {
    let dir = TempDir::new("spellings");
    let root = dir.path();
    let long_parent = root.join("Very Long Folder Name 2026");
    std::fs::create_dir_all(&long_parent).unwrap();

    // Ask Windows for the 8.3 short name (if the volume has 8.3 enabled; otherwise use verbatim
    // + dot segments which also exercise longest-existing-ancestor canonicalization).
    let raw_parent = short_path_or_verbatim(&long_parent);
    let excl_future = format!(r"{raw_parent}\.\MadeLater");

    let resolved = resolve_windows_scope(
        &[format!(r"\\?\{}", root.to_string_lossy())],
        None,
        &[],
        &[excl_future],
        false,
        1,
        DEFAULTS_VERSION,
    );
    let canonical_future = long_parent.join("MadeLater\\secret.txt").to_string_lossy().into_owned();
    assert!(
        resolved.predicate.excludes(&canonical_future),
        "8.3 / verbatim / dot exclusion must match canonical path for folder made later"
    );

    // Named root inside an exclusion (`named_root_in_8dot3_inside_an_exclusion_is_indexed` +
    // `named_root_with_verbatim_prefix` + `exclusion_added_above_a_named_root_keeps_the_root`):
    let keep_sub = long_parent.join("MadeLater\\KeepMe");
    std::fs::create_dir_all(&keep_sub).unwrap();
    let keep_raw = format!(r"\\?\{}", short_path_or_verbatim(&keep_sub));
    let resolved2 = resolve_windows_scope(
        &[keep_raw],
        None,
        &[r"C:\".into()],
        &[long_parent.to_string_lossy().into_owned()],
        false,
        1,
        DEFAULTS_VERSION,
    );
    assert!(
        resolved2
            .predicate
            .excludes(&long_parent.join("Other\\x.txt").to_string_lossy()),
        "sibling outside named root remains excluded"
    );
    assert!(
        !resolved2
            .predicate
            .excludes(&keep_sub.join("good.txt").to_string_lossy()),
        "named root inside exclusion clears exclusion for its subtree"
    );
}

#[test]
fn implicit_home_root_wins_over_exclusion_above_and_excluding_drive_drops_it() {
    // Design 3.8: with `files.roots` empty, home is the named (clearing) root; fixed volumes are
    // implicit (non-clearing) roots.
    // 1. Excluding `C:\Users` leaves home indexed!
    // 2. Excluding `D:\` drops `D:` completely!
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Brandon".into());
    let home_canon = canonical_spelling(&home).canonical;
    let users_parent = Path::new(&home_canon)
        .parent()
        .expect("home has parent")
        .to_string_lossy()
        .into_owned();

    let resolved = resolve_windows_scope(
        &[],
        Some(&home),
        &[r"C:\".into(), r"D:\".into()],
        &[users_parent.clone(), r"D:\".into()],
        true,
        1,
        DEFAULTS_VERSION,
    );

    assert!(
        !resolved
            .predicate
            .excludes(&format!(r"{home_canon}\Documents\plan.md")),
        "implicit home root must win over exclusion on parent C:\\Users"
    );
    assert!(
        resolved.predicate.excludes(r"D:\Projects\a.rs"),
        "excluding whole drive D:\\ must drop D:"
    );

    // Check `scope::resolve` on D: sees root excluded and no clearing roots -> Shut!
    let d_scope = scope::resolve(&resolved.scope, &[(0, "C:"), (1, "D:")], 1).expect("D:");
    assert!(d_scope.excluded.root(), "D: root must be excluded");
    assert_eq!(
        scope::start(&d_scope, &scope::Dates::default()).role,
        scope::Role::Shut,
        "D: with only implicit root and root excluded must be Shut"
    );

    // Check default exclusions v2 expand `%SystemRoot%` and `%SystemDrive%` cleanly.
    let defs = default_exclusions_v2();
    assert!(defs.iter().any(|d| d.contains("WinSxS")));
    assert!(defs.iter().any(|d| d.contains("Windows.old")));
    assert!(defs.iter().any(|d| d.contains("CrossDevice")));
    let expanded_winsxs = expand_env(r"%SystemRoot%\WinSxS");
    assert!(
        !expanded_winsxs.contains('%'),
        "SystemRoot must expand on Windows: {expanded_winsxs}"
    );
    assert_eq!(lexical(r"\\?\C:\foo\.\bar\..\baz/"), r"C:\foo\baz");
}

#[test]
fn added_and_removed_exclusion_handles_case_pairs_and_folder_mounts() {
    // Exclusion trie folds names, so adding `C:\mnt\vol\Secret` drops BOTH `Secret` and `secret`,
    // and removing it re-admits both, even inside a folder-mounted unit!
    let resolved_with = resolve_windows_scope(
        &[r"C:\mnt\vol".into()],
        None,
        &[r"C:\".into()],
        &[r"C:\mnt\vol\Secret".into()],
        false,
        1,
        DEFAULTS_VERSION,
    );
    assert!(resolved_with.predicate.excludes(r"C:\mnt\vol\Secret\a.txt"));
    assert!(resolved_with.predicate.excludes(r"C:\mnt\vol\secret\b.txt"));
    assert!(!resolved_with.predicate.excludes(r"C:\mnt\vol\Public\c.txt"));

    let mnt_scope = scope::resolve(&resolved_with.scope, &[(0, "C:"), (1, r"C:\mnt\vol")], 1)
        .expect("folder-mounted unit");
    assert_eq!(mnt_scope.excluded.paths(), vec![vec![folded("Secret")]]);

    let resolved_without = resolve_windows_scope(
        &[r"C:\mnt\vol".into()],
        None,
        &[r"C:\".into()],
        &[],
        false,
        1,
        DEFAULTS_VERSION,
    );
    assert!(!resolved_without.predicate.excludes(r"C:\mnt\vol\Secret\a.txt"));
    assert!(!resolved_without.predicate.excludes(r"C:\mnt\vol\secret\b.txt"));
}

fn short_path_or_verbatim(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buf = vec![0u16; 512];
    let len = unsafe { GetShortPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
    if len > 0 && len < buf.len() {
        let short = String::from_utf16_lossy(&buf[..len]);
        if !short.eq_ignore_ascii_case(&path.to_string_lossy()) {
            return short;
        }
    }
    format!(r"\\?\{}", path.to_string_lossy())
}
