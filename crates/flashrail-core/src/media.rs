//! What is playing, and the three keys people press at it.
//!
//! `Windows.Media.Control` is the same thing a keyboard's media keys talk to
//! and the same thing the volume flyout draws a little card for. Every player
//! that behaves publishes a session to it, so one row reaches Spotify, a video
//! in a browser tab and whatever else is making noise, without knowing
//! anything about any of them.
//!
//! ## Why nothing here runs unless it is asked for
//!
//! `GlobalSystemMediaTransportControlsSessionManager::RequestAsync` is a call
//! out of this process and into Windows, and reading a track's title is a
//! second one. That is not work to do because somebody typed a letter.
//!
//! The same decision App Volume and the process list already made, and made
//! for the same reason, except that those two sit behind a row of their own
//! and this is a row in the ordinary list. So the gate is [`asked`], and
//! [`matched`] is the only way the search reaches a reading: it takes the
//! reader as an argument and **does not call it** unless the query asked. A
//! keystroke that is not one of the words below costs a `trim`, an ASCII
//! lowercase and a lookup in a list of nine, and nothing else at all.
//!
//! ## Nothing playing is not a failure
//!
//! A machine with no media session answers `None`, which draws no row. Not an
//! empty row, not a row saying nothing is playing, and not an error: somebody
//! who typed "pause" with nothing playing has learned what they wanted to know
//! from the row not being there.

//!
//! ## The widget
//!
//! The Now Playing widget reads a [`Track`] (the cover and how far it has played too) once a
//! second, and only while it is on screen: `commands::system::media_now` refuses otherwise.

pub mod cover;

use std::sync::{Arc, Mutex, TryLockError};

use serde::Serialize;

use cover::{Cover, Covers};

/// What is playing right now, as far as Windows is concerned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlaying {
    /// What the track is called. Often empty for a video in a browser tab.
    pub title: String,
    /// Who it is by, when the player says.
    pub artist: String,
    /// Windows' own name for the program that owns the session.
    ///
    /// An app user model id: `Spotify.exe` for a desktop program, a long
    /// opaque string for a packaged one. Kept because it is the only thing
    /// naming the player, and a row for a track with no title has to say
    /// something.
    pub source: String,
    pub playing: bool,
    /// Whether the player says it can be skipped forward.
    ///
    /// A podcast at the end of a queue and a single video both say no, and an
    /// action offered where it will do nothing is worse than no action.
    pub can_next: bool,
}

/// A track as the Now Playing widget draws it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Track {
    /// The track, or the player when it names none ([`title_for`]).
    pub title: String,
    /// Who it is by, or the best available fallback (album, subtitle, host window detail, or app name).
    pub artist: String,
    /// Friendly name of the playing application (resolved past `msedgewebview2.exe` when possible).
    pub app_name: String,
    pub playing: bool,
    pub can_next: bool,
    pub can_previous: bool,
    /// How many seconds in it was at `observed_at`, milliseconds since the Unix epoch, and how
    /// fast it plays.
    pub position: f64,
    pub observed_at: f64,
    pub rate: f64,
    /// Seconds; `None` for a live stream, or a player that does not say.
    pub duration: Option<f64>,
    pub cover: Option<Arc<Cover>>,
    /// Extracted icon of the playing application, cached per executable path.
    pub app_icon: Option<Arc<Cover>>,
}

impl Track {
    /// How many seconds in it is at `now`, never past its end.
    pub fn position_at(&self, now: f64) -> f64 {
        let moved = if self.playing {
            ((now - self.observed_at) / 1000.0).max(0.0) * self.rate
        } else {
            0.0
        };
        (self.position + moved).clamp(0.0, self.duration.unwrap_or(f64::MAX))
    }

    /// The track with play and pause changed over at `now`, as it will be once the player has
    /// answered.
    pub fn toggled(&self, now: f64) -> Self {
        Self {
            playing: !self.playing,
            position: self.position_at(now),
            observed_at: now,
            ..self.clone()
        }
    }
}

/// A press on the widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Press {
    Toggle,
    Next,
    Previous,
}

/// What the widget's readings keep between them.
#[derive(Default)]
pub struct Widget {
    covers: Covers,
    reading: Mutex<()>,
}

impl Widget {
    /// What is playing. An error while the reading before this one is still waiting for its
    /// player: a hung player holds one thread, never one more each second.
    pub fn read(&self) -> Result<Option<Track>, String> {
        let _reading = match self.reading.try_lock() {
            Ok(held) => held,
            Err(TryLockError::Poisoned(held)) => held.into_inner(),
            Err(TryLockError::WouldBlock) => return Err("the player has not answered yet".into()),
        };
        Ok(platform::track(&self.covers))
    }
}

/// Does what was pressed, to whatever the keyboard's media keys would reach.
pub fn press(pressed: Press) -> Result<(), String> {
    match pressed {
        Press::Toggle => play_pause().map(|_| ()),
        Press::Next => next(),
        Press::Previous => previous(),
    }
}

/// 100 ns steps from 1601, Windows' count, as milliseconds since the Unix epoch.
fn unix_ms(universal: i64) -> f64 {
    (universal as f64 - 116_444_736_000_000_000.0) / 10_000.0
}

/// When a position was read: when the player says, unless that is no time it could have been.
fn observed(universal: i64, now: f64) -> f64 {
    const DAY: f64 = 86_400_000.0;
    let said = unix_ms(universal);
    if said > now - DAY && said <= now {
        said
    } else {
        now
    }
}

