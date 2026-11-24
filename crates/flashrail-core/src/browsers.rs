//! Browser history and bookmarks, as searchable results.
//!
//! Read on demand rather than indexed. History is the largest body of text on
//! most machines and the fastest changing: this one holds 37 MB of it across
//! three browsers, and it grows with every page. Folding that into the
//! launcher's index would multiply the index many times over to answer a
//! question only ever asked while somebody is typing, which rule 23 rules out.
//!
//! So nothing is read until a query arrives, and nothing is kept afterwards.
//!
//! ## The files belong to somebody else
//!
//! Every one of these is open in a running program that is still writing to
//! it. Chromium takes an exclusive lock on `History`, so opening it while the
//! browser runs fails outright. Firefox leaves `places.sqlite` readable but
//! writes through a journal, so a reader can see a torn view of it.
//!
//! Both are answered the same way: never open the original. A copy is taken
//! and the copy is read, which is what every tool doing this settles on. The
//! copy is reused until it is older than `STALE_AFTER`, because taking a 31 MB
//! copy on every keystroke would be worse than not having the feature at all.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;

/// How long a copy is trusted before another is taken.
///
/// History a few minutes behind is not wrong in any way somebody notices: a
/// page visited moments ago is still in the window in front of them. A copy
/// taken per keystroke would be.
const STALE_AFTER: Duration = Duration::from_secs(300);

/// How a browser stores what it knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Family {
    /// `History` and `Bookmarks`, under a profile of a `User Data` directory.
    Chromium,
    /// `places.sqlite`, holding both.
    Firefox,
}

/// Which directory a browser keeps its profiles under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Base {
    Local,
    Roaming,
}

/// A browser Flashrail knows how to read.
struct Known {
    /// What it is called, which is what the result says it came from.
    name: &'static str,
    family: Family,
    base: Base,
    /// Where its profiles live under that base.
    path: &'static str,
    /// The program it runs, for finding its icon when Windows does not have it
    /// registered as a browser.
    exe: &'static str,
}

/// The browsers Flashrail looks for.
///
/// Naming them is deliberate. Both families could be found by walking AppData
/// for anything holding a `places.sqlite`, and that would also find every
/// abandoned profile, every installer's leftovers, and every unrelated program
/// that happens to use the same file name. Saying what is being read is the
/// honest version, and adding one is a line.
const KNOWN: &[Known] = &[
    Known {
        name: "Chrome",
        family: Family::Chromium,
        base: Base::Local,
        path: r"Google\Chrome\User Data",
        exe: "chrome.exe",
    },
    Known {
        name: "Edge",
        family: Family::Chromium,
        base: Base::Local,
        path: r"Microsoft\Edge\User Data",
        exe: "msedge.exe",
    },
    Known {
        name: "Brave",
        family: Family::Chromium,
        base: Base::Local,
        path: r"BraveSoftware\Brave-Browser\User Data",
        exe: "brave.exe",
    },
    Known {
        name: "Vivaldi",
        family: Family::Chromium,
        base: Base::Local,
        path: r"Vivaldi\User Data",
        exe: "vivaldi.exe",
    },
    Known {
        name: "Chromium",
        family: Family::Chromium,
        base: Base::Local,
        path: r"Chromium\User Data",
        exe: "chrome.exe",
    },
    Known {
        name: "Opera",
        family: Family::Chromium,
        base: Base::Roaming,
        path: r"Opera Software\Opera Stable",
        exe: "opera.exe",
    },
    Known {
        name: "Firefox",
        family: Family::Firefox,
        base: Base::Roaming,
        path: r"Mozilla\Firefox\Profiles",
        exe: "firefox.exe",
    },
    Known {
        name: "Zen",
        family: Family::Firefox,
        base: Base::Roaming,
        path: r"zen\Profiles",
        exe: "zen.exe",
    },
    Known {
        name: "Librewolf",
        family: Family::Firefox,
        base: Base::Roaming,
        path: r"librewolf\Profiles",
        exe: "librewolf.exe",
    },
    Known {
        name: "Waterfox",
        family: Family::Firefox,
        base: Base::Roaming,
        path: r"Waterfox\Profiles",
        exe: "waterfox.exe",
    },
];

/// One profile of one browser, and the files it keeps.
#[derive(Debug, Clone)]
pub struct Profile {
    pub browser: String,
    pub family: Family,
    /// The profile's directory name, which is what somebody renamed.
    pub name: String,
    /// The program behind it, which is where its icon comes from.
    ///
    /// A result should wear the mark of the browser it came out of rather than
    /// Flashrail's, for the same reason a row that changes a Windows setting wears
    /// the icon of the program that owns the setting: the row is not Flashrail's
    /// doing, and dressing it as Flashrail's would say it was.
    pub program: Option<PathBuf>,
    /// Chromium's `History`, or Firefox's `places.sqlite`.
    pub history: Option<PathBuf>,
    /// Chromium's `Bookmarks`. Firefox keeps its bookmarks in the same file as
    /// its history, so for that family this is the same path.
    pub bookmarks: Option<PathBuf>,
}

/// A page somebody visited or saved.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub title: String,
    pub url: String,
    /// Which browser it came from, so two copies of a page are tellable apart.
    pub browser: String,
    /// Saved rather than merely visited.
    pub bookmark: bool,
    pub visits: i64,
    /// The program behind the browser it came from, for the row's icon.
    pub icon: Option<String>,
}

/// What to read.
#[derive(Debug, Clone, Copy)]
pub struct Want {
    pub history: bool,
    pub bookmarks: bool,
}

impl Default for Want {
    fn default() -> Self {
        Self {
            history: true,
            bookmarks: true,
        }
    }
}

/// The browser a running program is, if Flashrail knows it as one.
///
/// Named from the same table the profile reader uses, rather than a second
/// list of executables kept beside it. A browser added to `KNOWN` becomes
/// readable and switchable in the same line, and there is no way to add one
/// and get half of it.
///
/// The file name only, and case-insensitively, because this is compared
/// against whatever path a running process reports and that is neither
/// normalised nor consistently cased.
pub fn known_by_exe(exe: &str) -> Option<(&'static str, Family)> {
    let exe = exe.to_ascii_lowercase();

    KNOWN
        .iter()
        .find(|known| known.exe.eq_ignore_ascii_case(&exe))
        .map(|known| (known.name, known.family))
}

fn base_dir(base: Base) -> Option<PathBuf> {
    let var = match base {
        Base::Local => "LOCALAPPDATA",
        Base::Roaming => "APPDATA",
    };

    std::env::var_os(var).map(PathBuf::from)
}

/// Every profile of every known browser that is actually there.
///
/// A directory is not enough. Uninstalling leaves the tree behind, and this
/// machine carries a Zen profile directory under Local holding no
/// `places.sqlite` at all, beside the real one under Roaming. So the file
/// decides, not the folder.
pub fn profiles() -> Vec<Profile> {
    let mut out = Vec::new();

    for known in KNOWN {
        let Some(base) = base_dir(known.base) else {
            continue;
        };

        let root = base.join(known.path);
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };

        /*
         * A browser that is not installed is not offered.
         *
         * Uninstalling leaves the profile behind, so this machine has a Chrome
         * directory holding real history and no chrome.exe anywhere: not on
         * disk, not registered as a browser, not in App Paths. That history is
         * finished, nothing is being added to it, and a row from it would be
         * the one row in the list with no mark on it saying where it came from.
         *
         * Looked up once per browser rather than once per profile, because it
         * reads the registry and a browser can have a dozen profiles.
         */
        let Some(program) = browser_exe(known.name) else {
            continue;
        };
        let program = Some(program);

        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }

            let profile = match known.family {
                Family::Chromium => Profile {
                    browser: known.name.to_string(),
                    family: known.family,
                    name: file_name(&dir),
                    program: program.clone(),
                    history: existing(dir.join("History")),
                    bookmarks: existing(dir.join("Bookmarks")),
                },
                Family::Firefox => {
                    let places = existing(dir.join("places.sqlite"));
                    Profile {
                        browser: known.name.to_string(),
                        family: known.family,
                        name: file_name(&dir),
                        program: program.clone(),
                        bookmarks: places.clone(),
                        history: places,
                    }
                }
            };

            if profile.history.is_some() || profile.bookmarks.is_some() {
                out.push(profile);
            }
        }
    }

    out
}

