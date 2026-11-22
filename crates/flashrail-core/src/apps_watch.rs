//! Noticing that an application was installed or removed.
//!
//! ## Why this exists
//!
//! The command index was built at startup and never again unless somebody ran
//! "Reload Flashrail Index" by hand. So an application installed while Flashrail was
//! running was invisible, and the way to find out was to fail to find it,
//! guess that the index was stale, and know a command exists for that. That is
//! three things a person should not have to know.
//!
//! ## Why a watcher rather than a timer
//!
//! Installing something is a thing that happens rarely and then all at once.
//! A timer would either be slow enough to be useless or frequent enough to
//! walk the Start Menu for nothing, which is the sort of idle cost rule 23
//! exists to refuse. A watcher costs one handle per folder and reports only
//! when something actually changed.
//!
//! ## What it watches
//!
//! The same shortcut roots the scan already reads: both Start Menus, the
//! pinned taskbar folder, and both Desktops. Practically every Windows
//! installer writes a Start Menu shortcut, so this catches installs and
//! uninstalls alike without reading the registry.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long to wait for an installer to stop writing.
///
/// An install writes a folder, a shortcut and often an uninstaller entry, over
/// a second or two. Rebuilding for each of those would be three scans for one
/// event.
const SETTLE: Duration = Duration::from_secs(2);

/// The least time between two rebuilds.
///
/// A scan is a PowerShell round trip and thousands of filesystem calls, so it
/// is not something to do on a hair trigger. Short enough that an application
/// is findable within a few seconds of finishing its install, which is the
/// point of the whole thing.
const QUIET: Duration = Duration::from_secs(15);

/// Files that can add or remove a command.
///
/// A shortcut, an internet shortcut, and an executable dropped straight onto
/// the Desktop. Anything else under these folders is an installer's working
/// file and does not change what Flashrail can launch.
const LAUNCHABLE: &[&str] = &["lnk", "url", "exe"];

/// How long the watcher waits: for an installer to stop writing, and between
/// two rebuilds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    pub settle: Duration,
    pub quiet: Duration,
}

impl Pace {
    /// Two seconds to settle, fifteen between rebuilds.
    pub const USUAL: Pace = Pace {
        settle: SETTLE,
        quiet: QUIET,
    };
}

/// What reaches the thread that decides when to rebuild.
enum Seen {
    /// Something that can change what Flashrail launches appeared or went away.
    Changed,
    /// The watch lost changes (a directory's buffer overflowed in a burst): every root is
    /// watched again, and the index rebuilt.
    Lost,
    /// The watcher was dropped, or Flashrail is stopping.
    Done,
}

/// Watches for applications appearing and disappearing.
///
/// Held for as long as the application lives. Dropping it stops the watching
/// and ends its thread, which is what should happen.
pub struct AppWatcher {
    // Behind a mutex because the core is shared across threads and a watcher
    // is only `Send`. Held here to keep the watcher alive; the waiting thread
    // holds it weakly and locks it to watch the roots again after a loss.
    _watcher: Arc<std::sync::Mutex<Box<dyn notify::Watcher + Send>>>,
    done: Sender<Seen>,
}

impl Drop for AppWatcher {
    fn drop(&mut self) {
        let _ = self.done.send(Seen::Done);
    }
}

impl AppWatcher {
    /// Starts watching, and calls `reindex` once things settle.
    ///
    /// The thread that waits is in the core's register; a quit ends it
    /// within the bound, as dropping the watcher does.
    ///
    /// Failing to watch is not fatal. The index is still built at startup and
    /// can still be rebuilt by hand; all that is lost is noticing on its own.
    pub fn start(
        core: &'static crate::core::Core,
        roots: Vec<PathBuf>,
        pace: Pace,
        reindex: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        Self::start_holding(core, roots, pace, reindex, || {})
    }

    /// [`AppWatcher::start`], with `hold` called before each event the watch reports is read:
    /// a case holds the first to make the watch's buffer overflow behind it.
    pub fn start_holding(
        core: &'static crate::core::Core,
        roots: Vec<PathBuf>,
        pace: Pace,
        reindex: impl Fn() + Send + 'static,
        hold: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        if roots.is_empty() {
            return None;
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let (done, wake) = (tx.clone(), tx.clone());
        let watched = roots.clone();

        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                hold();
                let Ok(event) = event else { return };

                // Changes the watch could not record: what they were is read again.
                if event.need_rescan() {
                    let _ = tx.send(Seen::Lost);
                    return;
                }

                // Writing to a file cannot add or remove a command. The same
                // rule the file index uses, and for the same reason: writes
                // are nearly everything a watcher reports.
                if !crate::catalog::changes_the_index(&event.kind) {
                    return;
                }

                // Each root is watched whole, so a build or a package cache in a folder on the
                // Desktop reports here too: what the file index's walk skips by name is dropped
                // by the path alone, as its own watch drops it.
                if !event.paths.iter().any(|path| {
                    worth_reindexing(path) && crate::catalog::worth_watching(path, &watched, &[])
                }) {
                    return;
                }

                let _ = tx.send(Seen::Changed);
            })
            .ok()?;

        // Each root whole and nothing below it, as the file index's watch does, so a folder in
        // a root can be renamed while Flashrail runs ([`crate::catalog::RootWatches`]).
        // A missing folder is ordinary: not every machine has a public Desktop or a pinned
        // taskbar folder.
        let cannot = |path: &Path, err: &notify::Error| {
            crate::say!("apps: cannot watch {}: {err}", path.display())
        };
        let (mut folders, watching) =
            crate::catalog::RootWatches::start(&mut watcher, &roots, cannot);

