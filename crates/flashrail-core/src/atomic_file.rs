//! Replace a file so that nobody, including the next launch after a crash,
//! ever sees it half written.
//!
//! Bytes go to a sibling staging file first, are synced to disk, and are
//! renamed over the destination with bounded backoff on transient Windows
//! sharing/access/lock errors (AV scanners, search indexers).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Win32 error codes caused by antivirus scanners or the search indexer holding
/// a newly written file open briefly: `ERROR_ACCESS_DENIED` (5),
/// `ERROR_SHARING_VIOLATION` (32), `ERROR_LOCK_VIOLATION` (33).
pub const TRANSIENT_WIN32_ERRORS: [i32; 3] = [5, 32, 33];

/// How many times to try the final rename before giving up.
pub const RENAME_TRIES: u32 = 8;

/// Pause between transient rename retries (`5 | 32 | 33`).
pub const RENAME_BACKOFF: Duration = Duration::from_millis(50);

/// Per-core counter backing unique sibling staging paths without any module-global
/// mutable static (rule 2).
#[derive(Debug, Default)]
pub struct AtomicFiles {
    serial: AtomicU64,
}

impl AtomicFiles {
    /// Creates a new atomic file staging counter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Staging path beside `dest`: `.{name}.tmp-{pid}-{serial}`.
    pub fn staging_path(&self, dest: &Path) -> PathBuf {
        staging_path_with(&self.serial, dest)
    }

    /// Atomically replaces `dest` with `bytes`, never creating missing parent folders.
    pub fn write_atomic(&self, dest: &Path, bytes: &[u8]) -> io::Result<()> {
        write_atomic_with(&self.serial, dest, bytes)
    }

    /// Atomically writes `dest` via streaming `fill`, cleaning up any staged temp on failure.
    pub fn write_atomic_by(
        &self,
        dest: &Path,
        fill: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        write_atomic_by_with(&self.serial, dest, fill)
    }
}

/// Returns whether `err` is one of the transient Win32 sharing/access/lock codes
/// (`5 | 32 | 33`).
pub fn is_transient_win32_error(err: &io::Error) -> bool {
    err.raw_os_error()
        .is_some_and(|code| TRANSIENT_WIN32_ERRORS.contains(&code))
}

/// Computes a unique staging path beside `dest` using `serial`.
pub fn staging_path_with(serial: &AtomicU64, dest: &Path) -> PathBuf {
    let name = match dest.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => String::from("file"),
    };
    let n = serial.fetch_add(1, Ordering::Relaxed);
    let staged = format!(".{name}.tmp-{}-{n}", std::process::id());
    match dest.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(staged),
        _ => Path::new(".").join(staged),
    }
}

/// Creates `path` (`create_new`), writes via `fill`, and flushes before closing
/// so Windows lets go of the handle before the rename.
fn write_and_flush(path: &Path, fill: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let mut file: File = OpenOptions::new().write(true).create_new(true).open(path)?;
    fill(&mut file)?;
    file.sync_all()
}

/// Runs `op` up to `max_tries` total attempts, sleeping `backoff` only when an attempt
/// fails with a transient Win32 error (`5 | 32 | 33`).
pub fn rename_with_retries_by(
    max_tries: u32,
    backoff: Duration,
    mut op: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    let limit = max_tries.max(1);
    let mut attempt = 1;
    loop {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if attempt >= limit || !is_transient_win32_error(&e) => return Err(e),
            Err(_) => {
                attempt += 1;
                std::thread::sleep(backoff);
            }
        }
    }
}

/// Renames `from` over `to`, retrying on transient Windows sharing/access/lock errors.
pub fn rename_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    rename_with_retries_by(RENAME_TRIES, RENAME_BACKOFF, || replace(from, to))
}

