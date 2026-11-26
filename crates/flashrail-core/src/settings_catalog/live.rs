//! This PC's own Settings pages (SECTION-CS2 6.3, D269): Windows' settings search cache and
//! `SystemSettings.dll`, read as plain bytes in this process when their stamps moved, merged
//! over the built-in Settings rows.
//!
//! The built-in list stays the base and the fallback. A Settings entry the list knows keeps
//! its row (its id, its confirmed address, its icon and area) with this PC's name and keywords;
//! an entry new to this PC gets a row of its own when its page can be addressed; a built-in
//! Settings row this PC's cache lacks is kept only for the person's state on it. What is
//! remembered between index builds is the difference from the list, never the rows.
//!
//! Only `Files` touches the disk: real in the product, a table in the cases.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::cache::{self, Entry};
use super::pairing::{self, PageTable};
use super::{is_action, List, Open, Refused, Row, When, SETTINGS_APP};

/// The most of a search cache read: a larger file is not the one known.
pub const CACHE_MOST: u64 = 16 * 1024 * 1024;
/// The most of `SystemSettings.dll` read.
pub const DLL_MOST: u64 = 64 * 1024 * 1024;

/// A file's size and last-write time, as `GetFileAttributesExW` reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub written: u64,
}

/// Why a file was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    /// The file could not be read now: tried again at the next index build.
    Failed(String),
    /// The file is over its bound: not the one known, until its stamp moves.
    Over,
}

/// The two file calls the live read makes.
pub trait Files: Send + Sync {
    fn stamp(&self, path: &Path) -> Option<Stamp>;
    /// At most `most` bytes of the file; `Unread::Over` when it holds more.
    fn read(&self, path: &Path, most: u64) -> Result<Vec<u8>, Unread>;
}

/// The disk, through `std::fs` (a stamp is `GetFileAttributesExW` underneath).
pub struct RealFiles;

impl Files for RealFiles {
    fn stamp(&self, path: &Path) -> Option<Stamp> {
        let meta = std::fs::metadata(path).ok()?;
        let written = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos() as u64;
        Some(Stamp {
            size: meta.len(),
            written,
        })
    }

    fn read(&self, path: &Path, most: u64) -> Result<Vec<u8>, Unread> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|e| Unread::Failed(e.to_string()))?;
        let mut bytes = Vec::new();
        file.take(most + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Unread::Failed(e.to_string()))?;
        if bytes.len() as u64 > most {
            return Err(Unread::Over);
        }
        Ok(bytes)
    }
}

/// Where the two caches and the DLL are.
#[derive(Clone, Debug)]
pub struct Paths {
    pub caches: [PathBuf; 2],
    pub dll: PathBuf,
}

impl Paths {
    /// This PC's: both search caches of N2, and `%SystemRoot%\ImmersiveControlPanel`'s DLL.
    pub fn real() -> Paths {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("Packages");
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        Paths {
            caches: [
                local.join(r"windows.immersivecontrolpanel_cw5n1h2txyewy\LocalState\DeviceSearchCache\SettingsCache.txt"),
                local.join(r"MicrosoftWindows.Client.CBS_cw5n1h2txyewy\TempState\SettingsCache.txt"),
            ],
            dll: root.join(r"ImmersiveControlPanel\SystemSettings.dll"),
        }
    }
}

/// How this PC's Settings pages differ from the built-in list: what is remembered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Difference {
    /// Built-in rows (by key) this PC lacks: kept only for the person's state on them.
    pub lacking: BTreeSet<String>,
    /// Built-in rows (by key) whose entry this PC renamed: their id moved to an added row.
    pub superseded: BTreeSet<String>,
    /// This PC's name and keywords for a built-in row, where they differ.
    pub renamed: BTreeMap<String, (String, String)>,
    /// A built-in row's new address, where its own left this PC's DLL.
    pub moved: BTreeMap<String, String>,
    /// The rows of entries the list does not know.
    pub added: Vec<Row>,
}

