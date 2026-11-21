//! What each extension has been allowed to reach, asked once and remembered.
//!
//! ## Asked when it happens, not at install
//!
//! The audit called for permissions declared in the manifest and agreed to on
//! install. A Raycast manifest has no field for them, and Flashrail runs Raycast
//! extensions, so a consent screen at install could only say "this could reach
//! anything", which is the kind of prompt that teaches somebody to press yes
//! without reading.
//!
//! So it is asked the first time it actually happens, on the same card an AI
//! action is approved on. The card can then name the real thing: this
//! extension is asking to read your clipboard, now, because it just tried to.
//! An answer is remembered, so it is asked once per permission per extension
//! and never again.
//!
//! A manifest that does declare permissions can still fill this in ahead of
//! time, and then nothing is asked at all. That is the better experience and
//! it is open to anything written for Flashrail; it just cannot be the only way in.
//!
//! ## Refusing is not failing
//!
//! A refused call comes back as an error naming the permission, so the
//! extension can say what to turn on. It is not a crash and not a silently
//! empty result, both of which read as a bug in the extension rather than as a
//! decision somebody made.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::action::Capability;
use crate::ai::approval::{self, Answer, Asking};
use crate::core::Core;

use super::permission::{needs_granting, plainly, Permits};

const FILE: &str = "extension-grants.json";

/// What each extension holds, as it is written down.
type Granting = BTreeMap<String, Vec<Capability>>;

/// How the file is kept. See `json_store` for what each part buys.
///
/// This was written in place, so being killed mid-write left a truncated file,
/// and a truncated file reads as nothing granted. The symptom is a card asking
/// again for every permission somebody already agreed to, which trains exactly
/// the press-yes-without-reading reflex this whole module exists to avoid.
///
/// `Around`, because the payload is a map keyed by extension and there is
/// nowhere in it for a field of Flashrail's own.
const SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Around,
    layout: crate::json_store::Layout::Readable,
    unreadable: crate::json_store::Unreadable::KeepAside,
    what: "extension grants",
};

/// The one report about grants not being written, named once so a save that
/// works withdraws the one that did not.
const TROUBLE: &str = "extension-grants";

/// How long a card waits before an unanswered one counts as no.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(90);

/// What each extension holds, read from the data folder and written back on every change.
///
/// One per core, and one store for everybody: the API layer asks it before
/// every call, and the settings screen lists and revokes through it. Two
/// would mean a permission revoked on screen still granted to the extension
/// running, which is the worst possible way for this to be wrong.
pub struct Grants {
    path: PathBuf,
    by_extension: Mutex<BTreeMap<String, Vec<Capability>>>,
    /// Whether the file has been read, so a save cannot precede a load.
    ///
    /// The same guard `chat.rs` carries, and for the reason it grew one: an
    /// empty map written over a real file is a silent loss, and here it would
    /// re-ask for every permission somebody had already granted, which trains
    /// exactly the reflex this whole file exists to avoid.
    read_the_file: AtomicBool,
}

impl Grants {
    /// The grants written in `data_dir`, or nothing granted when there is no file yet.
    pub fn open(data_dir: &Path) -> Self {
        let this = Self {
            path: data_dir.join(FILE),
            by_extension: Mutex::new(BTreeMap::new()),
            read_the_file: AtomicBool::new(false),
        };

        this.load();
        this
    }

    fn load(&self) {
        let found = crate::json_store::load::<Granting>(&self.path, &SCHEMA);

        if let Ok(mut held) = self.by_extension.lock() {
            *held = found;
        }

        // Set even when there was no file. A machine that has granted nothing
        // has been read correctly, and refusing to save afterwards would mean
        // the first grant on a new machine is never written down.
        self.read_the_file.store(true, Ordering::Release);
    }

