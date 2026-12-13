//! Whether there is a newer Flashrail, and the one place both windows read it from.
//!
//! Flashrail replaces its own executable when it updates, so whatever can answer
//! for the update URL gets to run code on this machine. That is the highest
//! consequence in the application and it is why the endpoint is signed: the
//! public key is compiled in from `tauri.conf.json`, the secret key exists
//! only in CI, and a bundle that does not verify is not installed. A checksum
//! alone would not do, because the checksum and the download come from the
//! same host.
//!
//! ## Why it does not run in the background
//!
//! The constitution is explicit that an idle launcher must not poll, and that
//! every background system has to answer why it is waking up. A daily timer
//! has no answer. So nothing here has a thread, a timer or a task: the check
//! happens when the window is summoned, which is a moment the user created,
//! and at most once every [`GOOD_FOR`] after that. Sitting closed, this module
//! costs a `Mutex` around a small enum.
//!
//! ## Why nothing is downloaded until it is asked for
//!
//! An installer is tens of megabytes and Flashrail idles at a hundred and change.
//! Holding a download in memory against the chance that somebody presses the
//! button would be a permanent cost for an occasional event, which is the
//! trade the constitution refuses. So a found update is a version number and
//! release notes; the bytes arrive when the button is pressed, and the chin
//! shows them arriving.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::core::Core;

/// How long an answer is good for.
///
/// Half an hour, and the ceiling that matters is not this number: nothing here
/// has a timer, so a check only happens on a summon, and an answer half an
/// hour old costs one request the next time somebody opens the launcher.
/// Somebody who never opens it never pays, and somebody who lives in it pays
/// forty-eight times a day for a few hundred bytes each.
///
/// It was a day, on the reasoning that a launcher is opened dozens of times a
/// day and none of those is a reason to ask again. That is true of the socket
/// and false of the person: this is also the longest a release can exist
/// before the running Flashrail will look, and a build left open since the morning
/// answered "up to date" all afternoon about a version published at noon.
const GOOD_FOR: Duration = Duration::from_secs(60 * 30);

/// Where the check has got to, as the two windows draw it.
///
/// One enum rather than a set of booleans, because the states are exclusive
/// and a struct of flags is how a surface ends up claiming to be downloading
/// something it already installed. `serde` writes it as a tagged object so the
/// TypeScript side is a discriminated union and the compiler can require every
/// case to be handled, which is the shape `RootList` had to be corrected into.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Progress {
    /// Nothing has been asked yet. The state at startup, and after a failure
    /// has been read, so a window that opens does not claim to know.
    Unknown,
    /// Asked, and this is the newest there is.
    UpToDate,
    /// There is a newer one, and nothing has been downloaded.
    Available {
        version: String,
        /// The release notes, as the release itself wrote them.
        notes: Option<String>,
    },
    /// The bytes are arriving, because somebody pressed the button.
    ///
    /// `percent` is `None` while the server has not said how big it is, which
    /// is common enough that a bar has to cope rather than sit at zero.
    Downloading { version: String, percent: Option<u8> },
    /// Downloaded and verified. The next step closes Flashrail and runs it.
    Ready { version: String },
    /// The check did not work, so nothing is known about a newer one.
    ///
    /// The check only. A download that fails goes back to [`Self::Available`]
    /// and hands its reason to the caller, because the newer Flashrail it failed to
    /// fetch is still there and still worth offering.
    ///
    /// Kept and shown in settings rather than raised as a toast: a failed
    /// update check is not something to interrupt somebody who just opened a
    /// launcher to run a command. It is a state they can go and read, which is
    /// the same rule `status.rs` follows.
    Failed { why: String },
}

/// What the windows are told, which is the state plus the version they are on.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub progress: Progress,
    /// The running build, so About can say what it is without a second call.
    pub current: String,
    /// Whether an answer is fresh enough that summoning will not re-ask.
    pub checked_recently: bool,
}

/// The one place the answer lives.
///
/// A managed service rather than a `static`, which is what rule 2 refuses, and
/// the same shape as `Status` next door.
pub struct Updates {
    inner: Mutex<Held>,
}

