//! The tabs a Gecko browser keeps in its session file, for their addresses.
//!
//! UI Automation gives every tab's title and lets a tab be brought forward, but not its address:
//! Zen in its default layout exposes no address field at all, and Firefox's shows only the tab
//! in front (L1TABS M10). Every Gecko browser (Firefox, Zen, Floorp, LibreWolf, Waterfox and
//! any other) writes every regular window's tabs, each with the page it shows, to
//! `sessionstore-backups\recovery.jsonlz4` in its profile while it runs (at most every 15 s,
//! `browser.sessionstore.interval`). **Private windows are never written there**, so an address
//! read from it is one the browser keeps on disk anyway.
//!
//! **Found by layout, not by name**: a profile is a folder a `profiles.ini` lists, in a folder
//! directly in the roaming application data folder or one level below it ([`profiles_on_disk`]).
//! Chromium browsers keep their open tabs in `Sessions\Session_*`, but hold that file with no
//! sharing while they run (measured 2026-11-22 on a scratch Edge: twenty opens with full
//! sharing over 10 s and a copy all refused), so a Chromium window keeps its address field.
//!
//! The file is read, never written, and only while a Gecko window is being read for its tabs.
//! It is streamed: the LZ4 block is decoded through a 64 KB window into the JSON reader, which
//! keeps of each tab only its title, its id and the address of the page it shows, so what is
//! held is about the size of the answer, not of the file (one here is 10.7 MB).
//!
//! A tab whose UI Automation id is a saved tab's id (Zen's sync id) takes that tab's address
//! when the title agrees too (a tab not loaded yet is called by its address). The rest are
//! matched by title: the window to the saved window holding more than half of its titles, only
//! when no other saved window holds as many, then each tab to the first saved tab of that
//! window with its title not taken already, in order. A tab with no match (a page changed since
//! the last save, a private window's tab) gets no address.

use std::collections::HashMap;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Where a profile keeps its running session, below the profile's own folder.
pub const RECOVERY: &str = r"sessionstore-backups\recovery.jsonlz4";

/// Larger than this is not a session file: what the header claims is not trusted further.
const MOST: u64 = 1 << 30;

/// One saved tab: what it is called, the address of the page it shows, and the id the browser
/// keeps it by (Zen's `zenSyncId`), when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTab {
    pub title: String,
    pub address: String,
    pub id: Option<String>,
}

/// The regular windows a session file holds, each its tabs in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub windows: Vec<Vec<SavedTab>>,
}

/// The session file of `profile` (a profile's own folder), read; `None` when there is none or
/// it is not one.
pub fn read(profile: &Path) -> Option<Saved> {
    let file = std::fs::File::open(profile.join(RECOVERY)).ok()?;
    parse(std::io::BufReader::with_capacity(64 * 1024, file))
}

/// A `mozLz40` stream, read.
pub fn parse(input: impl BufRead) -> Option<Saved> {
    let decoded = MozLz4::new(input).ok()?;
    let file: File =
        serde_json::from_reader(std::io::BufReader::with_capacity(64 * 1024, decoded)).ok()?;
    Some(Saved {
        windows: file
            .windows
            .into_iter()
            .map(|window| window.tabs.0)
            .collect(),
    })
}

