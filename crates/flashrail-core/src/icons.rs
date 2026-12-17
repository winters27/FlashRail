//! Application icons, pulled out of the shell.
//!
//! Windows hands out icons as `HICON` handles, which are GDI objects rather
//! than image files, so getting a PNG out of one means asking GDI for the raw
//! device-independent bits and encoding them here.
//!
//! Results are cached, including failures: a shortcut that yields no icon
//! yields none every time, and re-asking the shell on every keystroke would be
//! a lot of COM work for a known answer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// How many icons are kept.
///
/// Was unbounded, which is a slow leak rather than a cache: every row ever
/// scrolled past left a base64 PNG behind for the life of the process, and a
/// machine with fourteen hundred indexed entries can eventually hold all of
/// them. A few hundred covers everything a person actually launches, several
/// times over, and re-extracting one that fell out is a millisecond.
const CAPACITY: usize = 512;

/// What the kept icons may hold between them, as [`held_by`] counts them: the coldest go past
/// it as they go past [`CAPACITY`]. A memory trim lets none go (the registry's `RowIcons`), so
/// a summon after one draws whatever row it meets from here. 512 icons of the sizes a hands-on
/// run saved (4.3 to 4.6 KB of text on average) are about 2.4 MB, so the count is met first;
/// this holds when larger pictures crowd in (a picture file's is up to 32 KiB of text).
const HELD_MOST: usize = 3 * 1024 * 1024;

/// One cached answer, and when it was last wanted.
///
/// The stamp is what makes eviction pick something cold. Evicting by
/// insertion order instead would throw out the icon of the app you open every
/// day the moment you scrolled past five hundred you do not.
struct Entry {
    /// Shared, so a snapshot of the cache for a write copies pointers, not pictures.
    icon: Option<Arc<str>>,
    used: u64,
    /// When the file the icon came from was last written.
    ///
    /// Kept so a remembered icon can be told from a stale one. An application
    /// that updates gets a new icon and the same path, so a cache keyed on the
    /// path alone would show the old one until something evicted it, which for
    /// something you launch every day is never.
    ///
    /// Zero when the file could not be stat-ed, which is treated as "cannot be
    /// checked" rather than "unchanged": the entry is then only trusted for
    /// this run.
    stamped: u64,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, Entry>,
    /// Monotonic, so "least recently used" is just the smallest.
    clock: u64,
    /// Whether anything has changed since the last save.
    dirty: bool,
    /// Moved on by every change, so a write that began before one does not mark the cache clean.
    version: u64,
}

/// Icons, extracted once and remembered across runs.
///
/// A managed service rather than a `static`, which is what rule 2 refuses.
///
/// ## Why it is on disk
///
/// Extraction is shell and GDI calls: about a millisecond each, which is
/// nothing until the first list of a run asks for thirty of them at once and
/// every one of those is work the last run already did. The file is written
/// when the launcher is put away, which is the moment nobody is waiting.
pub struct Icons {
    cache: Mutex<Cache>,
    /// Where the icons are kept between runs, when there is anywhere to keep
    /// them. `None` in tests, which then behave exactly as before.
    file: Option<PathBuf>,
    /// Held for each write of the file, so two writers (the hide's save and a trim's) never
    /// share the staging file.
    writing: Mutex<()>,
    /// Held across each extraction and nothing else: one at a time, and never with the cache's
    /// lock, so a caller asking for an icon already kept never waits behind one being made.
    extracting: Mutex<()>,
    /// Held across each thumbnail of a picture file (`thumbnail`) and nothing else: one at a
    /// time (thumbnails side by side were never measured, and a transient failure would be
    /// kept), and apart from `extracting`. A gate alone does not keep a slow thumbnail (a
    /// process's first takes half a second or more while the shell loads its decoders) from a
    /// program's icon: a read waiting here still holds one of its volume's places in its table
    /// of reads. So the launcher reads picture files' icons in a table of their own
    /// (`Core::thumbnail_reads`, chosen by [`thumbnailed_name`]), and only those wait here.
    thumbnailing: Mutex<()>,
    /// The picture made of each place an icon is drawn from (`file,index,stamp`, the file in
    /// lower case and when it was last written), shared by every path drawn from it while any
    /// is kept: weak, so it keeps no picture in use. A weak handle still keeps its picture's
    /// text allocated, so the map is emptied with the cache and pruned past `SHARED_MOST`.
    shared: Mutex<HashMap<String, std::sync::Weak<str>>>,
    /// Whether memory was let go since the file was read: from then on a save keeps what the
    /// file holds and memory does not, so a trim never shrinks the file to what was drawn since.
    trimmed: std::sync::atomic::AtomicBool,
    /// While set, every extraction fails after the shell has given the icon's handle: the handle
    /// is destroyed and no picture made, so the failure path a busy machine takes runs for real
    /// (the miss kept like any other). For a cycle case that must reach that path (L1FIX7 M13);
    /// nothing in the app sets it.
    failing: std::sync::atomic::AtomicBool,
}

