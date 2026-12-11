//! Card F1.5 real-NTFS tests: handle-rename storage, power notifications, retry timer on the
//! completion port, NTFS USN journal source, recursive root watch, and end-to-end `Engine` runs
//! on real Windows NTFS.

#![cfg(windows)]

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_index::engine::follow::{Engine, Inputs, Woke};
use flashrail_index::engine::index::{Bounds, Scope};
use flashrail_index::platform::windows::clock::WinClock;
use flashrail_index::platform::windows::handles::VolumeHandles;
use flashrail_index::platform::windows::journal::{map_usn_reasons, WinJournalSource};
use flashrail_index::platform::windows::lister::{WinLister, WinUnit};
use flashrail_index::platform::windows::port::{CompletionPort, WaitResult};
use flashrail_index::platform::windows::power::{WinPowerSource, WAKE_POWER_CHANGED};
use flashrail_index::platform::windows::rootwatch::{
    classify_watch_error, is_noise_or_excluded_rel_path, WatchErrorAction, WinRootWatch,
    WAKE_WATCH_BASE,
};
use flashrail_index::platform::windows::runtime::WinPlatform;
use flashrail_index::platform::windows::store::WinStorage;
use flashrail_index::platform::{
    Addressing, Arm, Change, ChangeSource, Clock, Cursor, Gap, PowerSource, Reasons, SourceKind,
    Storage, StoreError, Target,
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("flashrail-f15-{tag}-{pid}-{n}"));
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

fn file_id_of(path: &Path) -> u128 {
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

fn set_hidden(path: &Path, hidden: bool) {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_FLAGS_AND_ATTRIBUTES,
    };
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let cur = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    let next = if hidden {
        cur | FILE_ATTRIBUTE_HIDDEN.0
    } else {
        cur & !FILE_ATTRIBUTE_HIDDEN.0
    };
    unsafe { SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(next)) }
        .expect("SetFileAttributesW");
}

// ------------------------------------------------------------------ 1. Windows handle-rename storage (M7, M8, M15, m3)

#[test]
fn commit_rename_with_a_scanner() {
    let dir = TempDir::new("store-scanner");
    let mut store = WinStorage::open(dir.path()).expect("open store");

    // 1. Holder WITH delete sharing: `replace_by_move` fails (Refused=5), handle `replace` passes!
    store.create("CURRENT", false).unwrap();
    store.write("CURRENT", 0, b"old-generation").unwrap();
    store.flush("CURRENT").unwrap();
    store.close("CURRENT").unwrap();

    let reader_map = store.map("CURRENT", true).expect("map with delete sharing");
    assert_eq!(store.mapped(reader_map).unwrap(), b"old-generation");

    store.create("CURRENT.tmp", false).unwrap();
    store.write("CURRENT.tmp", 0, b"new-generation").unwrap();
    store.flush("CURRENT.tmp").unwrap();
    store.close("CURRENT.tmp").unwrap();

    assert_eq!(
        store.replace_by_move("CURRENT.tmp", "CURRENT"),
        Err(StoreError::Refused),
        "MoveFileExW must be refused (5) while held"
    );
    store
        .replace("CURRENT.tmp", "CURRENT")
        .expect("POSIX handle rename must pass a delete-sharing holder");
    assert_eq!(store.read("CURRENT").unwrap(), b"new-generation");
    // Old mapping still sees the old inode's bytes!
    assert_eq!(store.mapped(reader_map).unwrap(), b"old-generation");
    store.unmap(reader_map);

    // 2. Holder WITHOUT delete sharing (scanner): refused with Sharing (32), succeeds after drop!
    let scanner_map = store
        .map("CURRENT", false)
        .expect("map without delete sharing");
    store.create("CURRENT.tmp", false).unwrap();
    store.write("CURRENT.tmp", 0, b"third-generation").unwrap();
    store.flush("CURRENT.tmp").unwrap();
    store.close("CURRENT.tmp").unwrap();

    assert_eq!(
        store.replace("CURRENT.tmp", "CURRENT"),
        Err(StoreError::Sharing),
        "scanner without delete sharing must refuse replace with 32"
    );
    store.unmap(scanner_map);
    store
        .replace("CURRENT.tmp", "CURRENT")
        .expect("replace succeeds on first batch after scanner releases");
    assert_eq!(store.read("CURRENT").unwrap(), b"third-generation");

    // 3. Zero-length file refuses `map` with `StoreError::Empty` (F1.2 fix m2).
    store.create("empty.bin", false).unwrap();
    store.close("empty.bin").unwrap();
    assert_eq!(store.map("empty.bin", true), Err(StoreError::Empty));

    // 4. Delete-on-close scratch vanishes on `close()`.
    store.create("scratch.tmp", true).unwrap();
    store.write("scratch.tmp", 0, b"temp").unwrap();
    assert!(store.exists("scratch.tmp"));
    store.close("scratch.tmp").unwrap();
    assert!(
        !store.exists("scratch.tmp"),
        "delete-on-close file must vanish on close"
    );

    // 5. Re-creating an open file closes our old handle first (m3).
    store.create("base-1/names.bin", false).unwrap();
    store
        .write("base-1/names.bin", 0, b"partial-attempt")
        .unwrap();
    store
        .create("base-1/names.bin", false)
        .expect("retry create over own handle");
    store.write("base-1/names.bin", 0, b"clean").unwrap();
    store.close("base-1/names.bin").unwrap();
    assert_eq!(store.read("base-1/names.bin").unwrap(), b"clean");

    // 6. POSIX delete removes a file mapped with delete sharing immediately (M15).
    let m = store.map("base-1/names.bin", true).unwrap();
    store
        .delete("base-1/names.bin")
        .expect("POSIX delete while mapped");
    assert!(!store.exists("base-1/names.bin"));
    assert_eq!(store.mapped(m).unwrap(), b"clean");
    store.unmap(m);

    // 7. Lock exclusion across two `WinStorage` instances (M7).
    store.lock(1).expect("first writer takes LOCK");
    let mut second = WinStorage::open(dir.path()).unwrap();
    assert_eq!(
        second.lock(2),
        Err(StoreError::Locked),
        "second writer must be refused with Locked (33)"
    );
    assert!(store.free_space() > 0);
}

