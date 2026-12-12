//! Keeping installed extensions current, and saying so on the row.
//!
//! Transport and orchestration. Which extensions are behind, what an update is
//! allowed to do without asking, and where the answer is kept all live in
//! [`crate::store::updates`]; this is the layer that owns the seams that module
//! deliberately does not reach through: the preferences, the services, the
//! staging lock and the event.
//!
//! ## The two presses that became one
//!
//! An update is an install at a newer commit, so it goes through the same two
//! steps: fetch and read, then show what the code reaches, then build. The
//! second step exists because **a version can gain the ability to run programs
//! that somebody would otherwise have waved through**, and skipping it to save
//! a keypress would be selling exactly the thing the screen was built to
//! protect.
//!
//! So the screen is not skipped, it is **answered in advance**.
//! [`crate::store::Origin::capabilities`] records what was agreed to at install
//! time. If the new version reaches nothing that is not already on that list,
//! there is no question to put to anybody and the update applies straight
//! through. If it reaches something new, the update stops and says so, and that
//! one extension is finished in the store where the screen can show what grew.
//!
//! That is what makes one press honest rather than merely short.
//!
//! ## Why applying does not open the catalogue
//!
//! Everything a fetch needs is recorded by the install or established by the
//! check, so [`crate::store::Listing::to_update`] assembles it from what is
//! already here. Reaching for the catalogue would put seven requests and 3.8 MB
//! behind a keypress whose whole promise is that it is one keypress.

use crate::core::Core;
use crate::store::{
    self, catalog, install,
    updates::{self, Behind, Doing, Standing},
};

/// Where the store is asked: its paged index, and the listing of one extension.
#[derive(Debug, Clone, Copy)]
pub struct Endpoints<'a> {
    /// The paged index the whole catalogue is read from.
    pub index: &'a str,
    /// Where one extension's listing is, as `{listings}/{author}/{name}`.
    pub listings: &'a str,
}

/// Raycast's own, which is what every check outside a case asks.
pub const STORE: Endpoints<'static> = Endpoints {
    index: catalog::INDEX,
    listings: updates::LISTING,
};

/// What the row reads changed: what is behind, what is being done, what failed.
pub struct ExtensionUpdatesChanged;

impl crate::bus::Event for ExtensionUpdatesChanged {
    const NAME: &'static str = "flashrail://extension-updates";
    type Payload = Standing;
}

/// Tells everything listening, when there is something new to tell.
///
/// Not about one window: this is a fact about the machine, and the launcher
/// and the settings window both want it.
pub fn announce(core: &Core, standing: Standing) {
    core.bus.publish::<ExtensionUpdatesChanged>(standing);
}

/// Says one extension is no longer behind, whoever updated it.
///
/// **The row is not the only way an extension gets updated.** Accepting one in
/// the store runs the same install at the same commit and leaves it current,
/// and without this the row went on naming it until the next check, which is up
/// to six hours of the launcher saying something untrue about a thing somebody
/// had just done.
pub fn now_current(core: &'static Core, extension: &str) {
    let data_dir = crate::state::data_dir(core);
    let updates = &core.extension_updates;

    updates.applied(&data_dir, extension);
    announce(core, updates.read(&data_dir));
}

/// The standing right now, for a window that has just opened.
///
/// Reads the file on the first call of a run, which is what lets the row appear
/// on the first summon after a restart without a single request.
pub async fn extension_updates(core: &'static Core) -> Result<Standing, String> {
    Ok(core.extension_updates.read(&crate::state::data_dir(core)))
}

/// Asks the store whether anything installed here is behind.
///
/// Called on every summon and almost always returns having done nothing: the
/// answer is good for [`updates::ASK_AGAIN_AFTER`], and a machine with nothing
/// installed from the store never reaches the network at all.
///
/// Answers nothing, like [`crate::commands::update::check_for_update`]. What it
/// finds goes out as an event, because two windows want it and one of them may
/// not exist yet.
pub async fn check_extension_updates(core: &'static Core, force: bool) {
    check(core, force).await;
}

/// The check itself, so the summon path and the auto-apply path share one.
pub async fn check(core: &'static Core, force: bool) {
    check_at(core, STORE, force).await;
}