        if watching == 0 {
            return None;
        }
        let watcher: Arc<std::sync::Mutex<Box<dyn notify::Watcher + Send>>> =
            Arc::new(std::sync::Mutex::new(Box::new(watcher)));
        let keeping = Arc::downgrade(&watcher);

        // Written to the log rather than only to a console nobody sees in a
        // release build. "Flashrail did not notice my new application" is a
        // complaint that has to be answerable afterwards.
        crate::say!("watching {watching} folders for installed applications");

        let waiting = core.threads.spawn(
            "flashrail-install-watch",
            crate::threads::Writes::No,
            move |stop| {
                stop.on_raise(move || {
                    let _ = wake.send(Seen::Done);
                });

                // Starts as if a rebuild just happened, because one did:
                // startup scans once. Without this the first event to arrive
                // would scan again immediately, and an ordinary launch would
                // scan twice.
                let mut last = Instant::now();

                // The watch lost changes: every root is watched again (one removed and made
                // again lost its watch), and that counts as a change whatever it finds, since
                // what was lost may be a shortcut written in a watched folder.
                let mut rewatch = || {
                    let Some(watcher) = keeping.upgrade() else {
                        return;
                    };
                    let mut watcher = watcher.lock().unwrap_or_else(|e| e.into_inner());
                    crate::say!("apps: the watch lost changes; watching the roots again");
                    folders.rescan(&mut **watcher, cannot);
                };

                loop {
                    match rx.recv() {
                        Ok(Seen::Changed) => {}
                        Ok(Seen::Lost) => rewatch(),
                        Ok(Seen::Done) | Err(_) => return,
                    }

                    // Drain whatever else the installer is still writing.
                    if !quiet_for(&rx, pace.settle, true, &mut rewatch) {
                        return;
                    }

                    // Waited out rather than dropped. Skipping the rebuild
                    // inside the quiet period would throw the change away with
                    // it, and the application installed in the first fifteen
                    // seconds after a launch would stay invisible until
                    // something else changed.
                    if let Some(wait) = pace.quiet.checked_sub(last.elapsed()) {
                        if !quiet_for(&rx, wait, false, &mut rewatch) {
                            return;
                        }
                    }

                    last = Instant::now();
                    crate::say!("applications changed, reindexing");
                    reindex();
                }
            },
        );
        if let Err(err) = waiting {
            crate::say!("apps: not watching for installed applications: {err}");
            return None;
        }

        Some(Self {
            _watcher: watcher,
            done,
        })
    }
}

/// Takes changes until `span` passes, or, when `restart` is set, until `span`
/// passes with none arriving; lost changes are handed to `rewatch` as they come,
/// and count as a change. Returns false when the watching is over.
fn quiet_for(
    rx: &Receiver<Seen>,
    span: Duration,
    restart: bool,
    rewatch: &mut impl FnMut(),
) -> bool {
    let mut until = Instant::now() + span;
    loop {
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Seen::Changed) => {
                if restart {
                    until = Instant::now() + span;
                }
            }
            Ok(Seen::Lost) => {
                rewatch();
                if restart {
                    until = Instant::now() + span;
                }
            }
            Ok(Seen::Done) | Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => return true,
        }
    }
}

/// Whether this path appearing or going away changes what Flashrail can launch.
///
/// Its own function so the rule can be tested without a filesystem, a watcher
/// or a two second wait. A directory has no extension and always counts: a
/// whole program group appearing is exactly the event worth reacting to, and
/// the shortcuts an installer writes inside it may be written before the watch
/// made for the new folder exists.
pub(crate) fn worth_reindexing(path: &Path) -> bool {
    match path.extension() {
        Some(extension) => {
            let extension = extension.to_string_lossy().to_ascii_lowercase();
            LAUNCHABLE.contains(&extension.as_str())
        }
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::worth_reindexing;
    use std::path::Path;

    #[test]
    fn a_shortcut_appearing_is_worth_a_scan() {
        for name in [
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Figma.lnk",
            r"C:\Users\x\Desktop\Steam.url",
            r"C:\Users\x\Desktop\portable-thing.exe",
            // Capitalisation is whatever the installer felt like.
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Thing.LNK",
        ] {
            assert!(
                worth_reindexing(Path::new(name)),
                "{name} does not count as a change"
            );
        }
    }

    #[test]
    fn a_new_program_group_is_worth_a_scan() {
        // No extension, so it is a folder: a whole group of shortcuts about to
        // appear, and the events for what is inside it may not reach a watch
        // that has not descended there yet.
        assert!(worth_reindexing(Path::new(
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Some Company"
        )));
    }

    /// The half that matters, because a scan is expensive.
    ///
    /// Installers leave temporary files, logs and icon caches under these
    /// folders, and every one of them would otherwise cost a PowerShell round
    /// trip and a walk of the Start Menu.
    #[test]
    fn an_installers_working_files_are_not() {
        for name in [
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\desktop.ini",
            r"C:\Users\x\Desktop\notes.txt",
            r"C:\Users\x\Desktop\install.log",
            r"C:\Users\x\Desktop\screenshot.png",
            r"C:\Users\x\Desktop\thing.tmp",
        ] {
            assert!(
                !worth_reindexing(Path::new(name)),
                "{name} would trigger a scan"
            );
        }
    }
}