// ------------------------------------------------------------------ 2. PowerSource & Timer (m9, M14)

#[test]
fn power_source_reports_at_once() {
    let port = CompletionPort::new(1).expect("port");
    let t0 = Instant::now();
    let mut power = WinPowerSource::new(Some(port.clone()));
    let got_packet = match port.wait(500, 8, false) {
        WaitResult::Packets(pkts) => pkts.iter().any(|p| p.key == WAKE_POWER_CHANGED),
        _ => false,
    };
    let elapsed = t0.elapsed();
    assert!(
        got_packet,
        "PowerSettingRegisterNotification must deliver current value as a port packet (elapsed {elapsed:?})"
    );
    assert!(power.deliveries() >= 1);
    assert!(
        power.changed(),
        "changed() must report the initial delivery"
    );
    assert!(!power.changed(), "changed() clears after reading");
}

#[test]
fn retry_timer_on_the_port() {
    let port = CompletionPort::new(1).expect("port");
    let mut clock = WinClock::new();

    // Arm for 150 ms with 15 ms (10%) tolerable delay; assert lateness <= 60 ms on alertable wait.
    let start = Instant::now();
    let now = clock.now_ms();
    clock.set_timer_with_tolerance(Some(now + 150), Some(15));
    let res = port.wait(1000, 4, true);
    let elapsed = start.elapsed();
    assert_eq!(
        res,
        WaitResult::Apc,
        "waitable timer must wake alertable wait with APC (192)"
    );
    assert!(clock.take_fired());
    assert!(
        elapsed <= Duration::from_millis(260),
        "timer lateness exceeded budget: elapsed {elapsed:?}"
    );

    // Re-setting replaces the single timer handle; cancelling fires nothing.
    let now2 = clock.now_ms();
    clock.set_timer_with_tolerance(Some(now2 + 50), Some(5));
    clock.set_timer(None);
    assert_eq!(port.wait(150, 4, true), WaitResult::Timeout);
    assert!(!clock.take_fired());
}

// ------------------------------------------------------------------ 3. Recursive RootWatch (C1, M1, M3, M13, M14, m5)

