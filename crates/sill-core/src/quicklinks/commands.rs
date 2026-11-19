//! What the launcher and the settings window can ask of quicklinks.

use tauri::AppHandle;

use crate::quicklinks::resolve;
use crate::quicklinks::store::{self, Quicklink};
use crate::snippets::commands::context;

/// Everything saved, newest first.
#[tauri::command]
pub fn list_quicklinks(app: AppHandle) -> Vec<Quicklink> {
    let dir = store::data_dir(crate::core::of(&app));
    store::load(&store::path(&dir))
}

/// Adds or replaces one, and returns the saved list.
///
/// Upsert rather than separate add and update, because the editor does not
/// know which it is doing: a link being edited and a link being created are
/// the same form with the same fields.
#[tauri::command]
pub fn save_quicklink(app: AppHandle, link: Quicklink) -> Result<Vec<Quicklink>, String> {
    let dir = store::data_dir(crate::core::of(&app));
    let path = store::path(&dir);
    let mut links = store::load(&path);

    let mut link = link;
    if link.id.is_empty() {
        link.id = crate::snippets::commands::new_id();
        link.created = crate::now_seconds();
    }

    match links.iter().position(|existing| existing.id == link.id) {
        Some(at) => {
            // Kept from the stored copy: the editor never sees these, and
            // taking them from the form would reset a link's history every
            // time somebody fixed a typo in its name.
            link.uses = links[at].uses;
            link.created = links[at].created;
            links[at] = link;
        }
        None => links.insert(0, link),
    }

    store::save(&path, &links).map_err(|e| format!("Could not save the quicklink: {e}"))?;
    crate::reload_index(crate::core::of(&app));
    Ok(links)
}

#[tauri::command]
pub fn delete_quicklink(app: AppHandle, id: String) -> Result<Vec<Quicklink>, String> {
    let dir = store::data_dir(crate::core::of(&app));
    let path = store::path(&dir);
    let mut links = store::load(&path);
    links.retain(|link| link.id != id);

    store::save(&path, &links).map_err(|e| format!("Could not save the quicklinks: {e}"))?;
    crate::reload_index(crate::core::of(&app));
    Ok(links)
}

/// Opens one, with `query` filling `{query}`.
///
/// Returns the resolved target so the caller can show what it opened, which
/// is the only way to tell a link that went somewhere unexpected from one
/// that did not open at all.
#[tauri::command]
pub fn open_quicklink(app: AppHandle, id: String, query: String) -> Result<String, String> {
    let dir = store::data_dir(crate::core::of(&app));
    let path = store::path(&dir);
    let mut links = store::load(&path);

    let at = links
        .iter()
        .position(|link| link.id == id)
        .ok_or_else(|| "That quicklink no longer exists".to_string())?;

    let link = links[at].clone();
    let mut filled = context(&app, &link.link);
    filled.query = query;
    let target = resolve::resolve(&link.link, &filled);

    open(
        crate::core::of(&app),
        &target,
        &link.open_with,
        &link.allowed_scheme,
    )?;

    links[at].uses += 1;
    if let Err(err) = store::save(&path, &links) {
        // A use count is not worth failing an open over.
        crate::say!("could not record the quicklink use: {err}");
    }

    Ok(target)
}

/// Hands the target to a specific application, or to the shell.
///
/// Checked first, and checked here rather than at the editor, because a
/// quicklink does not have to have been typed by the person opening it:
/// `import_quicklinks` reads a file anybody can write, and a `javascript:`
/// link in one runs in whatever browser is default the moment somebody picks
/// the row. The named-application branch needs it just as much; passing an
/// address as an argument does not make it text.
fn open(
    core: &crate::core::Core,
    target: &str,
    open_with: &str,
    allowed_scheme: &str,
) -> Result<(), String> {
    let allowed = Some(allowed_scheme.trim()).filter(|scheme| !scheme.is_empty());
    let target = crate::reach::target_allowing(target, allowed)?;
    let target = target.as_str();

    if open_with.trim().is_empty() {
        return core
            .platform
            .open(target, None)
            .map_err(|e| format!("Could not open {target}: {e}"));
    }

    // Named application: passed as an argument rather than through the shell,
    // so a target containing `&` or a space reaches the browser whole.
    crate::helper::spawn_person(crate::helper::Spec::person(open_with).arg(target))
        .map(|_| ())
        .map_err(|e| format!("Could not open {target} with {open_with}: {e}"))
}

/// The scheme a link would need allowing for, or nothing.
///
/// Asked by the editor when the link field is left, so the switch appears
/// only for a link it means something for. Rust answers because Rust is
/// what refuses at open time, and an editor with its own idea of the list
/// would drift from it.
#[tauri::command]
pub fn quicklink_scheme_to_allow(link: String) -> Option<String> {
    crate::reach::scheme_to_allow(&link)
}

/// Writes every quicklink to a file, and says where it went.
///
/// A dialog rather than a fixed location, because the point of an export is
/// that it goes somewhere the person can find it again.
#[tauri::command]
pub fn export_quicklinks(app: AppHandle) -> Result<Option<String>, String> {
    let core = crate::core::of(&app);
    let links = store::load(&store::path(&store::data_dir(core)));
    if links.is_empty() {
        return Err("There are no quicklinks to export.".to_string());
    }

    let chosen = crate::presenter::ask_and_wait(
        core,
        crate::presenter::DialogRequest::save_file(
            "Export quicklinks",
            "quicklinks.json",
            "Quicklinks",
            &["json"],
        ),
    )
    .path();

    // Nothing chosen is not a failure. Somebody opened the dialog and changed
    // their mind, which is an ordinary thing to do and needs no message.
    let Some(path) = chosen else {
        return Ok(None);
    };

    std::fs::write(&path, super::transfer::to_json(&links))
        .map_err(|err| format!("could not write that file: {err}"))?;

    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Reads quicklinks from a file and folds them into the ones already here.
///
/// Additive, always. Whatever the file contains, every link already held is
/// still there afterwards: an import that could quietly delete somebody's set
/// is not something to offer behind a single button.
#[tauri::command]
pub fn import_quicklinks(app: AppHandle) -> Result<Option<super::transfer::Summary>, String> {
    let chosen = crate::presenter::ask_and_wait(
        crate::core::of(&app),
        crate::presenter::DialogRequest::pick_file("Import quicklinks", "Quicklinks", &["json"]),
    )
    .path();

    let Some(path) = chosen else {
        return Ok(None);
    };

    let text =
        std::fs::read_to_string(&path).map_err(|err| format!("could not read that file: {err}"))?;

    let arriving = super::transfer::parse(&text)?;
    if arriving.is_empty() {
        return Err("That file has no quicklinks in it.".to_string());
    }

    let file = store::path(&store::data_dir(crate::core::of(&app)));
    let (merged, summary) =
        super::transfer::merge(&store::load(&file), arriving, crate::state::now_seconds());

    store::save(&file, &merged).map_err(|err| err.to_string())?;
    crate::reload_quicklinks(crate::core::of(&app));

    Ok(Some(summary))
}
