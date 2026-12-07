//! Windows scope spellings, canonical longest-existing-ancestor resolution, default exclusions v2,
//! and re-resolution tracking (design revision 6 3.8, revision 7.1 § 8, search M1 to M3, m2).
//!
//! Every named root and exclusion is entered under every spelling the filesystem can present it
//! by:
//! - plain lexical form (`/` -> `\`, `\\?\` / `\\?\UNC\` stripped, `.` and `..` resolved),
//! - longest existing ancestor's long name (`GetLongPathNameW`) + non-existent suffix as typed
//!   (resolves 8.3 short names even for folders created later),
//! - longest existing ancestor's final path (`GetFinalPathNameByHandleW`) + suffix (resolves
//!   junctions and symlinks even for folders created later),
//! - and through any link-reached root.
//!
//! [`SpellingsTracker`] records the folder keys traversed (including reparse folders opened
//! without following links) and the first missing component of each spelling, so any create,
//! rename, reparse-point change, or mount change knows immediately whether to re-resolve and
//! rescope.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use flashrail_match::scope::{folded, within, Predicate};
use windows::core::PCWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetLongPathNameW, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

use super::lister::final_path_wide;
use super::volumes::{read_file_id_128, DRIVE_FIXED};
use crate::engine::index::Scope;
use crate::platform::FolderKey;

/// Version number for [`DEFAULT_EXCLUSIONS_V2`] (design 3.8, 3.13).
pub const DEFAULTS_VERSION: u32 = 2;

/// Default exclusions version 2 (D190 + D202, design 3.8): device folders and Windows machine
/// folders written from `%USERPROFILE%`, `%SystemRoot%`, and `%SystemDrive%`.
pub const DEFAULT_EXCLUSIONS_V2: &[&str] = &[
    r"%USERPROFILE%\CrossDevice",
    r"%SystemRoot%\WinSxS",
    r"%SystemRoot%\Installer",
    r"%SystemRoot%\assembly",
    r"%SystemRoot%\servicing",
    r"%SystemRoot%\SoftwareDistribution",
    r"%SystemDrive%\$Recycle.Bin",
    r"%SystemDrive%\System Volume Information",
    r"%SystemDrive%\Windows.old",
    r"%SystemDrive%\$Windows.~BT",
    r"%SystemDrive%\$Windows.~WS",
    r"%SystemDrive%\ESD",
    r"%SystemDrive%\$WinREAgent",
    r"%SystemDrive%\$SysReset",
    r"%SystemDrive%\$GetCurrent",
    r"%SystemDrive%\Windows10Upgrade",
];