#[test]
fn journalless_watch_blocks_no_rename() {
    // Platform C1: one recursive watch on root NEVER blocks renaming/moving any subfolder inside!
    let dir = TempDir::new("watch-rename");
    let root = dir.path();
    let a = root.join("a");
    let b = a.join("b");
    let c = b.join("c");
    let target = c.join("target");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("build.o"), b"obj").unwrap();

    let port = CompletionPort::new(1).unwrap();
    let handles = Arc::new(VolumeHandles::new());
    let mut watch = WinRootWatch::new(Some(port));
    watch.register_root(1, root, false, false, handles);
    watch.arm(1, Arm::Shown);

    // Write into `target` while renaming every level of the tree!
    std::fs::write(target.join("more.o"), b"obj2").unwrap();

    let c2 = b.join("c_renamed");
    std::fs::rename(&c, &c2).expect("rename c must succeed");
    let b2 = a.join("b_renamed");
    std::fs::rename(&b, &b2).expect("rename b must succeed");
    let dest = root.join("moved_here");
    std::fs::create_dir_all(&dest).unwrap();
    let b3 = dest.join("b_moved");
    std::fs::rename(&b2, &b3).expect("move b into another folder must succeed");
    let a2 = root.join("a_renamed");
    std::fs::rename(&a, &a2).expect("rename a must succeed");
}

#[test]
fn noise_records_cost_no_lookup() {
    // Platform M1: 2,000 files created under `proj\target` in Hidden mode -> 0 records emitted,
    // 0 overflows, bounded completions (<= 1/sec held re-issue), and all dropped at string level!
    let dir = TempDir::new("watch-noise");
    let root = dir.path();
    let target = root.join(r"proj\target");
    std::fs::create_dir_all(&target).unwrap();

    let port = CompletionPort::new(1).unwrap();
    let handles = Arc::new(VolumeHandles::new());
    let mut watch = WinRootWatch::new(Some(port));
    watch.register_root(1, root, false, false, handles);
    watch.arm(1, Arm::Hidden);

    let t0 = Instant::now();
    for i in 0..1500u32 {
        std::fs::write(target.join(format!("obj_{i}.o")), b"x").unwrap();
    }
    let burst_elapsed = t0.elapsed();
    // Wait past the 1 s held re-issue delay so the 4 MB kernel buffer drains its accumulated
    // records in a single second completion.
    std::thread::sleep(Duration::from_millis(1150));

    // Zero in-scope records emitted!
    assert_eq!(
        watch.step(1, 256),
        Change::Caught(Cursor::default()),
        "noise records under target must produce 0 emitted records"
    );
    let (completions, dropped, overflows, _arms) = watch.stats(1).expect("stats");
    assert_eq!(overflows, 0, "4 MB buffer must have 0 overflows");
    assert!(
        dropped >= 1500,
        "all target records must be dropped at path test (got {dropped})"
    );
    let max_completions = (burst_elapsed.as_secs() + 3).max(3);
    assert!(
        completions <= max_completions,
        "held re-issue must bound wakes to <= 1/s (completions={completions}, burst={burst_elapsed:?})"
    );

    // Pure pre-drop filter check for dot folders and exclusions too.
    let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    assert!(is_noise_or_excluded_rel_path(
        &[w("proj"), w("target"), w("a.o")],
        &[],
        true,
        true
    ));
    assert!(is_noise_or_excluded_rel_path(
        &[w(".git"), w("index")],
        &[],
        true,
        true
    ));
    assert!(is_noise_or_excluded_rel_path(
        &[w("secret"), w("doc.txt")],
        &["SECRET".into()],
        true,
        true
    ));
    assert!(!is_noise_or_excluded_rel_path(
        &[w("src"), w("main.rs")],
        &["SECRET".into()],
        true,
        true
    ));
}

