//! What the About and Advanced panels report.

use std::collections::BTreeMap;

use crate::core::Core;
use crate::registry::CommandRecord;
use crate::state::data_dir;

/// What the About and Advanced panels report.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    pub version: String,
    pub data_dir: String,
    /// Number of entries currently held by FlashRail's native file index.
    pub file_index_entries: u64,
    /// Whether the native file index has settled and is ready to answer queries.
    pub file_index_ready: bool,
    pub indexed_commands: usize,
    /// Distinct entries that have ever been launched.
    pub launched_entries: usize,
    /// One per installed extension, with how many commands it contributes.
    pub extensions: Vec<ExtensionInfo>,
    /// Whether the machine has the interpreter extensions run in.
    ///
    /// Reported rather than discovered on first use. Extensions are Node
    /// programs, which is a requirement nothing in the application had ever
    /// mentioned: the first sign of it was a spawn failing with "the system
    /// cannot find the file specified", naming a file the person reading it
    /// had never heard of.
    pub node_installed: bool,
    /// How many entries each source contributed, for the Sources panel.
    pub by_source: Vec<SourceCount>,
    /// Whether Flashrail believes the keyboard hook is installed.
    ///
    /// Believing is the operative word, and why the count beside it exists.
    pub keyboard_hook_installed: bool,
    /// Keystrokes that hook has actually been called for.
    ///
    /// **Installed with this stuck at zero is the signature of a hook Windows
    /// removed**, which it does silently to any low-level hook whose callback
    /// runs long, and which leaves snippet expansion, the hyper key and
    /// double-tap all dead at once with nothing to look at. The dictation hook
    /// reports the same pair for the same reason.
    pub keyboard_keys_seen: u64,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ExtensionInfo {
    pub id: String,
    pub title: String,
    pub commands: usize,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SourceCount {
    pub mode: String,
    pub count: usize,
}

pub async fn diagnostics(core: &'static Core) -> Result<Diagnostics, String> {
    Ok(gather(core))
}

/// The same reading, for whoever wants it without being a command.
///
/// Split out so the export bundle and the settings panel report one set of
/// facts. Two gatherers would drift, and a bundle that disagreed with the
/// screen the person is looking at is worse than no bundle.
pub fn gather(core: &'static Core) -> Diagnostics {
    let index = core.registry.index();
    let ranking = core.registry.ranking();

    /*
     * Asked before the record is built, and asked of the expander rather than
     * of the preferences: whether the hook is installed is a fact about the
     * machine, and the whole point of reporting it is that it can disagree
     * with what the settings say.
     */
    let hook = crate::snippets::expander::facts(&core.expander);

    Diagnostics {
        version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: core.paths.data_dir().to_string_lossy().into_owned(),
        file_index_entries: core.file_index.entry_count(),
        file_index_ready: core.file_index.is_settled() || core.file_index.entry_count() > 0,
        indexed_commands: index.commands.len(),
        launched_entries: ranking.frecency.len(),
        // Asked live for the same reason Everything is: somebody can install
        // Node while Flashrail is open, and the panel showing this is exactly where
        // they would look afterwards.
        node_installed: crate::host::node(core).is_some(),
        extensions: extension_summary(&index.commands),
        by_source: source_summary(&index.commands),
        keyboard_hook_installed: hook.0,
        keyboard_keys_seen: hook.1,
    }
}

/**
Writes everything Flashrail knows about itself into one file that can be sent.

The transport half of [`crate::bundle`], which owns the shape and, more to the
point, owns what is left out. Everything here is gathering: what the settings
panels already show, what `timing` measured, what the status surface is
reporting, the log, and the crash file if there is one. The command hands those
to `assemble` and writes the answer.

Written into the data folder rather than offered as a save dialog, because the
folder already has an "Open folder" button beside it and because a person who
has just been asked for diagnostics should be able to read the file before
deciding to send it. Opening it is the last thing this does, for the same
reason.
*/
pub async fn export_diagnostics(core: &'static Core) -> Result<String, String> {
    let facts = gather(core);
    let report = core.timings.report();
    let dir = data_dir(core);

    let troubles = core.status.all();

    // Read rather than remembered. The log is the file this is about and it is
    // still being appended to; anything cached would be the wrong end of it.
    let log = crate::log::path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();

    let crash = crate::log::crash_path().and_then(|path| std::fs::read_to_string(path).ok());

    let scrub = crate::bundle::Scrub::new(crate::reach::home().as_deref());
    let budgets = crate::bundle::budgets(crate::bundle::private_bytes(), &report);

    let by_source: Vec<(String, usize)> = facts
        .by_source
        .iter()
        .map(|source| (source.mode.clone(), source.count))
        .collect();

    let extensions: Vec<(String, String, usize)> = facts
        .extensions
        .iter()
        .map(|one| (one.id.clone(), one.title.clone(), one.commands))
        .collect();

    let text = crate::bundle::assemble(&crate::bundle::Parts {
        version: &facts.version,
        when: &crate::bundle::when(),
        level: crate::log::level(),
        facts: &readings(&facts),
        budgets: &budgets,
        by_source: &by_source,
        extensions: &extensions,
        timings: &report,
        troubles: &troubles,
        crash: crash.as_deref(),
        log: &log,
        scrub: &scrub,
    });

    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let path = dir.join(format!(
        "flashrail-diagnostics-{}.txt",
        crate::bundle::filed()
    ));
    std::fs::write(&path, text).map_err(|e| e.to_string())?;

    let shown = path.to_string_lossy().into_owned();
    crate::say!("wrote a diagnostic bundle");

    // Opened so it can be read before it is sent. A failure to open is not a
    // failure to export: the file is written and its path is on screen.
    let _ = crate::reach::open(core, &shown, None);

    Ok(shown)
}

/// The plain facts, in the order somebody reads them.
///
/// Named here rather than in `bundle` because these are this application's
/// facts and that module is about the shape and the scrubbing. The data folder
/// is included and is scrubbed on the way out, since the path is the one thing
/// in this list that says whose machine it is.
fn readings(facts: &Diagnostics) -> Vec<(&'static str, String)> {
    vec![
        (
            "Processors",
            std::thread::available_parallelism()
                .map(|count| count.to_string())
                .unwrap_or_else(|_| "unknown".to_string()),
        ),
        ("Data folder", facts.data_dir.clone()),
        (
            "File index",
            format!(
                "{} ({} entries)",
                yes_no(facts.file_index_ready, "ready", "indexing"),
                facts.file_index_entries,
            ),
        ),
        (
            "Extensions (Node)",
            yes_no(facts.node_installed, "installed", "not installed"),
        ),
        (
            "Keyboard hook",
            format!(
                "{}, {} keys seen",
                yes_no(facts.keyboard_hook_installed, "installed", "not installed"),
                facts.keyboard_keys_seen,
            ),
        ),
        ("Entries indexed", facts.indexed_commands.to_string()),
        ("Entries ever launched", facts.launched_entries.to_string()),
    ]
}

fn yes_no(state: bool, yes: &str, no: &str) -> String {
    if state { yes } else { no }.to_string()
}

/// Installed extensions, in display order, with their command counts.
pub(crate) fn extension_summary(commands: &[CommandRecord]) -> Vec<ExtensionInfo> {
    let mut seen: BTreeMap<&str, (&str, usize)> = BTreeMap::new();

    for command in commands {
        // Only extension commands have a mode a host would run; everything
        // else is a shortcut, an executable or a settings page.
        if command.mode != "view" && command.mode != "no-view" {
            continue;
        }
        let entry = seen
            .entry(&command.extension)
            .or_insert((&command.extension_title, 0));
        entry.1 += 1;
    }

    seen.into_iter()
        .map(|(id, (title, commands))| ExtensionInfo {
            id: id.to_string(),
            title: title.to_string(),
            commands,
        })
        .collect()
}

/// How many entries each source contributed.
pub(crate) fn source_summary(commands: &[CommandRecord]) -> Vec<SourceCount> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for command in commands {
        *counts.entry(command.mode.as_str()).or_default() += 1;
    }

    let mut out: Vec<SourceCount> = counts
        .into_iter()
        .map(|(mode, count)| SourceCount {
            mode: mode.to_string(),
            count,
        })
        .collect();

    // Largest first: the useful question is which source dominates the index.
    out.sort_by(|a, b| b.count.cmp(&a.count));
    out
}