impl Icons {
    pub fn new(file: Option<PathBuf>) -> Self {
        Self {
            cache: Mutex::new(Cache::default()),
            file,
            writing: Mutex::new(()),
            extracting: Mutex::new(()),
            thumbnailing: Mutex::new(()),
            shared: Mutex::new(HashMap::new()),
            trimmed: std::sync::atomic::AtomicBool::new(false),
            failing: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Makes every extraction from now on fail after the shell gave its handle, or no longer.
    pub fn fail_after_the_handle(&self, failing: bool) {
        self.failing
            .store(failing, std::sync::atomic::Ordering::SeqCst);
    }

    /// The cache, its lock recovered if a panic poisoned it.
    ///
    /// Poisoning is recovered from rather than propagated. The map is only ever left
    /// mid-insert, so the worst a recovered lock holds is a missing entry, which the next call
    /// fills in; `expect` here would make one bad icon poison the cache for the life of the
    /// process. Same reasoning as `clipboard::monitor::store`.
    fn held(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A `data:` URI for the icon of a file, or `None` if it has none.
    ///
    /// The file is stat-ed with no lock held, because the stat is what waits when the file is on
    /// a share that has stopped answering. The cache's lock is held only to read and to insert,
    /// never across the stat or an extraction. Extractions are one at a time, behind a gate of
    /// their own: concurrent GDI work can fail transiently, which the cache would then make
    /// permanent, and an extraction is a millisecond of shell and GDI calls on a path the stat
    /// has just shown to be there. A picture file's icon is its own picture: a `.png` of at
    /// most 512 KiB made small here (`small_png`), read with no gate; any other the shell's
    /// thumbnail of it (`thumbnail`), made one at a time behind a second gate; one with no
    /// thumbnail draws its type's icon. The launcher asks for picture files' icons through a
    /// table of reads of their own (`Core::thumbnail_reads`), so a slow thumbnail never holds a
    /// place a program's icon is read in.
    pub fn data_uri(&self, path: &str) -> Option<String> {
        let stamped = written_at(path);
        if let Some(kept) = self.kept(path, stamped) {
            return kept;
        }

        let failing = self.failing.load(std::sync::atomic::Ordering::SeqCst);
        // A picture file's own picture first. A `.png` of at most 512 KiB (a packaged app's
        // logo, an extension command's icon) is made small here, with no gate, so it never
        // waits behind a slow thumbnail; any other, and a `.png` that does not decode, is the
        // shell's thumbnail, behind a gate of its own (the launcher reads these in a table of
        // their own, so only they wait at it). With none, its type's icon below, as any
        // document's.
        let picture = thumbnailed(path);
        let small = if picture && !failing {
            small_png(path)
        } else {
            None
        };
        let thumbnail: Option<Arc<str>> = if let Some(png) = small {
            Some(Arc::from(format!("data:image/png;base64,{}", base64_encode(&png))))
        } else if picture {
            let _thumbnailing = self.thumbnailing.lock().unwrap_or_else(|e| e.into_inner());
            // Another caller may have made this very thumbnail while this one waited its turn.
            if let Some(kept) = self.kept(path, stamped) {
                return kept;
            }
            thumbnail(path, failing)
        } else {
            None
        };
        let icon = match thumbnail {
            Some(icon) => Some(icon),
            None => {
                let _extracting = self.extracting.lock().unwrap_or_else(|e| e.into_inner());
                // Another caller may have extracted this very icon while this one waited its
                // turn.
                if let Some(kept) = self.kept(path, stamped) {
                    return kept;
                }
                extract(path, failing, &|file: &str, index: i32| {
                    self.from_source(file, index, failing)
                })
            }
        };
        let mut cache = self.held();
        cache.clock += 1;
        let now = cache.clock;
        let entry = Entry {
            icon: icon.clone(),
            used: now,
            stamped,
        };
        evict_if_full(&mut cache, path, held_by(path, &entry));
        cache.entries.insert(path.to_string(), entry);
        cache.dirty = true;
        cache.version += 1;

        icon.map(|icon| icon.to_string())
    }

    /// The picture of the icon `index` of `file`, made once and shared by every path drawn from
    /// that place while any is kept: folders, shortcuts to one program and `file,index`
    /// references draw from one place (one hands-on run's 26 folders drew one picture). Keyed
    /// with when `file` was last written too, so a program updated since makes its picture
    /// again rather than handing back the old one under the new stamp. Called with the
    /// extraction's gate held. While extractions fail on purpose, nothing is reused.
    #[cfg(windows)]
    fn from_source(&self, file: &str, index: i32, failing: bool) -> Option<Arc<str>> {
        let key = format!("{},{index},{}", file.to_lowercase(), written_at(file));
        let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !failing {
            if let Some(kept) = shared.get(&key).and_then(std::sync::Weak::upgrade) {
                return Some(kept);
            }
        }
        let hicon = icon_at_size(file, index)?;
        let png = picture_of(hicon, failing);
        // SAFETY: extracted just above and not used again.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(hicon);
        }
        let icon: Arc<str> = Arc::from(format!("data:image/png;base64,{}", base64_encode(&png?)));
        // A weak handle keeps its picture's text allocated: the places no path keeps go here.
        if shared.len() >= SHARED_MOST {
            shared.retain(|_, one| one.strong_count() > 0);
        }
        shared.insert(key, Arc::downgrade(&icon));
        Some(icon)
    }

    #[cfg(not(windows))]
    fn from_source(&self, _file: &str, _index: i32, _failing: bool) -> Option<Arc<str>> {
        None
    }

    /// What is remembered for `path` while the file behind it is still the one it was made from.
    fn kept(&self, path: &str, stamped: u64) -> Option<Option<String>> {
        let mut cache = self.held();
        let fresh = cache
            .entries
            .get(path)
            // A remembered icon is only good while the file behind it has not been written
            // since. Zero means the file could not be stat-ed, in which case nothing can be
            // concluded and the entry is refreshed.
            .is_some_and(|entry| entry.stamped != 0 && entry.stamped == stamped);
        if !fresh {
            return None;
        }
        // Counted once for each answer, as the file's stamps are read back.
        cache.clock += 1;
        let now = cache.clock;
        let entry = cache.entries.get_mut(path)?;
        entry.used = now;
        Some(entry.icon.as_deref().map(str::to_string))
    }

    /// What is remembered for `path`, as it was last made, without statting the file or making
    /// anything: for the launcher's UI thread, which draws a row's icon from it in the row's
    /// first frame and still asks [`Icons::data_uri`], which checks the file. It waits for the
    /// cache's lock, which is held only to read or insert and never across a stat, a file read
    /// or an extraction, so the wait is short and bounded; a `try_lock` would miss whenever a
    /// read for another row holds it that instant. `None` when nothing is remembered or the
    /// path has no icon.
    pub fn peek(&self, path: &str) -> Option<Arc<str>> {
        let cache = self.held();
        cache.entries.get(path)?.icon.clone()
    }

    /// Remembers `icon` for `path` as an extraction would, for the cases that cannot extract.
    #[cfg(test)]
    pub(crate) fn remember(&self, path: &str, icon: &str) {
        let mut cache = self.held();
        cache.clock += 1;
        let used = cache.clock;
        let entry = Entry {
            icon: Some(Arc::from(icon)),
            used,
            stamped: 1,
        };
        evict_if_full(&mut cache, path, held_by(path, &entry));
        cache.entries.insert(path.to_string(), entry);
        cache.dirty = true;
        cache.version += 1;
    }

    /// What the remembered icons hold: each path and its PNG as base64 text. Zero while the
    /// lock is held elsewhere, which is never for long (an extraction is a millisecond).
    pub fn bytes(&self) -> usize {
        let Ok(cache) = self.cache.try_lock() else {
            return 0;
        };
        self.bytes_of(&cache)
    }

    fn bytes_of(&self, cache: &Cache) -> usize {
        let per = std::mem::size_of::<(String, Entry)>();
        // The shared pictures' map, its keys and handles (the pictures are the entries' own,
        // counted below); zero while an extraction holds it.
        let shared = self.shared.try_lock().map_or(0, |shared| {
            shared.capacity() * std::mem::size_of::<(String, std::sync::Weak<str>)>()
                + shared.keys().map(String::capacity).sum::<usize>()
        });
        shared + cache.entries.capacity() * per
            + cache
                .entries
                .iter()
                .map(|(path, entry)| {
                    // The shared text's own counts are two words before it.
                    path.capacity() + entry.icon.as_ref().map_or(0, |icon| icon.len() + 16)
                })
                .sum::<usize>()
    }

    /// Lets go of every remembered icon, after writing what changed to the file the next run
    /// reads; the file keeps the rest, and later saves add to it. A later ask extracts again (a
    /// millisecond each). `None` while a write holds its guard, or when an icon was made while
    /// the write ran: it is not in the file yet, so nothing is let go. No memory trim calls it:
    /// the row icons are kept at every level, within `HELD_MOST` (the registry's `RowIcons`).
    pub fn forget(&self) -> Option<usize> {
        self.forget_with(|| {})
    }

    /// [`Icons::forget`] with `between` run after the write and before the cache is let go, so a
    /// case can make an icon in that gap.
    fn forget_with(&self, between: impl FnOnce()) -> Option<usize> {
        // Busy is asked first, so nothing below waits behind a write.
        let _writing = self.writing.try_lock().ok()?;
        let written = self.write();
        between();
        let mut cache = self.cache.try_lock().ok()?;
        if cache.version != written {
            return None;
        }
        let held = self.bytes_of(&cache);
        cache.entries = HashMap::new();
        // Each weak handle kept its picture's text allocated; every path's picture is let go.
        if let Ok(mut shared) = self.shared.try_lock() {
            *shared = HashMap::new();
        }
        self.trimmed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Some(held)
    }

    /// Reads what the last run extracted.
    ///
    /// Silent about everything: a cache that cannot be read is a slower first
    /// list, which is what would have happened anyway. Never called before the
    /// hotkey is answered, for the reason `verify-source` checks.
    pub fn warm(&self) {
        let Some(file) = self.file.as_ref() else {
            return;
        };

        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };

        let Ok(saved) = serde_json::from_str::<Vec<Saved>>(&text) else {
            return;
        };

        let Ok(mut cache) = self.cache.lock() else {
            return;
        };

        // The file is newest first, so the first is the most recently used: given the highest
        // stamp, it is the last to be evicted.
        let read = saved.len().min(CAPACITY);
        let mut held = 0;
        for (at, one) in saved.into_iter().take(CAPACITY).enumerate() {
            // A picture file an earlier version kept whole: made again, small, when next asked.
            if one.icon.as_deref().is_some_and(too_large) {
                continue;
            }
            let entry = Entry {
                icon: one.icon.map(Arc::from),
                used: (read - at) as u64,
                stamped: one.stamped,
            };
            // Newest first, so what the byte cap leaves out is what was used longest ago.
            held += held_by(&one.path, &entry);
            if held > HELD_MOST {
                break;
            }
            cache.entries.insert(one.path, entry);
        }

        // Past every stamp given above (the first read was given `read`), so the next icon used
        // is the newest even when some were left out.
        cache.clock = read as u64;
        crate::say!("icons: {} read from last run", cache.entries.len());
    }

    /// Writes what has been extracted, if anything has changed.
    ///
    /// Called when the launcher is put away, which is the moment nobody is
    /// waiting for anything. Writing on every insert would mean a megabyte of
    /// base64 written while somebody scrolls.
    ///
    /// One write at a time, whoever asks: the hide's save and a trim's both
    /// come through here.
    pub fn save(&self) {
        let _writing = self.writing.lock().unwrap_or_else(|p| p.into_inner());
        self.write();
    }

    /// The write itself, with `writing` held by the caller. Gives the cache's version it
    /// looked at, so a caller can tell whether anything changed since.
    ///
    /// Nothing is read or allocated unless something changed: the cache's lock is held only to
    /// copy its rows (the pictures are shared text, so a pointer each), and the file is read
    /// back, when memory was let go, and written with no lock held. After a trim, what the
    /// file holds and memory does not is read back first and written after memory's own, up to
    /// the capacity. The cache is marked clean only if nothing was made since the copy.
    fn write(&self) -> u64 {
        self.write_with(|| {})
    }

    /// [`Icons::write`] with `copied` run once the cache has been copied and its lock let go.
    fn write_with(&self, copied: impl FnOnce()) -> u64 {
        use std::io::Write;
        let (version, mine) = {
            let cache = self.held();
            if self.file.is_none() || !cache.dirty {
                return cache.version;
            }
            // Newest first, so a truncated read keeps what was used most recently rather than
            // whatever happened to sort first.
            let mut mine: Vec<(&String, &Entry)> = cache.entries.iter().collect();
            mine.sort_by(|a, b| b.1.used.cmp(&a.1.used));
            // The rows borrow nothing from the cache: the paths are copied and the pictures
            // shared, so the lock can go.
            let mine: Vec<Snapshot> = mine
                .into_iter()
                .take(CAPACITY)
                .map(|(path, entry)| Snapshot {
                    path: path.clone(),
                    icon: entry.icon.clone(),
                    stamped: entry.stamped,
                    used: entry.used,
                })
                .collect();
            (cache.version, mine)
        };
        copied();
        let Some(file) = self.file.as_ref() else {
            return version;
        };

        let kept: Vec<Saved> = if self.trimmed.load(std::sync::atomic::Ordering::SeqCst) {
            std::fs::read_to_string(file)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // Staged and renamed, so a run that ends mid-write leaves the previous
        // file rather than half of this one.
        let beside = file.with_extension("writing");
        let made: std::collections::HashSet<&str> =
            mine.iter().map(|one| one.path.as_str()).collect();
        let rows: Vec<SavedRef<'_>> = mine
            .iter()
            .map(|one| SavedRef {
                path: &one.path,
                icon: one.icon.as_deref(),
                stamped: one.stamped,
                used: one.used,
            })
            .chain(
                kept.iter()
                    .filter(|one| !made.contains(one.path.as_str()))
                    .filter(|one| !one.icon.as_deref().is_some_and(too_large))
                    .map(|one| SavedRef {
                        path: &one.path,
                        icon: one.icon.as_deref(),
                        stamped: one.stamped,
                        used: 0,
                    }),
            )
            .take(CAPACITY)
            .collect();
        let written = std::fs::File::create(&beside)
            .map(std::io::BufWriter::new)
            .and_then(|mut out| {
                serde_json::to_writer(&mut out, &rows).map_err(std::io::Error::other)?;
                out.flush()
            })
            .is_ok();
        if written && std::fs::rename(&beside, file).is_ok() {
            let mut cache = self.held();
            if cache.version == version {
                cache.dirty = false;
            }
        }
        version
    }
}

/// One cached icon as a write copied it out of the cache: its picture is shared, not copied.
struct Snapshot {
    path: String,
    icon: Option<Arc<str>>,
    stamped: u64,
    used: u64,
}

/// One icon as it is written: borrowed from the snapshot or from the file read back.
#[derive(serde::Serialize)]
struct SavedRef<'a> {
    path: &'a str,
    icon: Option<&'a str>,
    stamped: u64,
    used: u64,
}

/// One icon as it is kept between runs.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    path: String,
    icon: Option<String>,
    stamped: u64,
    /// Only used to order the file. Not read back as a clock.
    #[serde(default)]
    used: u64,
}