/// [`check`] asking the store at `at`, so a case can answer from this machine.
pub async fn check_at(core: &'static Core, at: Endpoints<'_>, force: bool) {
    let data_dir = crate::state::data_dir(core);
    let now = crate::state::now_seconds();

    let (check_on, auto_on) = {
        let prefs = core.prefs.inner.lock().await;
        (prefs.store.check_updates, prefs.store.auto_update)
    };

    // The switch is read before the throttle so that turning it off is
    // immediate rather than taking effect after the next check that was
    // already due.
    if !check_on && !force {
        return;
    }

    let updates = &core.extension_updates;
    if !updates.worth_asking(&data_dir, now, force) {
        return;
    }

    let home = store::extensions_home(&data_dir);
    let installed = store::installed(&home);

    // The cached catalogue, if there is one, and never a fetch. It is only
    // consulted for the handle of an extension installed before the handle was
    // recorded, and fetching 3.8 MB to answer that would be the whole reason
    // this module exists, undone.
    let cached = catalog::read_cache(&catalog::cache_path(&data_dir));
    let asking = updates::askable(&installed, |slug| {
        cached.as_ref().and_then(|catalog| {
            catalog
                .listings
                .iter()
                .find(|listing| listing.name == slug)
                .map(|listing| (listing.author.clone(), listing.folder.clone()))
        })
    });

    // Nothing installed from the store. No socket is opened, and the timestamp
    // still moves so this is not re-derived on every summon.
    if asking.is_empty() {
        if updates.record(&data_dir, Vec::new(), now) {
            announce(core, updates.read(&data_dir));
        }
        return;
    }

    if updates.set_doing(Doing::Checking) {
        // Deliberately not announced. A check that finds nothing must leave no
        // trace on the row, and one that finds something is drawn as what it
        // found rather than as the looking.
    }

    let mut behind = match ask_the_store(core, at, &asking).await {
        Ok(behind) => behind,
        Err(err) => {
            crate::say!("could not check for extension updates: {err}");
            updates.set_doing(Doing::Nothing);
            return;
        }
    };

    titled(&home, &mut behind);

    updates.set_doing(Doing::Nothing);

    let found = !behind.is_empty();
    if updates.record(&data_dir, behind, now) {
        announce(core, updates.read(&data_dir));
    }

    if auto_on && found {
        apply(core, None).await;
    }
}

/// Asks about each extension, or about the whole catalogue when there are
/// enough of them that the catalogue is cheaper.
///
/// Sequential, for the reason [`catalog::fetch`] takes its seven pages one at a
/// time: firing a batch at somebody else's index saves a few seconds and reads
/// as a scrape.
async fn ask_the_store(
    core: &'static Core,
    at: Endpoints<'_>,
    asking: &[updates::Askable],
) -> Result<Vec<Behind>, String> {
    if asking.len() > updates::ASK_EACH_UP_TO {
        return from_catalog(core, at.index, asking).await;
    }

    let client = crate::dictation::fetch::client();
    let mut behind = Vec::new();

    for one in asking {
        let published =
            updates::published_at(&client, at.listings, &one.author, &one.listing).await?;

        match updates::compare(&one.origin, published.as_deref()) {
            updates::Asked::Newer(to) => behind.push(found(one, to)),
            updates::Asked::Current => {}
            updates::Asked::Unlisted => {
                crate::say!(
                    "the store no longer lists {} under {}, so it will not be updated",
                    one.listing,
                    one.author
                );
            }
        }
    }

    Ok(behind)
}

/// The same answer, read out of a refreshed catalogue.
///
/// Past [`updates::ASK_EACH_UP_TO`] installs this is the cheaper of the two,
/// and it has a second virtue: the store's own copy is refreshed by it, so
/// somebody with a lot of extensions opens the store to a current shelf.
///
/// `index` is the store's paged index, [`catalog::INDEX`] outside a case.
pub async fn from_catalog(
    core: &'static Core,
    index: &str,
    asking: &[updates::Askable],
) -> Result<Vec<Behind>, String> {
    let fetched = catalog::load_at(&crate::state::data_dir(core), true, index).await?;

    // The store holds whatever it is given, so a refresh made here is not
    // thrown away and then paid for again when somebody opens the store.
    core.store.hold(std::sync::Arc::new(fetched.clone()));

    Ok(asking
        .iter()
        .filter_map(|one| {
            let listing = fetched
                .listings
                .iter()
                .find(|listing| listing.name == one.listing)?;

            match updates::compare(&one.origin, Some(&listing.revision)) {
                updates::Asked::Newer(to) => Some(found(one, to)),
                _ => None,
            }
        })
        .collect())
}

/// One answer, shaped for the row.
fn found(one: &updates::Askable, to: String) -> Behind {
    Behind {
        extension: one.directory.clone(),
        listing: one.listing.clone(),
        author: one.author.clone(),
        folder: one.folder.clone(),
        // A placeholder until [`titled`] runs. A directory name is a slug and
        // reads like one, and this string ends up in a sentence somebody reads.
        title: one.directory.clone(),
        from: one.origin.revision.clone(),
        to,
    }
}