/*
 * The words that ask.
 *
 * The whole line, exactly, the way `utilities` requires a bare generator to be
 * the whole line. A prefix rule would fire on the way to typing "player",
 * "playnite" and "media player", and a row that appears while somebody is
 * still typing something else is the launcher arguing with them.
 *
 * These nine are all imperatives or names for the thing itself. None of them
 * is a word somebody types to find a file, which is the test `utilities` had
 * to apply to `json` and failed to pass without the gate.
 */
const ASKED_BY: &[&str] = &[
    "media",
    "now playing",
    "nowplaying",
    "play",
    "pause",
    "resume",
    "next",
    "next track",
    "skip",
];

/// Whether this query is asking about what is playing.
///
/// Pure, and the whole of the cost claim. Everything expensive is behind it.
pub fn asked(query: &str) -> bool {
    let trimmed = query.trim();

    if trimmed.is_empty() {
        return false;
    }

    // Two spaces between "now" and "playing" is still somebody typing "now
    // playing", and a launcher that refused it would be being pedantic about
    // a space bar.
    let lowered = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let lowered = lowered.to_ascii_lowercase();

    ASKED_BY.contains(&lowered.as_str())
}

/// What is playing, if the query asked and something is.
///
/// `read` is the reading of the machine, and it is **not called** unless
/// [`asked`] says so. Taking it as an argument rather than calling it inside
/// is what lets a test prove that without a media session existing at all: the
/// test passes a reader that counts, and asserts the count stayed at nought.
pub fn matched(query: &str, read: impl FnOnce() -> Option<NowPlaying>) -> Option<NowPlaying> {
    if !asked(query) {
        return None;
    }

    read()
}

/// What to call the row.
///
/// The track, then the player, then the last resort. A video in a browser tab
/// routinely publishes a session with no title at all, and a row called ""
/// is a row nobody can read.
pub fn title_for(now: &NowPlaying) -> String {
    for candidate in [now.title.trim(), player_name(&now.source)] {
        if !candidate.is_empty() {
            return candidate.to_string();
        }
    }

    "Now Playing".to_string()
}

/// What goes underneath it.
///
/// The state is always said, in both directions, because the state is the
/// thing Enter changes. A subtitle that named the artist while playing and
/// said "Paused" while paused would make pressing Enter look like it had
/// replaced the artist with a word.
pub fn subtitle_for(now: &NowPlaying) -> String {
    let state = if now.playing { "Playing" } else { "Paused" };
    let artist = now.artist.trim();

    if artist.is_empty() {
        state.to_string()
    } else {
        format!("{state} · {artist}")
    }
}

/// What to call the player, on the right of the row.
///
/// The row's title is the track, so this is the only place the program that is
/// playing it gets named. "Media" when Windows gave nothing a person would
/// read, which is a true thing to say about a row whose player will not say
/// what it is called.
pub fn player_for(now: &NowPlaying) -> String {
    match player_name(&now.source) {
        "" => "Media".to_string(),
        name => name.to_string(),
    }
}

/// A program's name out of its app user model id.
///
/// `Spotify.exe` is a name once the extension is off it. A packaged app's id
/// is an opaque pair like `AppleInc.AppleMusicWin_nzyj5cx40ttqa!App` and no
/// part of it is worth showing somebody, so that answers nothing and the
/// caller falls through.
fn player_name(source: &str) -> &str {
    let source = source.trim();

    match source.strip_suffix(".exe").or_else(|| {
        source
            .strip_suffix(".EXE")
            .or_else(|| source.strip_suffix(".Exe"))
    }) {
        Some(stem) => stem,
        // Anything that is not plainly a program's filename. An id with a `!`
        // or a `_` in it is a package identity rather than a name.
        None if source.contains('!') || source.contains('_') => "",
        None => source,
    }
}

/// Whether `source` identifies the shared Edge WebView2 host executable (`msedgewebview2.exe`),
/// which hosts desktop apps like StreamNook rather than being an app itself.
pub fn is_webview_host(source: &str) -> bool {
    let trimmed = source.trim();
    let leaf = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    leaf.eq_ignore_ascii_case("msedgewebview2.exe")
        || leaf.eq_ignore_ascii_case("msedgewebview2")
}

/// Turns an AUMID, executable filename, or full executable path into a clean display name.
///
/// Never returns raw `"msedgewebview2"`; returns an empty string for opaque unknown package IDs.
pub fn clean_app_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_webview_host(trimmed) {
        return String::new();
    }

    // Known packaged AUMIDs carry recognizable tokens before `!` / `_`.
    if trimmed.contains('!') || trimmed.contains('_') {
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("applemusic") {
            return "Apple Music".to_string();
        }
        if lower.contains("spotify") {
            return "Spotify".to_string();
        }
        if lower.contains("zunemusic") || lower.contains("windowsmediaplayer") {
            return "Media Player".to_string();
        }
        if lower.contains("tidal") {
            return "TIDAL".to_string();
        }
        if lower.contains("discord") {
            return "Discord".to_string();
        }
        if lower.contains("netflix") {
            return "Netflix".to_string();
        }
        if lower.contains("youtube") {
            return "YouTube".to_string();
        }
        return String::new();
    }

    let leaf = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    let stem = leaf
        .strip_suffix(".exe")
        .or_else(|| leaf.strip_suffix(".EXE"))
        .or_else(|| leaf.strip_suffix(".Exe"))
        .unwrap_or(leaf)
        .trim();
    if stem.is_empty() || is_webview_host(stem) {
        return String::new();
    }

    match stem.to_ascii_lowercase().as_str() {
        "chrome" => "Chrome".to_string(),
        "msedge" => "Edge".to_string(),
        "firefox" => "Firefox".to_string(),
        "brave" => "Brave".to_string(),
        "vivaldi" => "Vivaldi".to_string(),
        "opera" => "Opera".to_string(),
        "zen" => "Zen".to_string(),
        "vlc" => "VLC".to_string(),
        "mpv" => "mpv".to_string(),
        "spotify" => "Spotify".to_string(),
        "applemusic" => "Apple Music".to_string(),
        "tidal" => "TIDAL".to_string(),
        "foobar2000" => "foobar2000".to_string(),
        "discord" => "Discord".to_string(),
        "streamnook" => "StreamNook".to_string(),
        "music.ui" => "Media Player".to_string(),
        _ => {
            if stem.chars().all(|c| !c.is_ascii_uppercase()) {
                let mut chars = stem.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            } else {
                stem.to_string()
            }
        }
    }
}

