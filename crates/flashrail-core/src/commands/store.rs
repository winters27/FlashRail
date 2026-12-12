//! Browsing and installing from the extension store.
//!
//! Transport and nothing else. Everything about how the catalogue is fetched,
//! filtered, ranked and installed is in [`crate::store`]; these deserialise,
//! get the service, call it, and hand back something the window can draw.
//!
//! One command per thing somebody does, and a browse answers with the rows,
//! the categories, the counts and what is already installed in a single reply.
//! The alternative is the window asking four questions per keystroke, which is
//! the chatter rule 18 exists to stop.

use crate::core::Core;
use crate::state::PrefsState;
use crate::store::{self, catalog, install, Browse, Query};

/// What an install says about itself while it runs: the store's own and an
/// extension update's, so the screen has one place to read from.
pub struct StoreInstall;

impl crate::bus::Event for StoreInstall {
    const NAME: &'static str = "store:install";
    type Payload = crate::extension_install::Progress;
}

/// The GitHub token, if one has been set.
///
/// Read per call rather than held: it is one short string out of a lock that
/// is taken anyway, and caching a credential in a second place is how one ends
/// up outliving the setting that removed it.
async fn token_of(prefs: &PrefsState) -> Option<String> {
    prefs
        .inner
        .lock()
        .await
        .store
        .github_token
        .clone()
        .filter(|it| !it.trim().is_empty())
}

/// The catalogue, held if it is already held and fetched if it is not.
///
/// `refresh` is the store's own refresh action. Without it this never reaches
/// the network while the store is open, which is what makes typing in the
/// store cost nothing.
///
/// `index` is the store's paged index, [`catalog::INDEX`] outside a case.
async fn catalog_of(
    core: &'static Core,
    refresh: bool,
    index: &str,
) -> Result<std::sync::Arc<catalog::Catalog>, String> {
    let state = &core.store;
    if !refresh {
        if let Some(held) = state.held() {
            return Ok(held);
        }
    }

    // Read once, shared from here on. The `Arc` is made before anything else
    // sees it, so the catalogue is never copied: not to hold it, and not to
    // answer with it.
    let fetched = std::sync::Arc::new(
        catalog::load_at(&crate::state::data_dir(core), refresh, index).await?,
    );
    state.hold(fetched.clone());
    start_idle_watchdog(core);
    Ok(fetched)
}

/// Drops the catalogue once nothing has reached for it in a while.
///
/// Started when a catalogue is first held and returns when it fires, so a
/// machine that never opens the store never runs this timer at all. The same
/// shape as [`crate::host::start_host_watchdog`], which is the pattern this
/// codebase already settled on for "keep it warm, but not forever".
///
/// Guarded so two opens do not start two of them. A task on the core's
/// runtime, so a quit ends it with the runtime.
pub fn start_idle_watchdog(core: &'static crate::core::Core) -> bool {
    watch_idle(core, store::IDLE_CHECK, store::IDLE_TIMEOUT)
}

/// [`start_idle_watchdog`] looking every `check` and letting go after `timeout`.
///
/// Says whether this call started the timer; `false` when one was already running.
pub fn watch_idle(
    core: &'static crate::core::Core,
    check: std::time::Duration,
    timeout: std::time::Duration,
) -> bool {
    let state = &core.store;
    if !state.begin_watching() {
        return false;
    }

    core.threads.handle().spawn(async move {
        loop {
            tokio::time::sleep(check).await;

            let Some(idle) = state.idle_for() else {
                // Somebody let go of it already. Nothing left to watch.
                state.end_watching();
                return;
            };

            if idle < timeout {
                continue;
            }

            // The watch ends before the catalogue goes: whoever sees it gone may start the next
            // watch at once, and would be refused while this one still counted as running. A
            // reach after the end and before the release keeps it: `forget_if_idle` decides
            // under the lock the reach takes, and a kept catalogue gets a watch again.
            state.end_watching();
            match state.forget_if_idle(timeout) {
                Some(idle) => crate::say!(
                    "store catalogue idle for {}s; letting it go",
                    idle.as_secs()
                ),
                None => {
                    if state.idle_for().is_some() {
                        watch_idle(core, check, timeout);
                    }
                }
            }
            return;
        }
    });
    true
}

