//! The command layer for snippets.

use crate::core::Core;
use crate::snippets::placeholder::{self, Context, Expansion};
use crate::snippets::store::{self, Snippet};

/// The snippets, in the order they are shown: most used first.
pub fn list_snippets(core: &'static Core) -> Vec<Snippet> {
    let mut snippets = store::load(&store::path(core));
    snippets.sort_by(|a, b| b.uses.cmp(&a.uses).then_with(|| a.name.cmp(&b.name)));
    snippets
}

/// Adds or replaces one, refusing a keyword another snippet already uses.
pub fn save_snippet(core: &'static Core, snippet: Snippet) -> Result<(), String> {
    let file = store::path(core);
    let mut snippets = store::load(&file);

    if !store::keyword_is_free(&snippets, &snippet.id, &snippet.keyword) {
        return Err(format!(
            "Another snippet already expands on “{}”",
            snippet.keyword.trim()
        ));
    }

    let mut snippet = snippet;
    if snippet.id.is_empty() {
        snippet.id = new_id();
    }
    if snippet.created == 0 {
        snippet.created = now_seconds();
    }

    store::upsert(&mut snippets, snippet);
    store::save(&file, &snippets).map_err(|e| e.to_string())?;

    // Both the hook and the search index cache these, and neither has a route
    // back to the file, so a change has to be pushed to both or a new snippet
    // is invisible to one of them.
    crate::reload_snippets(core);
    Ok(())
}

/// Removes one, from the file, the search index and the keyboard hook.
pub fn delete_snippet(core: &'static Core, id: String) -> Result<(), String> {
    let file = store::path(core);
    let mut snippets = store::load(&file);
    snippets.retain(|snippet| snippet.id != id);

    store::save(&file, &snippets).map_err(|e| e.to_string())?;
    crate::reload_snippets(core);
    Ok(())
}

/// Writes every snippet to a file somebody chooses.
///
/// A dialog rather than a fixed location, because the point of an export is
/// that it goes somewhere the person can find it again.
pub async fn export_snippets(core: &'static Core) -> Result<Option<String>, String> {
    export(core).await
}

/// Writes every snippet to the file the person picks, and says where it went.
///
/// Awaits the picker, on the core's runtime.
pub async fn export(core: &'static crate::core::Core) -> Result<Option<String>, String> {
    let snippets = store::load(&store::path(core));
    if snippets.is_empty() {
        return Err("There are no snippets to export.".to_string());
    }

    let chosen = crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::save_file(
            "Export snippets",
            "snippets.json",
            "Snippets",
            &["json"],
        ),
        crate::pickers::Back::Stay,
    )
    .await
    .path();

    // Nothing chosen is not a failure. Somebody opened the dialog and changed
    // their mind, which is an ordinary thing to do and needs no message.
    let Some(path) = chosen else {
        return Ok(None);
    };

    std::fs::write(&path, super::transfer::to_json(&snippets))
        .map_err(|err| format!("could not write that file: {err}"))?;

    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Reads snippets from a file and folds them into the ones already here.
///
/// Additive, always. Whatever the file contains, every snippet already held is
/// still there afterwards: an import that could quietly delete somebody's
/// collection is not something to offer behind a single button.
pub async fn import_snippets(
    core: &'static Core,
) -> Result<Option<super::transfer::Summary>, String> {
    let chosen = crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::pick_file("Import snippets", "Snippets", &["json"]),
        crate::pickers::Back::Stay,
    )
    .await
    .path();

    let Some(path) = chosen else {
        return Ok(None);
    };

    let text =
        std::fs::read_to_string(&path).map_err(|err| format!("could not read that file: {err}"))?;

    let arriving = super::transfer::parse(&text)?;
    if arriving.is_empty() {
        return Err("That file has no snippets in it.".to_string());
    }

    let file = store::path(core);
    let (merged, summary) = super::transfer::merge(&store::load(&file), arriving, now_seconds());

    store::save(&file, &merged).map_err(|err| err.to_string())?;
    crate::reload_snippets(core);

    Ok(Some(summary))
}

/// The named holes in a snippet, in the order somebody will be asked for them.
///
/// Asked for separately rather than returned with the expansion, because the
/// window has to know what to ask before it can expand anything, and expanding
/// first would mean expanding twice.
pub fn snippet_fields(core: &'static Core, id: String) -> Result<Vec<String>, String> {
    let snippet = store::load(&store::path(core))
        .into_iter()
        .find(|snippet| snippet.id == id)
        .ok_or_else(|| "That snippet no longer exists".to_string())?;

    Ok(placeholder::fields(&snippet.content))
}