/// The most a saved icon's text is read back at. Every icon made now is a picture at most 64
/// pixels across, at most about 33 KB of text; one larger is a picture file an earlier version
/// kept whole (a 62 MB recording made about 83 MB of it), made again when next asked.
const SAVED_MOST: usize = 64 * 1024;

/// Whether a saved icon is too large to be one made now ([`SAVED_MOST`]).
fn too_large(icon: &str) -> bool {
    icon.len() > SAVED_MOST
}

/// How many places' pictures the shared map holds before the ones no path keeps are pruned: a
/// weak handle keeps its picture's text allocated until it goes.
#[cfg(windows)]
const SHARED_MOST: usize = 64;

/// When a file was last written, as whole seconds, or zero if it cannot be
/// said.
///
/// Whole seconds because the only question asked of it is "is this the same
/// file as last time", and a finer stamp would differ between two reads of an
/// unchanged file on some filesystems.
fn written_at(path: &str) -> u64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|when| when.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

/// What one kept icon counts against [`HELD_MOST`]: its path and its picture's text, as
/// [`Icons::bytes`] counts them.
fn held_by(path: &str, entry: &Entry) -> usize {
    path.len() + entry.icon.as_ref().map_or(0, |icon| icon.len() + 16)
}

/// Makes room for `path`'s icon, about to be kept, which counts `adding` ([`held_by`]): the
/// path's own entry goes, then the coldest while the cache holds [`CAPACITY`] icons or the new
/// one would take what they hold past [`HELD_MOST`].
///
/// A linear scan for each one dropped, which is the right trade at this size: it runs only when
/// something new is kept, and a few hundred comparisons is far less work than the GDI call
/// that made it.
fn evict_if_full(cache: &mut Cache, path: &str, adding: usize) {
    cache.entries.remove(path);
    let mut held: usize = cache
        .entries
        .iter()
        .map(|(path, entry)| held_by(path, entry))
        .sum();
    while cache.entries.len() >= CAPACITY || held + adding > HELD_MOST {
        let Some(coldest) = cache
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.used)
            .map(|(path, _)| path.clone())
        else {
            break;
        };
        if let Some(gone) = cache.entries.remove(&coldest) {
            held -= held_by(&coldest, &gone);
        }
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    fn stash(cache: &mut Cache, path: &str, at: u64) {
        let entry = Entry {
            icon: Some(Arc::from(path)),
            used: at,
            // The tests here are about eviction order, not staleness.
            stamped: 1,
        };
        evict_if_full(cache, path, held_by(path, &entry));
        cache.entries.insert(path.to_string(), entry);
    }

    #[test]
    fn the_cache_stops_growing_at_its_capacity() {
        // The whole point: an unbounded cache is a leak with a nice name.
        let mut cache = Cache::default();
        for i in 0..(CAPACITY * 2) {
            stash(&mut cache, &format!("app-{i}.exe"), i as u64);
        }
        assert_eq!(cache.entries.len(), CAPACITY);
    }

    #[test]
    fn a_recently_used_entry_outlives_an_old_one() {
        let mut cache = Cache::default();
        for i in 0..CAPACITY {
            stash(&mut cache, &format!("cold-{i}.exe"), i as u64);
        }

        // Touched now, so it is the newest thing in a full cache.
        let hot = "cold-0.exe";
        cache.entries.get_mut(hot).expect("seeded").used = u64::MAX;

        stash(&mut cache, "new.exe", 1);

        assert!(cache.entries.contains_key(hot), "the hot entry was evicted");
        assert!(
            !cache.entries.contains_key("cold-1.exe"),
            "the coldest survived"
        );
    }

    /// What the kept icons hold stops at [`HELD_MOST`], the coldest let go first, whether they
    /// were made this run or read from the last run's file (newest first, so the newest are the
    /// ones read): a hundred pictures of 40,000 bytes of text, about 4 MB, are more than it holds.
    #[test]
    fn the_cache_stops_at_its_byte_cap_coldest_first() {
        fn held(cache: &Cache) -> usize {
            cache
                .entries
                .iter()
                .map(|(path, entry)| held_by(path, entry))
                .sum()
        }
        let big = "A".repeat(40_000);
        let icons = Icons::new(None);
        for n in 0..100 {
            icons.remember(&format!("big-{n}.exe"), &big);
        }
        {
            let cache = icons.held();
            assert!(
                held(&cache) <= HELD_MOST,
                "the cache held {} bytes, past its cap of {HELD_MOST}",
                held(&cache)
            );
            assert!(
                cache.entries.contains_key("big-99.exe")
                    && !cache.entries.contains_key("big-0.exe"),
                "the cap let the newest icon go, or kept the coldest"
            );
        }
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("icons.json");
        let saved: Vec<Saved> = (0..100)
            .rev()
            .map(|n| Saved {
                path: format!("saved-{n}.exe"),
                icon: Some(big.clone()),
                stamped: 1,
                used: n,
            })
            .collect();
        std::fs::write(&file, serde_json::to_string(&saved).expect("json")).expect("written");
        let next = Icons::new(Some(file));
        next.warm();
        let cache = next.held();
        assert!(
            held(&cache) <= HELD_MOST,
            "the last run's icons read back held {} bytes, past the cap of {HELD_MOST}",
            held(&cache)
        );
        assert!(
            cache.entries.contains_key("saved-99.exe")
                && !cache.entries.contains_key("saved-0.exe"),
            "the read back left out the newest icon, or read the oldest"
        );
    }

    fn saved_paths(file: &std::path::Path) -> Vec<String> {
        let text = std::fs::read_to_string(file).expect("the file");
        let saved: Vec<Saved> = serde_json::from_str(&text).expect("the file parses");
        saved.into_iter().map(|one| one.path).collect()
    }

    /// A trim lets memory go and never the file: 100 icons saved, all forgotten, 3 extracted
    /// after, saved again, and the file holds the 103, the newest first; read back the next run,
    /// the newest is the last to be evicted.
    #[test]
    fn a_trimmed_cache_keeps_its_file_and_adds_to_it() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("icons.json");
        let icons = Icons::new(Some(file.clone()));
        for n in 0..100 {
            icons.remember(&format!("old-{n}.exe"), "A");
        }
        icons.save();
        assert_eq!(saved_paths(&file).len(), 100);
        assert!(icons.forget().is_some_and(|freed| freed > 0));
        assert_eq!(icons.bytes(), 0);
        for n in 0..3 {
            icons.remember(&format!("new-{n}.exe"), "B");
        }
        icons.save();
        let paths = saved_paths(&file);
        assert_eq!(
            paths.len(),
            103,
            "the file shrank to what was drawn since the trim"
        );
        assert_eq!(&paths[..3], ["new-2.exe", "new-1.exe", "new-0.exe"]);

        let next = Icons::new(Some(file.clone()));
        next.warm();
        let cache = next.cache.lock().unwrap();
        let used = |path: &str| cache.entries.get(path).expect("read back").used;
        assert!(
            used("new-2.exe") > used("old-0.exe"),
            "the newest icon of the last run is the first to be evicted"
        );
    }

    /// A picture file's icon is its own picture made small by the shell, whatever the file's
    /// size: a 1024 by 512 PNG of about a megabyte and a GIF of 8 MB (one red pixel carried among
    /// comment blocks) each cost the cache a thumbnail's bytes, never the file's, and draw their
    /// own picture, not their type's icon, the photo also by its path spelled with forward
    /// slashes (as an extension command's icon path is stored). A PNG already an icon's size is
    /// kept byte for byte.
    #[cfg(windows)]
    #[test]
    fn a_large_picture_file_costs_a_capped_number_of_bytes_and_shows_its_picture() {
        let dir = tempfile::tempdir().expect("a temp folder");
        // The top half one red, the bottom half noise: a large file of a known picture.
        let (width, height) = (1024u32, 512u32);
        let mut seed = 7u32;
        let rgba: Vec<u8> = (0..width * height)
            .flat_map(|at| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = seed.to_le_bytes();
                if at / width < height / 2 {
                    [200, 30, 30, 255]
                } else {
                    [noise[0], noise[1], noise[2], 255]
                }
            })
            .collect();
        let photo = dir.path().join("photo.png");
        std::fs::write(&photo, encode_png(&rgba, width, height).expect("a PNG")).expect("written");
        // One red pixel after 8 MB of comment blocks: a valid GIF that is nearly all comment.
        let mut gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\x00\x00".to_vec();
        gif.extend_from_slice(&[0x21, 0xFE]);
        for _ in 0..32_000 {
            gif.push(255);
            gif.extend(std::iter::repeat_n(b'A', 255));
        }
        gif.extend_from_slice(&[0x00, 0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0, 0x3B]);
        let recording = dir.path().join("recording.gif");
        std::fs::write(&recording, &gif).expect("written");
        let icons = Icons::new(None);
        let photo = photo.to_string_lossy().to_string();
        // The shell's parsing names refuse forward slashes: the same photo by that spelling, a
        // path of its own in the cache, so its thumbnail is asked for again.
        let slashed = photo.replace('\\', "/");
        let recording = recording.to_string_lossy().to_string();
        for (path, side, at) in [
            (&photo, (64, 32), (32, 8)),
            (&slashed, (64, 32), (32, 8)),
            (&recording, (1, 1), (0, 0)),
        ] {
            let size = std::fs::metadata(path).expect("written").len();
            let Some(uri) = icons.data_uri(path) else {
                panic!("{path}'s icon is not its own picture made {side:?}: no icon at all");
            };
            assert!(
                uri.len() <= THUMBNAIL_MOST * 4 / 3 + 64,
                "a picture file of {size} bytes put {} bytes into the cache",
                uri.len()
            );
            let png = crate::launcher::marks::png_of(&uri).expect("a PNG");
            let mut reader = png::Decoder::new(std::io::Cursor::new(png))
                .read_info()
                .expect("it reads");
            let (across, down) = (reader.info().width, reader.info().height);
            let mut pixels = vec![0u8; reader.output_buffer_size().expect("a size")];
            reader.next_frame(&mut pixels).expect("a frame");
            let first = ((at.1 * across + at.0) * 4) as usize;
            let red = &pixels[first..first + 3];
            assert!(
                (across, down) == side && red[0] > 180 && red[1] < 60 && red[2] < 60,
                "{path}'s icon is not its own picture made {side:?} (its type's icon?): {across} \
                 by {down}, {red:?} at {at:?}"
            );
        }
        // Already an icon's size: the file itself, with no shell call.
        let small: Vec<u8> = (0..48 * 40).flat_map(|_| [30u8, 160, 60, 255]).collect();
        let small = encode_png(&small, 48, 40).expect("a PNG");
        let logo = dir.path().join("logo.png");
        std::fs::write(&logo, &small).expect("written");
        let uri = icons.data_uri(&logo.to_string_lossy()).expect("an icon");
        assert_eq!(
            crate::launcher::marks::png_of(&uri),
            Some(small),
            "a PNG already an icon's size was made again"
        );
    }

    /// A `.png` of at most 512 KiB is made small here, with no shell call and no wait at the
    /// thumbnail's gate: a 256 by 128 logo comes back 64 by 32, its own picture, while the case
    /// holds the gate. One that does not decode, and one over 512 KiB, wait at the gate for the
    /// shell's thumbnail, and have an icon once it is let go.
    #[cfg(windows)]
    #[test]
    fn a_png_up_to_512_kib_is_made_small_here_and_never_waits_for_the_thumbnails_gate() {
        let dir = tempfile::tempdir().expect("a temp folder");
        // The top half red, the bottom half green: a picture whose own pixels can be told.
        let (width, height) = (256u32, 128u32);
        let halves: Vec<u8> = (0..width * height)
            .flat_map(|at| {
                if at / width < height / 2 {
                    [200u8, 30, 30, 255]
                } else {
                    [30, 160, 60, 255]
                }
            })
            .collect();
        let encoded = encode_png(&halves, width, height).expect("a PNG");
        let logo = dir.path().join("logo.png");
        std::fs::write(&logo, &encoded).expect("written");
        // The same file with its pixel data spoiled past the header: it does not decode.
        let mut spoiled = encoded;
        let data = spoiled
            .windows(4)
            .position(|name| name == b"IDAT")
            .expect("IDAT")
            + 4;
        for byte in &mut spoiled[data..data + 16] {
            *byte = 0xFF;
        }
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, &spoiled).expect("written");
        // Noise 512 pixels square: about a megabyte, past 512 KiB.
        let mut seed = 11u32;
        let noise: Vec<u8> = (0..512 * 512)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let n = seed.to_le_bytes();
                [n[0], n[1], n[2], 255]
            })
            .collect();
        let large = dir.path().join("large.png");
        std::fs::write(&large, encode_png(&noise, 512, 512).expect("a PNG")).expect("written");
        assert!(std::fs::metadata(&large).expect("written").len() > OWN_PNG_MOST);
        // A small file past 2048 px on a side: it is not decoded here.
        let wide = dir.path().join("wide.png");
        std::fs::write(&wide, encode_png(&vec![90u8; 2049 * 4], 2049, 1).expect("a PNG"))
            .expect("written");
        let icons = std::sync::Arc::new(Icons::new(None));
        let ask = |path: &std::path::Path| {
            let (answered, answer) = std::sync::mpsc::channel();
            let (icons, path) = (icons.clone(), path.to_string_lossy().to_string());
            std::thread::spawn(move || {
                let _ = answered.send(icons.data_uri(&path));
            });
            answer
        };
        let thumbnailing = icons.thumbnailing.lock().expect("the gate");
        let made = ask(&logo).recv_timeout(std::time::Duration::from_secs(10));
        let Ok(Some(uri)) = &made else {
            panic!("logo.png waited at the thumbnail's gate, or had no icon: {made:?}");
        };
        let png = crate::launcher::marks::png_of(uri).expect("a PNG");
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .expect("it reads");
        let (across, down) = (reader.info().width, reader.info().height);
        let mut pixels = vec![0u8; reader.output_buffer_size().expect("a size")];
        reader.next_frame(&mut pixels).expect("a frame");
        let at = |x: u32, y: u32| {
            let first = ((y * across + x) * 4) as usize;
            [pixels[first], pixels[first + 1], pixels[first + 2]]
        };
        let (top, bottom) = (at(32, 8), at(32, 24));
        assert!(
            (across, down) == (64, 32)
                && top[0] > 180
                && top[1] < 60
                && bottom[1] > 140
                && bottom[0] < 60,
            "logo.png's icon is not its own picture made 64 by 32: {across} by {down}, {top:?} \
             above and {bottom:?} below"
        );
        let waiting = [ask(&broken), ask(&large), ask(&wide)];
        std::thread::sleep(std::time::Duration::from_secs(3));
        let early: Vec<bool> = waiting
            .iter()
            .map(|answer| answer.try_recv().is_ok())
            .collect();
        assert!(
            !early[0],
            "broken.png, which does not decode, was kept without the shell's thumbnail"
        );
        assert!(!early[1], "large.png, over 512 KiB, was made here, not by the shell");
        assert!(!early[2], "wide.png, past 2048 px on a side, was decoded here");
        drop(thumbnailing);
        for (answer, name) in waiting
            .iter()
            .zip(["broken.png", "large.png", "wide.png"])
        {
            let got = answer.recv_timeout(std::time::Duration::from_secs(20));
            assert!(
                got.is_ok_and(|icon| icon.is_some()),
                "{name} had no icon once the gate was let go"
            );
        }
    }

    /// Two plain folders draw their icon from one place (`imageres.dll,-3`): one picture serves
    /// both.
    #[cfg(windows)]
    #[test]
    fn folders_drawn_from_one_place_share_one_picture() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        std::fs::create_dir(&one).expect("made");
        std::fs::create_dir(&two).expect("made");
        let (one, two) = (
            one.to_string_lossy().to_string(),
            two.to_string_lossy().to_string(),
        );
        let icons = Icons::new(None);
        assert!(
            icons.data_uri(&one).is_some() && icons.data_uri(&two).is_some(),
            "a folder had no icon"
        );
        let cache = icons.held();
        let picture = |path: &str| {
            cache
                .entries
                .get(path)
                .and_then(|entry| entry.icon.clone())
                .expect("kept")
        };
        assert!(
            Arc::ptr_eq(&picture(&one), &picture(&two)),
            "two plain folders each made a picture of one icon"
        );
    }

    /// Two writers at once (the hide's save and a trim's) leave a file that parses.
    #[test]
    fn saves_at_once_leave_a_file_that_parses() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("icons.json");
        let icons = std::sync::Arc::new(Icons::new(Some(file.clone())));
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let icons = icons.clone();
                std::thread::spawn(move || {
                    for n in 0..100 {
                        icons.remember(&format!("w{w}-{n}.exe"), &"C".repeat(2000));
                        icons.save();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().expect("a writer");
        }
        assert!(!saved_paths(&file).is_empty());
        assert!(
            !file.with_extension("writing").exists(),
            "a staging file was left"
        );
    }

    /// A trim asked while a write holds its guard lets nothing go and answers busy; once the
    /// write is over, the trim lets go, and a save after it still keeps what the file held.
    #[test]
    fn a_trim_is_busy_while_a_write_holds_its_guard() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("icons.json");
        let icons = Icons::new(Some(file.clone()));
        for n in 0..3 {
            icons.remember(&format!("old-{n}.exe"), "A");
        }
        icons.save();
        let writing = icons.writing.lock().expect("the guard");
        assert_eq!(icons.forget(), None, "a trim ran inside a write");
        assert!(icons.bytes() > 0, "a trim let go inside a write");
        drop(writing);
        assert!(icons.forget().is_some_and(|freed| freed > 0));
        icons.remember("new.exe", "B");
        icons.save();
        let paths = saved_paths(&file);
        assert_eq!(paths.len(), 4, "a save after the trim lost what the file held: {paths:?}");
        assert_eq!(paths[0], "new.exe");
    }

    /// An icon made after a write copied the cache leaves the cache dirty, so the next save
    /// writes it.
    #[test]
    fn an_icon_made_during_a_write_leaves_the_cache_dirty() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("icons.json");
        let icons = Icons::new(Some(file.clone()));
        icons.remember("one.exe", "A");
        icons.write_with(|| icons.remember("two.exe", "B"));
        assert!(icons.held().dirty, "a write marked clean a cache that changed during it");
        assert_eq!(saved_paths(&file), ["one.exe"]);
        icons.save();
        assert_eq!(saved_paths(&file), ["two.exe", "one.exe"]);
    }

    /// An icon made while a trim writes is not let go with the rest: it is not in the file yet,
    /// so the trim answers busy and keeps it.
    #[test]
    fn an_icon_made_during_a_trims_write_is_not_lost() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let file = dir.path().join("icons.json");
        let icons = Icons::new(Some(file.clone()));
        icons.remember("one.exe", "A");
        assert_eq!(icons.forget_with(|| icons.remember("two.exe", "B")), None);
        assert!(icons.bytes() > 0, "the trim let go an icon that was not in the file");
        assert!(icons.forget().is_some(), "the trim, asked again, still found it busy");
        assert_eq!(saved_paths(&file), ["two.exe", "one.exe"]);
    }

    /// Asking for an icon already kept does not wait behind an extraction: the extraction's
    /// gate is not the cache's lock.
    #[test]
    fn a_kept_icon_is_answered_while_another_is_being_made() {
        let dir = tempfile::tempdir().expect("a temp folder");
        let picture = dir.path().join("one.png");
        std::fs::write(&picture, b"not really a picture").expect("written");
        let path = picture.to_string_lossy().to_string();
        let icons = std::sync::Arc::new(Icons::new(None));
        assert!(icons.data_uri(&path).is_some(), "the first ask makes it");
        let extracting = icons.extracting.lock().expect("the gate");
        let (answered, answer) = std::sync::mpsc::channel();
        let asking = icons.clone();
        let asked = path.clone();
        std::thread::spawn(move || {
            let _ = answered.send(asking.data_uri(&asked));
        });
        let got = answer.recv_timeout(std::time::Duration::from_secs(2));
        drop(extracting);
        assert!(
            got.is_ok_and(|icon| icon.is_some()),
            "an icon already kept waited for an extraction"
        );
    }
}