    fn save(&self, core: &'static Core) {
        if !self.read_the_file.load(Ordering::Acquire) {
            return;
        }

        let Ok(held) = self.by_extension.lock() else {
            return;
        };

        /*
         * Staged and reported, because the whole point of this file is being
         * asked once.
         *
         * A grant that is not written down is granted for this run and gone by
         * the next one, so the same card comes back on every launch for a
         * permission the user has already agreed to. That is precisely the
         * pattern this module's own doc says teaches somebody to press yes
         * without reading, and there is nothing in the prompt to suggest a
         * failed write is why it keeps appearing.
         */
        match crate::json_store::save_atomic(&self.path, &*held, &SCHEMA) {
            Ok(()) => crate::status::resolved(core, TROUBLE),
            Err(err) => crate::status::report(
                core,
                TROUBLE,
                format!(
                    "Flashrail could not save which extensions you have allowed, so it \
                     will ask again next time it starts: {err}"
                ),
                Some("extensions"),
            ),
        }
    }

    fn already(&self, extension: &str, capability: &Capability) -> bool {
        self.by_extension
            .lock()
            .map(|held| {
                held.get(extension)
                    .is_some_and(|list| list.contains(capability))
            })
            .unwrap_or(false)
    }

    fn remember(&self, core: &'static Core, extension: &str, capability: Capability) {
        if let Ok(mut held) = self.by_extension.lock() {
            let list = held.entry(extension.to_string()).or_default();

            if !list.contains(&capability) {
                list.push(capability);
            }
        }

        self.save(core);
        self.announce(core, extension);
    }

    /**
    Tells any command of this extension that is already running.

    **The one place this can live.** What an extension holds changes in exactly
    three ways: it is granted on a card, granted ahead of time by the install
    screen, or taken back in Settings. Every one of them ends up in `remember`,
    `revoke` or `forget`, so the announcement goes in those three and a fourth
    way of changing a grant cannot be written without going through one of them.
    Announcing from the command layer instead would be three call sites and
    nothing making them agree, which is the shape this codebase has been bitten
    by five times.

    Why it is needed at all: the worker's own gate on `require`, `fetch` and
    `WebSocket` was handed a list when the command loaded, and nothing ever
    handed it another. So Settings wrote the file, the next launch honoured it,
    and the command on screen kept the permission somebody had just taken away
    for as long as it stayed loaded. **A permission that can be revoked and does
    not take effect is worse than one that cannot**, because the person believes
    they have taken it away.

    Spawned rather than awaited. The callers are a `Mutex` away from a settings
    switch and a card being answered, neither of which can be async here, and
    the send is one small frame down a pipe that is already open. Never starts
    the host: with nothing running there is nothing holding a stale answer, and
    the next launch reads the file.

    The task is handed back for a caller that has to know it is done; the
    three above let it run.
    */
    pub fn announce(&self, core: &'static Core, extension: &str) -> tokio::task::JoinHandle<()> {
        let extension = extension.to_string();
        let held = self.held(&extension);

        core.threads.handle().spawn(async move {
            let Some(host) = crate::host::running_host(&core.host).await else {
                return;
            };

            host.tell_running(&extension, &held).await;
        })
    }

    /// What one extension holds, for the worker that has to enforce it.
    pub fn held(&self, extension: &str) -> Vec<Capability> {
        self.by_extension
            .lock()
            .map(|held| held.get(extension).cloned().unwrap_or_default())
            .unwrap_or_default()
    }

    /// Everything granted, by extension, for the screen that lists it.
    pub fn everything(&self) -> BTreeMap<String, Vec<Capability>> {
        self.by_extension
            .lock()
            .map(|held| held.clone())
            .unwrap_or_default()
    }

    /// Records an answer given ahead of time.
    ///
    /// The case this file's own doc leaves open: "A manifest that does declare
    /// permissions can still fill this in ahead of time, and then nothing is
    /// asked at all." The store is that case. It shows what an extension's
    /// code reaches **before** anything is installed, derived from the source
    /// about to be built, and somebody agrees to it or does not install.
    ///
    /// Without this the two halves never met. Grants defaulted to nothing and
    /// the worker refuses `fs`, `net` and `child_process` at `require`, which
    /// happens at module load with no RPC to hang a card on, so an extension
    /// died before it rendered: **86 of the 104 commands in the twelve
    /// most-installed extensions**, measured.
    ///
    /// Only ever adds. Anything not on the list is still asked for on the card
    /// the first time it happens, which is what keeps the loud ones loud:
    /// pasting is not granted by accepting the clipboard.
    pub fn grant(&self, core: &'static Core, extension: &str, capabilities: &[Capability]) {
        for capability in capabilities {
            self.remember(core, extension, *capability);
        }
    }