/// Everything one screen of the store needs.
/// The screenshots the store shows for one extension.
///
/// Fetched from the listing page the first time an extension is opened and
/// remembered with the catalogue after that. An extension the catalogue does
/// not carry, or one the store has no pictures for, is an empty gallery
/// rather than an error: the detail screen simply has nothing to show under
/// the description.
pub async fn store_gallery(core: &'static Core, name: String) -> Result<Vec<String>, String> {
    let state = &core.store;
    if let Some(known) = state.gallery(&name) {
        return Ok(known);
    }

    let catalog = catalog_of(core, false, catalog::INDEX).await?;
    let Some(listing) = catalog.listings.iter().find(|one| one.name == name) else {
        return Ok(Vec::new());
    };
    if listing.author.is_empty() {
        return Ok(Vec::new());
    }

    let client = crate::dictation::fetch::client();
    let urls = catalog::fetch_gallery(&client, &listing.author, &listing.name).await?;
    state.remember_gallery(&name, urls.clone());
    Ok(urls)
}

pub async fn store_browse(
    core: &'static Core,
    query: Query,
    refresh: bool,
) -> Result<Browse, String> {
    store_browse_at(core, query, refresh, catalog::INDEX).await
}

/// [`store_browse`], fetching from the index at `index` when it fetches.
pub async fn store_browse_at(
    core: &'static Core,
    query: Query,
    refresh: bool,
    index: &str,
) -> Result<Browse, String> {
    let catalog = catalog_of(core, refresh, index).await?;

    // Read once per browse rather than once per row. Three thousand directory
    // probes on a keystroke is not a keystroke budget.
    let home = store::extensions_home(&crate::state::data_dir(core));
    let pins = store::pins(&home);

    Ok(store::browse(
        &catalog.listings,
        &installed_but_unlisted(&home, &catalog.listings, &pins),
        |name: &str| pins.get(name).cloned(),
        &query,
        catalog.fetched_at,
    ))
}

/// Listings for what is installed here that Raycast's index does not carry.
///
/// An extension built from a folder is not in the catalogue and never will be,
/// and one installed from the store can be withdrawn from it afterwards.
/// Browsing ran over the catalogue alone, so both were **absent from the
/// Installed tab of the screen whose job is managing installed extensions**
/// while running perfectly well in the launcher.
///
/// Built from the index Flashrail wrote at install time rather than from a manifest
/// on disk, because the index is what the launcher itself runs from: a row
/// here and a row in the launcher describe the same thing by construction.
fn installed_but_unlisted(
    home: &std::path::Path,
    listings: &[store::Listing],
    pins: &std::collections::HashMap<String, store::Origin>,
) -> Vec<store::Listing> {
    use std::collections::HashMap;

    let known: std::collections::HashSet<&str> =
        listings.iter().map(|it| it.name.as_str()).collect();

    let mut commands: HashMap<String, Vec<store::ListedCommand>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for record in crate::registry::load_index(&store::index_file(home)) {
        if known.contains(record.extension.as_str()) {
            continue;
        }

        if !commands.contains_key(&record.extension) {
            order.push(record.extension.clone());
        }

        commands
            .entry(record.extension.clone())
            .or_default()
            .push(store::ListedCommand {
                name: record.command,
                title: record.title,
                description: record.subtitle,
                mode: record.mode,
            });
    }

    let mut widgets: std::collections::HashMap<String, Vec<store::ListedWidget>> =
        std::collections::HashMap::new();
    for record in crate::widgets::installed::load(home) {
        if known.contains(record.extension.as_str()) {
            continue;
        }
        if !commands.contains_key(&record.extension) && !widgets.contains_key(&record.extension) {
            order.push(record.extension.clone());
        }
        widgets
            .entry(record.extension.clone())
            .or_default()
            .push(store::ListedWidget {
                name: record.name,
                title: record.title,
                description: record.description,
            });
    }

    order
        .into_iter()
        .map(|extension| {
            let origin = pins.get(&extension);
            store::Listing::of_installed(
                &extension,
                &extension,
                origin.map(|it| it.revision.as_str()).unwrap_or_default(),
                commands.remove(&extension).unwrap_or_default(),
                widgets.remove(&extension).unwrap_or_default(),
            )
        })
        .collect()
}

/// Says the store has been left.
///
/// **It parks the catalogue rather than dropping it.** Dropping it here was
/// the first version and it is what made reopening the store feel like opening
/// it for the first time: leaving and coming back a few seconds later paid for
/// a megabyte and a half of JSON to be read and parsed again.
///
/// The clock is what decides now. Closing stops it being touched, and the
/// watchdog lets go five minutes later if nobody comes back, so a launcher
/// sitting idle overnight is still holding nothing.
pub async fn store_close() -> Result<(), String> {
    Ok(())
}