/// The addresses of `tabs` (one window's, as UI Automation read them, in order) from the saved
/// windows of `saved`: `Ok` with each matched tab given its saved tab's address and the rest
/// none, or `Err` with `tabs` as they came when no tab of the window is in any session file
/// (a browser with none, a private window), for the address field to answer instead.
pub fn addressed(
    mut tabs: Vec<crate::uia::Tab>,
    saved: &[Arc<Saved>],
) -> Result<Vec<crate::uia::Tab>, Vec<crate::uia::Tab>> {
    let mut found: Vec<Option<String>> = vec![None; tabs.len()];
    let mut any = false;

    // By id first: one id names one tab in every window.
    for (tab, found) in tabs.iter().zip(found.iter_mut()) {
        if tab.id.is_empty() {
            continue;
        }
        let saved_tab = saved
            .iter()
            .flat_map(|one| one.windows.iter().flatten())
            .find(|saved| saved.id.as_deref() == Some(tab.id.as_str()));
        if let Some(saved_tab) = saved_tab.filter(|saved| agrees(&tab.title, saved)) {
            any = true;
            *found = Some(saved_tab.address.clone());
        }
    }

    // The rest by title, within the one saved window that holds most of them.
    let titles: Vec<&str> = tabs.iter().map(|tab| tab.title.as_str()).collect();
    if let Some(window) = matched(&titles, saved) {
        any = true;
        let mut taken = vec![false; window.len()];
        for (tab, found) in tabs.iter().zip(found.iter_mut()) {
            if found.is_some() {
                continue;
            }
            let hit = window
                .iter()
                .enumerate()
                .find(|(at, saved)| !taken[*at] && saved.title == tab.title);
            if let Some((at, saved)) = hit {
                taken[at] = true;
                *found = Some(saved.address.clone());
            }
        }
    }

    if !any {
        return Err(tabs);
    }
    for (tab, found) in tabs.iter_mut().zip(found) {
        tab.address = found.filter(|address| shown(address));
    }
    Ok(tabs)
}

/// Whether a tab UI Automation calls `title` still shows the page saved for it: the saved title,
/// or, for a tab not loaded yet (which the strip calls by its address), a tail of its address.
fn agrees(title: &str, saved: &SavedTab) -> bool {
    title == saved.title || (title.len() >= 8 && saved.address.ends_with(title))
}

/// The saved window holding more than half of `titles`, counting each saved title once, when
/// no other holds as many.
fn matched<'a>(titles: &[&str], saved: &'a [Arc<Saved>]) -> Option<&'a [SavedTab]> {
    if titles.is_empty() {
        return None;
    }
    let mut best: Option<(usize, &'a [SavedTab])> = None;
    let mut tied = false;
    for window in saved.iter().flat_map(|one| one.windows.iter()) {
        let held = shared(titles, window);
        match best {
            Some((most, _)) if held < most => {}
            Some((most, _)) if held == most => tied = true,
            _ => {
                best = Some((held, window));
                tied = false;
            }
        }
    }
    let (held, window) = best?;
    (!tied && held * 2 > titles.len()).then_some(window)
}

/// How many of `titles` a saved window holds, each saved tab counted once.
fn shared(titles: &[&str], window: &[SavedTab]) -> usize {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for tab in window {
        *left.entry(tab.title.as_str()).or_default() += 1;
    }
    titles
        .iter()
        .filter(|title| match left.get_mut(**title) {
            Some(count) if *count > 0 => {
                *count -= 1;
                true
            }
            _ => false,
        })
        .count()
}

/// Whether an address is one a tab's row shows: a page on the web or on disk, as a browser's
/// history holds them. The browser's own pages (`about:`, `moz-extension:`), `data:` and
/// `blob:` addresses are not.
fn shown(address: &str) -> bool {
    ["https://", "http://", "file://", "ftp://"]
        .iter()
        .any(|scheme| {
            address.len() > scheme.len() && address[..scheme.len()].eq_ignore_ascii_case(scheme)
        })
}

/// The session files of a browser's profiles, each read once until it changes: by its folder,
/// its length and write time, and what it held. Let go with [`Sessions::forget`] when a summon
/// ends, so nothing is held at rest.
#[derive(Default)]
pub struct Sessions {
    held: Mutex<HashMap<PathBuf, (u64, Option<SystemTime>, Arc<Saved>)>>,
}