/// Extracts extra context from a host application's visible window title (e.g.
/// `"shroud - StreamNook"` -> `Some("shroud")`) when it adds detail beyond `track_title`
/// and `app_name`.
pub fn window_title_detail(window_title: &str, track_title: &str, app_name: &str) -> Option<String> {
    let mut text = window_title.trim();
    if text.is_empty() {
        return None;
    }

    let app = app_name.trim();
    if !app.is_empty() {
        let app_lower = app.to_ascii_lowercase();
        for sep in [" - ", " \u{2014} ", " \u{2013} ", " | ", " · "] {
            if let Some((head, tail)) = text.rsplit_once(sep) {
                if tail.trim().to_ascii_lowercase() == app_lower {
                    text = head.trim();
                    break;
                }
            }
            if let Some((head, tail)) = text.split_once(sep) {
                if head.trim().to_ascii_lowercase() == app_lower {
                    text = tail.trim();
                    break;
                }
            }
        }
    }

    if text.is_empty()
        || text.eq_ignore_ascii_case(track_title.trim())
        || (!app.is_empty() && text.eq_ignore_ascii_case(app))
    {
        return None;
    }

    Some(text.to_string())
}

/// Picks the best track title, preferring SMTC title, then host window detail, then friendly app name.
pub fn pick_title(
    raw_title: &str,
    window_title: Option<&str>,
    app_name: &str,
    fallback_title: &str,
) -> String {
    let trimmed = raw_title.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if let Some(detail) = window_title.and_then(|w| window_title_detail(w, "", app_name)) {
        return detail;
    }
    let app = app_name.trim();
    if !app.is_empty() {
        return app.to_string();
    }
    let fallback = fallback_title.trim();
    if !fallback.is_empty() && !is_webview_host(fallback) {
        return fallback.to_string();
    }
    "Now Playing".to_string()
}

/// Picks the richest non-redundant subtitle/artist line for the Now Playing card:
/// SMTC artist -> album -> subtitle -> resolved host window detail -> friendly app name -> fallback.
pub fn pick_subtitle(
    title: &str,
    artist: &str,
    album: &str,
    subtitle: &str,
    window_title: Option<&str>,
    app_name: &str,
    fallback_player: &str,
) -> String {
    let title = title.trim();
    let artist = artist.trim();
    if !artist.is_empty() {
        return artist.to_string();
    }
    for candidate in [album.trim(), subtitle.trim()] {
        if !candidate.is_empty() && !candidate.eq_ignore_ascii_case(title) {
            return candidate.to_string();
        }
    }
    if let Some(detail) = window_title.and_then(|w| window_title_detail(w, title, app_name)) {
        return detail;
    }
    let app = app_name.trim();
    if !app.is_empty() {
        return app.to_string();
    }
    let fallback = fallback_player.trim();
    if !fallback.is_empty() && !is_webview_host(fallback) {
        return fallback.to_string();
    }
    "Media".to_string()
}

/// Walks upward from `pid` through `(pid -> ppid)` until reaching the first ancestor process
/// that is not `msedgewebview2.exe`, skipping `self_pid` and guarding against PID reuse cycles.
#[cfg_attr(not(windows), allow(dead_code))]
fn walk_webview_host(
    start_pid: u32,
    parents: &std::collections::HashMap<u32, u32>,
    names: &std::collections::HashMap<u32, String>,
    self_pid: u32,
) -> Option<u32> {
    let mut cur = *parents.get(&start_pid)?;
    for _ in 0..16 {
        if cur == 0 || cur == start_pid {
            return None;
        }
        let Some(name) = names.get(&cur) else {
            return None;
        };
        if !is_webview_host(name) {
            if cur == self_pid
                || name.eq_ignore_ascii_case("explorer.exe")
                || name.eq_ignore_ascii_case("svchost.exe")
                || name.eq_ignore_ascii_case("services.exe")
            {
                return None;
            }
            return Some(cur);
        }
        let next = *parents.get(&cur)?;
        if next == cur {
            return None;
        }
        cur = next;
    }
    None
}

/// Returns the distinct non-WebView2 host ancestor PIDs for all `msedgewebview2.exe` processes.
#[cfg_attr(not(windows), allow(dead_code))]
fn resolve_webview_ancestors(procs: &[(u32, u32, String)], self_pid: u32) -> Vec<u32> {
    let parents: std::collections::HashMap<u32, u32> =
        procs.iter().map(|(pid, ppid, _)| (*pid, *ppid)).collect();
    let names: std::collections::HashMap<u32, String> = procs
        .iter()
        .map(|(pid, _, name)| (*pid, name.clone()))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut hosts = Vec::new();
    for (pid, _, name) in procs {
        if is_webview_host(name) {
            if let Some(host) = walk_webview_host(*pid, &parents, &names, self_pid) {
                if seen.insert(host) {
                    hosts.push(host);
                }
            }
        }
    }
    hosts
}

