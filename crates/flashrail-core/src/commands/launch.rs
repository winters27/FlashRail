//! Running whatever the user picked.
//!
//! This was a two-hundred-line chain comparing an index entry's `mode` string
//! against eleven values. It is now a lookup: what kind of thing is this, what
//! does Enter do to that kind, do it. The behaviours themselves moved to
//! `crate::actions` unchanged.
//!
//! The point of the move is not tidiness. It is that pressing Enter, choosing
//! from the action panel, binding a shortcut and (later) a workflow step or a
//! tool an AI may call are now four ways into one implementation rather than
//! four implementations that drift.

use serde_json::Value;

use crate::action::ActionCtx;
use crate::core::Core;
use crate::object::Object;
use crate::registry;
use crate::state::{now_seconds, save_ranking_soon, MOVED_TO};

/// Runs a command from the root list.
///
/// Frecency is recorded before the action runs rather than after, so a command
/// that fails still counts as chosen. The user picked it; that is the signal
/// being learned, not whether it worked.
pub async fn launch_command(
    core: &'static Core,
    id: String,
    // What was in the field when this was chosen, so Flashrail can learn the
    // user's own shorthand for it. Typing `ggm` and choosing Gmail says
    // something the id alone cannot: not "Gmail is popular" but "`ggm` means
    // Gmail". Optional, because a launch can come from places with no query.
    query: Option<String>,
) -> Result<LaunchedCommand, String> {
    // Everything a search could have offered, not just the index. A snippet,
    // a quicklink and Flashrail's own settings are all things the launcher shows
    // and none of them are in `commands`.
    let record = core
        .registry
        .index()
        .everything()
        .find(|c| c.id == id)
        .cloned()
        .ok_or_else(|| format!("no such command: {id}"))?;

    {
        let now = now_seconds();
        let query = query.clone();
        let id = id.clone();

        // Copy, change, swap. Nothing waits on this and nothing waits on the
        // write that follows it.
        let (path, text) = core.registry.record(move |ranking| {
            ranking.frecency.record(&id, now);

            // The query as it was typed, not as it was matched. The shorthand
            // is the thing worth learning; the full name teaches nothing.
            if let Some(query) = query.as_deref() {
                ranking.frecency.record_query(query, &id, now);
                ranking.frecency.remember(query);
            }

            ranking.path.clone()
        });

        save_ranking_soon(core, &path, text);
    }

    let object = Object::from_record(&record).ok_or_else(|| {
        format!(
            "{} is a kind of thing Flashrail cannot act on",
            record.title
        )
    })?;

    let actions = &core.actions;
    let action = actions
        .primary(object.kind)
        .ok_or_else(|| format!("nothing is bound to Enter for {}", record.title))?;

    /*
     * The screen is about to belong to something else, so the launcher must
     * not put back what was in front before it.
     *
     * The rule `run_action` already follows, and it was missing here, which is
     * the older half of the same bug: dismissing restores the previous window,
     * so opening a quicklink or revealing a folder with Enter raced the
     * program it had just asked for. Launching an application survives that by
     * accident, because a new process takes the foreground after the restore
     * has run; anything that reuses a window already open loses every time.
     *
     * **Before the action, not after**, and that is the whole difference.
     * `restore_foreground` takes the handle rather than reading it, and an
     * action that dismisses the launcher itself has already spent it by the
     * time it returns. `run_action` gets away with forgetting afterwards only
     * because the actions it is used for leave the dismissal to the window.
     */
    if object.kind.hands_over_the_screen() {
        crate::summon::forget_foreground();
    }

    let outcome = actions
        .perform(&ActionCtx::new(core), action.as_ref(), &object)
        .await?;

    /*
     * Where a switch ended up, so the row it was pressed on can show it.
     *
     * Read here rather than returned by the action because it is the
     * launcher's question, not the action's: the action's job was to flip the
     * thing. `ToggleSystem` has already dropped the cached reading, so this
     * sees the state after the change, and the reading it takes is the same
     * one the action's own dismiss decision used a moment earlier.
     */
    let toggle = if record.mode == "system" {
        crate::system::toggle_state(&record.entrypoint, &crate::system::live(&core.fresh_live))
    } else {
        None
    };

    let session = outcome.session.unwrap_or_default();
    let stored_fields = if record.mode == "view" && !session.is_empty() {
        let ext = record.extension.clone();
        let cmd = record.command.clone();
        tokio::task::spawn_blocking(move || {
            crate::commands::extensions::extension_stored_fields(core, ext, cmd)
        })
        .await
        .unwrap_or_default()
    } else {
        serde_json::Map::new()
    };

    Ok(LaunchedCommand {
        // Empty rather than absent: the window has always read this as a
        // string and an extension command is the only thing that fills it.
        session,
        title: record.title,
        extension_title: record.extension_title,
        extension: record.extension,
        command: record.command,
        mode: record.mode,
        message: outcome.message,
        toggle,
        stored_fields,
    })
}

