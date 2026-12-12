//! Driving a loaded extension command.

use serde_json::Value;

use crate::core::Core;
use crate::host::running_host;

/*
 * `load_extension` used to live here and has been removed.
 *
 * Nothing called it. The window opens an extension by running the command's
 * action, which is `actions::RunExtensionCommand`, and that is the path with
 * the manifest, the preferences, the required-preference check, the assets
 * folder, the support folder and the declared arguments on it. This one had a
 * bare entrypoint and a capability list, so anything wired to it would have
 * started every extension as though the user had cleared every setting.
 *
 * It also held the only measurement of what an extension costs to open, on a
 * path nobody took, which is why the answer to "which extension is slow" was
 * a shrug with a `Timings` field behind it. The measurement is on the real
 * path now.
 */

/// Fires a callback in a running command.
///
/// Deliberately does not start the host: a handler belongs to a session, and
/// with no host there is no session for it to belong to.
pub async fn activate_handler(
    core: &'static Core,
    session: String,
    handler: String,
    args: Option<Value>,
) -> Result<Value, String> {
    let host = running_host(&core.host)
        .await
        .ok_or_else(|| format!("no such session: {session}"))?;

    host.activate_handler(&session, &handler, args.unwrap_or(Value::Array(vec![])))
        .await
        .map_err(|e| e.to_string())
}

/// Lets the session `session` ask for permissions for a while, as an action run in it would:
/// somebody pressed its card and is waiting on it.
pub async fn widget_answering(core: &'static Core, session: String) {
    if let Some(host) = running_host(&core.host).await {
        host.answer_for(&session);
    }
}

/// A picture out of a running extension's own `assets`, as a data URI.
///
/// A view writes `icon: "files.png"` and means the file beside its code. The
/// window cannot open that file and does not know where the extension lives,
/// so it names the session and the picture, and this finds the extension
/// behind the session, refuses a name that climbs out of `assets`, and reads
/// the picture the way command icons are read at install. `None` for a name
/// that is not a picture Flashrail can read, which the window letters as before.
pub async fn extension_asset(
    core: &'static Core,
    session: String,
    name: String,
) -> Result<Option<String>, String> {
    let host = running_host(&core.host)
        .await
        .ok_or_else(|| format!("no such session: {session}"))?;
    let extension = host
        .extension_of(&session)
        .ok_or_else(|| format!("no such session: {session}"))?;

    let home = crate::store::extensions_home(&crate::state::data_dir(core));
    let Some(path) = crate::extension_install::asset_path(&home, &extension, &name) else {
        return Ok(None);
    };

    // A file read, off the async runtime's threads.
    let path = path.to_string_lossy().replace('\\', "/");
    tokio::task::spawn_blocking(move || crate::icons::image_file(&path))
        .await
        .map_err(|err| err.to_string())
}

/// Raw bytes and lowercase file extension for an asset inside a running extension's `assets/`.
pub async fn extension_asset_raw(
    core: &'static Core,
    session: String,
    name: String,
) -> Result<Option<(Vec<u8>, String)>, String> {
    let host = running_host(&core.host)
        .await
        .ok_or_else(|| format!("no such session: {session}"))?;
    let extension = host
        .extension_of(&session)
        .ok_or_else(|| format!("no such session: {session}"))?;

    let home = crate::store::extensions_home(&crate::state::data_dir(core));
    let Some(path) = crate::extension_install::asset_path(&home, &extension, &name) else {
        return Ok(None);
    };
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    tokio::task::spawn_blocking(move || {
        const MAX_ASSET_BYTES: u64 = 4 * 1024 * 1024;
        let meta = std::fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_ASSET_BYTES {
            return None;
        }
        std::fs::read(&path).ok().map(|b| (b, ext))
    })
    .await
    .map_err(|err| err.to_string())
}

/// Tears down a running command.
///
/// Also does not start the host. The window unloads on its way back to the
/// root list, and after an idle shutdown that would otherwise respawn Node
/// purely to be told the session it is closing no longer exists.
pub async fn unload_extension(core: &'static Core, session: String) -> Result<bool, String> {
    let Some(host) = running_host(&core.host).await else {
        return Ok(false);
    };

    host.unload(&session).await.map_err(|e| e.to_string())
}

/// Installs an extension from a folder on this machine.
///
/// Everything about how is in [`crate::extension_install`]; this is the
/// transport and nothing else. It is `async` because bundling is a subprocess
/// per command and a large extension is long enough to be worth not holding
/// the window still for.
#[cfg(windows)]
pub async fn install_extension(
    core: &'static Core,
    folder: String,
) -> Result<crate::extension_install::Installed, String> {
    let source = std::path::PathBuf::from(folder);

    // Off the runtime's workers: esbuild is a subprocess and the index is a file.
    tokio::task::spawn_blocking(move || {
        let origin = crate::store::Origin::folder(&source, crate::state::now_seconds());
        crate::extension_install::install(core, &source, &origin)
    })
    .await
    .map_err(|err| format!("the install did not finish: {err}"))?
}