/// Gives each answer the name the extension calls itself.
///
/// Out of the index rather than out of the catalogue, because the index is a
/// file that is already on this machine and describes what is installed on it.
/// The catalogue would be a better-looking title fetched over the network, for
/// something that is already here.
///
/// Read once for the whole list rather than per extension: the index holds one
/// record per command, so an extension with nine commands would otherwise be
/// nine scans of the same file.
fn titled(home: &std::path::Path, behind: &mut [Behind]) {
    if behind.is_empty() {
        return;
    }

    let index = crate::registry::load_index(&store::index_file(home));

    for one in behind.iter_mut() {
        if let Some(record) = index.iter().find(|it| it.extension == one.extension) {
            if !record.extension_title.is_empty() {
                one.title = record.extension_title.clone();
            }
        }
    }
}

/// Applies what can be applied without asking anybody anything.
///
/// `extension` names one, or nothing for every one that is behind. Answers
/// immediately and reports through [`ExtensionUpdatesChanged`]: npm and esbuild are
/// tens of seconds per extension and the launcher will be long gone.
pub async fn apply_extension_updates(
    core: &'static Core,
    extension: Option<String>,
) -> Result<(), String> {
    apply(core, extension).await;
    Ok(())
}

/// Applies what is behind, or only `only`, one at a time, on the staging lock.
pub async fn apply(core: &'static Core, only: Option<String>) {
    let data_dir = crate::state::data_dir(core);
    let updates = &core.extension_updates;

    let wanted: Vec<Behind> = updates
        .read(&data_dir)
        .behind
        .into_iter()
        .filter(|it| only.as_ref().is_none_or(|name| *name == it.extension))
        .collect();

    // Every way out says where things stand, the two that apply nothing included: the
    // launcher marks its row running at the press, before any of this answers.
    if wanted.is_empty() {
        announce(core, updates.read(&data_dir));
        return;
    }

    // **The lock, and the reason it exists.** `install::prepare` opens by
    // deleting the whole staging directory. Starting a batch while somebody is
    // deciding on an install in the store would delete the source they are
    // looking at; starting one while another batch is between its two steps
    // would delete the tree npm is running inside.
    let hold = match BatchHold::take(core) {
        Ok(hold) => hold,
        Err(holder) => {
            crate::say!("not applying extension updates: {holder:?} is already installing");
            announce(core, updates.read(&data_dir));
            return;
        }
    };

    updates.start_batch();

    let total = wanted.len();
    for (at, one) in wanted.iter().enumerate() {
        updates.set_doing(Doing::Applying {
            title: one.title.clone(),
            done: at + 1,
            total,
        });
        announce(core, updates.read(&data_dir));

        match apply_one(core, one).await {
            Ok(true) => updates.applied(&data_dir, &one.extension),
            Ok(false) => updates.needs_a_look(&one.title),
            Err(err) => {
                // The whole reason, both here and to the window. Which part of
                // it there is room to draw is the window's question, and it
                // answers it differently for the row and for a hover.
                crate::say!("could not update {}: {err}", one.extension);
                updates.did_not_work(&one.title, &err);
            }
        }
    }

    hold.finish();

    // **Once, after the batch.** `reload_index` is a full scan of the machine,
    // a PowerShell round trip and every Start Menu shortcut on it. One per
    // applied extension would be that, five times, to learn something that was
    // already true after the first.
    crate::reload_index(core);
    if let Err(why) = crate::commands::settings::prune_widget_row(core).await {
        crate::say!("the widget row kept a dropped widget's card: {why}");
    }

    announce(core, updates.read(&data_dir));
}

/// A batch's hold on the staging lock.
///
/// However the batch ends, its last update done, a panic out of one, or its future dropped
/// unfinished (the core stopping), dropping the hold lets the lock go, discards the staging
/// folder and marks nothing as being done. An end that is not the batch's own also says where
/// things stand: the launcher marked its row running at the press, and nothing else would
/// tell it the batch is over. The batch's own end says it after its scan.
pub struct BatchHold {
    core: &'static Core,
    data_dir: std::path::PathBuf,
    finished: bool,
}

impl BatchHold {
    /// Takes the staging lock for a batch, or answers who holds it.
    pub fn take(core: &'static Core) -> Result<BatchHold, store::Staging> {
        core.store.hold_staging(store::Staging::Background)?;
        Ok(BatchHold {
            core,
            data_dir: crate::state::data_dir(core),
            finished: false,
        })
    }

