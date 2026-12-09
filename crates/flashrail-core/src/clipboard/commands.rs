//! The command layer for clipboard history.

use base64::Engine;

use crate::clipboard::kind::Kind;
use crate::clipboard::monitor::{now_seconds, Clipboard};
use crate::clipboard::store::Entry;
use crate::core::Core;

/// How many rows a query returns. The list is virtualized, but a query that
/// walked a hundred thousand rows on every keystroke would not be.
const LIMIT: usize = 400;

/// The history, or why there is none: it did not open when the core was built.
fn history(core: &'static Core) -> Result<&'static Clipboard, String> {
    core.clipboard_history
        .as_ref()
        .ok_or_else(|| "clipboard history is not running".to_string())
}

/// One entry plus everything the preview pane shows about it.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    #[serde(flatten)]
    pub entry: Entry,
    /// A PNG data URI, for an image entry.
    pub image: Option<String>,
    /// The source application's icon, as a data URI.
    ///
    /// Resolved here rather than stored: an icon changes when the application
    /// updates, and the path is the durable thing to keep.
    pub app_icon: Option<String>,
}

/// One entry plus raw PNG bytes for the native GPUI preview pane, skipping the
/// base64 round-trip for screenshots and source application icons.
#[derive(Debug, Clone)]
pub struct RawDetail {
    pub entry: Entry,
    /// Raw PNG bytes for an image entry.
    pub image_png: Option<Vec<u8>>,
    /// Raw PNG bytes for the source application's icon.
    pub app_icon_png: Option<Vec<u8>>,
}

pub fn clipboard_search(
    core: &'static Core,
    query: String,
    kind: Option<String>,
) -> Result<Vec<Entry>, String> {
    let clipboard = history(core)?;
    let filter = kind.as_deref().filter(|k| *k != "all").map(Kind::from_str);

    // `tag:work` narrows to the collection of that name, which is what a tag
    // is here: collections were already a many-to-many grouping, so a tag is
    // the same thing spelled the way snippets and quicklinks spell it.
    let (rest, tag) = crate::registry::tag_operator(&query);
    let store = clipboard.store();

    let Some(tag) = tag else {
        return store.search(&query, filter, LIMIT).map_err(|e| e.to_string());
    };

    let Some(collection) = store.collection_named(&tag).map_err(|e| e.to_string())? else {
        return Ok(Vec::new());
    };

    let needle = rest.trim().to_ascii_lowercase();
    let entries = store
        .collection_entries(collection)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|entry| filter.is_none_or(|kind| entry.kind == kind))
        .filter(|entry| {
            needle.is_empty()
                || entry.text.to_ascii_lowercase().contains(&needle)
                || entry
                    .title
                    .as_deref()
                    .is_some_and(|title| title.to_ascii_lowercase().contains(&needle))
        })
        .take(LIMIT)
        .collect();

    Ok(entries)
}

/// One entry in full, with its image when it has one.
///
/// Separate from the list because a listing of four hundred rows must not
/// carry four hundred screenshots with it.
pub fn clipboard_entry(core: &'static Core, id: i64) -> Result<Option<Detail>, String> {
    let clipboard = history(core)?;
    // The window asks for exactly the row it is showing, once, as the
    // selection settles. That makes this the one place that already knows
    // which entry somebody is looking at, and the count cap needs to know so
    // it does not delete that row out from under them. Nothing new crosses
    // the boundary to say so.
    clipboard.now_viewing(id);

    let store = clipboard.store();
    let Some(entry) = store.get(id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };

    let image = if entry.kind == Kind::Image {
        store.blob(id).map_err(|e| e.to_string())?.map(|bytes| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        })
    } else {
        None
    };

    let app_icon = entry
        .app_path
        .as_deref()
        .and_then(|path| core.icons.data_uri(path));

    Ok(Some(Detail {
        entry,
        image,
        app_icon,
    }))
}

/// One entry in full, with raw PNG bytes for its image and source app icon.
///
/// Marks the entry as currently viewed so retention caps do not evict it out
/// from under the user while the preview pane is open.
pub fn clipboard_entry_raw(core: &'static Core, id: i64) -> Result<Option<RawDetail>, String> {
    let clipboard = history(core)?;
    clipboard.now_viewing(id);

    let store = clipboard.store();
    let Some(entry) = store.get(id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };

    let image_png = if entry.kind == Kind::Image {
        store.blob(id).map_err(|e| e.to_string())?
    } else {
        None
    };

    let app_icon_png = entry
        .app_path
        .as_deref()
        .and_then(|path| core.icons.data_uri(path))
        .and_then(|uri| crate::launcher::marks::png_of(&uri));

    Ok(Some(RawDetail {
        entry,
        image_png,
        app_icon_png,
    }))
}