#[cfg(not(windows))]
fn extract(
    path: &str,
    _failing: bool,
    _from_source: &dyn Fn(&str, i32) -> Option<Arc<str>>,
) -> Option<Arc<str>> {
    image_file(path).map(Arc::from)
}

/// An apartment for one extraction, left when the extraction is done.
///
/// `SHGetFileInfoW` is a shell call and needs an initialised apartment, which
/// a pool or test thread does not have, and the call then quietly returns no
/// icon. Entered single-threaded for the extraction and left after it, so a
/// pool thread that extracted an icon is never left single-threaded for a
/// later virtual-desktop call, which crosses into the shell's process and
/// would wait without pumping. A thread already in the multithreaded
/// apartment (where `desktops` leaves it) answers `RPC_E_CHANGED_MODE`; the
/// extraction runs there, and nothing is left because nothing was entered.
#[cfg(windows)]
struct ScopedCom {
    entered: bool,
}

// Declared by hand rather than through the `windows` crate's
// `Win32_System_Com` feature for this module: one extern declaration costs
// nothing to compile.
#[cfg(windows)]
#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut core::ffi::c_void, flags: u32) -> i32;
    fn CoUninitialize();
}

#[cfg(windows)]
fn ensure_com() -> ScopedCom {
    const COINIT_APARTMENTTHREADED: u32 = 0x2;

    // SAFETY: a null reserved pointer is what the API expects. `S_OK` and
    // `S_FALSE` (zero and one) both count an initialisation this thread must
    // undo; any failure means none was counted.
    let result = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
    let entered = result >= 0;
    if entered {
        crate::com::note_initialised();
    }
    ScopedCom { entered }
}