/// Fills in a snippet's placeholders, ready to paste or type.
pub fn expand_snippet(
    core: &'static Core,
    id: String,
    values: Option<std::collections::BTreeMap<String, String>>,
) -> Result<Expansion, String> {
    expand_within(core, &id, values, None)
}

/// The expansion, inside a borrow the caller already holds.
///
/// `type_snippet` takes the clipboard before expanding, so that a
/// `{selection}` placeholder's copy and the paste that follows are one borrow
/// with one previous value to put back. Without that the paste borrowed
/// afterwards, read Flashrail's own selection copy as "what was there", and
/// faithfully restored it over the person's real clipboard.
pub fn expand_within(
    core: &'static crate::core::Core,
    id: &str,
    values: Option<std::collections::BTreeMap<String, String>>,
    held: Option<&crate::selection::Held>,
) -> Result<Expansion, String> {
    let file = store::path(core);
    let mut snippets = store::load(&file);

    let snippet = snippets
        .iter_mut()
        .find(|snippet| snippet.id == id)
        .ok_or_else(|| "That snippet no longer exists".to_string())?;

    snippet.uses = snippet.uses.saturating_add(1);
    let content = snippet.content.clone();
    let markup = snippet.html.clone();
    let _ = store::save(&file, &snippets);

    let mut context = context_within(core, &content, held);
    context.fields = values.unwrap_or_default();

    let mut expansion = placeholder::expand(&content, &context);

    /*
     * The formatted version, expanded a second time.
     *
     * The same placeholders in the same context, so the two say the same
     * thing, but **escaped**: a value going into markup is somebody's
     * clipboard or a file name, text that had no idea it was going anywhere
     * near a tag. Without escaping, a clipboard holding `a < b` ends the
     * paragraph it lands in.
     */
    if !markup.trim().is_empty() {
        expansion.html =
            placeholder::expand_with(&markup, &context, &placeholder::escape_markup).text;
    }

    Ok(expansion)
}

/// Expands a snippet and types it where the keyword was.
///
/// Typed rather than pasted, so the clipboard is left exactly as the user had
/// it. A snippet that silently replaced what was on the clipboard would be a
/// poor trade for a few milliseconds.
pub fn type_snippet(core: &'static Core, id: String, backspaces: usize) -> Result<(), String> {
    type_into(core, &id, backspaces)
}

/// Types a snippet where its keyword was: `backspaces` characters taken back,
/// then the expansion typed, or pasted when it is long or formatted.
///
/// What the keyboard hook calls when a keyword is typed, on a thread of its
/// own, since it sends input and waits for the paste to be read.
pub fn type_into(
    core: &'static crate::core::Core,
    id: &str,
    backspaces: usize,
) -> Result<(), String> {
    // One borrow for the whole thing: a `{selection}` placeholder's copy and
    // the paste that may follow. Taken before the expansion so that what it
    // remembers is the person's clipboard, not Flashrail's own copy.
    let held = crate::selection::Held::take(core);
    let expansion = match expand_within(core, id, None, Some(&held)) {
        Ok(expansion) => expansion,
        Err(err) => {
            held.give_back();
            return Err(err);
        }
    };

    #[cfg(windows)]
    {
        crate::snippets::expander::replace(
            &core.expander,
            backspaces,
            &expansion.text,
            &expansion.html,
            held,
        );

        // After the text is in, walk the caret back to where the snippet
        // asked for it.
        if let Some(at) = expansion.cursor {
            let trailing = expansion.text.chars().count().saturating_sub(at);
            crate::snippets::expander::move_caret_back(trailing);
        }
    }

    #[cfg(not(windows))]
    {
        held.give_back();
        let _ = (backspaces, expansion);
    }

    Ok(())
}

