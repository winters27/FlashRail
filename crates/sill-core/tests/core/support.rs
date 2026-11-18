//! A core built on the fakes, in a folder of its own.

use std::path::Path;
use std::sync::Arc;

use sill_core::core::{Config, Core};
use sill_core::paths::{Install, Paths};
use sill_core::platform::FakePlatform;
use sill_core::presenter::FakeShell;

/// What a case gets: the core and the two fakes it was built on.
pub struct Built {
    pub core: &'static Core,
    pub shell: Arc<FakeShell>,
    pub platform: Arc<FakePlatform>,
}

/// A development core whose data folder is `data`, reading resources from the repository.
pub fn core_in(data: &Path) -> Built {
    let shell = Arc::new(FakeShell::new());
    let platform = Arc::new(FakePlatform::new());
    let paths = Paths::new(
        data.to_path_buf(),
        Install::Development,
        data,
        &sill_core::paths::workspace_root(),
    );
    let core = Core::build(Config { paths }, shell.clone(), platform.clone())
        .expect("a core builds on the fakes");
    Built {
        core,
        shell,
        platform,
    }
}

/// A data folder of its own for one core, under the target folder.
///
/// Not the system's temporary folder: a core lives as long as the test binary,
/// and the clipboard history it opens holds its store open until the process
/// ends, so the folder cannot be removed when the case ends. Under `target`
/// they go with it, and each run first removes the folders earlier runs left,
/// passing over any touched in the last ten minutes, which another run may
/// still have open.
pub fn data_dir() -> tempfile::TempDir {
    static SWEPT: std::sync::Once = std::sync::Once::new();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("core-data");
    SWEPT.call_once(|| {
        let Ok(entries) = std::fs::read_dir(&root) else {
            return;
        };
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(600));
            if old {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    });
    std::fs::create_dir_all(&root).expect("the data folders' parent");
    tempfile::Builder::new()
        .prefix("core-")
        .tempdir_in(&root)
        .expect("a data folder")
}

/// A name no other case or run uses, for a named kernel object.
pub fn unique(tag: &str) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        "sill-test-{}-{}-{tag}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Held by every case that starts a process, and by the case that counts them.
pub static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The processes whose parent is this one.
pub fn children() -> Vec<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let me = std::process::id();
    let mut out = Vec::new();
    // SAFETY: a snapshot handle closed below, and an entry sized as Windows asks.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).expect("a process snapshot");
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32ParentProcessID == me {
                out.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    out.sort_unstable();
    out
}