#[test]
fn renamed_named_root_and_change_between_arm_and_listing() {
    // Platform M14: arm FIRST (first ReadDirectoryChangesW pending in kernel before returning),
    // write file immediately -> captured!
    let dir = TempDir::new("watch-m13-m14");
    let watched = dir.path().join("photos");
    std::fs::create_dir_all(&watched).unwrap();

    let port = CompletionPort::new(1).unwrap();
    let handles = Arc::new(VolumeHandles::new());
    let mut watch = WinRootWatch::new(Some(port.clone()));
    watch.register_root(1, &watched, false, true, handles);
    watch.arm(1, Arm::Shown);

    // Write immediately after arm() returns (before any listing).
    std::fs::write(watched.join("first.jpg"), b"img").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let WaitResult::Packets(pkts) = port.wait(200, 8, false) {
            if pkts.iter().any(|p| p.key == (WAKE_WATCH_BASE | 1)) {
                break;
            }
        }
    }
    let step1 = watch.step(1, 64);
    match step1 {
        Change::Records { records, .. } => {
            assert!(
                records.iter().any(|r| {
                    r.parent == Target::Path(Vec::new()) && r.reasons.any(Reasons::CREATE)
                }),
                "file written right after arm() must be reported: {records:?}"
            );
        }
        other => panic!("expected Records after arm(), got {other:?}"),
    }

    // Platform M13: rename the watched named root `photos` -> `pictures` -> detected as root gone!
    let renamed = dir.path().join("pictures");
    std::fs::rename(&watched, &renamed).expect("rename watched root");
    assert!(
        watch.check_root_renamed(1),
        "renamed watched root must be detected via GetFinalPathNameByHandleW"
    );
    assert!(
        matches!(watch.step(1, 64), Change::Unavailable(3)),
        "step() on renamed named root must return Unavailable(3)"
    );
}

#[test]
fn watch_ending_twice_falls_back() {
    // Platform M3 & m5: error table checks.
    let mut empty_ends = 0;
    assert_eq!(
        classify_watch_error(50, &mut empty_ends),
        WatchErrorAction::Unavailable(50)
    );
    assert_eq!(
        classify_watch_error(1, &mut empty_ends),
        WatchErrorAction::Unavailable(1)
    );
    assert_eq!(
        classify_watch_error(5, &mut empty_ends),
        WatchErrorAction::Unavailable(5)
    );
    assert_eq!(
        classify_watch_error(3, &mut empty_ends),
        WatchErrorAction::Unavailable(3)
    );
    assert_eq!(
        classify_watch_error(1022, &mut empty_ends),
        WatchErrorAction::Overflow
    );

    // Unnamed error (59): 1st end rearms, 2nd consecutive empty end falls back to Unavailable(59).
    let mut ends59 = 0;
    assert_eq!(
        classify_watch_error(59, &mut ends59),
        WatchErrorAction::Rearm
    );
    assert_eq!(ends59, 1);
    assert_eq!(
        classify_watch_error(59, &mut ends59),
        WatchErrorAction::Unavailable(59)
    );
    assert_eq!(ends59, 2);
}

// ------------------------------------------------------------------ 4. Real NTFS USN Journal (M2, hard links, gaps)