impl Sessions {
    /// What the session files of `profiles` (profile folders) hold now, each read again only
    /// when it changed since it was last read. One reader at a time: two windows of one browser
    /// read together share one read of its file.
    pub fn of(&self, profiles: &[PathBuf]) -> Vec<Arc<Saved>> {
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = Vec::new();
        for profile in profiles {
            let Ok(meta) = std::fs::metadata(profile.join(RECOVERY)) else {
                held.remove(profile);
                continue;
            };
            let stamp = (meta.len(), meta.modified().ok());
            if let Some((len, written, saved)) = held.get(profile) {
                if (*len, *written) == stamp {
                    out.push(Arc::clone(saved));
                    continue;
                }
            }
            let Some(saved) = read(profile).map(Arc::new) else {
                held.remove(profile);
                continue;
            };
            held.insert(profile.clone(), (stamp.0, stamp.1, Arc::clone(&saved)));
            out.push(saved);
        }
        out
    }

    /// Everything read is let go.
    pub fn forget(&self) {
        *self.held.lock().unwrap_or_else(|p| p.into_inner()) = HashMap::new();
    }

    /// How many session files are held.
    pub fn held(&self) -> usize {
        self.held.lock().unwrap_or_else(|p| p.into_inner()).len()
    }
}

/// Every Gecko profile folder on this machine, found by layout: each folder a `profiles.ini`
/// lists, for a `profiles.ini` in a folder directly in the roaming application data folder
/// (`zen`, `librewolf`) or one level below it (`Mozilla\Firefox`, `Floorp\Floorp`), whatever
/// the browser is called.
pub fn profiles_on_disk() -> Vec<PathBuf> {
    std::env::var_os("APPDATA")
        .map(|roaming| profiles_below(Path::new(&roaming)))
        .unwrap_or_default()
}

/// [`profiles_on_disk`] below `roaming`.
pub fn profiles_below(roaming: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let folders = |path: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect()
    };
    for first in folders(roaming) {
        for base in std::iter::once(first.clone()).chain(folders(&first)) {
            let Ok(ini) = std::fs::read_to_string(base.join("profiles.ini")) else {
                continue;
            };
            out.extend(listed(&base, &ini));
        }
    }
    out
}

/// The profile folders a `profiles.ini` in `base` lists: each `[Profile..]` section's `Path`,
/// below `base` when `IsRelative=1`.
fn listed(base: &Path, ini: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut section = String::new();
    let (mut path, mut relative) = (None::<String>, true);
    let mut close = |section: &str, path: &mut Option<String>, relative: bool| {
        if section.starts_with("Profile") {
            if let Some(path) = path.take() {
                let path = path.replace('/', "\\");
                out.push(if relative {
                    base.join(path)
                } else {
                    PathBuf::from(path)
                });
            }
        }
        *path = None;
    };
    for line in ini.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            close(&section, &mut path, relative);
            section = name.to_string();
            relative = true;
        } else if let Some(value) = line.strip_prefix("Path=") {
            path = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("IsRelative=") {
            relative = value.trim() != "0";
        }
    }
    close(&section, &mut path, relative);
    out
}

// ------------------------------------------------------------------ the file

#[derive(serde::Deserialize)]
struct File {
    #[serde(default)]
    windows: Vec<Window>,
}

#[derive(serde::Deserialize)]
struct Window {
    #[serde(default)]
    tabs: Tabs,
}

/// A window's tabs, each kept as the page it shows as it is read: a tab's back and forward
/// pages are held only until the tab's own object ends.
#[derive(Default)]
struct Tabs(Vec<SavedTab>);

impl<'de> serde::Deserialize<'de> for Tabs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Each;
        impl<'de> serde::de::Visitor<'de> for Each {
            type Value = Tabs;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a list of tabs")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Tabs, A::Error> {
                let mut tabs = Vec::new();
                while let Some(tab) = seq.next_element::<Tab>()? {
                    if let Some(shown) = tab.shown() {
                        tabs.push(shown);
                    }
                }
                Ok(Tabs(tabs))
            }
        }
        deserializer.deserialize_seq(Each)
    }
}

#[derive(serde::Deserialize)]
struct Tab {
    #[serde(default)]
    entries: Vec<Entry>,
    /// Which of `entries` is shown, counting from one.
    #[serde(default)]
    index: Option<usize>,
    /// Zen's own id for the tab, which its tab element carries as its UI Automation id.
    #[serde(default, rename = "zenSyncId")]
    sync_id: Option<String>,
}