/// Picks the best WebView2 host ancestor PID (and its visible top-level window title if any).
///
/// Priority:
/// 1. Host whose visible window title matches `track_title`.
/// 2. Host owning an active audio-producing descendant.
/// 3. Topmost visible window in Z-order belonging to a host ancestor.
/// 4. First host ancestor (e.g. minimized to tray).
#[cfg_attr(not(windows), allow(dead_code))]
fn pick_webview_host(
    ancestors: &[u32],
    active_audio_ancestors: &[u32],
    windows: &[(u32, String)],
    track_title: &str,
) -> Option<(u32, Option<String>)> {
    if ancestors.is_empty() {
        return None;
    }
    let needle = track_title.trim().to_ascii_lowercase();
    if needle.len() >= 2 {
        for (pid, title) in windows {
            if ancestors.contains(pid) {
                let win_lower = title.to_ascii_lowercase();
                if win_lower.contains(&needle)
                    || (win_lower.len() >= 2 && needle.contains(&win_lower))
                {
                    return Some((*pid, Some(title.clone())));
                }
            }
        }
    }
    for &audio_pid in active_audio_ancestors {
        if ancestors.contains(&audio_pid) {
            let title = windows
                .iter()
                .find(|(pid, _)| *pid == audio_pid)
                .map(|(_, t)| t.clone());
            return Some((audio_pid, title));
        }
    }
    for (pid, title) in windows {
        if ancestors.contains(pid) {
            return Some((*pid, Some(title.clone())));
        }
    }
    Some((ancestors[0], None))
}

/// Finds running process PIDs matching a non-WebView2 SMTC `aumid` or friendly `app_name`.
#[cfg_attr(not(windows), allow(dead_code))]
fn match_process_for_source(
    aumid: &str,
    app_name: &str,
    procs: &[(u32, u32, String)],
    self_pid: u32,
) -> Vec<u32> {
    let trimmed = aumid.trim();
    let leaf = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    let mut matches = Vec::new();
    if leaf.ends_with(".exe") {
        for (pid, _, name) in procs {
            if *pid != self_pid && name.eq_ignore_ascii_case(&leaf) {
                matches.push(*pid);
            }
        }
        if !matches.is_empty() {
            return matches;
        }
    }

    let compact: String = app_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if compact.len() >= 3 {
        for (pid, _, name) in procs {
            if *pid == self_pid || is_webview_host(name) {
                continue;
            }
            let stem = name
                .strip_suffix(".exe")
                .or_else(|| name.strip_suffix(".EXE"))
                .unwrap_or(name);
            let proc_compact: String = stem
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            if proc_compact == compact || proc_compact.starts_with(&compact) {
                matches.push(*pid);
            }
        }
    }
    matches
}

/// How long a reading is reused for.
///
/// The same second the switches and the audio sessions use. It matters less
/// here than it does for either of those, because the gate means one keystroke
/// in a query takes a reading rather than all of them, but a search can be run
/// more than once for one keystroke and this is the shape that already exists.
pub const FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(1);

/// What is playing, read at most once a second.
pub fn now(playing: &crate::state::Fresh<Option<NowPlaying>>) -> Option<NowPlaying> {
    playing.get(platform::now_playing)
}

/// Throws the reading away, so the next one is taken fresh.
///
/// Called after pressing play, pause or next. Without it the row would show
/// what was playing a moment ago for up to a second, which is exactly the
/// moment somebody is looking at the row they just pressed.
pub fn forget(playing: &crate::state::Fresh<Option<NowPlaying>>) {
    playing.forget();
}

#[cfg(windows)]
mod platform {
    use std::collections::HashMap;