/// Puts an entry back on the clipboard and pastes it into whatever has focus.
///
/// The launcher is dismissed first: it is frontmost right now, and a paste
/// aimed at it would land in the search field.
pub async fn clipboard_paste(
    core: &'static Core,
    id: i64,
    paste: bool,
    // Put back only the text, dropping any formatting that was kept. This is
    // the reason formatting is worth storing at all: without it, "paste as
    // plain text" is not an option anybody can offer, because everything
    // already is plain.
    //
    // The window sends `plainText`; Tauri matches it to this name.
    plain_text: Option<bool>,
) -> Result<(), String> {
    let plain = plain_text.unwrap_or(false);
    let clipboard = history(core)?;

    // What this entry actually is, decided in one place. An image row's text
    // is a caption, so anything that reads `entry.text` and copies it hands
    // back the words "Image 1920x1080" instead of the picture.
    let payload = {
        let store = clipboard.store();
        let payload = crate::clipboard::write::payload_for(&store, id, plain)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "That entry is no longer in the history".to_string())?;
        store.touch(id, now_seconds()).map_err(|e| e.to_string())?;
        payload
    };

    // The watcher would otherwise see Flashrail's own write and move the entry to
    // the top of the history, reordering the list under the user's hands.
    // Reserved for exactly this write, and taken back if the write fails: a
    // reservation nothing consumes swallows the user's next real copy.
    clipboard.own_write(|| {
        let mut board = crate::clipboard::write::PlatformBoard(&*core.platform);
        crate::selection::traced("paste history entry", || {
            crate::clipboard::write::put(&mut board, &payload)
        })
    })?;

    if !paste {
        return Ok(());
    }

    // The same step aside and settle the dictation paste needs: writing and
    // immediately pasting races the target application's read of the clipboard.
    crate::dictation::paste::deliver(core).await;
    Ok(())
}

pub fn clipboard_pin(core: &'static Core, id: i64, pinned: bool) -> Result<(), String> {
    history(core)?
        .store()
        .set_pinned(id, pinned)
        .map_err(|e| e.to_string())
}

pub fn clipboard_delete(core: &'static Core, id: i64) -> Result<(), String> {
    history(core)?.store().delete(id).map_err(|e| e.to_string())
}

/// Empties the history. Pinned entries survive unless `everything`.
pub fn clipboard_clear(core: &'static Core, everything: bool) -> Result<usize, String> {
    history(core)?
        .store()
        .clear(everything)
        .map_err(|e| e.to_string())
}

pub fn clipboard_count(core: &'static Core) -> Result<i64, String> {
    history(core)?.store().count().map_err(|e| e.to_string())
}

/// What was last declined for looking like a credential, if anything.
pub fn clipboard_last_skipped(core: &'static Core) -> Option<crate::clipboard::monitor::Skipped> {
    history(core).ok()?.last_skipped()
}

/// Clears the last declined credential notice once dismissed in the UI.
pub fn clipboard_dismiss_skipped(core: &'static Core) {
    if let Ok(clipboard) = history(core) {
        clipboard.clear_skipped();
    }
}

/// Records what is on the clipboard now, credential-looking or not.
///
/// The way back when the detector was wrong. Nothing was held anywhere to make
/// this work: the entry is still on the clipboard, so this reads it again.
pub fn clipboard_keep_current(core: &'static Core) -> Result<(), String> {
    crate::clipboard::monitor::keep_current(core).map(|_| ())
}

/// Several entries joined into one piece of text.
///
/// Built from ids rather than in the window from rows it already has, because
/// the list the user picked from is not necessarily the list still on screen:
/// a filter, a new copy or a deletion can have changed it in between. Reading
/// the entries again means the result is what was chosen.
pub fn clipboard_merge(core: &'static Core, ids: Vec<i64>, separator: String) -> Result<String, String> {
    history(core)?
        .store()
        .merge(&ids, &separator)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "nothing left to merge".to_string())
}

// ------------------------------------------------------------- collections

pub fn clipboard_collections(
    core: &'static Core,
) -> Result<Vec<crate::clipboard::store::Collection>, String> {
    history(core)?.store().collections().map_err(|e| e.to_string())
}

/// Makes a collection, or returns the one already called that.
pub fn clipboard_create_collection(core: &'static Core, name: String) -> Result<i64, String> {
    if name.trim().is_empty() {
        return Err("a collection needs a name".to_string());
    }

    history(core)?
        .store()
        .create_collection(&name, now_seconds())
        .map_err(|e| e.to_string())
}

pub fn clipboard_rename_collection(core: &'static Core, id: i64, name: String) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("a collection needs a name".to_string());
    }

    history(core)?
        .store()
        .rename_collection(id, &name)
        .map_err(|e| e.to_string())
}

/// Removes a collection. The entries in it are untouched.
pub fn clipboard_delete_collection(core: &'static Core, id: i64) -> Result<(), String> {
    history(core)?
        .store()
        .delete_collection(id)
        .map_err(|e| e.to_string())
}

/// Puts entries into a collection, keeping the order they were given in.
pub fn clipboard_add_to_collection(
    core: &'static Core,
    collection: i64,
    ids: Vec<i64>,
) -> Result<usize, String> {
    history(core)?
        .store()
        .add_to_collection(collection, &ids)
        .map_err(|e| e.to_string())
}

pub fn clipboard_remove_from_collection(
    core: &'static Core,
    collection: i64,
    id: i64,
) -> Result<(), String> {
    history(core)?
        .store()
        .remove_from_collection(collection, id)
        .map_err(|e| e.to_string())
}

/// What is in a collection, in the order it was arranged.
pub fn clipboard_collection_entries(core: &'static Core, collection: i64) -> Result<Vec<Entry>, String> {
    history(core)?
        .store()
        .collection_entries(collection)
        .map_err(|e| e.to_string())
}