    /// Forgets everything one extension was allowed.
    ///
    /// What uninstalling has to do. Leaving grants behind means installing the
    /// same extension again silently inherits permissions somebody agreed to
    /// for a version they removed, which is the quietest way for a permission
    /// system to stop meaning anything.
    pub fn forget(&self, core: &'static Core, extension: &str) {
        if let Ok(mut held) = self.by_extension.lock() {
            held.remove(extension);
        }

        self.save(core);
        self.announce(core, extension);
    }

    /// Takes one back. The extension is asked again next time it tries.
    ///
    /// Reaches a command that is already running, which is the difference
    /// between a permission and a note about one. See [`Self::announce`].
    pub fn revoke(&self, core: &'static Core, extension: &str, capability: &Capability) {
        if let Ok(mut held) = self.by_extension.lock() {
            if let Some(list) = held.get_mut(extension) {
                list.retain(|held| held != capability);
            }
        }

        self.save(core);
        self.announce(core, extension);
    }

    /// One card for what a module costs, in the gate's words.
    ///
    /// Only what is not already held is asked about, and only if any of it
    /// needs granting at all; otherwise there is nothing to put on a card and
    /// this answers yes at once. A yes remembers every capability the module
    /// costs, which is what saying yes to `fs` means, and a no records
    /// nothing, for the reason [`allow`](Self::allow) records nothing.
    pub async fn allow_together(
        &self,
        core: &'static Core,
        extension: &str,
        needs: &[Capability],
        plainly: &str,
    ) -> Result<(), String> {
        let wanted: Vec<Capability> = needs
            .iter()
            .copied()
            .filter(|capability| needs_granting(capability) && !self.already(extension, capability))
            .collect();

        if wanted.is_empty() {
            return Ok(());
        }

        // Without a sentence to put on the card there is no single question
        // to ask, and one per capability is the honest fallback.
        if plainly.trim().is_empty() {
            return self.allow(core, extension, needs).await;
        }

        let pending = &core.approval;
        let id = pending.next_id();

        approval::raise(
            core,
            Asking {
                id: id.clone(),
                title: format!("{extension} wants permission"),
                subject: plainly.to_string(),
                touches: crate::ai::acting::what_it_touches(&wanted).to_string(),
                instead: None,
                lasting: Some(lasts_for(extension)),
            },
        );

        match pending.wait_for(&id, PATIENCE).await {
            Answer::Allowed => {
                for capability in &wanted {
                    self.remember(core, extension, *capability);
                }
                Ok(())
            }
            Answer::Refused | Answer::Unanswered => Err(format!(
                "{extension} is not allowed to {plainly}. Grant it in Settings, under Extensions.",
            )),
        }
    }

    /// A card for each capability not already held, asked in turn; the first no stops there.
    pub async fn allow(
        &self,
        core: &'static Core,
        extension: &str,
        needs: &[Capability],
    ) -> Result<(), String> {
        for capability in needs {
            if !needs_granting(capability) || self.already(extension, capability) {
                continue;
            }

            let pending = &core.approval;
            let id = pending.next_id();

            approval::raise(
                core,
                Asking {
                    id: id.clone(),
                    title: format!("{extension} wants permission"),
                    subject: plainly(capability).to_string(),
                    touches: crate::ai::acting::what_it_touches(std::slice::from_ref(capability))
                        .to_string(),
                    // This card grants a permission for the life of an
                    // extension rather than running one action, so the Windows
                    // Hello gate, which is spent on a single run, does not
                    // apply to it and nothing was withheld.
                    instead: None,
                    lasting: Some(lasts_for(extension)),
                },
            );

            match pending.wait_for(&id, PATIENCE).await {
                Answer::Allowed => self.remember(core, extension, *capability),
                // A refusal is not written down. Somebody who said no once has
                // said no once, and an extension that stops asking is one that
                // cannot be turned on later without hunting for where the no
                // was stored.
                Answer::Refused | Answer::Unanswered => {
                    return Err(format!(
                        "{extension} is not allowed to {}. Grant it in Settings, under Extensions.",
                        plainly(capability),
                    ))
                }
            }
        }

        Ok(())
    }
}