/// Opens `name`, a command of `extension`, with what `launchCommand` handed it. Only that
/// extension's own commands are reached: another extension's name is not found.
pub async fn launch_with(
    core: &'static Core,
    extension: String,
    name: String,
    given: crate::actions::Given,
) -> Result<LaunchedCommand, String> {
    let id = format!("{extension}:{name}");
    let record = core
        .registry
        .index()
        .everything()
        .find(|c| c.id == id && c.extension == extension)
        .cloned()
        .ok_or_else(|| "Widgets can only open commands from their own extension.".to_string())?;
    crate::summon::forget_foreground();
    let outcome = crate::actions::open_extension_command_with(
        &ActionCtx::new(core),
        &record,
        &record.title,
        None,
        Some(&given),
    )
    .await?;
    let session = outcome.session.unwrap_or_default();
    let stored_fields = if record.mode == "view" && !session.is_empty() {
        let ext = record.extension.clone();
        let cmd = record.command.clone();
        tokio::task::spawn_blocking(move || {
            crate::commands::extensions::extension_stored_fields(core, ext, cmd)
        })
        .await
        .unwrap_or_default()
    } else {
        serde_json::Map::new()
    };
    Ok(LaunchedCommand {
        session,
        title: record.title,
        extension_title: record.extension_title,
        extension: record.extension,
        command: record.command,
        mode: record.mode,
        message: outcome.message,
        toggle: None,
        stored_fields,
    })
}

/// The kept cards of `ids` that have one.
pub fn saved_cards(
    core: &'static Core,
    ids: Vec<String>,
) -> Vec<(String, crate::widgets::saved::Saved)> {
    let data_dir = core.paths.data_dir();
    ids.into_iter()
        .filter_map(|id| crate::widgets::saved::load(data_dir, &id).map(|saved| (id, saved)))
        .collect()
}

/// Keeps `saved` as the card `id`, unless its extension may read the clipboard: what such a
/// card shows may be clipboard text, which a clipboard clear would not reach on disk.
pub fn save_card(
    core: &'static Core,
    id: String,
    saved: crate::widgets::saved::Saved,
) -> Result<(), String> {
    let reads_clipboard = crate::widgets::row::extension_of(&id).is_some_and(|(extension, _)| {
        core.grants
            .held(extension)
            .contains(&crate::action::Capability::ClipboardRead)
    });
    if reads_clipboard {
        return Ok(());
    }
    crate::widgets::saved::save(core.paths.data_dir(), &id, &saved)
}

/// Every installed extension widget.
pub fn installed_widgets(core: &'static Core) -> Vec<crate::widgets::installed::WidgetRecord> {
    let home = crate::store::extensions_home(core.paths.data_dir());
    crate::widgets::installed::load(&home)
}