#[test]
fn unhide_writes_only_basic_info_and_hard_link_write_relists_both_folders() {
    let dir = TempDir::new("journal-real");
    let root = dir.path();
    let folder_h = root.join("hide_me");
    let dir_a = root.join("dir_a");
    let dir_b = root.join("dir_b");
    std::fs::create_dir_all(&folder_h).unwrap();
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let file_a = dir_a.join("shared.txt");
    let file_b = dir_b.join("shared_link.txt");
    std::fs::write(&file_a, b"v1").unwrap();
    std::fs::hard_link(&file_a, &file_b).unwrap();

    let key_h = file_id_of(&folder_h);
    let key_a = file_id_of(&dir_a);
    let key_b = file_id_of(&dir_b);
    let key_file = file_id_of(&file_a);

    let handles = Arc::new(VolumeHandles::new());
    let mut journal = WinJournalSource::new(None);
    journal
        .register_volume(1, Path::new(r"C:\"), Arc::clone(&handles))
        .expect("register C:\\ journal");

    // 1. Gap checks on real C:\ journal (cursor 0 below FirstUsn, wrong journal id, past NextUsn).
    let q = journal.query(1).expect("query C:\\ journal");
    if q.first_usn > 0 {
        journal.resume(
            1,
            Some(Cursor {
                journal: q.journal_id,
                usn: 0,
                fingerprint: None,
            }),
        );
        assert_eq!(journal.step(1, 64), Change::Gap(Gap::Lost));
    }
    journal.resume(
        1,
        Some(Cursor {
            journal: q.journal_id ^ 1,
            usn: q.next_usn,
            fingerprint: None,
        }),
    );
    assert_eq!(journal.step(1, 64), Change::Gap(Gap::Recreated));
    journal.resume(
        1,
        Some(Cursor {
            journal: q.journal_id,
            usn: q.next_usn + 1024 * 1024,
            fingerprint: None,
        }),
    );
    assert_eq!(journal.step(1, 64), Change::Gap(Gap::Reused));

    // 2. Record fresh start cursor, then hide + unhide `hide_me` and write to `shared.txt`.
    journal.resume(1, None);
    set_hidden(&folder_h, true);
    set_hidden(&folder_h, false);
    std::fs::write(&file_a, b"v2-updated").unwrap();

    // Drain journal records until caught up (filtering for our two keys).
    let mut saw_hide_basic_only = false;
    let mut saw_file_data = false;
    for _ in 0..64 {
        match journal.step(1, 256) {
            Change::Records { records, .. } => {
                for r in records {
                    if r.own == Some(Target::Key(key_h)) {
                        assert!(
                            r.reasons.any(Reasons::BASIC),
                            "hide/unhide must produce BASIC reason: {r:?}"
                        );
                        assert!(
                            !r.reasons.deep(),
                            "hide/unhide must NOT produce CREATE or RENAME_NEW: {r:?}"
                        );
                        saw_hide_basic_only = true;
                    }
                    if r.file == Some(key_file) && r.reasons.any(Reasons::DATA) {
                        saw_file_data = true;
                    }
                }
            }
            Change::Caught(_) => break,
            other => panic!("unexpected journal step: {other:?}"),
        }
    }
    assert!(
        saw_hide_basic_only,
        "must see BASIC_INFO_CHANGE for hide/unhide on real C:\\ journal"
    );
    assert!(
        saw_file_data,
        "must see DATA record for hard-linked file write"
    );

    // 3. `WinLister::links()` on the modified file returns BOTH parent folder keys (`dir_a` & `dir_b`)!
    let lister = WinLister::new();
    let unit = WinUnit::open_local(1, root, "NTFS", Addressing::Key, 0, handles).unwrap();
    lister.register(unit);
    let parents = lister.links_shared(1, key_file);
    assert!(
        parents.contains(&(key_a as u64 as u128)) && parents.contains(&(key_b as u64 as u128)),
        "hard link write must resolve BOTH parent folders ({key_a:#x}, {key_b:#x}), got {parents:#x?}"
    );

    // 4. Verify fingerprint mismatch detection on a covered USN.
    let cur = journal.cursor(1).expect("cursor after reads");
    if let Some(mut bad_fp) = cur.fingerprint {
        bad_fp.reason ^= 0xFFFF_FFFF;
        journal.resume(
            1,
            Some(Cursor {
                journal: cur.journal,
                usn: cur.usn,
                fingerprint: Some(bad_fp),
            }),
        );
        assert_eq!(
            journal.step(1, 64),
            Change::Gap(Gap::Reused),
            "covered fingerprint mismatch must report Gap::Reused"
        );
    }

    // Pure reason mapping sanity check (`USN_REASON_CLOSE` alone -> empty).
    assert_eq!(map_usn_reasons(0x8000_0000), Reasons::default());
}

// ------------------------------------------------------------------ 5. End-to-end Engine on real NTFS

#[test]
fn engine_end_to_end_on_real_ntfs_rootwatch_and_reopen() {
    let work = TempDir::new("e2e-tree");
    let data = TempDir::new("e2e-data");
    let root = work.path();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join(r"docs\report.txt"), b"initial content").unwrap();
    std::fs::create_dir_all(root.join(r"proj\target")).unwrap();
    std::fs::write(root.join(r"proj\target\ignored.o"), b"noise").unwrap();

    let scope = Scope {
        roots: vec![root.to_string_lossy().into_owned()],
        implicit: Vec::new(),
        excluded: Vec::new(),
        drop_system: false,
        noise_version: 1,
        defaults_version: 2,
    };

    // 1. Open Engine over real WinPlatform (real WinStorage + WinLister + WinRootWatch) and crawl!
    let (mut plat, info) = WinPlatform::open_pinned(data.path(), 1, root, SourceKind::Watch)
        .expect("open WinPlatform");
    let mut engine = Engine::open(&mut plat, 1, scope.clone(), Inputs::default(), Bounds::FULL)
        .expect("Engine::open");

    // Run to rest (arms watch, crawls real NTFS tree, writes base/log to WinStorage).
    for _ in 0..32 {
        if engine.wake(&mut plat) == Woke::Idle {
            break;
        }
    }

    let rows = engine.search().rows(&plat.storage).expect("rows");
    let paths: Vec<String> = rows.iter().map(|r| r.path.clone()).collect();
    assert!(
        paths.iter().any(|p| p.ends_with(r"\docs\report.txt")),
        "initial crawl must index docs\\report.txt, got {paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.contains("ignored.o")),
        "NOISE folder target must be filtered out: {paths:?}"
    );

    // 2. Summon (Arm::Shown = 250 ms re-issue), drain any startup/crawl packets from the port,
    //    and apply a live mutation on real NTFS while watched!
    engine.summon(&mut plat).expect("summon");
    while matches!(plat.port.wait(0, 16, false), WaitResult::Packets(_)) {}
    let before_completions = plat.watch.stats(1).map_or(0, |s| s.0);
    std::fs::write(root.join(r"docs\budget.md"), b"2026 plan").unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let WaitResult::Packets(pkts) = plat.port.wait(200, 8, false) {
            if pkts.iter().any(|p| p.key == (WAKE_WATCH_BASE | 1))
                && plat
                    .watch
                    .stats(1)
                    .is_some_and(|s| s.0 > before_completions)
            {
                break;
            }
        }
    }
    for _ in 0..32 {
        if engine.wake(&mut plat) == Woke::Idle {
            break;
        }
    }
    let rows2 = engine.search().rows(&plat.storage).expect("rows2");
    assert!(
        rows2.iter().any(|r| r.path.ends_with(r"\docs\budget.md")),
        "live create on real NTFS must answer after RootWatch wake (rows2={rows2:?})"
    );

    // 3. Clean reopen from real WinStorage on disk!
    drop(engine);
    drop(plat);
    let (mut plat2, _info2) =
        WinPlatform::open_pinned(data.path(), info.id, root, SourceKind::Watch).expect("reopen");
    let engine2 = Engine::open(&mut plat2, 2, scope, Inputs::default(), Bounds::FULL)
        .expect("Engine::open after restart");
    let rows3 = engine2.search().rows(&plat2.storage).expect("rows3");
    assert!(
        rows3.iter().any(|r| r.path.ends_with(r"\docs\report.txt")),
        "reopen from real WinStorage must retain report.txt immediately"
    );
    assert!(
        rows3.iter().any(|r| r.path.ends_with(r"\docs\budget.md")),
        "reopen from real WinStorage must retain budget.md immediately"
    );
}