/// What one extension has cost, and what it is costing.
///
/// Openings are per extension because that is what somebody installs and
/// removes. What is running is per command, because an extension is not one
/// program: "this one is using 47 MB" is half an answer when only one of its
/// four commands is the reason.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionCost {
    pub extension: String,
    /// Milliseconds to first screen, averaged, when Flashrail had to start Node.
    pub cold_ms: Option<u64>,
    pub cold_opens: u64,
    /// The same, when it did not.
    pub warm_ms: Option<u64>,
    pub warm_opens: u64,
    /// The most one of its commands was holding when it was closed, in bytes.
    ///
    /// The figure that makes this a comparison. A launcher has one command
    /// loaded at a time, so what is running is one number, and somebody
    /// hunting for the expensive extension has closed the other three by the
    /// time they come to look.
    pub held_bytes: Option<u64>,
    /// Its commands that are loaded right now, with what each holds.
    pub running: Vec<crate::exthost::Running>,
}

/// What each extension has cost to open, and what its commands hold now.
///
/// **Nothing is started to answer this.** The openings are numbers Flashrail
/// already wrote down as they happened, and the live half is asked only of a
/// host that is already up, so opening this panel on a machine that has not
/// run an extension today costs a lock and an empty list rather than a Node
/// process.
///
/// Openings are measured for as long as Flashrail is running and are not written to
/// disk. Persisting them would mean a write per launch to answer a question
/// nobody asks between runs: somebody working out which of their extensions is
/// the slow one opens them and looks, and the comparison they want is of this
/// machine as it is now rather than of an average taken over a month.
pub async fn extension_resources(core: &'static Core) -> Result<Vec<ExtensionCost>, String> {
    let openings = core.timings.report().extensions;

    let running = match running_host(&core.host).await {
        Some(host) => host.worker_readings().await,
        None => Vec::new(),
    };

    Ok(gather_costs(openings, running))
}

/// Puts the two halves together, in the order the question is asked in.
///
/// A free function so the joining can be tested without a Node process or a
/// window. What it has to get right is the union: an extension that is running
/// but has no opening recorded still gets a row, because a command that
/// crashed before it drew anything never completed an opening and is exactly
/// the one somebody is looking for.
fn gather_costs(
    openings: Vec<crate::timing::Opening>,
    running: Vec<crate::exthost::Running>,
) -> Vec<ExtensionCost> {
    let mut costs: Vec<ExtensionCost> = openings
        .into_iter()
        .map(|opening| ExtensionCost {
            cold_ms: opening.cold.as_ref().map(|it| it.average_us() / 1_000),
            cold_opens: opening.cold.as_ref().map(|it| it.count).unwrap_or(0),
            warm_ms: opening.warm.as_ref().map(|it| it.average_us() / 1_000),
            warm_opens: opening.warm.as_ref().map(|it| it.count).unwrap_or(0),
            held_bytes: opening.held_bytes,
            running: Vec::new(),
            extension: opening.name,
        })
        .collect();

    for one in running {
        match costs.iter_mut().find(|it| it.extension == one.extension) {
            Some(cost) => cost.running.push(one),
            None => costs.push(ExtensionCost {
                extension: one.extension.clone(),
                cold_ms: None,
                cold_opens: 0,
                warm_ms: None,
                warm_opens: 0,
                held_bytes: None,
                running: vec![one],
            }),
        }
    }

    costs
}

/// One permission, and how it reads to somebody deciding about it.
///
/// The words come from `permission::plainly` rather than from a table in the
/// settings window, so the screen that lists a permission and the card that
/// asked for it cannot describe the same thing differently.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Permission {
    pub capability: crate::action::Capability,
    pub plainly: &'static str,
}

/// What one extension has been allowed to reach.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GrantedTo {
    pub extension: String,
    pub permissions: Vec<Permission>,
}

/// What every extension has been allowed to reach.
///
/// The screen this feeds is the one the audit said nobody in this category
/// has: not a list of what is installed, but of what each one can touch.
pub fn extension_grants(core: &'static Core) -> Vec<GrantedTo> {
    core.grants
        .everything()
        .into_iter()
        .map(|(extension, held)| GrantedTo {
            extension,
            permissions: held
                .into_iter()
                .map(|capability| Permission {
                    capability,
                    plainly: crate::exthost::permission::plainly(&capability),
                })
                .collect(),
        })
        .collect()
}

/// Takes one permission back.
///
/// The extension is asked again the next time it tries, rather than being
/// refused from then on: revoking is "ask me about this again", not "never".
pub fn revoke_extension_grant(
    core: &'static Core,
    extension: String,
    capability: crate::action::Capability,
) {
    core.grants.revoke(core, &extension, &capability);
}