/// Starts a run of the widget `id` (`ext:<extension>/<widget>`): a view session in the
/// background whose tree is the card. Answers the session, or why it cannot run. A run nobody
/// `asked` for is quiet ([`crate::exthost::LoadOptions::quiet`]).
pub async fn run_widget(core: &'static Core, id: String, asked: bool) -> Result<String, String> {
    let data_dir = core.paths.data_dir().to_path_buf();
    let home = crate::store::extensions_home(&data_dir);
    let records = crate::widgets::installed::load(&home);
    let record = crate::widgets::installed::find(&records, &id)
        .cloned()
        .ok_or_else(|| "This widget isn't installed.".to_string())?;
    let held = crate::exthost::preferences::load(&data_dir);
    let preferences = crate::exthost::preferences::effective(
        &record.preferences,
        held.in_scope(&crate::exthost::preferences::extension_scope(
            &record.extension,
        )),
        held.in_scope(&crate::exthost::preferences::command_scope(
            &record.extension,
            &record.name,
        )),
    );
    let missing = crate::exthost::preferences::missing_required(&record.declared, &preferences);
    if !missing.is_empty() {
        return Err(crate::widgets::installed::SETUP.to_string());
    }
    let host = crate::host::host_of(core).await?;
    let mut opts = crate::exthost::LoadOptions::with_preferences(
        record.entrypoint.clone(),
        &record.extension,
        &record.name,
        crate::exthost::CommandMode::View,
        preferences,
    );
    opts.launch_type = crate::exthost::LaunchType::Background;
    opts.asks = true;
    opts.quiet = !asked;
    let assets = home.join(&record.extension).join("assets");
    if assets.is_dir() {
        opts.assets_path = assets.to_string_lossy().replace('\\', "/");
    }
    let support = crate::exthost::preferences::support_path(&data_dir, &record.extension);
    if std::fs::create_dir_all(&support).is_ok() {
        opts.support_path = support.to_string_lossy().replace('\\', "/");
    }
    opts.capabilities = crate::exthost::grants::for_extension(core, &record.extension);
    host.load(&opts).await.map_err(|e| e.to_string())
}

/// What the UI needs to show once a command is running.
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchedCommand {
    pub session: String,
    pub title: String,
    pub extension_title: String,
    pub extension: String,
    pub command: String,
    /// "view" or "no-view"; the UI stays at the root list for no-view.
    pub mode: String,
    /// What the action said it did, in one line.
    pub message: String,
    /// Where a switch is now, for a row that stays on screen showing it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle: Option<bool>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub stored_fields: serde_json::Map<String, Value>,
}

/**
What each built-in reaches, in the same vocabulary every other capability uses.

Its own function rather than a table inside the command, so a test can read it.
An empty slice means nothing is required, which is only ever right for a tag
the dispatch below refuses anyway; `verify:source` checks that every tag the
dispatch answers is named here, because two lists that must agree with nothing
making them agree is how the first version of this went wrong.
*/
pub fn builtin_needs(tag: &str) -> &'static [crate::action::Capability] {
    use crate::action::Capability::*;

    match tag {
        "Action.CopyToClipboard" => &[ClipboardWrite],
        "Action.OpenInBrowser" | "Action.Open" | "Action.ShowInFinder" => &[ProcessLaunch],
        "Action.Trash" => &[FileWrite],
        // Writes the clipboard and then presses keys in somebody else's
        // window, which is two different things to have agreed to.
        "Action.Paste" => &[ClipboardWrite, InputInjection],
        _ => &[],
    }
}