#[cfg(windows)]
impl Drop for ScopedCom {
    fn drop(&mut self) {
        if self.entered {
            // SAFETY: matches the initialise in `ensure_com`, on the same
            // thread; every shell object of the extraction is released.
            unsafe { CoUninitialize() };
        }
    }
}

/// Whether touching this file would pull it down from the cloud.
///
/// OneDrive, and every other provider built on the same Windows feature,
/// leaves a **placeholder**: an entry that looks like a file and has none of
/// the bytes. Reading one downloads it. An icon is the worst possible reason
/// for that to happen, because it happens while somebody is typing, for every
/// row that scrolls past, over a connection they did not choose to spend.
///
/// Read through `MetadataExt` rather than by calling `GetFileAttributesW`,
/// which would mean another `windows` crate feature; accumulating those has
/// aborted this build once already.
#[cfg(windows)]
fn is_a_placeholder(path: &str) -> bool {
    use std::os::windows::fs::MetadataExt;

    std::fs::metadata(path)
        .map(|about| wants_recall(about.file_attributes()))
        .unwrap_or(false)
}

/// The two attributes that mean "the bytes are somewhere else".
///
/// `FILE_ATTRIBUTE_OFFLINE` is deliberately not one of them. It predates
/// cloud files by decades, tape archival software sets it, and some
/// providers set it on files that are in fact local. Treating it as a
/// placeholder would silently drop icons for files that are right there.
pub(crate) fn wants_recall(attributes: u32) -> bool {
    /// The file is a placeholder and opening it fetches it.
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    /// The file is partly here and reading the rest fetches it.
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

    attributes & (RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// The picture files whose icon is their own picture: the formats Windows makes thumbnails of
/// with nothing else installed (WebP through its codec, SECTION-FEEL S7). An `.svg` has none.
#[cfg(windows)]
const THUMBNAILED: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

/// Whether `path` names a picture file whose icon is its own picture ([`THUMBNAILED`]), by its
/// name alone, with no stat: the launcher's view counts these rows apart in the summon's line,
/// and `app_icon_png` reads their icons in a table of their own (`Core::thumbnail_reads`), as a
/// thumbnail can take half a second or more to make (a process's first).
#[cfg(windows)]
pub fn thumbnailed_name(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    THUMBNAILED.iter().any(|extension| lower.ends_with(extension))
}

/// No picture file has a thumbnail for an icon here: every icon is the extraction's.
#[cfg(not(windows))]
pub fn thumbnailed_name(_path: &str) -> bool {
    false
}

/// Image files are returned as-is rather than going through GDI.
///
/// A packaged app's icon is a PNG in its install directory, not an icon
/// resource inside a PE file, so there is nothing to ask the shell for. The
/// bytes already are the picture.
pub(crate) fn image_file(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    let mime = if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".svg") {
        // Common in Raycast extensions. Without this branch a real `.svg` on
        // disk fell through to the shell, which answered with whatever
        // program opens SVGs here, so the row wore a browser's icon and
        // nothing downstream could tell that from a right answer.
        "image/svg+xml"
    } else {
        return None;
    };

    // A picture that is not here yet is not worth downloading to look at as a
    // twenty-two pixel tile. The shell path below still answers, from the
    // extension, without opening anything.
    #[cfg(windows)]
    if is_a_placeholder(path) {
        return None;
    }

    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }

    Some(format!("data:{mime};base64,{}", base64_encode(&bytes)))
}

/// The picture of an icon the shell gave, unless extractions fail on purpose (`failing`,
/// [`Icons::fail_after_the_handle`]).
#[cfg(windows)]
fn picture_of(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
    failing: bool,
) -> Option<Vec<u8>> {
    if failing {
        return None;
    }
    icon_to_png(hicon)
}

/// The side a picture file's thumbnail is asked at: the size every other icon is extracted at.
#[cfg(windows)]
const THUMBNAIL_PIXELS: i32 = ICON_PIXELS as i32;

/// The most a picture file's icon holds, as PNG bytes. A thumbnail 64 pixels square is 16 KiB
/// of pixels before compression, so a real one never comes near it; past it, the type's icon.
#[cfg(windows)]
const THUMBNAIL_MOST: usize = 24 * 1024;

/// Whether `path` is a picture file whose icon is its own picture ([`thumbnailed_name`]) and is
/// on this disk: a cloud placeholder is not downloaded for a 26-point tile, so it draws its
/// type's icon, which [`composited_icon`] answers from the extension.
#[cfg(windows)]
fn thumbnailed(path: &str) -> bool {
    thumbnailed_name(path) && !is_a_placeholder(path)
}

#[cfg(not(windows))]
fn thumbnailed(_path: &str) -> bool {
    false
}

/// A picture file's icon: its own picture, the shell's thumbnail of it
/// (`IShellItemImageFactory::GetImage`, from Explorer's thumbnail cache when that has one), at
/// most [`THUMBNAIL_PIXELS`] on its longer side and [`THUMBNAIL_MOST`] bytes of PNG, whatever
/// the file's size; the file is not read here at all: a 62 MB recording made a picture 64 by 41
/// in 48 ms (SECTION-FEEL S7). A `.png` within [`small_png`]'s bounds that decodes never comes
/// here: `Icons::data_uri` makes it small itself before this one's gate. `None` when the shell
/// has no thumbnail of it (a broken file, a format with no codec) or it comes out larger, and
/// the
/// caller draws the type's icon; also `None` while extractions fail on purpose
/// ([`Icons::fail_after_the_handle`]). On the
/// brain's read thread (in the launcher, a read of `Core::thumbnail_reads`), in a
/// single-threaded apartment as [`extract`]'s shell calls are. A path spelled with forward
/// slashes is handed to the shell with backslashes.
#[cfg(windows)]
fn thumbnail(path: &str, failing: bool) -> Option<Arc<str>> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT,
        SIIGBF_THUMBNAILONLY,
    };

    // Entered before the factory is made and left after it is released: declared first, it
    // drops last.
    let _apartment = ensure_com();
    // The shell's parsing names take backslashes only: an extension command's icon path is
    // stored with forward slashes (`extension_install.rs`'s `icon_beside`), and
    // `SHCreateItemFromParsingName` refuses those (0x80070057, `E_INVALIDARG`).
    let name = path.replace('/', "\\");
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; there is no bind context.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.ok()?;
    let size = SIZE {
        cx: THUMBNAIL_PIXELS,
        cy: THUMBNAIL_PIXELS,
    };
    // A thumbnail only: with none, the shell would hand back the type's icon, composited, which
    // the caller's extraction makes with more care. Fitted inside the size with its proportions
    // kept, and never scaled up.
    // SAFETY: the factory is live; the bitmap it hands back is this call's to delete.
    let bitmap =
        unsafe { factory.GetImage(size, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT) }.ok()?;
    let png = if failing { None } else { bitmap_png(bitmap) };
    // SAFETY: made by GetImage above and not used again.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    let png = png.filter(|png| png.len() <= THUMBNAIL_MOST)?;
    Some(Arc::from(format!("data:image/png;base64,{}", base64_encode(&png))))
}