/**
The file picker behind `Form.FilePicker`, which is Windows' own.

## Why this is in Rust and not three lines of `@tauri-apps/plugin-dialog`

The launcher window is not on `capabilities/file-picker.json`. Two windows are,
`ask` and `settings`, and the main one is deliberately not: a window that can
open a dialog is a window that can be talked into opening one, and the main
window is the one an extension draws into. So the frontend cannot call the
plugin here even if somebody wanted it to, and this is the door instead.

## What it hands back, and what it does not

**Paths, and only the paths the dialog returned.** Nothing here reads a file,
lists a folder or asks for so much as a size, and `verify:source` refuses this
function if it grows a filesystem call. That is the whole of the answer to
"could an extension use a picker to look inside a folder nobody granted it":
picking a folder yields the folder's own path, its contents are not looked at,
and reading anything at that path afterwards is `fs` inside the worker, which
`patch-require.ts` refuses without `fileRead` exactly as it did before.

## Why no permission is charged for opening it

Every other door into somebody's disk is charged for because the extension
chooses what it touches. This one it does not: Windows draws the dialog, the
person reads a real file name in it and presses Open, and what comes back is
that one answer. Charging `fileRead` to draw the field would also be a promise
Flashrail does not keep, because the grant would let the extension read the whole
disk while the field only ever produces what was chosen.

The session is checked, though, and looked up rather than believed. An id that
does not belong to a running command opens nothing, so this is not a way for
anything else in the window to make dialogs appear.

## Why the launcher is put away first

An owned picker over the launcher disables it, and a click away then leaves a
launcher nobody can type into in front of a picker hidden behind other windows.
So the launcher goes away first and the picker is Windows' own, unowned, in the
taskbar and in Alt+Tab (`pickers`). Once it answers, the launcher comes back to
the form while its command still runs; the form's view is kept meanwhile.
*/
pub async fn pick_files(
    core: &'static Core,
    session: String,
    directories: bool,
    multiple: bool,
) -> Result<Vec<String>, String> {
    use crate::presenter::DialogRequest;

    if crate::host::extension_of(&core.host, &session).await.is_none() {
        return Err("that picker does not belong to a running extension".to_string());
    }

    let request = if directories {
        DialogRequest::PickFolders {
            title: "Choose a folder".to_string(),
            multiple,
        }
    } else {
        DialogRequest::PickFiles {
            title: "Choose a file".to_string(),
            filters: Vec::new(),
            multiple,
        }
    };
    let chosen = crate::pickers::pick(core, request, crate::pickers::Back::ToView(session))
        .await
        .paths();

    // Nothing chosen is an empty list rather than an error. Somebody opened the
    // dialog and changed their mind, which is an ordinary thing to do, and a
    // form field that reported it as a failure would be a form that says
    // something went wrong every time somebody looks and decides not to.
    Ok(chosen
        .into_iter()
        .map(|one| one.to_string_lossy().into_owned())
        .collect())
}

#[cfg(test)]
mod what_they_cost {
    use super::gather_costs;
    use crate::exthost::Running;
    use crate::timing::{Cost, Opening};

    fn opened(name: &str, warm_us: u64) -> Opening {
        Opening {
            name: name.to_string(),
            cold: None,
            warm: Some(Cost {
                name: name.to_string(),
                count: 1,
                total_us: warm_us,
                slowest_us: warm_us,
            }),
            held_bytes: None,
        }
    }

    fn running(extension: &str, command: &str) -> Running {
        Running {
            session: format!("{extension}/{command}"),
            extension: extension.to_string(),
            command: command.to_string(),
            heap_bytes: Some(63 * 1024 * 1024),
            heap_limit_bytes: 512 * 1024 * 1024,
            core_percent: 10.0,
            answering: true,
        }
    }

    /// A reading lands on the extension it belongs to.
    ///
    /// The whole panel is one comparison, so an extension wearing another's
    /// memory reading would be worse than no reading at all: it names the
    /// wrong culprit with a number beside it.
    #[test]
    fn a_reading_goes_to_the_extension_it_came_from() {
        let costs = gather_costs(
            vec![opened("emoji", 78_000), opened("uuid-generator", 48_000)],
            vec![running("emoji", "Search Emoji")],
        );

        let emoji = costs
            .iter()
            .find(|it| it.extension == "emoji")
            .expect("emoji");
        let uuid = costs
            .iter()
            .find(|it| it.extension == "uuid-generator")
            .expect("uuid-generator");

        assert_eq!(emoji.running.len(), 1);
        assert_eq!(emoji.running[0].command, "Search Emoji");
        assert!(
            uuid.running.is_empty(),
            "a reading was hung on an extension it did not come from"
        );
    }