/// Returns the default exclusions list (unexpanded templates, version 2).
pub fn default_exclusions_v2() -> Vec<String> {
    DEFAULT_EXCLUSIONS_V2
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Expands `%VAR%` environment placeholders using the current process environment (matching
/// `flashrail_core::catalog::expand`: unknown variables stay literal `%VAR%`).
pub fn expand_env(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push('%');
            rest = after;
            break;
        };
        let name = &after[..end];
        if !name.is_empty() {
            if let Ok(value) = std::env::var(name) {
                if !value.is_empty() {
                    out.push_str(&value);
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        out.push('%');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Normalizes `text` lexically: `/` -> `\`, strips `\\?\UNC\` -> `\\` and `\\?\` -> ``, collapses
/// runs of `\`, drops `.`, resolves `..` without climbing past a drive or share root.
pub fn lexical(text: &str) -> String {
    let text = text.trim().replace('/', "\\");
    let text = match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(share), _) => format!(r"\\{share}"),
        (None, Some(local)) => local.to_string(),
        (None, None) => text,
    };
    let share = text.starts_with(r"\\");
    let rooted = !share && text.starts_with('\\');
    let mut parts: Vec<&str> = Vec::new();
    for part in text.split('\\') {
        match part {
            "" | "." => {}
            ".." => {
                let keep = if share {
                    2
                } else if parts.first().is_some_and(|first| first.ends_with(':')) {
                    1
                } else {
                    0
                };
                if parts.len() > keep {
                    parts.pop();
                }
            }
            part => parts.push(part),
        }
    }
    let joined = parts.join("\\");
    if share {
        format!(r"\\{joined}")
    } else if rooted {
        format!(r"\{joined}")
    } else if parts.len() == 1 && joined.ends_with(':') {
        format!(r"{joined}\")
    } else {
        joined
    }
}

/// Detailed resolution of one path along its longest existing ancestor on a fixed drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanonicalPath {
    /// Lexical form of the input.
    pub plain: String,
    /// Longest existing ancestor's long name + remaining suffix (if on a fixed drive).
    pub long: Option<String>,
    /// Longest existing ancestor's final (link-resolved) path + remaining suffix (if on a fixed
    /// drive).
    pub canonical: String,
    /// NTFS folder keys of every existing ancestor along the input path (opened without following
    /// links so junction retargeting is caught) AND of the resolved final ancestor.
    pub watched_keys: Vec<FolderKey>,
    /// Folded paths of every existing ancestor along the input path.
    pub watched_ancestors: Vec<String>,
    /// `(existing_ancestor_folded, first_missing_name_folded)` when the path does not yet exist
    /// (round 7 search m2: a create or rename at this component triggers re-resolution).
    pub first_missing: Option<(String, String)>,
}

/// Resolves `raw` (expanding `%VAR%` first) to its [`CanonicalPath`], walking up to the longest
/// existing ancestor on a fixed drive without touching network or removable drives.
pub fn canonical_spelling(raw: &str) -> CanonicalPath {
    let expanded = expand_env(raw);
    let plain = lexical(&expanded);
    if !is_on_fixed_drive(&plain) {
        return CanonicalPath {
            canonical: plain.clone(),
            plain,
            long: None,
            watched_keys: Vec::new(),
            watched_ancestors: Vec::new(),
            first_missing: None,
        };
    }

    // Walk up from `plain` to find the longest existing ancestor, remembering the first missing
    // component directly below that ancestor.
    let trimmed = plain.trim_end_matches('\\');
    let mut at: &str = trimmed;
    let mut suffix_parts: Vec<&str> = Vec::new();
    let mut resolved: Option<(String, String, Option<FolderKey>)> = None;

    loop {
        let query_at = if at.len() == 2 && at.ends_with(':') {
            format!(r"{at}\")
        } else {
            at.to_string()
        };
        if let Some((long, final_path, final_key)) = resolve_existing_fixed(&query_at) {
            resolved = Some((long, final_path, final_key));
            break;
        }
        let Some(cut) = at.rfind('\\') else {
            break;
        };
        let comp = &at[cut + 1..];
        if !comp.is_empty() {
            suffix_parts.push(comp);
        }
        at = &at[..cut];
        if at.len() < 2 {
            break;
        }
    }

    let Some((base_long, base_final, final_key)) = resolved else {
        return CanonicalPath {
            canonical: plain.clone(),
            plain,
            long: None,
            watched_keys: Vec::new(),
            watched_ancestors: Vec::new(),
            first_missing: None,
        };
    };

    suffix_parts.reverse();
    let suffix = if suffix_parts.is_empty() {
        String::new()
    } else {
        format!(r"\{}", suffix_parts.join(r"\"))
    };
    let join = |base: &str| {
        if suffix.is_empty() {
            lexical(base)
        } else {
            lexical(&format!("{}{}", base.trim_end_matches('\\'), suffix))
        }
    };
    let long = join(&base_long);
    let canonical = join(&base_final);

    // Collect keys and folded paths for every existing ancestor along the typed chain (opened
    // with `FILE_FLAG_OPEN_REPARSE_POINT` so junctions themselves are watched!).
    let mut watched_keys = Vec::new();
    let mut watched_ancestors = Vec::new();
    if let Some(k) = final_key {
        watched_keys.push(k);
    }
    collect_ancestor_watches(at, &mut watched_keys, &mut watched_ancestors);
    if !base_final.eq_ignore_ascii_case(at) {
        collect_ancestor_watches(base_final.trim_end_matches('\\'), &mut watched_keys, &mut watched_ancestors);
    }
    watched_keys.sort_unstable();
    watched_keys.dedup();
    watched_ancestors.sort();
    watched_ancestors.dedup();

    let first_missing = suffix_parts.first().map(|&missing_name| {
        (
            folded(base_final.trim_end_matches('\\')),
            folded(missing_name),
        )
    });

    CanonicalPath {
        plain,
        long: Some(long),
        canonical,
        watched_keys,
        watched_ancestors,
        first_missing,
    }
}

/// Resolves every named root once so exclusions can also be spelled through link-reached roots.
pub fn resolve_roots(roots: &[String]) -> Vec<CanonicalPath> {
    roots.iter().map(|r| canonical_spelling(r)).collect()
}

/// Computes every spelling of `folder` against already-resolved roots (`resolve_roots`).
pub fn spellings_for(folder: &str, roots: &[CanonicalPath]) -> (Vec<String>, CanonicalPath) {
    let info = canonical_spelling(folder);
    let mut out = vec![info.plain.clone()];
    let mut add = |s: String| {
        if !s.is_empty() && !out.iter().any(|k| folded(k) == folded(&s)) {
            out.push(s);
        }
    };
    if let Some(ref long) = info.long {
        add(long.clone());
    }
    add(info.canonical.clone());

    // Spell through any root reached by a junction/link whose final target contains `info.canonical`.
    let folded_canon = folded(&info.canonical);
    for root in roots {
        let folded_root_plain = folded(&root.plain);
        let folded_root_canon = folded(&root.canonical);
        if folded_root_plain == folded_root_canon {
            continue;
        }
        if within(&folded_canon, &folded_root_canon) {
            let root_canon_trimmed = root.canonical.trim_end_matches('\\');
            if let Some(rest) = info.canonical.get(root_canon_trimmed.len()..) {
                let via_root = lexical(&format!("{}{}", root.plain.trim_end_matches('\\'), rest));
                add(via_root);
            }
        }
    }

    (out, info)
}

/// Tracks every key, ancestor path, and first missing component consulted when building a scope's
/// spellings, so the follower knows immediately when a filesystem change or mount change requires
/// re-resolution (design 3.8, round 7 search m2).
#[derive(Clone, Debug, Default)]
pub struct SpellingsTracker {
    watched_keys: HashSet<FolderKey>,
    watched_ancestors: HashSet<String>,
    first_missing: HashSet<(String, String)>,
}

impl SpellingsTracker {
    pub fn record(&mut self, path: &CanonicalPath) {
        for &k in &path.watched_keys {
            self.watched_keys.insert(k);
        }
        for a in &path.watched_ancestors {
            self.watched_ancestors.insert(a.clone());
        }
        if let Some((parent, name)) = &path.first_missing {
            self.first_missing.insert((parent.clone(), name.clone()));
        }
    }

    /// True if a create, rename, or reparse-point change on folder `key` can alter any spelling.
    pub fn hits_key(&self, key: FolderKey) -> bool {
        self.watched_keys.contains(&key)
    }

    /// True if a create, rename, or reparse-point change on `path` (or creating `child` inside
    /// `parent`) hits any watched ancestor or any spelling's first missing component.
    pub fn hits_path(&self, parent_path: &str, child_name: Option<&str>) -> bool {
        let fp = folded(parent_path);
        if self.watched_ancestors.contains(&fp) {
            return true;
        }
        if let Some(child) = child_name {
            let fc = folded(child);
            if self.first_missing.contains(&(fp.clone(), fc.clone())) {
                return true;
            }
            let full = folded(&format!(r"{}\{}", parent_path.trim_end_matches('\\'), child));
            if self.watched_ancestors.contains(&full) {
                return true;
            }
        }
        false
    }

    pub fn watched_key_count(&self) -> usize {
        self.watched_keys.len()
    }

    pub fn first_missing_count(&self) -> usize {
        self.first_missing.len()
    }
}

/// Complete resolved Windows scope: the shared [`Predicate`] trie (for Everything / Recent / index
/// parity), the engine [`Scope`] (with explicit clearing roots, implicit volume roots, and
/// spelled exclusions), and the [`SpellingsTracker`] for live re-resolution.
#[derive(Clone, Debug)]
pub struct ResolvedScope {
    pub predicate: Predicate,
    pub scope: Scope,
    pub tracker: SpellingsTracker,
    pub spelled_roots: Vec<String>,
    pub spelled_exclusions: Vec<String>,
}

/// Builds a [`ResolvedScope`] from raw user settings (`files.roots`, `home`, `fixed_volume_roots`,
/// `raw_exclusions`).
///
/// Follows design 3.8 exactly:
/// - Named (clearing) roots are `typed_roots` if non-empty, else `[home]` (never the implicit
///   fixed-volume roots of D196, so excluding `D:\` drops `D:`, and with `typed_roots` empty an
///   exclusion `C:\Users` leaves home indexed!).
/// - Every named root and every exclusion is expanded with every spelling (typed, long, final,
///   through link-reached roots, and canonical longest-existing-ancestor spelling).
pub fn resolve_windows_scope(
    typed_roots: &[String],
    home: Option<&str>,
    fixed_volume_roots: &[String],
    raw_exclusions: &[String],
    drop_system: bool,
    noise_version: u32,
    defaults_version: u32,
) -> ResolvedScope {
    let mut tracker = SpellingsTracker::default();

    let effective_named: Vec<String> = if !typed_roots.is_empty() {
        typed_roots.to_vec()
    } else {
        home.map(|h| vec![h.to_string()]).unwrap_or_default()
    };

    let resolved_named = resolve_roots(&effective_named);
    let mut spelled_roots = Vec::new();
    let mut add_root = |s: String| {
        if !s.is_empty() && !spelled_roots.iter().any(|k: &String| folded(k) == folded(&s)) {
            spelled_roots.push(s);
        }
    };
    for r in &resolved_named {
        tracker.record(r);
        add_root(r.plain.clone());
        if let Some(ref long) = r.long {
            add_root(long.clone());
        }
        add_root(r.canonical.clone());
    }

    let mut spelled_exclusions = Vec::new();
    let mut add_ex = |s: String| {
        if !s.is_empty()
            && !spelled_exclusions
                .iter()
                .any(|k: &String| folded(k) == folded(&s))
        {
            spelled_exclusions.push(s);
        }
    };
    for raw_ex in raw_exclusions {
        let (spellings, info) = spellings_for(raw_ex, &resolved_named);
        tracker.record(&info);
        for s in spellings {
            add_ex(s);
        }
    }

    let implicit: Vec<String> = fixed_volume_roots
        .iter()
        .map(|v| lexical(v))
        .filter(|v| !v.is_empty())
        .collect();

    let predicate = Predicate::new(&spelled_roots, &spelled_exclusions);
    let scope = Scope {
        roots: spelled_roots.clone(),
        implicit,
        excluded: spelled_exclusions.clone(),
        drop_system,
        noise_version,
        defaults_version,
    };

    ResolvedScope {
        predicate,
        scope,
        tracker,
        spelled_roots,
        spelled_exclusions,
    }
}

fn is_on_fixed_drive(plain: &str) -> bool {
    let bytes = plain.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return false;
    }
    let root = format!(r"{}:\", bytes[0] as char);
    let wide: Vec<u16> = OsStr::new(&root)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) == DRIVE_FIXED }
}

/// Resolves an existing path on a fixed drive to `(long_name, final_path, final_key)`.
fn resolve_existing_fixed(path: &str) -> Option<(String, String, Option<FolderKey>)> {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // Open WITHOUT `FILE_FLAG_OPEN_REPARSE_POINT` so junctions/symlinks resolve to their final
    // target!
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()?;

    let final_wide = final_path_wide(handle);
    let final_key = read_file_id_128(handle);
    unsafe {
        let _ = CloseHandle(handle);
    }

    let final_path = final_wide.map(|w| String::from_utf16_lossy(&w))?;
    let long = get_long_path_name(path).unwrap_or_else(|| path.to_string());
    Some((long, final_path, final_key))
}

fn get_long_path_name(path: &str) -> Option<String> {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = vec![0u16; 512];
    loop {
        let len = unsafe { GetLongPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buf)) } as usize;
        if len == 0 {
            return None;
        }
        if len < buf.len() {
            return Some(String::from_utf16_lossy(&buf[..len]));
        }
        buf.resize(len + 16, 0);
    }
}

/// Walks every ancestor prefix of `existing_path`, opening each WITH `FILE_FLAG_OPEN_REPARSE_POINT`
/// so junction/symlink folder keys themselves are recorded in `keys`.
fn collect_ancestor_watches(
    existing_path: &str,
    keys: &mut Vec<FolderKey>,
    ancestors: &mut Vec<String>,
) {
    let mut at = existing_path.trim_end_matches('\\');
    while at.len() >= 2 {
        ancestors.push(folded(at));
        let open_str = if at.len() == 2 && at.ends_with(':') {
            format!(r"{at}\")
        } else {
            at.to_string()
        };
        let wide: Vec<u16> = OsStr::new(&open_str)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        if let Ok(h) = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(
                    FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0,
                ),
                None,
            )
        } {
            if let Some(k) = read_file_id_128(h) {
                keys.push(k);
            }
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        let Some(cut) = at.rfind('\\') else {
            break;
        };
        at = &at[..cut];
    }
}