fn existing(path: PathBuf) -> Option<PathBuf> {
    path.is_file().then_some(path)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A readable copy of a file another program has open.
///
/// Hands back an existing copy younger than `stale_after` untouched, which is
/// what stops a 31 MB file being copied on every keystroke.
///
/// Copying can fail while the browser is mid-write, and an older copy is a
/// better answer than none, so the previous one is only replaced once a new one
/// has been written in full.
/// How long a copy nobody is using is kept.
///
/// Long enough that a browser somebody opens once a week does not have its
/// copy thrown away between uses, short enough that a profile they deleted
/// stops taking up space and stops existing.
const KEEP_ORPHANS_FOR: Duration = Duration::from_secs(60 * 60 * 24);

/// Deletes copies that no live profile claims.
///
/// ## Why this exists
///
/// Nothing ever deleted them. A copy is made per profile per browser, and on
/// this machine one of them is 31 MB; they are replaced when they go stale and
/// otherwise kept for good. Uninstall a browser, or delete a profile, and its
/// copy stayed in Flashrail's own data directory until somebody went looking.
///
/// That is not only space. **These are copies of somebody's browsing
/// history.** Keeping one for a profile that no longer exists is holding on to
/// a record of where they went in a browser they have got rid of, which is not
/// a thing a launcher should be doing quietly.
///
/// The age is a parameter rather than read from the constant, so the rule can
/// be stated in a test without waiting a day or reaching for a crate that
/// rewrites timestamps.
///
/// ## Why an age as well as a claim
///
/// A profile is only "live" if its browser is installed and its directory is
/// where it was. A browser that is being upgraded, or a profile on a drive
/// that is not plugged in this minute, would look gone. The day of grace is
/// what stops a sweep during one of those moments from throwing away a copy
/// that will be wanted again in an hour.
pub fn sweep(into: &Path, claimed: &[PathBuf], keep_orphans_for: Duration) {
    let Ok(entries) = std::fs::read_dir(into) else {
        // No directory means nothing has been copied yet, which is the
        // cheapest possible state and nothing to tidy.
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();

        if claimed.iter().any(|kept| kept == &path) {
            continue;
        }
        // The copies' ledger and its lock: what the copies here spent, never a copy.
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(LEDGER))
        {
            continue;
        }

        // The write-ahead log, the note of what the copy was made from and its lock belong to
        // the database beside them, so they are kept or dropped with it rather than judged
        // alone.
        if let Some(name) = path.to_str() {
            if ["-wal", "-shm", ".made", ".made.part", ".lock"]
                .iter()
                .any(|suffix| name.ends_with(suffix))
                && claimed
                    .iter()
                    .any(|kept| name.starts_with(&kept.to_string_lossy().to_string()))
            {
                continue;
            }
        }

        let old_enough = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .map(|when| when.elapsed().unwrap_or_default() > keep_orphans_for)
            .unwrap_or(false);

        if old_enough {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Where the copy of one file goes.
///
/// Its own function because two callers need the answer and they must agree:
/// one makes the copy, the other lists what to keep, and a name that differed
/// between them would sweep away every copy and make them all again.
///
/// Two browsers both call the file `History`, and every Firefox profile calls
/// it `places.sqlite`, so the name alone is not enough to tell copies apart.
/// The path they came from is.
fn copy_path(source: &Path, into: &Path) -> PathBuf {
    into.join(format!(
        "{}-{}",
        short_hash(&source.to_string_lossy()),
        file_name(source)
    ))
}

/// A copy of `source` in `into` that SQLite can open, at most `stale_after` old, or `None`;
/// see [`Held`] for how it follows its source. For the cases only: the copy's lock is let go on
/// return, so a reader of the path could meet another making writing it in place.
#[cfg(test)]
fn readable_copy(source: &Path, into: &Path, stale_after: Duration) -> Option<PathBuf> {
    readable_copy_counted(source, into, stale_after).map(|(copy, _)| copy)
}

/// [`readable_copy`], and how many bytes it wrote. The copy's lock is let go on return.
#[cfg(test)]
fn readable_copy_counted(
    source: &Path,
    into: &Path,
    stale_after: Duration,
) -> Option<(PathBuf, u64)> {
    let held = Held::of(source, into)?;
    let bytes = held.fresh(stale_after, &CopyBudget::unbounded())?;
    Some((held.copy.clone(), bytes))
}

/// How long a read waits for another read or making of the same copy (in this process, or in
/// another Flashrail sharing the data folder) before it goes without.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// A browser history copy held for one read: `<copy>.lock` is locked while this lives, so no
/// other read or making of the same copy runs meanwhile, in this process or in another
/// Flashrail sharing the data folder (a development copy shares it).
///
/// ## How a copy follows its source
///
/// The copy is one database file: the source's database with every transaction its
/// write-ahead log has committed folded in, as a checkpoint would fold them, kept from one
/// making to the next. Making it again ([`sync_with`]) writes **each page that changed, once**,
/// never the browser's log frames: a browser rewrites the same pages many times a minute
/// (Zen, measured 2026-11-24: 59 frames over 14 distinct pages in one minute's log, 2.3 MB of
/// frames a minute browsing a page every 17 s), so following its frames would copy every
/// rewrite. The source's frames are taken only when their salts are the log's and their
/// running checksums continue it, as SQLite's own recovery takes them, and only up to the
/// last committed transaction:
///
/// - **The log the same log** (its 32-byte header, whose salts and checkpoint sequence change
///   whenever the log starts over, as it was): the newest version of each page in the frames
///   committed since is written where it differs from the copy's. The database is not read:
///   a checkpoint folds only pages those frames hold.
/// - **A log that started over, appeared or went**: the database is compared with the source
///   page by page, but for the pages the log holds, then the log's pages are folded in, all
///   between two readings of the log's header that must agree, never while a rollback journal
///   holds a transaction. With no log the database is compared twice and taken only when the
///   second comparison wrote nothing.
///
/// So the copy's bytes are what changed, never the history again. What a copy was made from
/// is kept beside it (`<copy>.made`), written only once every part of a making succeeded and its
/// pages are on the disk, and dropped just before the first page is written; a copy with no
/// record is never taken as fresh.
struct Held {
    source: PathBuf,
    copy: PathBuf,
    _lock: std::fs::File,
}

impl Held {
    /// The copy of `source` in `into`, locked; `None` when the lock was not had within
    /// [`LOCK_WAIT`] or the folder cannot be made.
    fn of(source: &Path, into: &Path) -> Option<Held> {
        std::fs::create_dir_all(into).ok()?;
        // Two browsers both call the file `History`, and every Firefox profile calls it
        // `places.sqlite`, so the name alone is not enough to tell copies apart. The path
        // they came from is.
        let copy = copy_path(source, into);
        let lock = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(with_suffix(&copy, ".lock"))
            .ok()?;
        let until = std::time::Instant::now() + LOCK_WAIT;
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return None,
            }
        }
        Some(Held {
            source: source.to_path_buf(),
            copy,
            _lock: lock,
        })
    }

    /// The copy brought up to its source when it is older than `stale_after`, or has no
    /// record (a making that stopped part way): the bytes written, or `None` when the copy is
    /// not fit to read. A making that gave up before it wrote a page leaves the copy and its
    /// record as they were: a copy its record still vouches for is whole, only behind, so it is
    /// read and the next question makes it again. A making writes at most what `copies` leaves
    /// for the day; one it cannot hold is not begun, and the copy already on disk answers.
    fn fresh(&self, stale_after: Duration, copies: &CopyBudget) -> Option<u64> {
        if fresh_enough(&self.copy, stale_after) && Made::read(&self.copy).is_some() {
            return Some(0);
        }
        copies.spend(self.folder(), |allowance| {
            self.fresh_within(stale_after, allowance)
        })
    }

    /// The folder the copy is in, whose ledger its makings spend.
    fn folder(&self) -> &Path {
        self.copy.parent().unwrap_or(Path::new("."))
    }

    /// [`Held::fresh`], writing at most what `allowance` leaves: a making that would write more
    /// stops short, and its copy is not read.
    fn fresh_within(&self, stale_after: Duration, allowance: &Allowance) -> Option<u64> {
        if fresh_enough(&self.copy, stale_after) && Made::read(&self.copy).is_some() {
            return Some(0);
        }
        match sync_with(&self.source, &self.copy, &|| {}, allowance) {
            Ok(bytes) => Some(bytes),
            Err(Failed::Stale) => Made::read(&self.copy)
                .is_some_and(|made| made.fits(&self.copy))
                .then_some(0),
            Err(Failed::Unfit) => None,
        }
    }

    /// Asks `ask` of the copy. **A copy that cannot be read is not the source's** (killed
    /// while it was written, damaged by something else): any SQLite error opening or asking it
    /// drops what it was made from, makes it again in full (every page compared with the
    /// source's) and asks once more, said once in the log. When the copy made again fails
    /// the same way, the source itself is what cannot be read: that is noted with the copy, and
    /// until the source changes a failure is neither made again nor said again. The making
    /// again counts against `copies` as any other does.
    fn asked<T>(
        &self,
        copies: &CopyBudget,
        ask: impl Fn(&rusqlite::Connection) -> rusqlite::Result<T>,
    ) -> Option<T> {
        let first = match open(&self.copy).and_then(|db| ask(&db)) {
            Ok(found) => return Some(found),
            Err(err) => err,
        };
        if Made::read(&self.copy).is_some_and(|made| made.failed) {
            return None;
        }
        crate::say!(
            "the copy of {} could not be read ({first}); it is made again from the browser's",
            self.source.display()
        );
        Made::forget(&self.copy);
        copies
            .spend(self.folder(), |allowance| {
                sync_with(&self.source, &self.copy, &|| {}, allowance)
            })
            .ok()?;
        match open(&self.copy).and_then(|db| ask(&db)) {
            Ok(found) => Some(found),
            Err(_) => {
                Made::failed(&self.copy);
                None
            }
        }
    }
}

/// Why a making of a copy failed.
#[derive(Debug, PartialEq, Eq)]
enum Failed {
    /// Before anything was written: the copy and its record are what they were.
    Stale,
    /// The copy may be part made: it is not read.
    Unfit,
}

/// How many bytes a making may still write: what the day's budget leaves it ([`CopyBudget`]), or
/// no bound; and the one moment a making first changes its copy.
///
/// **A making the budget cannot hold never begins** (CB1B C1): before its first write it asks
/// whether what is left holds the most it could write ([`Allowance::holds`]), and when it does
/// not, it measures what it would write, read-only ([`Allowance::dry`]: the same comparison,
/// counting the blocks that differ and writing none); more than is left, and it writes nothing,
/// so the copy and its record stay as they were and the copy already on disk answers. A block
/// that would still pass it (the browser wrote again between the measure and the write, or
/// while a making tried a second time) is not written, and the making stops there with its copy
/// part made.
///
/// **The copy's record is made void at the first write that changes the copy, and not before**
/// (CB1B M2, M3): [`Allowance::writing`], called by every write and every change of length, voids
/// the record ([`Made::void`], flushed to the disk) the first time, so a pass that finds nothing
/// to write keeps it, and no new block reaches the disk while the old record can still vouch.
struct Allowance {
    left: std::cell::Cell<u64>,
    used: std::cell::Cell<u64>,
    refused: std::cell::Cell<bool>,
    /// Counting only: a measure writes nothing.
    dry: bool,
    /// The copy whose record is voided before its first write.
    copy: std::cell::RefCell<Option<PathBuf>>,
    wrote: std::cell::Cell<bool>,
}

impl Allowance {
    fn unbounded() -> Self {
        Self::of(u64::MAX)
    }

    fn of(bytes: u64) -> Self {
        Self {
            left: std::cell::Cell::new(bytes),
            used: std::cell::Cell::new(0),
            refused: std::cell::Cell::new(false),
            dry: false,
            copy: std::cell::RefCell::new(None),
            wrote: std::cell::Cell::new(false),
        }
    }

    /// A measure: every block that differs is counted ([`Allowance::used`]) and none written.
    fn dry() -> Self {
        Self {
            dry: true,
            ..Self::unbounded()
        }
    }

    /// The making is of `copy`: its record is voided before the first write.
    fn making(&self, copy: &Path) {
        *self.copy.borrow_mut() = Some(copy.to_path_buf());
    }

    /// `bytes` taken from what is left, before they are written; an error, and nothing taken,
    /// when they are more than that.
    fn take(&self, bytes: u64) -> std::io::Result<()> {
        if bytes > self.left.get() {
            self.refused.set(true);
            return Err(std::io::Error::other(
                "past the bytes this making may write",
            ));
        }
        self.left.set(self.left.get() - bytes);
        self.used.set(self.used.get() + bytes);
        Ok(())
    }

    /// Called immediately before each write that changes the copy: the first voids its record,
    /// flushed, and fails the write when that cannot be done. Never called on a measure.
    fn writing(&self) -> std::io::Result<()> {
        debug_assert!(!self.dry, "a measure wrote");
        if self.wrote.get() {
            return Ok(());
        }
        if let Some(copy) = self.copy.borrow().as_deref() {
            Made::void(copy)?;
        }
        self.wrote.set(true);
        step("copy written");
        Ok(())
    }

    /// Whether `bytes` fit in what is left.
    fn holds(&self, bytes: u64) -> bool {
        bytes <= self.left.get()
    }

    /// Whether a write was refused: the making stops, its copy part made.
    fn refused(&self) -> bool {
        self.refused.get()
    }

    /// Whether the making changed its copy: then it is part made until its record is written.
    fn wrote(&self) -> bool {
        self.wrote.get()
    }

    /// The bytes taken so far.
    fn used(&self) -> u64 {
        self.used.get()
    }
}

/// The coarsest write time a volume keeps (FAT's 2 s; NTFS keeps 100 ns, exFAT 10 ms).
const TICK_AT_MOST: Duration = Duration::from_secs(2);

/// `copy` brought up to `source`, writing only the pages that changed ([`Held`]) and at most what
/// `allowance` leaves, and running `folded` after a log's pages are folded in and before its
/// header is read again (the moment a case starts the browser's log over); answers the bytes
/// written.
fn sync_with(
    source: &Path,
    copy: &Path,
    folded: &dyn Fn(),
    allowance: &Allowance,
) -> Result<u64, Failed> {
    let log = with_suffix(source, "-wal");
    allowance.making(copy);
    if let Some(made) = Made::read(copy).filter(|made| made.fits(copy)) {
        match (&made.log, log_header(&log)) {
            // The same log: only the pages of the frames committed since. A log that started
            // over while they were folded in is made again whole below, unless the making ran
            // out of what it may write or its budget could not hold it.
            (Some(at), Some(header)) if header == at.header => {
                match fold_since(copy, &log, made.clone(), at, folded, allowance) {
                    Err(_) if !allowance.refused() && log_header(&log) != Some(header) => {}
                    Err(Failed::Unfit) if !allowance.refused() => {}
                    done => return done,
                }
            }
            // No log then or now (a browser that is not running, or a database without one),
            // the database as it was, and compared last more than a write-time tick after this
            // PC first saw it so: a second write in the tick of the first leaves the write time
            // where it was (NTFS, measured), so only then does an unchanged time say that nothing
            // was written since. Both times are this PC's (CB1B m4).
            (None, None)
                if Seen::of(source).as_ref() == Some(&made.db) && made.settled_before() =>
            {
                stamp(copy);
                return Ok(0);
            }
            _ => {}
        }
    }
    resync(source, copy, &|| {}, allowance)
}

/// The frames the source's log committed after `at` folded into `copy` ([`Held`]), between two
/// readings of the log's header that agree; nothing written when the copy cannot be opened or
/// the budget cannot hold the fold, and no record once a page is written.
fn fold_since(
    copy: &Path,
    log: &Path,
    made: Made,
    at: &LogAt,
    folded: &dyn Fn(),
    allowance: &Allowance,
) -> Result<u64, Failed> {
    let committed = frames(log, at).map_err(|_| Failed::Stale)?;
    if committed.pages.is_empty() && committed.end == *at {
        stamp(copy);
        return Ok(0);
    }
    let mut to = std::fs::File::options()
        .read(true)
        .write(true)
        .open(copy)
        .map_err(|_| Failed::Stale)?;
    // At most each committed page once; when what is left cannot hold that, what the fold would
    // write, measured: a fold the budget cannot hold leaves the copy as it was.
    let most = committed.pages.len() as u64 * committed.end.page_size() as u64;
    if !allowance.holds(most) {
        let measure = Allowance::dry();
        fold(log, &mut to, &committed, &measure).map_err(|_| Failed::Stale)?;
        if !allowance.holds(measure.used()) {
            return Err(Failed::Stale);
        }
    }
    let part_made = |allowance: &Allowance| {
        if allowance.wrote() {
            Failed::Unfit
        } else {
            Failed::Stale
        }
    };
    let written = fold(log, &mut to, &committed, allowance).map_err(|_| part_made(allowance))?;
    folded();
    if log_header(log) != Some(at.header) {
        // The log started over while its pages were read: they may be another log's.
        return Err(part_made(allowance));
    }
    let made = Made {
        log: Some(committed.end),
        copy_len: to.metadata().map_err(|_| Failed::Unfit)?.len(),
        failed: false,
        ..made
    };
    finish(copy, to, &made);
    Ok(written)
}

/// `copy` made the source's again whole, writing only the pages that differ: the database's
/// pages but those its log holds, then the log's committed pages folded in. Read between two
/// readings of the log's header that agree and with no transaction of a rollback journal in
/// flight; tried three times, then given up.
///
/// **Why the order holds.** A checkpoint writes into the database only pages the log holds,
/// and within one log frames are only appended. So the database is read first, skipping the
/// pages the log held before it was read, and the log is read again after: every page a
/// checkpoint wrote meanwhile (read torn, perhaps) is in that second reading, and is
/// written over from the log.
///
/// **A source with no log is told unchanged by its bytes**, never by its clock: a second write
/// in the tick of the first leaves its write time where it was (NTFS, measured). Its database
/// is compared a second time, between two looks at its rollback journal, and taken only when
/// that wrote nothing. A transaction writes the database only while its journal holds it, so
/// one in flight at a look is seen by it, and one wholly inside a comparison is either wholly
/// in the copy or the second comparison writes it.
///
/// **The record is voided at the first write that changes the copy** ([`Allowance::writing`]): a
/// making that gives up before it leaves the copy and its record as they were and answers
/// [`Failed::Stale`]; one that gives up after it answers [`Failed::Unfit`].
///
/// `compared` runs after the database's pages are compared and before the log is read again
/// (with no log, before the second comparison): the moment a case starts the browser's log
/// over, or commits a transaction.
fn resync(
    source: &Path,
    copy: &Path,
    compared: &dyn Fn(),
    allowance: &Allowance,
) -> Result<u64, Failed> {
    let log = with_suffix(source, "-wal");
    allowance.making(copy);
    // When this PC first saw the source as it is, kept from the record while it is unchanged.
    let before_made = Made::read(copy);
    let forgotten = std::cell::Cell::new(false);
    let forget = || {
        if !forgotten.replace(true) {
            Made::forget(copy);
        }
    };
    let part_made = || {
        if forgotten.get() || allowance.wrote() {
            Failed::Unfit
        } else {
            Failed::Stale
        }
    };
    let gave_up = || Err(part_made());
    // A log or index the copy kept in another layout is not this copy's; an empty one (what a
    // read leaves) holds nothing.
    for leftover in [with_suffix(copy, "-wal"), with_suffix(copy, "-shm")] {
        let len = match std::fs::metadata(&leftover) {
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return gave_up(),
        };
        if len > 0 {
            forget();
        }
        match std::fs::remove_file(&leftover) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return gave_up(),
        }
    }
    let mut written = 0;
    for _ in 0..3 {
        let header = log_header(&log);
        let looked = SystemTime::now();
        let Some(db) = Seen::of(source) else {
            return gave_up();
        };
        let seen = match &before_made {
            Some(made) if made.db == db => made.seen,
            _ => looked,
        };
        if journal_in_flight(source) {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        // A read that fails part way (the log started over between its readings, a frame it
        // held went) is tried again, as a reading that does not agree is.
        let start = header.as_ref().map(LogAt::start);
        let before = match &start {
            Some(start) => match frames(&log, start) {
                Ok(committed) => committed.pages,
                Err(_) => continue,
            },
            None => std::collections::BTreeMap::new(),
        };
        let Ok(mut to) = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(copy)
        else {
            return gave_up();
        };
        // At most the database whole and the log's pages once; when what is left cannot hold
        // that, what the making would write, measured read-only: a making the budget cannot
        // hold never begins, and the copy and its record stay as they were. A second try, once
        // pages are written, writes what changed since the first, under the block-level bound.
        if !forgotten.get() && !allowance.wrote() {
            let log_len = std::fs::metadata(&log).map_or(0, |meta| meta.len());
            if !allowance.holds(db.len.saturating_add(log_len)) {
                let measure = Allowance::dry();
                if mirror(source, &mut to, &before, &measure).is_err() {
                    continue;
                }
                if let Some(start) = &start {
                    let measured = frames(&log, start)
                        .and_then(|committed| fold(&log, &mut to, &committed, &measure));
                    if measured.is_err() {
                        continue;
                    }
                }
                if !allowance.holds(measure.used()) {
                    return gave_up();
                }
            }
        }
        let mut compared_at = SystemTime::now();
        match mirror(source, &mut to, &before, allowance) {
            Ok(bytes) => written += bytes,
            Err(_) if allowance.refused() => return gave_up(),
            Err(_) => continue,
        }
        compared();
        let at = match &start {
            Some(start) => {
                let Ok(committed) = frames(&log, start) else {
                    continue;
                };
                match fold(&log, &mut to, &committed, allowance) {
                    Ok(bytes) => written += bytes,
                    Err(_) if allowance.refused() => return gave_up(),
                    Err(_) => continue,
                }
                Some(committed.end)
            }
            None => {
                if journal_in_flight(source) {
                    continue;
                }
                compared_at = SystemTime::now();
                match mirror(source, &mut to, &before, allowance) {
                    Ok(0) => {}
                    Ok(bytes) => {
                        // It changed while it was compared: compared again.
                        written += bytes;
                        continue;
                    }
                    Err(_) if allowance.refused() => return gave_up(),
                    Err(_) => continue,
                }
                None
            }
        };
        let settled = log_header(&log) == header
            && !journal_in_flight(source)
            && (header.is_some() || Seen::of(source).as_ref() == Some(&db));
        if !settled {
            continue;
        }
        let made = Made {
            db,
            seen,
            compared: compared_at,
            log: at,
            copy_len: match to.metadata() {
                Ok(meta) => meta.len(),
                Err(_) => return Err(Failed::Unfit),
            },
            failed: false,
        };
        finish(copy, to, &made);
        return Ok(written);
    }
    gave_up()
}

/// The end of a making that succeeded: the copy's writes flushed to the disk, then its record
/// written to a file of its own, flushed, and renamed into place, so a power loss never leaves a
/// record vouching for writes the disk did not keep (NTFS journals its metadata, not file data:
/// a record written plainly could reach the disk before the pages); then the copy stamped fresh.
/// The copy is flushed whatever this making wrote, since an earlier making that gave up may
/// have left writes it never flushed. A copy whose writes could not be flushed, or whose record
/// could not be written, is left with no record: it is whole, and the next making only compares
/// it again.
fn finish(copy: &Path, to: std::fs::File, made: &Made) {
    let flushed = to.sync_data().is_ok();
    if flushed {
        step("copy flushed");
    }
    drop(to);
    if !flushed || made.write(copy).is_err() {
        Made::forget(copy);
    }
    stamp(copy);
}

#[cfg(test)]
thread_local! {
    /// What the makings on this thread did to the disk, in order, for a case to read.
    static STEPS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Notes what a making did to the disk, for the cases; nothing outside them.
fn step(what: &'static str) {
    #[cfg(test)]
    STEPS.with(|steps| steps.borrow_mut().push(what));
    #[cfg(not(test))]
    let _ = what;
}

/// Where SQLite keeps its lock bytes in every database file: the pending byte, then the
/// reserved byte and the 510 shared bytes. The page that holds them never holds data, and a
/// browser in exclusive locking mode (Chromium) keeps them locked for as long as it runs, so a
/// read of them through any other handle is refused.
const LOCK_BYTE: u64 = 0x4000_0000;

/// The copy `to` made byte for byte `source`, but for the pages `skip` names (1 is the first)
/// and the page of SQLite's lock bytes ([`LOCK_BYTE`]), which is neither read nor written,
/// writing only the pages that differ (the database's page size, 4096 bytes for a file that is
/// not a database) and at most what `allowance` leaves, and its length set to the source's;
/// answers the bytes written.
fn mirror(
    source: &Path,
    to: &mut std::fs::File,
    skip: &std::collections::BTreeMap<u32, u64>,
    allowance: &Allowance,
) -> std::io::Result<u64> {
    mirror_past(source, to, skip, allowance, LOCK_BYTE)
}

/// [`mirror`], with SQLite's lock bytes at `lock_byte` (a multiple of the page size).
fn mirror_past(
    source: &Path,
    to: &mut std::fs::File,
    skip: &std::collections::BTreeMap<u32, u64>,
    allowance: &Allowance,
    lock_byte: u64,
) -> std::io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    let mut from = std::fs::File::open(source)?;
    let page = {
        let mut head = [0u8; 100];
        let got = read_full(&mut from, &mut head)?;
        from.seek(SeekFrom::Start(0))?;
        db_page_size(&head[..got]).unwrap_or(4096)
    };
    let lock_page = lock_byte / page as u64 + 1;
    let had = to.metadata()?.len();
    let mut theirs = vec![0u8; page];
    let (mut at, mut written, mut number) = (0u64, 0u64, 0u32);
    loop {
        if u64::from(number) + 1 == lock_page {
            // Stepped over, its bytes in the copy left as they are.
            number += 1;
            let len = from.metadata()?.len();
            if len <= at {
                break;
            }
            let got = (len - at).min(page as u64);
            at += got;
            from.seek(SeekFrom::Start(at))?;
            if got < page as u64 {
                break;
            }
            continue;
        }
        let got = read_full(&mut from, &mut theirs)?;
        if got == 0 {
            break;
        }
        number += 1;
        if !skip.contains_key(&number) {
            written += write_if_differs(to, at, &theirs[..got], had, allowance)?;
        }
        at += got as u64;
        if got < page {
            break;
        }
    }
    if had != at && !allowance.dry {
        allowance.writing()?;
        to.set_len(at)?;
    }
    Ok(written)
}

/// What a copy writes at a time: the 4 KB a volume's cluster holds, so a change to a few bytes of
/// a 32 KB page (Firefox's) writes one block of it, not the page.
const BLOCK: usize = 4096;

/// `bytes` (a page) written at `at` in `to` (whose length was `had`), block by block
/// ([`BLOCK`]), each block only where it is not there already and only while `allowance` has
/// room for it; answers the bytes written.
fn write_if_differs(
    to: &mut std::fs::File,
    at: u64,
    bytes: &[u8],
    had: u64,
    allowance: &Allowance,
) -> std::io::Result<u64> {
    use std::io::{Seek, SeekFrom, Write};
    let mut ours = vec![0u8; bytes.len()];
    let held = if at < had {
        to.seek(SeekFrom::Start(at))?;
        read_full(to, &mut ours)?
    } else {
        0
    };
    let mut written = 0;
    for (n, theirs) in bytes.chunks(BLOCK).enumerate() {
        let from = n * BLOCK;
        let there = from + theirs.len() <= held && ours[from..from + theirs.len()] == *theirs;
        if !there {
            allowance.take(theirs.len() as u64)?;
            if allowance.dry {
                written += theirs.len() as u64;
                continue;
            }
            allowance.writing()?;
            to.seek(SeekFrom::Start(at + from as u64))?;
            to.write_all(theirs)?;
            written += theirs.len() as u64;
        }
    }
    Ok(written)
}

/// Reads until `buf` is full or the file ends; answers how much was read.
fn read_full(file: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read;
    let mut got = 0;
    while got < buf.len() {
        match file.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(got)
}

/// A SQLite database's page size, from the first bytes of its file; `None` when they are not
/// a database's.
fn db_page_size(head: &[u8]) -> Option<usize> {
    if head.len() < 18 || &head[..16] != b"SQLite format 3\0" {
        return None;
    }
    match u16::from_be_bytes([head[16], head[17]]) {
        1 => Some(65_536),
        size if size >= 512 && size.is_power_of_two() => Some(size as usize),
        _ => None,
    }
}

/// Whether `source` has a rollback journal holding a transaction in flight (Chromium keeps its
/// history with one): its database may then hold pages of a transaction not committed yet.
fn journal_in_flight(source: &Path) -> bool {
    const MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
    let Ok(mut journal) = std::fs::File::open(with_suffix(source, "-journal")) else {
        return false;
    };
    let mut head = [0u8; 8];
    read_full(&mut journal, &mut head).is_ok_and(|got| got == 8 && head == MAGIC)
}

/// How far a copy follows its source's log: the log's header, the end of the last committed
/// frame folded in, and SQLite's running checksums at that end.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LogAt {
    header: [u8; 32],
    end: u64,
    sums: (u32, u32),
}

impl LogAt {
    /// The start of the log whose header is `header`: its first frame, the checksums its header
    /// ends with.
    fn start(header: &[u8; 32]) -> LogAt {
        let word = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().expect("four"));
        LogAt {
            header: *header,
            end: 32,
            sums: (word(24), word(28)),
        }
    }

    fn page_size(&self) -> usize {
        u32::from_be_bytes(self.header[8..12].try_into().expect("four bytes")) as usize
    }

    /// Whether the log's checksums read its words big-endian (the header's magic says).
    fn big_endian(&self) -> bool {
        self.header[3] & 1 == 1
    }
}

/// The 32-byte header of the write-ahead log at `path`, when it holds a valid one (SQLite's
/// magic, version 3007000, a page size SQLite uses, and the header's own checksum agreeing);
/// `None` for no log, an empty one or anything else.
fn log_header(path: &Path) -> Option<[u8; 32]> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 32];
    if read_full(&mut file, &mut header).ok()? != 32 {
        return None;
    }
    let word = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().expect("four bytes"));
    let magic = word(0);
    let page = word(8);
    let valid = (magic == 0x377f_0682 || magic == 0x377f_0683)
        && word(4) == 3_007_000
        && (512..=65_536).contains(&page)
        && page.is_power_of_two()
        && wal_checksum(magic & 1 == 1, (0, 0), &header[..24]) == (word(24), word(28));
    valid.then_some(header)
}

/// SQLite's write-ahead log checksum of `data` (a multiple of 8 bytes) continued from `sums`:
/// two 32-bit sums over pairs of words, read big-endian or little-endian as the log's magic
/// says (`walChecksumBytes`).
fn wal_checksum(big_endian: bool, (mut first, mut second): (u32, u32), data: &[u8]) -> (u32, u32) {
    let word = |bytes: &[u8]| {
        let bytes: [u8; 4] = bytes.try_into().expect("four bytes");
        if big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        }
    };
    for pair in data.chunks_exact(8) {
        first = first.wrapping_add(word(&pair[..4])).wrapping_add(second);
        second = second.wrapping_add(word(&pair[4..])).wrapping_add(first);
    }
    (first, second)
}

/// What a log committed after a point: where in the log the newest frame of each page is (by
/// page number, 1 the first), the database's length in pages after the last commit, and how
/// far that is.
#[derive(Debug)]
struct Committed {
    pages: std::collections::BTreeMap<u32, u64>,
    size: Option<u32>,
    end: LogAt,
}

/// The frames of `log` after `at`, through the last frame that commits a transaction: each
/// frame is taken only when its salts are the header's and its checksums continue the log's,
/// as SQLite's recovery takes them, so a frame half written, of a log started over since, or
/// of a transaction not yet committed is never taken. Only where each page's newest frame is
/// is kept, not the pages.
fn frames(log: &Path, at: &LogAt) -> std::io::Result<Committed> {
    use std::io::{Seek, SeekFrom};
    let bad = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string());
    let mut from = std::fs::File::open(log)?;
    let mut header = [0u8; 32];
    if read_full(&mut from, &mut header)? != 32 || header != at.header {
        return Err(bad("the log started over"));
    }
    if from.metadata()?.len() < at.end {
        return Err(bad("the log is shorter than what was taken"));
    }
    from.seek(SeekFrom::Start(at.end))?;
    let big = at.big_endian();
    let mut frame = vec![0u8; 24 + at.page_size()];
    let (mut sums, mut end) = (at.sums, at.end);
    // The frames of the transaction being read, taken only once it commits.
    let mut pending: Vec<(u32, u64)> = Vec::new();
    let mut committed = Committed {
        pages: std::collections::BTreeMap::new(),
        size: None,
        end: at.clone(),
    };
    loop {
        if read_full(&mut from, &mut frame)? != frame.len() {
            break;
        }
        let word = |at: usize| u32::from_be_bytes(frame[at..at + 4].try_into().expect("four"));
        if frame[8..16] != at.header[16..24] || word(0) == 0 {
            break;
        }
        let next = wal_checksum(big, wal_checksum(big, sums, &frame[..8]), &frame[24..]);
        if next != (word(16), word(20)) {
            break;
        }
        pending.push((word(0), end));
        sums = next;
        end += frame.len() as u64;
        if word(4) != 0 {
            committed.pages.extend(pending.drain(..));
            committed.size = Some(word(4));
            committed.end = LogAt {
                header: at.header,
                end,
                sums,
            };
        }
    }
    Ok(committed)
}