/**
Performs an action Raycast implements itself rather than handing to the
extension.

`Action.CopyToClipboard` and friends carry no `onAction`; they declare what
they want done through their props and the launcher is expected to do it.
Treating them as broken because they have no callback would silently kill the
most common action in the whole ecosystem.

## Why the session is a parameter

**These are the same capabilities the API layer gates, reached by another
door.** Every one of the twenty-two host methods asks `Permits` first; these
four did not, so an extension refused `Clipboard/copy` could render an
`Action.CopyToClipboard` and have the launcher do it, and `Action.Paste`
injects keystrokes into whatever is in front without anything having been
agreed to. The store's own capability screen says pasting is asked about, and
it was not.

So the window says which session drew the action, Rust turns that into the
extension's name, and the same `Permits` decides. The session is looked up
rather than trusted: the window sends an id, and the id means nothing except
through the host's own map of live sessions.
*/
pub async fn perform_builtin(
    core: &'static Core,
    session: String,
    tag: String,
    props: Value,
) -> Result<String, String> {
    {
        let extension = crate::host::extension_of(&core.host, &session).await;

        let Some(extension) = extension else {
            // No live session means nothing is asking on an extension's
            // behalf, and a built-in exists only to serve one.
            return Err("that action does not belong to a running extension".to_string());
        };

        core.grants
            .allow(core, &extension, builtin_needs(&tag))
            .await?;
    }

    /// Raycast lets `content` be a string, a number, or a shaped object.
    fn text_of(value: Option<&Value>) -> Option<String> {
        match value? {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Object(map) => map
                .get("text")
                .or_else(|| map.get("html"))
                .or_else(|| map.get("file"))
                .and_then(|v| v.as_str())
                .map(str::to_string),
            _ => None,
        }
    }

    match tag.as_str() {
        "Action.CopyToClipboard" => {
            let content = text_of(props.get("content"))
                .ok_or_else(|| "that action carried nothing to copy".to_string())?;
            core.platform
                .set_clipboard_text(&content)
                .map_err(|e| e.to_string())?;
            Ok("Copied".to_string())
        }

        "Action.OpenInBrowser" => {
            let target = props
                .get("url")
                .or_else(|| props.get("target"))
                .and_then(Value::as_str)
                .ok_or_else(|| "that action carried nothing to open".to_string())?;
            let target = crate::reach::url(target)?;
            core.platform
                .open(&target, None)
                .map_err(|e| e.to_string())?;
            Ok("Opened".to_string())
        }

        "Action.Open" => {
            let target = props
                .get("target")
                .or_else(|| props.get("url"))
                .and_then(Value::as_str)
                .ok_or_else(|| "that action carried nothing to open".to_string())?;
            let target = crate::reach::target(target)?;
            core.platform
                .open(&target, None)
                .map_err(|e| e.to_string())?;
            Ok("Opened".to_string())
        }

        "Action.Paste" => {
            let content = text_of(props.get("content"))
                .ok_or_else(|| "that action carried nothing to paste".to_string())?;
            core.platform
                .set_clipboard_text(&content)
                .map_err(|e| e.to_string())?;

            // It said "paste injection is not built yet" and only copied,
            // which was honest at the time and is no longer true: the same
            // synthetic input dictation has always used does this.
            crate::dictation::paste::deliver(core).await;
            Ok("Pasted".to_string())
        }

        "Action.ShowInFinder" => {
            let path = props
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| "that action carried no path to reveal".to_string())?;
            let normalized = validate_safe_fs_path(path)?;
            let owned = normalized.to_string_lossy().into_owned();
            tokio::task::spawn_blocking(move || crate::actions::reveal_in_folder(&owned, &owned))
                .await
                .map_err(|e| e.to_string())??;
            Ok("Revealed".to_string())
        }

        "Action.Trash" => {
            let mut raw_paths: Vec<String> = Vec::new();
            match props.get("paths") {
                Some(Value::String(s)) if !s.is_empty() => {
                    raw_paths.push(s.clone());
                }
                Some(Value::Array(arr)) => {
                    for item in arr {
                        if let Some(s) = item.as_str().filter(|s| !s.is_empty()) {
                            raw_paths.push(s.to_string());
                        }
                    }
                }
                _ => {}
            }
            if raw_paths.is_empty() {
                return Err("that action carried no paths to move to Recycle Bin".to_string());
            }
            let count = raw_paths.len();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let mut validated = Vec::with_capacity(raw_paths.len());
                for raw in &raw_paths {
                    validated.push(validate_recyclable_path(raw)?);
                }
                for p in validated {
                    crate::actions::recycle(&p)?;
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(if count == 1 {
                "Moved to Recycle Bin".to_string()
            } else {
                format!("Moved {count} items to Recycle Bin")
            })
        }

        other => Err(format!("{other} is not a built-in Flashrail can perform")),
    }
}