    /// The batch ended its own way and says so itself.
    pub fn finish(mut self) {
        self.finished = true;
    }
}

impl Drop for BatchHold {
    fn drop(&mut self) {
        self.core.store.release_staging(store::Staging::Background);
        install::discard(&self.data_dir);
        let updates = &self.core.extension_updates;
        updates.set_doing(Doing::Nothing);
        if !self.finished {
            announce(self.core, updates.read(&self.data_dir));
        }
    }
}

/// One update. `Ok(false)` means it needs somebody to look at it.
pub async fn apply_one(core: &'static Core, one: &Behind) -> Result<bool, String> {
    let data_dir = &crate::state::data_dir(core);
    let listing = store::Listing::to_update(
        &one.listing,
        &one.folder,
        &one.author,
        &one.to,
        &one.title,
    );

    let token = {
        let prefs = core.prefs.inner.lock().await;
        prefs
            .store
            .github_token
            .clone()
            .filter(|it| !it.trim().is_empty())
    };

    // **Reported, not discarded.** This is the same event the store's own
    // install reports on, so the bar and the line that draw it already exist
    // and the launcher row reuses both. Throwing it away is what made pressing
    // the row look like the launcher had died: the work was real and running,
    // and nothing on screen said so.
    let say: std::sync::Arc<dyn Fn(crate::extension_install::Progress) + Send + Sync> =
        std::sync::Arc::new(move |progress| {
            core.bus
                .publish::<crate::commands::store::StoreInstall>(progress)
        });

    // Step one. Downloads and reads; nothing is executed and npm has not run.
    let prepared = install::prepare(data_dir, &listing, token.as_deref(), &*say).await?;

    let home = store::extensions_home(data_dir);
    let granted = store::origin_of(&home, &one.extension)
        .map(|origin| origin.capabilities)
        .unwrap_or_default();

    let reaches: Vec<String> = prepared
        .capabilities
        .iter()
        .map(|it| it.id.clone())
        .collect();

    let new_asks = updates::newly_asks(&granted, &reaches);
    if !new_asks.is_empty() {
        crate::say!(
            "{} now reaches {} and was not updated on its own",
            one.extension,
            new_asks.join(", ")
        );
        // Discarded rather than left staged. The next extension in this batch
        // would delete it anyway, and the store re-fetches when somebody opens
        // the screen that can show what grew.
        install::discard(data_dir);
        return Ok(false);
    }

    // **Put it down before replacing what it runs out of.** A live worker left
    // on the old bundle keeps drawing with its assets gone, which is a command
    // that looks fine and no longer works.
    quiesce(core, &one.extension).await;

    let esbuild =
        crate::extension_install::esbuild_exe(core).ok_or(crate::extension_install::NO_ESBUILD)?;
    let node = crate::host::node(core).ok_or(crate::host::NO_NODE)?;

    // npm is a subprocess of seconds and esbuild is one per command, so it goes
    // off the async runtime rather than holding it for the length of a build.
    // Awaited rather than wrapped in `spawn_blocking`: placing dependencies is
    // network I/O and belongs on the runtime, and `finish_placing` puts the
    // build back on a blocking thread itself.
    let done = install::finish_placing(
        data_dir.to_path_buf(),
        esbuild,
        node,
        one.listing.clone(),
        say,
        std::sync::Arc::new(
            move |spec: &crate::helper::Spec, tree: Option<&crate::job::Job>| {
                core.spawn_helper(spec, tree)
            },
        ),
    )
    .await?;

    // The same join an install makes: what was recorded is what gets granted.
    // A subset of what was already held, by the check above, so this is
    // normally a no-op and is here so that it cannot quietly stop being one.
    let granting = store::capability::granted_by(&done.capabilities);
    if !granting.is_empty() {
        core.grants.grant(core, &done.installed.extension, &granting);
    }

    Ok(true)
}

/// Unloads every session of one extension, if the host is even running.
///
/// Best effort on purpose. A session that will not unload is not a reason to
/// refuse an update: the swap leaves the previous version in place when it
/// cannot proceed, so the worst case is an update that does not happen rather
/// than an extension that is damaged.
pub async fn quiesce(core: &Core, extension: &str) {
    let Some(host) = crate::host::running_host(&core.host).await else {
        return;
    };

    for session in host.session_ids_of(extension) {
        if let Err(err) = host.unload(&session).await {
            crate::say!("could not put {extension} down before updating it: {err}");
        }
    }
}