/// A core's grants, as the extension API layer asks them.
///
/// The layer is handed this rather than the store so it can be tested with a
/// permit that answers by itself; this one asks on a card and writes the
/// answer down in [`Core::grants`].
pub struct Granted {
    core: &'static Core,
}

impl Granted {
    pub fn new(core: &'static Core) -> Arc<Self> {
        Arc::new(Self { core })
    }
}

#[async_trait::async_trait]
impl Permits for Granted {
    fn held(&self, extension: &str) -> Vec<Capability> {
        self.core.grants.held(extension)
    }

    async fn allow_together(
        &self,
        extension: &str,
        needs: &[Capability],
        plainly: &str,
    ) -> Result<(), String> {
        self.core
            .grants
            .allow_together(self.core, extension, needs, plainly)
            .await
    }

    async fn allow(&self, extension: &str, needs: &[Capability]) -> Result<(), String> {
        self.core.grants.allow(self.core, extension, needs).await
    }
}

/// What an extension has been allowed.
///
/// Keyed by `LoadOptions::extension_id`, which is the **same** string
/// `ExtHost` hands to `ApiLayer::dispatch` as `extension`. If those two ever
/// stopped agreeing, an extension would be granted a permission under one
/// name and checked against another, and the symptom would be a permission
/// that is granted, listed, and still refused.
pub fn for_extension(core: &Core, extension: &str) -> Vec<Capability> {
    core.grants.held(extension)
}

/// What an extension's card says a yes is.
///
/// A yes here is written down and never asked again for that extension, so
/// the card says so in the sentence under the question. Settings is where it
/// is taken back, and the sentence names that too, because a permission that
/// cannot be found again is one somebody cannot withdraw.
pub fn lasts_for(extension: &str) -> String {
    format!("Allowing remembers this for {extension}. Take it back in Settings, under Extensions.")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An extension's yes is remembered, and its card must say so. It said
    /// "Do it", the wording of a one-off, for a grant that lasts.
    #[test]
    fn a_lasting_grant_says_that_it_lasts() {
        let said = lasts_for("raycast/clipboard");

        assert!(said.contains("remembers"));
        assert!(said.contains("raycast/clipboard"));
        assert!(said.contains("Settings"));
    }

    /// The file as it exists on every machine that has granted anything: a
    /// bare map of extension to capabilities, with no version anywhere in it.
    ///
    /// Refusing it would re-ask for every permission somebody has already
    /// agreed to, which trains exactly the press-yes-without-reading reflex
    /// this module exists to avoid, so it matters more here than most.
    #[test]
    fn a_file_written_before_versioning_still_reads() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(FILE);
        std::fs::write(&path, r#"{"raycast/clipboard":["clipboardRead"]}"#).expect("writes");

        let held = crate::json_store::load::<Granting>(&path, &SCHEMA);

        assert_eq!(
            held.get("raycast/clipboard").map(Vec::as_slice),
            Some([Capability::ClipboardRead].as_slice()),
            "a grant somebody already agreed to was asked for again"
        );
    }

    /// Written in place before this, so a torn write meant nothing granted.
    #[test]
    fn what_was_granted_survives_a_round_trip_and_stages_the_write() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(FILE);

        let mut granting = Granting::new();
        granting.insert("raycast/window".into(), vec![Capability::SystemControl]);

        crate::json_store::save_atomic(&path, &granting, &SCHEMA).expect("saves");

        assert_eq!(
            crate::json_store::load::<Granting>(&path, &SCHEMA),
            granting
        );
        assert!(!path.with_extension("json.partial").exists());
    }
}