impl Difference {
    /// The heap the difference holds, about: what case M3 bounds.
    pub fn held_bytes(&self) -> usize {
        let text = |s: &String| s.capacity();
        let row = |r: &Row| {
            text(&r.id)
                + text(&r.key)
                + text(&r.title)
                + text(&r.area)
                + text(&r.tuning)
                + text(&r.icon)
                + r.scopes.iter().map(text).sum::<usize>()
                + std::mem::size_of::<Row>()
        };
        self.lacking.iter().map(text).sum::<usize>()
            + self.superseded.iter().map(text).sum::<usize>()
            + self
                .renamed
                .iter()
                .map(|(k, (n, w))| text(k) + text(n) + text(w))
                .sum::<usize>()
            + self
                .moved
                .iter()
                .map(|(k, a)| text(k) + text(a))
                .sum::<usize>()
            + self.added.iter().map(row).sum::<usize>()
    }

    /// The list with this difference laid over it: rows this PC lacks move to the retired rows
    /// (produced only for the person's state on them), renamed and moved rows take this PC's
    /// name, keywords and address, and the added rows join.
    pub fn apply(&self, list: &mut List) {
        let rows = std::mem::take(&mut list.rows);
        for mut row in rows {
            if self.superseded.contains(&row.key) {
                continue;
            }
            if self.lacking.contains(&row.key) {
                list.retired.push(row);
                continue;
            }
            if let Some((name, words)) = self.renamed.get(&row.key) {
                row.title = name.clone();
                row.tuning = words.clone();
            }
            if let Some(address) = self.moved.get(&row.key) {
                row.open = Open::Url {
                    url: address.clone(),
                };
            }
            list.rows.push(row);
        }
        list.rows.extend(self.added.iter().cloned());
    }
}

/// A title for comparing: lower case, letters and digits only, a trailing "settings" or "page"
/// dropped (the generator's fold, 5.3).
pub fn fold(title: &str) -> String {
    let text: String = title
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect();
    for tail in ["settings", "page"] {
        if let Some(head) = text.strip_suffix(tail) {
            if !head.is_empty() {
                return head.to_string();
            }
        }
    }
    text
}

/// Windows' keywords as the list keeps them: split on `;`, trimmed, two letters or fewer and
/// repeats dropped.
pub fn keywords(text: &str) -> String {
    let mut seen = HashSet::new();
    let mut out: Vec<&str> = Vec::new();
    for word in text.split(';').map(str::trim) {
        if word.chars().count() <= 2 || !seen.insert(word.to_lowercase()) {
            continue;
        }
        out.push(word);
    }
    out.join(";")
}

fn extends_another(alias: &str, aliases: &[Box<str>]) -> bool {
    aliases
        .iter()
        .any(|other| &**other != alias && alias.starts_with(&format!("{other}-")))
}

/// The one address a page new to the list can be opened by (CHECK-DELTA-CS2-R6 M2): its
/// aliases that are no action, extend no other of its aliases and pair with no other page;
/// none unless exactly one remains.
pub fn unique_address(table: &PageTable, page: &str) -> Option<String> {
    let aliases = table.pages.get(page)?;
    let elsewhere = |alias: &str| {
        table
            .pages
            .iter()
            .any(|(other, all)| &**other != page && all.iter().any(|a| &**a == alias))
    };
    let mut left = aliases
        .iter()
        .filter(|a| !is_action(a) && !extends_another(a, aliases) && !elsewhere(a));
    let one = left.next()?;
    left.next().is_none().then(|| format!("ms-settings:{one}"))
}

fn url_of(row: &Row) -> Option<&str> {
    match &row.open {
        Open::Url { url } => Some(url),
        Open::Program { .. } => None,
    }
}

/// Whether the live read governs `row`: a Settings entry's row, or a kept row or Settings home.
fn is_entry(row: &Row) -> bool {
    row.page.is_some() && row.source == "settings" && !row.key.starts_with("kept:")
}

fn is_kept(row: &Row) -> bool {
    row.key.starts_with("kept:") || row.key == "home"
}