#[derive(serde::Deserialize)]
struct Entry {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: Option<String>,
}

impl Tab {
    /// The page the tab shows: the entry its index names, or its last; a page with no title
    /// is called by its address, as the tab strip calls it.
    fn shown(self) -> Option<SavedTab> {
        let at = self
            .index
            .and_then(|index| index.checked_sub(1))
            .filter(|at| *at < self.entries.len())
            .unwrap_or(self.entries.len().checked_sub(1)?);
        let entry = self.entries.into_iter().nth(at)?;
        let title = entry
            .title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| entry.url.clone());
        Some(SavedTab {
            title,
            address: entry.url,
            id: self.sync_id.filter(|id| !id.is_empty()),
        })
    }
}

// ------------------------------------------------------------- mozLz4 stream

/// How far back an LZ4 match may reach, and so how much decoded text is kept.
const WINDOW: usize = 64 * 1024;

/// The most produced in one step, so a long run of literals or a long match never holds more.
const STEP: usize = 32 * 1024;

/// A `mozLz40` file decoded as it is read: the 8-byte magic, the decoded length, then one LZ4
/// block. Holds the last [`WINDOW`] bytes decoded and at most a [`STEP`] beyond them.
pub struct MozLz4<R> {
    input: R,
    /// Decoded bytes: the window behind `at`, and what is not handed out yet.
    out: Vec<u8>,
    at: usize,
    /// Bytes still to be decoded.
    left: u64,
    state: State,
}

enum State {
    Token,
    Literals { left: usize, nibble: u8 },
    Match { offset: usize, left: usize },
    Done,
}

impl<R: BufRead> MozLz4<R> {
    /// The stream after its header, or an error when it is not a `mozLz40` file.
    pub fn new(mut input: R) -> std::io::Result<Self> {
        let mut header = [0u8; 12];
        input.read_exact(&mut header)?;
        if &header[..8] != b"mozLz40\0" {
            return Err(bad("not a mozLz40 file"));
        }
        let left = u64::from(u32::from_le_bytes([
            header[8], header[9], header[10], header[11],
        ]));
        if left > MOST {
            return Err(bad("a session file larger than any"));
        }
        Ok(Self {
            input,
            out: Vec::with_capacity(2 * WINDOW + STEP),
            at: 0,
            left,
            state: if left == 0 { State::Done } else { State::Token },
        })
    }

    fn byte(&mut self) -> std::io::Result<u8> {
        let mut one = [0u8; 1];
        self.input.read_exact(&mut one)?;
        Ok(one[0])
    }

    /// A length's extra bytes: each 255 says another follows.
    fn length(&mut self) -> std::io::Result<usize> {
        let mut total = 0usize;
        loop {
            let more = self.byte()?;
            total = total
                .checked_add(usize::from(more))
                .ok_or_else(|| bad("a length past any file"))?;
            if more != 255 {
                return Ok(total);
            }
        }
    }

    fn produced(&mut self, count: usize) -> std::io::Result<()> {
        self.left = self
            .left
            .checked_sub(count as u64)
            .ok_or_else(|| bad("more than the header said"))?;
        Ok(())
    }