/// Step one of an install: fetch the source and report what it appears to do.
///
/// Nothing is executed here and nothing is installed. What comes back is shown
/// to the person deciding, and [`store_install`] is what happens if they say
/// yes.
pub async fn store_prepare(
    core: &'static Core,
    name: String,
) -> Result<install::Preparation, String> {
    let state = &core.store;
    let catalog = catalog_of(core, false, catalog::INDEX).await?;

    let listing = catalog
        .listings
        .iter()
        .find(|listing| listing.name == name)
        .ok_or_else(|| format!("the store has no extension called {name}"))?
        .clone();

    // **Taken before the fetch, held until the install finishes or is thrown
    // away.** There is one staging directory and `install::prepare` opens by
    // deleting all of it, so starting here while an update is applying itself
    // would delete the tree npm is running inside. The person wins wherever the
    // two can both proceed; where they cannot, this is the half that has
    // somebody in front of it to read the sentence.
    state
        .hold_staging(store::Staging::Person)
        .map_err(|_| "Flashrail is updating extensions. Try again in a moment.".to_string())?;

    let token = token_of(&core.prefs).await;

    // The same event the install half reports on, so the screen has one place
    // to read from and the wait is continuous rather than starting over when
    // somebody accepts.
    let prepared = install::prepare(
        &crate::state::data_dir(core),
        &listing,
        token.as_deref(),
        &|progress| core.bus.publish::<StoreInstall>(progress),
    )
    .await;

    // A fetch that failed staged nothing and no screen will appear, so there is
    // no second half coming to give this back.
    if prepared.is_err() {
        state.release_staging(store::Staging::Person);
    }

    prepared
}

/// Step two: install what was prepared.
///
/// Also what an update somebody watched is. An update is this whole path at the
/// newer commit, including the screen that says what the new version reaches,
/// because an extension can gain the ability to run programs in a version
/// somebody would otherwise have accepted without looking.
///
/// An update that reaches nothing new does not come through here. It goes
/// through [`crate::commands::extension_updates`], which answers that screen
/// from what was already agreed to rather than putting it up with nothing on
/// it. The screen is not skipped there; it is answered in advance.
#[cfg(windows)]
pub async fn store_install(core: &'static Core, name: String) -> Result<install::Done, String> {
    // Whatever happens below, the person's turn with the staging directory
    // ends here: this is the last of the two steps.
    let _release = Release(&core.store);

    struct Release<'a>(&'a store::StoreState);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            self.0.release_staging(store::Staging::Person);
        }
    }

    let esbuild =
        crate::extension_install::esbuild_exe(core).ok_or(crate::extension_install::NO_ESBUILD)?;
    let data_dir = crate::state::data_dir(core);

    // Found here rather than inside the install, for the same reason esbuild
    // is: finding Node means running it, and this is the layer that holds the
    // answer.
    let node = crate::host::node(core).ok_or(crate::host::NO_NODE)?;

    // Off the UI thread: npm is a subprocess that takes seconds and esbuild is
    // one more per command.
    //
    // The progress goes out as an event rather than coming back with the
    // result, because it is a series of things happening rather than an
    // answer. Rule 6, and the same shape `dictation::SetupProgress` already
    // uses for the other download somebody waits on.
    let say: std::sync::Arc<dyn Fn(crate::extension_install::Progress) + Send + Sync> =
        std::sync::Arc::new(move |progress| core.bus.publish::<StoreInstall>(progress));

    // Awaited rather than wrapped in `spawn_blocking`: placing dependencies is
    // network I/O and belongs on the runtime, and `finish_placing` puts the
    // build back on a blocking thread itself.
    let start: crate::bounded::SharedStart =
        std::sync::Arc::new(
            move |spec: &crate::helper::Spec, tree: Option<&crate::job::Job>| {
                core.spawn_helper(spec, tree)
            },
        );
    let done = install::finish_placing(data_dir, esbuild, node, name.clone(), say, start)
        .await
        .inspect_err(|why| crate::say!("could not install {name}: {why}"))?;

    // **The join.** What the screen showed, plus what the built bundle turned
    // out to require, is what gets granted, keyed by the extension's own name
    // because that is what the worker asks about. The second part is named
    // back to the person in `granted_beyond_listed`, on the line that reports
    // the install.
    //
    // Done here rather than in `finish`, which takes paths and knows nothing
    // about services. Anything else not on this list is asked for on a card
    // the first time it happens.
    let granting = crate::store::capability::granted_by(&done.capabilities);
    if !granting.is_empty() {
        core.grants.grant(core, &done.installed.extension, &granting);
        crate::say!(
            "granted {} to {}: {}",
            granting.len(),
            done.installed.extension,
            granting
                .iter()
                .map(crate::exthost::permission::plainly)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    // Whatever the row said about this one is now out of date, and the row is
    // drawn from a file that nothing else would have corrected until the next
    // check.
    crate::commands::extension_updates::now_current(core, &done.installed.extension);

    // The new commands are in the index file and nothing has read it yet.
    crate::reload_index(core);
    if let Err(why) = crate::commands::settings::prune_widget_row(core).await {
        crate::say!("the widget row kept a dropped widget's card: {why}");
    }

    Ok(done)
}

/// Throws away a prepared install nobody accepted.
pub async fn store_discard(core: &'static Core) -> Result<(), String> {
    install::discard(&crate::state::data_dir(core));
    // Walking away from the screen is the other way the person's turn ends.
    core.store.release_staging(store::Staging::Person);
    Ok(())
}

/// Removes an installed extension, and everything it was allowed to reach.
///
/// Transport, like everything else in this file. The removal itself is
/// `flashrail.store.remove` in the action registry, and going through
/// [`crate::action::ActionRegistry::perform`] is what puts it in the activity
/// log: it used to do the work here, so an extension removed from the settings
/// panel or the store's own key appeared nowhere afterwards.
pub async fn store_uninstall(core: &'static Core, extension: String) -> Result<String, String> {
    let object = crate::object::Object {
        kind: crate::object::ObjectKind::StoreListing,
        id: format!("store:{extension}"),
        target: extension.clone(),
        title: extension,
        mode: "store-listing".to_string(),
        address: None,
        program: None,
    };

    let registry = &core.actions;
    let action = registry
        .get("flashrail.store.remove")
        .ok_or("removing an extension is not available")?;

    let outcome = registry
        .perform(&crate::action::ActionCtx::new(core), action.as_ref(), &object)
        .await?;

    Ok(outcome.message)
}

// ------------------------------------------------------- installed, in full

/// One command an installed extension contributes.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledCommand {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub mode: String,
    /// Whether Flashrail can run it, asked of the type that decides.
    pub runnable: bool,
}