    /// An extension running with no opening recorded still gets a row.
    ///
    /// This is not a corner case, it is the interesting one. An opening is
    /// completed by the extension drawing, so a command that is stuck before
    /// its first render has no opening at all, and dropping it would hide the
    /// exact thing somebody opened this panel to find.
    #[test]
    fn a_command_that_never_drew_is_still_reported() {
        let mut stuck = running("stuck", "Never Draws");
        stuck.answering = false;
        stuck.heap_bytes = None;
        stuck.core_percent = 99.4;

        let costs = gather_costs(Vec::new(), vec![stuck]);

        assert_eq!(costs.len(), 1, "a running command with no opening vanished");
        assert_eq!(costs[0].extension, "stuck");
        assert!(costs[0].warm_ms.is_none(), "an opening was invented for it");
        assert!(!costs[0].running[0].answering);
    }

    /// Two commands of one extension are two lines under one name.
    #[test]
    fn every_running_command_of_one_extension_is_kept() {
        let costs = gather_costs(
            vec![opened("emoji", 78_000)],
            vec![running("emoji", "Search Emoji"), running("emoji", "Recent")],
        );

        assert_eq!(costs.len(), 1);
        assert_eq!(costs[0].running.len(), 2);
    }

    /// Microseconds become milliseconds once, here, rather than in the window.
    #[test]
    fn the_window_is_handed_milliseconds() {
        let costs = gather_costs(vec![opened("emoji", 78_400)], Vec::new());

        assert_eq!(costs[0].warm_ms, Some(78));
        assert_eq!(costs[0].warm_opens, 1);
        assert_eq!(costs[0].cold_ms, None);
    }
}

/// What a command's fields were left set to last time.
///
/// Raycast's `storeValue`: a dropdown or a form field marked with it opens on
/// what somebody last chose rather than on what its author defaulted to. The
/// window asks for these when a command starts and applies them itself, which
/// is where they have to be applied: it is what holds a dropdown's selection
/// and a form's values, and an extension is never told anything but the answer.
///
/// Empty for a command nobody has used, which is the same shape as one whose
/// fields are all fresh, and the window treats both the same way.
pub fn extension_stored_fields(
    core: &'static Core,
    extension: String,
    command: String,
) -> serde_json::Map<String, Value> {
    core.host.storage.fields_for(&extension, &command)
}

/// Remembers what a field was set to, for the next time the command runs.
///
/// Failures are reported and not returned. The caller is somebody choosing a
/// feed from a dropdown, the choice has already been made and acted on, and
/// there is nothing they could do with "the launcher could not write that
/// down" except see an error about something that worked.
pub async fn remember_extension_field_async(
    core: &'static Core,
    extension: String,
    command: String,
    id: String,
    value: Value,
) {
    let _ = tokio::task::spawn_blocking(move || {
        remember_extension_field(core, extension, command, id, value);
    })
    .await;
}

pub fn remember_extension_field(
    core: &'static Core,
    extension: String,
    command: String,
    id: String,
    value: Value,
) {
    let key = crate::exthost::storage::field_key(&extension, &command, &id);

    if let Err(err) = core
        .host
        .storage
        .set(crate::exthost::storage::FIELDS, &key, &value)
    {
        crate::say!("could not remember {key}: {err}");
    }
}

const MAX_REMOTE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_REMOTE_IMAGE_DIM: u32 = 4096;
const MAX_REMOTE_IMAGE_PIXELS: u64 = 16_777_216;
const MAX_REMOTE_WEBP_PIXELS: u64 = 8_388_608;
const MAX_REMOTE_DECODE_ALLOC_BYTES: u64 = 72 * 1024 * 1024;
const MAX_NORMALIZED_BYTES: usize = 4 * 1024 * 1024;
const MAX_NORMALIZED_DIM: u32 = 2048;
const MAX_NORMALIZED_PIXELS: u64 = 4_194_304;
const MAX_REMOTE_REDIRECTS: usize = 3;
const REMOTE_IMAGE_TOTAL_TIMEOUT_SECS: u64 = 12;
const REMOTE_IMAGE_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;
const REMOTE_IMAGE_CACHE_MAX_ENTRIES: usize = 160;

struct RemoteImageCacheInner {
    entries: std::collections::HashMap<String, (Vec<u8>, String)>,
    order: std::collections::VecDeque<String>,
    total_bytes: usize,
}

pub struct RemoteImageCache {
    inner: std::sync::Mutex<RemoteImageCacheInner>,
    live_bytes: std::sync::atomic::AtomicUsize,
}

