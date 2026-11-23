//! The git rule inputs (design 3.2): every file whose content or presence decides what
//! today's walk leaves out, so the file index can keep them as rule entries and follow them.
//!
//! Today's walk is `ignore::WalkBuilder` with `git_ignore`, `git_global`, `git_exclude`,
//! `ignore` and `hidden` on, `require_git` and `parents` at their defaults (both on). Read from
//! `ignore` 0.4.33 (`dir.rs`, `gitignore.rs`), for every folder the walk enters and every
//! folder above a root:
//!
//! - `.ignore` applies to everything below it, in or out of a repository;
//! - `.gitignore` applies only inside a repository, and only up to the nearest folder holding
//!   `.git` or `.jj` (the repository's own `.gitignore` included, none above it);
//! - a folder holding `.git` or `.jj` is a repository; a `.git` folder's `info\exclude`
//!   applies like that folder's `.gitignore`; a `.git` file (a worktree) names its git folder
//!   on a first line `gitdir: <path>`, whose `commondir` file's first line names the folder
//!   whose `info\exclude` applies (relative when it starts with `.`); a `.git` file without a
//!   readable `commondir` (a submodule) gives no exclude at all;
//! - the global excludes file applies inside any repository. Its path is the first
//!   `excludesFile` among `GIT_CONFIG_GLOBAL`'s file, `~\.gitconfig`,
//!   `$XDG_CONFIG_HOME\git\config` (else `~\.config\git\config`) and `GIT_CONFIG_SYSTEM`'s
//!   file (else `/etc/gitconfig`, which on Windows is `\etc\gitconfig` on the current drive),
//!   else `$XDG_CONFIG_HOME\git\ignore` (else `~\.config\git\ignore`). Every config up to the
//!   one that names it is read; the ones after are not. `~` is `std::env::home_dir`, which on
//!   Windows is `USERPROFILE`.
//!
//! An input is a path whose change can change the walk's answer now. Paths in walked folders
//! that do not exist are not listed: their creation is a new entry in a folder the index
//! lists anyway. The global configs and the excludes file are listed whether they exist or not,
//! since their folders are not walked. `rule_inputs_match_ignore` checks this set against
//! today's walk on fixture homes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The names a listing keeps as rule entries in every folder, before the dot and hidden
/// filters: the walk reads or probes each of them in every folder it enters.
pub const RULE_NAMES: &[&str] = &[".gitignore", ".ignore", ".git", ".jj"];

/// Whether a name is one the walk reads or probes in every folder.
pub fn is_rule_name(name: &str) -> bool {
    RULE_NAMES.contains(&name)
}

/// What a path is, as far as the rules ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
}

/// The place the rules are read from: the disk, a fake, or the reference model's tree.
pub trait Reader {
    /// What `path` is, without following a link; `None` when nothing is there.
    fn kind(&self, path: &Path) -> Option<Kind>;
    /// The bytes of the file at `path`, or `None` when it cannot be read.
    fn read(&self, path: &Path) -> Option<Vec<u8>>;
}

/// The environment the global rules are found through.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    /// `std::env::home_dir()`.
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<OsString>,
    pub git_config_global: Option<OsString>,
    pub git_config_system: Option<OsString>,
}

impl Env {
    /// This process's environment, as the `ignore` crate reads it.
    #[allow(deprecated)]
    pub fn of_process() -> Self {
        Self {
            home: std::env::home_dir(),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            git_config_global: std::env::var_os("GIT_CONFIG_GLOBAL"),
            git_config_system: std::env::var_os("GIT_CONFIG_SYSTEM"),
        }
    }