/// One permission, and whether this extension has it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionState {
    pub capability: crate::action::Capability,
    /// What it lets the extension do, in the words the card uses.
    pub plainly: &'static str,
    pub granted: bool,
}

/// Everything the settings screen needs about one installed extension.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub extension: String,
    pub title: String,
    /// The picture beside its bundle, when the manifest named one: the same
    /// file the launcher row draws, so the settings panel can wear it too.
    pub icon: Option<String>,
    pub commands: Vec<InstalledCommand>,
    /// `store`, `folder`, or empty when nothing recorded it.
    pub source: String,
    pub revision: String,
    pub path: String,
    pub installed_at: i64,
    pub permissions: Vec<PermissionState>,
}

/// What is installed, what it can run, and what it is allowed to reach.
///
/// One call rather than four. The screen needs the commands, the provenance
/// and the permissions together, and asking separately would be three
/// round trips per extension for a panel that is opened deliberately.
///
/// **It reaches no network.** The index is a file, the origins are files
/// beside the bundles, and the grants are held in memory. Opening settings
/// must not fetch a catalogue.
pub async fn installed_extensions(core: &'static Core) -> Result<Vec<Installed>, String> {
    let grants = &core.grants;
    let home = store::extensions_home(&crate::state::data_dir(core));
    let index = crate::registry::load_index(&store::index_file(&home));

    // Grouped by extension, keeping the index's order inside each one.
    let mut order: Vec<String> = Vec::new();
    let mut by_extension: std::collections::HashMap<String, Vec<InstalledCommand>> =
        std::collections::HashMap::new();
    // The first command's picture stands for the extension; a manifest's own
    // icon reaches every command, so for most this is that.
    let mut icons: std::collections::HashMap<String, String> = std::collections::HashMap::new();

    for record in index {
        // Only what a host would run. The same test `diagnostics` uses, so the
        // two panels cannot disagree about what counts as an extension.
        if crate::exthost::CommandMode::from_manifest(&record.mode).is_none()
            && record.mode != "menu-bar"
        {
            continue;
        }

        if !by_extension.contains_key(&record.extension) {
            order.push(record.extension.clone());
        }

        if let Some(icon) = record.icon.as_ref() {
            icons.entry(record.extension.clone()).or_insert_with(|| icon.clone());
        }

        by_extension
            .entry(record.extension.clone())
            .or_default()
            .push(InstalledCommand {
                runnable: crate::exthost::CommandMode::from_manifest(&record.mode).is_some(),
                id: record.id,
                title: record.title,
                subtitle: record.subtitle,
                mode: record.mode,
            });
    }

    let offerable = crate::store::capability::grantable();

    Ok(order
        .into_iter()
        .map(|extension| {
            let held = grants.held(&extension);
            let origin = store::origin_of(&home, &extension);

            Installed {
                title: origin
                    .as_ref()
                    .map(|_| extension.clone())
                    .unwrap_or_else(|| extension.clone()),
                icon: icons.remove(&extension),
                commands: by_extension.remove(&extension).unwrap_or_default(),
                source: origin
                    .as_ref()
                    .map(|it| it.source.clone())
                    .unwrap_or_default(),
                revision: origin
                    .as_ref()
                    .map(|it| it.revision.clone())
                    .unwrap_or_default(),
                path: origin
                    .as_ref()
                    .map(|it| it.path.clone())
                    .unwrap_or_default(),
                installed_at: origin.as_ref().map(|it| it.installed_at).unwrap_or(0),
                permissions: offerable
                    .iter()
                    .map(|capability| PermissionState {
                        capability: *capability,
                        plainly: crate::exthost::permission::plainly(capability),
                        granted: held.contains(capability),
                    })
                    .collect(),
                extension,
            }
        })
        .collect())
}

