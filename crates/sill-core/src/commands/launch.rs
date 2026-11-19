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
use tauri::{AppHandle, Manager, State};

use crate::action::{ActionCtx, ActionRegistry};
use crate::object::Object;
use crate::registry;
use crate::state::{
    now_seconds, save_ranking_soon, CatalogState, PrefsState, RegistryState, MOVED_TO,
};

/// Runs a command from the root list.
///
/// Frecency is recorded before the action runs rather than after, so a command
/// that fails still counts as chosen. The user picked it; that is the signal
/// being learned, not whether it worked.
#[tauri::command]
pub(crate) async fn launch_command(
    app: AppHandle,
    state: State<'_, RegistryState>,
    id: String,
    // What was in the field when this was chosen, so Sill can learn the
    // user's own shorthand for it. Typing `ggm` and choosing Gmail says
    // something the id alone cannot: not "Gmail is popular" but "`ggm` means
    // Gmail". Optional, because a launch can come from places with no query.
    query: Option<String>,
) -> Result<LaunchedCommand, String> {
    // Everything a search could have offered, not just the index. A snippet,
    // a quicklink and Sill's own settings are all things the launcher shows
    // and none of them are in `commands`.
    let record = state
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
        let (path, text) = state.record(move |ranking| {
            ranking.frecency.record(&id, now);

            // The query as it was typed, not as it was matched. The shorthand
            // is the thing worth learning; the full name teaches nothing.
            if let Some(query) = query.as_deref() {
                ranking.frecency.record_query(query, &id, now);
                ranking.frecency.remember(query);
            }

            ranking.path.clone()
        });

        save_ranking_soon(crate::core::of(&app), &path, text);
    }

    let object = Object::from_record(&record)
        .ok_or_else(|| format!("{} is a kind of thing Sill cannot act on", record.title))?;

    let actions = app.state::<ActionRegistry>();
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
        .perform(&ActionCtx::new(crate::core::of(&app)), action.as_ref(), &object)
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
        crate::system::toggle_state(
            &record.entrypoint,
            &crate::system::live(&app.state::<crate::state::Fresh<crate::system::Live>>()),
        )
    } else {
        None
    };

    Ok(LaunchedCommand {
        // Empty rather than absent: the window has always read this as a
        // string and an extension command is the only thing that fills it.
        session: outcome.session.unwrap_or_default(),
        title: record.title,
        extension_title: record.extension_title,
        mode: record.mode,
        message: outcome.message,
        toggle,
    })
}

/// What the UI needs to show once a command is running.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LaunchedCommand {
    pub session: String,
    pub title: String,
    pub extension_title: String,
    /// "view" or "no-view"; the UI stays at the root list for no-view.
    pub mode: String,
    /// What the action said it did, in one line.
    pub message: String,
    /// Where a switch is now, for a row that stays on screen showing it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle: Option<bool>,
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
        "Action.OpenInBrowser" | "Action.Open" => &[ProcessLaunch],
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
#[tauri::command]
pub(crate) async fn perform_builtin(
    app: AppHandle,
    session: String,
    tag: String,
    props: Value,
) -> Result<String, String> {
    {
        let core = crate::core::of(&app);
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
            crate::core::of(&app)
                .platform
                .set_clipboard_text(&content)
                .map_err(|e| e.to_string())?;
            Ok("Copied".to_string())
        }

        "Action.OpenInBrowser" | "Action.Open" => {
            let target = props
                .get("url")
                .or_else(|| props.get("target"))
                .and_then(Value::as_str)
                .ok_or_else(|| "that action carried nothing to open".to_string())?;

            // An extension wrote this. `Action.Open` carries a path as often
            // as an address, so both shapes are allowed and only the schemes
            // Sill opens get through.
            let target = crate::reach::target(target)?;

            crate::core::of(&app)
                .platform
                .open(&target, None)
                .map_err(|e| e.to_string())?;
            Ok("Opened".to_string())
        }

        "Action.Paste" => {
            let content = text_of(props.get("content"))
                .ok_or_else(|| "that action carried nothing to paste".to_string())?;
            crate::core::of(&app)
                .platform
                .set_clipboard_text(&content)
                .map_err(|e| e.to_string())?;

            // It said "paste injection is not built yet" and only copied,
            // which was honest at the time and is no longer true: the same
            // synthetic input dictation has always used does this.
            crate::dictation::paste::deliver(crate::core::of(&app));
            Ok("Pasted".to_string())
        }

        other => Err(format!("{other} is not a built-in Sill can perform")),
    }
}

/// An object the window is pointing at.
///
/// The window echoes back the fields Rust already sent it in a search result
/// rather than inventing any, which is what lets a file work: a file result
/// comes from Everything at query time and was never in the index, so there
/// is nothing to look it up in.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ObjectRef {
    id: String,
    mode: String,
    /// The result's `entrypoint`: a path, a panel, a stored id, a value.
    target: String,
    title: String,
}