fn validate_safe_fs_path(raw: &str) -> Result<std::path::PathBuf, String> {
    if raw.is_empty() || raw.chars().any(|c| c.is_control()) {
        return Err("that path contains invalid characters".to_string());
    }
    if raw.contains('*') || raw.contains('?') {
        return Err("wildcard paths are not allowed".to_string());
    }
    let normalized = if cfg!(windows) {
        raw.replace('/', "\\")
    } else {
        raw.to_string()
    };
    let path = std::path::PathBuf::from(&normalized);
    if !path.is_absolute() {
        return Err("path must be absolute".to_string());
    }
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            std::path::Component::ParentDir => {
                return Err("parent directory traversal (..) is not allowed".to_string());
            }
            std::path::Component::Normal(_) => has_normal = true,
            _ => {}
        }
    }
    if !has_normal {
        return Err("drive or filesystem roots cannot be targeted".to_string());
    }
    Ok(path)
}

fn validate_recyclable_path(raw: &str) -> Result<std::path::PathBuf, String> {
    let path = validate_safe_fs_path(raw)?;
    if std::fs::symlink_metadata(&path).is_err() {
        return Err(format!("path does not exist: {raw}"));
    }
    crate::actions::recyclable(&path)?;
    Ok(path)
}

/// An object the window is pointing at.
///
/// The window echoes back the fields Rust already sent it in a search result
/// rather than inventing any, which is what lets a file work: a file result
/// comes from Everything at query time and was never in the index, so there
/// is nothing to look it up in.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRef {
    pub id: String,
    pub mode: String,
    /// The result's `entrypoint`: a path, a panel, a stored id, a value.
    pub target: String,
    pub title: String,
    /// An open tab's address, when it is known.
    #[serde(default)]
    pub address: Option<String>,
    /// The browser a remembered page or an open tab came from.
    #[serde(default)]
    pub program: Option<String>,
}

impl ObjectRef {
    fn into_object(self) -> Result<Object, String> {
        let kind = crate::object::ObjectKind::from_mode(&self.mode)
            .ok_or_else(|| format!("{} is a kind of thing Flashrail cannot act on", self.title))?;

        Ok(Object {
            kind,
            id: self.id,
            target: self.target,
            title: self.title,
            mode: self.mode,
            address: self.address,
            program: self.program,
        })
    }
}

/*
 * Renaming and moving used to be two commands here.
 *
 * They were commands because each has to ask something first, a new name and a
 * folder, and an action was handed an object and nothing else. So the work
 * lived in this file, `RenameFile::run` and `MoveFile::run` refused to run at
 * all, and the two were **the only actions the page alone could reach**: no key
 * could be bound to them and the model could not run them. Moving had grown a
 * hand-written `activity::record` call to make up for skipping the registry,
 * with a comment admitting it.
 *
 * `ActionCtx` carries the answer now. Both are ordinary actions, both go
 * through `ActionRegistry::perform` like everything else, and `run_action`
 * below is the one way in. The asking is still the window's job, which is where
 * it belongs; what it does with the answer is no longer the window's business.
 */

/// The folders something could be moved into, for a query.
///
/// Two lists behind one command, because they answer the same question at two
/// moments. With nothing typed it is the folders somebody is likely to mean:
/// the ones they have moved things to before, then the standard places. Once
/// they type it is a folder search, because the answer is a folder somewhere
/// on the machine and no fixed list can hold it.
///
/// The folder the thing is already in is never offered. It is the one
/// destination that cannot be right, and it would otherwise rank first for
/// somebody typing the name of where they are.
pub async fn search_destinations(
    core: &'static Core,
    query: String,
    // What is being moved, so its own folder can be left out.
    source: String,
) -> Result<Vec<registry::SearchResult>, String> {
    let already_in = std::path::PathBuf::from(&source)
        .parent()
        .map(|parent| parent.to_string_lossy().to_string())
        .unwrap_or_default();

    let recent = {
        core.registry
            .ranking()
            .frecency
            .recent_with_prefix(MOVED_TO, 8)
    };

    let source_path = std::path::PathBuf::from(&source);
    let close_by = tokio::task::spawn_blocking(move || {
        crate::files_ops::likely_destinations(recent, &source_path)
    })
    .await
    .unwrap_or_default();

    let typed = query.trim();

    let mut folders: Vec<String> = if typed.is_empty() {
        close_by
    } else {
        // Matched by the same rules the launcher matches everything else by,
        // so a folder answers to the same letters here as it does in a search.
        let needle: Vec<char> = typed.to_lowercase().chars().collect();

        let mut near: Vec<String> = close_by
            .into_iter()
            .filter(|folder| {
                let name = crate::files_ops::name_of(std::path::Path::new(folder));
                registry::match_name(&needle, &name).is_some()
            })
            .collect();

        let settings = core.prefs.inner.lock().await.files.clone();
        let wanted = settings.max_results as usize;

        // Then FlashRail's native file index, filtered to directories only.
        let found = core
            .file_index
            .search_dirs(typed.to_string(), settings.only_in, wanted)
            .await;

        near.extend(
            found
                .into_iter()
                .filter(|hit| hit.is_dir)
                .map(|hit| hit.path),
        );
        near
    };

    // One row per folder, however many ways it arrived.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    folders.retain(|folder| seen.insert(folder.to_lowercase()));

    Ok(folders
        .into_iter()
        .filter(|folder| !folder.eq_ignore_ascii_case(&already_in))
        .map(|folder| registry::SearchResult::from_record(registry::destination_record(&folder)))
        .collect())
}