/// The newest committed version of each page `committed` names, read from `log`, written into
/// the copy `to` where it differs, and the copy grown to the database's length after the last
/// commit when it is shorter; answers the bytes written.
///
/// Never cut to that length: a browser keeps its database file longer than its pages (Firefox
/// grows `places.sqlite` in chunks: a 5 MB file holding 59 pages of 32 KB, measured here), and
/// a copy cut to the pages would have the file's slack written back at every comparison with
/// it. Pages past the database's own length are read by nothing. At most what `allowance` leaves
/// is written.
fn fold(
    log: &Path,
    to: &mut std::fs::File,
    committed: &Committed,
    allowance: &Allowance,
) -> std::io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    let page = committed.end.page_size();
    let mut from = std::fs::File::open(log)?;
    let had = to.metadata()?.len();
    let mut bytes = vec![0u8; page];
    let mut written = 0;
    for (number, at) in &committed.pages {
        from.seek(SeekFrom::Start(at + 24))?;
        if read_full(&mut from, &mut bytes)? != page {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "a frame the log held is gone",
            ));
        }
        written += write_if_differs(
            to,
            u64::from(number - 1) * page as u64,
            &bytes,
            had,
            allowance,
        )?;
    }
    if let Some(size) = committed.size {
        let len = u64::from(size) * page as u64;
        if to.metadata()?.len() < len && !allowance.dry {
            allowance.writing()?;
            to.set_len(len)?;
        }
    }
    Ok(written)
}

/// What a source database file was: its length and its write time.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    len: u64,
    written: Option<SystemTime>,
}

impl Seen {
    fn of(path: &Path) -> Option<Seen> {
        let meta = std::fs::metadata(path).ok()?;
        meta.is_file().then(|| Seen {
            len: meta.len(),
            written: meta.modified().ok(),
        })
    }

    /// Length and write time in 100 ns ticks since 1601 (0 when unknown).
    fn line(&self) -> String {
        format!("{} {}", self.len, ticks(self.written))
    }

    fn parse(mut parts: std::str::SplitWhitespace) -> Option<Seen> {
        let len = parts.next()?.parse().ok()?;
        let written = from_ticks(parts.next()?.parse().ok()?);
        Some(Seen { len, written })
    }
}

/// A time in 100 ns ticks since 1601, as Windows keeps it (0 when unknown).
fn ticks(time: Option<SystemTime>) -> u128 {
    time.map_or(0, |time| {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos() / 100 + 116_444_736_000_000_000)
    })
}

/// [`ticks`] read back.
fn from_ticks(ticks: u128) -> Option<SystemTime> {
    ticks
        .checked_sub(116_444_736_000_000_000)
        .filter(|_| ticks != 0)
        .map(|since| SystemTime::UNIX_EPOCH + Duration::from_nanos((since * 100) as u64))
}

/// What a copy was made from and how far it follows: kept beside the copy as `<copy>.made`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Made {
    /// The source's database when the copy's pages were last compared with it.
    db: Seen,
    /// When this PC first saw the database as `db` holds it, by this PC's clock.
    seen: SystemTime,
    /// When the making began its last comparison with the database, by this PC's clock.
    compared: SystemTime,
    /// How far the copy follows the source's log; `None` when the source had no log.
    log: Option<LogAt>,
    /// The copy's database length then, which nothing but a making changes.
    copy_len: u64,
    /// The copy, made again whole, still could not be read: the source cannot be.
    failed: bool,
}

/// The first line of a `.made` file of this layout; any other is not this layout's.
const MADE_LAYOUT: &str = "flashrail-copy 5";

impl Made {
    fn path(copy: &Path) -> PathBuf {
        with_suffix(copy, ".made")
    }

    fn read(copy: &Path) -> Option<Made> {
        let text = std::fs::read_to_string(Self::path(copy)).ok()?;
        let mut lines = text.lines();
        if lines.next()? != MADE_LAYOUT {
            return None;
        }
        let mut field = |name: &str| {
            let line = lines.next()?;
            let mut parts = line.split_whitespace();
            (parts.next()? == name).then_some(parts)
        };
        let db = Seen::parse(field("db")?)?;
        let seen = from_ticks(field("seen")?.next()?.parse().ok()?)?;
        let compared = from_ticks(field("compared")?.next()?.parse().ok()?)?;
        let mut log = field("log")?;
        let log = match log.next()? {
            "-" => None,
            hex => {
                let mut header = [0u8; 32];
                if hex.len() != 64 {
                    return None;
                }
                for (at, byte) in header.iter_mut().enumerate() {
                    *byte = u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok()?;
                }
                Some(LogAt {
                    header,
                    end: log.next()?.parse().ok()?,
                    sums: (log.next()?.parse().ok()?, log.next()?.parse().ok()?),
                })
            }
        };
        let copy_len = field("copy")?.next()?.parse().ok()?;
        let failed = field("failed")?.next()? == "1";
        Some(Made {
            db,
            seen,
            compared,
            log,
            copy_len,
            failed,
        })
    }

    /// Written to `<copy>.made.part`, flushed to the disk, and renamed over `<copy>.made`, so
    /// the record is either the one before or this one, whole, after a power loss too.
    fn write(&self, copy: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let log = self.log.as_ref().map_or_else(
            || "-".to_string(),
            |at| {
                let header: String = at.header.iter().map(|byte| format!("{byte:02x}")).collect();
                format!("{header} {} {} {}", at.end, at.sums.0, at.sums.1)
            },
        );
        let text = format!(
            "{MADE_LAYOUT}\ndb {}\nseen {}\ncompared {}\nlog {log}\ncopy {}\nfailed {}\n",
            self.db.line(),
            ticks(Some(self.seen)),
            ticks(Some(self.compared)),
            self.copy_len,
            u8::from(self.failed)
        );
        let part = with_suffix(copy, ".made.part");
        let mut file = std::fs::File::create(&part)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        step("record flushed");
        drop(file);
        std::fs::rename(&part, Self::path(copy))?;
        step("record in place");
        Ok(())
    }

    /// Whether the making's last comparison began more than [`TICK_AT_MOST`] after this PC first
    /// saw the database as it is: its last write came before that, so any write since has a write
    /// time of its own, on any volume. Both times are this PC's, never the volume's against this
    /// PC's (CB1B m4: a share whose clock runs behind would make every gap look settled).
    fn settled_before(&self) -> bool {
        self.compared
            .duration_since(self.seen)
            .is_ok_and(|gap| gap > TICK_AT_MOST)
    }

    /// Whether the copy is still as this record left it: its database the length it was made
    /// at, and no log but an empty one (what a read of it leaves).
    fn fits(&self, copy: &Path) -> bool {
        let len = |path: &Path| std::fs::metadata(path).map(|meta| meta.len());
        len(copy).is_ok_and(|len| len == self.copy_len)
            && len(&with_suffix(copy, "-wal")).map_or(true, |len| len == 0)
    }

    fn forget(copy: &Path) {
        let _ = std::fs::remove_file(Self::path(copy));
    }

    /// The record made void, on the disk, before a making's first write (CB1B M3): emptied and
    /// flushed through its own handle, so no new block of the copy reaches the disk while the old
    /// record could still vouch for it after a power loss (a plain delete is metadata NTFS
    /// commits lazily, maybe after the blocks). An empty record reads as none. No record is
    /// nothing to void.
    fn void(copy: &Path) -> std::io::Result<()> {
        let file = match std::fs::File::options().write(true).open(Self::path(copy)) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        file.set_len(0)?;
        file.sync_all()?;
        step("record voided");
        Ok(())
    }

    /// Notes that the copy, made again whole, still could not be read.
    fn failed(copy: &Path) {
        if let Some(made) = Made::read(copy) {
            let _ = Made {
                failed: true,
                ..made
            }
            .write(copy);
        }
    }
}

/// The copy counted as made now, so it is fresh for another [`STALE_AFTER`].
fn stamp(copy: &Path) {
    let _ = std::fs::File::options()
        .write(true)
        .open(copy)
        .and_then(|file| file.set_modified(SystemTime::now()));
}

/// `places.sqlite` becomes `places.sqlite-wal`, which is a suffix on the whole
/// name rather than a change of extension.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn fresh_enough(copy: &Path, stale_after: Duration) -> bool {
    let Ok(modified) = std::fs::metadata(copy).and_then(|meta| meta.modified()) else {
        return false;
    };

    SystemTime::now()
        .duration_since(modified)
        .map(|age| age < stale_after)
        .unwrap_or(false)
}

/// Enough of a path to tell two files apart, short enough to be a file name.
///
/// FNV-1a, so there is no dependency and nothing allocated to produce it. It
/// names a temporary file and guards nothing, so it does not need to be a
/// cryptographic hash and should not pretend to be one.
fn short_hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;

    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    format!("{hash:016x}")
}

/// The most rows read out of one file for one query.
///
/// Wide enough that the right answer is in it, narrow enough that a query
/// against a 31 MB file stays cheap. What comes back is ordered by how often
/// the page was visited, so the cut falls on pages somebody has been to once.
const CANDIDATES: usize = 200;

/// Escapes what SQL's `LIKE` treats as a pattern.
///
/// Without this, typing `%` matches the entire history and typing `_` matches
/// any character, which reads as the search being broken rather than as
/// punctuation meaning something.
fn like(query: &str) -> String {
    let mut out = String::with_capacity(query.len() + 2);
    out.push('%');

    for ch in query.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }

    out.push('%');
    out
}

/// The most words of a query the database's filter asks about; the matcher reads them all.
const WORDS_ASKED: usize = 8;

/// The database's coarse filters for `query`, each a list of `LIKE` patterns every one of which
/// the title or the address must hold, the matcher ([`answers`]) deciding after: each word as
/// it was typed, then each word's letters in order with anything between them, which reaches a
/// title with a letter the person skipped (D217 d). The second only when it differs.
fn filters(query: &str) -> Vec<Vec<String>> {
    let words: Vec<&str> = query.split_whitespace().take(WORDS_ASKED).collect();
    let typed: Vec<String> = words.iter().map(|word| like(word)).collect();
    let spread: Vec<String> = words
        .iter()
        .map(|word| {
            let mut out = String::from("%");
            for ch in word.chars() {
                if matches!(ch, '%' | '_' | '\\') {
                    out.push('\\');
                }
                out.push(ch);
                out.push('%');
            }
            out
        })
        .collect();
    if spread == typed {
        vec![typed]
    } else {
        vec![typed, spread]
    }
}

/// The `WHERE` condition for `count` patterns over the columns `title` and `url`: the pattern
/// `?n` in one of them, for every `n`.
fn holding(title: &str, url: &str, count: usize) -> String {
    (1..=count)
        .map(|n| format!("({title} LIKE ?{n} ESCAPE '\\' OR {url} LIKE ?{n} ESCAPE '\\')"))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// Opens a copy for reading. The copy is one database file in write-ahead mode (its header
/// says so, as the browser's does) with no frames of its own ([`Held`]): exclusive locking mode
/// keeps SQLite's index of the empty log in memory rather than in a `-shm` file, no checkpoint
/// runs when it closes, and `query_only` refuses any statement that would write, so a read
/// leaves the copy byte for byte as it was, and at most an empty `-wal` beside it. Only one
/// read of a copy runs at a time (its lock), which is what exclusive mode asks.
///
/// Not a read-only connection: SQLite answers a read-only one in exclusive mode on a database
/// in write-ahead mode "disk I/O error" (measured 2026-11-24, SQLite 3.53.2 as bundled).
fn open(path: &Path) -> rusqlite::Result<rusqlite::Connection> {
    use rusqlite::OpenFlags;
    let db = rusqlite::Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )?;
    // A locked or half-copied file should give up rather than hold the query.
    db.busy_timeout(Duration::from_millis(250))?;
    db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    db.pragma_update(None, "query_only", true)?;
    Ok(db)
}

fn rows(
    db: &rusqlite::Connection,
    sql: &str,
    patterns: &[String],
    browser: &str,
    icon: Option<&str>,
    bookmark: bool,
) -> rusqlite::Result<Vec<Hit>> {
    let mut statement = db.prepare(sql)?;
    // The patterns are `?1` to `?n`, the limit `?n+1`.
    let values = patterns
        .iter()
        .map(|pattern| rusqlite::types::Value::Text(pattern.clone()))
        .chain(std::iter::once(rusqlite::types::Value::Integer(
            CANDIDATES as i64,
        )));
    let found = statement.query_map(rusqlite::params_from_iter(values), |row| {
        Ok(Hit {
            url: row.get::<_, String>(0)?,
            // A page can be stored with no title, and its address is a better
            // label than an empty row.
            title: row
                .get::<_, Option<String>>(1)?
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| row.get::<_, String>(0).unwrap_or_default()),
            visits: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
            browser: browser.to_string(),
            bookmark,
            icon: icon.map(str::to_string),
        })
    })?;
    // An error on any row (a damaged page met half way) is the copy's, not an empty answer.
    found.collect()
}

/// Chromium keeps its bookmarks as a JSON tree rather than in the database.
fn chromium_bookmarks(path: &Path, query: &str, browser: &str, icon: Option<&str>) -> Vec<Hit> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };

    let mut out = Vec::new();

    // `roots` holds the bar, the other-bookmarks folder and the synced one,
    // each an ordinary node, so all three are walked the same way.
    if let Some(roots) = root.get("roots").and_then(|r| r.as_object()) {
        for node in roots.values() {
            walk_bookmarks(node, query, browser, icon, &mut out);
        }
    }

    out
}

fn walk_bookmarks(
    node: &serde_json::Value,
    query: &str,
    browser: &str,
    icon: Option<&str>,
    out: &mut Vec<Hit>,
) {
    if out.len() >= CANDIDATES {
        return;
    }

    match node.get("type").and_then(|t| t.as_str()) {
        Some("url") => {
            let title = node
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or_default();
            let url = node.get("url").and_then(|u| u.as_str()).unwrap_or_default();

            if url.is_empty() {
                return;
            }

            if answers(query, title, url).is_some() {
                out.push(Hit {
                    title: if title.is_empty() {
                        url.to_string()
                    } else {
                        title.to_string()
                    },
                    url: url.to_string(),
                    browser: browser.to_string(),
                    bookmark: true,
                    visits: 0,
                    icon: icon.map(str::to_string),
                });
            }
        }
        Some("folder") => {
            if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
                for child in children {
                    walk_bookmarks(child, query, browser, icon, out);
                }
            }
        }
        _ => {}
    }
}

/// Everything one profile knows that matches, its copy made within what `copies` leaves.
fn from_profile(
    profile: &Profile,
    query: &str,
    want: Want,
    scratch: &Path,
    copies: &CopyBudget,
) -> Vec<Hit> {
    let filters = filters(query);
    let icon = profile
        .program
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let icon = icon.as_deref();
    let mut out = Vec::new();

    match profile.family {
        Family::Chromium => {
            if want.history {
                let held = profile
                    .history
                    .as_ref()
                    .and_then(|p| Held::of(p, scratch))
                    .filter(|held| held.fresh(STALE_AFTER, copies).is_some());
                if let Some(held) = held {
                    out.extend(
                        held.asked(copies, |db| {
                            let mut found = Vec::new();
                            for patterns in &filters {
                                let sql = format!(
                                    "SELECT url, title, visit_count FROM urls WHERE {} \
                                     ORDER BY visit_count DESC LIMIT ?{}",
                                    holding("title", "url", patterns.len()),
                                    patterns.len() + 1
                                );
                                found.extend(rows(
                                    db,
                                    &sql,
                                    patterns,
                                    &profile.browser,
                                    icon,
                                    false,
                                )?);
                            }
                            Ok(found)
                        })
                        .unwrap_or_default(),
                    );
                }
            }

            if want.bookmarks {
                if let Some(path) = profile.bookmarks.as_ref() {
                    // Small, rewritten whole, and not held open, so it is read
                    // where it lies rather than copied.
                    out.extend(chromium_bookmarks(path, query, &profile.browser, icon));
                }
            }
        }

        Family::Firefox => {
            let Some(held) = profile
                .history
                .as_ref()
                .and_then(|p| Held::of(p, scratch))
                .filter(|held| held.fresh(STALE_AFTER, copies).is_some())
            else {
                return out;
            };
            let found = held.asked(copies, |db| {
                let mut found = Vec::new();
                for patterns in &filters {
                    let limit = patterns.len() + 1;
                    if want.bookmarks {
                        let sql = format!(
                            "SELECT p.url, COALESCE(b.title, p.title), p.visit_count \
                             FROM moz_bookmarks b JOIN moz_places p ON b.fk = p.id \
                             WHERE b.type = 1 AND {} ORDER BY p.visit_count DESC LIMIT ?{limit}",
                            holding("b.title", "p.url", patterns.len())
                        );
                        found.extend(rows(db, &sql, patterns, &profile.browser, icon, true)?);
                    }
                    if want.history {
                        // `hidden` marks redirects and framed pages, which are visits
                        // nobody made on purpose and would not recognise in a list.
                        let sql = format!(
                            "SELECT url, title, visit_count FROM moz_places \
                             WHERE hidden = 0 AND {} ORDER BY visit_count DESC LIMIT ?{limit}",
                            holding("title", "url", patterns.len())
                        );
                        found.extend(rows(db, &sql, patterns, &profile.browser, icon, false)?);
                    }
                }
                Ok(found)
            });
            out.extend(found.unwrap_or_default());
        }
    }

    // A page both filters reached is one page.
    let mut seen = std::collections::HashSet::new();
    out.retain(|hit| seen.insert((hit.url.clone(), hit.bookmark)));
    out
}

/// Merges duplicates and puts the best first.
///
/// The same page is commonly in history several times over and bookmarked as
/// well, and in more than one browser. Collapsing on the address means one row
/// per page; keeping the bookmark when there is one means the row says it is
/// saved, which is the more useful of the two things to know.
pub fn rank(hits: Vec<Hit>, query: &str, limit: usize) -> Vec<Hit> {
    // A page the matcher does not take is not shown: the database's coarse filter reaches every
    // page a skipped letter could, and more.
    let mut hits: Vec<(Answer, Hit)> = hits
        .into_iter()
        .filter_map(|hit| answers(query, &hit.title, &hit.url).map(|answer| (answer, hit)))
        .collect();

    // By how well it matched; then, saving a page being a deliberate act and visiting one not,
    // a bookmark above history of the same strength without outranking a better match; then
    // the visits, then the shorter title.
    hits.sort_by(|(a_answer, a), (b_answer, b)| {
        a_answer
            .rank
            .cmp(&b_answer.rank)
            .then_with(|| b.bookmark.cmp(&a.bookmark))
            .then_with(|| b.visits.cmp(&a.visits))
            .then_with(|| a.title.len().cmp(&b.title.len()))
    });

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(limit.min(hits.len()));

    for (_, hit) in hits {
        if out.len() >= limit {
            break;
        }
        if seen.insert(hit.url.clone()) {
            out.push(hit);
        }
    }

    out
}

/// How a tab or a remembered page answers what was typed (D217 d), the same for both so the two
/// sort by relevance together: through the index's own matcher
/// ([`crate::registry::match_name`]: the title exact, a word of it, its initials, a near
/// subsequence, so a skipped letter still matches), on the title and on the address; a query
/// of several words that matches neither whole matches when each word matches one of them, in
/// any order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// How well, best first: the matcher's class, then the title before the address.
    pub rank: (crate::registry::MatchClass, bool),
    /// The title's characters matched, as indices.
    pub title: Vec<usize>,
    /// The address's characters matched, as indices.
    pub address: Vec<usize>,
}

/// How `title` and `address` answer `query` ([`Answer`]); `None` when they do not.
pub fn answers(query: &str, title: &str, address: &str) -> Option<Answer> {
    use crate::registry::match_name;
    let lowered = |text: &str| -> Vec<char> { text.to_lowercase().chars().collect() };
    let needle = lowered(query.trim());
    if needle.is_empty() {
        return None;
    }
    let on_address = |needle: &[char]| {
        (!address.is_empty())
            .then(|| match_name(needle, address))
            .flatten()
    };
    let on_title = match_name(&needle, title);
    let in_address = on_address(&needle);
    if on_title.is_some() || in_address.is_some() {
        let rank = match (&on_title, &in_address) {
            (Some((by_title, _)), Some((by_address, _))) if by_address < by_title => {
                (*by_address, true)
            }
            (Some((by_title, _)), _) => (*by_title, false),
            (None, Some((by_address, _))) => (*by_address, true),
            (None, None) => unreachable!("one of them matched"),
        };
        return Some(Answer {
            rank,
            title: on_title.map(|(_, at)| at).unwrap_or_default(),
            address: in_address.map(|(_, at)| at).unwrap_or_default(),
        });
    }
    let words: Vec<Vec<char>> = query.split_whitespace().map(lowered).collect();
    if words.len() < 2 {
        return None;
    }
    let mut answer = Answer {
        rank: (crate::registry::MatchClass::ExactTitle, false),
        title: Vec::new(),
        address: Vec::new(),
    };
    for word in &words {
        let on_title = match_name(word, title);
        let in_address = on_address(word);
        let class = match (&on_title, &in_address) {
            (Some((a, _)), Some((b, _))) => (*a).min(*b),
            (Some((a, _)), None) | (None, Some((a, _))) => *a,
            (None, None) => return None,
        };
        // As good as its worst word, and below a match of the whole query of that class.
        answer.rank = answer.rank.max((class, true));
        answer.title.extend(on_title.map(|(_, at)| at).unwrap_or_default());
        answer
            .address
            .extend(in_address.map(|(_, at)| at).unwrap_or_default());
    }
    for marks in [&mut answer.title, &mut answer.address] {
        marks.sort_unstable();
        marks.dedup();
    }
    Some(answer)
}

#[cfg(test)]
fn host_of(url: &str) -> &str {
    url.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or("")
        .trim_start_matches("www.")
}