impl RemoteImageCache {
    pub fn new() -> Self {
        Self {
            inner: std::sync::Mutex::new(RemoteImageCacheInner {
                entries: std::collections::HashMap::new(),
                order: std::collections::VecDeque::new(),
                total_bytes: 0,
            }),
            live_bytes: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn bytes(&self) -> usize {
        self.live_bytes.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn get(&self, url: &str) -> Option<(Vec<u8>, String)> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let found = g.entries.get(url).cloned();
        if found.is_some() {
            if let Some(pos) = g.order.iter().position(|k| k == url) {
                g.order.remove(pos);
            }
            g.order.push_back(url.to_string());
        }
        found
    }

    pub fn insert(&self, url: String, bytes: Vec<u8>, ext: String) {
        let entry_bytes = bytes.len() + ext.len() + url.len();
        if entry_bytes > REMOTE_IMAGE_CACHE_MAX_BYTES / 2 {
            return;
        }
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((old_b, old_e)) = g.entries.remove(&url) {
            g.total_bytes = g
                .total_bytes
                .saturating_sub(old_b.len() + old_e.len() + url.len());
            if let Some(pos) = g.order.iter().position(|k| k == &url) {
                g.order.remove(pos);
            }
        }
        while (g.total_bytes + entry_bytes > REMOTE_IMAGE_CACHE_MAX_BYTES
            || g.entries.len() >= REMOTE_IMAGE_CACHE_MAX_ENTRIES)
            && !g.order.is_empty()
        {
            if let Some(oldest) = g.order.pop_front() {
                if let Some((b, e)) = g.entries.remove(&oldest) {
                    g.total_bytes = g
                        .total_bytes
                        .saturating_sub(b.len() + e.len() + oldest.len());
                }
            }
        }
        g.total_bytes += entry_bytes;
        g.order.push_back(url.clone());
        g.entries.insert(url, (bytes, ext));
        self.live_bytes
            .store(g.total_bytes, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn try_clear(&self) -> Option<usize> {
        let mut g = self.inner.try_lock().ok()?;
        let freed = g.total_bytes;
        g.entries.clear();
        g.order.clear();
        g.total_bytes = 0;
        self.live_bytes
            .store(0, std::sync::atomic::Ordering::Relaxed);
        Some(freed)
    }
}

impl Default for RemoteImageCache {
    fn default() -> Self {
        Self::new()
    }
}

pub fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_broadcast()
                && !v4.is_documentation()
                && !v4.is_unspecified()
                && !v4.is_multicast()
                && !(a == 100 && (64..=127).contains(&b))
                && !(a == 198 && (b == 18 || b == 19))
                && !(a == 192 && b == 0 && c == 0)
                && !(a == 192 && b == 88 && c == 99)
                && a != 0
                && a < 240
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(std::net::IpAddr::V4(v4));
            }
            let [s0, s1, ..] = v6.segments();
            (s0 & 0xe000) == 0x2000
                && !(s0 == 0x2001 && (s1 == 0x0db8 || (s1 & 0xfe00) == 0x0000))
                && s0 != 0x2002
        }
    }
}

pub fn validate_remote_image_url(raw: &str) -> Result<url::Url, String> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed).map_err(|_| "refused: invalid image URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("refused: image URL must use http or https".to_string());
    }
    if !matches!(parsed.port(), None | Some(80 | 443)) {
        return Err("refused: non-standard image port".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("refused: image URL cannot carry credentials".to_string());
    }
    let Some(host) = parsed.host() else {
        return Err("refused: image URL has no host".to_string());
    };
    match host {
        url::Host::Ipv4(v4) => {
            if !is_public_ip(std::net::IpAddr::V4(v4)) {
                return Err("refused: private or loopback image host".to_string());
            }
        }
        url::Host::Ipv6(v6) => {
            if !is_public_ip(std::net::IpAddr::V6(v6)) {
                return Err("refused: private or loopback image host".to_string());
            }
        }
        url::Host::Domain(domain) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if lower.is_empty()
                || lower == "localhost"
                || lower.ends_with(".localhost")
                || lower.ends_with(".local")
                || lower.ends_with(".internal")
            {
                return Err("refused: local image host".to_string());
            }
        }
    }
    Ok(parsed)
}

pub fn detect_image_ext(bytes: &[u8], content_type: Option<&str>) -> Option<&'static str> {
    if let Some(ct) = content_type {
        let mime = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        if mime.starts_with("text/")
            || (mime.starts_with("application/") && mime != "application/octet-stream")
            || mime == "image/svg+xml"
        {
            return None;
        }
    }
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("jpg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return Some("bmp");
    }
    if bytes.len() >= 4 && &bytes[..4] == b"\x00\x00\x01\x00" {
        return Some("ico");
    }
    None
}