    use super::{
        clean_app_name, cover::Covers, is_webview_host, match_process_for_source, observed,
        pick_subtitle, pick_title, pick_webview_host, player_for, resolve_webview_ancestors,
        title_for, walk_webview_host, NowPlaying, Track,
    };
    use windows::core::{Interface, BOOL, PWSTR};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, MMDeviceEnumerator,
    };
    use windows::Win32::System::Com::CLSCTX_ALL;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };

    /// The most bytes a cover may be; one past it is drawn without.
    const MOST_COVER: u64 = 12 * 1024 * 1024;

    #[derive(Debug, Default)]
    struct ResolvedApp {
        app_name: String,
        exe_path: Option<String>,
        window_title: Option<String>,
    }

    /// Snapshot of running processes as `(pid, parent_pid, exe_filename)`.
    fn snapshot_processes() -> Vec<(u32, u32, String)> {
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is closed on every exit path and `dwSize` is initialized.
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    out.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snapshot);
        }
        out
    }

    /// Visible top-level windows with non-empty titles, in Z-order (topmost first).
    fn visible_windows() -> Vec<(u32, String)> {
        unsafe extern "system" fn visit(hwnd: HWND, into: LPARAM) -> BOOL {
            // SAFETY: `into` points to `found` on the stack, alive for the synchronous walk.
            let found = unsafe { &mut *(into.0 as *mut Vec<(u32, String)>) };
            if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                let mut buf = [0u16; 256];
                let len = unsafe { GetWindowTextW(hwnd, &mut buf) }.max(0) as usize;
                if len > 0 {
                    let mut pid = 0u32;
                    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                    if pid != 0 {
                        found.push((pid, String::from_utf16_lossy(&buf[..len])));
                    }
                }
            }
            true.into()
        }

        let mut found: Vec<(u32, String)> = Vec::new();
        // SAFETY: `found` outlives the synchronous `EnumWindows` walk.
        unsafe {
            let _ = EnumWindows(Some(visit), LPARAM(&mut found as *mut _ as isize));
        }
        found
    }

    /// Full executable path of a running process, or `None` if inaccessible/exited.
    fn process_exe_path(pid: u32) -> Option<String> {
        // SAFETY: handle is closed on every exit path and `buffer` is sized before the call.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buffer = [0u16; 1024];
            let mut size = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buffer.as_mut_ptr()),
                &mut size,
            )
            .is_ok();
            let _ = CloseHandle(handle);
            ok.then(|| String::from_utf16_lossy(&buffer[..size as usize]))
        }
    }

    /// Process IDs owning active WASAPI render audio sessions on the default output.
    fn active_render_audio_pids() -> Vec<u32> {
        // SAFETY: called from `track` where COM MTA is active; all COM interfaces release on Drop.
        unsafe {
            let Ok(enumerator) = crate::com::create::<IMMDeviceEnumerator>(
                &MMDeviceEnumerator,
                CLSCTX_ALL,
            ) else {
                return Vec::new();
            };
            let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
                return Vec::new();
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                return Vec::new();
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                return Vec::new();
            };
            let Ok(count) = sessions.GetCount() else {
                return Vec::new();
            };
            let mut pids = Vec::new();
            for i in 0..count {
                let Ok(control) = sessions.GetSession(i) else {
                    continue;
                };
                let Ok(control) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if control.GetState() != Ok(AudioSessionStateActive) {
                    continue;
                }
                if let Ok(pid) = control.GetProcessId() {
                    if pid != 0 && !pids.contains(&pid) {
                        pids.push(pid);
                    }
                }
            }
            pids
        }
    }

    /// Resolves an SMTC `SourceAppUserModelId` to a friendly app name, running executable path
    /// (for native app icon extraction), and optional visible top-level window title.
    fn resolve_source_app(aumid: &str, track_title: &str, need_window_title: bool) -> ResolvedApp {
        // SAFETY: `GetCurrentProcessId` is always safe.
        let self_pid = unsafe { GetCurrentProcessId() };
        let procs = snapshot_processes();

        if is_webview_host(aumid) {
            let ancestors = resolve_webview_ancestors(&procs, self_pid);
            if ancestors.is_empty() {
                return ResolvedApp::default();
            }
            let parents: HashMap<u32, u32> =
                procs.iter().map(|(pid, ppid, _)| (*pid, *ppid)).collect();
            let names: HashMap<u32, String> = procs
                .iter()
                .map(|(pid, _, name)| (*pid, name.clone()))
                .collect();
            let active_audio_ancestors: Vec<u32> = active_render_audio_pids()
                .into_iter()
                .filter_map(|pid| {
                    if ancestors.contains(&pid) {
                        Some(pid)
                    } else {
                        walk_webview_host(pid, &parents, &names, self_pid)
                    }
                })
                .collect();
            let windows = visible_windows();
            let Some((host_pid, window_title)) =
                pick_webview_host(&ancestors, &active_audio_ancestors, &windows, track_title)
            else {
                return ResolvedApp::default();
            };
            let exe_path = process_exe_path(host_pid);
            let app_name = exe_path
                .as_deref()
                .map(clean_app_name)
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    names
                        .get(&host_pid)
                        .map(|n| clean_app_name(n))
                        .filter(|name| !name.is_empty())
                })
                .unwrap_or_default();
            return ResolvedApp {
                app_name,
                exe_path,
                window_title,
            };
        }

        let mut app_name = clean_app_name(aumid);
        let pids = match_process_for_source(aumid, &app_name, &procs, self_pid);
        let exe_path = pids.iter().find_map(|&pid| process_exe_path(pid));
        if app_name.is_empty() {
            if let Some(path) = exe_path.as_deref() {
                app_name = clean_app_name(path);
            }
        }
        let window_title = if need_window_title && !pids.is_empty() {
            visible_windows()
                .into_iter()
                .find(|(pid, _)| pids.contains(pid))
                .map(|(_, title)| title)
        } else {
            None
        };
        ResolvedApp {
            app_name,
            exe_path,
            window_title,
        }
    }

    /// The session Windows says is the current one.
    ///
    /// **Which one that is, is Windows' decision and deliberately not ours.**
    /// A machine playing music and a video at once has two sessions, and the
    /// current one is the one the system would send a media key to: the most
    /// recently started or interacted with. So Flashrail's row does what the key on
    /// the keyboard does, which is the only answer that will not surprise
    /// somebody. Picking a different one would mean the launcher and the
    /// keyboard disagreed about what "pause" means.
    fn current() -> Option<Session> {
        Manager::RequestAsync()
            .ok()?
            .join()
            .ok()?
            .GetCurrentSession()
            .ok()
    }

    /// What is playing, or nothing at all.
    ///
    /// Every step answers `None` rather than an error. No session is the
    /// ordinary state of a machine nobody is playing anything on, and a
    /// player that refuses to say what it is playing is a player with nothing
    /// worth drawing a row for.
    pub fn now_playing() -> Option<NowPlaying> {
        if crate::com::winrt("the media controls").is_err() {
            return None;
        }
        let session = current()?;

        let info = session.GetPlaybackInfo().ok()?;
        let status = info.PlaybackStatus().ok()?;

        /*
         * Closed, opened and stopped are not "paused".
         *
         * A player that has been opened and told nothing, or has finished and
         * stopped, publishes a session with no track in it. Drawing a row for
         * one would put "Paused" on screen for something nobody started, and
         * pressing Enter on it would start playing whatever that program
         * happened to have loaded.
         */
        let playing = match status {
            Status::Playing => true,
            Status::Paused => false,
            _ => return None,
        };

        // Reading the properties is a second call across the boundary, and it
        // is the one that can be slow: the player answers it, not Windows.
        let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;

        let can_next = info
            .Controls()
            .and_then(|controls| controls.IsNextEnabled())
            .unwrap_or(false);

        Some(NowPlaying {
            title: properties
                .Title()
                .map(|t| t.to_string())
                .unwrap_or_default(),
            artist: properties
                .Artist()
                .map(|a| a.to_string())
                .unwrap_or_default(),
            source: session
                .SourceAppUserModelId()
                .map(|id| id.to_string())
                .unwrap_or_default(),
            playing,
            can_next,
        })
    }

    /// Every byte of the picture `named` stands for.
    fn bytes_of(named: &IRandomAccessStreamReference) -> Option<Vec<u8>> {
        let stream = named.OpenReadAsync().ok()?.join().ok()?;
        let size = stream.Size().ok().filter(|size| *size <= MOST_COVER)?;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
        let loaded = reader.LoadAsync(size as u32).ok()?.join().ok()?;
        let mut bytes = vec![0; loaded as usize];
        reader.ReadBytes(&mut bytes).ok()?;
        Some(bytes)
    }

    /// What is playing, with its cover and how far it has got.
    ///
    /// Between two tracks a player reports neither playing nor paused but changing; that is
    /// still the track on its way, so it reads as playing.
    pub fn track(covers: &Covers) -> Option<Track> {
        if crate::com::winrt("the media controls").is_err() {
            return None;
        }
        let session = current()?;
        let info = session.GetPlaybackInfo().ok()?;
        let playing = match info.PlaybackStatus().ok()? {
            Status::Playing | Status::Changing => true,
            Status::Paused => false,
            _ => return None,
        };
        let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let controls = info.Controls().ok();
        let can = |ask: fn(
            &windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackControls,
        ) -> windows::core::Result<bool>| {
            controls.as_ref().and_then(|c| ask(c).ok()).unwrap_or(false)
        };
        let named = NowPlaying {
            title: properties.Title().map(|t| t.to_string()).unwrap_or_default(),
            artist: properties.Artist().map(|a| a.to_string()).unwrap_or_default(),
            source: session
                .SourceAppUserModelId()
                .map(|id| id.to_string())
                .unwrap_or_default(),
            playing,
            can_next: can(|c| c.IsNextEnabled()),
        };
        let album = properties
            .AlbumTitle()
            .map(|a| a.to_string())
            .unwrap_or_default();
        let subtitle = properties
            .Subtitle()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let resolved = resolve_source_app(
            &named.source,
            &named.title,
            named.artist.trim().is_empty() || named.title.trim().is_empty(),
        );
        let app_icon = resolved.exe_path.as_deref().and_then(|path| {
            covers.app_icon(path, || crate::icons::extract_icon_png(path))
        });
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |since| since.as_millis() as f64);
        let seconds = |span: windows::core::Result<windows::Foundation::TimeSpan>| {
            span.map_or(0.0, |span| span.Duration as f64 / 10_000_000.0)
        };
        let timeline = session.GetTimelineProperties().ok();
        let (start, end, at, said) = timeline.map_or((0.0, 0.0, 0.0, 0), |line| {
            (
                seconds(line.StartTime()),
                seconds(line.EndTime()),
                seconds(line.Position()),
                line.LastUpdatedTime().map_or(0, |time| time.UniversalTime),
            )
        });
        let key = format!(
            "{}\n{}\n{}\n{}",
            named.source, resolved.app_name, named.title, named.artist
        );
        let cover = covers.of(&key, std::time::Instant::now(), || {
            bytes_of(&properties.Thumbnail().ok()?)
        });
        let title = pick_title(
            &named.title,
            resolved.window_title.as_deref(),
            &resolved.app_name,
            &title_for(&named),
        );
        let artist = pick_subtitle(
            &title,
            &named.artist,
            &album,
            &subtitle,
            resolved.window_title.as_deref(),
            &resolved.app_name,
            &player_for(&named),
        );
        Some(Track {
            title,
            artist,
            app_name: resolved.app_name,
            playing,
            can_next: named.can_next,
            can_previous: can(|c| c.IsPreviousEnabled()),
            position: (at - start).max(0.0),
            observed_at: observed(said, now),
            rate: info
                .PlaybackRate()
                .and_then(|rate| rate.Value())
                .ok()
                .filter(|rate| *rate > 0.0)
                .unwrap_or(1.0),
            duration: Some(end - start).filter(|length| *length > 0.0),
            cover,
            app_icon,
        })
    }

    /// Plays what is paused, or pauses what is playing.
    ///
    /// Reads the state and then asks for the opposite explicitly rather than
    /// calling `TryTogglePlayPauseAsync`, for one reason: the toggle does not
    /// say which way it went, so nothing could report what happened without
    /// reading again and racing the player's own update. Asking for a
    /// direction means the answer is known before the call returns.
    pub fn play_pause() -> Result<bool, String> {
        crate::com::winrt("the media controls")?;
        let session = current().ok_or_else(|| "nothing is playing".to_string())?;

        let playing = session
            .GetPlaybackInfo()
            .and_then(|info| info.PlaybackStatus())
            .map(|status| status == Status::Playing)
            .map_err(|err| format!("could not read what is playing: {err}"))?;

        let asked = if playing {
            session.TryPauseAsync()
        } else {
            session.TryPlayAsync()
        }
        .and_then(|task| task.join())
        .map_err(|err| format!("the player refused: {err}"))?;

        // The player answered "no". Spotify does this for a track it is still
        // buffering, and a browser does it for a tab that has been closed
        // since the row was drawn.
        if !asked {
            return Err(format!(
                "the player would not {}",
                if playing { "pause" } else { "play" }
            ));
        }

        Ok(!playing)
    }

    /// Moves to the next track.
    pub fn next() -> Result<(), String> {
        crate::com::winrt("the media controls")?;
        let session = current().ok_or_else(|| "nothing is playing".to_string())?;

        let moved = session
            .TrySkipNextAsync()
            .and_then(|task| task.join())
            .map_err(|err| format!("the player refused: {err}"))?;

        if !moved {
            return Err("there is nothing after this one".to_string());
        }

        Ok(())
    }

    /// Moves to the track before, or to this one's start: the player decides which.
    pub fn previous() -> Result<(), String> {
        crate::com::winrt("the media controls")?;
        let session = current().ok_or_else(|| "nothing is playing".to_string())?;

        let moved = session
            .TrySkipPreviousAsync()
            .and_then(|task| task.join())
            .map_err(|err| format!("the player refused: {err}"))?;

        if !moved {
            return Err("there is nothing before this one".to_string());
        }

        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{cover::Covers, NowPlaying, Track};

    pub fn track(_: &Covers) -> Option<Track> {
        None
    }

    pub fn previous() -> Result<(), String> {
        Err("media controls need Windows".to_string())
    }

    pub fn now_playing() -> Option<NowPlaying> {
        None
    }

    pub fn play_pause() -> Result<bool, String> {
        Err("media controls need Windows".to_string())
    }

    pub fn next() -> Result<(), String> {
        Err("media controls need Windows".to_string())
    }
}