/// Searches every profile of every browser that is present, each copy made within what
/// `copies` leaves for the day.
pub fn search(
    query: &str,
    limit: usize,
    want: Want,
    scratch: &Path,
    copies: &CopyBudget,
) -> Vec<Hit> {
    if query.trim().is_empty() || (!want.history && !want.bookmarks) {
        return Vec::new();
    }

    let found = profiles();

    /*
     * Copies belonging to profiles that no longer exist are deleted here.
     *
     * On every search rather than on a timer, and with no "not more than once
     * an hour" to remember. It is a directory listing of a handful of files,
     * it only runs behind the debounce that already holds this whole search
     * back, and the throttle it replaces was a static mutable of exactly the
     * kind rule 2 forbids. Cheaper to do than to remember not to do.
     */
    sweep(scratch, &copies_for(&found, scratch), KEEP_ORPHANS_FOR);

    let mut hits = Vec::new();
    for profile in &found {
        hits.extend(from_profile(profile, query, want, scratch, copies));
    }

    rank(hits, query, limit)
}

/// Whether `browser`'s regular history holds one of `forms`, read from the copy the page
/// search keeps in `scratch` (made as that search makes it, at most [`STALE_AFTER`] old):
/// Chromium's `urls`, Firefox's `moz_places` less what it hides. Any profile of the browser
/// counts.
///
/// **A miss is asked again of a fresh copy** when the copy is older than `since` (the summon
/// the question belongs to): the tab in front is usually the page opened last, which a copy
/// taken before it cannot hold. A profile's copy is renewed so at most once a
/// [`RENEW_AT_MOST`], renewals write at most [`RENEW_BYTES_A_DAY`] in any day, and every copy
/// together at most [`COPY_BYTES_A_DAY`] (`copies` keeps all three), so a run of misses copies
/// nothing more.
pub fn visited(
    browser: &str,
    forms: &[String],
    scratch: &Path,
    since: SystemTime,
    copies: &CopyBudget,
) -> bool {
    visited_in(&profiles(), browser, forms, scratch, since, copies)
}

/// [`visited`] over `profiles`.
pub fn visited_in(
    profiles: &[Profile],
    browser: &str,
    forms: &[String],
    scratch: &Path,
    since: SystemTime,
    copies: &CopyBudget,
) -> bool {
    profiles
        .iter()
        .filter(|profile| profile.browser == browser)
        .any(|profile| {
            let Some(source) = profile.history.as_ref() else {
                return false;
            };
            let Some(held) = Held::of(source, scratch) else {
                return false;
            };
            if held.fresh(STALE_AFTER, copies).is_none() {
                return false;
            }
            if held.holds(profile.family, forms, copies) {
                return true;
            }
            let older = std::fs::metadata(&held.copy)
                .and_then(|meta| meta.modified())
                .is_ok_and(|made| made < since);
            older
                && copies
                    .renew(held.folder(), source, |allowance| {
                        held.fresh_within(Duration::ZERO, allowance)
                    })
                    .flatten()
                    .is_some()
                && held.holds(profile.family, forms, copies)
        })
}

/// How often one profile's history copy may be made again for a tab's address: once a minute.
pub const RENEW_AT_MOST: Duration = Duration::from_secs(60);

/// How many bytes renewals may write in any 24 hours, every profile's together (D231 a), inside
/// [`COPY_BYTES_A_DAY`]. Once it is spent, a profile's copy is made again only at the page
/// search's pace ([`STALE_AFTER`]) until the oldest of those bytes are a day old.
pub const RENEW_BYTES_A_DAY: u64 = 60_000_000;

/// How many bytes every history copy may write in any 24 hours (D233): renewals, page-search
/// copies and first copies, every profile's together. Past it no copy is made until the window
/// gives bytes back, and answers come from the copy already on disk: a day of browsing nonstop
/// costs freshness, never bytes.
pub const COPY_BYTES_A_DAY: u64 = 80_000_000;

/// The window [`COPY_BYTES_A_DAY`] and [`RENEW_BYTES_A_DAY`] count over.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The bytes every history copy in a folder wrote in the last day, kept on the disk beside the
/// copies ([`LEDGER`]) so a restart, a relaunch after a crash and a second Flashrail sharing the
/// folder spend one budget (CB1B M1); and, in memory, when each profile's copy was last made again
/// for a tab's address, by its source.
///
/// **A making reserves before it writes**: the ledger records the allowance it is given, under a
/// lock every process takes ([`LEDGER`]`.lock`), flushed before the making begins, and is settled
/// to the bytes it wrote once it ends; a making killed part way leaves its reservation counted.
/// Every making runs under that lock, one at a time, so two never spend the same bytes; a making
/// writes only the blocks that changed, 20 ms here. What is left below one block ([`BLOCK`]) is
/// spent: no making can write less (CB1B C1). Held by the core; one ledger line per making that
/// wrote anything in the day (a renewal at most once a minute a profile, a page-search making at
/// most once in five).
pub struct CopyBudget {
    kept: std::sync::Mutex<Kept>,
    /// Every copy's bytes in a window.
    total: u64,
    /// Renewals' bytes in a window, inside `total`.
    renewals: u64,
    window: Duration,
    at_most: Duration,
    /// The cases that are not about the budget keep no ledger.
    on_disk: bool,
}

#[derive(Default)]
struct Kept {
    last: std::collections::HashMap<PathBuf, std::time::Instant>,
    /// How far a case has moved the clock on; zero outside the cases.
    ahead: Duration,
    /// Makings this process has reserved, for each one's name in the ledger.
    made: u64,
}

/// The ledger of a folder's copies: one line a making, `<name> <ms since 1970> <bytes> <r|c>`
/// (a renewal, or any other copy), written whole through `.part`, flushed and renamed.
const LEDGER: &str = "copies.ledger";

/// One making in a ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    name: String,
    /// When it was reserved, or when it ended once settled.
    at: SystemTime,
    bytes: u64,
    renewal: bool,
}

/// The makings `into`'s ledger holds within `window` of `now`: an entry dated after `now` (the
/// clock set back) as `now`; a line that does not read, none.
fn ledger(into: &Path, now: SystemTime, window: Duration) -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(into.join(LEDGER)) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next()?.to_string();
            let ms: u64 = parts.next()?.parse().ok()?;
            let bytes = parts.next()?.parse().ok()?;
            let renewal = match parts.next()? {
                "r" => true,
                "c" => false,
                _ => return None,
            };
            let at = (SystemTime::UNIX_EPOCH + Duration::from_millis(ms)).min(now);
            Some(Entry {
                name,
                at,
                bytes,
                renewal,
            })
        })
        .filter(|entry| now.duration_since(entry.at).is_ok_and(|age| age < window))
        .collect()
}

/// `entries` written as `into`'s ledger, whole, flushed before it replaces the one before.
fn write_ledger(into: &Path, entries: &[Entry]) -> std::io::Result<()> {
    use std::io::Write;
    let text: String = entries
        .iter()
        .map(|entry| {
            let ms = entry
                .at
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |since| since.as_millis());
            let kind = if entry.renewal { "r" } else { "c" };
            format!("{} {ms} {} {kind}\n", entry.name, entry.bytes)
        })
        .collect();
    let part = into.join(format!("{LEDGER}.part"));
    let mut file = std::fs::File::create(&part)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&part, into.join(LEDGER))
}

/// The lock on `into`'s ledger, which every process spending it takes, waited for
/// [`LOCK_WAIT`] at most; `None` when it was not had.
fn lock_ledger(into: &Path) -> Option<std::fs::File> {
    std::fs::create_dir_all(into).ok()?;
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(into.join(format!("{LEDGER}.lock")))
        .ok()?;
    let until = std::time::Instant::now() + LOCK_WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Some(lock),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    }
}

/// The bytes of `entries`, and renewals' part of them.
fn summed(entries: &[Entry]) -> (u64, u64) {
    entries.iter().fold((0u64, 0u64), |(every, renewed), entry| {
        (
            every.saturating_add(entry.bytes),
            if entry.renewal {
                renewed.saturating_add(entry.bytes)
            } else {
                renewed
            },
        )
    })
}

impl Default for CopyBudget {
    fn default() -> Self {
        Self::within(COPY_BYTES_A_DAY, RENEW_BYTES_A_DAY, DAY, RENEW_AT_MOST)
    }
}

impl CopyBudget {
    /// Every copy writing at most `total` bytes in any `window`, renewals at most `renewals` of
    /// them, each profile's renewal at most once an `at_most`.
    fn within(total: u64, renewals: u64, window: Duration, at_most: Duration) -> Self {
        Self {
            kept: std::sync::Mutex::default(),
            total,
            renewals,
            window,
            at_most,
            on_disk: true,
        }
    }

    /// No bound and no ledger, for the cases that are not about the budget.
    #[cfg(test)]
    fn unbounded() -> Self {
        Self {
            on_disk: false,
            ..Self::within(u64::MAX, u64::MAX, DAY, Duration::ZERO)
        }
    }

    /// What `entries` leave every copy, and renewals (never more than every copy): below one
    /// block, nothing.
    fn left(&self, entries: &[Entry]) -> (u64, u64) {
        let (every, renewed) = summed(entries);
        let spent_below_a_block = |left: u64| if left < BLOCK as u64 { 0 } else { left };
        let total = self.total.saturating_sub(every);
        (
            spent_below_a_block(total),
            spent_below_a_block(self.renewals.saturating_sub(renewed).min(total)),
        )
    }

    /// `make` run with `left` reserved in `into`'s ledger first (its lock held by the caller),
    /// and the ledger settled to what it wrote after; with nothing when the reservation could not
    /// be written.
    fn reserved<T>(
        &self,
        into: &Path,
        kept: &mut Kept,
        left: u64,
        renewal: bool,
        make: impl FnOnce(&Allowance) -> T,
    ) -> T {
        if !self.on_disk {
            return make(&Allowance::of(left));
        }
        let now = SystemTime::now() + kept.ahead;
        kept.made += 1;
        let ms = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        let name = format!("{}-{ms}-{}", std::process::id(), kept.made);
        let mut entries = ledger(into, now, self.window);
        entries.push(Entry {
            name: name.clone(),
            at: now,
            bytes: left,
            renewal,
        });
        let reserved = left > 0 && write_ledger(into, &entries).is_ok();
        let allowance = Allowance::of(if reserved { left } else { 0 });
        let made = make(&allowance);
        if reserved {
            let ended = SystemTime::now() + kept.ahead;
            let mut entries = ledger(into, ended, self.window);
            entries.retain(|entry| entry.name != name);
            if allowance.used() > 0 {
                entries.push(Entry {
                    name,
                    at: ended,
                    bytes: allowance.used(),
                    renewal,
                });
            }
            // Not settled, the reservation stays counted: never fewer bytes than were written.
            let _ = write_ledger(into, &entries);
        }
        made
    }

    /// `make` run as a making of a copy in `into` for the page search, a first copy or a copy
    /// made again whole, given what the window leaves every copy: nothing once that is spent (or
    /// the ledger's lock was not had), so `make` writes nothing and answers from the copy already
    /// on disk. The bytes it wrote are counted whether or not it succeeded.
    fn spend<T>(&self, into: &Path, make: impl FnOnce(&Allowance) -> T) -> T {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        if !self.on_disk {
            return make(&Allowance::unbounded());
        }
        let Some(_lock) = lock_ledger(into) else {
            return make(&Allowance::of(0));
        };
        // Read once the lock is had: a making that held it settled after any time read before.
        let now = SystemTime::now() + kept.ahead;
        let (left, _) = self.left(&ledger(into, now, self.window));
        self.reserved(into, &mut kept, left, false, make)
    }

    /// `make` run as a renewal of `source`'s copy in `into`, given what the window leaves
    /// renewals, when one may run now: `None` when none may (one ran within the `at_most`, the
    /// window's bytes are spent, or the ledger's lock was not had). The bytes `make` wrote are
    /// counted whether or not it succeeded.
    fn renew(
        &self,
        into: &Path,
        source: &Path,
        make: impl FnOnce(&Allowance) -> Option<u64>,
    ) -> Option<Option<u64>> {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        let instant = std::time::Instant::now() + kept.ahead;
        if kept
            .last
            .get(source)
            .is_some_and(|at| instant.duration_since(*at) < self.at_most)
        {
            return None;
        }
        let _lock = if self.on_disk {
            Some(lock_ledger(into)?)
        } else {
            None
        };
        let now = SystemTime::now() + kept.ahead;
        let (_, left) = if self.on_disk {
            self.left(&ledger(into, now, self.window))
        } else {
            (u64::MAX, u64::MAX)
        };
        if left == 0 {
            return None;
        }
        kept.last.insert(source.to_path_buf(), instant);
        Some(self.reserved(into, &mut kept, left, true, make))
    }

    /// The bytes every copy in `into` wrote in the window, and renewals' part of them.
    #[cfg(test)]
    fn spent(&self, into: &Path) -> (u64, u64) {
        let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        summed(&ledger(into, SystemTime::now() + kept.ahead, self.window))
    }

    /// The clock moved on by `by`, for a case.
    #[cfg(test)]
    fn later(&self, by: Duration) {
        self.kept.lock().unwrap_or_else(|p| p.into_inner()).ahead += by;
    }
}

/// The host of an address in the form Firefox's `moz_places.rev_host` stores it (lower case,
/// reversed, with a trailing `.`), which its `moz_places_hostindex` indexes; `None` for an
/// address with no host.
fn rev_host(address: &str) -> Option<String> {
    let (_, rest) = address.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split(':').next()?.to_lowercase();
    (!host.is_empty()).then(|| format!("{}.", host.chars().rev().collect::<String>()))
}

/// Whether the history database at `copy` holds one of `forms` as a visited address, in one
/// statement. Chromium's `urls` is indexed by `url`; Firefox's `moz_places` is not (only by
/// `url_hash` and `rev_host`, among others), so its lookup narrows by `rev_host` first, through
/// its index, rather than scanning the table once per form.
fn holds(db: &rusqlite::Connection, family: Family, forms: &[String]) -> rusqlite::Result<bool> {
    let Some((sql, values)) = lookup(family, forms) else {
        return Ok(false);
    };
    db.prepare(&sql)?.exists(rusqlite::params_from_iter(values))
}

impl Held {
    /// [`holds`], asked of this copy ([`Held::asked`]); no when it cannot be read.
    fn holds(&self, family: Family, forms: &[String], copies: &CopyBudget) -> bool {
        if lookup(family, forms).is_none() {
            return false;
        }
        self.asked(copies, |db| holds(db, family, forms))
            .unwrap_or(false)
    }
}

/// The one statement [`holds`] asks, and its values; `None` when no form can be stored.
fn lookup(family: Family, forms: &[String]) -> Option<(String, Vec<String>)> {
    let marks = |count: usize| vec!["?"; count].join(", ");
    // A stored address always has a scheme, so a form with no `:` (the display form as the
    // field shows it) can equal none and is not asked.
    let asked: Vec<&String> = forms.iter().filter(|form| form.contains(':')).collect();
    if asked.is_empty() {
        return None;
    }
    let mut hosts: Vec<String> = asked.iter().filter_map(|form| rev_host(form)).collect();
    hosts.sort();
    hosts.dedup();
    let every_form_has_a_host = asked.iter().all(|form| rev_host(form).is_some());
    let (sql, values): (String, Vec<&String>) = match family {
        Family::Chromium => (
            format!("SELECT 1 FROM urls WHERE url IN ({}) LIMIT 1", marks(asked.len())),
            asked,
        ),
        Family::Firefox if every_form_has_a_host => (
            format!(
                "SELECT 1 FROM moz_places WHERE rev_host IN ({}) AND url IN ({}) AND hidden = 0 LIMIT 1",
                marks(hosts.len()),
                marks(asked.len())
            ),
            hosts.iter().chain(asked).collect(),
        ),
        // An address with no host (`about:`, `data:`) cannot be narrowed: one scan for all.
        Family::Firefox => (
            format!(
                "SELECT 1 FROM moz_places WHERE url IN ({}) AND hidden = 0 LIMIT 1",
                marks(asked.len())
            ),
            asked,
        ),
    };
    Some((sql, values.into_iter().cloned().collect()))
}

/// Where each live profile's copy would be, whether or not it has been made.
///
/// The same name `readable_copy` computes, and it has to stay the same name:
/// this is the list of paths the sweep is told to keep, and a name that
/// differed by so much as a separator would delete every copy on every pass
/// and then make them all again.
fn copies_for(profiles: &[Profile], into: &Path) -> Vec<PathBuf> {
    let mut kept = Vec::new();

    for profile in profiles {
        for source in [profile.history.as_ref(), profile.bookmarks.as_ref()]
            .into_iter()
            .flatten()
        {
            kept.push(copy_path(source, into));
        }
    }

    kept
}

/// Where Windows keeps the list of installed browsers.
///
/// Every browser that wants to be one registers here, with the name it calls
/// itself and the command that runs it. It is how the Default Apps page knows
/// what to offer, so it is the same list Windows itself works from.
#[cfg(windows)]
const BROWSER_CLIENTS: &str = r"SOFTWARE\Clients\StartMenuInternet";

/// The program that opens a web address on this machine.
///
/// Asked of the shell rather than worked out, because "the default browser" is
/// a question Windows already answers and the registry path behind it has
/// moved more than once.
#[cfg(windows)]
pub fn default_browser() -> Option<PathBuf> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_NONE, ASSOCSTR_EXECUTABLE};

    let scheme: Vec<u16> = "http\0".encode_utf16().collect();
    let mut length: u32 = 0;

    // SAFETY: a null output buffer with a zero length is how this call is asked
    // for the size it needs. Both pointers are valid for the call.
    unsafe {
        let _ = AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            PCWSTR(scheme.as_ptr()),
            PCWSTR::null(),
            None,
            &mut length,
        );
    }

    if length == 0 {
        return None;
    }

    let mut buffer = vec![0u16; length as usize];

    // SAFETY: the buffer is exactly the size the call just asked for, and
    // `length` is passed by pointer so it can say how much it used.
    unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            PCWSTR(scheme.as_ptr()),
            PCWSTR::null(),
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut length,
        )
        .ok()
        .ok()?;
    }

    let text = String::from_utf16_lossy(&buffer[..buffer.len().saturating_sub(1)]);
    let path = PathBuf::from(text.trim_end_matches('\0'));

    path.is_file().then_some(path)
}

#[cfg(not(windows))]
pub fn default_browser() -> Option<PathBuf> {
    None
}

/// The program behind a browser Flashrail found profiles for.
///
/// Matched on the name Windows registers rather than on ours, because they are
/// not always the same word: this machine registers "Zen Browser" for what the
/// profile directory calls `zen`. One contains the other, which is enough to
/// tell ten browsers apart and does not need a table of aliases nobody will
/// remember to update.
#[cfg(windows)]
pub fn browser_exe(name: &str) -> Option<PathBuf> {
    let wanted = name.to_lowercase();

    let registered = installed_browsers().into_iter().find(|(registered, _)| {
        let registered = registered.to_lowercase();
        registered.contains(&wanted) || wanted.contains(&registered)
    });

    if let Some((_, path)) = registered {
        return Some(path);
    }

    /*
     * Not every browser registers as one.
     *
     * This machine has a Chrome profile full of history and no entry under
     * either hive, so the list Windows offers in Default Apps does not have it.
     * A program that does not claim to be a browser still has an icon, and
     * App Paths is where Windows records where programs live.
     */
    let exe = KNOWN
        .iter()
        .find(|known| known.name.to_lowercase() == wanted)
        .map(|known| known.exe)?;

    app_path(exe)
}

/// Where Windows records a program, by the name it is launched under.
#[cfg(windows)]
pub(crate) fn app_path(exe: &str) -> Option<PathBuf> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    const APP_PATHS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths";

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let found = read_string(root, &format!(r"{APP_PATHS}\{exe}"), "")
            .map(|text| PathBuf::from(unquote(&text)))
            .filter(|path| path.is_file());

        if found.is_some() {
            return found;
        }
    }

    None
}

#[cfg(not(windows))]
pub fn browser_exe(_name: &str) -> Option<PathBuf> {
    None
}

/// Every browser Windows knows is installed, with the program behind it.
///
/// Both hives. A browser installed for one person registers under the user and
/// never appears machine-wide, which is how Chrome is usually installed: this
/// machine has a Chrome profile full of history and no HKLM entry at all.
#[cfg(windows)]
pub fn installed_browsers() -> Vec<(String, PathBuf)> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let mut out: Vec<(String, PathBuf)> = Vec::new();

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for (name, path) in registered_under(root) {
            // The same browser can be registered in both hives.
            if !out.iter().any(|(seen, _)| seen == &name) {
                out.push((name, path));
            }
        }
    }

    out
}