    /// Decodes one step: a token, up to a [`STEP`] of literals, or up to a [`STEP`] of a match.
    fn step(&mut self) -> std::io::Result<()> {
        match self.state {
            State::Done => {}
            State::Token => {
                let token = self.byte()?;
                let mut left = usize::from(token >> 4);
                if left == 15 {
                    left += self.length()?;
                }
                self.state = State::Literals {
                    left,
                    nibble: token & 15,
                };
            }
            State::Literals { left, nibble } if left > 0 => {
                let count = left.min(STEP);
                let start = self.out.len();
                self.out.resize(start + count, 0);
                self.input.read_exact(&mut self.out[start..])?;
                self.produced(count)?;
                self.state = State::Literals {
                    left: left - count,
                    nibble,
                };
            }
            State::Literals { nibble, .. } => {
                // The block's last sequence is literals alone: it ends where the length does.
                if self.left == 0 {
                    self.state = State::Done;
                    return Ok(());
                }
                let offset = usize::from(u16::from_le_bytes([self.byte()?, self.byte()?]));
                if offset == 0 || offset > self.out.len() {
                    return Err(bad("a match before the start"));
                }
                let mut left = usize::from(nibble);
                if left == 15 {
                    left += self.length()?;
                }
                self.state = State::Match {
                    offset,
                    left: left + 4,
                };
            }
            State::Match { offset, left } => {
                let count = left.min(STEP);
                self.produced(count)?;
                // Byte by byte: a match may overlap what it is making (an offset of 1 repeats
                // one byte).
                for _ in 0..count {
                    let byte = self.out[self.out.len() - offset];
                    self.out.push(byte);
                }
                self.state = if left == count {
                    State::Token
                } else {
                    State::Match {
                        offset,
                        left: left - count,
                    }
                };
            }
        }
        Ok(())
    }
}