// ------------------------------------------------------------- preferences

/// One setting an extension declares, and what it is currently set to.
///
/// The declaration and the value together, in one row, because a screen that
/// draws a control needs both and asking twice would be two calls per setting.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionPreference {
    /// Which command it belongs to, or empty when the extension declares it.
    ///
    /// The scope is the whole difference between one API key serving nine
    /// commands and nine of them, so it is shown rather than flattened away.
    pub command: String,
    /// What the command is called, for the heading the row sits under.
    pub command_title: String,
    pub name: String,
    /// `textfield`, `password`, `checkbox`, `dropdown`, or whatever else a
    /// manifest wrote. Unknown draws as a text field.
    pub kind: String,
    pub title: String,
    pub description: String,
    pub required: bool,
    /// The choices, for a dropdown.
    pub choices: Vec<crate::extension_install::Choice>,
    /// What it will answer with as things stand.
    pub value: serde_json::Value,
    /// Whether that came from the manifest rather than from somebody.
    pub is_default: bool,
}

/// Every setting one installed extension has, with what it is set to.
///
/// Read from the index rather than from the manifest, because the manifest is
/// in a staging directory that was deleted after the build. The declarations
/// were recorded at install for exactly this.
///
/// **A password is never sent.** Its value is sealed on disk and the row says
/// only whether one is set, because a settings window that can display an API
/// key is a settings window somebody can read over a shoulder.
pub async fn extension_preferences(
    core: &'static Core,
    extension: String,
) -> Result<Vec<ExtensionPreference>, String> {
    let data_dir = crate::state::data_dir(core);
    let home = store::extensions_home(&data_dir);
    let held = crate::exthost::preferences::load(&data_dir);

    let mut rows: Vec<ExtensionPreference> = Vec::new();

    for record in crate::registry::load_index(&store::index_file(&home)) {
        if record.extension != extension {
            continue;
        }

        let Some(declared) = record.manifest.as_ref() else {
            continue;
        };

        let effective = crate::exthost::preferences::effective(
            &record.preferences,
            held.in_scope(&crate::exthost::preferences::extension_scope(&extension)),
            held.in_scope(&crate::exthost::preferences::command_scope(
                &extension,
                &record.command,
            )),
        );

        for preference in &declared.preferences {
            // An extension's own setting is carried on every one of its
            // commands, so it gets one row rather than nine. A command's own
            // gets a row per command, which is what it is.
            let command = if declared.own.contains(&preference.name) {
                record.command.clone()
            } else {
                String::new()
            };

            if rows
                .iter()
                .any(|row| row.command == command && row.name == preference.name)
            {
                continue;
            }

            let set_here = held
                .in_scope(&if command.is_empty() {
                    crate::exthost::preferences::extension_scope(&extension)
                } else {
                    crate::exthost::preferences::command_scope(&extension, &command)
                })
                .and_then(|it| it.get(&preference.name))
                .is_some();

            let kind = preference
                .kind
                .clone()
                .unwrap_or_else(|| "textfield".into());
            let secret = kind == "password";

            rows.push(ExtensionPreference {
                command_title: if command.is_empty() {
                    String::new()
                } else {
                    record.title.clone()
                },
                command,
                name: preference.name.clone(),
                title: preference
                    .title
                    .clone()
                    .or_else(|| preference.label.clone())
                    .unwrap_or_else(|| preference.name.clone()),
                description: preference.description.clone().unwrap_or_default(),
                required: preference.required,
                choices: preference.data.clone(),
                // A secret is reported as set or not, never as itself.
                value: if secret {
                    serde_json::Value::Bool(set_here)
                } else {
                    effective
                        .get(&preference.name)
                        .cloned()
                        .unwrap_or(serde_json::Value::Null)
                },
                is_default: !set_here,
                kind,
            });
        }
    }

    Ok(rows)
}