/// This PC's difference from `list`, from its cache's `entries` and its DLL's `table`.
pub fn merge(list: &List, entries: &[Entry], table: &PageTable) -> Difference {
    let mut diff = Difference::default();
    let known: HashMap<&str, &Row> = list
        .rows
        .iter()
        .filter(|r| is_entry(r))
        .map(|r| (r.key.as_str(), r))
        .collect();
    let has_address = |url: &str| url == "ms-settings:" || table.strings.contains(url);
    let mut seen: HashSet<&str> = HashSet::new();
    let mut fresh: Vec<Row> = Vec::new();
    for entry in entries {
        let words = keywords(&entry.keywords);
        if let Some(row) = known.get(&*entry.id) {
            seen.insert(&row.key);
            // This PC's words join the list's (a twin's merged words stay).
            let held: HashSet<String> = row.tuning.split(';').map(str::to_lowercase).collect();
            let more: Vec<&str> = words
                .split(';')
                .filter(|w| !w.is_empty() && !held.contains(&w.to_lowercase()))
                .collect();
            if row.title != *entry.name || !more.is_empty() {
                let tuning = std::iter::once(row.tuning.as_str())
                    .chain(more)
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>()
                    .join(";");
                diff.renamed
                    .insert(row.key.clone(), (entry.name.to_string(), tuning));
            }
            // A known row whose address left this PC's DLL takes its page's one address, or goes.
            if let Some(url) = url_of(row) {
                if !has_address(url) {
                    match row.page.as_deref().and_then(|p| unique_address(table, p)) {
                        Some(address) => {
                            diff.moved.insert(row.key.clone(), address);
                        }
                        None => {
                            diff.lacking.insert(row.key.clone());
                        }
                    }
                }
            }
            continue;
        }
        // A new entry: the first of its pages the list knows, else the first this PC's DLL can
        // address by one alias (m5) that the build did not withhold (CHECK-DELTA-DIFF-CS2 M1: a
        // page whose header showed Settings' front page is never laid back).
        let decided = entry
            .pages
            .iter()
            .find_map(|p| list.pages.get(&**p).map(|page| (p, page)));
        let (page, address, area, icon, needs, aliases) = match decided {
            Some((p, page)) => (
                p.to_string(),
                page.address.clone(),
                list.groups.get(&page.group).cloned().unwrap_or_default(),
                page.icon.clone(),
                page.needs.clone(),
                page.aliases.clone(),
            ),
            None => {
                let Some((p, address)) = entry
                    .pages
                    .iter()
                    .filter(|p| !list.withheld.contains(&***p))
                    .find_map(|p| unique_address(table, p).map(|a| (p, a)))
                else {
                    continue;
                };
                let aliases = table.pages[&**p].iter().map(|a| a.to_string()).collect();
                (
                    p.to_string(),
                    address,
                    String::new(),
                    SETTINGS_APP.to_string(),
                    "none".to_string(),
                    aliases,
                )
            }
        };
        let mut scopes = vec!["settings".to_string()];
        let mut pages: Vec<String> = aliases.iter().map(|a| format!("page:{a}")).collect();
        pages.sort();
        scopes.extend(pages);
        fresh.push(Row {
            id: format!("setting:entry:{}", entry.id),
            key: entry.id.to_string(),
            source: "settings".to_string(),
            title: entry.name.to_string(),
            area,
            open: Open::Url { url: address },
            scopes,
            tuning: words,
            kept: String::new(),
            formerly: Vec::new(),
            when: if needs == "none" {
                Vec::new()
            } else {
                vec![When {
                    is: Some(needs),
                    ..When::default()
                }]
            },
            icon,
            page: Some(page),
            reason: None,
        });
    }
    for row in list.rows.iter() {
        if is_entry(row) && !seen.contains(row.key.as_str()) {
            diff.lacking.insert(row.key.clone());
        }
        if is_kept(row) && url_of(row).is_some_and(|url| !has_address(url)) {
            diff.lacking.insert(row.key.clone());
        }
    }
    // A renamed Windows id (m1): a new entry with the folded title and address of a built-in
    // row this PC lacks takes that row's id, its former ids and its names.
    let mut taken: HashSet<String> = list
        .rows
        .iter()
        .chain(list.retired.iter())
        .flat_map(|r| std::iter::once(r.id.clone()).chain(r.formerly.iter().cloned()))
        .collect();
    let shown: HashSet<(String, String)> = list
        .rows
        .iter()
        .filter(|r| !diff.lacking.contains(&r.key))
        .filter_map(|r| url_of(r).map(|u| (fold(&r.title), u.to_string())))
        .collect();
    let mut added_same: HashSet<(String, String)> = HashSet::new();
    for mut row in fresh {
        let same = (
            fold(&row.title),
            url_of(&row).unwrap_or_default().to_string(),
        );
        let lost = list.rows.iter().find(|r| {
            diff.lacking.contains(&r.key)
                && !diff.superseded.contains(&r.key)
                && is_entry(r)
                && (fold(&r.title), url_of(r).unwrap_or_default().to_string()) == same
        });
        if let Some(lost) = lost {
            diff.superseded.insert(lost.key.clone());
            diff.lacking.remove(&lost.key);
            row.id = lost.id.clone();
            row.formerly = lost.formerly.clone();
            row.kept = lost.kept.clone();
        } else if taken.contains(&row.id) {
            crate::detail!(
                "settings: {} is held already; the entry is left out",
                row.id
            );
            continue;
        }
        // Twins after ids: the list's row stays.
        if shown.contains(&same) || !added_same.insert(same) {
            continue;
        }
        taken.insert(row.id.clone());
        diff.added.push(row);
    }
    diff
}