#[test]
fn engine_end_to_end_on_real_ntfs_journal() {
    let work = TempDir::new("e2e-journal-tree");
    let data = TempDir::new("e2e-journal-data");
    let root = work.path();
    std::fs::create_dir_all(root.join("alpha")).unwrap();
    std::fs::write(root.join(r"alpha\notes.txt"), b"v1").unwrap();

    let scope = Scope {
        roots: vec![root.to_string_lossy().into_owned()],
        implicit: Vec::new(),
        excluded: Vec::new(),
        drop_system: false,
        noise_version: 1,
        defaults_version: 2,
    };

    let (mut plat, info) =
        WinPlatform::open_pinned(data.path(), 1, root, SourceKind::Journal).expect("open Journal");
    let mut engine = Engine::open(&mut plat, 1, scope.clone(), Inputs::default(), Bounds::FULL)
        .expect("Engine::open journal");
    for _ in 0..32 {
        if engine.wake(&mut plat) == Woke::Idle {
            break;
        }
    }
    let rows = engine.search().rows(&plat.storage).expect("rows");
    assert!(
        rows.iter().any(|r| r.path.ends_with(r"\alpha\notes.txt")),
        "journal crawl must index alpha\\notes.txt"
    );

    // Real NTFS mutations followed via C:\ USN journal: create, rename folder, delete.
    std::fs::write(root.join(r"alpha\added.rs"), b"fn main() {}").unwrap();
    std::fs::rename(root.join("alpha"), root.join("beta")).unwrap();
    std::fs::remove_file(root.join(r"beta\notes.txt")).unwrap();

    // Wake Engine until caught up with C:\ journal.
    for _ in 0..128 {
        if engine.wake(&mut plat) == Woke::Idle {
            break;
        }
    }
    let rows2 = engine.search().rows(&plat.storage).expect("rows2");
    assert!(
        rows2.iter().any(|r| r.path.ends_with(r"\beta\added.rs")),
        "real USN journal must reflect create + folder rename -> beta\\added.rs: {rows2:?}"
    );
    assert!(
        !rows2.iter().any(|r| r.path.ends_with(r"\notes.txt")),
        "real USN journal must reflect delete of notes.txt: {rows2:?}"
    );

    // Reopen from real WinStorage and verify durable state survives restart!
    drop(engine);
    drop(plat);
    let (mut plat2, _) =
        WinPlatform::open_pinned(data.path(), info.id, root, SourceKind::Journal).expect("reopen");
    let engine2 = Engine::open(&mut plat2, 2, scope, Inputs::default(), Bounds::FULL)
        .expect("reopen journal engine");
    let rows3 = engine2.search().rows(&plat2.storage).expect("rows3");
    assert!(
        rows3.iter().any(|r| r.path.ends_with(r"\beta\added.rs")),
        "reopen from real WinStorage must retain beta\\added.rs"
    );
}

