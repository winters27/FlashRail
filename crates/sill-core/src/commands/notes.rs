//! The notes window's side of the boundary.
//!
//! Three adapters over [`crate::notes`] and one function that puts the window
//! on screen. Everything that decides lives there: what a note is called, which
//! ones a query asks for, and what happens to the file when it cannot be read.
//!
//! Nothing here caches. The service holds the list once it has been read and
//! these commands ask it, so the window and the launcher are looking at one
//! answer rather than two copies of it.

use tauri::{AppHandle, Manager, State};

use crate::notes::Note;
use crate::state::{now_seconds, PrefsState};

/**
Puts the notes window up on one note.

The note is carried in the route, so the window opens on it whether it is new
or already open; one window, for a prototype. Built on demand by whatever
draws it: a window nobody has opened should cost nothing, and this one is
behind a switch that is off.
*/
pub fn show_note(core: &'static crate::core::Core, id: &str) -> Result<(), String> {
    core.shell
        .open(crate::presenter::Window::Note, &format!("note?id={id}"))
        .map_err(|err| format!("could not show the notes window: {err}"))
}

/// Whether notes are switched on.
///
/// Asked by every command here for the reason the actions ask it: these are
/// reachable by anything that can invoke, and a prototype behind a switch has
/// to be behind it on every path.
async fn switched_on(prefs: &State<'_, PrefsState>) -> Result<(), String> {
    if prefs.inner.lock().await.general.notes {
        return Ok(());
    }

    Err("Notes are switched off.".to_string())
}

/// One note, or nothing if it has been forgotten since the window opened.
#[tauri::command]
pub(crate) async fn note_read(
    app: AppHandle,
    prefs: State<'_, PrefsState>,
    id: String,
) -> Result<Option<Note>, String> {
    switched_on(&prefs).await?;
    let core = crate::core::of(&app);
    Ok(core.notes.one(core, &id))
}

/**
Saves what is in the window.

Returns the note rather than nothing, because a note that did not exist a
moment ago now has an id and the window needs it: without that, a second save
of a note the window thought was new would make a second note.
*/
#[tauri::command]
pub(crate) async fn note_write(
    app: AppHandle,
    prefs: State<'_, PrefsState>,
    id: String,
    text: String,
) -> Result<Note, String> {
    switched_on(&prefs).await?;
    let core = crate::core::of(&app);
    core.notes.write(core, &id, &text, now_seconds())
}

/// Removes one.
///
/// `false` when there was nothing to remove, which is not an error: two
/// deletes of the same note end in the state that was asked for.
#[tauri::command]
pub(crate) async fn note_forget(
    app: AppHandle,
    prefs: State<'_, PrefsState>,
    id: String,
) -> Result<bool, String> {
    switched_on(&prefs).await?;
    let core = crate::core::of(&app);
    core.notes.forget(core, &id)
}