struct Held {
    progress: Progress,
    /// When the last check finished, successful or not.
    ///
    /// A failure counts, or a machine with no network would ask again on every
    /// single summon and make the launcher wait on a socket each time.
    asked_at: Option<Instant>,
    /// The verified setup program a download left, for the button that runs it again.
    setup: Option<PathBuf>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Held {
                progress: Progress::Unknown,
                asked_at: None,
                setup: None,
            }),
        }
    }
}

impl Updates {
    /// The current state, for a window that has just opened.
    pub fn read(&self) -> (Progress, bool) {
        let held = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (
            held.progress.clone(),
            held.asked_at.is_some_and(|at| at.elapsed() < GOOD_FOR),
        )
    }

    /// Records where the check has got to, and says whether that is news.
    ///
    /// The answer is what stops an event per downloaded chunk. A percentage
    /// that has not moved is not worth waking two windows for, and rounding to
    /// whole percent before comparing is what makes that true in practice.
    fn set(&self, progress: Progress) -> bool {
        let mut held = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if held.progress == progress {
            return false;
        }
        held.progress = progress;
        true
    }

    /// Whether a check would be worth making now.
    ///
    /// False while a download is in flight, because asking again mid-download
    /// would replace the state the progress bar is reading from.
    fn worth_asking(&self, force: bool) -> bool {
        let held = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        if matches!(held.progress, Progress::Downloading { .. }) {
            return false;
        }

        if force {
            return true;
        }

        // A found update stays found. Re-asking would only replace it with
        // itself, and the button on the chin is about to use it.
        if matches!(
            held.progress,
            Progress::Available { .. } | Progress::Ready { .. }
        ) {
            return false;
        }

        held.asked_at.is_none_or(|at| at.elapsed() >= GOOD_FOR)
    }

    /// Takes the offered update to download, or `None` when there is none to take or a press
    /// before this one already took it.
    fn take_offer(&self) -> Option<(String, Option<String>)> {
        let mut held = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Progress::Available { version, notes } = held.progress.clone() else {
            return None;
        };
        held.progress = Progress::Downloading {
            version: version.clone(),
            percent: None,
        };
        Some((version, notes))
    }

    fn asked_now(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).asked_at = Some(Instant::now());
    }
}

/// Tells both windows, but only when something actually changed.
///
/// A plain `emit` rather than one scoped to a label, deliberately. The scoping
/// rule exists for messages about one window, like `flashrail://hidden`; this is a
/// fact about the application and the launcher and the settings window both
/// want it.
pub fn announce(core: &Core, progress: Progress) {
    if core.updates.set(progress.clone()) {
        core.bus.publish::<UpdateChanged>(progress);
    }
}

/// Where the check for a newer Flashrail has got to changed.
pub struct UpdateChanged;

impl crate::bus::Event for UpdateChanged {
    const NAME: &'static str = "flashrail://update-changed";
    type Payload = Progress;
}

/// The running version: the workspace's, which is the one the installer carries.
pub fn current() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Where a release is described, in the order they are asked; the first that answers wins.
///
/// The same two v0.4.8 asks, so a native Flashrail and an installed v0.4.8 read
/// one channel. Held to `tauri.conf.json` by a case for as long as it exists.
pub const UPDATER_ENDPOINTS: [&str; 2] = [
    "https://sill.winters.app/latest.json",
    "https://github.com/winters27/Sill/releases/latest/download/latest.json",
];

/// The minisign public key releases are signed with, as `tauri.conf.json` holds it.
///
/// The check does not need it: a version number and notes are only an offer.
/// It is here so the key the installer step verifies against is the brain's
/// own constant, the same one v0.4.8 trusts.
pub const UPDATER_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEI3ODlGQzQyNEQ0NzVCNEUKUldST1cwZE5RdnlKdDFRck5LK2hzelkwNXZYczVsSlg5ZDQ1SG9BRzdTTTJ4NzMvblJ4bElOcUYK";

/// The product a release is for, as installers and `latest.json` name it.
pub const PRODUCT_NAME: &str = "Flashrail";

/// The platform key a Windows release must carry; `-msi` and `-nsis` sit beside it.
pub const WINDOWS_PLATFORM: &str = "windows-x86_64";

/// What `latest.json` says the newest release is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub notes: Option<String>,
    /// The platform keys it has a build for, sorted.
    pub platforms: Vec<String>,
    /// The setup program for this platform.
    pub setup: Setup,
}