/// Renames `from` over `to`, then commits metadata on NTFS by syncing the destination.
#[cfg(windows)]
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    if let Ok(renamed) = OpenOptions::new().write(true).open(to) {
        let _ = renamed.sync_all();
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Atomically replaces `dest` with `bytes` using `serial` for staging names.
pub fn write_atomic_with(serial: &AtomicU64, dest: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_by_with(serial, dest, |file| file.write_all(bytes))
}

/// Atomically replaces `dest` using `fill` and `serial` for staging names.
pub fn write_atomic_by_with(
    serial: &AtomicU64,
    dest: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let staged = staging_path_with(serial, dest);
    let result = write_and_flush(&staged, fill).and_then(|()| rename_with_retries(&staged, dest));
    match result {
        Ok(()) => {
            flush_directory_entry(dest);
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&staged);
            Err(e)
        }
    }
}

#[cfg(unix)]
fn flush_directory_entry(dest: &Path) {
    let Some(dir) = dest.parent() else { return };
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(not(unix))]
fn flush_directory_entry(_dest: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    struct Scratch {
        _temp: tempfile::TempDir,
        dir: PathBuf,
        files: AtomicFiles,
    }

    impl Scratch {
        fn new(label: &str) -> Scratch {
            let temp = tempfile::Builder::new()
                .prefix(&format!("flashrail-atomic-{label}-"))
                .tempdir()
                .unwrap();
            let dir = temp.path().to_path_buf();
            Scratch {
                _temp: temp,
                dir,
                files: AtomicFiles::new(),
            }
        }

        fn settings(&self) -> PathBuf {
            self.dir.join("settings.json")
        }

        fn leftovers(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n != "settings.json")
                .collect();
            names.sort();
            names
        }
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn creates_a_file_that_did_not_exist() {
        let s = Scratch::new("create");
        s.files.write_atomic(&s.settings(), b"{\"a\":1}").unwrap();
        assert_eq!(read(&s.settings()), "{\"a\":1}");
    }

    #[test]
    fn a_shorter_write_leaves_no_tail_of_the_old_one() {
        let s = Scratch::new("shorter");
        s.files
            .write_atomic(&s.settings(), b"a long first version of the file")
            .unwrap();
        s.files.write_atomic(&s.settings(), b"v2").unwrap();
        assert_eq!(read(&s.settings()), "v2");
    }

    #[test]
    fn repeated_saves_clean_up_their_temp_files() {
        let s = Scratch::new("tidy");
        for round in 0..5 {
            s.files
                .write_atomic(&s.settings(), round.to_string().as_bytes())
                .unwrap();
        }
        assert_eq!(read(&s.settings()), "4");
        assert!(s.leftovers().is_empty(), "stray temps: {:?}", s.leftovers());
    }

    #[test]
    fn staging_happens_beside_the_destination() {
        let files = AtomicFiles::new();
        let dest = Path::new("some").join("dir").join("settings.json");
        let staged = files.staging_path(&dest);
        assert_eq!(staged.parent(), dest.parent());
        assert_ne!(staged.file_name(), dest.file_name());
    }

    #[test]
    fn staged_names_are_hidden_and_never_repeat() {
        let files = AtomicFiles::new();
        let target = Path::new("/not/a/real/dir/config.json");
        let first = files.staging_path(target);
        let second = files.staging_path(target);
        assert_ne!(first, second);
        let name = first.file_name().unwrap().to_string_lossy().into_owned();
        let prefix = format!(".config.json.tmp-{}-", std::process::id());
        assert!(name.starts_with(&prefix), "{name}");
    }

    #[test]
    fn a_missing_directory_is_reported_not_created() {
        let s = Scratch::new("nodir");
        let orphan = s.dir.join("absent").join("settings.json");
        assert!(s.files.write_atomic(&orphan, b"lost").is_err());
        assert!(
            !orphan.try_exists().unwrap(),
            "nothing may appear at the destination"
        );
        assert!(
            !s.dir.join("absent").is_dir(),
            "the folder must not be created"
        );
    }

    #[test]
    fn a_failed_save_keeps_the_last_good_copy() {
        let s = Scratch::new("keep");
        s.files.write_atomic(&s.settings(), b"good").unwrap();
        let unreachable = s.dir.join("missing").join("settings.json");
        assert!(s.files.write_atomic(&unreachable, b"bad").is_err());
        assert_eq!(read(&s.settings()), "good");
        assert!(s.leftovers().is_empty());
    }

    #[test]
    fn a_rename_that_keeps_failing_cleans_up_after_itself() {
        let s = Scratch::new("squat");
        let dest = s.dir.join("taken");
        fs::create_dir(&dest).unwrap();
        assert!(s.files.write_atomic(&dest, b"payload").is_err());
        assert!(dest.is_dir(), "the existing directory must be left alone");
        let others: Vec<String> = s.leftovers().into_iter().filter(|n| n != "taken").collect();
        assert!(others.is_empty(), "stray temps: {others:?}");
    }

    #[test]
    fn a_write_that_fails_partway_leaves_no_temp_and_no_final() {
        let s = Scratch::new("failfill");
        let dest = s.settings();
        let failed = s.files.write_atomic_by(&dest, |file| {
            file.write_all(b"half a pict")?;
            Err(io::Error::other("the encoder gave up"))
        });
        assert!(failed.is_err());
        assert!(
            !dest.try_exists().unwrap(),
            "nothing under the final's name"
        );
        assert!(s.leftovers().is_empty(), "stray temps: {:?}", s.leftovers());
    }

    #[test]
    fn a_streamed_write_lands_whole_over_an_old_file_and_leaves_no_temp() {
        let s = Scratch::new("stream");
        let dest = s.settings();
        s.files.write_atomic(&dest, b"").unwrap();
        s.files
            .write_atomic_by(&dest, |file| {
                for part in [&b"one "[..], b"two"] {
                    file.write_all(part)?;
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(read(&dest), "one two");
        assert!(s.leftovers().is_empty(), "stray temps: {:?}", s.leftovers());
    }

    #[test]
    fn empty_content_is_a_valid_save() {
        let s = Scratch::new("empty");
        s.files.write_atomic(&s.settings(), b"something").unwrap();
        s.files.write_atomic(&s.settings(), b"").unwrap();
        assert_eq!(read(&s.settings()), "");
    }

    #[test]
    fn parallel_writers_never_produce_a_mixed_file() {
        let s = Scratch::new("race");
        let dest = s.settings();
        let payloads: Vec<String> = ["x", "y", "z"].iter().map(|c| c.repeat(256)).collect();

        thread::scope(|scope| {
            for body in &payloads {
                let dest = &dest;
                let files = &s.files;
                scope.spawn(move || {
                    for _round in 0..12 {
                        files.write_atomic(dest, body.as_bytes()).unwrap();
                    }
                });
            }
        });

        let landed = read(&dest);
        assert!(
            payloads.contains(&landed),
            "torn write of {} bytes",
            landed.len()
        );
        assert!(s.leftovers().is_empty());
    }

    #[test]
    fn transient_win32_sharing_and_lock_errors_retry_before_succeeding() {
        let mut attempts = 0u32;
        let transient_codes = [5, 32, 33];
        let started = std::time::Instant::now();
        let res = rename_with_retries_by(5, RENAME_BACKOFF, || {
            attempts += 1;
            if let Some(&code) = transient_codes.get((attempts - 1) as usize) {
                Err(io::Error::from_raw_os_error(code))
            } else {
                Ok(())
            }
        });
        assert!(res.is_ok(), "transient retries should succeed: {res:?}");
        assert_eq!(attempts, 4);
        assert!(started.elapsed() >= Duration::from_millis(120));
    }

    #[test]
    fn non_transient_errors_stop_retrying_immediately() {
        let mut attempts = 0u32;
        let started = std::time::Instant::now();
        let res = rename_with_retries_by(5, RENAME_BACKOFF, || {
            attempts += 1;
            Err(io::Error::from_raw_os_error(2))
        });
        assert!(res.is_err());
        assert_eq!(attempts, 1);
        assert!(started.elapsed() < Duration::from_millis(40));
    }
}