/// Sets one, or clears it when the value is empty.
///
/// Written straight through to disk rather than held. There is no in-memory
/// copy of this to keep in step, which is one fewer thing that can disagree,
/// and a settings screen that saves on change is what the rest of this window
/// already does.
pub async fn set_extension_preference(
    core: &'static Core,
    extension: String,
    command: String,
    name: String,
    value: serde_json::Value,
) -> Result<(), String> {
    let data_dir = crate::state::data_dir(core);
    let home = store::extensions_home(&data_dir);

    // The declaration decides whether this is a secret, so it is looked up
    // rather than trusted from the window: a window that could say "this is
    // not a password" is a window that could ask for one to be stored in the
    // clear.
    let declared: Vec<crate::extension_install::Preference> =
        crate::registry::load_index(&store::index_file(&home))
            .into_iter()
            .filter(|record| record.extension == extension)
            .filter_map(|record| record.manifest)
            .flat_map(|declared| declared.preferences)
            .collect();

    if !declared.iter().any(|it| it.name == name) {
        return Err(format!("{extension} has no setting called {name}"));
    }

    let scope = if command.is_empty() {
        crate::exthost::preferences::extension_scope(&extension)
    } else {
        crate::exthost::preferences::command_scope(&extension, &command)
    };

    let mut held = crate::exthost::preferences::load(&data_dir);
    held.set(&scope, &name, value, &declared);
    crate::exthost::preferences::save(&data_dir, &held)
}

/// Gives one permission to one extension.
///
/// The other half of `revoke_extension_grant`, and the reason the refusal
/// message could not be acted on: it says "Grant it in Settings, under
/// Extensions" and until this existed there was nothing there that could.
///
/// It matters most for what the card cannot ask about. A permission needed at
/// `require` is needed while the module loads, which is synchronous and has no
/// RPC to hang a question on, so the extension dies before anything can be
/// offered. For those this is the only way in.
pub async fn grant_extension_permission(
    core: &'static Core,
    extension: String,
    capability: crate::action::Capability,
) -> Result<(), String> {
    core.grants.grant(core, &extension, &[capability]);
    Ok(())
}

/// What is installed and where each one came from.
///
/// For the settings panel, which shows provenance rather than a store. It
/// reaches no network at all: pins are small files beside the bundles, so a
/// panel that opens costs a directory listing.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pinned {
    pub extension: String,
    pub source: String,
    pub revision: String,
    pub path: String,
    pub installed_at: i64,
}

pub async fn store_pins(core: &'static Core) -> Result<Vec<Pinned>, String> {
    let home = store::extensions_home(&crate::state::data_dir(core));

    let mut pinned: Vec<Pinned> = store::pins(&home)
        .into_iter()
        .map(|(name, origin)| Pinned {
            extension: name,
            source: origin.source,
            revision: origin.revision,
            path: origin.path,
            installed_at: origin.installed_at,
        })
        .collect();

    pinned.sort_by(|a, b| a.extension.cmp(&b.extension));

    Ok(pinned)
}

/// Whether this machine can install an extension at all.
///
/// Asked live, for the reason the settings panel asks live: somebody can
/// install Node while Flashrail is open, and the store is exactly where they would
/// try again afterwards. Named once here so the store does not reason about
/// Node in two places.
pub async fn store_ready(core: &'static Core) -> Result<bool, String> {
    Ok(crate::host::node(core).is_some())
}
