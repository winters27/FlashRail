//! Doing things to files, as opposed to finding them.
//!
//! The arithmetic and the filesystem work behind the file actions, kept apart
//! from the actions themselves so it can be tested without an application, a
//! window or a clipboard. Every function here takes paths and returns a
//! result; none of them know what a launcher is.

use std::path::{Path, PathBuf};

/// What a file is called, for saying what happened to it.
pub fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// A file's SHA-256, lower case hex.
///
/// Read in blocks. An installer is hundreds of megabytes and there is no
/// reason for any of it to be resident at once, let alone all of it.
pub fn sha256(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut file =
        std::fs::File::open(path).map_err(|err| format!("could not open that file: {err}"))?;

    let mut hasher = Sha256::new();
    let mut block = vec![0u8; 64 * 1024];

    loop {
        let read = file
            .read(&mut block)
            .map_err(|err| format!("could not read that file: {err}"))?;

        if read == 0 {
            break;
        }

        hasher.update(&block[..read]);
    }

    Ok(format!("{:x}", hasher.finalize()))
}

/// A name nothing is using yet, given one somebody wanted.
///
/// `report.zip` becomes `report (2).zip`, then `report (3).zip`. The suffix
/// goes before the extension rather than after, because `report.zip (2)` is
/// not a zip file as far as anything else on the machine is concerned.
///
/// Bounded. A directory with a thousand of them is somebody's mistake rather
/// than a case to serve, and an unbounded loop on a filesystem that reports
/// every name as taken would spin for ever.
pub fn free_name(wanted: &Path) -> Option<PathBuf> {
    if !wanted.exists() {
        return Some(wanted.to_path_buf());
    }

    let parent = wanted.parent()?;
    let stem = wanted.file_stem()?.to_string_lossy().into_owned();
    let extension = wanted
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    (2..1000).find_map(|n| {
        let candidate = parent.join(format!("{stem} ({n}){extension}"));
        (!candidate.exists()).then_some(candidate)
    })
}

/// Whether a name is one a file can actually have on this platform.
///
/// Checked before touching anything, so a rename fails with a sentence
/// somebody can act on rather than an error number from the filesystem.
///
/// The reserved names are the ones Windows has kept since DOS. `CON.txt` is
/// still `CON`, so the extension is not what saves it, and creating one
/// produces an error nobody would connect to the name they typed.
pub fn usable_name(name: &str) -> Result<(), String> {
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];

    let trimmed = name.trim();

    if trimmed.is_empty() {
        return Err("a file needs a name".to_string());
    }

    if let Some(bad) = trimmed.chars().find(|c| r#"\/:*?"<>|"#.contains(*c)) {
        return Err(format!("a name cannot contain {bad}"));
    }

    if trimmed.chars().any(|c| (c as u32) < 32) {
        return Err("a name cannot contain control characters".to_string());
    }

    // Windows silently drops a trailing dot, so a file named "report."
    // becomes "report" and the rename appears to have half worked.
    //
    // A trailing space is dropped by Windows too and is not refused here: it
    // has already been trimmed off above, because nobody types one on purpose
    // and a stray one is not worth an error. `rename` trims to match.
    if trimmed.ends_with('.') {
        return Err("a name cannot end with a dot".to_string());
    }

    let stem = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();

    if RESERVED.contains(&stem.as_str()) {
        return Err(format!("{stem} is a name Windows keeps for itself"));
    }

    Ok(())
}

/// Renames a file or folder, keeping it where it is.
///
/// Returns where it ended up. The name is checked first and an existing name
/// is refused rather than overwritten: renaming one file onto another is how
/// somebody loses the other one, and no undo would bring it back.
pub fn rename(path: &Path, to: &str) -> Result<PathBuf, String> {
    usable_name(to)?;

    let parent = path
        .parent()
        .ok_or_else(|| "that has nowhere to be renamed in".to_string())?;
    let target = parent.join(to.trim());

    if target == path {
        return Err("that is already its name".to_string());
    }

    // `exists` follows links and is a moment out of date by the time the
    // rename runs, so this is a courtesy rather than a guarantee. It turns the
    // common case into a sentence instead of an overwrite.
    if target.exists() {
        return Err(format!("{to} is already there"));
    }

    std::fs::rename(path, &target).map_err(|err| format!("could not rename that: {err}"))?;

    Ok(target)
}