impl<R: BufRead> Read for MozLz4<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.out.len() {
            if matches!(self.state, State::Done) {
                return Ok(0);
            }
            // What is handed out and further back than any match reaches is let go.
            if self.out.len() > 2 * WINDOW {
                let cut = self.out.len() - WINDOW;
                self.out.drain(..cut);
                self.at -= cut;
            }
            self.step()?;
        }
        let count = buf.len().min(self.out.len() - self.at);
        buf[..count].copy_from_slice(&self.out[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

fn bad(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A test-only LZ4 block compressor: greedy, with a table of four-byte sequences, enough
    /// to make literal runs, short and long matches and overlapping ones.
    pub(crate) fn compressed(data: &[u8]) -> Vec<u8> {
        let mut out = b"mozLz40\0".to_vec();
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        let mut table: HashMap<[u8; 4], usize> = HashMap::new();
        let (mut at, mut anchor) = (0usize, 0usize);
        let length = |out: &mut Vec<u8>, mut rest: usize| {
            while rest >= 255 {
                out.push(255);
                rest -= 255;
            }
            out.push(rest as u8);
        };
        // The last five bytes are always literals, as LZ4 requires.
        while at + 12 <= data.len() {
            let key = [data[at], data[at + 1], data[at + 2], data[at + 3]];
            let candidate = table.insert(key, at);
            match candidate.filter(|from| at - from <= 65_535) {
                Some(from) => {
                    let mut len = 4;
                    while at + len < data.len() - 5 && data[from + len] == data[at + len] {
                        len += 1;
                    }
                    let literals = at - anchor;
                    let token = ((literals.min(15) as u8) << 4) | ((len - 4).min(15) as u8);
                    out.push(token);
                    if literals >= 15 {
                        length(&mut out, literals - 15);
                    }
                    out.extend_from_slice(&data[anchor..at]);
                    out.extend_from_slice(&((at - from) as u16).to_le_bytes());
                    if len - 4 >= 15 {
                        length(&mut out, len - 4 - 15);
                    }
                    at += len;
                    anchor = at;
                }
                None => at += 1,
            }
        }
        let literals = data.len() - anchor;
        out.push((literals.min(15) as u8) << 4);
        if literals >= 15 {
            length(&mut out, literals - 15);
        }
        out.extend_from_slice(&data[anchor..]);
        out
    }

    fn decoded(file: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        MozLz4::new(std::io::BufReader::new(file))?.read_to_end(&mut out)?;
        Ok(out)
    }

    /// What goes in comes out: text with long repeats (matches far apart and longer than a
    /// step), a run of one byte (a match overlapping itself), and 300 KB of noise (literals
    /// longer than a step), across more than the window.
    #[test]
    fn a_stream_decodes_to_what_was_compressed() {
        let mut data = Vec::new();
        for n in 0..4000 {
            data.extend_from_slice(
                format!("{{\"url\":\"https://example.org/page/{n}\"}},").as_bytes(),
            );
        }
        data.extend(std::iter::repeat_n(b'a', 100_000));
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..300_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            data.push(seed as u8);
        }
        data.extend_from_slice(&data[..70_000].to_vec());
        let file = compressed(&data);
        assert!(file.len() < data.len(), "the compressor made no matches");
        assert_eq!(decoded(&file).expect("decoded"), data);
    }

    /// A file that is not `mozLz40`, one cut short, and one whose match reaches before its
    /// start are refused, not decoded into nonsense.
    #[test]
    fn a_broken_stream_is_refused() {
        assert!(decoded(b"plain text, not a session file").is_err());
        let good = compressed(&b"hello hello hello hello hello hello".repeat(40));
        assert!(
            decoded(&good[..good.len() - 7]).is_err(),
            "a cut file decoded"
        );
        let mut early = b"mozLz40\0".to_vec();
        early.extend_from_slice(&40u32.to_le_bytes());
        early.extend_from_slice(&[0x10, b'x', 9, 0]);
        assert!(decoded(&early).is_err(), "a match before the start decoded");
    }

    fn session(windows: &str) -> Vec<u8> {
        compressed(
            format!(
                r#"{{"version":["sessionrestore",1],"windows":[{windows}],"_closedWindows":[]}}"#
            )
            .as_bytes(),
        )
    }

    /// Each tab is the page its index names (not its last page when it went back), a page
    /// with no title is called by its address, and everything else a tab holds is passed over:
    /// a large picture, forms, closed tabs.
    #[test]
    fn a_session_file_gives_each_tab_the_page_it_shows() {
        let picture = "A".repeat(200_000);
        let file = session(&format!(
            r#"{{"tabs":[
                {{"entries":[{{"url":"https://a.example/1","title":"One"}},{{"url":"https://a.example/2","title":"Two"}}],"index":1,"image":"data:image/png;base64,{picture}","zenSyncId":"17-a"}},
                {{"entries":[{{"url":"https://b.example/","title":""}}],"index":1,"formdata":{{"x":1}}}},
                {{"entries":[],"index":1}}
             ],"_closedTabs":[{{"state":{{"entries":[{{"url":"https://closed.example/"}}]}}}}],"selected":1}},
             {{"tabs":[{{"entries":[{{"url":"about:newtab","title":"New Tab"}}]}}]}}"#
        ));
        let saved = parse(std::io::BufReader::new(&file[..])).expect("a session");
        assert_eq!(
            saved.windows,
            vec![
                vec![
                    SavedTab {
                        title: "One".into(),
                        address: "https://a.example/1".into(),
                        id: Some("17-a".into())
                    },
                    SavedTab {
                        title: "https://b.example/".into(),
                        address: "https://b.example/".into(),
                        id: None
                    },
                ],
                vec![SavedTab {
                    title: "New Tab".into(),
                    address: "about:newtab".into(),
                    id: None
                }],
            ]
        );
    }

    fn tab(title: &str, index: usize) -> crate::uia::Tab {
        crate::uia::Tab {
            browser: "Zen".into(),
            program: None,
            window: 7,
            index,
            title: title.into(),
            active: index == 0,
            address: Some("left from the strip".into()),
            id: String::new(),
            key: String::new(),
        }
    }

    fn saved(windows: &[&[(&str, &str)]]) -> Arc<Saved> {
        Arc::new(Saved {
            windows: windows
                .iter()
                .map(|tabs| {
                    tabs.iter()
                        .map(|(title, address)| SavedTab {
                            title: (*title).into(),
                            address: (*address).into(),
                            id: None,
                        })
                        .collect()
                })
                .collect(),
        })
    }

    fn addresses(tabs: &[crate::uia::Tab]) -> Vec<Option<&str>> {
        tabs.iter().map(|tab| tab.address.as_deref()).collect()
    }

    /// A window takes the saved window holding most of its titles; two tabs with one title
    /// take that title's saved tabs in order; a browser page's address is not shown; a tab
    /// changed since the save gets none.
    #[test]
    fn a_window_takes_the_addresses_of_the_saved_window_holding_its_tabs() {
        let file = saved(&[
            &[
                ("Mail", "https://mail.example/"),
                ("News", "https://news.example/"),
            ],
            &[
                ("Docs", "https://docs.example/"),
                ("Same", "https://same.example/1"),
                ("Same", "https://same.example/2"),
                ("Settings", "about:preferences"),
            ],
        ]);
        let tabs = addressed(
            vec![
                tab("Docs", 0),
                tab("Same", 1),
                tab("Same", 2),
                tab("Settings", 3),
                tab("Changed", 4),
            ],
            &[file],
        )
        .expect("the window matched");
        assert_eq!(
            addresses(&tabs),
            [
                Some("https://docs.example/"),
                Some("https://same.example/1"),
                Some("https://same.example/2"),
                None,
                None
            ]
        );
    }

    /// A tab whose id is a saved tab's id takes its address wherever that tab is saved, when its
    /// title is the saved one or a tail of its address (a tab not loaded yet); an id whose title
    /// moved on (the page changed since the save) takes nothing by id.
    #[test]
    fn a_tab_is_found_by_its_id_when_its_title_agrees() {
        let file = Arc::new(Saved {
            windows: vec![vec![
                SavedTab {
                    title: "Loaded".into(),
                    address: "https://loaded.example/".into(),
                    id: Some("1-a".into()),
                },
                SavedTab {
                    title: "Never loaded".into(),
                    address: "file:///C:/pages/beta.html".into(),
                    id: Some("1-b".into()),
                },
                SavedTab {
                    title: "Old page".into(),
                    address: "https://old.example/".into(),
                    id: Some("1-c".into()),
                },
            ]],
        });
        let mut tabs = vec![
            tab("Loaded", 0),
            tab("/C:/pages/beta.html", 1),
            tab("New page", 2),
        ];
        for (tab, id) in tabs.iter_mut().zip(["1-a", "1-b", "1-c"]) {
            tab.id = id.into();
        }
        let tabs = addressed(tabs, &[file]).expect("found by id");
        assert_eq!(
            addresses(&tabs),
            [
                Some("https://loaded.example/"),
                Some("file:///C:/pages/beta.html"),
                None
            ]
        );
    }

    /// No address where the match is unsure: a window whose titles the saved windows hold half
    /// of or fewer (a private window sharing one title with a saved one), and a window two saved
    /// windows hold equally, are left as they came, for the address field.
    #[test]
    fn an_unsure_match_leaves_the_window_to_its_address_field() {
        let file = saved(&[
            &[
                ("Mail", "https://mail.example/"),
                ("News", "https://news.example/"),
            ],
            &[
                ("Mail", "https://mail.example/2"),
                ("Shop", "https://shop.example/"),
            ],
        ]);
        let private = addressed(
            vec![tab("Mail", 0), tab("Private thing", 1)],
            &[Arc::clone(&file)],
        )
        .expect_err("a private window matched");
        assert_eq!(addresses(&private), [Some("left from the strip"); 2]);
        assert!(
            addressed(vec![tab("Mail", 0)], &[Arc::clone(&file)]).is_err(),
            "a tie matched"
        );
        assert!(
            addressed(vec![tab("Mail", 0)], &[]).is_err(),
            "no session file matched"
        );
        let sure = addressed(vec![tab("Mail", 0), tab("Shop", 1)], &[file]).expect("sure");
        assert_eq!(sure[0].address.as_deref(), Some("https://mail.example/2"));
    }

    /// A `profiles.ini` names its profiles by a path below it or a whole path, in any folder
    /// directly in the roaming folder or one below it, whatever the browser is called.
    #[test]
    fn profiles_are_found_by_their_profiles_ini() {
        let roaming = tempfile::tempdir().expect("a folder");
        let one = roaming.path().join("SomeBrowser");
        let two = roaming.path().join(r"Vendor\Other Browser");
        std::fs::create_dir_all(&one).expect("a browser folder");
        std::fs::create_dir_all(&two).expect("a browser folder");
        std::fs::create_dir_all(roaming.path().join("Unrelated")).expect("a folder");
        std::fs::write(
            one.join("profiles.ini"),
            "[General]\nStartWithLastProfile=1\n\n[Profile0]\nName=default\nIsRelative=1\nPath=Profiles/abc.default\n\n[Install4F96D1932A9F858E]\nDefault=Profiles/abc.default\n",
        )
        .expect("profiles.ini");
        std::fs::write(
            two.join("profiles.ini"),
            "[Profile1]\r\nIsRelative=0\r\nPath=D:\\Profiles\\work\r\n",
        )
        .expect("profiles.ini");
        let mut found = profiles_below(roaming.path());
        found.sort();
        assert_eq!(
            found,
            [
                one.join(r"Profiles\abc.default"),
                PathBuf::from(r"D:\Profiles\work")
            ]
        );
    }

    /// The session files are read once until they change, and let go on forget.
    #[test]
    fn a_session_file_is_read_again_only_when_it_changes() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(profile.join("sessionstore-backups")).expect("a profile");
        let write = |title: &str| {
            std::fs::write(
                profile.join(RECOVERY),
                session(&format!(r#"{{"tabs":[{{"entries":[{{"url":"https://x.example/","title":"{title}"}}],"index":1}}]}}"#)),
            )
            .expect("a session file");
        };
        write("First");
        let sessions = Sessions::default();
        let first = sessions.of(std::slice::from_ref(&profile));
        let again = sessions.of(std::slice::from_ref(&profile));
        assert!(
            Arc::ptr_eq(&first[0], &again[0]),
            "an unchanged file was read again"
        );
        write("Second, longer");
        let changed = sessions.of(std::slice::from_ref(&profile));
        assert_eq!(changed[0].windows[0][0].title, "Second, longer");
        assert_eq!(sessions.held(), 1);
        sessions.forget();
        assert_eq!(sessions.held(), 0);
    }

    /// What reading a large session file costs: 1,000 tabs, each with 20 pages of history and
    /// a 24 KB picture, about the size of the largest one here. Ignored: it is a measurement.
    ///
    /// ```text
    /// cargo test --lib gecko_sessions::tests::what_a_large_session_costs -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn what_a_large_session_costs() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut noise = |count: usize| -> String {
            (0..count)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    char::from(
                        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
                            [(seed % 64) as usize],
                    )
                })
                .collect()
        };
        let mut tabs = Vec::new();
        for tab in 0..1000 {
            let entries: Vec<String> = (0..20)
                .map(|page| {
                    format!(
                        r#"{{"url":"https://site{}.example/{}/{}","title":"Page {page} of tab {tab}","cacheKey":0,"ID":{page},"docshellUUID":"{{{}}}","triggeringPrincipal_base64":"{}","hasUserInteraction":true}}"#,
                        tab % 97,
                        noise(40),
                        page,
                        noise(36),
                        noise(120)
                    )
                })
                .collect();
            tabs.push(format!(
                r#"{{"entries":[{}],"lastAccessed":1,"hidden":false,"attributes":{{}},"index":20,"image":"data:image/png;base64,{}"}}"#,
                entries.join(","),
                noise(24_000)
            ));
        }
        let json = format!(r#"{{"windows":[{{"tabs":[{}]}}]}}"#, tabs.join(","));
        let file = compressed(json.as_bytes());
        let at = std::time::Instant::now();
        let saved = parse(std::io::BufReader::new(&file[..])).expect("a session");
        let took = at.elapsed();
        println!(
            "{} tabs, {:.1} MB of JSON in a {:.1} MB file, read in {took:?} ({:.0} MB/s of JSON)",
            saved.windows[0].len(),
            json.len() as f64 / 1e6,
            file.len() as f64 / 1e6,
            json.len() as f64 / 1e6 / took.as_secs_f64()
        );
    }
}