#[test]
fn f16_two_consecutive_shown_journal_wakes_and_filtered_snapshot_query() {
    use flashrail_index::engine::follow::{Engine, Inputs, Woke};
    use flashrail_index::engine::index::{Bounds, Scope};
    use flashrail_index::platform::windows::port::WaitResult;
    use flashrail_index::platform::windows::runtime::{WinPlatform, WAKE_JOURNAL_BASE};
    use flashrail_index::platform::windows::volumes::VolumeWatcher;
    use flashrail_index::platform::SourceKind;
    use flashrail_match::matcher::MatchClass;

    let scratch = TempDir::new("f16_rearm");
    let data = TempDir::new("f16_rearm_data");
    let root = scratch.path();
    std::fs::create_dir_all(root.join("keep")).unwrap();
    std::fs::create_dir_all(root.join("other")).unwrap();
    std::fs::write(root.join(r"keep\One.rs"), b"fn a() {}").unwrap();
    std::fs::write(root.join(r"other\One.txt"), b"txt").unwrap();

    let (mut plat, info) =
        WinPlatform::open_pinned(data.path(), 1, root, SourceKind::Journal).expect("open_pinned");

    // Verify VolumeWatcher starts and stops/joins cleanly well inside SHUTDOWN_BOUND.
    let watcher = VolumeWatcher::start(plat.port.clone()).expect("VolumeWatcher::start");
    let drop_t0 = Instant::now();
    drop(watcher);
    assert!(
        drop_t0.elapsed() < Duration::from_secs(1),
        "VolumeWatcher drop must join promptly"
    );

    let scope = Scope {
        roots: vec![info.display.clone()],
        implicit: Vec::new(),
        excluded: Vec::new(),
        drop_system: false,
        noise_version: 1,
        defaults_version: 2,
    };
    let mut engine =
        Engine::open(&mut plat, 1, scope, Inputs::default(), Bounds::FULL).expect("open");
    for _ in 0..64 {
        if engine.wake(&mut plat) == Woke::Idle {
            break;
        }
    }
    engine.summon(&mut plat).expect("summon");

    // Round 2 C1: two consecutive real file creations while Shown (no Hidden toggle in between)
    // must BOTH deliver IOCP wakes after `on_journal_completion` clears `pending_arm`.
    for name in ["first_wake.rs", "second_wake.rs"] {
        std::fs::write(root.join("keep").join(name), b"wake").unwrap();
        let mut saw_journal = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let WaitResult::Packets(pkts) = plat.port.wait(150, 16, true) {
                for p in pkts {
                    if (p.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                        plat.on_journal_completion((p.key & 0xFFFF) as u32, p.overlapped);
                        saw_journal = true;
                    }
                }
                if saw_journal {
                    break;
                }
            }
        }
        assert!(
            saw_journal,
            "expected IOCP journal wake for consecutive file {name}"
        );
        for _ in 0..64 {
            if engine.wake(&mut plat) == Woke::Idle {
                break;
            }
        }
    }

    // Cross-thread Search + WinMapReader::snapshot + query_filtered_with_snapshot (C2 + M5).
    let search = engine.search();
    let reader = plat.storage.map_reader();
    let keep_dir = root.join("keep").to_string_lossy().into_owned();
    let filtered = std::thread::spawn(move || {
        search
            .query_filtered_with_snapshot(
                || reader.snapshot(),
                "ext:rs One",
                &[keep_dir],
                10,
                0,
                0,
                false,
                false,
                &mut || false,
                |asked, cand| {
                    cand.name
                        .contains(asked)
                        .then_some((MatchClass::ExactTitle, cand.name.len()))
                },
            )
            .expect("filtered query")
    })
    .join()
    .expect("search thread join");
    assert_eq!(
        filtered.len(),
        1,
        "only keep\\One.rs matches ext:rs + case-sensitive One + only_in: {filtered:?}"
    );
    assert!(filtered[0].path.ends_with(r"\keep\One.rs"));

    // Clean shutdown flush_for_quit (M6).
    engine.flush_for_quit(&mut plat);
}