    fn set(value: &Option<OsString>) -> Option<PathBuf> {
        value
            .as_ref()
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    fn config_home(&self) -> Option<PathBuf> {
        Self::set(&self.xdg_config_home)
            .or_else(|| self.home.as_ref().map(|home| home.join(".config")))
    }

    /// The git configs read for `core.excludesFile`, in the order they are read.
    pub fn configs(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(global) = Self::set(&self.git_config_global) {
            out.push(global);
        }
        if let Some(home) = &self.home {
            out.push(home.join(".gitconfig"));
        }
        if let Some(config) = self.config_home() {
            out.push(config.join("git/config"));
        }
        out.push(
            Self::set(&self.git_config_system).unwrap_or_else(|| PathBuf::from("/etc/gitconfig")),
        );
        out
    }

    /// The excludes file when no config names one.
    pub fn default_excludes(&self) -> Option<PathBuf> {
        self.config_home().map(|config| config.join("git/ignore"))
    }
}

/// `core.excludesFile` from a git config's bytes, by the `ignore` crate's own rule: the first
/// line anywhere in the file matching `^\s*excludesfile\s*=\s*"?\s*(\S+?)\s*"?\s*$`, ASCII case
/// folded, whatever section it is in, every `~` in the value replaced by `home`.
pub fn parse_excludes_file(data: &[u8], home: Option<&Path>) -> Option<PathBuf> {
    let space = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C);
    // `^` matches at the start and after every `\n`; `\s*` may run on across blank lines,
    // which changes nothing but where the match starts.
    let mut starts = vec![0usize];
    starts.extend(
        data.iter()
            .enumerate()
            .filter(|(_, &b)| b == b'\n')
            .map(|(at, _)| at + 1),
    );
    for start in starts {
        let mut at = start;
        while at < data.len() && space(data[at]) {
            at += 1;
        }
        let word = b"excludesfile";
        if data.len() < at + word.len() || !data[at..at + word.len()].eq_ignore_ascii_case(word) {
            continue;
        }
        at += word.len();
        while at < data.len() && space(data[at]) {
            at += 1;
        }
        if data.get(at) != Some(&b'=') {
            continue;
        }
        at += 1;
        // `\s*"?\s*`, then the lazy `\S+?` and `\s*"?\s*$`: the value is the shortest
        // non-space run after which the line holds only spaces and at most one quote. The
        // greedy `"?` takes an opening quote first, and gives it to the value only when that
        // fails.
        let mut best: Option<(usize, usize)> = None;
        let mut candidates = Vec::new();
        let mut p = at;
        while p < data.len() && space(data[p]) {
            p += 1;
        }
        if data.get(p) == Some(&b'"') {
            let mut q = p + 1;
            while q < data.len() && space(data[q]) {
                q += 1;
            }
            candidates.push(q);
        }
        candidates.push(p);
        'start: for from in candidates {
            let mut end = from;
            while end < data.len() && !space(data[end]) {
                end += 1;
                // The rest of the line after the value: spaces, one optional quote, spaces.
                let mut r = end;
                while r < data.len() && data[r] != b'\n' && space(data[r]) {
                    r += 1;
                }
                if r < data.len() && data[r] == b'"' {
                    r += 1;
                }
                while r < data.len() && data[r] != b'\n' && space(data[r]) {
                    r += 1;
                }
                if r == data.len() || data[r] == b'\n' {
                    best = Some((from, end));
                    break 'start;
                }
            }
        }
        if let Some((from, end)) = best {
            let value = std::str::from_utf8(&data[from..end]).ok()?;
            let value = match home {
                Some(home) => value.replace('~', &home.to_string_lossy()),
                None => value.to_string(),
            };
            return Some(PathBuf::from(value));
        }
    }
    None
}

/// The global inputs: each config read up to the one naming the excludes file, and that file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Global {
    pub configs: Vec<PathBuf>,
    pub excludes: Option<PathBuf>,
}

/// What [`ignore::gitignore::gitconfig_excludes_path`] answers, and the configs it read on
/// the way.
pub fn global(env: &Env, reader: &impl Reader) -> Global {
    let mut configs = Vec::new();
    for config in env.configs() {
        configs.push(config.clone());
        if let Some(found) = reader
            .read(&config)
            .and_then(|data| parse_excludes_file(&data, env.home.as_deref()))
        {
            return Global {
                configs,
                excludes: Some(found),
            };
        }
    }
    Global {
        configs,
        excludes: env.default_excludes(),
    }
}

/// Whether a folder is a repository root to the walk: it holds `.git` or `.jj`, a file or a
/// folder.
pub fn is_repository(folder: &Path, reader: &impl Reader) -> bool {
    reader.kind(&folder.join(".git")).is_some() || reader.kind(&folder.join(".jj")).is_some()
}