#[cfg(not(windows))]
fn thumbnail(_path: &str, _failing: bool) -> Option<Arc<str>> {
    None
}

/// The most a `.png` file is read at for its icon here ([`small_png`]): past it, the shell's
/// thumbnail. An extension command's icon, a packaged app's logo or a Steam logo is a few KB
/// to a few hundred.
#[cfg(windows)]
const OWN_PNG_MOST: u64 = 512 * 1024;

/// The longest side a `.png` file is decoded at for its icon here ([`small_png`]): past it,
/// the shell's thumbnail. What it holds while one is made is then about 30 MiB at most (an
/// RGB PNG of 2048 px), where 512 KiB of PNG can declare a picture of gigabytes.
#[cfg(windows)]
const OWN_PNG_SIDE: u32 = 2048;

/// A `.png` file's icon made here, with no shell call and no gate (`Icons::data_uri` asks for
/// it before the thumbnail's), so a packaged app's logo or an extension command's icon never
/// waits behind a slow thumbnail, and a run whose picture rows are all such files never loads
/// the shell's thumbnail code. A file of at most [`OWN_PNG_MOST`] bytes is kept as it is when it
/// is already at most [`THUMBNAIL_PIXELS`] on each side and [`THUMBNAIL_MOST`] bytes; any other
/// at most [`OWN_PNG_SIDE`] on a side is decoded, made [`THUMBNAIL_PIXELS`] on its longer side
/// with its proportions by [`shrink`] (never made larger), and encoded again, kept when that is
/// at most [`THUMBNAIL_MOST`] bytes. On the brain's read thread (in the launcher, a read of
/// `Core::thumbnail_reads`). `None` for any other file, which is not read, and for a PNG past
/// a bound or one that does not decode: its icon is then the shell's thumbnail.
#[cfg(windows)]
fn small_png(path: &str) -> Option<Vec<u8>> {
    if !path.to_ascii_lowercase().ends_with(".png") {
        return None;
    }
    if std::fs::metadata(path).ok()?.len() > OWN_PNG_MOST {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    // The signature, then IHDR's length and name, then its width and height, big-endian.
    let header = bytes.get(..24)?;
    if !header.starts_with(b"\x89PNG\r\n\x1a\n") || &header[12..16] != b"IHDR" {
        return None;
    }
    let side = |at: usize| {
        u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]])
    };
    let (width, height) = (side(16), side(20));
    let most = THUMBNAIL_PIXELS as u32;
    if (1..=most).contains(&width)
        && (1..=most).contains(&height)
        && bytes.len() <= THUMBNAIL_MOST
    {
        return Some(bytes);
    }
    if width > OWN_PNG_SIDE || height > OWN_PNG_SIDE {
        return None;
    }
    let (rgba, width, height) = straight_rgba(&bytes)?;
    let (rgba, width, height) = if width.max(height) > most {
        let (made, across, down) = shrink(&premultiplied(rgba), width, height, most)?;
        (straight(made), across, down)
    } else {
        // No larger than an icon, only more bytes than one: encoded again as it is.
        (rgba, width, height)
    };
    encode_png(&rgba, width, height).filter(|png| png.len() <= THUMBNAIL_MOST)
}

/// A PNG's pixels as straight RGBA, eight bits a channel, with its width and height: every
/// color type and depth made so (`normalize_to_color8`, then gray and RGB given their other
/// channels). `None` when it does not decode, or its chunks would take the decoder past 8 MiB
/// (the pixels made are not counted against that).
#[cfg(windows)]
fn straight_rgba(png: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(png),
        png::Limits {
            bytes: 8 * 1024 * 1024,
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut pixels = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    if info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    pixels.truncate(info.buffer_size());
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::Rgb => pixels
            .chunks_exact(3)
            .flat_map(|rgb| [rgb[0], rgb[1], rgb[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => pixels
            .chunks_exact(2)
            .flat_map(|gray| [gray[0], gray[0], gray[0], gray[1]])
            .collect(),
        png::ColorType::Grayscale => pixels
            .iter()
            .flat_map(|&gray| [gray, gray, gray, 255])
            .collect(),
        png::ColorType::Indexed => return None,
    };
    let (width, height) = (info.width, info.height);
    (rgba.len() == width as usize * height as usize * 4).then_some((rgba, width, height))
}

/// Straight RGBA made premultiplied, as [`shrink`] takes it.
#[cfg(windows)]
fn premultiplied(mut rgba: Vec<u8>) -> Vec<u8> {
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u32::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
    rgba
}

/// Premultiplied RGBA made straight again, as a PNG holds it.
#[cfg(windows)]
fn straight(mut rgba: Vec<u8>) -> Vec<u8> {
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha > 0 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    rgba
}

/// No file is kept as it is here: [`thumbnailed`] answers false, so this is never asked.
#[cfg(not(windows))]
fn small_png(_path: &str) -> Option<Vec<u8>> {
    None
}

/// A bitmap the shell made, as a PNG: four bytes a pixel, top row first, one with no alpha at
/// all made opaque, as [`icon_to_png`] does an icon's; straight alpha, as the shell gives it
/// (SECTION-FEEL S7). `None` past [`THUMBNAIL_PIXELS`] on a side (the shell was asked for no
/// larger) or when GDI gives back fewer rows.
#[cfg(windows)]
fn bitmap_png(bitmap: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HGDIOBJ,
    };

    let mut about = BITMAP::default();
    // SAFETY: `about` is owned and the size matches the type being requested.
    let read = unsafe {
        GetObjectW(
            HGDIOBJ(bitmap.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut about as *mut _ as *mut core::ffi::c_void),
        )
    };
    let (width, height) = (about.bmWidth, about.bmHeight);
    if read == 0
        || width <= 0
        || height <= 0
        || width > THUMBNAIL_PIXELS
        || height > THUMBNAIL_PIXELS
    {
        return None;
    }

    let mut header = BITMAPINFO::default();
    header.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        // Top-down rows, the order PNG wants; the shell's bitmap is bottom-up.
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    // SAFETY: the screen DC is released below, and the buffer is sized from the same width and
    // height handed to GDI in the header.
    let copied = unsafe {
        let dc = GetDC(None);
        let copied = GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        copied
    };
    if copied != height {
        return None;
    }

    // GDI gives BGRA; PNG wants RGBA. A bitmap with no alpha at all is opaque.
    let mut opaque = true;
    for chunk in pixels.chunks_exact_mut(4) {
        chunk.swap(0, 2);
        if chunk[3] != 0 {
            opaque = false;
        }
    }
    if opaque {
        for chunk in pixels.chunks_exact_mut(4) {
            chunk[3] = 255;
        }
    }
    encode_png(&pixels, width as u32, height as u32)
}

/// Extracts raw PNG bytes for an executable's icon (at [`ICON_PIXELS`] when available,
/// falling back to the shell's composited icon). Returns `None` if no icon is available.
#[cfg(windows)]
pub fn extract_icon_png(path: &str) -> Option<Vec<u8>> {
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    let _apartment = ensure_com();
    let hicon = icon_at_size(path, 0).or_else(|| composited_icon(path))?;
    let png = icon_to_png(hicon);
    // SAFETY: `hicon` came from `icon_at_size` or `composited_icon` and is not used again.
    unsafe {
        let _ = DestroyIcon(hicon);
    }
    png
}

#[cfg(not(windows))]
pub fn extract_icon_png(_path: &str) -> Option<Vec<u8>> {
    None
}

#[cfg(windows)]
fn extract(
    path: &str,
    failing: bool,
    from_source: &dyn Fn(&str, i32) -> Option<Arc<str>>,
) -> Option<Arc<str>> {
    // A picture file comes here only with no thumbnail of its own (`Icons::data_uri` asks for
    // that first): it draws its type's icon below, as any document does, and its bytes are not
    // read. An SVG has no thumbnail here and the launcher draws PNG only, so it answers no
    // icon, unread: its row is lettered, as it was when the whole file was read for it.
    if path.to_ascii_lowercase().ends_with(".svg") {
        return None;
    }

    // A cloud placeholder of a picture file is asked about by its name only: its type's icon,
    // straight from `composited_icon`, which answers it from the extension
    // (`SHGFI_USEFILEATTRIBUTES`). A shortcut's target, the file's own icon resources and its
    // icon's location would each open it, and opening one downloads it. Any other placeholder
    // goes the usual way: an online-only shortcut draws its program's icon, and a generic one
    // cached for it would stay, since hydrating a file leaves its write time as it was. The
    // name is tested first, so a program's extraction costs no stat for it.
    let placeholder = thumbnailed_name(path) && is_a_placeholder(path);

    // A resource reference, which is how Windows itself names an icon: the
    // file that holds it and which one. `desktop.ini`, the registry and every
    // shortcut on the machine are written this way, so reading it costs one
    // split and makes those references usable as they are.
    if let Some((file, index)) = resource_reference(path) {
        if let Some(icon) = from_source(&file, index) {
            return Some(icon);
        }
    }

    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;

    // Held to the end of the extraction, and left then.
    let _apartment = ensure_com();

    /*
     * Order matters, cheapest reliable source first, each place (`file,index`)
     * made into a picture once and shared by every path drawn from it.
     *
     * 1. A shortcut's own target. Most `.lnk` files report no icon location
     *    at all, because their icon simply comes from what they point at.
     * 2. The file's own icon resources, which covers a plain `.exe` or `.dll`.
     * 3. An explicit icon location, for shortcuts that override it, and every
     *    folder (`imageres.dll,-3` for a plain one).
     * 4. The shell's composited icon, but ONLY for things that are not
     *    shortcuts. That is the one source that never fails, and the shortcut
     *    badge it burns in is only ever added for a shortcut, so it is safe
     *    everywhere else. Made per path: it names no place.
     *
     * A cloud placeholder of a picture file skips 1 to 3 (each would open it)
     * for 4.
     */
    let is_shortcut = {
        let lower = path.to_ascii_lowercase();
        lower.ends_with(".lnk") || lower.ends_with(".url")
    };

    if !placeholder {
        if let Some(icon) = resolved_target(path).and_then(|target| from_source(&target, 0)) {
            return Some(icon);
        }
        if !is_shortcut {
            if let Some(icon) = from_source(path, 0) {
                return Some(icon);
            }
        }
        if let Some(icon) =
            icon_location(path).and_then(|(file, index)| from_source(&file, index))
        {
            return Some(icon);
        }
    }

    /*
     * Last resort, and it costs something.
     *
     * The shell's composited icon carries the shortcut badge, which is
     * why it is not reached first: when every icon came from here the
     * arrow appeared on all of them and looked wrong.
     *
     * It is still better than no icon. Reaching this point means the
     * target could not be read from LinkInfo and no icon location was
     * declared, which is true of roughly one row in thirty rather than
     * all of them.
     *
     * The real fix is decoding the shell ID list, where these
     * shortcuts record their target; `lnk::parse` reads only LinkInfo.
     */
    if is_shortcut && std::env::var_os("FLASHRAIL_ICON_DEBUG").is_some() {
        eprintln!("[icons] falling back to the badged icon for {path}");
    }
    let hicon = composited_icon(path)?;

    let result = picture_of(hicon, failing);

    // SAFETY: the handle came from SHDefExtractIconW or SHGetFileInfoW and
    // is not used again.
    unsafe {
        let _ = DestroyIcon(hicon);
    }

    if result.is_none() && std::env::var_os("FLASHRAIL_ICON_DEBUG").is_some() {
        eprintln!("[icons] got an HICON but could not turn it into a PNG");
    }

    let png = result?;
    Some(Arc::from(format!("data:image/png;base64,{}", base64_encode(&png))))
}

/// The icon as the shell composites it, badges and all.
///
/// Only a fallback: for a `.lnk` this returns the icon with the shortcut arrow
/// burned into the bottom-left corner, which is noise in a launcher where
/// every single entry is a shortcut.
/// The executable a shortcut points at, if it is one.
#[cfg(windows)]
fn resolved_target(path: &str) -> Option<String> {
    if !path.to_ascii_lowercase().ends_with(".lnk") {
        return None;
    }

    let target = crate::lnk::target_of(std::path::Path::new(path))?;

    if std::env::var_os("FLASHRAIL_ICON_DEBUG").is_some() {
        eprintln!(
            "[icons] {path}
          -> target {target:?}"
        );
    }

    std::path::Path::new(&target).is_file().then_some(target)
}

/// The pixel size every icon is extracted at.
///
/// Rows draw at 22 CSS pixels. `ExtractIconExW`'s "large" icon is whatever
/// `SM_CXICON` says, which is 32 at 100% scale, and 32 into 22 is a 0.69
/// downscale off an already small source: the result is soft at exactly the
/// size the launcher shows it. 64 is a size Windows icons genuinely contain,
/// it gives the resampler three times the pixels to work from, and it is
/// still large enough for a 200% display, where 22 CSS pixels is 44 real
/// ones.
#[cfg(windows)]
const ICON_PIXELS: u32 = 64;

/// Splits `shell32.dll,-16777` into the file and the icon it names.
///
/// Nothing without a trailing comma and a number is a reference, so an
/// ordinary path containing a comma is left alone rather than truncated at it.
/// A negative number is a resource id and a positive one is a position, which
/// is Windows' own convention and is passed through unchanged.
fn resource_reference(path: &str) -> Option<(String, i32)> {
    let (file, index) = path.rsplit_once(',')?;
    let index: i32 = index.trim().parse().ok()?;

    (!file.is_empty()).then(|| (file.to_string(), index))
}

/// One icon out of `path` at [`ICON_PIXELS`], by resource index.
///
/// `SHDefExtractIconW` rather than `ExtractIconExW` for one reason: it takes
/// the size as an argument. `ExtractIconExW` only ever hands back the system
/// large and small sizes, so there is no way to ask it for more pixels.
#[cfg(windows)]
fn icon_at_size(path: &str, index: i32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::SHDefExtractIconW;
    use windows::Win32::UI::WindowsAndMessaging::HICON;

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut large = HICON::default();

    // SAFETY: `wide` is NUL-terminated and outlives the call; one icon is
    // requested into an owned handle, and the small slot is declined.
    let result = unsafe {
        SHDefExtractIconW(
            PCWSTR(wide.as_ptr()),
            index,
            0,
            Some(&mut large),
            None,
            ICON_PIXELS,
        )
    };

    (result.is_ok() && !large.is_invalid()).then_some(large)
}

#[cfg(windows)]
fn composited_icon(path: &str) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES,
    };

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = SHFILEINFOW::default();

    /*
     * A file that is not here yet is asked about by name only.
     *
     * `SHGFI_USEFILEATTRIBUTES` tells the shell to answer from the extension
     * and the attributes it is handed, without going near the file. Without
     * it, asking for the icon of a OneDrive placeholder downloads the file,
     * which is a real cost somebody did not ask for and a slow one on a row
     * that is merely scrolling past.
     *
     * The icon is then the one for that kind of file rather than the picture
     * inside it, which is the correct trade: a thumbnail is not worth a
     * download, and it is what Explorer shows for the same file.
     */
    let (attributes, extra) = if is_a_placeholder(path) {
        (FILE_ATTRIBUTE_NORMAL, SHGFI_USEFILEATTRIBUTES)
    } else {
        (Default::default(), Default::default())
    };

    // SAFETY: `wide` is NUL-terminated and outlives the call, and `info` is a
    // correctly sized owned struct.
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            attributes,
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | extra,
        )
    };

    if ok == 0 || info.hIcon.is_invalid() {
        if std::env::var_os("FLASHRAIL_ICON_DEBUG").is_some() {
            eprintln!("[icons] SHGetFileInfoW ok={ok}");
        }
        return None;
    }

    Some(info.hIcon)
}