/// What the live read remembers between index builds, for this run.
#[derive(Default)]
pub struct Live {
    held: Mutex<Option<Held>>,
}

struct Held {
    stamps: Vec<Option<Stamp>>,
    /// The difference, or the content refusal it failed on; an I/O failure is not remembered.
    outcome: Result<Difference, String>,
}

impl Live {
    /// This PC's difference from `list`, read when the stamps moved since the last read, else
    /// the one remembered; `None` when the read failed, and the built-in rows stand.
    pub fn difference(&self, list: &List, files: &dyn Files, paths: &Paths) -> Option<Difference> {
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        let stamps: Vec<Option<Stamp>> = paths
            .caches
            .iter()
            .chain(std::iter::once(&paths.dll))
            .map(|path| files.stamp(path))
            .collect();
        if let Some(before) = held.as_ref().filter(|h| h.stamps == stamps) {
            return before.outcome.as_ref().ok().cloned();
        }
        match read(list, files, paths, &stamps) {
            Ok(diff) => {
                *held = Some(Held {
                    stamps,
                    outcome: Ok(diff.clone()),
                });
                Some(diff)
            }
            Err(Unread::Over) => {
                fallback("a file is over its bound");
                *held = Some(Held {
                    stamps,
                    outcome: Err("over its bound".to_string()),
                });
                None
            }
            Err(Unread::Failed(why)) if why.starts_with(REFUSED) => {
                fallback(&why);
                *held = Some(Held {
                    stamps,
                    outcome: Err(why),
                });
                None
            }
            Err(Unread::Failed(why)) => {
                // Tried again at the next build, whatever the stamps.
                fallback(&why);
                *held = None;
                None
            }
        }
    }
}

/// What a content refusal's reason starts with, apart from a read that failed.
const REFUSED: &str = "refused: ";

fn fallback(why: &str) {
    crate::detail!("settings: the built-in Settings pages stand: {why}");
}