/// Reads the words out of the last picture copied.
///
/// The row in the list and the key bound to it both end here, through the same
/// action and the same idea of which picture is meant. Screenshot with the
/// shortcut Windows already has, then ask for the words.
pub async fn extract_text_from_last_image(core: &'static Core) -> Result<String, String> {
    let object = crate::bindings::last_image(core)?;

    let registry = &core.actions;
    let action = registry
        .get("flashrail.extractText")
        .ok_or_else(|| "text recognition is not available".to_string())?;

    let outcome = registry
        .perform(&ActionCtx::new(core), action.as_ref(), &object)
        .await?;
    Ok(outcome.message)
}

/// What can be done to the selected result.
///
/// The row is sent when there is one, and only the mode when there is not.
/// Both callers are real: the launcher has the row in front of it, and the
/// shortcuts screen lists what a *kind* supports with nothing selected at all.
///
/// The row is still never looked up by id. It arrives whole, for the reason
/// this was keyed on the mode to begin with: a file result is in no index to
/// be looked up in, and an id that has to resolve is an id that can fail to.
pub async fn actions_for(
    core: &'static Core,
    mode: String,
    object: Option<ObjectRef>,
) -> Result<Vec<crate::action::ActionInfo>, String> {
    let actions = &core.actions;
    // The chords come along with the list rather than being asked for
    // separately: a second call would be a second opinion about what Ctrl+
    // Shift+C does, and this one is already made per selection change.
    //
    // The names come with them for the same reason, and because the two are
    // read under one lock rather than two.
    let (keys, aliases) = {
        let held = core.prefs.inner.lock().await;
        (held.action_keys.clone(), held.aliases.clone())
    };

    if let Some(object) = object {
        // Through ObjectRef like `run_action`, not a bare Object: the window
        // sends a result, which carries a mode and no kind, and mapping the one
        // to the other is what this type is for.
        let object = object.into_object()?;
        let row = crate::action::Row {
            object: &object,
            alias: aliases
                .iter()
                .find(|one| one.command == object.id)
                .map(|one| one.alias.as_str()),
        };

        return Ok(actions.describe_for(&row, &keys));
    }

    Ok(crate::object::ObjectKind::from_mode(&mode)
        .map(|kind| actions.describe(kind, &keys))
        .unwrap_or_default())
}