/// The folders somebody is likely to be moving something into.
///
/// What is offered before a single letter is typed, and it decides whether
/// this feature is one keystroke or twenty. The folders already used come
/// first, because "the place I always put these" beats any list somebody else
/// wrote; the standard places follow, so the list is never empty on a machine
/// that has not moved anything yet.
///
/// Anything that has stopped existing is dropped rather than offered and then
/// refused, and a folder named twice is kept once, at its first position.
pub fn likely_destinations(recent: Vec<String>, beside: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    let standard = [
        "Desktop",
        "Downloads",
        "Documents",
        "Pictures",
        "Music",
        "Videos",
    ];

    let home = std::env::var("USERPROFILE")
        .ok()
        .filter(|home| !home.is_empty());

    /*
     * The folders sitting next to the thing being moved.
     *
     * Second, after the ones already used and before the standard places,
     * because "into that folder there" is what most moves are: a download
     * beside the folder it belongs in, a file beside the archive folder it
     * came from.
     *
     * These are read off the disk rather than looked up, which matters more
     * than it sounds. A folder made a minute ago is not in any index yet, and
     * a folder somebody just made is exactly the one they are about to move
     * something into. Searching alone answered "Nothing found" for it.
     */
    let siblings: Vec<String> = beside
        .parent()
        .and_then(|parent| std::fs::read_dir(parent).ok())
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.path().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();

    let places = recent.into_iter().chain(siblings).chain(
        home.iter()
            .flat_map(|home| {
                standard
                    .iter()
                    .map(|folder| format!("{home}\\{folder}"))
                    .collect::<Vec<_>>()
            })
            .chain(home.clone()),
    );

    for place in places {
        // Compared case-insensitively because Windows paths are, so the same
        // folder reached two ways is one folder.
        let key = place.to_lowercase();

        if !seen.insert(key) {
            continue;
        }

        if std::path::Path::new(&place).is_dir() {
            out.push(place);
        }
    }

    out
}

/// Moves a file or folder into another folder, and says where it landed.
///
/// ## Three things this refuses, and why each one matters
///
/// **A folder into itself, or into anything inside it.** `fs::rename` gives an
/// unhelpful error for the first and the copy fallback below would walk into
/// its own output forever on the second. Caught by comparing the paths, before
/// anything touches the disk.
///
/// **A name that is already taken.** Moving over the top of something is a
/// silent deletion of whatever was there. `exists` is a moment out of date by
/// the time the move runs, so this is a courtesy rather than a guarantee, and
/// the rename underneath will refuse a genuine race on its own.
///
/// **Somewhere that is not a folder.** Otherwise the destination becomes a
/// name and this is a rename wearing the wrong word.
///
/// ## Why there is a copy at all
///
/// `fs::rename` cannot cross a volume. Windows answers `ERROR_NOT_SAME_DEVICE`
/// and nothing moves, which reads as the feature not working: the launcher
/// offers a folder, somebody picks it, and nothing happens. Between drives the
/// only way is to copy and then remove, so that is what happens, and a failure
/// part way through takes the half-written copy with it rather than leaving
/// two incomplete versions and no way to tell which is which.
pub fn move_to(path: &Path, folder: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .ok_or_else(|| "that has no name to move".to_string())?;

    if !folder.is_dir() {
        return Err(format!("{} is not a folder", name_of(folder)));
    }

    let target = folder.join(name);

    if target == path {
        return Err(format!("{} is already there", name_of(path)));
    }

    // A folder cannot go inside itself, and this is the check that stops the
    // copy below walking into its own output.
    if path.is_dir() && folder.starts_with(path) {
        return Err(format!("{} cannot go inside itself", name_of(path)));
    }

    if target.exists() {
        return Err(format!(
            "{} already has something called {}",
            name_of(folder),
            name_of(path),
        ));
    }

    // The cheap way first. Within one volume this is a directory entry being
    // rewritten, whatever the size of what is being moved.
    match std::fs::rename(path, &target) {
        Ok(()) => return Ok(target),
        Err(err) if !crosses_a_volume(&err) => {
            return Err(format!("could not move that: {err}"));
        }
        // Different drives. Fall through and copy.
        Err(_) => {}
    }

    if let Err(err) = copy_across(path, &target) {
        // Take the half-written copy with it. Leaving it behind means two
        // incomplete versions and nothing saying which one is real.
        let _ = if target.is_dir() {
            std::fs::remove_dir_all(&target)
        } else {
            std::fs::remove_file(&target)
        };

        return Err(err);
    }

    let removed = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };

    if let Err(err) = removed {
        // The copy landed, so this is not a failed move: it is a move that
        // left the original behind. Said plainly, because the difference
        // decides what somebody does next.
        return Err(format!(
            "copied {} to {} but could not remove the original: {err}",
            name_of(path),
            name_of(folder),
        ));
    }

    Ok(target)
}

/// Whether this failure is the one that means "those are different drives".
///
/// Windows answers `ERROR_NOT_SAME_DEVICE`, which is 17, and so does Unix with
/// `EXDEV`. Matched on the raw number because the portable `ErrorKind` for it
/// was not stable when this was written, and treating every rename failure as
/// a cross-volume one would turn a permission error into a needless copy of
/// something large.
fn crosses_a_volume(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(17)
}

/// Copies a file, or a whole folder, to a path that does not exist yet.
fn copy_across(from: &Path, to: &Path) -> Result<(), String> {
    if from.is_file() {
        std::fs::copy(from, to).map_err(|err| format!("could not copy that: {err}"))?;
        return Ok(());
    }

    std::fs::create_dir_all(to).map_err(|err| format!("could not make {}: {err}", name_of(to)))?;

    let entries = std::fs::read_dir(from)
        .map_err(|err| format!("could not read {}: {err}", name_of(from)))?;

    for entry in entries {
        let entry = entry.map_err(|err| format!("could not read {}: {err}", name_of(from)))?;
        copy_across(&entry.path(), &to.join(entry.file_name()))?;
    }

    Ok(())
}