pub fn validate_and_normalize_remote_raster(
    bytes: Vec<u8>,
    ext: &'static str,
) -> Option<(Vec<u8>, &'static str)> {
    let fmt = match ext {
        "png" => image::ImageFormat::Png,
        "jpg" => image::ImageFormat::Jpeg,
        "gif" => image::ImageFormat::Gif,
        "webp" => image::ImageFormat::WebP,
        "bmp" => image::ImageFormat::Bmp,
        "ico" => image::ImageFormat::Ico,
        _ => return None,
    };
    let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(&bytes), fmt)
        .into_dimensions()
        .ok()?;
    let pixel_cap = if ext == "webp" {
        MAX_REMOTE_WEBP_PIXELS
    } else {
        MAX_REMOTE_IMAGE_PIXELS
    };
    if w == 0
        || h == 0
        || w > MAX_REMOTE_IMAGE_DIM
        || h > MAX_REMOTE_IMAGE_DIM
        || u64::from(w) * u64::from(h) > pixel_cap
    {
        return None;
    }
    let needs_downscale = w > MAX_NORMALIZED_DIM
        || h > MAX_NORMALIZED_DIM
        || u64::from(w) * u64::from(h) > MAX_NORMALIZED_PIXELS;
    let needs_transcode =
        matches!(ext, "gif" | "webp") || needs_downscale || bytes.len() > MAX_NORMALIZED_BYTES;
    if needs_transcode {
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), fmt);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_REMOTE_IMAGE_DIM);
        limits.max_image_height = Some(MAX_REMOTE_IMAGE_DIM);
        limits.max_alloc = Some(MAX_REMOTE_DECODE_ALLOC_BYTES);
        reader.limits(limits);
        let mut decoded = reader.decode().ok()?;
        if needs_downscale {
            decoded = decoded.thumbnail(MAX_NORMALIZED_DIM, MAX_NORMALIZED_DIM);
        }
        if ext != "jpg" {
            let mut png = std::io::Cursor::new(Vec::new());
            if decoded.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                let out = png.into_inner();
                if !out.is_empty() && out.len() <= MAX_NORMALIZED_BYTES {
                    return Some((out, "png"));
                }
            }
        }
        let mut jpg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(decoded.to_rgb8())
            .write_to(&mut jpg, image::ImageFormat::Jpeg)
            .ok()?;
        let out = jpg.into_inner();
        if out.is_empty() || out.len() > MAX_NORMALIZED_BYTES {
            return None;
        }
        return Some((out, "jpg"));
    }
    Some((bytes, ext))
}

struct PublicDnsResolver;