/// Runs one action against one object.
///
/// Frecency is deliberately not recorded here. It learns what you open, and
/// copying a path or opening a containing folder is looking at something
/// rather than reaching for it. Enter still records, through `launch_command`.
///
/// The `argument` is the answer to whatever the action had to ask for first,
/// and it is what folded renaming and moving back in here. Both were commands
/// of their own that did the work themselves, which made them the two actions
/// nothing but the page could run.
pub async fn run_action(
    core: &'static Core,
    action: String,
    object: ObjectRef,
    argument: Option<String>,
) -> Result<crate::action::Outcome, String> {
    let object = object.into_object()?;

    let registry = &core.actions;
    let chosen = registry
        .get(&action)
        .ok_or_else(|| format!("no such action: {action}"))?;

    if !chosen.accepts(object.kind) {
        // Not an error the user caused, so it names both halves: this arrives
        // when the window's idea of the selection has drifted from Rust's.
        return Err(format!(
            "{} cannot be done to {}",
            chosen.title(),
            object.title
        ));
    }

    let outcome = registry
        .perform(
            &ActionCtx::answering(core, argument),
            chosen.as_ref(),
            &object,
        )
        .await?;

    // The screen now belongs to something else, so the launcher must not put
    // it back on the way out. Decided from the kind rather than from the
    // action, because it is a fact about what was acted on: every way of
    // reaching a window ends with that window in front.
    if object.kind.hands_over_the_screen() {
        crate::summon::forget_foreground();
    }

    Ok(outcome)
}

/// Reverses an action that said it could be reversed.
pub async fn undo_action(core: &'static Core, undo: crate::action::Undo) -> Result<String, String> {
    crate::action::undo(core, &undo)
}

/// Counts a use of something the window opened by itself.
///
/// Two results are handled entirely in the window and never reach
/// `launch_command`: the clipboard history, which becomes a view rather than
/// a launch, and a quicklink with a hole in it, which takes over the field
/// instead. **Both were therefore invisible to ranking.** `flashrail:clipboard`
/// had never been recorded once, however often it was opened, so it could
/// never rise in the root list and nothing typed at it could ever be learned.
///
/// Separate from `launch_command` rather than folded into it because these
/// genuinely are not launches; what they share is only that they count.
pub async fn record_use(
    core: &'static Core,
    id: String,
    query: Option<String>,
    // Whether the query belongs in the history that Up walks back through.
    //
    // The history is what was typed at the root. A query typed into the emoji
    // picker taught something useful about emoji and nothing about the root
    // list, and offering it back there would recall a search that now finds
    // nothing. Defaults to true, because every other caller is the root.
    history: Option<bool>,
) -> Result<(), String> {
    let now = now_seconds();

    let (path, text) = core.registry.record(move |ranking| {
        ranking.frecency.record(&id, now);

        if let Some(query) = query.as_deref() {
            ranking.frecency.record_query(query, &id, now);
            if history.unwrap_or(true) {
                ranking.frecency.remember(query);
            }
        }

        ranking.path.clone()
    });

    save_ranking_soon(core, &path, text);

    Ok(())
}

/// What was typed before, most recent first.
///
/// For walking back through past queries in an empty field. Only queries that
/// reached something: a launcher offering back the half-finished strings
/// somebody abandoned would mostly be offering them their mistakes.
pub async fn query_history(core: &'static Core) -> Result<Vec<String>, String> {
    Ok(core.registry.ranking().frecency.history().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_fs_path_validation_blocks_wildcards_nul_and_relative() {
        assert!(validate_safe_fs_path("").is_err());
        assert!(validate_safe_fs_path("relative\\file.txt").is_err());
        assert!(validate_safe_fs_path("C:\\Users\\Alice\\*").is_err());
        assert!(validate_safe_fs_path("C:\\Users\\Alice\\?.txt").is_err());
        assert!(validate_safe_fs_path("C:\\ok.txt\0C:\\secret.key").is_err());
        assert!(validate_safe_fs_path("C:\\").is_err());
        assert!(validate_safe_fs_path("C:/").is_err());
        assert!(validate_safe_fs_path("C:\\Users\\Alice\\..\\secret.txt").is_err());
        let ok = validate_safe_fs_path("C:/Users/Alice/note.txt").unwrap();
        assert_eq!(ok.to_string_lossy(), "C:\\Users\\Alice\\note.txt");
        assert!(crate::reach::url("C:\\Windows\\System32\\cmd.exe").is_err());
        assert!(crate::reach::url("\\\\attacker\\share\\payload.exe").is_err());
        assert!(crate::reach::url("https://example.com/docs").is_ok());
    }
}