impl ObjectRef {
    fn into_object(self) -> Result<Object, String> {
        let kind = crate::object::ObjectKind::from_mode(&self.mode)
            .ok_or_else(|| format!("{} is a kind of thing Sill cannot act on", self.title))?;

        Ok(Object {
            kind,
            id: self.id,
            target: self.target,
            title: self.title,
            mode: self.mode,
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
#[tauri::command]
pub(crate) async fn search_destinations(
    prefs: State<'_, PrefsState>,
    catalog: State<'_, CatalogState>,
    state: State<'_, RegistryState>,
    query: String,
    // What is being moved, so its own folder can be left out.
    source: String,
) -> Result<Vec<registry::SearchResult>, String> {
    let already_in = std::path::PathBuf::from(&source)
        .parent()
        .map(|parent| parent.to_string_lossy().to_string())
        .unwrap_or_default();

    let recent = { state.ranking().frecency.recent_with_prefix(MOVED_TO, 8) };

    // Always. These are read off the disk rather than looked up, so a folder
    // made a minute ago is here even though no index has seen it yet, and a
    // folder somebody just made is exactly the one they are about to move
    // something into.
    let close_by = crate::files_ops::likely_destinations(recent, std::path::Path::new(&source));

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

        let settings = prefs.inner.lock().await.files.clone();
        let wanted = settings.max_results as usize;

        // Then the index, for everywhere else on the machine. Sill's own only:
        // the whole-volume indexer answers with files as well and cannot be
        // asked for folders alone, so it would spend a search returning things
        // that cannot be a destination.
        let found = catalog
            .inner
            .load()
            .search(typed, wanted, &settings.only_in);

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
        .filter(|folder| folder != &already_in)
        .map(|folder| registry::SearchResult::from_record(registry::destination_record(&folder)))
        .collect())
}

/// Reads the words out of the last picture copied.
///
/// The row in the list and the key bound to it both end here, through the same
/// action and the same idea of which picture is meant. Screenshot with the
/// shortcut Windows already has, then ask for the words.
#[tauri::command]
pub(crate) async fn extract_text_from_last_image(app: AppHandle) -> Result<String, String> {
    let object = crate::bindings::last_image(crate::core::of(&app))?;

    let registry = app.state::<ActionRegistry>();
    let action = registry
        .get("sill.extractText")
        .ok_or_else(|| "text recognition is not available".to_string())?;

    let outcome = registry
        .perform(&ActionCtx::new(crate::core::of(&app)), action.as_ref(), &object)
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
#[tauri::command]
pub(crate) async fn actions_for(
    actions: State<'_, ActionRegistry>,
    prefs: State<'_, crate::state::PrefsState>,
    mode: String,
    object: Option<ObjectRef>,
) -> Result<Vec<crate::action::ActionInfo>, String> {
    // The chords come along with the list rather than being asked for
    // separately: a second call would be a second opinion about what Ctrl+
    // Shift+C does, and this one is already made per selection change.
    //
    // The names come with them for the same reason, and because the two are
    // read under one lock rather than two.
    let (keys, aliases) = {
        let held = prefs.inner.lock().await;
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
#[tauri::command]
pub(crate) async fn run_action(
    app: AppHandle,
    action: String,
    object: ObjectRef,
    argument: Option<String>,
) -> Result<crate::action::Outcome, String> {
    let object = object.into_object()?;

    let registry = app.state::<ActionRegistry>();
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
            &ActionCtx::answering(crate::core::of(&app), argument),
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
#[tauri::command]
pub(crate) async fn undo_action(
    app: AppHandle,
    undo: crate::action::Undo,
) -> Result<String, String> {
    crate::action::undo(crate::core::of(&app), &undo)
}

/// Counts a use of something the window opened by itself.
///
/// Two results are handled entirely in the window and never reach
/// `launch_command`: the clipboard history, which becomes a view rather than
/// a launch, and a quicklink with a hole in it, which takes over the field
/// instead. **Both were therefore invisible to ranking.** `sill:clipboard`
/// had never been recorded once, however often it was opened, so it could
/// never rise in the root list and nothing typed at it could ever be learned.
///
/// Separate from `launch_command` rather than folded into it because these
/// genuinely are not launches; what they share is only that they count.
#[tauri::command]
pub(crate) async fn record_use(
    app: AppHandle,
    state: State<'_, RegistryState>,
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

    let (path, text) = state.record(move |ranking| {
        ranking.frecency.record(&id, now);

        if let Some(query) = query.as_deref() {
            ranking.frecency.record_query(query, &id, now);
            if history.unwrap_or(true) {
                ranking.frecency.remember(query);
            }
        }

        ranking.path.clone()
    });

    save_ranking_soon(crate::core::of(&app), &path, text);

    Ok(())
}

/// What was typed before, most recent first.
///
/// For walking back through past queries in an empty field. Only queries that
/// reached something: a launcher offering back the half-finished strings
/// somebody abandoned would mostly be offering them their mistakes.
#[tauri::command]
pub(crate) async fn query_history(state: State<'_, RegistryState>) -> Result<Vec<String>, String> {
    Ok(state.ranking().frecency.history().to_vec())
}