impl reqwest::dns::Resolve for PublicDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<std::net::SocketAddr> = tokio::time::timeout(
                std::time::Duration::from_secs(4),
                tokio::net::lookup_host((host.as_str(), 0)),
            )
            .await
            .map_err(|_| -> Box<dyn std::error::Error + Send + Sync> {
                "image host lookup timed out".into()
            })?
            .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { Box::new(err) })?
            .collect();
            if addrs.is_empty() || addrs.iter().any(|addr| !is_public_ip(addr.ip())) {
                return Err("refused: non-public image host address".into());
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

fn remote_image_client(core: &'static Core) -> Result<&'static reqwest::Client, String> {
    core.remote_image_client
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent("FlashRail/0.4")
                .no_proxy()
                .dns_resolver(std::sync::Arc::new(PublicDnsResolver))
                .timeout(std::time::Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|err| format!("could not prepare image client: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn error_is_ssrf_refusal(err: &dyn std::error::Error) -> bool {
    let mut cur: Option<&dyn std::error::Error> = Some(err);
    while let Some(e) = cur {
        if e.to_string().contains("refused:") {
            return true;
        }
        cur = e.source();
    }
    false
}

pub async fn extension_remote_image(
    core: &'static Core,
    url: String,
) -> Result<Option<(Vec<u8>, String)>, String> {
    let Ok(mut current) = validate_remote_image_url(&url) else {
        return Ok(None);
    };
    let cache_key = current.as_str().to_string();
    if let Some(hit) = core.remote_image_cache.get(&cache_key) {
        return Ok(Some(hit));
    }
    let _permit = core
        .remote_image_semaphore
        .acquire()
        .await
        .map_err(|_| "image fetcher unavailable".to_string())?;
    let client = remote_image_client(core)?;

    let fetched = tokio::time::timeout(
        std::time::Duration::from_secs(REMOTE_IMAGE_TOTAL_TIMEOUT_SECS),
        async move {
            for hop in 0..=MAX_REMOTE_REDIRECTS {
                let mut resp = match client
                    .get(current.clone())
                    .header(
                        reqwest::header::ACCEPT,
                        "image/png,image/jpeg,image/webp,image/gif,image/x-icon,image/bmp;q=0.9,*/*;q=0.5",
                    )
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(err) if error_is_ssrf_refusal(&err) => return Ok(None),
                    Err(err) => return Err(format!("could not fetch image: {err}")),
                };
                if resp.status().is_redirection() {
                    if hop == MAX_REMOTE_REDIRECTS {
                        return Ok(None);
                    }
                    let Some(loc) = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                    else {
                        return Ok(None);
                    };
                    let Ok(joined) = current.join(loc) else {
                        return Ok(None);
                    };
                    let Ok(validated) = validate_remote_image_url(joined.as_str()) else {
                        return Ok(None);
                    };
                    current = validated;
                    continue;
                }
                let status = resp.status();
                if status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                    return Err(format!("transient image server status: {}", status.as_u16()));
                }
                if !status.is_success() {
                    return Ok(None);
                }
                if resp
                    .content_length()
                    .is_some_and(|len| len > MAX_REMOTE_IMAGE_BYTES as u64)
                {
                    return Ok(None);
                }
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let mut buf = Vec::new();
                while let Some(chunk) = resp
                    .chunk()
                    .await
                    .map_err(|err| format!("could not read image bytes: {err}"))?
                {
                    if buf.len().saturating_add(chunk.len()) > MAX_REMOTE_IMAGE_BYTES {
                        return Ok(None);
                    }
                    buf.extend_from_slice(&chunk);
                }
                let Some(ext) = detect_image_ext(&buf, content_type.as_deref()) else {
                    return Ok(None);
                };
                let _decode_permit = core
                    .remote_image_decode_semaphore
                    .acquire()
                    .await
                    .map_err(|_| "image decoder unavailable".to_string())?;
                let normalized = tokio::task::spawn_blocking(move || {
                    validate_and_normalize_remote_raster(buf, ext)
                })
                .await
                .map_err(|err| format!("image decode task failed: {err}"))?;
                return Ok(normalized.map(|(b, e)| (b, e.to_string())));
            }
            Ok(None)
        },
    )
    .await
    .map_err(|_| "image fetch timed out".to_string())??;

    if let Some((ref bytes, ref ext)) = fetched {
        core.remote_image_cache
            .insert(cache_key, bytes.clone(), ext.clone());
    }
    Ok(fetched)
}

pub async fn open_safe_url(core: &'static Core, url: String) -> Result<(), String> {
    let safe = crate::reach::url(&url)?;
    crate::summon::forget_foreground();
    tokio::task::spawn_blocking(move || {
        core.platform
            .open(&safe, None)
            .map_err(|err| format!("Could not open {safe}: {err}"))
    })
    .await
    .map_err(|err| format!("Could not open link: {err}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_image_url_validation_rejects_private_local_and_non_http_schemes() {
        for bad in [
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "data:image/png;base64,AAAA",
            "http://127.0.0.1/icon.png",
            "http://localhost:8080/icon.png",
            "https://sub.localhost/icon.png",
            "http://printer.local/icon.png",
            "http://10.0.0.1/icon.png",
            "http://192.168.1.2/icon.png",
            "http://169.254.169.254/latest/meta-data",
            "http://100.64.0.1/icon.png",
            "http://198.18.0.1/icon.png",
            "http://192.0.0.1/icon.png",
            "http://192.88.99.1/icon.png",
            "http://[::1]/icon.png",
            "http://[::127.0.0.1]/icon.png",
            "http://[::ffff:127.0.0.1]/icon.png",
            "http://[::ffff:0:127.0.0.1]/icon.png",
            "http://[64:ff9b::169.254.169.254]/icon.png",
            "http://[fec0::1]/icon.png",
            "http://[2002:7f00:1::1]/icon.png",
            "http://[2001::1]/icon.png",
            "http://[2001:db8::1]/icon.png",
            "https://example.com:8443/icon.png",
            "http://example.com:6379/icon.png",
            "https://user:pass@example.com/icon.png",
        ] {
            assert!(
                validate_remote_image_url(bad).is_err(),
                "expected refusal for {bad}"
            );
        }
        assert!(validate_remote_image_url("https://avatars.githubusercontent.com/u/1?v=4").is_ok());
        assert!(validate_remote_image_url("https://[2606:4700:4700::1111]/icon.png").is_ok());
    }

    #[test]
    fn image_magic_detection_identifies_formats_and_rejects_html() {
        assert_eq!(detect_image_ext(b"\x89PNG\r\n\x1a\nrest", None), Some("png"));
        assert_eq!(detect_image_ext(b"\xFF\xD8\xFF\xE0rest", None), Some("jpg"));
        assert_eq!(detect_image_ext(b"RIFF1234WEBPrest", None), Some("webp"));
        assert_eq!(detect_image_ext(b"GIF89arest", None), Some("gif"));
        assert_eq!(
            detect_image_ext(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>", None),
            None
        );
        assert_eq!(
            detect_image_ext(b"<html><body>not an image</body></html>", Some("image/png")),
            None
        );
        assert_eq!(
            detect_image_ext(b"\x89PNG\r\n\x1a\nrest", Some("text/html")),
            None
        );
    }

    #[test]
    fn raster_validation_accepts_png_rejects_corrupt_and_flattens_gif() {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 120, 220, 255]));
        let mut png_bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut png_bytes, image::ImageFormat::Png).unwrap();
        let (out, ext) = validate_and_normalize_remote_raster(png_bytes.into_inner(), "png")
            .expect("valid png");
        assert_eq!(ext, "png");
        assert!(!out.is_empty());

        let mut gif_bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut gif_bytes, image::ImageFormat::Gif).unwrap();
        let (flat, flat_ext) = validate_and_normalize_remote_raster(gif_bytes.into_inner(), "gif")
            .expect("flattened gif");
        assert_eq!(flat_ext, "png");
        assert!(flat.starts_with(b"\x89PNG\r\n\x1a\n"));

        assert!(validate_and_normalize_remote_raster(b"\x89PNG\r\n\x1a\nbad".to_vec(), "png").is_none());
    }

    #[test]
    fn raster_validation_downscales_retina_screenshots_and_transcodes_webp() {
        let big = image::RgbaImage::from_pixel(2880, 1800, image::Rgba([28, 34, 48, 255]));
        let mut big_png = std::io::Cursor::new(Vec::new());
        big.write_to(&mut big_png, image::ImageFormat::Png).unwrap();
        let (out, ext) = validate_and_normalize_remote_raster(big_png.into_inner(), "png")
            .expect("retina 2880x1800 screenshot should downscale cleanly");
        assert!(matches!(ext, "png" | "jpg"));
        assert!(out.len() <= MAX_NORMALIZED_BYTES);
        let out_fmt = if ext == "png" {
            image::ImageFormat::Png
        } else {
            image::ImageFormat::Jpeg
        };
        let (nw, nh) = image::ImageReader::with_format(std::io::Cursor::new(&out), out_fmt)
            .into_dimensions()
            .expect("normalized dimensions");
        assert!(nw <= MAX_NORMALIZED_DIM && nh <= MAX_NORMALIZED_DIM);
        assert_eq!((nw, nh), (2048, 1280));

        let small = image::RgbaImage::from_pixel(64, 64, image::Rgba([240, 120, 40, 255]));
        let mut webp_buf = std::io::Cursor::new(Vec::new());
        small
            .write_to(&mut webp_buf, image::ImageFormat::WebP)
            .unwrap();
        let webp_bytes = webp_buf.into_inner();
        assert_eq!(
            detect_image_ext(&webp_bytes, Some("image/webp")),
            Some("webp")
        );
        let (flat, flat_ext) =
            validate_and_normalize_remote_raster(webp_bytes, "webp").expect("webp transcode");
        assert_eq!(flat_ext, "png");
        assert!(flat.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Crafted 1x1 logical-screen GIF with an 11000x11000 frame descriptor (~484 MiB bomb).
        let mut gif_bomb = Vec::new();
        gif_bomb.extend_from_slice(b"GIF89a");
        gif_bomb.extend_from_slice(&1u16.to_le_bytes()); // logical screen width = 1
        gif_bomb.extend_from_slice(&1u16.to_le_bytes()); // logical screen height = 1
        gif_bomb.extend_from_slice(&[0x80, 0x00, 0x00]); // GCT flag (2 entries)
        gif_bomb.extend_from_slice(&[0, 0, 0, 255, 255, 255]); // 2-entry GCT
        gif_bomb.push(0x2C); // image separator
        gif_bomb.extend_from_slice(&0u16.to_le_bytes()); // left
        gif_bomb.extend_from_slice(&0u16.to_le_bytes()); // top
        gif_bomb.extend_from_slice(&11000u16.to_le_bytes()); // frame width = 11000
        gif_bomb.extend_from_slice(&11000u16.to_le_bytes()); // frame height = 11000
        gif_bomb.push(0x00); // flags
        gif_bomb.push(0x02); // LZW min code size
        gif_bomb.push(0x00); // empty sub-block terminator
        gif_bomb.push(0x3B); // trailer
        assert!(
            validate_and_normalize_remote_raster(gif_bomb, "gif").is_none(),
            "GIF sub-frame decompression bomb must be rejected by image::Limits"
        );
    }

    #[test]
    fn open_safe_url_policy_refuses_local_paths_unc_and_fragments() {
        for bad in [
            "C:\\Windows\\System32\\cmd.exe",
            "\\\\attacker.example\\share\\payload.exe",
            "powershell.exe",
            "./README.md",
            "#overview",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(crate::reach::url(bad).is_err(), "expected refusal for {bad}");
        }
        assert!(crate::reach::url("https://flashrail.app/docs").is_ok());
        assert!(crate::reach::url("mailto:ops@flashrail.app").is_ok());
    }
}