/// The files a repository root's exclude is read through, and the exclude itself: for a
/// `.git` folder, `.git\info\exclude`; for a `.git` file, that file, its git folder's
/// `commondir`, and the common folder's `info\exclude`. Empty when the folder has no `.git`.
pub fn exclude_chain(folder: &Path, reader: &impl Reader) -> Vec<PathBuf> {
    let dot_git = folder.join(".git");
    match reader.kind(&dot_git) {
        None => Vec::new(),
        Some(Kind::Folder) => vec![dot_git.join("info/exclude")],
        Some(Kind::File) => {
            let mut out = vec![dot_git.clone()];
            let Some(data) = reader.read(&dot_git) else {
                return out;
            };
            let first = first_line(&data);
            let Some(git_dir) = first.strip_prefix("gitdir: ") else {
                return out;
            };
            let real = PathBuf::from(git_dir);
            let commondir = real.join("commondir");
            out.push(commondir.clone());
            let Some(data) = reader.read(&commondir) else {
                return out;
            };
            let line = first_line(&data);
            let common = if line.starts_with('.') {
                real.join(&line)
            } else {
                PathBuf::from(&line)
            };
            out.push(common.join("info/exclude"));
            out
        }
    }
}

/// The first line as `BufRead::lines` gives it: up to `\n`, a `\r` before it dropped.
fn first_line(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == b'\n').unwrap_or(data.len());
    let line = &data[..end];
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    String::from_utf8_lossy(line).into_owned()
}

/// Every rule input of a walk: `chain` is every folder the walk enters plus every folder above
/// each root, `walked` the ones the walk enters (each holding at least one entry the rules are
/// asked about). Sorted, each once.
pub fn inputs(
    chain: &[PathBuf],
    walked: &[PathBuf],
    env: &Env,
    reader: &impl Reader,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut any_repository = false;
    for folder in chain {
        for name in [".ignore", ".git", ".jj"] {
            let path = folder.join(name);
            if reader.kind(&path).is_some()
                && (name != ".ignore" || reader.kind(&path) == Some(Kind::File))
            {
                out.push(path);
            }
        }
    }
    // A `.gitignore` or a repository's exclude applies to an entry of a walked folder `f`
    // when its folder is `f` or above it, no folder from `f` up to (not including) it is a
    // repository, and it or a folder above it is.
    for walked_folder in walked {
        let mut up: Vec<&Path> = walked_folder.ancestors().collect();
        let Some(top) = up.iter().position(|folder| is_repository(folder, reader)) else {
            continue;
        };
        any_repository = true;
        up.truncate(top + 1);
        for folder in up {
            let gitignore = folder.join(".gitignore");
            if reader.kind(&gitignore) == Some(Kind::File) {
                out.push(gitignore);
            }
        }
        let root = walked_folder
            .ancestors()
            .nth(top)
            .expect("the repository is an ancestor");
        for path in exclude_chain(root, reader) {
            if reader.kind(&path) == Some(Kind::File) {
                out.push(path);
            }
        }
    }
    if any_repository {
        let found = global(env, reader);
        out.extend(found.configs);
        out.extend(found.excludes);
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_file_is_read_as_the_ignore_crate_reads_it() {
        let home = Path::new("/home");
        for (text, want) in [
            ("[core]\nexcludesFile = /foo/bar", Some("/foo/bar")),
            ("[core]\nexcludesFile = ~/foo/bar", Some("/home/foo/bar")),
            (
                "[core]\nexcludesFile = \"~/foo/bar\"",
                Some("/home/foo/bar"),
            ),
            ("[core]\n\tEXCLUDESFILE=x\r\n", Some("x")),
            ("[core]\nexcludesFile = a b", None),
            ("[core]\nexcludesFile = a b\nexcludesfile = c", Some("c")),
            ("[core]\n\texcludes = x", None),
            ("", None),
        ] {
            assert_eq!(
                parse_excludes_file(text.as_bytes(), Some(home)),
                want.map(PathBuf::from),
                "{text:?}"
            );
        }
    }
}