/// A setup program to download, and what proves it is ours.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Setup {
    pub url: String,
    /// The signature file's text in base64, as `tauri signer sign` writes it.
    pub signature: String,
}

/// Reads `latest.json`: a version, optional notes, and a build for Windows.
pub fn parse_latest(text: &str) -> Result<Release, String> {
    #[derive(serde::Deserialize)]
    struct Latest {
        version: String,
        notes: Option<String>,
        #[serde(default)]
        platforms: serde_json::Map<String, serde_json::Value>,
    }

    let latest: Latest = serde_json::from_str(text)
        .map_err(|err| format!("the release description is not readable: {err}"))?;
    let mut platforms: Vec<String> = latest.platforms.keys().cloned().collect();
    platforms.sort();
    let setup = latest
        .platforms
        .get(WINDOWS_PLATFORM)
        .ok_or("the newest release has no build for Windows")?;
    let setup = serde_json::from_value(setup.clone())
        .map_err(|err| format!("the release's build for Windows is not readable: {err}"))?;
    Ok(Release {
        version: latest.version.trim().trim_start_matches('v').to_string(),
        notes: latest.notes.filter(|notes| !notes.trim().is_empty()),
        platforms,
        setup,
    })
}

/// Whether `candidate` is a later version than `current`, as semantic versions order them.
///
/// `MAJOR.MINOR.PATCH`, a leading `v` ignored; a pre-release sorts before its
/// release and pre-releases compare by their text. A version that does not
/// read as one is never newer.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    fn parts(version: &str) -> Option<([u64; 3], Option<&str>)> {
        let version = version.trim().trim_start_matches('v');
        let version = version.split('+').next()?;
        let (core, pre) = match version.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (version, None),
        };
        let mut numbers = [0u64; 3];
        let mut pieces = core.split('.');
        for slot in &mut numbers {
            *slot = pieces.next()?.parse().ok()?;
        }
        if pieces.next().is_some() {
            return None;
        }
        Some((numbers, pre))
    }

    let (Some((new, new_pre)), Some((now, now_pre))) = (parts(candidate), parts(current)) else {
        return false;
    };
    match new.cmp(&now) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (new_pre, now_pre) {
            (None, Some(_)) => true,
            (Some(new_pre), Some(now_pre)) => pre_release_order(new_pre, now_pre).is_gt(),
            _ => false,
        },
    }
}

