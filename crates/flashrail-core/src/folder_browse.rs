use std::cmp::Ordering;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::UNIX_EPOCH;

use crate::launcher::marks::Icon;
use crate::launcher::rows::Row;

pub const MAX_FOLDER_ENTRIES: usize = 5_000;
pub const MAX_SUMMARY_SCAN: usize = 500;
pub const MAX_SUMMARY_SAMPLES: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderSort {
    #[default]
    Name,
    Modified,
    Size,
    Kind,
}

impl FolderSort {
    pub fn label(self) -> &'static str {
        match self {
            FolderSort::Name => "Name",
            FolderSort::Modified => "Modified",
            FolderSort::Size => "Size",
            FolderSort::Kind => "Kind",
        }
    }

    pub fn next(self) -> Self {
        match self {
            FolderSort::Name => FolderSort::Modified,
            FolderSort::Modified => FolderSort::Size,
            FolderSort::Size => FolderSort::Kind,
            FolderSort::Kind => FolderSort::Name,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            FolderSort::Name => FolderSort::Kind,
            FolderSort::Modified => FolderSort::Name,
            FolderSort::Size => FolderSort::Modified,
            FolderSort::Kind => FolderSort::Size,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breadcrumb {
    pub label: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub hidden: bool,
    pub size: u64,
    pub modified_secs: Option<i64>,
    pub extension: Option<String>,
    pub kind_label: String,
}

impl FolderEntry {
    pub fn to_row(&self) -> Row {
        let mode = if self.is_dir { "folder" } else { "file" };
        let parent = Path::new(&self.path)
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let letter = self
            .name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        Row {
            id: format!("file:{}", self.path),
            title: self.name.clone(),
            matched: Vec::new(),
            source: parent,
            kind: if self.is_dir {
                "Folder".to_string()
            } else {
                self.kind_label.clone()
            },
            mode: mode.to_string(),
            subtitle: self.path.clone(),
            target: self.path.clone(),
            toggle: None,
            group: if self.is_dir {
                "Folders".to_string()
            } else {
                "Files".to_string()
            },
            alias: None,
            icon: Icon::File {
                path: self.path.clone(),
                letter,
            },
            keep_tail: true,
            answer: false,
            update: false,
            verb: None,
            source_matched: Vec::new(),
            address: None,
            program: None,
            shortcut: None,
            demoted: false,
            learned: false,
            jumplist: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderListing {
    pub path: String,
    pub parent: Option<String>,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub entries: Vec<FolderEntry>,
    pub total_count: usize,
    pub hidden_count: usize,
    pub truncated: bool,
    pub focus_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderSummary {
    pub path: String,
    pub item_count: usize,
    pub folder_count: usize,
    pub file_count: usize,
    pub hidden_count: usize,
    pub truncated: bool,
    pub sample_names: Vec<(String, bool)>,
    pub hidden_sample_names: Vec<(String, bool)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilteredItem {
    pub entry_idx: usize,
    pub matched: Vec<usize>,
}

pub fn is_browsable_folder_row(row: &Row) -> bool {
    !row.target.is_empty()
        && (matches!(row.mode.as_str(), "folder" | "destination")
            || (row.mode == "file" && row.kind.eq_ignore_ascii_case("folder")))
}

pub fn is_browsable_path_row(row: &Row) -> bool {
    !row.target.is_empty() && row.mode == "file" && row.kind.eq_ignore_ascii_case("path")
}

pub fn browse_target_for_row(row: &Row) -> Option<(String, Option<String>)> {
    if row.target.is_empty() {
        return None;
    }
    if is_browsable_folder_row(row) || is_browsable_path_row(row) {
        return Some((normalize_display_path(&row.target), None));
    }
    if row.mode == "file" {
        let norm = normalize_display_path(&row.target);
        let p = Path::new(&norm);
        if let Some(parent) = parent_folder_of(p) {
            return Some((parent, Some(norm)));
        }
        return Some((norm, None));
    }
    None
}

fn is_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

pub fn normalize_display_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed)
        .trim();
    if unquoted.is_empty() {
        return String::new();
    }
    let mut normalized = unquoted.replace('/', "\\");
    if let Some(rest) = normalized.strip_prefix(r"\\?\UNC\") {
        normalized = format!(r"\\{rest}");
    } else if let Some(rest) = normalized.strip_prefix(r"\\?\") {
        if is_drive_prefix(rest) {
            normalized = rest.to_string();
        }
    }

    if is_drive_prefix(&normalized) {
        let stripped = normalized.trim_end_matches('\\');
        if stripped.len() == 2 {
            return format!("{stripped}\\");
        }
        return stripped.to_string();
    }

    if let Some(rest) = normalized
        .strip_prefix(r"\\.\")
        .or_else(|| normalized.strip_prefix(r"\\?\"))
    {
        if is_drive_prefix(rest) {
            let stripped = normalized.trim_end_matches('\\');
            if stripped.len() == 6 {
                return format!("{stripped}\\");
            }
            return stripped.to_string();
        }
    }

    if normalized.starts_with("\\\\") {
        let without_trailing = normalized.trim_end_matches('\\');
        if without_trailing.len() <= 2 {
            return normalized;
        }
        return without_trailing.to_string();
    }

    let stripped = normalized.trim_end_matches('\\');
    if stripped.is_empty() {
        "\\".to_string()
    } else {
        stripped.to_string()
    }
}

pub fn expand_env_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find('%') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('%') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let var = &after[..close];
        if !var.is_empty()
            && var
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'(' || b == b')')
        {
            if let Ok(val) = std::env::var(var) {
                out.push_str(&val);
                rest = &after[close + 1..];
                continue;
            }
        }
        out.push('%');
        out.push_str(var);
        out.push('%');
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

pub fn parent_folder_of(path: &Path) -> Option<String> {
    let norm_self = normalize_display_path(&path.to_string_lossy());
    let clean = PathBuf::from(&norm_self);
    let parent = clean.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    let norm = normalize_display_path(&parent.to_string_lossy());
    if norm.is_empty() || paths_equal(&norm, &norm_self) {
        None
    } else {
        Some(norm)
    }
}

pub fn paths_equal(a: &str, b: &str) -> bool {
    let na = normalize_display_path(a);
    let nb = normalize_display_path(b);
    #[cfg(windows)]
    {
        na.eq_ignore_ascii_case(&nb)
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

pub fn breadcrumbs_for(path: &Path) -> Vec<Breadcrumb> {
    let norm = normalize_display_path(&path.to_string_lossy());
    let clean = PathBuf::from(&norm);
    let mut crumbs = Vec::new();
    let mut current = PathBuf::new();
    let mut saw_prefix = false;

    for comp in clean.components() {
        match comp {
            Component::Prefix(prefix) => {
                saw_prefix = true;
                current.push(comp.as_os_str());
                let label = match prefix.kind() {
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        format!("{}:", (letter as char).to_ascii_uppercase())
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        format!(
                            "\\\\{}\\{}",
                            server.to_string_lossy(),
                            share.to_string_lossy()
                        )
                    }
                    _ => prefix.as_os_str().to_string_lossy().into_owned(),
                };
                crumbs.push(Breadcrumb {
                    label,
                    path: normalize_display_path(&current.to_string_lossy()),
                });
            }
            Component::RootDir => {
                current.push(comp.as_os_str());
                if saw_prefix {
                    if let Some(first) = crumbs.first_mut() {
                        first.path = normalize_display_path(&current.to_string_lossy());
                    }
                } else {
                    crumbs.push(Breadcrumb {
                        label: "\\".to_string(),
                        path: normalize_display_path(&current.to_string_lossy()),
                    });
                }
            }
            Component::Normal(part) => {
                current.push(part);
                crumbs.push(Breadcrumb {
                    label: part.to_string_lossy().into_owned(),
                    path: normalize_display_path(&current.to_string_lossy()),
                });
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }

    if crumbs.is_empty() && !norm.is_empty() {
        crumbs.push(Breadcrumb {
            label: norm.clone(),
            path: norm,
        });
    }
    crumbs
}

pub fn truncate_path_segments(path: &str, max_chars: usize) -> String {
    let norm = normalize_display_path(path);
    if norm.chars().count() <= max_chars || max_chars < 12 {
        return norm;
    }

    let (prefix, rest) = if is_drive_prefix(&norm) && norm.len() >= 3 && norm.as_bytes()[2] == b'\\'
    {
        (&norm[..3], &norm[3..])
    } else if let Some(after) = norm.strip_prefix("\\\\") {
        let mut splits = after.splitn(3, '\\');
        match (splits.next(), splits.next(), splits.next()) {
            (Some(srv), Some(share), Some(tail)) => {
                let p_len = 2 + srv.len() + 1 + share.len() + 1;
                (&norm[..p_len], tail)
            }
            _ => ("", norm.as_str()),
        }
    } else {
        ("", norm.as_str())
    };

    let segs: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
    if segs.len() <= 1 {
        let chars: Vec<char> = norm.chars().collect();
        let keep = max_chars.saturating_sub(1);
        let tail: String = chars[chars.len().saturating_sub(keep)..].iter().collect();
        return format!("…{tail}");
    }

    let prefix_chars = prefix.chars().count();
    let ellipsis = if prefix.is_empty() { "…\\" } else { "…\\" };
    let budget = max_chars.saturating_sub(prefix_chars + ellipsis.chars().count());

    let mut chosen: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for seg in segs.iter().rev() {
        let seg_len = seg.chars().count();
        let extra = if chosen.is_empty() { 0 } else { 1 };
        if !chosen.is_empty() && used + extra + seg_len > budget {
            break;
        }
        chosen.push(seg);
        used += extra + seg_len;
    }
    chosen.reverse();

    if chosen.len() == segs.len() {
        return norm;
    }
    let tail = chosen.join("\\");
    let candidate = format!("{prefix}{ellipsis}{tail}");
    if candidate.chars().count() <= max_chars {
        candidate
    } else {
        let chars: Vec<char> = tail.chars().collect();
        let keep = max_chars.saturating_sub(prefix_chars + ellipsis.chars().count() + 1);
        let clipped: String = chars[chars.len().saturating_sub(keep)..].iter().collect();
        format!("{prefix}{ellipsis}…{clipped}")
    }
}

pub fn folder_display_name(path: &str) -> String {
    let norm = normalize_display_path(path);
    let p = Path::new(&norm);
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or(norm)
}

pub fn kind_label(is_dir: bool, extension: Option<&str>) -> String {
    if is_dir {
        return "Folder".to_string();
    }
    let Some(ext) = extension.map(|e| e.to_ascii_lowercase()) else {
        return "File".to_string();
    };
    match ext.as_str() {
        "rs" => "Rust Source".to_string(),
        "ts" | "mts" | "cts" => "TypeScript".to_string(),
        "tsx" => "TypeScript JSX".to_string(),
        "js" | "mjs" | "cjs" => "JavaScript".to_string(),
        "jsx" => "JavaScript JSX".to_string(),
        "py" => "Python Script".to_string(),
        "go" => "Go Source".to_string(),
        "c" | "h" => "C Source".to_string(),
        "cpp" | "cc" | "cxx" | "hpp" => "C++ Source".to_string(),
        "cs" => "C# Source".to_string(),
        "java" => "Java Source".to_string(),
        "swift" => "Swift Source".to_string(),
        "kt" => "Kotlin Source".to_string(),
        "svelte" => "Svelte Component".to_string(),
        "html" | "htm" => "HTML Document".to_string(),
        "css" | "scss" => "Stylesheet".to_string(),
        "json" | "jsonc" => "JSON".to_string(),
        "toml" => "TOML Config".to_string(),
        "yaml" | "yml" => "YAML Config".to_string(),
        "xml" => "XML Document".to_string(),
        "md" | "markdown" => "Markdown".to_string(),
        "txt" => "Plain Text".to_string(),
        "log" => "Log File".to_string(),
        "csv" | "tsv" => "Spreadsheet Data".to_string(),
        "sql" => "SQL Script".to_string(),
        "ps1" => "PowerShell Script".to_string(),
        "sh" | "bash" | "zsh" => "Shell Script".to_string(),
        "bat" | "cmd" => "Batch Script".to_string(),
        "png" => "PNG Image".to_string(),
        "jpg" | "jpeg" => "JPEG Image".to_string(),
        "gif" => "GIF Image".to_string(),
        "webp" => "WebP Image".to_string(),
        "bmp" => "Bitmap Image".to_string(),
        "svg" => "SVG Vector".to_string(),
        "ico" => "Icon File".to_string(),
        "pdf" => "PDF Document".to_string(),
        "doc" | "docx" => "Word Document".to_string(),
        "xls" | "xlsx" => "Excel Spreadsheet".to_string(),
        "ppt" | "pptx" => "Presentation".to_string(),
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" => "Archive".to_string(),
        "exe" | "msi" => "Application".to_string(),
        "dll" | "sys" => "System Library".to_string(),
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" => "Audio".to_string(),
        "mp4" | "mkv" | "mov" | "avi" | "webm" => "Video".to_string(),
        "lnk" => "Shortcut".to_string(),
        other => format!("{} File", other.to_ascii_uppercase()),
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

pub fn format_relative_time(now_secs: i64, then_secs: i64) -> String {
    let delta = now_secs - then_secs;
    if delta < 60 {
        return "Just now".to_string();
    }
    if delta < 3600 {
        return format!("{}m ago", delta / 60);
    }
    if delta < 86_400 {
        return format!("{}h ago", delta / 3600);
    }
    let days = delta / 86_400;
    if days == 1 {
        return "Yesterday".to_string();
    }
    if days < 7 {
        return format!("{days}d ago");
    }
    if days < 30 {
        return format!("{}w ago", days / 7);
    }
    if days < 365 {
        return format!("{}mo ago", days / 30);
    }
    format!("{}y ago", days / 365)
}

fn is_hidden_entry(name: &str, meta: Option<&std::fs::Metadata>) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        if let Some(m) = meta {
            let attrs = m.file_attributes();
            if attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
                return true;
            }
        }
    }
    #[cfg(not(windows))]
    let _ = meta;
    false
}

fn modified_unix_secs(meta: &std::fs::Metadata) -> Option<i64> {
    let modified = meta.modified().ok()?;
    match modified.duration_since(UNIX_EPOCH) {
        Ok(d) => Some(d.as_secs() as i64),
        Err(e) => Some(-(e.duration().as_secs() as i64)),
    }
}

fn entry_metadata_fast(
    entry: &std::fs::DirEntry,
) -> (Option<std::fs::Metadata>, Option<std::fs::Metadata>) {
    let sym_meta = entry.metadata().ok();
    let is_symlink = sym_meta
        .as_ref()
        .is_some_and(|m| m.file_type().is_symlink());
    let target_meta = if is_symlink {
        std::fs::metadata(entry.path()).ok()
    } else {
        None
    };
    (sym_meta, target_meta)
}

pub fn list_folder_sync(raw_path: &str) -> Result<FolderListing, String> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err("Invalid folder path.".to_string());
    }
    let normalized = normalize_display_path(raw_path);
    let dir_path = PathBuf::from(&normalized);
    let meta = std::fs::metadata(&dir_path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => {
            format!("Folder not found: {}", folder_display_name(&normalized))
        }
        std::io::ErrorKind::PermissionDenied => {
            format!("Permission denied for {}", folder_display_name(&normalized))
        }
        _ => format!("Could not open folder: {err}"),
    })?;
    if !meta.is_dir() {
        return Err(format!("{} is not a folder.", folder_display_name(&normalized)));
    }

    let read = std::fs::read_dir(&dir_path).map_err(|err| match err.kind() {
        std::io::ErrorKind::PermissionDenied => {
            format!("Permission denied reading {}", folder_display_name(&normalized))
        }
        std::io::ErrorKind::NotFound => {
            format!("Folder no longer exists: {}", folder_display_name(&normalized))
        }
        _ => format!("Could not read folder: {err}"),
    })?;

    let mut entries = Vec::new();
    let mut hidden_count = 0usize;
    let mut truncated = false;

    for next in read {
        let Ok(entry) = next else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name == "." || name == ".." {
            continue;
        }
        if entries.len() >= MAX_FOLDER_ENTRIES {
            truncated = true;
            break;
        }
        let full_path = normalize_display_path(&entry.path().to_string_lossy());
        let (sym_meta, target_meta) = entry_metadata_fast(&entry);
        let meta_ref = target_meta.as_ref().or(sym_meta.as_ref());
        let is_dir = meta_ref.is_some_and(std::fs::Metadata::is_dir);
        let hidden = is_hidden_entry(&name, sym_meta.as_ref().or(target_meta.as_ref()));
        if hidden {
            hidden_count += 1;
        }
        let size = if is_dir {
            0
        } else {
            meta_ref.map(std::fs::Metadata::len).unwrap_or(0)
        };
        let modified_secs = meta_ref.and_then(modified_unix_secs);
        let extension = if is_dir {
            None
        } else {
            Path::new(&name)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
        };
        let label = kind_label(is_dir, extension.as_deref());
        entries.push(FolderEntry {
            name,
            path: full_path,
            is_dir,
            hidden,
            size,
            modified_secs,
            extension,
            kind_label: label,
        });
    }

    let total_count = entries.len();
    Ok(FolderListing {
        parent: parent_folder_of(&dir_path),
        breadcrumbs: breadcrumbs_for(&dir_path),
        path: normalized,
        entries,
        total_count,
        hidden_count,
        truncated,
        focus_path: None,
    })
}

pub fn open_browse_folder_sync(raw_path: &str) -> Result<FolderListing, String> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err("Invalid folder path.".to_string());
    }
    let expanded = expand_env_path(raw_path);
    let normalized = normalize_display_path(&expanded);
    let path = PathBuf::from(&normalized);
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.is_file() {
            if let Some(parent) = parent_folder_of(&path) {
                let mut listing = list_folder_sync(&parent)?;
                listing.focus_path = Some(normalized);
                return Ok(listing);
            }
        }
    }
    list_folder_sync(&normalized)
}

pub fn summarize_folder_sync(raw_path: &str) -> Result<FolderSummary, String> {
    if raw_path.trim().is_empty() || raw_path.contains('\0') {
        return Err("Invalid folder path.".to_string());
    }
    let normalized = normalize_display_path(raw_path);
    let dir_path = PathBuf::from(&normalized);
    let read = std::fs::read_dir(&dir_path).map_err(|err| match err.kind() {
        std::io::ErrorKind::PermissionDenied => "Permission denied".to_string(),
        std::io::ErrorKind::NotFound => "Folder not found".to_string(),
        _ => format!("Could not read folder: {err}"),
    })?;

    let mut item_count = 0usize;
    let mut folder_count = 0usize;
    let mut file_count = 0usize;
    let mut hidden_count = 0usize;
    let mut truncated = false;
    let mut visible: Vec<(String, bool)> = Vec::new();
    let mut hidden_samples: Vec<(String, bool)> = Vec::new();

    for next in read {
        let Ok(entry) = next else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name == "." || name == ".." {
            continue;
        }
        if item_count >= MAX_SUMMARY_SCAN {
            truncated = true;
            break;
        }
        let (sym_meta, target_meta) = entry_metadata_fast(&entry);
        let is_dir = target_meta
            .as_ref()
            .or(sym_meta.as_ref())
            .is_some_and(std::fs::Metadata::is_dir);
        let hidden = is_hidden_entry(&name, sym_meta.as_ref().or(target_meta.as_ref()));
        item_count += 1;
        if is_dir {
            folder_count += 1;
        } else {
            file_count += 1;
        }
        if hidden {
            hidden_count += 1;
            hidden_samples.push((name, is_dir));
        } else {
            visible.push((name, is_dir));
        }
    }

    let sort_samples = |list: &mut Vec<(String, bool)>| {
        list.sort_by(|(an, ad), (bn, bd)| {
            bd.cmp(ad)
                .then_with(|| an.to_ascii_lowercase().cmp(&bn.to_ascii_lowercase()))
                .then_with(|| an.cmp(bn))
        });
        list.truncate(MAX_SUMMARY_SAMPLES);
    };
    sort_samples(&mut visible);
    sort_samples(&mut hidden_samples);

    Ok(FolderSummary {
        path: normalized,
        item_count,
        folder_count,
        file_count,
        hidden_count,
        truncated,
        sample_names: visible,
        hidden_sample_names: hidden_samples,
    })
}

pub async fn list_folder(path: String) -> Result<FolderListing, String> {
    tokio::task::spawn_blocking(move || open_browse_folder_sync(&path))
        .await
        .map_err(|err| format!("Folder read cancelled: {err}"))?
}

pub async fn summarize_folder(path: String) -> Result<FolderSummary, String> {
    tokio::task::spawn_blocking(move || summarize_folder_sync(&path))
        .await
        .map_err(|err| format!("Folder preview cancelled: {err}"))?
}

fn match_name(name: &str, needle: &str) -> Option<(u8, Vec<usize>)> {
    let name_chars: Vec<char> = name.chars().collect();
    let name_lower: Vec<char> = name_chars
        .iter()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let needle_chars: Vec<char> = needle
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if needle_chars.is_empty() {
        return Some((0, Vec::new()));
    }
    if needle_chars.len() > name_lower.len() {
        return None;
    }

    for start in 0..=(name_lower.len() - needle_chars.len()) {
        if name_lower[start..start + needle_chars.len()] == needle_chars[..] {
            let tier = if start == 0 { 0 } else { 1 };
            let indices: Vec<usize> = (start..start + needle_chars.len()).collect();
            return Some((tier, indices));
        }
    }

    let mut matched = Vec::with_capacity(needle_chars.len());
    let mut cursor = 0usize;
    for &want in &needle_chars {
        let mut found = None;
        while cursor < name_lower.len() {
            if name_lower[cursor] == want {
                found = Some(cursor);
                cursor += 1;
                break;
            }
            cursor += 1;
        }
        matched.push(found?);
    }
    Some((2, matched))
}

fn compare_entries(a: &FolderEntry, b: &FolderEntry, sort: FolderSort) -> Ordering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| match sort {
            FolderSort::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            FolderSort::Modified => b
                .modified_secs
                .unwrap_or(i64::MIN)
                .cmp(&a.modified_secs.unwrap_or(i64::MIN)),
            FolderSort::Size => {
                if a.is_dir && b.is_dir {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                } else {
                    b.size.cmp(&a.size)
                }
            }
            FolderSort::Kind => a
                .kind_label
                .to_ascii_lowercase()
                .cmp(&b.kind_label.to_ascii_lowercase()),
        })
        .then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
        .then_with(|| a.name.cmp(&b.name))
}

pub fn filter_and_sort(
    entries: &[FolderEntry],
    query: &str,
    sort: FolderSort,
    show_hidden: bool,
) -> Vec<FilteredItem> {
    let trimmed = query.trim();
    let reveal_hidden = show_hidden || trimmed.starts_with('.');

    let mut scored: Vec<(u8, FilteredItem)> = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        if entry.hidden && !reveal_hidden {
            continue;
        }
        if trimmed.is_empty() {
            scored.push((
                0,
                FilteredItem {
                    entry_idx: idx,
                    matched: Vec::new(),
                },
            ));
        } else if let Some((tier, matched)) = match_name(&entry.name, trimmed) {
            scored.push((
                tier,
                FilteredItem {
                    entry_idx: idx,
                    matched,
                },
            ));
        }
    }

    scored.sort_by(|(ta, ia), (tb, ib)| {
        let ea = &entries[ia.entry_idx];
        let eb = &entries[ib.entry_idx];
        if trimmed.is_empty() {
            compare_entries(ea, eb, sort)
        } else {
            ta.cmp(tb).then_with(|| compare_entries(ea, eb, sort))
        }
    });

    scored.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_folder_sync_lists_entries_breadcrumbs_and_hidden_dotfiles() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("alpha")).expect("alpha");
        std::fs::create_dir(dir.path().join("beta")).expect("beta");
        std::fs::write(dir.path().join("notes.md"), "# Notes\nhello\n").expect("notes");
        std::fs::write(dir.path().join("main.rs"), "fn main() {}\n").expect("main");
        std::fs::write(dir.path().join(".env"), "KEY=1\n").expect("env");

        let listing = list_folder_sync(&dir.path().to_string_lossy()).expect("listing");
        assert_eq!(listing.total_count, 5);
        assert_eq!(listing.hidden_count, 1);
        assert!(!listing.truncated);
        assert!(!listing.breadcrumbs.is_empty());

        let visible = filter_and_sort(&listing.entries, "", FolderSort::Name, false);
        assert_eq!(visible.len(), 4);
        assert_eq!(listing.entries[visible[0].entry_idx].name, "alpha");
        assert_eq!(listing.entries[visible[1].entry_idx].name, "beta");
        assert_eq!(listing.entries[visible[2].entry_idx].name, "main.rs");
        assert_eq!(listing.entries[visible[3].entry_idx].name, "notes.md");

        let dot_query = filter_and_sort(&listing.entries, ".e", FolderSort::Name, false);
        assert_eq!(dot_query.len(), 1);
        assert_eq!(listing.entries[dot_query[0].entry_idx].name, ".env");
        assert_eq!(dot_query[0].matched, vec![0, 1]);

        let all = filter_and_sort(&listing.entries, "", FolderSort::Name, true);
        assert_eq!(all.len(), 5);
    }

    #[test]
    fn filter_and_sort_respects_size_modified_and_kind_while_keeping_folders_first() {
        let entries = vec![
            FolderEntry {
                name: "small.txt".into(),
                path: "C:\\x\\small.txt".into(),
                is_dir: false,
                hidden: false,
                size: 100,
                modified_secs: Some(200),
                extension: Some("txt".into()),
                kind_label: "Plain Text".into(),
            },
            FolderEntry {
                name: "big.rs".into(),
                path: "C:\\x\\big.rs".into(),
                is_dir: false,
                hidden: false,
                size: 9_000,
                modified_secs: Some(100),
                extension: Some("rs".into()),
                kind_label: "Rust Source".into(),
            },
            FolderEntry {
                name: "zeta".into(),
                path: "C:\\x\\zeta".into(),
                is_dir: true,
                hidden: false,
                size: 0,
                modified_secs: Some(50),
                extension: None,
                kind_label: "Folder".into(),
            },
        ];

        let by_size = filter_and_sort(&entries, "", FolderSort::Size, false);
        assert_eq!(entries[by_size[0].entry_idx].name, "zeta");
        assert_eq!(entries[by_size[1].entry_idx].name, "big.rs");
        assert_eq!(entries[by_size[2].entry_idx].name, "small.txt");

        let by_mod = filter_and_sort(&entries, "", FolderSort::Modified, false);
        assert_eq!(entries[by_mod[0].entry_idx].name, "zeta");
        assert_eq!(entries[by_mod[1].entry_idx].name, "small.txt");
        assert_eq!(entries[by_mod[2].entry_idx].name, "big.rs");

        let by_kind = filter_and_sort(&entries, "", FolderSort::Kind, false);
        assert_eq!(entries[by_kind[0].entry_idx].name, "zeta");
        assert_eq!(entries[by_kind[1].entry_idx].name, "small.txt");
        assert_eq!(entries[by_kind[2].entry_idx].name, "big.rs");
    }

    #[test]
    fn breadcrumbs_and_browse_target_handle_windows_paths_and_file_rows() {
        let crumbs = breadcrumbs_for(Path::new(r"C:\Users\Brandon\Projects"));
        assert_eq!(crumbs.len(), 4);
        assert_eq!(crumbs[0].label, "C:");
        assert_eq!(crumbs[0].path, r"C:\");
        assert_eq!(crumbs[3].label, "Projects");
        assert_eq!(crumbs[3].path, r"C:\Users\Brandon\Projects");
        assert_eq!(parent_folder_of(Path::new(r"C:\")), None);
        assert_eq!(
            parent_folder_of(Path::new(r"C:\Users\Brandon")),
            Some(r"C:\Users".to_string())
        );

        assert_eq!(normalize_display_path(r"\\?\C:\"), r"C:\");
        assert_eq!(
            normalize_display_path(r"\\?\C:\Users\Brandon\"),
            r"C:\Users\Brandon"
        );
        assert_eq!(
            normalize_display_path(r"\\?\UNC\server\share\dir\"),
            r"\\server\share\dir"
        );
        assert_eq!(normalize_display_path("::"), "::");
        assert!(paths_equal(r"\\?\C:\Users\a", r"C:\users\A"));
        assert_eq!(
            parent_folder_of(Path::new(r"\\?\C:\Users")),
            Some(r"C:\".to_string())
        );

        let search_folder = Row {
            mode: "file".into(),
            kind: "Folder".into(),
            target: r"C:\Users\Brandon\Projects".into(),
            ..Default::default()
        };
        assert!(is_browsable_folder_row(&search_folder));
        assert_eq!(
            browse_target_for_row(&search_folder),
            Some((r"C:\Users\Brandon\Projects".to_string(), None))
        );

        let typed_path = Row {
            mode: "file".into(),
            kind: "Path".into(),
            target: r"C:\".into(),
            ..Default::default()
        };
        assert!(is_browsable_path_row(&typed_path));
        assert_eq!(
            browse_target_for_row(&typed_path),
            Some((r"C:\".to_string(), None))
        );

        let regular_file = Row {
            mode: "file".into(),
            kind: "File".into(),
            target: r"C:\Users\Brandon\Projects\Cargo.toml".into(),
            ..Default::default()
        };
        assert!(!is_browsable_folder_row(&regular_file));
        assert_eq!(
            browse_target_for_row(&regular_file),
            Some((
                r"C:\Users\Brandon\Projects".to_string(),
                Some(r"C:\Users\Brandon\Projects\Cargo.toml".to_string())
            ))
        );
    }

    #[test]
    fn truncate_path_segments_preserves_drive_and_separators() {
        let long = r"C:\Users\Brandon\Projects\FlashRail\crates\flashrail-native\main.rs";
        let cut = truncate_path_segments(long, 42);
        assert!(cut.starts_with(r"C:\…\"), "{cut}");
        assert!(cut.ends_with(r"main.rs"), "{cut}");
        assert!(cut.chars().count() <= 42, "{cut}");

        let short = r"C:\Work\a.rs";
        assert_eq!(truncate_path_segments(short, 42), short);
    }

    #[test]
    fn summarize_folder_sync_counts_hidden_and_orders_samples_folders_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("src")).expect("src");
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\n").expect("toml");
        std::fs::write(dir.path().join(".hidden"), "x").expect("hidden");

        let summary = summarize_folder_sync(&dir.path().to_string_lossy()).expect("summary");
        assert_eq!(summary.item_count, 3);
        assert_eq!(summary.folder_count, 1);
        assert_eq!(summary.file_count, 2);
        assert_eq!(summary.hidden_count, 1);
        assert!(!summary.truncated);
        assert_eq!(
            summary.sample_names,
            vec![("src".to_string(), true), ("Cargo.toml".to_string(), false)]
        );
        assert_eq!(
            summary.hidden_sample_names,
            vec![(".hidden".to_string(), false)]
        );
    }

    #[test]
    fn list_folder_sync_rejects_nul_and_open_browse_redirects_file_to_parent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist");
        let err = list_folder_sync(&missing.to_string_lossy()).unwrap_err();
        assert!(err.contains("not found"), "{err}");

        assert!(list_folder_sync("C:\\bad\0path").is_err());

        let file = dir.path().join("plain.txt");
        std::fs::write(&file, "hi").expect("file");
        let err = list_folder_sync(&file.to_string_lossy()).unwrap_err();
        assert!(err.contains("not a folder"), "{err}");

        let redirected = open_browse_folder_sync(&file.to_string_lossy()).expect("redirect");
        assert!(paths_equal(&redirected.path, &dir.path().to_string_lossy()));
        assert!(redirected
            .focus_path
            .as_deref()
            .is_some_and(|p| paths_equal(p, &file.to_string_lossy())));
    }

    #[test]
    fn unicode_names_filter_without_panicking() {
        let entries = vec![FolderEntry {
            name: "日本語_café_🚀.txt".into(),
            path: "C:\\x\\日本語_café_🚀.txt".into(),
            is_dir: false,
            hidden: false,
            size: 12,
            modified_secs: Some(100),
            extension: Some("txt".into()),
            kind_label: "Plain Text".into(),
        }];
        let hits = filter_and_sort(&entries, "café", FolderSort::Name, false);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched, vec![4, 5, 6, 7]);
    }
}
