//! `supervisor.log` in the data folder: append, capped at 256 KiB with one rotation to
//! `supervisor.log.1`, each line written at once so a kill loses nothing (the lifecycle tests'
//! order asserts read it). Before it opens, lines go to stderr.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const CAP: u64 = 256 * 1024;

struct Log {
    path: Option<PathBuf>,
    file: Option<File>,
}

static LOG: Mutex<Log> = Mutex::new(Log {
    path: None,
    file: None,
});

fn lock() -> std::sync::MutexGuard<'static, Log> {
    LOG.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn open(path: PathBuf) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok();
    let mut l = lock();
    l.path = Some(path);
    l.file = file;
}

/// One line, tagged `sup`.
pub fn line(message: &str) {
    let text = flashrail_supervisor::log_line("sup", message);
    let mut l = lock();
    let rotate = matches!(&l.file, Some(f) if f.metadata().map(|m| m.len()).unwrap_or(0) > CAP);
    if rotate {
        if let Some(path) = l.path.clone() {
            l.file = None;
            let _ = std::fs::rename(&path, path.with_extension("log.1"));
            l.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok();
        }
    }
    let before_open = l.path.is_none();
    match l.file.as_mut() {
        Some(f) => {
            let _ = f.write_all(text.as_bytes());
        }
        None if before_open => eprint!("{text}"),
        None => {}
    }
}

/// Flushes and closes the file; nothing logs after it.
pub fn close() {
    let mut l = lock();
    if let Some(f) = l.file.as_mut() {
        let _ = f.flush();
    }
    l.file = None;
}