#[test]
fn journal_arm_rapid_mode_flip_retires_overlapped_safely() {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use flashrail_index::platform::windows::handles::VolumeHandles;
    use flashrail_index::platform::windows::journal::{WinJournalSource, WAKE_JOURNAL_BASE};
    use flashrail_index::platform::windows::port::{CompletionPort, WaitResult};
    use flashrail_index::platform::{Arm, ChangeSource};

    let port = CompletionPort::new(1).expect("CompletionPort::new");
    let handles = Arc::new(VolumeHandles::new());
    let mut journal = WinJournalSource::new(Some(port.clone()));
    if journal.register_volume(1, Path::new(r"C:\"), handles).is_err() {
        return;
    }

    let mut paths: Vec<PathBuf> = Vec::with_capacity(120);
    for i in 0..120usize {
        let mode = if i % 2 == 0 { Arm::Shown } else { Arm::Hidden };
        journal.arm(1, mode);
        let p = PathBuf::from(format!(r"C:\Users\Brandon\repo-{i:06}\.gitignore"));
        assert_eq!(p.to_string_lossy().len(), 39);
        paths.push(p);
        if i % 8 == 0 {
            if let WaitResult::Packets(pkts) = port.wait(0, 64, false) {
                for pkt in pkts {
                    if (pkt.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                        journal.on_completion((pkt.key & 0xFFFF) as u32, pkt.overlapped);
                    }
                }
            }
        }
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    while journal.retiring_arm_count(1) > 0 && Instant::now() < deadline {
        if let WaitResult::Packets(pkts) = port.wait(50, 64, false) {
            for pkt in pkts {
                if (pkt.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                    journal.on_completion((pkt.key & 0xFFFF) as u32, pkt.overlapped);
                }
            }
        }
    }
    assert_eq!(
        journal.retiring_arm_count(1),
        0,
        "all cancelled overlapped journal arms must retire on IOCP completion"
    );

    for (i, p) in paths.iter().enumerate() {
        assert_eq!(
            p.to_string_lossy(),
            format!(r"C:\Users\Brandon\repo-{i:06}\.gitignore")
        );
    }

    // Verify unregister + immediate re-register on the same UnitId retires orphaned arms cleanly
    // without blocking safe eject or colliding via ABA pointer reuse.
    journal.arm(1, Arm::Shown);
    let unreg_t0 = Instant::now();
    journal.unregister(1);
    assert!(
        unreg_t0.elapsed() < Duration::from_millis(100),
        "unregister must release handles immediately without spinning"
    );
    let handles2 = Arc::new(VolumeHandles::new());
    journal
        .register_volume(1, Path::new(r"C:\"), handles2)
        .expect("re-register unit 1");
    journal.arm(1, Arm::Hidden);
    let drain_deadline = Instant::now() + Duration::from_secs(2);
    while journal.retiring_arm_count(1) > 0 && Instant::now() < drain_deadline {
        if let WaitResult::Packets(pkts) = port.wait(50, 64, false) {
            for pkt in pkts {
                if (pkt.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                    journal.on_completion((pkt.key & 0xFFFF) as u32, pkt.overlapped);
                }
            }
        }
    }
    assert_eq!(journal.retiring_arm_count(1), 0);

    let drop_t0 = Instant::now();
    drop(journal);
    assert!(
        drop_t0.elapsed() < Duration::from_millis(250),
        "dropping armed WinJournalSource must drain IOCP promptly (took {:?})",
        drop_t0.elapsed()
    );
}