/// Everything the placeholders can ask about the world, read through a borrow
/// when the caller holds one.
///
/// The clipboard is only read when the template mentions it: every expansion
/// paying a Win32 round trip for a placeholder almost none of them use would
/// be a poor trade.
///
/// Shared with quicklinks rather than copied, so both speak the same grammar
/// and gain the same tokens at the same time.
///
/// With a borrow, `{clipboard}` is what the borrow remembers rather than what
/// is on the clipboard now, because by the time a `{selection}` has been read
/// the clipboard holds Flashrail's own copy. Without one, a `{selection}` takes a
/// borrow of its own for exactly the copy, so Flashrail's Ctrl+C never stays on
/// the person's clipboard.
pub fn context_within(
    core: &'static crate::core::Core,
    template: &str,
    held: Option<&crate::selection::Held>,
) -> Context {
    let clipboard = if placeholder::needs_clipboard(template) {
        match held {
            Some(held) => held.previous().unwrap_or_default().to_string(),
            None => core
                .platform
                .clipboard_text()
                .ok()
                .flatten()
                .unwrap_or_default(),
        }
    } else {
        String::new()
    };

    let clock = local_clock();
    let (date, time) = (clock.format("YYYY-MM-DD"), clock.format("HH:mm"));

    // Asked for only when the template says so. Reading a selection sends a
    // copy chord and takes the clipboard over for a moment, which is far too
    // rude to do on the chance that a snippet might have wanted it.
    let selection = if placeholder::needs_selection(template) {
        match held {
            Some(held) => held.capture().unwrap_or_default(),
            None => {
                let own = crate::selection::Held::take(core);
                let text = own.capture().unwrap_or_default();
                own.give_back();
                text
            }
        }
    } else {
        String::new()
    };

    Context {
        fields: Default::default(),
        clipboard,
        date,
        time,
        uuid: new_id(),
        // A snippet expands where the caret already is, so there is nowhere
        // to have asked for one. Quicklinks are the caller that fills this.
        query: String::new(),
        selection,
        clock,
    }
}

/// The local time, broken down.
///
/// Read from the system rather than through a date crate: Windows hands back a
/// broken-down local time directly, so the only work left is arranging the
/// numbers, and `Clock::format` is where that happens.
#[cfg(windows)]
fn local_clock() -> placeholder::Clock {
    use windows::Win32::System::SystemInformation::GetLocalTime;

    // SAFETY: fills an owned struct and takes nothing.
    let now = unsafe { GetLocalTime() };

    placeholder::Clock {
        year: now.wYear,
        month: now.wMonth,
        day: now.wDay,
        hour: now.wHour,
        minute: now.wMinute,
        second: now.wSecond,
        weekday: now.wDayOfWeek,
    }
}

#[cfg(not(windows))]
fn local_clock() -> placeholder::Clock {
    placeholder::Clock::default()
}

/// A short unique id, for a snippet and for `{uuid}`.
///
/// Built from the clock and the address of a fresh allocation rather than
/// pulling in a uuid crate: this needs to be unique among a person's few
/// dozen snippets, not globally unique across the internet.
pub fn new_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    let boxed = Box::new(0u8);
    let address = Box::into_raw(boxed) as usize;
    // SAFETY: the pointer came from `Box::into_raw` and is reclaimed once.
    unsafe {
        drop(Box::from_raw(address as *mut u8));
    }

    format!("{nanos:x}{address:x}")
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_do_not_repeat() {
        let ids: std::collections::HashSet<String> = (0..500).map(|_| new_id()).collect();
        assert_eq!(ids.len(), 500, "every id should be distinct");
    }

    #[cfg(windows)]
    #[test]
    fn the_date_and_time_are_the_shapes_the_placeholders_promise() {
        let now = local_clock();
        let date = now.format("YYYY-MM-DD");
        let time = now.format("HH:mm");

        assert_eq!(date.len(), 10, "YYYY-MM-DD, got {date}");
        assert_eq!(date.matches('-').count(), 2);
        assert_eq!(time.len(), 5, "HH:MM, got {time}");
        assert_eq!(time.matches(':').count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn the_clock_is_read_from_the_machine_rather_than_invented() {
        // A default `Clock` formats as year zero, which would look like a
        // working date placeholder while being nothing of the kind.
        let now = local_clock();

        assert!(now.year >= 2024, "year came back as {}", now.year);
        assert!((1..=12).contains(&now.month), "month {}", now.month);
        assert!((1..=31).contains(&now.day), "day {}", now.day);
        assert!(now.hour < 24 && now.minute < 60 && now.second < 60);
        assert!(now.weekday < 7, "weekday {}", now.weekday);
    }
}

/// Expands a snippet with its holes filled in, and pastes it.
///
/// The same thing `flashrail.snippet.paste` does, with the values the launcher
/// collected. A separate command rather than another parameter on the action,
/// because an action takes an object and nothing else: threading a map of
/// answers through the registry would put a snippet's shape into every action
/// that will never have one.
pub async fn paste_snippet_filled(
    core: &'static Core,
    id: String,
    values: std::collections::BTreeMap<String, String>,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let expansion = expand_snippet(core, id, Some(values))?;
        core.platform
            .set_clipboard_text(&expansion.text)
            .map_err(|err| format!("Could not copy the snippet: {err}"))
    })
    .await
    .map_err(|err| format!("Could not prepare the snippet: {err}"))??;

    crate::dictation::paste::deliver(core).await;
    Ok("Pasted".to_string())
}