/// Puts a file or folder into a zip beside it, and says where.
pub fn compress(path: &Path) -> Result<PathBuf, String> {
    let parent = path
        .parent()
        .ok_or_else(|| "that has nowhere to be compressed into".to_string())?;
    let stem = path
        .file_stem()
        .ok_or_else(|| "that has no name to use".to_string())?
        .to_string_lossy()
        .into_owned();

    let into = free_name(&parent.join(format!("{stem}.zip")))
        .ok_or_else(|| "there is no free name for the archive".to_string())?;

    let file =
        std::fs::File::create(&into).map_err(|err| format!("could not make the archive: {err}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let options: zip::write::FileOptions<'_, ()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let result = if path.is_dir() {
        add_dir(&mut zip, path, path, &options)
    } else {
        add_file(&mut zip, path, &name_of(path), &options)
    };

    // Finished on every path, including the failing one: a half-written zip
    // left open is a file nothing can read and nothing will clean up.
    let finish = zip.finish();

    if let Err(reason) = result {
        let _ = std::fs::remove_file(&into);
        return Err(reason);
    }

    finish.map_err(|err| format!("could not finish the archive: {err}"))?;

    Ok(into)
}

fn add_file(
    zip: &mut zip::ZipWriter<std::fs::File>,
    path: &Path,
    name: &str,
    options: &zip::write::FileOptions<'_, ()>,
) -> Result<(), String> {
    use std::io::{Read, Write};

    zip.start_file(name, *options)
        .map_err(|err| format!("could not add {name}: {err}"))?;

    let mut file =
        std::fs::File::open(path).map_err(|err| format!("could not read {name}: {err}"))?;
    let mut block = vec![0u8; 64 * 1024];

    loop {
        let read = file
            .read(&mut block)
            .map_err(|err| format!("could not read {name}: {err}"))?;

        if read == 0 {
            break;
        }

        zip.write_all(&block[..read])
            .map_err(|err| format!("could not write {name}: {err}"))?;
    }

    Ok(())
}

fn add_dir(
    zip: &mut zip::ZipWriter<std::fs::File>,
    root: &Path,
    at: &Path,
    options: &zip::write::FileOptions<'_, ()>,
) -> Result<(), String> {
    let entries =
        std::fs::read_dir(at).map_err(|err| format!("could not read that folder: {err}"))?;

    for entry in entries.flatten() {
        let path = entry.path();

        // Paths inside a zip are relative to what was compressed, and use
        // forward slashes whatever the platform: a backslash is a legal
        // character in a name on the other side of the archive.
        let inside = path
            .strip_prefix(root)
            .map_err(|_| "a path escaped the folder being compressed".to_string())?
            .to_string_lossy()
            .replace('\\', "/");

        if path.is_dir() {
            add_dir(zip, root, &path, options)?;
        } else {
            add_file(zip, &path, &inside, options)?;
        }
    }

    Ok(())
}

/// Which checksum a piece of text looks like, if any.
///
/// Length is the whole of it: these are hex strings and nothing else
/// distinguishes them. Knowing which kind matters because comparing a SHA-256
/// against a SHA-1 is not a mismatch, it is the wrong question, and reporting
/// it as "does not match" would send somebody off to re-download a file that
/// was fine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checksum {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl Checksum {
    pub fn name(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha512 => "SHA-512",
        }
    }
}

/// The checksum a piece of text is, if it is one at all.
///
/// Whitespace either side is expected: a hash copied off a page usually brings
/// some with it, and some tools print it in spaced groups, which is why the
/// spaces inside are taken out rather than being treated as a refusal.
pub fn looks_like_checksum(text: &str) -> Option<Checksum> {
    let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();

    if cleaned.is_empty() || !cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }

    match cleaned.len() {
        32 => Some(Checksum::Md5),
        40 => Some(Checksum::Sha1),
        64 => Some(Checksum::Sha256),
        128 => Some(Checksum::Sha512),
        _ => None,
    }
}

/// Whether two checksums are the same, ignoring how they were written.
///
/// Case and spacing differ between the tools that print them, and neither is
/// part of the value. A comparison that says no because one side is upper case
/// is worse than no comparison.
pub fn same_checksum(a: &str, b: &str) -> bool {
    let tidy = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(|c| c.to_lowercase())
            .collect()
    };

    let (a, b) = (tidy(a), tidy(b));

    !a.is_empty() && a == b
}

/// The longest a rename of something Flashrail has just written waits for whatever holds it.
pub const SETTLE_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Renames `from` to `to`, waiting out a hold on what was just written there, [`SETTLE_WAIT`]
/// at most, then reporting the error.
///
/// For a file or folder Flashrail has just written and now moves into place. Real-time scanning
/// opens a file the moment it is closed, and while any file inside a folder is open, by anyone
/// and however it is shared, Windows refuses to rename the folder with `ERROR_ACCESS_DENIED`
/// (5); a file held without delete sharing refuses with `ERROR_SHARING_VIOLATION` (32).
/// Measured 2026-11-23: twelve build-like folders written and renamed at once were refused 19
/// times in 2,400, and the Restart Manager named no process holding them, so the holder was in
/// the kernel. A scan lets go in milliseconds, so the rename is tried again with a growing
/// pause, as installers do. Any other error is reported at once.
pub fn rename_just_written(from: &Path, to: &Path) -> std::io::Result<()> {
    settled_by(std::time::Instant::now() + SETTLE_WAIT, || {
        std::fs::rename(from, to)
    })
}