#[cfg(windows)]
fn registered_under(root: windows::Win32::System::Registry::HKEY) -> Vec<(String, PathBuf)> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, KEY_READ,
    };

    let mut out = Vec::new();

    let mut clients = HKEY::default();
    // SAFETY: the path is a valid wide string and the handle is closed below on
    // every path out.
    let opened = unsafe {
        RegOpenKeyExW(
            root,
            &HSTRING::from(BROWSER_CLIENTS),
            Some(0),
            KEY_READ,
            &mut clients,
        )
    };

    if opened.is_err() {
        return out;
    }

    let mut index = 0u32;
    loop {
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;

        // SAFETY: `length` says how much room `name` has, and the call writes
        // no more than that.
        let read = unsafe {
            RegEnumKeyExW(
                clients,
                index,
                Some(windows::core::PWSTR(name.as_mut_ptr())),
                &mut length,
                None,
                None,
                None,
                None,
            )
        };

        if read.is_err() {
            break;
        }

        let key = String::from_utf16_lossy(&name[..length as usize]);
        if let Some(path) = client_command(root, &key) {
            out.push((client_name(root, &key).unwrap_or(key), path));
        }

        index += 1;
    }

    // SAFETY: the handle came from the matching open above.
    unsafe {
        let _ = RegCloseKey(clients);
    }

    out
}

/// What a registered browser calls itself.
#[cfg(windows)]
fn client_name(root: windows::Win32::System::Registry::HKEY, key: &str) -> Option<String> {
    read_string(root, &format!(r"{BROWSER_CLIENTS}\{key}"), "").filter(|s| !s.trim().is_empty())
}

/// The program a registered browser runs.
#[cfg(windows)]
fn client_command(root: windows::Win32::System::Registry::HKEY, key: &str) -> Option<PathBuf> {
    let command = read_string(
        root,
        &format!(r"{BROWSER_CLIENTS}\{key}\shell\open\command"),
        "",
    )?;
    let path = PathBuf::from(unquote(&command));

    path.is_file().then_some(path)
}

/// A registered command is usually quoted and may carry arguments.
#[cfg(windows)]
fn unquote(command: &str) -> String {
    let command = command.trim();

    if let Some(rest) = command.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest).to_string();
    }

    // Unquoted, so the program is everything up to the first argument. A path
    // with a space in it and no quotes is ambiguous and Windows treats it the
    // same way.
    command
        .split_once(" -")
        .map(|(program, _)| program)
        .unwrap_or(command)
        .trim()
        .to_string()
}