/// Semantic versioning's order of two pre-release labels: dot by dot, a
/// number against a number by value (`rc.9` before `rc.10`), a number before
/// a word, words by their text, and a label that runs out first is earlier.
fn pre_release_order(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    let mut a = a.split('.');
    let mut b = b.split('.');
    loop {
        match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// Asks whether there is a newer Flashrail, unless one was asked for recently.
///
/// Called on summon and by the button in settings. Everything about it is
/// cheap when the answer is already known: `worth_asking` returns false and no
/// socket is opened.
pub async fn check(core: &'static Core, force: bool) {
    check_at(core, &UPDATER_ENDPOINTS, force).await;
}

/// [`check`] against the given endpoints, so a case can answer from this machine.
pub async fn check_at(core: &'static Core, endpoints: &[&str], force: bool) {
    if !core.updates.worth_asking(force) {
        return;
    }

    // Marked before the request rather than after, so two summons a second
    // apart cannot both get past the gate and open two connections.
    core.updates.asked_now();

    let found = match fetch(endpoints).await {
        Ok(text) => parse_latest(&text),
        Err(why) => Err(why),
    };
    match found {
        Ok(release) if is_newer(&release.version, &current()) => announce(
            core,
            Progress::Available {
                version: release.version,
                notes: release.notes,
            },
        ),
        Ok(_) => {
            // The newest one is running, so the setup program that brought it is done with.
            let _ = std::fs::remove_dir_all(downloads(core));
            announce(core, Progress::UpToDate);
        }
        Err(why) => announce(core, Progress::Failed { why }),
    }
}

/// Where an update is downloaded to.
fn downloads(core: &Core) -> PathBuf {
    core.paths.data_dir().join("update")
}

/// The first endpoint's description that answers, or why none did.
async fn fetch(endpoints: &[&str]) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(format!("{PRODUCT_NAME}/{}", current()))
        .build()
        .map_err(|err| format!("could not ask: {err}"))?;

    let mut last = "no release channel is configured".to_string();
    for endpoint in endpoints {
        match client.get(*endpoint).send().await {
            Ok(answer) if answer.status().is_success() => match answer.text().await {
                Ok(text) => return Ok(text),
                Err(err) => last = format!("{endpoint} answered unreadably: {err}"),
            },
            Ok(answer) => last = format!("{endpoint} answered {}", answer.status()),
            Err(err) => last = format!("{endpoint} did not answer: {err}"),
        }
    }
    Err(last)
}

/// Downloads the update on offer, checks its signature and runs its setup program, which closes
/// this Flashrail, replaces it and opens the new one.
///
/// A failure puts the offer back, so both surfaces keep showing the newer version; the reason goes
/// to the caller, which has somewhere to put it.
pub async fn install(core: &'static Core) -> Result<(), String> {
    if !core.paths.install().installed() {
        return Err("this copy was built, not installed; the newer version is on its releases page".to_string());
    }
    install_at(core, &UPDATER_ENDPOINTS, UPDATER_PUBKEY).await
}

/// [`install`] from the given endpoints against the given key, so a case can answer from this
/// machine with a key of its own.
pub async fn install_at(core: &'static Core, endpoints: &[&str], key: &str) -> Result<(), String> {
    let Some((version, notes)) = core.updates.take_offer() else {
        return Err("there is no update to install".to_string());
    };
    core.bus.publish::<UpdateChanged>(Progress::Downloading {
        version: version.clone(),
        percent: None,
    });
    let ran = match download(core, endpoints, key).await {
        Ok((version, setup)) => {
            core.updates.inner.lock().unwrap_or_else(|e| e.into_inner()).setup = Some(setup);
            announce(core, Progress::Ready { version });
            run_setup(core).await
        }
        Err(why) => Err(why),
    };
    if ran.is_err() {
        announce(core, Progress::Available { version, notes });
    }
    ran
}

/// The newest release's setup program on this disk, with its version, once its signature holds.
async fn download(
    core: &'static Core,
    endpoints: &[&str],
    key: &str,
) -> Result<(String, PathBuf), String> {
    let Release { version, setup, .. } = parse_latest(&fetch(endpoints).await?)?;
    if !is_newer(&version, &current()) {
        return Err("the newer version is no longer offered".to_string());
    }
    let folder = downloads(core);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).map_err(|err| format!("no room for the download: {err}"))?;
    let name = format!("FlashRail-{version}-setup.exe");
    let file = folder.join(&name);

    let shown = version.clone();
    crate::dictation::fetch::download_to(
        &crate::dictation::fetch::client(),
        &setup.url,
        &file,
        |arrived, total| {
            announce(
                core,
                Progress::Downloading {
                    version: shown.clone(),
                    percent: (total > 0).then(|| (arrived * 100 / total).min(100) as u8),
                },
            );
        },
    )
    .await
    .map_err(|err| err.to_string())?;

    let (key, checked) = (key.to_string(), file.clone());
    let genuine = tokio::task::spawn_blocking(move || verify(&checked, &name, &setup.signature, &key))
        .await
        .unwrap_or_else(|err| Err(err.to_string()));
    if let Err(why) = genuine {
        crate::say!("the update was refused: {why}");
        let _ = std::fs::remove_dir_all(&folder);
        return Err("the download is not a genuine FlashRail, so it was discarded".to_string());
    }
    Ok((version, file))
}

/// Whether `file` is the one we signed under the name `name`. The name is inside what was signed,
/// so an older setup program cannot be offered as a newer one.
fn verify(file: &Path, name: &str, signature: &str, key: &str) -> Result<(), String> {
    use base64::Engine;
    use std::io::Read;

    let text = |encoded: &str| -> Result<String, String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .map_err(|err| err.to_string())?;
        String::from_utf8(bytes).map_err(|err| err.to_string())
    };
    let key = minisign_verify::PublicKey::decode(&text(key)?).map_err(|err| err.to_string())?;
    let signature =
        minisign_verify::Signature::decode(&text(signature)?).map_err(|err| err.to_string())?;

    let mut verifier = key.verify_stream(&signature).map_err(|err| err.to_string())?;
    let mut file = std::fs::File::open(file).map_err(|err| err.to_string())?;
    let mut block = vec![0; 1 << 20];
    loop {
        match file.read(&mut block).map_err(|err| err.to_string())? {
            0 => break,
            read => verifier.update(&block[..read]),
        }
    }
    verifier.finalize().map_err(|err| err.to_string())?;

    let signed_as = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("file:"));
    if signed_as != Some(name) {
        return Err(format!("signed as {signed_as:?}, offered as {name}"));
    }
    Ok(())
}