/// Runs `attempt` until it succeeds, fails other than by a hold, or `until` has passed: no pause
/// runs past `until`, so a try made at or after it is the last.
fn settled_by<T>(
    until: std::time::Instant,
    mut attempt: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    const FIRST_PAUSE: std::time::Duration = std::time::Duration::from_millis(10);
    const LONGEST_PAUSE: std::time::Duration = std::time::Duration::from_millis(200);

    let mut pause = FIRST_PAUSE;
    loop {
        let err = match attempt() {
            Ok(done) => return Ok(done),
            Err(err) => err,
        };
        let now = std::time::Instant::now();
        let held = matches!(err.raw_os_error(), Some(5 | 32));
        if !held || now >= until {
            return Err(err);
        }
        std::thread::sleep(pause.min(until - now));
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flashrail-file-ops-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    mod where_to_move_things {
        use super::*;

        /// The folder somebody just made is the one they are about to use.
        ///
        /// Searching alone answered "Nothing found" for it, because no index
        /// has seen a folder made a minute ago. These are read off the disk.
        #[test]
        fn the_folders_beside_it_are_offered() {
            let dir = scratch("beside");
            let file = dir.join("note.txt");
            std::fs::write(&file, b"a").expect("written");
            std::fs::create_dir_all(dir.join("archive")).expect("made");
            std::fs::create_dir_all(dir.join("drafts")).expect("made");

            let offered = likely_destinations(Vec::new(), &file);

            for wanted in ["archive", "drafts"] {
                assert!(
                    offered.iter().any(|folder| folder.ends_with(wanted)),
                    "{wanted} was not offered: {offered:?}",
                );
            }
        }

        /// A file beside it is not somewhere to put anything.
        #[test]
        fn only_the_folders_beside_it() {
            let dir = scratch("beside-files");
            let file = dir.join("note.txt");
            std::fs::write(&file, b"a").expect("written");
            std::fs::write(dir.join("other.txt"), b"b").expect("written");

            let offered = likely_destinations(Vec::new(), &file);
            assert!(
                !offered.iter().any(|folder| folder.ends_with("other.txt")),
                "a file was offered as a destination: {offered:?}",
            );
        }

        /// What was used before comes first. It is the best guess there is.
        #[test]
        fn the_folders_already_used_come_first() {
            let dir = scratch("recent-first");
            let file = dir.join("note.txt");
            std::fs::write(&file, b"a").expect("written");
            let used = dir.join("used-before");
            std::fs::create_dir_all(&used).expect("made");
            std::fs::create_dir_all(dir.join("aaa-alphabetically-first")).expect("made");

            let offered = likely_destinations(vec![used.to_string_lossy().to_string()], &file);

            assert_eq!(offered.first().map(String::as_str), used.to_str());
        }

        /// Offered twice is a repeated row, and a repeated row is a repeated
        /// id, which the list draws once at best.
        #[test]
        fn a_folder_reached_two_ways_is_offered_once() {
            let dir = scratch("no-repeats");
            let file = dir.join("note.txt");
            std::fs::write(&file, b"a").expect("written");
            let both = dir.join("both");
            std::fs::create_dir_all(&both).expect("made");

            // Once as a folder used before, and once as a folder beside it.
            let offered = likely_destinations(vec![both.to_string_lossy().to_string()], &file);

            let times = offered
                .iter()
                .filter(|folder| folder.eq_ignore_ascii_case(&both.to_string_lossy()))
                .count();

            assert_eq!(times, 1, "offered {times} times: {offered:?}");
        }

        /// A folder that has been removed since is not offered and then
        /// refused, which reads as the picker being broken.
        #[test]
        fn a_folder_that_is_gone_is_not_offered() {
            let dir = scratch("gone");
            let file = dir.join("note.txt");
            std::fs::write(&file, b"a").expect("written");

            let offered = likely_destinations(
                vec![dir.join("never-existed").to_string_lossy().to_string()],
                &file,
            );

            assert!(
                !offered
                    .iter()
                    .any(|folder| folder.ends_with("never-existed")),
                "{offered:?}",
            );
        }
    }

    mod moving {
        use super::*;

        #[test]
        fn a_file_lands_in_the_folder_and_leaves_nothing_behind() {
            let dir = scratch("move-file");
            let from = dir.join("note.txt");
            let into = dir.join("somewhere");
            std::fs::write(&from, b"hello").expect("written");
            std::fs::create_dir_all(&into).expect("made");

            let landed = move_to(&from, &into).expect("moves");

            assert_eq!(landed, into.join("note.txt"));
            assert!(landed.exists(), "it is not where it was put");
            assert!(!from.exists(), "the original is still there");
            assert_eq!(std::fs::read(&landed).expect("read"), b"hello");
        }

        #[test]
        fn a_whole_folder_moves_with_what_is_in_it() {
            let dir = scratch("move-folder");
            let from = dir.join("project");
            std::fs::create_dir_all(from.join("src")).expect("made");
            std::fs::write(from.join("src").join("main.rs"), b"fn main() {}").expect("written");
            let into = dir.join("archive");
            std::fs::create_dir_all(&into).expect("made");

            let landed = move_to(&from, &into).expect("moves");

            assert!(landed.join("src").join("main.rs").exists());
            assert!(!from.exists());
        }

        /// Moving over the top of something is a silent deletion of whatever
        /// was there, which is the one outcome nobody would ask for.
        #[test]
        fn a_name_already_taken_is_refused_rather_than_overwritten() {
            let dir = scratch("move-clash");
            let from = dir.join("note.txt");
            let into = dir.join("somewhere");
            std::fs::write(&from, b"new").expect("written");
            std::fs::create_dir_all(&into).expect("made");
            std::fs::write(into.join("note.txt"), b"old").expect("written");

            let refused = move_to(&from, &into).expect_err("refuses");
            assert!(refused.contains("already has"), "{refused}");

            // Both of them still exactly as they were.
            assert_eq!(std::fs::read(&from).expect("read"), b"new");
            assert_eq!(std::fs::read(into.join("note.txt")).expect("read"), b"old");
        }

        /// The trap that would make the copy below walk into its own output.
        #[test]
        fn a_folder_cannot_go_inside_itself() {
            let dir = scratch("move-into-self");
            let from = dir.join("project");
            let inside = from.join("nested");
            std::fs::create_dir_all(&inside).expect("made");

            let straight = move_to(&from, &from).expect_err("refuses");
            assert!(straight.contains("inside itself"), "{straight}");

            let deeper = move_to(&from, &inside).expect_err("refuses");
            assert!(deeper.contains("inside itself"), "{deeper}");

            assert!(inside.exists(), "the folder was disturbed");
        }

        #[test]
        fn somewhere_that_is_not_a_folder_is_refused() {
            let dir = scratch("move-into-file");
            let from = dir.join("note.txt");
            let wrong = dir.join("other.txt");
            std::fs::write(&from, b"a").expect("written");
            std::fs::write(&wrong, b"b").expect("written");

            let refused = move_to(&from, &wrong).expect_err("refuses");
            assert!(refused.contains("not a folder"), "{refused}");
        }

        #[test]
        fn a_folder_that_is_not_there_is_refused() {
            let dir = scratch("move-nowhere");
            let from = dir.join("note.txt");
            std::fs::write(&from, b"a").expect("written");

            let refused = move_to(&from, &dir.join("missing")).expect_err("refuses");
            assert!(refused.contains("not a folder"), "{refused}");
            assert!(from.exists());
        }

        /// Moving something to where it already is says so rather than
        /// reporting a move that did not happen.
        #[test]
        fn moving_to_where_it_already_is_says_so() {
            let dir = scratch("move-same");
            let from = dir.join("note.txt");
            std::fs::write(&from, b"a").expect("written");

            let refused = move_to(&from, &dir).expect_err("refuses");
            assert!(refused.contains("already there"), "{refused}");
            assert!(from.exists());
        }

        /// Only the real one, or a permission error turns into a needless copy
        /// of something that may be enormous.
        #[test]
        fn only_a_cross_volume_failure_falls_back_to_copying() {
            use std::io::{Error, ErrorKind};

            assert!(crosses_a_volume(&Error::from_raw_os_error(17)));
            assert!(!crosses_a_volume(&Error::from_raw_os_error(5)));
            assert!(!crosses_a_volume(&Error::new(ErrorKind::Other, "no code")));
        }

        /// The copy path is what runs between two drives, and this machine may
        /// have only one, so it is exercised directly.
        #[test]
        fn the_copy_used_between_drives_carries_a_whole_tree() {
            let dir = scratch("copy-across");
            let from = dir.join("tree");
            std::fs::create_dir_all(from.join("a").join("b")).expect("made");
            std::fs::write(from.join("top.txt"), b"1").expect("written");
            std::fs::write(from.join("a").join("mid.txt"), b"2").expect("written");
            std::fs::write(from.join("a").join("b").join("deep.txt"), b"3").expect("written");

            let to = dir.join("copied");
            copy_across(&from, &to).expect("copies");

            assert_eq!(std::fs::read(to.join("top.txt")).expect("read"), b"1");
            assert_eq!(
                std::fs::read(to.join("a").join("mid.txt")).expect("read"),
                b"2"
            );
            assert_eq!(
                std::fs::read(to.join("a").join("b").join("deep.txt")).expect("read"),
                b"3",
            );
        }
    }

    mod hashing {
        use super::*;

        /// The published answer for an empty file, so this is checked against
        /// the world rather than against itself.
        #[test]
        fn an_empty_file_hashes_to_the_known_value() {
            let dir = scratch("hash-empty");
            let path = dir.join("nothing");
            std::fs::write(&path, b"").expect("written");

            assert_eq!(
                sha256(&path).expect("hashes"),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            );
        }

        /// Likewise: "abc" is the canonical SHA-256 test vector.
        #[test]
        fn a_known_string_hashes_to_the_known_value() {
            let dir = scratch("hash-abc");
            let path = dir.join("abc");
            std::fs::write(&path, b"abc").expect("written");

            assert_eq!(
                sha256(&path).expect("hashes"),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            );
        }

        /// Bigger than the read block, so the loop is actually exercised.
        #[test]
        fn a_file_larger_than_one_block_hashes_the_whole_of_it() {
            let dir = scratch("hash-big");
            let one = dir.join("one");
            let two = dir.join("two");

            let mut body = vec![7u8; 200 * 1024];
            std::fs::write(&one, &body).expect("written");
            // One byte different, right at the end, past several blocks.
            *body.last_mut().expect("not empty") = 8;
            std::fs::write(&two, &body).expect("written");

            assert_ne!(
                sha256(&one).expect("hashes"),
                sha256(&two).expect("hashes"),
                "a change in the last block did not change the hash",
            );
        }

        #[test]
        fn a_file_that_is_not_there_says_so() {
            let dir = scratch("hash-absent");

            assert!(sha256(&dir.join("nothing")).is_err());
        }
    }

    mod names {
        use super::*;

        #[test]
        fn an_ordinary_name_is_fine() {
            assert!(usable_name("report.txt").is_ok());
            assert!(usable_name("a name with spaces.md").is_ok());
        }

        #[test]
        fn nothing_is_not_a_name() {
            assert!(usable_name("").is_err());
            assert!(usable_name("   ").is_err());
        }

        #[test]
        fn the_characters_a_path_is_made_of_are_refused() {
            for bad in [
                r"a\b", "a/b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b",
            ] {
                assert!(usable_name(bad).is_err(), "{bad:?} was allowed");
            }
        }

        /// Windows drops a trailing dot silently, so the file ends up with a
        /// different name than the one that was typed and the rename looks
        /// half broken. Saying so beats letting it happen.
        #[test]
        fn a_trailing_dot_is_refused() {
            assert!(usable_name("report.").is_err());
            assert!(usable_name("report..").is_err());
        }

        /// A trailing space is tidied rather than refused. Windows would drop
        /// it too, but nobody types one on purpose and a stray one at the end
        /// of a name is not worth an error. `rename` trims to match.
        #[test]
        fn a_trailing_space_is_tidied_rather_than_refused() {
            assert!(usable_name("report.txt ").is_ok());
        }

        /// `CON.txt` is still `CON`, so the extension does not save it.
        #[test]
        fn the_names_windows_keeps_are_refused_with_or_without_an_extension() {
            for bad in ["CON", "con", "NUL", "COM1", "LPT9", "CON.txt", "nul.log"] {
                assert!(usable_name(bad).is_err(), "{bad:?} was allowed");
            }
        }

        #[test]
        fn a_name_that_merely_contains_a_reserved_word_is_fine() {
            assert!(usable_name("console.log").is_ok());
            assert!(usable_name("recon.txt").is_ok());
        }
    }

    mod free_names {
        use super::*;

        #[test]
        fn a_name_nothing_uses_is_the_name() {
            let dir = scratch("free-clear");
            let wanted = dir.join("report.zip");

            assert_eq!(free_name(&wanted), Some(wanted));
        }

        /// The number goes before the extension: `report.zip (2)` is not a zip
        /// file as far as anything else on the machine is concerned.
        #[test]
        fn a_taken_name_gets_a_number_before_the_extension() {
            let dir = scratch("free-taken");
            std::fs::write(dir.join("report.zip"), b"x").expect("written");

            assert_eq!(
                free_name(&dir.join("report.zip")),
                Some(dir.join("report (2).zip")),
            );
        }

        #[test]
        fn it_keeps_counting_past_the_second() {
            let dir = scratch("free-many");
            std::fs::write(dir.join("report.zip"), b"x").expect("written");
            std::fs::write(dir.join("report (2).zip"), b"x").expect("written");

            assert_eq!(
                free_name(&dir.join("report.zip")),
                Some(dir.join("report (3).zip")),
            );
        }

        #[test]
        fn a_name_with_no_extension_still_works() {
            let dir = scratch("free-bare");
            std::fs::write(dir.join("notes"), b"x").expect("written");

            assert_eq!(free_name(&dir.join("notes")), Some(dir.join("notes (2)")));
        }
    }

    mod renaming {
        use super::*;

        #[test]
        fn a_file_ends_up_with_the_new_name() {
            let dir = scratch("rename-plain");
            let from = dir.join("before.txt");
            std::fs::write(&from, b"body").expect("written");

            let to = rename(&from, "after.txt").expect("renames");

            assert_eq!(to, dir.join("after.txt"));
            assert!(!from.exists());
            assert_eq!(std::fs::read(&to).expect("read"), b"body");
        }

        /// Renaming one file onto another is how somebody loses the other one,
        /// and no undo would bring it back.
        #[test]
        fn it_refuses_to_land_on_something_that_is_already_there() {
            let dir = scratch("rename-onto");
            let from = dir.join("one.txt");
            std::fs::write(&from, b"one").expect("written");
            std::fs::write(dir.join("two.txt"), b"two").expect("written");

            assert!(rename(&from, "two.txt").is_err());
            assert_eq!(
                std::fs::read(dir.join("two.txt")).expect("read"),
                b"two",
                "the other file was overwritten",
            );
        }

        #[test]
        fn a_name_that_is_not_usable_is_refused_before_anything_moves() {
            let dir = scratch("rename-bad");
            let from = dir.join("one.txt");
            std::fs::write(&from, b"one").expect("written");

            assert!(rename(&from, "a/b.txt").is_err());
            assert!(from.exists(), "the file moved anyway");
        }

        #[test]
        fn renaming_something_to_its_own_name_says_so() {
            let dir = scratch("rename-same");
            let from = dir.join("one.txt");
            std::fs::write(&from, b"one").expect("written");

            assert!(rename(&from, "one.txt").is_err());
            assert!(from.exists());
        }
    }

    mod compressing {
        use super::*;

        fn names_in(zip: &Path) -> Vec<String> {
            let file = std::fs::File::open(zip).expect("open");
            let mut archive = zip::ZipArchive::new(file).expect("read");

            (0..archive.len())
                .map(|at| archive.by_index(at).expect("entry").name().to_string())
                .collect()
        }

        #[test]
        fn a_file_becomes_a_zip_beside_it() {
            let dir = scratch("zip-file");
            let path = dir.join("report.txt");
            std::fs::write(&path, b"the body").expect("written");

            let made = compress(&path).expect("compresses");

            assert_eq!(made, dir.join("report.zip"));
            assert_eq!(names_in(&made), vec!["report.txt"]);
        }

        #[test]
        fn a_folder_keeps_its_shape_inside_the_archive() {
            let dir = scratch("zip-folder");
            let root = dir.join("project");
            std::fs::create_dir_all(root.join("deep")).expect("dirs");
            std::fs::write(root.join("top.txt"), b"top").expect("written");
            std::fs::write(root.join("deep").join("under.txt"), b"under").expect("written");

            let made = compress(&root).expect("compresses");

            let mut found = names_in(&made);
            found.sort();
            // Forward slashes whatever the platform: a backslash is a legal
            // character in a name on the other side of the archive.
            assert_eq!(found, vec!["deep/under.txt", "top.txt"]);
        }

        #[test]
        fn a_second_archive_does_not_overwrite_the_first() {
            let dir = scratch("zip-twice");
            let path = dir.join("report.txt");
            std::fs::write(&path, b"body").expect("written");

            let first = compress(&path).expect("compresses");
            let second = compress(&path).expect("compresses again");

            assert_ne!(first, second);
            assert_eq!(second, dir.join("report (2).zip"));
            assert!(first.exists(), "the first archive was replaced");
        }

        #[test]
        fn what_went_in_comes_back_out_unchanged() {
            use std::io::Read;

            let dir = scratch("zip-roundtrip");
            let path = dir.join("report.txt");
            let body: Vec<u8> = (0..50_000u32).map(|n| (n % 251) as u8).collect();
            std::fs::write(&path, &body).expect("written");

            let made = compress(&path).expect("compresses");

            let file = std::fs::File::open(&made).expect("open");
            let mut archive = zip::ZipArchive::new(file).expect("read");
            let mut entry = archive.by_name("report.txt").expect("entry");
            let mut back = Vec::new();
            entry.read_to_end(&mut back).expect("read out");

            assert_eq!(back, body);
        }

        #[test]
        fn something_that_is_not_there_says_so_and_leaves_nothing_behind() {
            let dir = scratch("zip-absent");

            assert!(compress(&dir.join("nothing.txt")).is_err());
            // The half-made archive is cleaned up rather than left as a file
            // nothing can read.
            assert!(!dir.join("nothing.zip").exists());
        }
    }
}

#[cfg(test)]
mod checksums {
    use super::*;

    const SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn each_length_is_the_checksum_it_belongs_to() {
        assert_eq!(looks_like_checksum(&"a".repeat(32)), Some(Checksum::Md5));
        assert_eq!(looks_like_checksum(&"a".repeat(40)), Some(Checksum::Sha1));
        assert_eq!(looks_like_checksum(SHA256), Some(Checksum::Sha256));
        assert_eq!(
            looks_like_checksum(&"f".repeat(128)),
            Some(Checksum::Sha512)
        );
    }

    /// A hash copied off a page brings whitespace with it, and some tools
    /// print it in spaced groups.
    #[test]
    fn whitespace_around_it_and_inside_it_is_ignored() {
        assert_eq!(
            looks_like_checksum(&format!("  {SHA256}\n")),
            Some(Checksum::Sha256)
        );
        assert_eq!(
            looks_like_checksum(
                "ba7816bf 8f01cfea 414140de 5dae2223 b00361a3 96177a9c b410ff61 f20015ad"
            ),
            Some(Checksum::Sha256),
        );
    }

    #[test]
    fn ordinary_text_is_not_a_checksum() {
        assert_eq!(looks_like_checksum("hello"), None);
        assert_eq!(looks_like_checksum(""), None);
        assert_eq!(looks_like_checksum("   "), None);
        // Right length, but not hex.
        assert_eq!(looks_like_checksum(&"z".repeat(64)), None);
        // Hex, but no checksum is this long.
        assert_eq!(looks_like_checksum(&"a".repeat(50)), None);
    }

    /// A path can be all hex characters and is still not a checksum, because
    /// the slashes are not.
    #[test]
    fn something_with_punctuation_in_it_is_not_a_checksum() {
        assert_eq!(looks_like_checksum("abc/def"), None);
        assert_eq!(looks_like_checksum(&format!("sha256:{SHA256}")), None);
    }

    /// Case is not part of the value, and a comparison that says no because
    /// one side is upper case is worse than no comparison.
    #[test]
    fn case_and_spacing_do_not_make_two_checksums_different() {
        assert!(same_checksum(SHA256, &SHA256.to_uppercase()));
        assert!(same_checksum(SHA256, &format!("  {SHA256}  ")));
        assert!(same_checksum(
            SHA256,
            "BA7816BF 8F01CFEA 414140DE 5DAE2223 B00361A3 96177A9C B410FF61 F20015AD",
        ));
    }

    #[test]
    fn two_different_checksums_are_different() {
        assert!(!same_checksum(SHA256, &"a".repeat(64)));
    }

    /// Nothing matches nothing, or an empty clipboard would verify anything.
    #[test]
    fn nothing_never_matches() {
        assert!(!same_checksum("", ""));
        assert!(!same_checksum("   ", ""));
    }
}

/// A folder just written, with a file inside it held open on another thread, as real-time
/// scanning holds one, while it is renamed into place.
#[cfg(all(test, windows))]
mod renaming_what_was_just_written {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    /// A built folder holding one file, and where it goes.
    fn built(name: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let scratch = tempfile::tempdir().expect("a temp directory");
        let from = scratch.path().join(format!(".{name}.installing"));
        std::fs::create_dir_all(&from).expect("the folder");
        std::fs::write(from.join("bundle.js"), "export default 1;\n").expect("its file");
        let to = scratch.path().join(name);
        (scratch, from, to)
    }

    /// Holds `file` open on a thread of its own until told to let go, and says when it has.
    fn held(file: PathBuf) -> (mpsc::Sender<()>, mpsc::Receiver<()>, std::thread::JoinHandle<()>) {
        let (holding, opened) = mpsc::channel();
        let (release, let_go) = mpsc::channel::<()>();
        let (gone, closed) = mpsc::channel();
        let holder = std::thread::spawn(move || {
            let open = std::fs::File::open(&file).expect("the file opens");
            holding.send(()).expect("the case waits");
            let _ = let_go.recv();
            drop(open);
            let _ = gone.send(());
        });
        opened.recv().expect("the file is held");
        (release, closed, holder)
    }

    /// Refused while the file is held, then renamed once it is let go: the hold is released by
    /// the first refusal, not by a time, so the second try is the one that has to land.
    #[test]
    fn a_folder_let_go_within_the_wait_is_renamed() {
        let (_scratch, from, to) = built("demo");
        let (release, closed, holder) = held(from.join("bundle.js"));

        let mut refused = Vec::new();
        let renamed = settled_by(Instant::now() + SETTLE_WAIT, || {
            let tried = std::fs::rename(&from, &to);
            if let Err(err) = &tried {
                refused.push(err.raw_os_error());
                if refused.len() == 1 {
                    let _ = release.send(());
                    let _ = closed.recv();
                }
            }
            tried
        });
        holder.join().expect("the holder ends");

        assert_eq!(refused, [Some(5)], "the held folder's refusals");
        renamed.expect("the folder is renamed once its file is let go");
        assert!(to.join("bundle.js").is_file(), "it arrived whole");
        assert!(!from.exists(), "and left where it was built");
    }

    /// Held past the wait: the refusal is reported once the wait is up, never before it, and the
    /// folder is where it was.
    #[test]
    fn a_folder_held_past_the_wait_is_reported_at_the_wait() {
        let (_scratch, from, to) = built("demo");
        let (release, closed, holder) = held(from.join("bundle.js"));

        let asked = Instant::now();
        let said = rename_just_written(&from, &to).expect_err("a folder held throughout");
        let took = asked.elapsed();
        let _ = release.send(());
        let _ = closed.recv();
        holder.join().expect("the holder ends");

        assert_eq!(said.raw_os_error(), Some(5), "{said}");
        assert!(took >= SETTLE_WAIT, "it gave up after {took:?}, inside the wait");
        assert!(from.join("bundle.js").is_file() && !to.exists(), "the folder moved anyway");
    }

    /// A hold is tried until the wait is up, and no try is made after one at or past it: the
    /// error comes at the wait, not a pause later.
    #[test]
    fn a_hold_is_tried_until_the_wait_and_no_further() {
        for code in [5, 32] {
            let until = Instant::now() + SETTLE_WAIT;
            let mut tried = Vec::new();
            let said = settled_by(until, || {
                tried.push(Instant::now());
                Err::<(), _>(std::io::Error::from_raw_os_error(code))
            });
            let answered = Instant::now();

            assert_eq!(said.expect_err("held throughout").raw_os_error(), Some(code));
            assert!(answered >= until, "error {code} was reported before the wait was up");
            assert!(tried.len() > 1, "error {code} was tried once");
            let past = tried.iter().position(|at| *at >= until);
            assert!(
                past.is_none_or(|first| first == tried.len() - 1),
                "error {code} was tried again after a try past the wait"
            );
        }
    }

    /// Anything but a hold is reported at once.
    #[test]
    fn any_other_error_is_reported_at_once() {
        let mut tries = 0;
        let said = settled_by(Instant::now() + Duration::from_secs(60), || {
            tries += 1;
            Err::<(), _>(std::io::Error::from_raw_os_error(3))
        });
        assert_eq!(said.expect_err("a missing path").raw_os_error(), Some(3));
        assert_eq!(tries, 1, "a missing path was tried again");
    }
}