fn read(
    list: &List,
    files: &dyn Files,
    paths: &Paths,
    stamps: &[Option<Stamp>],
) -> Result<Difference, Unread> {
    // The newer of the two caches; one missing, the other.
    let cache = paths
        .caches
        .iter()
        .zip(stamps)
        .filter_map(|(path, stamp)| stamp.map(|s| (path, s)))
        .max_by_key(|(_, s)| s.written)
        .map(|(path, _)| path)
        .ok_or_else(|| Unread::Failed(format!("{REFUSED}no settings cache")))?;
    stamps
        .last()
        .copied()
        .flatten()
        .ok_or_else(|| Unread::Failed(format!("{REFUSED}no SystemSettings.dll")))?;
    let cache_bytes = files.read(cache, CACHE_MOST)?;
    let refused = |why: Refused| Unread::Failed(format!("{REFUSED}{why}"));
    let entries = std::panic::catch_unwind(|| cache::parse_cache(&cache_bytes))
        .map_err(|_| Unread::Failed(format!("{REFUSED}the cache's parse panicked")))?
        .map_err(refused)?;
    drop(cache_bytes);
    let dll = files.read(&paths.dll, DLL_MOST)?;
    let table = std::panic::catch_unwind(|| pairing::pair_pages(&dll))
        .map_err(|_| Unread::Failed(format!("{REFUSED}the pairing panicked")))?
        .map_err(refused)?;
    drop(dll);
    Ok(merge(list, &entries, &table))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_catalog::Page;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn page(address: &str, aliases: &[&str], needs: &str) -> Page {
        Page {
            address: address.into(),
            group: "SettingsPageGroupPCSystem".into(),
            needs: needs.into(),
            icon: r"%SystemRoot%\System32\desk.cpl".into(),
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
        }
    }

    fn row(key: &str, title: &str, url: &str, page: &str) -> Row {
        Row {
            id: format!("setting:entry:{key}"),
            key: key.into(),
            source: "settings".into(),
            title: title.into(),
            area: "System".into(),
            open: Open::Url { url: url.into() },
            scopes: vec!["settings".into()],
            icon: r"%SystemRoot%\System32\desk.cpl".into(),
            page: Some(page.into()),
            ..Row::default()
        }
    }

    fn list() -> List {
        let mut list = List::default();
        list.groups
            .insert("SettingsPageGroupPCSystem".into(), "System".into());
        list.pages.insert(
            "Display".into(),
            page("ms-settings:display", &["display", "nightlight"], "none"),
        );
        list.pages.insert(
            "Battery".into(),
            page("ms-settings:batterysaver", &["batterysaver"], "battery"),
        );
        let mut night = row(
            "AAA_Night",
            "Night light",
            "ms-settings:nightlight",
            "Display",
        );
        night.id = "setting:ms-settings:nightlight".into();
        list.rows = vec![
            night,
            row("AAA_Scale", "Scale", "ms-settings:display", "Display"),
            row("AAA_Gone", "Old thing", "ms-settings:display", "Display"),
            row("AAA_Lost", "Brightness", "ms-settings:display", "Display"),
            Row {
                key: "kept:ms-settings:windowsupdate-history".into(),
                id: "setting:ms-settings:windowsupdate-history".into(),
                ..row(
                    "kept",
                    "Update history",
                    "ms-settings:windowsupdate-history",
                    "",
                )
            },
            Row {
                key: "kept:ms-settings:gone-history".into(),
                id: "setting:ms-settings:gone-history".into(),
                ..row("kept", "Gone history", "ms-settings:gone-history", "")
            },
        ];
        // Its one address showed Settings' front page when the list was built.
        list.withheld.insert("Withheld".into());
        list
    }

    fn entry(id: &str, name: &str, pages: &[&str]) -> Entry {
        Entry {
            id: id.into(),
            name: name.into(),
            keywords: "".into(),
            pages: pages.iter().map(|p| (*p).into()).collect(),
        }
    }

    fn table() -> PageTable {
        let mut table = PageTable::default();
        let mut add = |page: &str, aliases: &[&str]| {
            table
                .pages
                .insert(page.into(), aliases.iter().map(|a| (*a).into()).collect());
        };
        add("Display", &["display", "nightlight"]);
        add("NewPage", &["newpage", "newpage-action"]);
        add("ActionOnly", &["only-action"]);
        add("TwoWays", &["two-a", "two-b"]);
        add("Shared", &["display"]);
        add("Withheld", &["withheld"]);
        for page in table.pages.values().flatten().cloned().collect::<Vec<_>>() {
            table.strings.insert(format!("ms-settings:{page}").into());
        }
        table
            .strings
            .insert("ms-settings:windowsupdate-history".into());
        table
    }

    /// R6: the merge keeps what the list confirmed, and gives a page new to the PC its one
    /// address or nothing (M1, M2, M3, m1, m5), and a page the build withheld nothing
    /// (CHECK-DELTA-DIFF-CS2 M1).
    #[test]
    fn the_merge_keeps_what_the_list_confirmed() {
        let entries = vec![
            entry("AAA_Night", "Night light (new name)", &["Display"]),
            entry("AAA_Scale", "Scale", &["Display"]),
            entry("AAA_Fresh", "Fresh", &["Display"]),
            entry("AAA_New", "New thing", &["NewPage"]),
            entry("AAA_ActionOnly", "Act", &["ActionOnly"]),
            entry("AAA_Two", "Two", &["TwoWays"]),
            entry("AAA_SharedOnly", "Shared", &["Shared"]),
            entry("AAA_Renamed", "Brightness", &["Display"]),
            entry("AAA_OnWithheld", "Background apps", &["Withheld"]),
        ];
        let base = list();
        let diff = merge(&base, &entries, &table());
        let mut merged = base.clone();
        diff.apply(&mut merged);
        let by_key = |key: &str| merged.rows.iter().find(|r| r.key == key);
        let night = by_key("AAA_Night").expect("a known entry stays");
        assert_eq!(
            night.id, "setting:ms-settings:nightlight",
            "the known row's id"
        );
        assert_eq!(night.title, "Night light (new name)", "this PC's name");
        assert_eq!(
            night.open,
            Open::Url {
                url: "ms-settings:nightlight".into()
            },
            "its entry target"
        );
        let fresh = by_key("AAA_Fresh").expect("a new entry on a known page");
        assert_eq!(
            fresh.id, "setting:entry:AAA_Fresh",
            "R6 M3: the id the build gives"
        );
        assert_eq!(
            fresh.open,
            Open::Url {
                url: "ms-settings:display".into()
            },
            "the confirmed address"
        );
        assert_eq!(fresh.area, "System");
        let new = by_key("AAA_New").expect("a new page with one address");
        assert_eq!(
            new.open,
            Open::Url {
                url: "ms-settings:newpage".into()
            }
        );
        assert_eq!(new.icon, SETTINGS_APP);
        assert_eq!(new.area, "");
        assert!(
            new.scopes.contains(&"page:newpage".to_string()),
            "{:?}",
            new.scopes
        );
        assert!(
            by_key("AAA_ActionOnly").is_none(),
            "a page whose only alias is an action"
        );
        assert!(
            by_key("AAA_Two").is_none(),
            "a page with two candidate addresses"
        );
        assert!(
            by_key("AAA_SharedOnly").is_none(),
            "a page whose candidate pairs with another page"
        );
        assert!(
            by_key("AAA_OnWithheld").is_none(),
            "a row laid on a page the build withheld"
        );
        assert!(
            by_key("AAA_Gone").is_none(),
            "a built-in row this PC lacks is shown"
        );
        assert!(
            merged.retired.iter().any(|r| r.key == "AAA_Gone"),
            "a built-in row this PC lacks is not kept for the person's state"
        );
        let renamed = by_key("AAA_Renamed").expect("m1: the renamed entry");
        assert_eq!(
            renamed.id, "setting:entry:AAA_Lost",
            "m1: a renamed Windows id keeps its row's id"
        );
        assert!(
            by_key("AAA_Lost").is_none() && !merged.retired.iter().any(|r| r.key == "AAA_Lost")
        );
        assert!(
            by_key("kept:ms-settings:windowsupdate-history").is_some(),
            "M1: a kept row went"
        );
        assert!(
            by_key("kept:ms-settings:gone-history").is_none(),
            "a kept row whose address left"
        );
    }

    /// Files from a table, counting reads.
    struct Fake {
        files: Mutex<HashMap<PathBuf, (Stamp, Vec<u8>)>>,
        reads: AtomicUsize,
        /// Every read fails as a locked file does.
        busy: std::sync::atomic::AtomicBool,
    }

    impl Files for Fake {
        fn stamp(&self, path: &Path) -> Option<Stamp> {
            self.files.lock().unwrap().get(path).map(|(s, _)| *s)
        }
        fn read(&self, path: &Path, most: u64) -> Result<Vec<u8>, Unread> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.busy.load(Ordering::SeqCst) {
                return Err(Unread::Failed("the file is in use".into()));
            }
            let files = self.files.lock().unwrap();
            let (_, bytes) = files
                .get(path)
                .ok_or_else(|| Unread::Failed("gone".into()))?;
            if bytes.len() as u64 > most {
                return Err(Unread::Over);
            }
            Ok(bytes.clone())
        }
    }

    fn paths() -> Paths {
        Paths {
            caches: [PathBuf::from("old.txt"), PathBuf::from("new.txt")],
            dll: PathBuf::from("ss.dll"),
        }
    }

    /// A cache of `n` entries on page "Display".
    fn cache(n: usize) -> Vec<u8> {
        let entries: Vec<String> = (0..n)
            .map(|k| format!(r#"{{"System.ParsingName":"AAA_E{k}","System.Comment":"E {k}","SettingPaths":[{{"System.Setting.PageID":"Display"}}]}}"#))
            .collect();
        format!("[{}]", entries.join(",")).into_bytes()
    }

    fn fake(cache_bytes: Vec<u8>, dll: Vec<u8>) -> Fake {
        let mut files = HashMap::new();
        files.insert(
            PathBuf::from("new.txt"),
            (
                Stamp {
                    size: 1,
                    written: 2,
                },
                cache_bytes,
            ),
        );
        files.insert(
            PathBuf::from("ss.dll"),
            (
                Stamp {
                    size: 1,
                    written: 1,
                },
                dll,
            ),
        );
        Fake {
            files: Mutex::new(files),
            reads: AtomicUsize::new(0),
            busy: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// R2: a cache over its bound is not read past it, and the built-in rows stand; a malformed
    /// cache and one of 400 entries alike.
    #[test]
    fn a_cache_over_its_bound_is_not_read() {
        // A cache that would be used, were its bound not kept: 600 entries padded to 17 MiB.
        let mut big = cache(600);
        big.resize(17 * 1024 * 1024, b' ');
        for (what, bytes) in [
            ("17 MiB", big),
            ("malformed", b"[{".to_vec()),
            ("400 entries", cache(400)),
        ] {
            let files = fake(bytes, Vec::new());
            let live = Live::default();
            assert!(
                live.difference(&list(), &files, &paths()).is_none(),
                "{what} was used"
            );
            assert_eq!(
                files.reads.load(Ordering::SeqCst),
                1,
                "{what}: the DLL was read too"
            );
        }
    }

    /// R7: stamps that did not move read nothing, and give what was read before; a moved DLL
    /// stamp reads both files again; after a refusal, unchanged stamps read nothing and the
    /// built-in rows stand; an I/O failure is tried again at the next build (m4).
    #[test]
    fn unchanged_stamps_read_nothing() {
        let live = Live::default();
        let refused = fake(cache(600), b"not an image".to_vec());
        assert!(live.difference(&list(), &refused, &paths()).is_none());
        assert_eq!(refused.reads.load(Ordering::SeqCst), 2);
        assert!(live.difference(&list(), &refused, &paths()).is_none());
        assert_eq!(
            refused.reads.load(Ordering::SeqCst),
            2,
            "a refusal was read again unchanged"
        );
        refused
            .files
            .lock()
            .unwrap()
            .get_mut(Path::new("ss.dll"))
            .unwrap()
            .0
            .written = 9;
        assert!(live.difference(&list(), &refused, &paths()).is_none());
        assert_eq!(
            refused.reads.load(Ordering::SeqCst),
            4,
            "a moved stamp did not read both"
        );
        // A file that could not be read now is tried again at the next build, stamps unchanged.
        let failing = fake(cache(600), Vec::new());
        failing
            .files
            .lock()
            .unwrap()
            .get_mut(Path::new("new.txt"))
            .unwrap()
            .1 = Vec::new();
        failing.busy.store(true, Ordering::SeqCst);
        let live = Live::default();
        assert!(live.difference(&list(), &failing, &paths()).is_none());
        assert_eq!(failing.reads.load(Ordering::SeqCst), 1);
        assert!(live.difference(&list(), &failing, &paths()).is_none());
        assert_eq!(
            failing.reads.load(Ordering::SeqCst),
            2,
            "a failed read was not tried again"
        );
    }
}