/// Runs the verified setup program. It closes this Flashrail itself.
pub async fn run_setup(core: &'static Core) -> Result<(), String> {
    let setup = core
        .updates
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .setup
        .clone()
        .ok_or("there is no update to install")?;
    tokio::task::spawn_blocking(move || core.platform.start(&setup.to_string_lossy(), "/UPDATE"))
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
}

/// The state, for a window that has just opened and wants to draw.
pub fn state(core: &Core) -> UpdateState {
    let (progress, checked_recently) = core.updates.read();
    UpdateState {
        progress,
        current: current(),
        checked_recently,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available() -> Progress {
        Progress::Available {
            version: "9.9.9".into(),
            notes: None,
        }
    }

    /// A summon does not re-ask about an update that has already been found.
    #[test]
    fn a_found_update_stays_found() {
        let updates = Updates::default();
        updates.set(available());

        assert!(!updates.worth_asking(false));
        assert!(
            updates.worth_asking(true),
            "the button in settings still asks"
        );
    }

    /// Asking mid-download would replace the state the bar is reading from.
    #[test]
    fn nothing_asks_while_the_bytes_are_arriving() {
        let updates = Updates::default();
        updates.set(Progress::Downloading {
            version: "9.9.9".into(),
            percent: Some(40),
        });

        assert!(!updates.worth_asking(false));
        assert!(
            !updates.worth_asking(true),
            "not even the button, or a second press starts a second download"
        );
    }

    /// The first summon of a run asks, and the ones just after it do not.
    #[test]
    fn the_first_summon_asks_and_the_rest_do_not() {
        let updates = Updates::default();

        assert!(updates.worth_asking(false));
        updates.asked_now();
        assert!(!updates.worth_asking(false));
    }

    /// How long somebody can be running a Flashrail that a release has passed.
    ///
    /// The number itself, because it is the whole feature from the outside: a
    /// launcher that is open all day and asks once is a launcher that says
    /// nothing about anything published after breakfast.
    #[test]
    fn an_answer_goes_stale_within_the_hour() {
        assert!(
            GOOD_FOR <= Duration::from_secs(60 * 60),
            "an update nobody can see for longer than an hour is one nobody sees"
        );
    }

    /// A percentage that has not moved is not worth waking two windows for.
    #[test]
    fn the_same_state_twice_is_not_news() {
        let updates = Updates::default();

        assert!(updates.set(available()));
        assert!(!updates.set(available()));
    }

    /// Versions order as semantic versions do, and nothing unreadable is newer.
    #[test]
    fn versions_order_as_releases_do() {
        assert!(is_newer("0.4.9", "0.4.8"));
        assert!(is_newer("v0.10.0", "0.9.9"), "numbers, not text");
        assert!(is_newer("1.0.0", "1.0.0-beta.2"), "a release follows its pre-release");
        assert!(is_newer("1.0.0-rc.1", "1.0.0-beta.2"));
        assert!(!is_newer("0.4.8", "0.4.8"));
        assert!(!is_newer("0.4.7", "0.4.8"));
        assert!(!is_newer("1.0.0-beta", "1.0.0"));
        assert!(!is_newer("nonsense", "0.4.8"));
        assert!(is_newer("0.5.0-rc.10", "0.5.0-rc.9"), "pre-release numbers, not text");
        assert!(!is_newer("0.5.0-rc.9", "0.5.0-rc.10"));
        assert!(is_newer("1.0.0-alpha.1", "1.0.0-alpha"), "a longer label follows its prefix");
        assert!(is_newer("1.0.0-alpha.beta", "1.0.0-alpha.1"), "a word follows a number");
        assert!(!is_newer("1.0", "0.4.8"), "two numbers are not a version");
    }
}