/// The icon straight from the file that defines it, with no shell overlay.
///
/// `SHGFI_ICONLOCATION` asks where an item's icon actually lives rather than
/// for the finished bitmap, so it reports an executable and an index. Pulling
/// the icon from there skips the shell's compositing step, and with it the
/// shortcut arrow.
#[cfg(windows)]
fn icon_location(path: &str) -> Option<(String, i32)> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICONLOCATION};

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = SHFILEINFOW::default();

    // SAFETY: as above; this variant fills szDisplayName and iIcon rather
    // than creating an icon handle.
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            Default::default(),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICONLOCATION,
        )
    };

    if ok == 0 {
        return None;
    }

    // szDisplayName holds the icon's source path, NUL-terminated.
    let end = info
        .szDisplayName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDisplayName.len());
    if end == 0 {
        // Plenty of items have no separate icon source; the caller falls back.
        return None;
    }

    // The shell reports these unexpanded, e.g. "%windir%\system32\imageres.dll".
    // The extractor does no expansion of its own, so without this the call
    // fails and the caller falls back to the composited icon, which is exactly
    // the badged version being avoided.
    let located = expand_env(&String::from_utf16_lossy(&info.szDisplayName[..end]));

    if std::env::var_os("FLASHRAIL_ICON_DEBUG").is_some() {
        eprintln!(
            "[icons] {path}
          -> {located:?} index {}",
            info.iIcon
        );
    }

    Some((located, info.iIcon))
}

/// Replaces `%NAME%` spans with their environment values.
///
/// Written by hand rather than calling `ExpandEnvironmentStringsW`, which
/// would mean another `windows` crate feature, and feature accumulation in
/// that crate has already aborted this build once.
///
/// Shared rather than private, because typing a path into the launcher
/// expands the same variables for the same reason, and two of these would
/// drift the first time one learned something the other did not.
#[cfg(windows)]
pub fn expand_env(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];

        let Some(end) = after.find('%') else {
            // An unpaired % is literal, not the start of a variable.
            out.push_str(&rest[start..]);
            return out;
        };

        let name = &after[..end];
        match std::env::var(name) {
            Ok(value) => out.push_str(&value),
            // An unknown variable is left as written, which at least keeps
            // the failure legible instead of silently deleting the segment.
            Err(_) => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }

        rest = &after[end + 1..];
    }

    out.push_str(rest);
    out
}