pub use platform::{next, play_pause, previous};

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn track(title: &str, artist: &str, playing: bool) -> NowPlaying {
        NowPlaying {
            title: title.to_string(),
            artist: artist.to_string(),
            source: "Spotify.exe".to_string(),
            playing,
            can_next: true,
        }
    }

    #[test]
    fn a_playing_track_moves_on_and_a_paused_one_waits() {
        let song = Track {
            playing: true,
            position: 60.0,
            observed_at: 10_000.0,
            rate: 1.0,
            duration: Some(90.0),
            ..Track::default()
        };
        assert_eq!(song.position_at(15_000.0), 65.0);
        assert_eq!(song.position_at(99_000.0), 90.0, "never past its end");
        assert_eq!(song.position_at(5_000.0), 60.0, "nor back");
        let paused = song.toggled(15_000.0);
        assert!(!paused.playing);
        assert_eq!(paused.position_at(50_000.0), 65.0);
        let live = Track {
            rate: 2.0,
            duration: None,
            ..song
        };
        assert_eq!(live.position_at(20_000.0), 80.0, "twice as fast, with no end");
    }

    #[test]
    fn a_position_read_at_no_real_time_was_read_now() {
        let now = 1_765_500_000_000.0;
        let universal = |ms: f64| (ms * 10_000.0) as i64 + 116_444_736_000_000_000;
        assert_eq!(observed(universal(now - 5_000.0), now), now - 5_000.0);
        assert_eq!(observed(0, now), now, "a player that never set it");
        assert_eq!(observed(universal(now + 9_000.0), now), now, "or set one to come");
    }

    #[test]
    fn a_reading_while_one_waits_is_refused_rather_than_queued() {
        let widget = Widget::default();
        let _waiting = widget.reading.lock().unwrap();
        assert!(widget.read().is_err());
    }

    /// The item's whole "done when", as a test.
    ///
    /// Every one of these is a query somebody types at a launcher in the
    /// ordinary course of using it. Not one of them may reach Windows.
    #[test]
    fn a_query_that_is_not_asking_never_takes_a_reading() {
        let taken = Cell::new(0);

        let read = || {
            taken.set(taken.get() + 1);
            Some(track("Anything", "Anyone", true))
        };

        for query in [
            "",
            "   ",
            "chrome",
            "p",
            "pl",
            "pla",
            "playnite",
            "player",
            "play store",
            "media player",
            "pauses",
            "next.js",
            "skip forward",
            "spotify",
            "2+2",
            "sha256 hello",
        ] {
            assert_eq!(
                matched(query, read),
                None,
                "{query:?} produced a row when it is not asking for one"
            );
        }

        assert_eq!(
            taken.get(),
            0,
            "the machine was read {} time(s) for queries that asked nothing",
            taken.get()
        );
    }

    #[test]
    fn the_words_that_ask_take_exactly_one_reading_each() {
        for query in ASKED_BY {
            let taken = Cell::new(0);

            let read = || {
                taken.set(taken.get() + 1);
                Some(track("Weightless", "Marconi Union", true))
            };

            assert!(
                matched(query, read).is_some(),
                "{query:?} is in the list that asks and produced no row"
            );
            assert_eq!(
                taken.get(),
                1,
                "{query:?} read the machine {} times",
                taken.get()
            );
        }
    }

    /// Case and stray whitespace are still somebody asking.
    #[test]
    fn asking_is_not_a_matter_of_typing_it_neatly() {
        assert!(asked("  Pause  "));
        assert!(asked("NEXT"));
        assert!(asked("Now  Playing"));
    }

    /// A machine with nothing playing draws no row, and that is not an error.
    #[test]
    fn nothing_playing_is_no_row_rather_than_an_empty_one() {
        assert_eq!(matched("pause", || None), None);
    }

    #[test]
    fn a_row_says_which_way_it_is_before_it_says_who_by() {
        assert_eq!(
            subtitle_for(&track("Weightless", "Marconi Union", true)),
            "Playing · Marconi Union"
        );
        assert_eq!(
            subtitle_for(&track("Weightless", "Marconi Union", false)),
            "Paused · Marconi Union"
        );
    }

    /// A video in a browser tab has no artist and often no title.
    #[test]
    fn a_track_with_nothing_said_about_it_still_reads() {
        let mut bare = track("", "", true);
        assert_eq!(subtitle_for(&bare), "Playing");
        assert_eq!(title_for(&bare), "Spotify");

        bare.source = "AppleInc.AppleMusicWin_nzyj5cx40ttqa!App".to_string();
        assert_eq!(title_for(&bare), "Now Playing");
    }

    #[test]
    fn the_track_is_the_title_when_there_is_one() {
        assert_eq!(
            title_for(&track("Weightless", "Marconi Union", true)),
            "Weightless"
        );
    }

    #[test]
    fn webview_host_is_detected_and_never_shown_as_an_app_name() {
        assert!(is_webview_host("msedgewebview2.exe"));
        assert!(is_webview_host("MSEdgeWebView2.EXE"));
        assert!(is_webview_host(
            r"C:\Program Files (x86)\Microsoft\EdgeWebView\msedgewebview2.exe"
        ));
        assert!(!is_webview_host("StreamNook.exe"));
        assert!(!is_webview_host("msedge.exe"));

        assert_eq!(clean_app_name("msedgewebview2.exe"), "");
        assert_eq!(clean_app_name(r"C:\Apps\StreamNook\StreamNook.exe"), "StreamNook");
        assert_eq!(clean_app_name("Spotify.exe"), "Spotify");
        assert_eq!(clean_app_name("chrome.exe"), "Chrome");
        assert_eq!(
            clean_app_name("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App"),
            "Apple Music"
        );
    }

    #[test]
    fn webview_process_tree_unwraps_to_real_host_app() {
        let procs = vec![
            (100, 1, "explorer.exe".to_string()),
            (200, 100, "StreamNook.exe".to_string()),
            (201, 200, "msedgewebview2.exe".to_string()),
            (202, 201, "msedgewebview2.exe".to_string()),
            (300, 100, "OtherHost.exe".to_string()),
            (301, 300, "msedgewebview2.exe".to_string()),
            (400, 100, "flashrail.exe".to_string()),
            (401, 400, "msedgewebview2.exe".to_string()),
        ];
        let ancestors = resolve_webview_ancestors(&procs, 400);
        assert_eq!(ancestors, vec![200, 300], "skips self and deduplicates hosts");

        let windows = vec![
            (300, "Inbox - OtherHost".to_string()),
            (200, "shroud - StreamNook".to_string()),
        ];
        // Title match beats Z-order.
        assert_eq!(
            pick_webview_host(&ancestors, &[], &windows, "shroud"),
            Some((200, Some("shroud - StreamNook".to_string())))
        );
        // Active audio ancestor beats Z-order when title does not match.
        assert_eq!(
            pick_webview_host(&ancestors, &[200], &windows, "VALORANT"),
            Some((200, Some("shroud - StreamNook".to_string())))
        );
        // Falls back to topmost visible host window when neither title nor audio distinguishes.
        assert_eq!(
            pick_webview_host(&ancestors, &[], &windows, "Unrelated"),
            Some((300, Some("Inbox - OtherHost".to_string())))
        );
    }

    #[test]
    fn subtitle_and_title_fall_back_through_album_subtitle_window_and_app_name() {
        assert_eq!(
            pick_subtitle("Track", "Artist", "Album", "Sub", None, "Spotify", "Spotify"),
            "Artist"
        );
        assert_eq!(
            pick_subtitle("Track", "", "Midnight Album", "Sub", None, "Spotify", "Spotify"),
            "Midnight Album"
        );
        assert_eq!(
            pick_subtitle("Track", "", "Track", "Live Session", None, "Spotify", "Spotify"),
            "Live Session",
            "album equal to title is skipped for distinct subtitle"
        );
        assert_eq!(
            pick_subtitle(
                "Playing VALORANT",
                "",
                "",
                "",
                Some("shroud - StreamNook"),
                "StreamNook",
                "msedgewebview2"
            ),
            "shroud"
        );
        assert_eq!(
            pick_subtitle(
                "shroud",
                "",
                "",
                "",
                Some("shroud - StreamNook"),
                "StreamNook",
                "msedgewebview2"
            ),
            "StreamNook",
            "avoids repeating the title when window detail matches title"
        );
        assert_eq!(
            pick_subtitle("Untitled", "", "", "", None, "", "msedgewebview2"),
            "Media",
            "never surfaces raw msedgewebview2"
        );
        assert_eq!(
            pick_title("", Some("shroud - StreamNook"), "StreamNook", "msedgewebview2"),
            "shroud"
        );
    }
}