#[cfg(windows)]
fn read_string(
    root: windows::Win32::System::Registry::HKEY,
    path: &str,
    value: &str,
) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};

    let mut size: u32 = 0;

    // SAFETY: a null buffer asks for the size, which is what `size` receives.
    unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(path),
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }

    if size == 0 {
        return None;
    }

    let mut buffer = vec![0u8; size as usize];

    // SAFETY: the buffer is the size the call just asked for.
    unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(path),
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }

    let wide: Vec<u16> = buffer
        .chunks_exact(2)
        .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
        .take_while(|c| *c != 0)
        .collect();

    Some(String::from_utf16_lossy(&wide))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`holds`] of the database at `path`, read as a copy is; no when it cannot be read.
    fn holds_at(path: &Path, family: Family, forms: &[String]) -> bool {
        open(path)
            .and_then(|db| holds(&db, family, forms))
            .unwrap_or(false)
    }

    /// A history holds an address in any of the forms asked for: Chromium's `urls`, Firefox's
    /// `moz_places` but for what it hides; an address in neither is not visited.
    #[test]
    fn a_history_holds_a_visited_address_in_any_form() {
        let dir = tempfile::tempdir().expect("a folder");
        let chromium = dir.path().join("History");
        let firefox = dir.path().join("places.sqlite");
        {
            let db = rusqlite::Connection::open(&chromium).expect("a database");
            db.execute_batch(
                "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER);
                 INSERT INTO urls (url) VALUES ('https://a.example/');",
            )
            .expect("its table");
            let db = rusqlite::Connection::open(&firefox).expect("a database");
            db.execute_batch(&format!(
                "{PLACES}
                 INSERT INTO moz_places (url, rev_host, hidden) VALUES
                     ('https://b.example/', 'elpmaxe.b.', 0),
                     ('https://framed.example/', 'elpmaxe.demarf.', 1);"
            ))
            .expect("its table");
        }
        let forms = |text: &str| crate::uia::history_forms(text);
        assert!(holds_at(&chromium, Family::Chromium, &forms("a.example")));
        assert!(!holds_at(&chromium, Family::Chromium, &forms("b.example")));
        assert!(holds_at(
            &firefox,
            Family::Firefox,
            &forms("https://b.example")
        ));
        assert!(
            !holds_at(&firefox, Family::Firefox, &forms("framed.example")),
            "a hidden visit counted"
        );
        assert!(!holds_at(
            &dir.path().join("none"),
            Family::Chromium,
            &forms("a.example")
        ));
    }

    /// Firefox's `moz_places` with the columns and the indexes the lookup uses, as Places
    /// declares them (`nsPlacesTables.h`, `nsPlacesIndexes.h`): no index on `url`.
    const PLACES: &str = "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url LONGVARCHAR,
             title LONGVARCHAR, rev_host LONGVARCHAR, visit_count INTEGER DEFAULT 0,
             hidden INTEGER DEFAULT 0 NOT NULL, url_hash INTEGER DEFAULT 0 NOT NULL);
         CREATE INDEX moz_places_url_hashindex ON moz_places (url_hash);
         CREATE INDEX moz_places_hostindex ON moz_places (rev_host);
         CREATE INDEX moz_places_visitcount ON moz_places (visit_count);";

    /// Firefox's lookup of a front tab's address is one statement narrowed through the host
    /// index, not a scan of every place per form: on 50,000 places the plan searches
    /// `moz_places_hostindex`, and the visited address is found among them.
    #[test]
    fn a_firefox_address_is_looked_up_through_the_host_index() {
        let dir = tempfile::tempdir().expect("a folder");
        let places = dir.path().join("places.sqlite");
        let db = rusqlite::Connection::open(&places).expect("a database");
        db.execute_batch(PLACES).expect("its table");
        db.execute_batch("BEGIN").expect("one transaction");
        {
            let mut insert = db
                .prepare("INSERT INTO moz_places (url, rev_host) VALUES (?1, ?2)")
                .expect("an insert");
            for n in 0..50_000 {
                let host = format!("site{}.example", n % 997);
                insert
                    .execute([
                        format!("https://{host}/page/{n}"),
                        format!("{}.", host.chars().rev().collect::<String>()),
                    ])
                    .expect("a place");
            }
        }
        db.execute_batch("COMMIT").expect("the places");
        let forms = crate::uia::history_forms("site42.example/page/42");
        let (sql, values) = lookup(Family::Firefox, &forms).expect("a lookup");
        let plan: Vec<String> = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("a plan")
            .query_map(rusqlite::params_from_iter(&values), |row| row.get::<_, String>(3))
            .expect("its rows")
            .flatten()
            .collect();
        assert!(
            plan.iter().any(|step| step.contains("USING INDEX moz_places_hostindex")),
            "the lookup scans moz_places: {plan:?}"
        );
        drop(db);
        assert!(holds_at(&places, Family::Firefox, &forms));
        assert!(!holds_at(
            &places,
            Family::Firefox,
            &crate::uia::history_forms("site42.example/page/43")
        ));
    }

    /// A front tab's page newer than the profile's copy is found by making the copy again,
    /// when the copy is older than the summon; a second miss within a minute copies nothing.
    #[test]
    fn a_miss_on_a_copy_older_than_the_summon_renews_it_once_a_minute() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile_dir = dir.path().join("profile");
        std::fs::create_dir_all(&profile_dir).expect("a profile");
        let source = profile_dir.join("places.sqlite");
        let scratch = dir.path().join("copies");
        {
            let db = rusqlite::Connection::open(&source).expect("a database");
            db.execute_batch(&format!(
                "{PLACES} INSERT INTO moz_places (url, rev_host) VALUES ('https://old.example/', 'elpmaxe.dlo.');"
            ))
            .expect("its table");
        }
        let profiles = [Profile {
            browser: "Zen".to_string(),
            family: Family::Firefox,
            name: "scratch".to_string(),
            program: None,
            history: Some(source.clone()),
            bookmarks: None,
        }];
        let copies = CopyBudget::default();
        let copy = readable_copy(&source, &scratch, STALE_AFTER).expect("the first copy");
        // A summon that began after every copy here is made, so only the minute's cap can stop a
        // second renewal.
        let summoned = SystemTime::now() + Duration::from_secs(3600);
        {
            let db = rusqlite::Connection::open(&source).expect("the source");
            db.execute(
                "INSERT INTO moz_places (url, rev_host) VALUES ('https://new.example/', 'elpmaxe.wen.')",
                [],
            )
            .expect("a new page");
        }
        let forms = crate::uia::history_forms;
        let ask = |address: &str| {
            visited_in(&profiles, "Zen", &forms(address), &scratch, summoned, &copies)
        };
        assert!(ask("new.example"), "the page newer than the copy was not found");
        let made = std::fs::metadata(&copy).and_then(|meta| meta.modified()).expect("made");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!ask("never.example"));
        assert_eq!(
            std::fs::metadata(&copy).and_then(|meta| meta.modified()).expect("made"),
            made,
            "a second miss inside a minute copied the history again"
        );
    }

    /// A copy's age is its own, not its source's: a copy made of a file last written an hour
    /// ago is fresh, and asked again within the window it is not made again.
    #[test]
    fn a_copy_is_as_old_as_its_making() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        std::fs::write(&source, b"first").expect("a source");
        std::fs::File::options()
            .write(true)
            .open(&source)
            .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_secs(3600)))
            .expect("an old write time");
        let into = dir.path().join("copies");
        let copy = readable_copy(&source, &into, STALE_AFTER).expect("a copy");
        std::fs::write(&source, b"second").expect("written again");
        std::fs::File::options()
            .write(true)
            .open(&source)
            .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_secs(3600)))
            .expect("an old write time");
        let again = readable_copy(&source, &into, STALE_AFTER).expect("the copy");
        assert_eq!(again, copy);
        assert_eq!(
            std::fs::read(&again).expect("the copy"),
            b"first",
            "a fresh copy was made again because its source is old"
        );
    }

    /// A stale copy whose source has no log and is as it was when the copy was made, which this
    /// PC saw so well before that making, is not copied again: what the copy holds stays (a mark
    /// of the same length written into it here survives), and it is fresh again.
    #[test]
    fn an_unchanged_source_is_not_copied_again() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("places.sqlite");
        std::fs::write(&source, b"the database").expect("a source");
        std::fs::File::options()
            .write(true)
            .open(&source)
            .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_secs(3600)))
            .expect("an old write time");
        let into = dir.path().join("copies");
        let copy = readable_copy(&source, &into, STALE_AFTER).expect("a copy");
        // This PC first saw the source as it is an hour before the making compared it.
        let made = Made::read(&copy).expect("a record");
        Made {
            seen: made.compared - Duration::from_secs(3600),
            ..made
        }
        .write(&copy)
        .expect("the record");
        std::fs::write(&copy, b"marked, same").expect("the copy marked");
        std::fs::File::options()
            .write(true)
            .open(&copy)
            .and_then(|file| file.set_modified(SystemTime::now() - Duration::from_secs(3600)))
            .expect("an old copy");
        let (again, bytes) = readable_copy_counted(&source, &into, STALE_AFTER).expect("the copy");
        assert_eq!(bytes, 0, "an unchanged source copied bytes");
        assert_eq!(
            std::fs::read(&again).expect("the copy"),
            b"marked, same",
            "an unchanged source was copied again"
        );
        assert!(fresh_enough(&again, STALE_AFTER), "the copy was not stamped fresh");
    }

    /// A stand-in browser: a history database in write-ahead mode held open, as a running
    /// browser holds it, with automatic checkpoints off so its log changes only when it says.
    struct Browser {
        db: rusqlite::Connection,
        path: PathBuf,
    }

    impl Browser {
        fn new(path: &Path, page_size: u32) -> Self {
            let db = rusqlite::Connection::open(path).expect("a database");
            db.execute_batch(&format!(
                "PRAGMA page_size = {page_size}; PRAGMA journal_mode = WAL;
                 PRAGMA wal_autocheckpoint = 0; {PLACES}"
            ))
            .expect("its tables");
            Browser {
                db,
                path: path.to_path_buf(),
            }
        }

        fn visit(&self, url: &str) {
            self.db
                .execute(
                    "INSERT INTO moz_places (url, title, rev_host) VALUES (?1, ?1, ?2)",
                    [url.to_string(), rev_host(url).unwrap_or_default()],
                )
                .expect("a visit");
        }

        fn visit_many(&self, count: usize, prefix: &str) {
            self.db.execute_batch("BEGIN").expect("one transaction");
            for n in 0..count {
                self.visit(&format!("https://{prefix}.example/page/{n}"));
            }
            self.db.execute_batch("COMMIT").expect("the visits");
        }

        fn checkpoint(&self, mode: &str) {
            self.db
                .execute_batch(&format!("PRAGMA wal_checkpoint({mode})"))
                .expect("a checkpoint");
        }

        fn log(&self) -> PathBuf {
            with_suffix(&self.path, "-wal")
        }
    }

    /// The titles the copy at `copy` holds for `urls`, read as a search reads it.
    fn titles_in(copy: &Path, urls: &[&str]) -> Vec<Option<String>> {
        let db = open(copy).expect("the copy opens");
        urls.iter()
            .map(|url| {
                db.query_row(
                    "SELECT title FROM moz_places WHERE url = ?1",
                    [url],
                    |row| row.get(0),
                )
                .map_err(|err| eprintln!("{url}: {err}"))
                .ok()
            })
            .collect()
    }

    /// **A copy writes each page the browser changed, once** (D220 a): a visit and twenty
    /// rewrites of its title, each a transaction of its own and so frames of their own in the
    /// browser's log, are written into the copy as the few pages they changed, not as the log's
    /// frames, and read through it; folded exactly as SQLite folds them, so once the browser
    /// checkpoints, making the copy again writes nothing. A read of the copy writes nothing to
    /// it: no byte of it changes, its log stays empty and no `-shm` file is made.
    #[test]
    fn a_copy_writes_each_page_the_browser_changed_once() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 32_768);
        browser.visit_many(400, "old");
        browser.checkpoint("TRUNCATE");
        browser.visit("https://early.example/");
        let into = dir.path().join("copies");
        let (copy, first) =
            readable_copy_counted(&browser.path, &into, STALE_AFTER).expect("a copy");
        assert!(first > 32_768, "the first copy wrote only {first} bytes");

        browser.visit("https://new.example/");
        for n in 0..20 {
            browser
                .db
                .execute(
                    "UPDATE moz_places SET title = ?1 WHERE url = 'https://new.example/'",
                    [format!("New, seen {n} times")],
                )
                .expect("a rewrite");
        }
        let logged = std::fs::metadata(browser.log()).expect("the log").len();
        let (_, bytes) =
            readable_copy_counted(&browser.path, &into, Duration::ZERO).expect("again");
        assert!(
            bytes > 0 && bytes % 4096 == 0 && bytes <= 6 * 32_768,
            "a visit and its rewrites are a page or a few, not {bytes} bytes"
        );
        assert!(
            bytes * 4 <= logged,
            "{bytes} bytes written for {logged} bytes of the browser's frames"
        );
        let copied = std::fs::read(&copy).expect("the copy");
        assert_eq!(
            titles_in(&copy, &["https://early.example/", "https://new.example/"]),
            [
                Some("https://early.example/".into()),
                Some("New, seen 19 times".into())
            ]
        );
        assert_eq!(
            std::fs::read(&copy).expect("the copy"),
            copied,
            "a read wrote the copy"
        );
        let log = with_suffix(&copy, "-wal");
        assert!(
            std::fs::metadata(&log).map_or(true, |meta| meta.len() == 0),
            "a read wrote a log beside the copy"
        );
        assert!(
            !with_suffix(&copy, "-shm").exists(),
            "a read made a -shm file"
        );

        // Nothing written since: nothing written.
        let (_, idle) = readable_copy_counted(&browser.path, &into, Duration::ZERO).expect("again");
        assert_eq!(idle, 0, "an idle browser's copy wrote {idle} bytes");
        // The browser folds its log in: the copy already holds what it folded.
        browser.checkpoint("TRUNCATE");
        let (_, folded) =
            readable_copy_counted(&browser.path, &into, Duration::ZERO).expect("again");
        assert_eq!(
            folded, 0,
            "the copy differs from the browser's checkpointed database"
        );
    }

    /// A log the browser started over (a checkpoint folded the old one into its database, then
    /// a visit began a new one) rewrites only the pages that differ: a small part of the
    /// database, every visit is read through the copy, and once the browser checkpoints the
    /// copy is its database byte for byte.
    #[test]
    fn a_log_started_over_rewrites_only_the_pages_that_changed() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit_many(20_000, "old");
        browser.checkpoint("TRUNCATE");
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        browser.visit("https://first.example/");
        readable_copy(&browser.path, &into, Duration::ZERO).expect("the log folded in");
        browser.checkpoint("RESTART");
        browser.visit("https://second.example/");
        let size = std::fs::metadata(&browser.path)
            .expect("the database")
            .len();
        let (_, bytes) =
            readable_copy_counted(&browser.path, &into, Duration::ZERO).expect("again");
        assert!(
            bytes * 20 < size,
            "a log started over wrote {bytes} bytes of a {size}-byte database"
        );
        assert_eq!(
            titles_in(
                &copy,
                &[
                    "https://old.example/page/19999",
                    "https://first.example/",
                    "https://second.example/"
                ]
            ),
            [
                Some("https://old.example/page/19999".into()),
                Some("https://first.example/".into()),
                Some("https://second.example/".into())
            ]
        );
        browser.checkpoint("TRUNCATE");
        readable_copy(&browser.path, &into, Duration::ZERO).expect("again");
        assert!(
            std::fs::read(&copy).expect("the copy")
                == std::fs::read(&browser.path).expect("the database"),
            "the copy's database is not the browser's"
        );
    }

    /// A log that starts over while its new pages are folded into the copy leaves the copy part
    /// made: the making does not answer with it, it makes the copy again whole, and every visit
    /// is read through it.
    #[test]
    fn a_log_started_over_while_it_was_folded_in_makes_the_copy_again() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit_many(100, "site");
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        browser.visit("https://during.example/");
        let restart = || {
            browser.checkpoint("RESTART");
            browser.visit("https://after.example/");
        };
        assert!(
            sync_with(&browser.path, &copy, &restart, &Allowance::unbounded()).is_ok(),
            "a copy left part made was answered"
        );
        assert_eq!(
            titles_in(
                &copy,
                &["https://during.example/", "https://after.example/"]
            ),
            [
                Some("https://during.example/".into()),
                Some("https://after.example/".into())
            ]
        );
    }

    /// A log that starts over while a copy is made whole (between the database's comparison
    /// and the log's second reading) is read again, not given up: the making answers with every
    /// visit in the copy.
    #[test]
    fn a_log_started_over_while_the_copy_was_made_whole_is_read_again() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit_many(100, "site");
        let copy = copy_path(&browser.path, &dir.path().join("copies"));
        std::fs::create_dir_all(copy.parent().expect("a folder")).expect("the copies' folder");
        let once = std::cell::Cell::new(false);
        let restart = || {
            if !once.replace(true) {
                browser.checkpoint("RESTART");
                browser.visit("https://during.example/");
            }
        };
        assert!(
            resync(&browser.path, &copy, &restart, &Allowance::unbounded()).is_ok(),
            "a log started over gave the making up"
        );
        assert_eq!(
            titles_in(&copy, &["https://during.example/"]),
            [Some("https://during.example/".into())]
        );
    }

    /// A change to a few bytes of a 32 KB page (a title rewritten at its own length, in place)
    /// writes the 4 KB block holding them, not the page.
    #[test]
    fn a_change_inside_a_page_writes_only_its_block() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 32_768);
        browser.visit_many(300, "site");
        browser.checkpoint("TRUNCATE");
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        let url = "https://site.example/page/150";
        browser
            .db
            .execute(
                "UPDATE moz_places SET title = ?1 WHERE url = ?2",
                ["https://site.example/page/15X", url],
            )
            .expect("a rewrite at the same length");
        let (_, bytes) =
            readable_copy_counted(&browser.path, &into, Duration::ZERO).expect("again");
        // Two blocks of a volume's 4 KB at most, written as a literal so the bound does not
        // follow the block size it checks.
        assert!(
            bytes > 0 && bytes <= 8192,
            "a change of one byte wrote {bytes} bytes"
        );
        assert_eq!(
            titles_in(&copy, &[url]),
            [Some("https://site.example/page/15X".into())]
        );
    }

    /// A database file kept longer than its pages (Firefox grows `places.sqlite` in chunks)
    /// keeps its length in the copy: folding a visit in does not cut it to the pages, so the
    /// next comparison with the file writes only what changed, not the slack again.
    #[test]
    fn a_database_file_longer_than_its_pages_keeps_its_length_in_the_copy() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        // Grown and cut in 2 MB chunks, as Places grows its file.
        let mut chunk: std::ffi::c_int = 2 * 1024 * 1024;
        // SAFETY: the connection's own handle, for the length of the call; the value is an int
        // the call reads.
        let set = unsafe {
            rusqlite::ffi::sqlite3_file_control(
                browser.db.handle(),
                c"main".as_ptr(),
                rusqlite::ffi::SQLITE_FCNTL_CHUNK_SIZE,
                (&mut chunk as *mut std::ffi::c_int).cast(),
            )
        };
        assert_eq!(set, rusqlite::ffi::SQLITE_OK);
        browser.visit_many(200, "site");
        browser.checkpoint("TRUNCATE");
        let file_len = std::fs::metadata(&browser.path)
            .expect("the database")
            .len();
        let pages: i64 = browser
            .db
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .expect("its pages");
        let slack = file_len - pages as u64 * 4096;
        assert!(slack > 1024 * 1024, "the file has {slack} bytes of slack");
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        browser.visit("https://first.example/");
        readable_copy(&browser.path, &into, Duration::ZERO).expect("the visit folded in");
        assert_eq!(
            std::fs::metadata(&copy).expect("the copy").len(),
            file_len,
            "the copy was cut to its pages"
        );
        browser.checkpoint("RESTART");
        browser.visit("https://second.example/");
        let (_, bytes) =
            readable_copy_counted(&browser.path, &into, Duration::ZERO).expect("again");
        assert!(
            bytes * 20 < slack,
            "{bytes} bytes written for two visits to a file with {slack} bytes of slack"
        );
        assert_eq!(
            titles_in(&copy, &["https://second.example/"]),
            [Some("https://second.example/".into())]
        );
    }

    /// **A new log is told by its header, never by the database's clock** (L1PASSB M6): a
    /// checkpoint that rewrote the database's pages in place, its length and write time left as
    /// they were (as on a volume whose times are coarse), followed by a log started over, makes
    /// the database's pages be compared again: an update the old log held, now only in the
    /// database, is read through the copy.
    #[test]
    fn a_new_log_is_told_by_its_header_not_the_databases_clock() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit_many(200, "site");
        browser.checkpoint("TRUNCATE");
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        let retitle = |url: &str, title: &str| {
            browser
                .db
                .execute(
                    "UPDATE moz_places SET title = ?2 WHERE url = ?1",
                    [url, title],
                )
                .expect("an update");
        };
        let (one, two) = (
            "https://site.example/page/10",
            "https://site.example/page/150",
        );
        retitle(one, "First, in the old log");
        readable_copy(&browser.path, &into, Duration::ZERO).expect("the log folded in");
        let before = Seen::of(&browser.path).expect("the database");
        browser.checkpoint("RESTART");
        retitle(two, "Second, in the new log");
        std::fs::File::options()
            .write(true)
            .open(&browser.path)
            .and_then(|file| file.set_modified(before.written.expect("a write time")))
            .expect("the write time put back");
        assert_eq!(
            Seen::of(&browser.path).as_ref(),
            Some(&before),
            "the database's length or time moved"
        );
        readable_copy(&browser.path, &into, Duration::ZERO).expect("again");
        assert_eq!(
            titles_in(&copy, &[one, two]),
            [
                Some("First, in the old log".into()),
                Some("Second, in the new log".into())
            ]
        );
    }

    /// **A failed copy is never recorded as made** (L1PASSB M4): with the copy held by another
    /// program with no sharing (a scanner), the browser's new pages cannot be written, so the
    /// copy stays as it was and readable, and once it is let go the next making writes the
    /// visit.
    #[test]
    #[cfg(windows)]
    fn a_visit_that_could_not_be_written_is_written_next_time() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit("https://before.example/");
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        browser.visit("https://after.example/");
        let scanner = std::fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&copy)
            .expect("the copy held");
        let (_, bytes) = readable_copy_counted(&browser.path, &into, Duration::ZERO)
            .expect("the copy as it was");
        assert_eq!(bytes, 0, "pages were written through a held copy");
        drop(scanner);
        assert_eq!(
            titles_in(&copy, &["https://before.example/"]),
            [Some("https://before.example/".into())],
            "the copy left as it was cannot be read"
        );
        readable_copy(&browser.path, &into, Duration::ZERO).expect("made again");
        assert_eq!(
            titles_in(&copy, &["https://after.example/"]),
            [Some("https://after.example/".into())],
            "the visit the failed copy missed was never copied"
        );
    }

    /// **A damaged copy is made again from its source** (L1PASSB M5): garbage written over a
    /// copy's database (its length kept, so nothing but reading it can tell), and both the
    /// address lookup and the page search still find the page the browser holds. A source
    /// that cannot be read itself is made again once, noted, and not made again while it stays
    /// as it is.
    #[test]
    fn a_damaged_copy_is_made_again_from_its_source() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile_dir = dir.path().join("profile");
        std::fs::create_dir_all(&profile_dir).expect("a profile");
        let browser = Browser::new(&profile_dir.join("places.sqlite"), 4096);
        browser.visit_many(50, "filler");
        browser.visit("https://kept.example/");
        // Every page in the database itself, so damage to the copy's database is not hidden
        // behind newer copies of its pages in the log.
        browser.checkpoint("TRUNCATE");
        let scratch = dir.path().join("copies");
        let profiles = [Profile {
            browser: "Zen".to_string(),
            family: Family::Firefox,
            name: "scratch".to_string(),
            program: None,
            history: Some(browser.path.clone()),
            bookmarks: None,
        }];
        let copies = CopyBudget::default();
        let ask = |address: &str| {
            visited_in(
                &profiles,
                "Zen",
                &crate::uia::history_forms(address),
                &scratch,
                SystemTime::UNIX_EPOCH,
                &copies,
            )
        };
        assert!(ask("kept.example"));
        let copy = copy_path(&browser.path, &scratch);
        let damage = |copy: &Path| {
            let len = std::fs::metadata(copy).expect("the copy").len() as usize;
            std::fs::write(copy, vec![0x5a; len]).expect("the copy damaged");
        };
        damage(&copy);
        assert!(
            ask("kept.example"),
            "the address lookup read nothing from a damaged copy"
        );
        damage(&copy);
        let history = Want {
            history: true,
            bookmarks: false,
        };
        let found = from_profile(&profiles[0], "kept", history, &scratch, &copies);
        assert!(
            found.iter().any(|hit| hit.url == "https://kept.example/"),
            "the page search read nothing from a damaged copy: {found:?}"
        );

        let broken = dir.path().join("broken");
        std::fs::create_dir_all(&broken).expect("a folder");
        let source = broken.join("places.sqlite");
        std::fs::write(&source, vec![0x33; 8192]).expect("a source no database reads");
        let held = Held::of(&source, &scratch).expect("held");
        assert_eq!(held.fresh(STALE_AFTER, &copies), Some(8192));
        let asked = || {
            held.asked(&copies, |db| {
                holds(db, Family::Firefox, &crate::uia::history_forms("a.example"))
            })
        };
        assert_eq!(asked(), None);
        assert!(
            Made::read(&held.copy).expect("a record").failed,
            "the failure was not noted"
        );
        let made = std::fs::metadata(&held.copy)
            .and_then(|meta| meta.modified())
            .expect("made");
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(asked(), None);
        assert_eq!(
            std::fs::metadata(&held.copy)
                .and_then(|meta| meta.modified())
                .expect("made"),
            made,
            "a source that cannot be read was made again at every question"
        );
    }

    /// **One read or making of a copy at a time** (D220 a): a second hold of the same copy waits
    /// for the first to be let go, and gives up past [`LOCK_WAIT`] rather than waiting on a
    /// hold that does not end.
    #[test]
    fn a_copy_is_held_by_one_reader_at_a_time() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        std::fs::write(&source, b"a history").expect("a source");
        let into = dir.path().join("copies");
        let first = Held::of(&source, &into).expect("the first hold");
        let (source_two, into_two) = (source.clone(), into.clone());
        let began = std::time::Instant::now();
        let second = std::thread::spawn(move || {
            let held = Held::of(&source_two, &into_two).map(|_| ());
            (held, began.elapsed())
        });
        std::thread::sleep(Duration::from_millis(300));
        drop(first);
        let (held, waited) = second.join().expect("the second hold");
        assert!(
            held.is_some(),
            "the second hold was not had once the first let go"
        );
        assert!(
            waited >= Duration::from_millis(250),
            "the second hold was had while the first held the copy ({waited:?})"
        );

        let kept = Held::of(&source, &into).expect("a hold");
        let began = std::time::Instant::now();
        assert!(
            Held::of(&source, &into).is_none(),
            "a hold that never ends was waited out"
        );
        assert!(began.elapsed() >= LOCK_WAIT);
        drop(kept);
    }

    /// A source whose rollback journal holds a transaction in flight is not copied: its
    /// database may hold pages of a transaction that is not committed. Once it is, it is.
    #[test]
    fn a_transaction_in_flight_is_not_copied() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        std::fs::write(&source, b"a history").expect("a source");
        let journal = with_suffix(&source, "-journal");
        let mut hot = vec![0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
        hot.extend_from_slice(&[0; 20]);
        std::fs::write(&journal, &hot).expect("a journal in flight");
        let into = dir.path().join("copies");
        assert!(
            readable_copy(&source, &into, STALE_AFTER).is_none(),
            "a source mid-transaction was copied"
        );
        std::fs::write(&journal, b"").expect("the transaction committed");
        let copy = readable_copy(&source, &into, STALE_AFTER).expect("a copy");
        assert_eq!(std::fs::read(copy).expect("the copy"), b"a history");
    }

    /// The log checksum is SQLite's: a header SQLite wrote checks, and one with a byte changed
    /// does not.
    #[test]
    fn a_log_header_is_checked_as_sqlite_checks_it() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit("https://a.example/");
        assert!(
            log_header(&browser.log()).is_some(),
            "SQLite's own header did not check"
        );
        let mut bytes = std::fs::read(browser.log()).expect("the log");
        bytes[17] ^= 1;
        let changed = dir.path().join("changed-wal");
        std::fs::write(&changed, &bytes).expect("a changed log");
        assert!(log_header(&changed).is_none(), "a changed header checked");
    }

    /// The rows the copy at `copy` holds, read whole: `PRAGMA integrity_check` must answer `ok`.
    fn places_in(copy: &Path) -> i64 {
        let db = open(copy).expect("the copy opens");
        let check: String = db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .expect("the copy is checked");
        assert_eq!(check, "ok", "the copy is not a whole database");
        db.query_row("SELECT count(*) FROM moz_places", [], |row| row.get(0))
            .expect("the copy is read")
    }

    /// **A transaction still open in the browser's log is not copied** (CB1 M1): with a page
    /// cache of five pages, SQLite writes an open transaction's pages into its log before the
    /// transaction commits or rolls back. A copy made while it is open holds only what was
    /// committed, whole; after the rollback and one more visit, the next making folds that
    /// visit alone.
    #[test]
    fn a_transaction_still_open_in_the_log_is_not_copied() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser
            .db
            .execute_batch("PRAGMA cache_size = 5")
            .expect("a small page cache");
        browser.visit("https://committed.example/");
        let logged = std::fs::metadata(browser.log()).expect("the log").len();
        browser.db.execute_batch("BEGIN").expect("a transaction");
        for n in 0..5000 {
            browser.visit(&format!("https://spilled.example/page/{n}"));
        }
        let spilled = std::fs::metadata(browser.log()).expect("the log").len();
        assert!(
            spilled > logged + 20 * (24 + 4096),
            "the open transaction wrote no frames into the log ({logged} then {spilled} bytes)"
        );
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        assert_eq!(
            places_in(&copy),
            1,
            "a transaction not committed was copied"
        );
        browser.db.execute_batch("ROLLBACK").expect("rolled back");
        browser.visit("https://after.example/");
        let (_, bytes) =
            readable_copy_counted(&browser.path, &into, Duration::ZERO).expect("again");
        assert!(
            bytes > 0 && bytes <= 6 * 4096,
            "one visit after the rollback wrote {bytes} bytes"
        );
        assert_eq!(places_in(&copy), 2);
        assert_eq!(
            titles_in(
                &copy,
                &["https://committed.example/", "https://after.example/"]
            ),
            [
                Some("https://committed.example/".into()),
                Some("https://after.example/".into())
            ]
        );
    }

    /// A browser's database and log written as they are now, `log` standing for its log, into
    /// a folder `name` of its own below `dir`; answers the database's path there.
    fn written_as(dir: &Path, name: &str, db: &[u8], log: &[u8]) -> PathBuf {
        let at = dir.join(name);
        std::fs::create_dir_all(&at).expect("a folder");
        let path = at.join("places.sqlite");
        std::fs::write(&path, db).expect("the database");
        std::fs::write(with_suffix(&path, "-wal"), log).expect("its log");
        path
    }

    /// The copy a first making makes of `source`, read whole.
    fn first_copy(source: &Path, into: &Path) -> Vec<u8> {
        std::fs::read(readable_copy(source, into, STALE_AFTER).expect("a copy")).expect("read")
    }

    /// **A frame whose checksum fails ends what is folded** (CB1 M1): a log whose last
    /// committed frame has one byte of its page changed is copied as the log cut before that
    /// transaction is, byte for byte; the log as SQLite wrote it is not.
    #[test]
    fn a_committed_frame_with_a_changed_byte_ends_what_is_folded() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit_many(50, "site");
        browser.visit("https://first.example/");
        let first_end = std::fs::metadata(browser.log()).expect("the log").len() as usize;
        browser.visit("https://second.example/");
        let log = std::fs::read(browser.log()).expect("the log");
        let db = std::fs::read(&browser.path).expect("the database");
        let frame = 24 + 4096;
        assert!(
            log.len() >= first_end + 2 * frame,
            "the second visit wrote fewer than two frames"
        );
        let mut changed = log.clone();
        changed[log.len() - frame + 24 + 100] ^= 1;
        let into = dir.path().join("copies");
        let cut = first_copy(
            &written_as(dir.path(), "cut", &db, &log[..first_end]),
            &into,
        );
        let whole = first_copy(&written_as(dir.path(), "whole", &db, &log), &into);
        let changed = first_copy(&written_as(dir.path(), "changed", &db, &changed), &into);
        assert!(whole != cut, "the second visit changed no page");
        assert!(
            changed == cut,
            "a transaction whose commit frame fails its checksum was folded"
        );
    }

    /// **A frame of another log is not folded** (CB1 M1): a commit frame appended after the
    /// last commit, its checksums continuing the log's but its salts another log's, is copied
    /// as the log without it is, byte for byte; the same frame with the log's own salts is
    /// folded.
    #[test]
    fn a_frame_with_another_logs_salts_is_not_folded() {
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit_many(50, "site");
        browser.visit("https://kept.example/");
        let log = std::fs::read(browser.log()).expect("the log");
        let db = std::fs::read(&browser.path).expect("the database");
        let header: [u8; 32] = log[..32].try_into().expect("a header");
        let start = LogAt::start(&header);
        let committed = frames(&browser.log(), &start).expect("the log's frames");
        assert_eq!(
            committed.end.end as usize,
            log.len(),
            "the log ends in a commit"
        );
        let frame = 24 + 4096;
        // The last frame again, a byte of its page changed, its checksums continuing the log's.
        let appended = |salts_changed: bool| -> Vec<u8> {
            let mut one = log[log.len() - frame..].to_vec();
            one[24 + 100] ^= 1;
            if salts_changed {
                one[8] ^= 0xff;
            }
            let big = start.big_endian();
            let sums = wal_checksum(
                big,
                wal_checksum(big, committed.end.sums, &one[..8]),
                &one[24..],
            );
            one[16..20].copy_from_slice(&sums.0.to_be_bytes());
            one[20..24].copy_from_slice(&sums.1.to_be_bytes());
            [log.clone(), one].concat()
        };
        let into = dir.path().join("copies");
        let plain = first_copy(&written_as(dir.path(), "plain", &db, &log), &into);
        let own = first_copy(&written_as(dir.path(), "own", &db, &appended(false)), &into);
        let foreign = first_copy(
            &written_as(dir.path(), "foreign", &db, &appended(true)),
            &into,
        );
        assert!(
            own != plain,
            "the frame made here is not one SQLite would take"
        );
        assert!(foreign == plain, "a frame of another log was folded");
    }

    /// **A database with no log is told unchanged by its bytes** (CB1 M2): a transaction
    /// committed between the comparison and its recheck, the database's length and write time
    /// put back as a second write in one tick leaves them, is not missed: the making compares
    /// again, and the copy holds it.
    #[test]
    fn a_transaction_committed_while_a_database_with_no_log_was_compared_is_copied() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        let db = rusqlite::Connection::open(&source).expect("a database");
        db.execute_batch(
            "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER)",
        )
        .expect("its table");
        db.execute_batch("BEGIN").expect("one transaction");
        for n in 0..300 {
            db.execute(
                "INSERT INTO urls (url, title) VALUES (?1, 'Untitled page')",
                [format!("https://site.example/page/{n}")],
            )
            .expect("a visit");
        }
        db.execute_batch("COMMIT").expect("the visits");
        let copy = copy_path(&source, &dir.path().join("copies"));
        std::fs::create_dir_all(copy.parent().expect("a folder")).expect("the copies' folder");
        let once = std::cell::Cell::new(false);
        let commit = || {
            if once.replace(true) {
                return;
            }
            let before = Seen::of(&source).expect("the database");
            db.execute("UPDATE urls SET title = 'Renamed page!' WHERE id = 250", [])
                .expect("a transaction");
            std::fs::File::options()
                .write(true)
                .open(&source)
                .and_then(|file| file.set_modified(before.written.expect("a write time")))
                .expect("the write time put back");
            assert_eq!(Seen::of(&source), Some(before), "the length or time moved");
        };
        assert!(resync(&source, &copy, &commit, &Allowance::unbounded()).is_ok());
        assert!(
            once.get(),
            "the transaction was not committed during the making"
        );
        let title: String = open(&copy)
            .expect("the copy opens")
            .query_row("SELECT title FROM urls WHERE id = 250", [], |row| {
                row.get(0)
            })
            .expect("the copy is read");
        assert_eq!(title, "Renamed page!", "the transaction was missed");
    }

    /// **A record made in its database's write tick is not trusted by the clock** (CB1 M2): a
    /// source with no log written again, at its length, with the write time it had when the
    /// copy was made (a second write in the tick of the first), is compared again rather than
    /// skipped as unchanged.
    #[test]
    fn a_database_written_in_the_tick_of_its_making_is_compared_again() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        std::fs::write(&source, b"first version").expect("a source");
        let into = dir.path().join("copies");
        readable_copy(&source, &into, STALE_AFTER).expect("a copy");
        let made = Seen::of(&source).expect("the source");
        std::fs::write(&source, b"other version").expect("written again");
        std::fs::File::options()
            .write(true)
            .open(&source)
            .and_then(|file| file.set_modified(made.written.expect("a write time")))
            .expect("the write time put back");
        assert_eq!(Seen::of(&source), Some(made));
        let again = readable_copy(&source, &into, Duration::ZERO).expect("the copy");
        assert_eq!(
            std::fs::read(again).expect("the copy"),
            b"other version",
            "a write in the making's tick was skipped by its clock"
        );
    }

    /// **A record is written only after its copy's pages are on the disk** (CB1 M3): a whole
    /// making and a fold each flush the copy, then write the record to a file of their own,
    /// flush it and rename it into place, in that order, and leave no part file.
    #[test]
    fn a_copys_record_is_written_after_its_pages_are_on_the_disk() {
        STEPS.with(|steps| steps.borrow_mut().clear());
        let dir = tempfile::tempdir().expect("a folder");
        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit("https://a.example/");
        let into = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        browser.visit("https://b.example/");
        readable_copy(&browser.path, &into, Duration::ZERO).expect("folded");
        // The first making has no record to void; the fold voids the one before on the disk
        // before its first block (CB1B M3).
        let first = ["copy written", "copy flushed", "record flushed", "record in place"];
        let fold = [
            "record voided",
            "copy written",
            "copy flushed",
            "record flushed",
            "record in place",
        ];
        assert_eq!(
            STEPS.with(|steps| steps.borrow().clone()),
            [&first[..], &fold[..]].concat(),
            "a record was written before its copy was on the disk, or the record before was \
             not void on the disk before the copy's first block"
        );
        assert!(Made::read(&copy).is_some());
        assert!(!with_suffix(&copy, ".made.part").exists());
    }

    /// **A making given up before its first write answers the copy as it was** (CB1 M4): a
    /// source whose rollback journal holds a transaction for the whole making (Chromium
    /// committing) is given up with nothing written, and the copy made before, its record
    /// kept, is read.
    #[test]
    fn a_making_given_up_before_its_first_write_answers_the_copy_as_it_was() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        std::fs::write(&source, b"a history").expect("a source");
        let into = dir.path().join("copies");
        let copy = readable_copy(&source, &into, STALE_AFTER).expect("a copy");
        std::fs::write(&source, b"a newer history").expect("written again");
        let mut hot = vec![0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
        hot.extend_from_slice(&[0; 20]);
        std::fs::write(with_suffix(&source, "-journal"), &hot).expect("a journal in flight");
        let (again, bytes) = readable_copy_counted(&source, &into, Duration::ZERO)
            .expect("the copy as it was was not answered");
        assert_eq!(bytes, 0);
        assert_eq!(std::fs::read(again).expect("the copy"), b"a history");
        assert!(Made::read(&copy).is_some(), "the record was dropped");
        // A copy no record vouches for (a making that stopped part way) is not read so.
        Made::forget(&copy);
        assert!(
            readable_copy(&source, &into, Duration::ZERO).is_none(),
            "a copy with no record was read when its making gave up"
        );
    }

    /// **Renewals write at most their budget in any day** (D231 a): a renewal is given what is
    /// left of the day's bytes, one that would write more writes none of the block past it and
    /// is not answered, none runs once they are spent, and a day after they were written they
    /// are given back.
    #[test]
    fn renewals_write_at_most_their_budget_in_a_day() {
        let dir = tempfile::tempdir().expect("a folder");
        let into = dir.path();
        let copies = CopyBudget::within(u64::MAX, 12_288, DAY, Duration::ZERO);
        let source = Path::new("places.sqlite");
        assert_eq!(copies.renew(into, source, write(8_192)), Some(Some(8_192)));
        assert_eq!(copies.renew(into, source, write(8_192)), Some(None));
        assert_eq!(copies.renew(into, source, write(4_096)), Some(Some(4_096)));
        assert_eq!(copies.spent(into), (12_288, 12_288));
        let ran = std::cell::Cell::new(false);
        let tried = copies.renew(into, source, |_| {
            ran.set(true);
            Some(0)
        });
        assert_eq!(tried, None, "a renewal ran with the day's bytes spent");
        assert!(!ran.get());
        copies.later(DAY - Duration::from_secs(1));
        assert_eq!(
            copies.renew(into, source, write(1)),
            None,
            "bytes given back early"
        );
        copies.later(Duration::from_secs(1));
        assert_eq!(copies.renew(into, source, write(8_192)), Some(Some(8_192)));
    }

    /// A making that writes `bytes`, all of them or none.
    fn write(bytes: u64) -> impl FnOnce(&Allowance) -> Option<u64> {
        move |allowance| allowance.take(bytes).ok().map(|()| bytes)
    }

    /// **Every copy together writes at most the day's budget** (D233), at its boundary: page
    /// searches and renewals spend one budget; with a block and a byte left a making of both
    /// still writes and one a byte more none; with less than a block left nothing may be
    /// written (CB1B C1: no making writes less) and no renewal runs, though renewals' own budget
    /// is not spent; renewals stop at their own budget inside it while page searches go on; and a
    /// day after, the bytes are given back.
    #[test]
    fn every_copy_together_writes_at_most_the_days_budget() {
        let dir = tempfile::tempdir().expect("a folder");
        let into = dir.path();
        let copies = CopyBudget::within(20_480, 12_288, DAY, Duration::ZERO);
        let source = Path::new("places.sqlite");
        assert_eq!(copies.spend(into, write(8_192)), Some(8_192));
        assert_eq!(copies.renew(into, source, write(8_191)), Some(Some(8_191)));
        assert_eq!(copies.spent(into), (16_383, 8_191));
        assert_eq!(copies.spend(into, write(4_098)), None, "a byte past the budget");
        assert_eq!(copies.spend(into, write(4_097)), Some(4_097), "the budget's last bytes");
        assert_eq!(copies.spent(into), (20_480, 8_191));
        assert_eq!(copies.spend(into, write(1)), None, "a page search past the budget");
        assert!(
            copies.spend(into, |allowance| !allowance.holds(1)),
            "a making was given room past the budget"
        );
        let ran = std::cell::Cell::new(false);
        let tried = copies.renew(into, source, |_| {
            ran.set(true);
            Some(0)
        });
        assert_eq!(tried, None, "a renewal ran with every copy's bytes spent");
        assert!(!ran.get());
        assert_eq!(copies.spent(into), (20_480, 8_191));
        copies.later(DAY);
        assert_eq!(copies.renew(into, source, write(12_288)), Some(Some(12_288)));
        assert_eq!(
            copies.renew(into, source, write(1)),
            None,
            "a renewal past renewals' own budget"
        );
        assert_eq!(
            copies.spend(into, write(8_192)),
            Some(8_192),
            "page searches stopped too"
        );
        assert_eq!(copies.spent(into), (20_480, 12_288));

        // 1,792 bytes left (what 60,000,000 leaves of whole blocks): spent.
        let other = tempfile::tempdir().expect("a folder");
        let copies = CopyBudget::within(8_192 + 1_792, 8_192 + 1_792, DAY, Duration::ZERO);
        assert_eq!(copies.spend(other.path(), write(8_192)), Some(8_192));
        assert!(
            copies.spend(other.path(), |allowance| !allowance.holds(1)),
            "less than a block was given to a making"
        );
        assert_eq!(copies.renew(other.path(), source, write(1)), None);
    }

    /// **The budget is kept on the disk, for every process spending it** (CB1B M1): a second
    /// budget over the same folder (a restart, or a second Flashrail sharing it) sees what the
    /// first spent; two spending at once share one budget, one of them refused; a making killed
    /// part way (here, one that panics) leaves its reservation counted; and an entry dated after
    /// now (the clock set back) counts as now.
    #[test]
    fn the_budget_is_kept_on_the_disk_for_every_process_spending_it() {
        let dir = tempfile::tempdir().expect("a folder");
        let into = dir.path();
        let budget = || CopyBudget::within(20_480, 20_480, DAY, Duration::ZERO);
        assert_eq!(budget().spend(into, write(8_192)), Some(8_192));
        let again = budget();
        assert_eq!(again.spent(into), (8_192, 0), "a restart forgot what was spent");
        assert_eq!(again.spend(into, write(16_384)), None, "a restart spent the day again");

        let both = tempfile::tempdir().expect("a folder");
        let at_once = |_: usize| {
            let into = both.path().to_path_buf();
            std::thread::spawn(move || {
                budget().spend(&into, |allowance| {
                    std::thread::sleep(Duration::from_millis(100));
                    write(12_288)(allowance)
                })
            })
        };
        let made: Vec<Option<u64>> = (0..2)
            .map(at_once)
            .collect::<Vec<_>>()
            .into_iter()
            .map(|one| one.join().expect("a making"))
            .collect();
        assert_eq!(
            made.iter().filter(|one| one.is_some()).count(),
            1,
            "two spending at once both spent: {made:?}"
        );

        let killed = tempfile::tempdir().expect("a folder");
        let dies = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            budget().spend(killed.path(), |allowance| {
                allowance.take(4_096).expect("a block");
                panic!("killed part way");
            })
        }));
        assert!(dies.is_err());
        assert_eq!(
            budget().spent(killed.path()),
            (20_480, 0),
            "a making killed part way left its reservation uncounted"
        );

        let ahead = tempfile::tempdir().expect("a folder");
        let later = SystemTime::now() + DAY * 30;
        let ms = later
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("after 1970")
            .as_millis();
        std::fs::write(ahead.path().join(LEDGER), format!("x {ms} 16384 c\n")).expect("a ledger");
        let copies = budget();
        assert_eq!(copies.spent(ahead.path()), (16_384, 0), "a later entry was not counted");
        assert_eq!(copies.spend(ahead.path(), write(8_192)), None);
        copies.later(DAY);
        assert_eq!(
            copies.spend(ahead.path(), write(8_192)),
            Some(8_192),
            "an entry dated after now was counted past a day"
        );
    }

    /// The Zen stand-in's profile for `browser`, read as a search reads it.
    fn zen_profile(browser: &Browser) -> Profile {
        Profile {
            browser: "Zen".to_string(),
            family: Family::Firefox,
            name: "scratch".to_string(),
            program: None,
            history: Some(browser.path.clone()),
            bookmarks: None,
        }
    }

    /// `copy` made as if `by` ago, so the page search makes it again.
    fn aged(copy: &Path, by: Duration) {
        std::fs::File::options()
            .write(true)
            .open(copy)
            .and_then(|file| file.set_modified(SystemTime::now() - by))
            .expect("an older copy");
    }

    /// **Past the day's budget no copy is made, and the copy on disk answers** (D233): a first
    /// copy and a page search spend one budget; with 1,792 bytes of it left (less than a block)
    /// the page search's making of a stale copy writes nothing, and its
    /// answers come from the copy already made, its record kept; once the window gives the
    /// bytes back, the next making brings the copy up to its source.
    #[test]
    fn past_the_days_budget_no_copy_is_made_and_the_copy_on_disk_answers() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile_dir = dir.path().join("profile");
        std::fs::create_dir_all(&profile_dir).expect("a profile");
        let browser = Browser::new(&profile_dir.join("places.sqlite"), 4096);
        browser.visit_many(50, "old");
        let profile = zen_profile(&browser);
        let scratch = dir.path().join("copies");
        let copies = CopyBudget::within(1_000_000, 600_000, DAY, Duration::ZERO);
        let history = Want {
            history: true,
            bookmarks: false,
        };
        let urls = |hits: Vec<Hit>| hits.into_iter().map(|hit| hit.url).collect::<Vec<_>>();
        let found = urls(from_profile(&profile, "old", history, &scratch, &copies));
        assert!(found.iter().any(|url| url.contains("old.example")), "{found:?}");
        let (first, _) = copies.spent(&scratch);
        assert!(first > 0, "the first copy was not counted");
        // Every byte of the day but 1,792 spent: less than a block.
        let rest = 1_000_000 - first - 1_792;
        assert_eq!(copies.spend(&scratch, write(rest)), Some(rest));
        browser.visit_many(50, "new");
        let copy = copy_path(&browser.path, &scratch);
        aged(&copy, STALE_AFTER * 2);
        let found = urls(from_profile(&profile, "example", history, &scratch, &copies));
        assert_eq!(
            copies.spent(&scratch).0,
            1_000_000 - 1_792,
            "a making past the budget wrote"
        );
        assert!(Made::read(&copy).is_some(), "the copy's record was dropped");
        assert!(
            found.iter().any(|url| url.contains("old.example")),
            "the copy on disk did not answer: {found:?}"
        );
        assert!(
            !found.iter().any(|url| url.contains("new.example")),
            "a copy was made past the budget: {found:?}"
        );
        copies.later(DAY);
        let found = urls(from_profile(&profile, "new", history, &scratch, &copies));
        assert!(
            found.iter().any(|url| url.contains("new.example")),
            "the copy was not made once the budget gave bytes back: {found:?}"
        );
    }

    /// **A renewal past its budget writes nothing** (D231 a inside D233): with 8 KB of it left and
    /// a browser that changed more than that, the renewal does not begin, so the copy and its
    /// record stay as they were and still answer what they hold (the page newer than them is
    /// not vouched for); the page search's next making brings the copy up to its source.
    #[test]
    fn a_renewal_past_its_budget_writes_nothing_and_the_copy_as_it_was_answers() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile_dir = dir.path().join("profile");
        std::fs::create_dir_all(&profile_dir).expect("a profile");
        let browser = Browser::new(&profile_dir.join("places.sqlite"), 4096);
        browser.visit_many(300, "old");
        let scratch = dir.path().join("copies");
        let copy = readable_copy(&browser.path, &scratch, STALE_AFTER).expect("a copy");
        browser.visit_many(300, "new");
        let profiles = [zen_profile(&browser)];
        let copies = CopyBudget::within(u64::MAX, 8192, DAY, Duration::ZERO);
        let forms = crate::uia::history_forms("https://new.example/page/299");
        let summoned = SystemTime::now() + Duration::from_secs(3600);
        assert!(
            !visited_in(&profiles, "Zen", &forms, &scratch, summoned, &copies),
            "a page newer than the copy was vouched for past the budget"
        );
        assert_eq!(copies.spent(&scratch), (0, 0), "a renewal past its budget wrote");
        assert!(Made::read(&copy).is_some(), "the copy's record was dropped");
        let old = crate::uia::history_forms("https://old.example/page/299");
        assert!(
            visited_in(&profiles, "Zen", &old, &scratch, summoned, &copies),
            "the copy as it was did not answer"
        );
        readable_copy(&browser.path, &scratch, Duration::ZERO).expect("made whole");
        assert!(holds_at(&copy, Family::Firefox, &forms));
    }

    /// **A spent renewal budget stops copies** (CB1B C1): with 1,792 bytes of renewals left,
    /// five rounds of visits, each followed by a renewal and the page search's making within five
    /// minutes of the last making: no making writes, the record stays, and the old copy is read;
    /// the newer visits are found only once a making may write again.
    #[test]
    fn a_spent_renewal_budget_stops_copies_and_keeps_the_record() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile_dir = dir.path().join("profile");
        std::fs::create_dir_all(&profile_dir).expect("a profile");
        let browser = Browser::new(&profile_dir.join("places.sqlite"), 4096);
        browser.visit_many(50, "old");
        let scratch = dir.path().join("copies");
        let profiles = [zen_profile(&browser)];
        let copies = CopyBudget::within(u64::MAX, 8_192 + 1_792, DAY, Duration::ZERO);
        let summoned = SystemTime::now() + Duration::from_secs(3600);
        let history = Want {
            history: true,
            bookmarks: false,
        };
        // The first copy, then renewals' budget spent to 1,792 bytes.
        from_profile(&profiles[0], "old", history, &scratch, &copies);
        assert_eq!(
            copies.renew(&scratch, Path::new("other"), write(8_192)),
            Some(Some(8_192))
        );
        let copy = copy_path(&browser.path, &scratch);
        let spent = copies.spent(&scratch);
        for round in 0..5 {
            browser.visit_many(50, &format!("round{round}"));
            let forms = crate::uia::history_forms(&format!("https://round{round}.example/page/49"));
            assert!(
                !visited_in(&profiles, "Zen", &forms, &scratch, summoned, &copies),
                "round {round}: a renewal ran past its budget"
            );
            assert!(Made::read(&copy).is_some(), "round {round}: the record was dropped");
            let found = from_profile(&profiles[0], "example", history, &scratch, &copies);
            assert!(
                found.iter().all(|hit| !hit.url.contains("round")),
                "round {round}: the page search made the copy: {found:?}"
            );
            assert!(found.iter().any(|hit| hit.url.contains("old.example")));
            assert_eq!(copies.spent(&scratch), spent, "round {round}: a making wrote");
        }
    }

    /// **The record is dropped only at the first write that changes the copy** (CB1B M2): a whole
    /// making of an unchanged source with no log, its journal in flight from the moment the
    /// database was compared, gives up with nothing written, its record kept and the copy
    /// answered; a fold that writes nothing (its pages already in the copy) and meets the log
    /// started over gives up the same way.
    #[test]
    fn a_making_that_writes_nothing_keeps_the_record() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        std::fs::write(&source, b"a history").expect("a source");
        let into = dir.path().join("copies");
        let copy = readable_copy(&source, &into, STALE_AFTER).expect("a copy");
        let mut hot = vec![0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
        hot.extend_from_slice(&[0; 20]);
        let journal = with_suffix(&source, "-journal");
        let commit = || std::fs::write(&journal, &hot).expect("a journal in flight");
        assert_eq!(
            resync(&source, &copy, &commit, &Allowance::unbounded()),
            Err(Failed::Stale)
        );
        assert!(Made::read(&copy).is_some(), "a whole making that wrote nothing dropped it");
        assert_eq!(std::fs::read(&copy).expect("the copy"), b"a history");
        std::fs::remove_file(&journal).expect("the journal gone");

        let browser = Browser::new(&dir.path().join("places.sqlite"), 4096);
        browser.visit_many(20, "site");
        let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
        let made = Made::read(&copy).expect("a record");
        let at = made.log.clone().expect("a log");
        // Changed in place (no page added), and the change already in the copy.
        browser
            .db
            .execute_batch("UPDATE moz_places SET title = 'https://site.example/page/X'")
            .expect("a change");
        let committed = frames(&browser.log(), &at).expect("the frames");
        let mut to = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&copy)
            .expect("the copy");
        fold(&browser.log(), &mut to, &committed, &Allowance::unbounded()).expect("folded");
        drop(to);
        let restart = || {
            browser.checkpoint("RESTART");
            browser.visit("https://after.example/");
        };
        assert_eq!(
            fold_since(&copy, &browser.log(), made, &at, &restart, &Allowance::unbounded()),
            Err(Failed::Stale)
        );
        assert!(Made::read(&copy).is_some(), "a fold that wrote nothing dropped it");
    }

    /// **A source on a clock behind this PC's is compared by this PC's clock** (CB1B m4): a
    /// source with no log whose write time is an hour behind (a share's server clock) and that
    /// is written again at its length with that same time is compared again at the next making,
    /// not skipped; a record this PC saw unchanged for longer than a tick is skipped.
    #[test]
    fn a_source_on_a_clock_behind_is_compared_by_this_pcs_clock() {
        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        std::fs::write(&source, b"first version").expect("a source");
        let behind = SystemTime::now() - Duration::from_secs(3600);
        let set = |when: SystemTime| {
            std::fs::File::options()
                .write(true)
                .open(&source)
                .and_then(|file| file.set_modified(when))
                .expect("a write time")
        };
        set(behind);
        let into = dir.path().join("copies");
        readable_copy(&source, &into, STALE_AFTER).expect("a copy");
        std::fs::write(&source, b"other version").expect("written again");
        set(behind);
        let again = readable_copy(&source, &into, Duration::ZERO).expect("the copy");
        assert_eq!(
            std::fs::read(&again).expect("the copy"),
            b"other version",
            "a write on a clock behind this PC's was skipped"
        );
    }

    /// **SQLite's lock bytes are never read** (CB1 m4): Chromium holds its history in exclusive
    /// locking mode, which keeps the bytes at 0x40000000 locked, and a read of a locked range
    /// through another handle is refused. A making steps over the page that holds them, which
    /// holds no data. Shown with the lock bytes put at 8 KB and locked as SQLite locks them.
    #[test]
    #[cfg(windows)]
    fn the_page_of_sqlites_lock_bytes_is_neither_read_nor_written() {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            event: *mut core::ffi::c_void,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LockFileEx(
                file: *mut core::ffi::c_void,
                flags: u32,
                reserved: u32,
                low: u32,
                high: u32,
                overlapped: *mut Overlapped,
            ) -> i32;
        }
        const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
        const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;

        let dir = tempfile::tempdir().expect("a folder");
        let source = dir.path().join("History");
        let bytes: Vec<u8> = (0..4 * 4096u32).map(|n| (n % 251) as u8 + 1).collect();
        std::fs::write(&source, &bytes).expect("a source");
        let holder = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&source)
            .expect("the browser's handle");
        let mut at = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 8192,
            offset_high: 0,
            event: std::ptr::null_mut(),
        };
        // SAFETY: the handle is live for the call, and the overlapped block is owned and
        // initialised; the lock is synchronous (it fails at once rather than wait).
        let locked = unsafe {
            LockFileEx(
                holder.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                512,
                0,
                &mut at,
            )
        };
        assert_ne!(locked, 0, "the lock bytes were not locked");
        let mut to = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.path().join("copy"))
            .expect("a copy");
        let none = std::collections::BTreeMap::new();
        assert!(
            mirror_past(&source, &mut to, &none, &Allowance::unbounded(), u64::MAX).is_err(),
            "a read of locked bytes was not refused"
        );
        mirror_past(&source, &mut to, &none, &Allowance::unbounded(), 8192)
            .expect("the pages around the lock bytes");
        let copied = std::fs::read(dir.path().join("copy")).expect("the copy");
        assert_eq!(copied.len(), bytes.len());
        assert!(copied[..8192] == bytes[..8192] && copied[12_288..] == bytes[12_288..]);
        drop(holder);
    }

    /// What the copies write while a browser browses: `FLASHRAIL_PLACES` (a scratch profile's
    /// history, never the person's) copied as a renewal would, every `FLASHRAIL_EVERY` seconds
    /// (60) for `FLASHRAIL_MINUTES` (10), each copy's bytes printed with the total. Ignored: it
    /// is a measurement, and it waits for minutes.
    ///
    /// ```text
    /// FLASHRAIL_PLACES=<scratch>\places.sqlite cargo test --lib browsers::tests::what_the_copies_cost_while_browsing -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn what_the_copies_cost_while_browsing() {
        let source = PathBuf::from(std::env::var("FLASHRAIL_PLACES").expect("a history to copy"));
        let number = |name: &str, or: u64| {
            std::env::var(name)
                .ok()
                .and_then(|text| text.parse().ok())
                .unwrap_or(or)
        };
        let (every, minutes) = (number("FLASHRAIL_EVERY", 60), number("FLASHRAIL_MINUTES", 10));
        let into = tempfile::tempdir().expect("a folder");
        let until = std::time::Instant::now() + Duration::from_secs(minutes * 60);
        let (mut copies, mut total, mut unanswered) = (0, 0, 0);
        while std::time::Instant::now() < until {
            copies += 1;
            match readable_copy_counted(&source, into.path(), Duration::ZERO) {
                Some((_, bytes)) => {
                    total += bytes;
                    println!("copy {copies}: {bytes} bytes");
                }
                None => {
                    unanswered += 1;
                    println!("copy {copies}: no copy to read");
                }
            }
            std::thread::sleep(Duration::from_secs(every));
        }
        println!(
            "{copies} copies every {every} s for {minutes} min: {total} bytes in all, \
             {unanswered} with no copy to read"
        );
        assert_eq!(unanswered, 0, "a making left no copy to read");
    }

    /// NTFS moves a file's write time at each write through a handle held open, unflushed and
    /// with its length unchanged, read back by path, for writes 50 ms apart. Not for two writes
    /// in one tick (CB1 M2, measured), so a source with no log is told unchanged by its bytes.
    #[test]
    #[cfg(windows)]
    fn a_write_through_an_open_handle_moves_its_write_time() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("held.sqlite");
        std::fs::write(&path, vec![0u8; 65_536]).expect("a file");
        let mut held = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&path)
            .expect("held open");
        let mut last = Seen::of(&path).expect("its facts");
        for n in 0..4u64 {
            std::thread::sleep(Duration::from_millis(50));
            held.seek(SeekFrom::Start(100 * (n + 1))).expect("a place");
            held.write_all(&[1, 2, 3]).expect("a write");
            let now = Seen::of(&path).expect("its facts");
            assert_eq!(now.len, last.len);
            assert_ne!(now.written, last.written, "write {n} left the write time where it was");
            last = now;
        }
    }

    /// A directory of this test's own, named after the test using it.
    ///
    /// Tests run at the same time as each other, and every one of these writes
    /// files. Sharing a directory would make them fail in whichever order they
    /// happened to interleave, which is the kind of flake nobody ever chases.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flashrail-browser-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    fn hit(title: &str, url: &str, bookmark: bool, visits: i64) -> Hit {
        Hit {
            title: title.to_string(),
            url: url.to_string(),
            browser: "Test".to_string(),
            bookmark,
            visits,
            icon: None,
        }
    }

    mod patterns {
        use super::*;

        /// Punctuation has to be punctuation.
        ///
        /// `%` and `_` are wildcards to SQL, so without escaping, typing a
        /// percent sign matches the entire history and an underscore matches
        /// any character at all. Both read as the search being broken.
        #[test]
        fn wildcards_are_escaped() {
            assert_eq!(like("100%"), r"%100\%%");
            assert_eq!(like("a_b"), r"%a\_b%");
            assert_eq!(like(r"back\slash"), r"%back\\slash%");
        }

        #[test]
        fn an_ordinary_word_is_wrapped_and_otherwise_left_alone() {
            assert_eq!(like("github"), "%github%");
        }

        #[test]
        fn the_host_is_what_a_site_is_called() {
            assert_eq!(host_of("https://www.example.com/a/b?c=d"), "example.com");
            assert_eq!(host_of("http://localhost:3000/x"), "localhost:3000");
            // Not every stored address has a scheme.
            assert_eq!(host_of("example.org/page"), "example.org");
        }
    }

    mod ranking {
        use super::*;

        /// The same page is usually in history many times and bookmarked too,
        /// and in more than one browser. One row per page is the whole point.
        #[test]
        fn one_row_per_address() {
            let out = rank(
                vec![
                    hit("Example", "https://example.com", false, 3),
                    hit("Example", "https://example.com", false, 3),
                    hit("Other example", "https://other.com", false, 1),
                    hit("Unmatched", "https://other.org", false, 1),
                ],
                "example",
                10,
            );

            assert_eq!(out.len(), 2);
        }

        /// **Pages rank through the index's matcher** (D217 d): a letter skipped still finds the
        /// page, a word of its address finds it, the words of a query in any order find it, and a
        /// page the matcher does not take is not shown however the database filtered it.
        #[test]
        fn a_page_is_matched_as_the_index_matches() {
            let titles = |query: &str| {
                rank(
                    vec![
                        hit("StreamNook", "https://streamnook.example/", false, 1),
                        hit("Zen Browser", "https://zen-browser.app/", false, 1),
                        hit("Inbox", "https://mail.example.com/inbox", false, 1),
                        hit("Unrelated", "https://other.org/", false, 1),
                    ],
                    query,
                    10,
                )
                .into_iter()
                .map(|hit| hit.title)
                .collect::<Vec<_>>()
            };
            assert_eq!(titles("strnook"), ["StreamNook"], "a skipped letter");
            assert_eq!(titles("streamnok"), ["StreamNook"], "a skipped letter");
            assert_eq!(titles("mail"), ["Inbox"], "a word of the address");
            assert_eq!(titles("browser zen"), ["Zen Browser"], "words in another order");
            assert!(titles("qqzzv").is_empty());
            let marked = answers("strnook", "StreamNook", "https://streamnook.example/")
                .expect("a match");
            assert_eq!(marked.title, [0, 1, 2, 6, 7, 8, 9]);
            let by_address =
                answers("mail", "Inbox", "https://mail.example.com/inbox").expect("a match");
            assert!(by_address.title.is_empty());
            assert_eq!(by_address.address, [8, 9, 10, 11]);
        }

        /// Saving a page is deliberate. Visiting one is not.
        #[test]
        fn a_saved_page_beats_a_visited_one_of_the_same_strength() {
            let out = rank(
                vec![
                    hit("Rust docs", "https://doc.rust-lang.org", false, 40),
                    hit("Rust docs", "https://rust-lang.org", true, 0),
                ],
                "rust docs",
                10,
            );

            assert!(out[0].bookmark, "the saved page did not come first");
        }

        /// But not at the cost of answering the question.
        #[test]
        fn a_better_match_still_beats_a_saved_page() {
            let out = rank(
                vec![
                    hit("Unrelated, mentions rust", "https://a.com/rust", true, 0),
                    hit("Rust", "https://b.com", false, 1),
                ],
                "rust",
                10,
            );

            assert_eq!(out[0].title, "Rust");
        }

        /// Within a band, how often somebody went there is the better signal.
        #[test]
        fn equal_matches_are_separated_by_how_often_they_were_visited() {
            let out = rank(
                vec![
                    hit("News", "https://rarely.com", false, 2),
                    hit("News", "https://daily.com", false, 900),
                ],
                "news",
                10,
            );

            assert_eq!(out[0].url, "https://daily.com");
        }

        #[test]
        fn the_limit_is_respected() {
            let many: Vec<Hit> = (0..50)
                .map(|i| hit("Page", &format!("https://example.com/{i}"), false, i))
                .collect();

            assert_eq!(rank(many, "page", 7).len(), 7);
        }
    }

    mod chromium_bookmark_file {
        use super::*;

        const TREE: &str = r#"{
          "roots": {
            "bookmark_bar": {
              "type": "folder",
              "name": "Bookmarks bar",
              "children": [
                { "type": "url", "name": "Rust", "url": "https://rust-lang.org" },
                {
                  "type": "folder",
                  "name": "Reading",
                  "children": [
                    { "type": "url", "name": "The Rust Book", "url": "https://doc.rust-lang.org/book" }
                  ]
                }
              ]
            },
            "other": {
              "type": "folder",
              "name": "Other",
              "children": [
                { "type": "url", "name": "Unrelated", "url": "https://example.com" }
              ]
            }
          }
        }"#;

        fn written(name: &str) -> PathBuf {
            let path = scratch(name).join("Bookmarks");
            std::fs::write(&path, TREE).expect("fixture written");
            path
        }

        /// Bookmarks nest, so a match can be at any depth.
        #[test]
        fn a_bookmark_inside_a_folder_is_found() {
            let found = chromium_bookmarks(&written("nested"), "rust book", "Test", None);

            assert_eq!(found.len(), 1);
            assert_eq!(found[0].url, "https://doc.rust-lang.org/book");
            assert!(found[0].bookmark);
        }

        /// Every root is walked, not only the bar.
        #[test]
        fn all_three_roots_are_read() {
            let found = chromium_bookmarks(&written("roots"), "unrelated", "Test", None);

            assert_eq!(found.len(), 1, "the other-bookmarks root was not read");
        }

        /// A folder called "Rust" is not a page, and offering it as one would
        /// give a row that cannot be opened.
        #[test]
        fn folders_are_not_offered_as_pages() {
            let found = chromium_bookmarks(&written("folders"), "reading", "Test", None);

            assert!(
                found.is_empty(),
                "a folder was returned as a page: {found:?}"
            );
        }

        #[test]
        fn a_file_that_is_not_there_is_not_an_error() {
            let missing = scratch("absent").join("Bookmarks");

            assert!(chromium_bookmarks(&missing, "anything", "Test", None).is_empty());
        }
    }

    mod reading_a_database {
        use super::*;

        /// A Chromium `History`, with only the columns that are read.
        fn chromium_history(at: &Path) {
            let db = rusqlite::Connection::open(at).expect("fixture database");
            db.execute_batch(
                "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER);
                 INSERT INTO urls (url, title, visit_count) VALUES
                   ('https://github.com', 'GitHub', 90),
                   ('https://github.com/rust-lang/rust', 'rust-lang/rust', 12),
                   ('https://example.com', 'Example', 3),
                   ('https://untitled.example', NULL, 1);",
            )
            .expect("fixture rows");
        }

        /// A Firefox `places.sqlite`, likewise.
        fn firefox_places(at: &Path) {
            let db = rusqlite::Connection::open(at).expect("fixture database");
            db.execute_batch(
                "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT,
                                          visit_count INTEGER, hidden INTEGER DEFAULT 0);
                 CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, fk INTEGER, type INTEGER, title TEXT);
                 INSERT INTO moz_places (id, url, title, visit_count, hidden) VALUES
                   (1, 'https://github.com', 'GitHub', 90, 0),
                   (2, 'https://redirect.example', 'Redirected', 40, 1),
                   (3, 'https://saved.example', 'Saved Page', 2, 0);
                 INSERT INTO moz_bookmarks (fk, type, title) VALUES (3, 1, 'Saved Page');",
            )
            .expect("fixture rows");
        }

        fn profile(family: Family, dir: &Path) -> Profile {
            match family {
                Family::Chromium => {
                    let history = dir.join("History");
                    chromium_history(&history);
                    Profile {
                        browser: "Test".into(),
                        family,
                        name: "Default".into(),
                        program: None,
                        history: Some(history),
                        bookmarks: None,
                    }
                }
                Family::Firefox => {
                    let places = dir.join("places.sqlite");
                    firefox_places(&places);
                    Profile {
                        browser: "Test".into(),
                        family,
                        name: "default".into(),
                        program: None,
                        history: Some(places.clone()),
                        bookmarks: Some(places),
                    }
                }
            }
        }

        /// [`from_profile`] with no budget to mind.
        fn read(it: &Profile, query: &str, want: Want, scratch: &Path) -> Vec<Hit> {
            from_profile(it, query, want, scratch, &CopyBudget::unbounded())
        }

        #[test]
        fn a_chromium_history_is_searched_by_title_and_by_address() {
            let dir = scratch("chromium-read");
            let it = profile(Family::Chromium, &dir);

            let by_title = read(&it, "GitHub", Want::default(), &dir.join("copies"));
            assert!(
                !by_title.is_empty(),
                "nothing matched a title that is there"
            );

            let by_url = read(&it, "rust-lang", Want::default(), &dir.join("copies"));
            assert!(
                !by_url.is_empty(),
                "nothing matched an address that is there"
            );
        }

        /// **A letter skipped still reaches the page in the database** (D217 d): the coarse
        /// filter asks for the letters in order, and the matcher takes the page.
        #[test]
        fn a_page_typed_with_a_letter_skipped_is_found() {
            let dir = scratch("chromium-skipped");
            let it = profile(Family::Chromium, &dir);
            let titles = |query: &str| {
                rank(read(&it, query, Want::default(), &dir.join("copies")), query, 10)
                    .into_iter()
                    .map(|hit| hit.title)
                    .collect::<Vec<_>>()
            };
            assert_eq!(titles("gthub").first().map(String::as_str), Some("GitHub"));
            assert!(titles("rustlang").contains(&"rust-lang/rust".to_string()));
            assert!(titles("qqzzv").is_empty());
        }

        /// A page can be stored with no title, and an empty row is unusable.
        #[test]
        fn a_page_with_no_title_falls_back_to_its_address() {
            let dir = scratch("chromium-untitled");
            let it = profile(Family::Chromium, &dir);

            let found = read(
                &it,
                "untitled.example",
                Want::default(),
                &dir.join("copies"),
            );

            assert_eq!(found.len(), 1);
            assert_eq!(found[0].title, "https://untitled.example");
        }

        /// Firefox marks redirects and framed pages hidden. Nobody went there
        /// on purpose and nobody would recognise them in a list.
        #[test]
        fn firefox_hidden_visits_are_left_out() {
            let dir = scratch("firefox-hidden");
            let it = profile(Family::Firefox, &dir);

            let found = read(&it, "Redirected", Want::default(), &dir.join("copies"));

            assert!(found.is_empty(), "a hidden visit was offered: {found:?}");
        }

        /// Firefox keeps bookmarks in the same file, so both come from one read.
        #[test]
        fn a_firefox_bookmark_comes_back_marked_as_saved() {
            let dir = scratch("firefox-saved");
            let it = profile(Family::Firefox, &dir);

            let found = read(&it, "Saved Page", Want::default(), &dir.join("copies"));

            assert!(
                found.iter().any(|h| h.bookmark),
                "the bookmark was not marked: {found:?}"
            );
        }

        /// Turning one off has to actually stop reading it.
        #[test]
        fn asking_for_only_bookmarks_does_not_return_history() {
            let dir = scratch("firefox-only-saved");
            let it = profile(Family::Firefox, &dir);

            let found = read(
                &it,
                "GitHub",
                Want {
                    history: false,
                    bookmarks: true,
                },
                &dir.join("copies"),
            );

            assert!(
                found.is_empty(),
                "history came back with history switched off: {found:?}"
            );
        }

        /// The original is somebody else's file and is never opened.
        #[test]
        fn the_original_is_read_through_a_copy() {
            let dir = scratch("copy-made");
            let copies = dir.join("copies");
            let it = profile(Family::Chromium, &dir);

            let _ = read(&it, "GitHub", Want::default(), &copies);

            let made: Vec<_> = std::fs::read_dir(&copies)
                .expect("the copy directory")
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();

            assert!(
                made.iter().any(|name| name.ends_with("History")),
                "no copy was taken, so the original was read directly: {made:?}",
            );
        }
    }

    mod copies {
        use super::*;

        #[test]
        fn a_fresh_copy_is_reused_rather_than_taken_again() {
            let dir = scratch("copy-reuse");
            let source = dir.join("data.sqlite");
            std::fs::write(&source, b"first").expect("source written");

            let into = dir.join("copies");
            let once = readable_copy(&source, &into, Duration::from_secs(300)).expect("a copy");

            // If the copy were taken again, it would carry the new contents.
            std::fs::write(&source, b"second").expect("source rewritten");
            let twice = readable_copy(&source, &into, Duration::from_secs(300)).expect("a copy");

            assert_eq!(once, twice);
            assert_eq!(std::fs::read(&twice).expect("read back"), b"first");
        }

        #[test]
        fn a_stale_copy_is_taken_again() {
            let dir = scratch("copy-stale");
            let source = dir.join("data.sqlite");
            std::fs::write(&source, b"first").expect("source written");

            let into = dir.join("copies");
            readable_copy(&source, &into, Duration::from_secs(300)).expect("a copy");

            std::fs::write(&source, b"second").expect("source rewritten");
            // Nothing can be fresher than no age at all.
            let again = readable_copy(&source, &into, Duration::ZERO).expect("a copy");

            assert_eq!(std::fs::read(&again).expect("read back"), b"second");
        }

        /// Two files with the same name must not become one copy.
        ///
        /// Every Firefox profile calls its database `places.sqlite`, and two
        /// browsers both call theirs `History`, so the name alone collides and
        /// one profile would be answering for another.
        #[test]
        fn two_profiles_with_the_same_file_name_get_their_own_copies() {
            let dir = scratch("copy-collide");
            let one = dir.join("a");
            let two = dir.join("b");
            std::fs::create_dir_all(&one).expect("a");
            std::fs::create_dir_all(&two).expect("b");
            std::fs::write(one.join("places.sqlite"), b"one").expect("written");
            std::fs::write(two.join("places.sqlite"), b"two").expect("written");

            let into = dir.join("copies");
            let first =
                readable_copy(&one.join("places.sqlite"), &into, STALE_AFTER).expect("a copy");
            let second =
                readable_copy(&two.join("places.sqlite"), &into, STALE_AFTER).expect("a copy");

            assert_ne!(first, second);
            assert_eq!(std::fs::read(&first).expect("read back"), b"one");
            assert_eq!(std::fs::read(&second).expect("read back"), b"two");
        }

        /// The newest pages live in the write-ahead log, not in the database
        /// beside it, so a copy without it stops at the last checkpoint.
        #[test]
        fn the_write_ahead_log_is_copied_too() {
            let dir = scratch("copy-wal");
            let browser = Browser::new(&dir.join("places.sqlite"), 4096);
            browser.visit("https://in-the-log.example/");

            let into = dir.join("copies");
            let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");

            assert_eq!(
                titles_in(&copy, &["https://in-the-log.example/"]),
                [Some("https://in-the-log.example/".into())]
            );
        }

        /// A log the copy kept in an earlier layout would be replayed against pages it does
        /// not belong to: it goes when the copy is made again, and the browser closing (its log
        /// folded into its database and removed) leaves the copy reading what it did.
        #[test]
        fn a_log_that_is_no_longer_there_is_cleared_from_the_copy() {
            let dir = scratch("copy-wal-gone");
            let browser = Browser::new(&dir.join("places.sqlite"), 4096);
            browser.visit("https://a.example/");

            let into = dir.join("copies");
            let copy = readable_copy(&browser.path, &into, STALE_AFTER).expect("a copy");
            std::fs::write(with_suffix(&copy, "-wal"), b"a log of another layout")
                .expect("a leftover log");

            let source = browser.path.clone();
            drop(browser);
            assert!(
                !with_suffix(&source, "-wal").exists(),
                "the browser kept its log"
            );
            readable_copy(&source, &into, Duration::ZERO).expect("a copy");

            assert!(
                std::fs::metadata(with_suffix(&copy, "-wal")).map_or(true, |meta| meta.len() == 0),
                "a log from an earlier copy was left in place",
            );
            assert_eq!(
                titles_in(&copy, &["https://a.example/"]),
                [Some("https://a.example/".into())]
            );
        }

        #[test]
        fn a_source_that_is_not_there_gives_nothing() {
            let dir = scratch("copy-absent");

            assert!(
                readable_copy(&dir.join("nothing"), &dir.join("copies"), STALE_AFTER).is_none()
            );
        }
    }

    mod searching {
        use super::*;

        #[test]
        fn an_empty_query_reads_nothing() {
            let dir = scratch("search-empty");

            let copies = CopyBudget::unbounded();
            assert!(search("", 10, Want::default(), &dir, &copies).is_empty());
            assert!(search("   ", 10, Want::default(), &dir, &copies).is_empty());
        }

        /// Both switched off means the feature is off, so no file is touched.
        #[test]
        fn wanting_neither_reads_nothing() {
            let dir = scratch("search-neither");
            let want = Want {
                history: false,
                bookmarks: false,
            };

            assert!(search("github", 10, want, &dir, &CopyBudget::unbounded()).is_empty());
            assert!(!dir.join("copies").exists(), "a copy was taken anyway");
        }
    }

    /// A copy nobody claims is deleted once it is old enough.
    ///
    /// Nothing ever deleted these. One of them on this machine is 31 MB, and
    /// every one is a copy of somebody's browsing history, kept in Flashrail's own
    /// data directory for a browser they may have uninstalled months ago.
    #[test]
    fn an_orphaned_copy_is_swept() {
        let dir = scratch("sweep-orphan");
        let orphan = dir.join("abc123-History");
        std::fs::write(&orphan, b"old history").expect("written");

        // Nothing is kept for any length of time, so "old enough" is now.
        super::sweep(&dir, &[], Duration::ZERO);

        assert!(!orphan.exists(), "an orphaned copy was kept");
    }

    /// A copy a live profile claims is kept however old it is.
    #[test]
    fn a_claimed_copy_is_kept() {
        let dir = scratch("sweep-claimed");
        let claimed = dir.join("abc123-History");
        std::fs::write(&claimed, b"still in use").expect("written");

        super::sweep(&dir, &[claimed.clone()], Duration::ZERO);

        assert!(claimed.exists(), "a copy still in use was deleted");
    }

    /// A recent orphan is left alone.
    ///
    /// A browser mid-upgrade, or a profile on a drive that is unplugged this
    /// minute, looks gone. The day of grace is what stops a sweep during one
    /// of those moments throwing away a copy that is wanted again in an hour.
    #[test]
    fn a_fresh_orphan_is_given_its_grace() {
        let dir = scratch("sweep-fresh");
        let fresh = dir.join("abc123-History");
        std::fs::write(&fresh, b"copied a moment ago").expect("written");

        super::sweep(&dir, &[], Duration::from_secs(60 * 60 * 24));

        assert!(fresh.exists(), "a copy made moments ago was swept");
    }

    /// The write-ahead log goes with its database rather than on its own.
    #[test]
    fn a_log_is_kept_with_the_database_it_belongs_to() {
        let dir = scratch("sweep-wal");
        let db = dir.join("abc123-History");
        let wal = dir.join("abc123-History-wal");
        std::fs::write(&db, b"database").expect("written");
        std::fs::write(&wal, b"log").expect("written");

        super::sweep(&dir, &[db.clone()], Duration::ZERO);

        assert!(db.exists());
        assert!(
            wal.exists(),
            "the log was swept out from under its database"
        );
    }

    /// And a log whose database is gone goes with it.
    #[test]
    fn a_log_with_no_database_left_is_swept_too() {
        let dir = scratch("sweep-lone-wal");
        let wal = dir.join("abc123-History-wal");
        std::fs::write(&wal, b"log").expect("written");

        super::sweep(&dir, &[], Duration::ZERO);

        assert!(!wal.exists(), "a log with nothing to belong to was kept");
    }
}