#[cfg(windows)]
fn icon_to_png(hicon: windows::Win32::UI::WindowsAndMessaging::HICON) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    let mut icon_info = ICONINFO::default();

    // SAFETY: `icon_info` is owned and correctly sized; the handle is valid.
    unsafe { GetIconInfo(hicon, &mut icon_info) }.ok()?;

    // GetIconInfo hands over two bitmaps that the caller now owns.
    let colour = icon_info.hbmColor;
    let mask = icon_info.hbmMask;

    let cleanup = || {
        // SAFETY: both handles came from GetIconInfo and are used nowhere else.
        unsafe {
            if !colour.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(colour.0));
            }
            if !mask.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(mask.0));
            }
        }
    };

    if colour.is_invalid() {
        cleanup();
        return None;
    }

    let mut bitmap = BITMAP::default();
    // SAFETY: `bitmap` is owned and the size matches the type being requested.
    let read = unsafe {
        GetObjectW(
            HGDIOBJ(colour.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut _ as *mut core::ffi::c_void),
        )
    };

    if read == 0 || bitmap.bmWidth <= 0 || bitmap.bmHeight <= 0 {
        if std::env::var_os("FLASHRAIL_ICON_DEBUG").is_some() {
            eprintln!(
                "[icons] GetObjectW read={read} w={} h={}",
                bitmap.bmWidth, bitmap.bmHeight
            );
        }
        cleanup();
        return None;
    }

    let width = bitmap.bmWidth;
    let height = bitmap.bmHeight;

    let mut header = BITMAPINFO::default();
    header.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        // Negative height asks GDI for top-down rows, which is the order PNG
        // wants. Bottom-up would need the buffer reversed afterwards.
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };

    let mut pixels = vec![0u8; (width * height * 4) as usize];

    // SAFETY: the screen DC is released below, and the buffer is sized from
    // the same width and height handed to GDI in the header.
    let copied = unsafe {
        let dc = GetDC(None);
        let copied = GetDIBits(
            dc,
            colour,
            0,
            height as u32,
            Some(pixels.as_mut_ptr() as *mut core::ffi::c_void),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        copied
    };

    cleanup();

    if copied == 0 {
        if std::env::var_os("FLASHRAIL_ICON_DEBUG").is_some() {
            eprintln!("[icons] GetDIBits copied no scanlines");
        }
        return None;
    }

    // GDI gives BGRA; PNG wants RGBA.
    let mut opaque = true;
    for chunk in pixels.chunks_exact_mut(4) {
        chunk.swap(0, 2);
        if chunk[3] != 0 {
            opaque = false;
        }
    }

    // Some older icons carry no alpha channel at all, leaving it entirely
    // zero, which would encode as a fully transparent image. Treating those as
    // opaque is closer to right than rendering nothing.
    if opaque {
        for chunk in pixels.chunks_exact_mut(4) {
            chunk[3] = 255;
        }
    }

    encode_png(&pixels, width as u32, height as u32)
}

#[cfg(windows)]
fn encode_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// The lobes of the Lanczos filter [`shrink`] makes pictures smaller with.
const LOBES: f32 = 3.0;

/// The Lanczos filter's weight `x` source steps from a new pixel's center.
fn lanczos(x: f32) -> f32 {
    let sinc = |v: f32| {
        if v.abs() < 1e-6 {
            1.0
        } else {
            let turned = std::f32::consts::PI * v;
            turned.sin() / turned
        }
    };
    if x.abs() >= LOBES {
        0.0
    } else {
        sinc(x) * sinc(x / LOBES)
    }
}

/// For each of `made` new pixels along a side of `source` old ones, the old pixels it is made
/// from and their weights, summing to one.
fn taps(source: u32, made: u32) -> Vec<Vec<(usize, f32)>> {
    let step = source as f32 / made as f32;
    (0..made)
        .map(|at| {
            let center = (at as f32 + 0.5) * step;
            let first = (center - LOBES * step).floor().max(0.0) as u32;
            let last = ((center + LOBES * step).ceil() as u32).min(source);
            let mut weights: Vec<(usize, f32)> = (first..last)
                .map(|old| (old as usize, lanczos((old as f32 + 0.5 - center) / step)))
                .collect();
            let total: f32 = weights.iter().map(|(_, w)| w).sum();
            for (_, weight) in &mut weights {
                *weight /= total;
            }
            weights
        })
        .collect()
}

/// Premultiplied RGBA pixels, `width` by `height`, made `pixels` across on their longer side
/// with a Lanczos filter (three lobes, widened to the step, so every old pixel counts and edges
/// stay sharp), still premultiplied, so a transparent pixel lends no color: the new pixels with
/// their width and height. `None` when they are no larger, or `from` is not `width` by `height`
/// of them. The brain makes a large `.png` file's icon with it (`small_png`), and the
/// launcher's view the picture of each slot's size.
pub fn shrink(from: &[u8], width: u32, height: u32, pixels: u32) -> Option<(Vec<u8>, u32, u32)> {
    let longer = width.max(height);
    if pixels == 0 || longer <= pixels || from.len() != width as usize * height as usize * 4 {
        return None;
    }
    let ratio = longer as f32 / pixels as f32;
    let across = ((width as f32 / ratio).round() as u32).max(1);
    let down = ((height as f32 / ratio).round() as u32).max(1);
    // Across first, into `across` by `height`; then down.
    let mut wide = vec![0.0f32; (across * height * 4) as usize];
    for (x, weights) in taps(width, across).iter().enumerate() {
        for y in 0..height as usize {
            for &(old, weight) in weights {
                let at = (y * width as usize + old) * 4;
                for channel in 0..4 {
                    wide[(y * across as usize + x) * 4 + channel] += from[at + channel] as f32 * weight;
                }
            }
        }
    }
    let mut into = vec![0u8; (across * down * 4) as usize];
    for (y, weights) in taps(height, down).iter().enumerate() {
        for x in 0..across as usize {
            let mut sum = [0.0f32; 4];
            for &(old, weight) in weights {
                for (channel, total) in sum.iter_mut().enumerate() {
                    *total += wide[(old * across as usize + x) * 4 + channel] * weight;
                }
            }
            // The filter rings past the old range: alpha back into 0 to 255, each color into
            // 0 to its alpha, as premultiplied color must be.
            let alpha = sum[3].round().clamp(0.0, 255.0);
            let at = (y * across as usize + x) * 4;
            for channel in 0..3 {
                into[at + channel] = sum[channel].round().clamp(0.0, alpha) as u8;
            }
            into[at + 3] = alpha as u8;
        }
    }
    Some((into, across, down))
}

fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod across_runs {
    use super::{Icons, Saved};

    /// A picture an earlier version kept whole in the file is not read back, so the next ask
    /// makes it small; an icon of an ordinary size is read back as before.
    #[test]
    fn a_saved_icon_too_large_for_an_icon_is_not_read_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("icons.json");
        let saved = |path: &str, icon: String| Saved {
            path: path.to_string(),
            icon: Some(icon),
            stamped: 1,
            used: 0,
        };
        let whole = format!("data:image/gif;base64,{}", "A".repeat(super::SAVED_MOST + 1));
        let small = "data:image/png;base64,AAAA".to_string();
        let text = serde_json::to_string(&[
            saved("C:\\recording.gif", whole),
            saved("C:\\app.exe", small),
        ])
        .expect("the icons");
        std::fs::write(&file, text).expect("written");
        let icons = Icons::new(Some(file));
        icons.warm();
        assert!(
            icons.peek("C:\\recording.gif").is_none(),
            "a picture an earlier run kept whole was read back"
        );
        assert!(
            icons.peek("C:\\app.exe").is_some(),
            "an icon of an ordinary size was not read back"
        );
    }

    /// What one run extracted, the next run does not extract again.
    ///
    /// Extraction is shell and GDI calls, about a millisecond each, which is
    /// nothing until the first list of a run asks for thirty at once and every
    /// one of them is work the last run already did.
    #[test]
    fn a_saved_icon_is_there_on_the_next_run() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("icons.json");

        // A real file, so it has a real modification time to be stamped with.
        let subject = dir.path().join("thing.exe");
        std::fs::write(&subject, b"not really an executable").expect("written");
        let path = subject.to_string_lossy().to_string();

        // Written as though a previous run had extracted it. `extract` itself
        // needs the shell, which a test has no business calling.
        let saved = vec![Saved {
            path: path.clone(),
            icon: Some("data:image/png;base64,AAAA".to_string()),
            stamped: super::written_at(&path),
            used: 1,
        }];
        std::fs::write(&file, serde_json::to_string(&saved).expect("json")).expect("written");

        let icons = Icons::new(Some(file));
        icons.warm();

        assert_eq!(
            icons.data_uri(&path),
            Some("data:image/png;base64,AAAA".to_string()),
            "the icon from the last run was not used"
        );
    }

    /// An application that updates gets its icon read again.
    ///
    /// The file behind an icon keeps its path, so a cache keyed on the path
    /// alone would show the old icon until something evicted it, which for
    /// something launched every day is never.
    #[test]
    fn an_icon_whose_file_has_changed_is_not_reused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("icons.json");

        let subject = dir.path().join("thing.exe");
        std::fs::write(&subject, b"version one").expect("written");
        let path = subject.to_string_lossy().to_string();

        // Stamped with a time that is not this file's.
        let saved = vec![Saved {
            path: path.clone(),
            icon: Some("data:image/png;base64,OLD".to_string()),
            stamped: super::written_at(&path).saturating_sub(60),
            used: 1,
        }];
        std::fs::write(&file, serde_json::to_string(&saved).expect("json")).expect("written");

        let icons = Icons::new(Some(file));
        icons.warm();

        assert_ne!(
            icons.data_uri(&path),
            Some("data:image/png;base64,OLD".to_string()),
            "a stale icon was handed back for a file that had been written since"
        );
    }

    /// Nothing to read is not a problem.
    #[test]
    fn a_missing_file_is_not_a_problem() {
        let dir = tempfile::tempdir().expect("temp dir");
        let icons = Icons::new(Some(dir.path().join("nothing-here.json")));

        icons.warm();
        icons.save();
    }

    /// Nowhere to write is not a problem either, which is how tests run.
    #[test]
    fn no_file_at_all_still_caches_for_this_run() {
        let icons = Icons::new(None);

        icons.warm();
        icons.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two attributes that mean the bytes are elsewhere.
    #[test]
    fn a_cloud_placeholder_is_recognised() {
        assert!(wants_recall(0x0004_0000), "recall on open");
        assert!(wants_recall(0x0040_0000), "recall on data access");

        // Beside the ordinary attributes a real file carries.
        assert!(wants_recall(0x0004_0000 | 0x0000_0020), "beside ARCHIVE");
    }

    /// `FILE_ATTRIBUTE_OFFLINE` predates cloud files by decades and tape
    /// archival software sets it. Reading it as a placeholder would drop the
    /// icons of files that are sitting right there.
    #[test]
    fn offline_on_its_own_is_not_a_placeholder() {
        assert!(!wants_recall(0x0000_1000), "OFFLINE alone");
        assert!(!wants_recall(0x0000_0020), "an ordinary file");
        assert!(!wants_recall(0x0000_0010), "a directory");
        assert!(!wants_recall(0), "nothing set");
    }
}
