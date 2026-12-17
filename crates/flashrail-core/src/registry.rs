//! What the launcher can run, and how it decides what to show first.
//!
//! Two concerns that only make sense together: the set of installed commands,
//! and the ranking that turns a half-typed query into the one the user meant.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// One runnable command, as written by `scripts/build-extension.mjs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRecord {
    /// `<extension>:<command>`, stable across rebuilds and used as the
    /// frecency key.
    pub id: String,
    pub extension: String,
    pub extension_title: String,
    pub command: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub description: String,
    pub mode: String,
    pub entrypoint: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    /// A file to pull an icon from, when it differs from the launch target.
    ///
    /// An Apps folder entry launches by AppUserModelID but may still have a
    /// real executable behind it, and a packaged app has neither.
    #[serde(default)]
    pub icon: Option<String>,
    /// Whether this row is a switch, and which way it is set.
    ///
    /// `None` for everything that is not one, which is nearly everything. A
    /// row that carries this draws as a control rather than as a command:
    /// pressing it flips the thing and leaves the launcher where it is, so the
    /// state can be seen changing and changed again.
    ///
    /// Filled at search time rather than when the index is built. What a
    /// switch is set to is a fact about the moment it is looked at, and a
    /// value written into the index would be whatever it was at the last scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle: Option<bool>,
    /// The settings panel this belongs to, for anything Flashrail owns.
    ///
    /// Carries the panel's drawn icon out to the launcher, so "Dictate" and
    /// "Dictation Vocabulary" arrive under the same mark they wear in
    /// settings. Set here rather than mapped in the frontend, because the
    /// answer is a fact about the command and would otherwise be maintained
    /// in two places that drift.
    #[serde(default)]
    pub panel: Option<String>,
    /// What `getPreferenceValues()` answers with, from the manifest.
    ///
    /// Only extension commands have any, so it is skipped when empty rather
    /// than writing `{}` beside every one of the thousand-odd applications in
    /// the index cache.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub preferences: serde_json::Value,
    /// What an extension's manifest declared, for the rows that came from one.
    ///
    /// `None` for everything else, which is nearly every row in the index: a
    /// thousand applications, the settings, the emoji. One optional field
    /// rather than two empty vectors, so a row that is not an extension says
    /// so once and a field added here later is one line at each of the sixteen
    /// places a record is built rather than two.
    ///
    /// Boxed because it is absent almost always and the index is held in
    /// memory; an empty `Option<Box<_>>` is a pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<Box<Declared>>,
    /// Words that find the row below every name match, `;`-separated and never shown: a
    /// settings row's Windows keywords and the names its ids carried before (SECTION-CS2 4.3).
    /// Empty for every other row.
    #[serde(default, skip_serializing_if = "no_tuning")]
    pub tuning: Box<str>,
}

fn no_tuning(tuning: &Box<str>) -> bool {
    tuning.is_empty()
}

/// The parts of a manifest a running command still needs.
///
/// `CommandRecord::preferences` is what `getPreferenceValues()` answers with;
/// this is the declaration behind it, and a screen that lets somebody change
/// one needs the whole thing: the type decides which control to draw,
/// `required` decides whether an empty field is a problem, and `title` is what
/// to call it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Declared {
    /// Every setting this command has, the extension's own first.
    pub preferences: Vec<crate::extension_install::Preference>,
    /// Which of those the command declared itself.
    ///
    /// The list above is merged, and once merged there is no telling an
    /// extension-wide API key from one command's own page size. The difference
    /// decides where a value is stored: an extension's is set once and read by
    /// every command, and a command's belongs to that command. Names rather
    /// than a flag on each preference, so the type stays the manifest's shape.
    pub own: Vec<String>,
    /// What the command asks for before it starts.
    ///
    /// Raycast collects these in the launcher's own bar and hands them to the
    /// command as `props.arguments`. Recorded here because the manifest is
    /// read once, at install, and the launcher cannot go back for it.
    pub arguments: Vec<crate::extension_install::Argument>,
    /// The kinds of thing this command declared it can be run on.
    ///
    /// Empty for every command that is only a command, which is nearly all of
    /// them. A non-empty list makes this command a row in the action panel of
    /// everything of those kinds, through
    /// [`crate::actions::extension::contributed`].
    ///
    /// Names rather than `ObjectKind`s, and that is not laziness. This is
    /// written into the extension index on disk and read back by whatever
    /// build of Flashrail runs next; a strongly typed field that fails to parse
    /// takes the whole record with it, and a command would stop existing
    /// because of a word in an optional list. A name this build does not know
    /// is dropped when the actions are built, which leaves the command
    /// runnable with only its contribution missing. Nothing reaches here by
    /// accident either: installing refuses a kind it has never heard of, by
    /// name.
    pub acts_on: Vec<String>,
}

/// A command plus why it placed where it did.
///
/// Internal to ranking. What crosses the IPC boundary is [`SearchResult`],
/// which is a good deal smaller.
#[derive(Debug, Clone)]
pub struct RankedCommand {
    pub command: CommandRecord,
    pub score: i64,
    /// Indices into `title` that matched, so the UI can highlight them.
    pub matched: Vec<usize>,
    /// How this result was reached.
    ///
    /// Kept past the sort because two searches are merged in the window and
    /// the merge has to know which of them found something the user actually
    /// named. Never sent: only the answer to [`is_strong`] crosses the wire.
    pub class: MatchClass,
}

/// One result, as the window receives it.
///
/// Separate from [`CommandRecord`] because the two are answering different
/// questions. The record is what ranking needs, and it carries the fields that
/// make matching work: `description`, `keywords`, and the score itself. **None
/// of those are ever read by the frontend**, and flattening the whole record
/// onto the wire meant sending every one of them for every result.
///
/// This is rule 9's domain/DTO split, applied at the one place it pays for
/// itself: this type is serialised on every keystroke.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub id: String,
    pub extension: String,
    pub extension_title: String,
    pub title: String,
    pub subtitle: String,
    pub mode: String,
    pub entrypoint: String,
    /// Only when it differs from `entrypoint`.
    ///
    /// Most entries take their icon from the thing they launch, and the window
    /// already falls back to `entrypoint` when this is absent. Sending the
    /// same path twice per row was the single largest field in the payload,
    /// and paths are the longest strings a result carries.
    pub icon: Option<String>,
    pub panel: Option<String>,
    /// Whether this row is a switch, and which way it is set.
    ///
    /// Filled in when the results are built rather than carried by the index:
    /// what a switch is set to is a fact about the moment somebody looks at
    /// it, and a value from the last scan would be a guess.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toggle: Option<bool>,
    /// Indices into `title` that matched, so the UI can highlight them.
    pub matched: Vec<usize>,
    /// The name the user gave this, when they gave it one.
    ///
    /// Shown on the row, which is the only way an alias is discoverable: a
    /// name nobody can see is one nobody remembers they set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// The heading to file this row under, when it is not its kind's.
    ///
    /// Absent on almost every row, which is why it is skipped rather than
    /// sent as null: the window groups by mode, and for a list of things
    /// that is right. A row that leads because of *when* it was used rather
    /// than *what* it is has to say so, or a folder opened a minute ago is
    /// filed under Files at the top of the list and reads as a stray.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    /// Whether the query named this rather than merely fitting it.
    ///
    /// The window runs more than one search and shows the answers in one list,
    /// so it needs to know which results were found by name. Without it, a
    /// query that nothing in the index really matches still buries an emoji
    /// somebody typed the name of under eighty near-misses.
    ///
    /// Absent rather than false on the wire. Most results in a long list are
    /// not strong, and this is serialised on every keystroke.
    #[serde(skip_serializing_if = "is_not_strong")]
    pub strong: bool,
    /// Whether the user taught this command to lead for the query (`MatchClass::Learned`).
    #[serde(default, skip_serializing_if = "is_not_strong")]
    pub learned: bool,
}

/// Whether to leave `strong` out of the payload.
fn is_not_strong(strong: &bool) -> bool {
    !*strong
}

impl From<RankedCommand> for SearchResult {
    fn from(ranked: RankedCommand) -> Self {
        let RankedCommand {
            command,
            matched,
            class,
            // Ranking is finished by the time this conversion happens, and the
            // order results arrive in is the only thing the UI needs to know
            // about it.
            score: _,
        } = ranked;

        // `command.command` is not here on purpose. It is the manifest name a
        // command was declared under, which matching uses and nothing in the
        // window ever reads.
        let icon = command.icon.filter(|icon| *icon != command.entrypoint);

        Self {
            id: command.id,
            extension: command.extension,
            extension_title: command.extension_title,
            title: command.title,
            subtitle: command.subtitle,
            mode: command.mode,
            entrypoint: command.entrypoint,
            icon,
            // Set for a Windows switch and nothing else, and set by whoever
            // is about to draw the row rather than by the index, because how
            // a switch is set is a fact about right now.
            toggle: command.toggle,
            panel: command.panel,
            matched,
            // Filled by the caller, which is the only place that knows them.
            alias: None,
            heading: None,
            strong: is_strong(class),
            learned: class == MatchClass::Learned,
        }
    }
}

impl SearchResult {
    /// A result for something that was never ranked.
    ///
    /// The switcher's empty query, where enumeration order is already the
    /// answer. Going through `RankedCommand` would mean inventing a score to
    /// throw away and claiming a match that never happened.
    pub fn from_record(command: CommandRecord) -> Self {
        let icon = command.icon.filter(|icon| *icon != command.entrypoint);

        Self {
            id: command.id,
            extension: command.extension,
            extension_title: command.extension_title,
            title: command.title,
            subtitle: command.subtitle,
            mode: command.mode,
            entrypoint: command.entrypoint,
            icon,
            // Set for a Windows switch and nothing else, and set by whoever
            // is about to draw the row rather than by the index, because how
            // a switch is set is a fact about right now.
            toggle: command.toggle,
            panel: command.panel,
            // Nothing was typed, so nothing matched.
            matched: Vec::new(),
            alias: None,
            heading: None,
            // Nothing was typed, so nothing was named.
            strong: false,
            learned: false,
        }
    }
}

/// Turns a discovered application into a registry entry.
///
/// An app is just another thing you can launch, so it is expressed as a
/// `CommandRecord` with `mode: "app"` rather than as a parallel type. Search,
/// ranking and frecency then apply to apps and commands identically, with no
/// second code path to keep in step.
pub fn app_record(name: &str, path: &str, icon: Option<String>, kind: &str) -> CommandRecord {
    app_entry(name, path, icon, "app", kind)
}

/// The row for a program WinGet installed: mode `cli` for a console program, which opens in a
/// terminal of its own, and `app` for one with a window of its own.
pub fn winget_record(app: &crate::apps::AppRecord) -> CommandRecord {
    let console = app.winget.as_ref().is_some_and(|tool| tool.console);
    app_entry(
        &app.name,
        &app.path,
        app.icon_source.clone(),
        if console { "cli" } else { "app" },
        crate::apps::categorize(app),
    )
}

/// A bare executable found on `%PATH%`.
///
/// Kept distinct from an application because there are an order of magnitude
/// more of them and they are mostly command-line tools. Same launch path, but
/// ranked below real applications so a CLI utility never displaces the app
/// someone was reaching for.
pub fn executable_record(name: &str, path: &str, kind: &str) -> CommandRecord {
    let mut record = app_entry(name, path, Some(path.to_string()), "exe", kind);

    // Where it is, because that is the only thing telling two of them apart.
    // A machine with three Pythons on PATH shows three identical rows without
    // it, and which one runs is decided by an order nobody can see.
    //
    // Applications are left blank on purpose: there is one Chrome, its
    // category already shows on the right, and a path under every row is a
    // second line of noise for a question nobody asked.
    record.subtitle = path.to_string();
    record
}

fn app_entry(
    name: &str,
    path: &str,
    icon: Option<String>,
    mode: &str,
    kind: &str,
) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        id: format!("app:{path}"),
        extension: "app".to_string(),
        extension_title: kind.to_string(),
        command: name.to_string(),
        title: name.to_string(),
        subtitle: String::new(),
        description: String::new(),
        mode: mode.to_string(),
        entrypoint: path.to_string(),
        keywords: Vec::new(),
        icon,
        // A Windows application, not one of Flashrail's panels.
        toggle: None,
        panel: None,
        // Only extension commands carry any.
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// Reads the previously scanned index.
///
/// Discovery costs a PowerShell round trip and a few thousand filesystem
/// calls, which is a second or so of the launcher being half-populated on
/// every start. The cache makes the full list available immediately; the scan
/// still runs behind it and replaces this with fresh results.
/// The index, with each id appearing once.
///
/// Every source above is already deduplicated in whatever terms suit it:
/// extension indexes by id, applications by name and by the binary they run.
/// Nothing looked at the finished list, and that gap is what let four Windows
/// settings pages into the index under one id.
///
/// An id is not a label. It is what an alias, a hotkey, a hidden entry and a
/// frecency score are all keyed on, so two rows sharing one id share all four:
/// running either promotes both, hiding either hides both. It is also the
/// identity the result list is drawn by, where a repeat is not a duplicated row
/// but a thrown error that costs the whole list.
///
/// So it is checked in the two places an index can arrive from, a fresh scan
/// and the cache the last one left, and nowhere else has to remember to. The
/// first of a repeated id wins, because sources are added in order of how much
/// they are trusted: Flashrail's own commands, then installed extensions, then the
/// catalog, then whatever was found on disk.
pub fn one_per_id(records: Vec<CommandRecord>) -> Vec<CommandRecord> {
    let before = records.len();
    let mut seen = std::collections::HashSet::with_capacity(before);

    let out: Vec<CommandRecord> = records
        .into_iter()
        .filter(|record| seen.insert(record.id.clone()))
        .collect();

    if out.len() != before {
        crate::say!(
            "{} entries were left out for sharing an id with an earlier one",
            before - out.len()
        );
    }

    out
}

/// How the cache is kept. See `json_store` for what each part buys.
///
/// The only store that does not keep an unreadable file aside. There is
/// nothing in a cache the scan behind it does not produce again a second
/// later, so keeping copies of torn ones would accumulate half a megabyte at a
/// time for nothing.
///
/// The version is what a cache most wants and had least: `CommandRecord` has
/// required fields and no catch-all, so a cache written by a build whose shape
/// has since changed was read back as records missing whatever moved. Bumping
/// the version retires the whole file instead, and `load_list` covers the
/// narrower case of one bad record among thousands.
const CACHE_SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Around,
    layout: crate::json_store::Layout::Compact,
    unreadable: crate::json_store::Unreadable::Overwrite,
    what: "the index cache",
};

pub fn load_cache(path: &Path) -> Vec<CommandRecord> {
    // Checked on the way in as well as on the way out. A cache written before
    // the scan enforced this is still on disk, and is read at every start until
    // the first rescan finishes behind it.
    one_per_id(crate::json_store::load_list(path, &CACHE_SCHEMA))
}

/// Writes the index for the next start.
pub fn save_cache(path: &Path, commands: &[CommandRecord]) -> std::io::Result<()> {
    match cache_text(commands) {
        Some(text) => write_cache(path, &text),
        None => Ok(()),
    }
}

/// The index as text, ready to be written by somebody who is not holding a lock.
///
/// `None` when it will not serialise, which is not a thing that happens and is
/// still not worth writing an empty cache over: a missing cache costs a slower
/// next start, and an empty one would be read as an index with nothing in it.
pub fn cache_text(commands: &[CommandRecord]) -> Option<String> {
    crate::json_store::to_text(&commands, &CACHE_SCHEMA).ok()
}

/// Puts an already-serialised index on disk.
///
/// Staged and renamed. Half a megabyte written in place is half a megabyte of
/// window in which the file is neither the old index nor the new one, and what
/// is read back from a torn one is an empty root list on the next start.
pub fn write_cache(path: &Path, text: &str) -> std::io::Result<()> {
    crate::json_store::write_text(path, text)
}

/// Where the scanned index is cached, given the app's data directory.
pub fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("index-cache.json")
}

/// Flashrail's own commands.
///
/// These are the things the launcher can do to itself. They belong in the root
/// list rather than behind a shortcut: a setting nobody can find is a setting
/// nobody has.
pub fn builtins() -> Vec<CommandRecord> {
    let mut rows = vec![
        builtin(
            "settings",
            "general",
            "FlashRail Settings",
            "Hotkey, appearance, sources and file search",
            &["preferences", "options", "configure", "hotkey"],
        ),
        marked(
            "mark:reindex",
            "reload",
            "advanced",
            "Reload FlashRail Index",
            "Rescan applications, settings and shortcuts",
            &["refresh", "rescan", "reindex"],
        ),
        builtin(
            "snippets",
            "snippets",
            "Snippets",
            "Saved text, expanded by keyword or pasted from here",
            &["snippet", "template", "expand", "abbreviation", "text"],
        ),
        marked(
            "mark:arrangements",
            "save-workspace",
            "advanced",
            "Save Workspace",
            "Remember where every window is, to put them back later",
            &[
                "workspace",
                "layout",
                "arrange",
                "save",
                "windows",
                "session",
            ],
        ),
        builtin(
            "widgets",
            "widgets",
            "Widgets",
            "The clock, a world clock, the weather, and what is playing",
            &[
                "widget",
                "clock",
                "time",
                "world",
                "cities",
                "zone",
                "weather",
                "temperature",
                "forecast",
                "dashboard",
            ],
        ),
        marked(
            "mark:undo",
            "undo-last",
            "advanced",
            "Undo Last Action",
            "Take back the last thing Flashrail did that can be taken back",
            &["undo", "revert", "back", "mistake", "reverse"],
        ),
        builtin(
            "store",
            "extensions",
            "Extension Store",
            "Browse Raycast extensions and install them",
            &[
                "extension",
                "store",
                "raycast",
                "browse",
                "install",
                "add",
                "plugin",
                "marketplace",
                "catalog",
                "discover",
                "search",
            ],
        ),
        marked(
            "mark:widgets",
            "store-widgets",
            "extensions",
            "Widget Store",
            "Find widgets for the launcher's row and add them",
            &[
                "widget",
                "widgets",
                "store",
                "row",
                "add",
                "gallery",
                "browse",
                "install",
                "tile",
                "card",
            ],
        ),
        builtin(
            "store-updates",
            "extensions",
            "Update Extensions",
            "Check which installed extensions have a newer version",
            &[
                "extension",
                "update",
                "upgrade",
                "outdated",
                "newer",
                "version",
                "store",
                "refresh",
            ],
        ),
        marked(
            "mark:extensions",
            "install-extension",
            "advanced",
            "Install Extension",
            "Build a Raycast extension from a folder and add its commands",
            &[
                "extension",
                "raycast",
                "add",
                "plugin",
                "import",
                "build",
                "folder",
            ],
        ),
        builtin(
            "quicklinks",
            "quicklinks",
            "Quicklinks",
            "Saved links that take what you type",
            &["link", "url", "bookmark", "search", "open", "web"],
        ),
        builtin(
            "clipboard",
            "clipboard",
            "Clipboard History",
            "Everything you have copied, searchable",
            &["paste", "copy", "history", "recent", "pasteboard"],
        ),
        builtin(
            "ask",
            "ai",
            "AI Chat",
            "Talk to a model that can see this machine, with room to think",
            &[
                "ai",
                "chat",
                "ask",
                "conversation",
                "model",
                "question",
                "talk",
                "assistant",
            ],
        ),
        builtin(
            "conversations",
            "ai",
            "Past Conversations",
            "Every AI chat you have had, to reopen or forget",
            &[
                "ask",
                "ai",
                "chat",
                "history",
                "conversation",
                "asked",
                "model",
                "answer",
            ],
        ),
        builtin_wearing(
            "quit-all",
            &task_manager_icon(),
            "Quit All Applications",
            "Ask every open program to close, the way its own close button does",
            &[
                "quit",
                "close",
                "all",
                "everything",
                "apps",
                "programs",
                "windows",
                "exit",
            ],
        ),
        marked(
            "mark:confetti",
            "confetti",
            "general",
            "Confetti",
            "Celebrate with a burst of confetti",
            &["confetti", "celebrate", "party", "hooray", "yay"],
        ),
        marked(
            "mark:qr",
            "read-qr",
            "screenshot",
            "Read a QR Code",
            "Drag a box over a code on screen and copy what it says",
            &["qr", "code", "barcode", "scan", "decode", "read", "square"],
        ),
        marked(
            "mark:colour",
            "pick-colour",
            "screenshot",
            "Pick a Colour",
            "Click any pixel on screen and copy it as hex",
            &[
                "colour",
                "color",
                "pick",
                "picker",
                "eyedropper",
                "dropper",
                "hex",
                "pixel",
                "sample",
                "swatch",
            ],
        ),
        marked(
            "mark:crop",
            "capture-area",
            "clipboard",
            "Capture Area",
            "Drag a rectangle and copy it",
            &[
                "screenshot",
                "screen",
                "shot",
                "grab",
                "snip",
                "region",
                "area",
                "crop",
                "capture",
            ],
        ),
        marked(
            "mark:crop",
            "capture-last-region",
            "screenshot",
            "Capture Last Region",
            "Take the last captured area again",
            &[
                "screenshot",
                "screen",
                "shot",
                "repeat",
                "last",
                "region",
                "area",
                "capture",
                "again",
            ],
        ),
        marked(
            "mark:crop",
            "capture-delay-3",
            "screenshot",
            "Capture in 3 Seconds",
            "Count down 3 seconds, then capture an area",
            &[
                "screenshot",
                "delay",
                "delayed",
                "timer",
                "countdown",
                "3s",
                "3 seconds",
                "after",
                "capture",
            ],
        ),
        marked(
            "mark:crop",
            "capture-delay-5",
            "screenshot",
            "Capture in 5 Seconds",
            "Count down 5 seconds, then capture an area",
            &[
                "screenshot",
                "delay",
                "delayed",
                "timer",
                "countdown",
                "5s",
                "5 seconds",
                "after",
                "capture",
            ],
        ),
        marked(
            "mark:crop",
            "capture-delay-10",
            "screenshot",
            "Capture in 10 Seconds",
            "Count down 10 seconds, then capture an area",
            &[
                "screenshot",
                "delay",
                "delayed",
                "timer",
                "countdown",
                "10s",
                "10 seconds",
                "after",
                "capture",
            ],
        ),
        marked(
            "mark:crop",
            "capture-scroll",
            "clipboard",
            "Capture Scrolling Area",
            "Capture and stitch a long scrolling page or window",
            &[
                "scroll",
                "scrolling",
                "long",
                "stitch",
                "full page",
                "screenshot",
                "capture",
            ],
        ),
        marked(
            "mark:screen",
            "record-area",
            "clipboard",
            "Record Screen Video",
            "Record a screen area as MP4 with hardware encoding",
            &[
                "record",
                "video",
                "mp4",
                "screen recorder",
                "capture",
                "clip",
                "ffmpeg",
            ],
        ),
        marked(
            "mark:screen",
            "record-gif",
            "clipboard",
            "Record Screen GIF",
            "Record a screen area as a high-quality two-pass GIF",
            &["record", "gif", "animation", "screen recorder", "capture"],
        ),
        marked(
            "mark:markup",
            "annotate-last-recording",
            "screenshot",
            "Annotate Last Recording",
            "Draw on the newest screen recording and export an annotated clip",
            &[
                "annotate",
                "recording",
                "video",
                "markup",
                "draw",
                "edit",
                "clip",
                "mp4",
                "last",
            ],
        ),
        marked(
            "mark:screen",
            "capture-screen",
            "clipboard",
            "Capture Whole Screen",
            "Copies everything on every display",
            &[
                "screenshot",
                "screen",
                "shot",
                "grab",
                "fullscreen",
                "display",
                "capture",
            ],
        ),
        marked(
            "mark:markup",
            "mark-up",
            "clipboard",
            "Mark Up Last Image",
            "Draw on the last picture you copied",
            &[
                "annotate",
                "markup",
                "draw",
                "arrow",
                "highlight",
                "redact",
                "blur",
                "screenshot",
                "edit image",
            ],
        ),
        builtin(
            "extract-text",
            // Filed with the clipboard, because that is where the picture it
            // reads comes from and where the words it finds go.
            "clipboard",
            "Extract Text from Image",
            "Reads the words out of the last picture you copied",
            &[
                "ocr",
                "text",
                "read",
                "recognise",
                "recognize",
                "image",
                "picture",
                "screenshot",
                "scan",
                "copy text",
            ],
        ),
        // Wearing the volume mixer's own mark rather than a panel's.
        //
        // What it opens is a list of Windows' audio sessions, not one of
        // Flashrail's settings pages, and a row wearing the settings gear would say
        // it belongs to Flashrail. Same rule the switches follow.
        builtin_wearing(
            "appVolume",
            &mixer_icon(),
            "App Volume",
            "Turn one program down without turning everything down",
            &[
                "volume", "mixer", "app", "program", "per app", "mute", "loud", "quiet", "sound",
                "audio",
            ],
        ),
        // Behind a row of its own for the reason App Volume is: the list is
        // built by walking every process on the machine, and the root list runs
        // on every keystroke whether or not anybody asked about processes.
        //
        // Wearing Task Manager's own mark rather than a panel's, because what
        // it shows belongs to Windows.
        builtin_wearing(
            "processes",
            &task_manager_icon(),
            "Processes",
            "What is running, what it costs, and how to end it",
            &[
                "process", "task", "memory", "ram", "kill", "quit", "end", "running", "usage",
                "manager",
            ],
        ),
        /*
         * The buttons of the window somebody was just in.
         *
         * Behind a row of its own for a stronger version of the reason
         * Processes is: reading a window's controls crosses into another
         * program's process, and against a Firefox-family browser the first
         * such read switches that browser's accessibility engine on for good.
         * On every keystroke of the root list that would be a launcher
         * interrogating whatever is behind it. See `controls.rs`.
         *
         * Wearing the shell's keyboard mark, because what this is for is
         * reaching a button without a mouse, and the row that says so at a
         * glance is a keyboard.
         */
        builtin_wearing(
            "controls",
            &keyboard_icon(),
            "Press On Screen",
            "Find a button in the window you were in and press it",
            &[
                "control",
                "button",
                "press",
                "click",
                "checkbox",
                "menu",
                "toolbar",
                "tab",
                "keyboard",
                "mouseless",
                "accessibility",
                "ui",
            ],
        ),
        // Wearing the shell's padlock rather than a settings gear, for the
        // reason the switches do: what it changes is whether the machine is
        // being recorded, not a preference about how Flashrail looks.
        //
        // `imageres.dll,54` is the same padlock Lock Screen uses, and it is
        // deliberately the same one: both rows are "stop, somebody might be
        // watching".
        builtin_wearing(
            PRIVATE_MODE,
            &padlock_icon(),
            "Private Mode",
            "Pause the clipboard history, dictation and screen capture",
            &[
                "private",
                "privacy",
                "pause",
                "incognito",
                "record",
                "recording",
                "clipboard",
                "dictation",
                "screenshot",
                "capture",
                "secret",
                "password",
                "share",
                "screen share",
                "meeting",
            ],
        ),
        // The open bindings as switches, the list D293 describes until the native Settings
        // window draws it: each says whether it opens Flashrail now, and Enter flips it.
        builtin(
            WINDOWS_KEY,
            "general",
            "Open Flashrail with the Windows key",
            "Tap it on its own; every Windows key shortcut still works",
            &[
                "windows key",
                "win key",
                "start menu",
                "start",
                "summon",
                "shortcut",
                "hotkey",
                "open",
                "launch",
            ],
        ),
        builtin(
            ALT_SPACE,
            "general",
            "Open Flashrail with Alt + Space",
            "Also works with a program run as administrator in front",
            &[
                "alt space",
                "summon",
                "shortcut",
                "hotkey",
                "open",
                "launch",
            ],
        ),
        builtin(
            "emoji",
            "emoji",
            "Emoji",
            "Search every emoji by name and paste one",
            &[
                "emoji", "symbol", "smiley", "face", "icon", "unicode", "reaction",
            ],
        ),
        builtin(
            "dictate",
            "dictation",
            "Dictate",
            "Start a dictation without the hotkey",
            &[
                "voice",
                "speech",
                "talk",
                "transcribe",
                "microphone",
                "whisper",
            ],
        ),
        builtin(
            "dictation-history",
            "dictation",
            "Dictation History",
            "Every transcript, newest first",
            &["voice", "speech", "transcripts", "past", "log"],
        ),
        builtin(
            "last-transcription",
            "dictation",
            "Get Last Transcription",
            "Copy the most recent transcript",
            &["voice", "speech", "again", "repeat", "copy"],
        ),
        builtin(
            "vocabulary",
            "dictation",
            "Dictation Vocabulary",
            "Words and names dictation should always get right",
            &["voice", "speech", "terms", "jargon", "names"],
        ),
    ];

    // Folded in rather than kept apart, so a system switch ranks, takes an
    // alias, takes a hotkey and can be hidden exactly like every other row.
    rows.extend(system_commands());
    rows
}

/// The system switches, as rows.
///
/// Titles name the action rather than the state, so nothing here has to ask
/// the machine what it is currently doing. A row reading "Unmute" would need
/// the audio endpoint queried to know whether to say it, and the index is
/// built at startup and searched on every keystroke: neither is a place to put
/// a COM round trip for a word.
///
/// What actually happened is said afterwards instead. "Sound off" once it is
/// off is better than "Unmute" beforehand, because it is a fact rather than a
/// prediction, and it is right even when something else changed it in between.
///
/// Keywords carry the words people reach for. Somebody wanting silence types
/// "mute" or "quiet", somebody going away types "lock", and neither should
/// have to learn what Flashrail decided to call it.
fn system_commands() -> Vec<CommandRecord> {
    // Windows' own icons, from the programs that own each switch. A speaker
    // from the volume mixer, the personalisation applet's monitor, and the
    // shell's padlock. Nothing drawn here: the point of these rows is that
    // they change Windows rather than Flashrail, and wearing Flashrail's gear would say
    // the opposite.
    //
    // The padlock is `imageres.dll,54`, which is a resource reference of the
    // kind Windows writes everywhere and `icons` now reads. Chosen by
    // extracting the range and looking at it rather than by trusting a number
    // from somewhere.
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let audio = mixer_icon();
    let theme = format!(r"{root}\System32\themecpl.dll");
    let padlock = padlock_icon();
    let network = format!(r"{root}\System32\ncpa.cpl");
    /*
     * Index 2, and the index is the whole point.
     *
     * `bthprops.cpl` with no index means index 0, and index 0 of that file is
     * a **yellow warning triangle**. So the Bluetooth switch sat in the list
     * wearing an error sign on a machine where nothing was wrong.
     *
     * Index 2 is the Bluetooth glyph. It was found by extracting all three and
     * looking at them, which is the only way that works: the file's icons come
     * back at 386, 2887 and 426 bytes, so the smallest is the triangle and the
     * second smallest is the right one. Size does not say which is which.
     */
    let bluetooth = format!(r"{root}\System32\bthprops.cpl,2");
    /*
     * Two marks for five rows, and which row gets which is the meaning.
     *
     * `shell32.dll,27` is the red power symbol Windows has used for ending a
     * session since it had a Start menu, and `shell32.dll,25` is the moon over
     * a monitor it uses for standby. So the three rows that close everything
     * wear the one that means stop and the two that put the machine down for a
     * while wear the one that means it is coming back.
     *
     * Found by extracting them and looking, the way the Bluetooth index above
     * had to be. There is no power icon anywhere in `imageres.dll`, which is
     * where the rest of these come from, and the numbering of `shell32.dll` is
     * not something to take on trust from a web page.
     */
    let power_icon = format!(r"{root}\System32\shell32.dll,27");
    let standby = format!(r"{root}\System32\shell32.dll,25");

    let mut rows = vec![
        system_switch(
            "system.volume.up",
            &audio,
            "Volume Up",
            "Ten percent louder",
            &["louder", "sound", "audio", "increase", "system"],
        ),
        system_switch(
            "system.volume.down",
            &audio,
            "Volume Down",
            "Ten percent quieter",
            &["quieter", "sound", "audio", "decrease", "lower", "system"],
        ),
        system_switch(
            "system.volume.half",
            &audio,
            "Volume 50%",
            "Sets the volume to half",
            &["half", "sound", "audio", "system"],
        ),
        system_switch(
            "system.volume.max",
            &audio,
            "Volume 100%",
            "Sets the volume to full",
            &["full", "max", "loud", "sound", "audio", "system"],
        ),
        system_switch(
            "system.mute",
            &audio,
            "Toggle Mute",
            "Silences Windows, or brings the sound back",
            &[
                "mute", "unmute", "silence", "quiet", "sound", "audio", "system",
            ],
        ),
        system_switch(
            "system.theme",
            &theme,
            "Toggle Dark Mode",
            "Switches Windows between light and dark",
            &[
                "dark",
                "light",
                "theme",
                "appearance",
                "night",
                "mode",
                "system",
            ],
        ),
        system_switch(
            "system.lock",
            &padlock,
            "Lock Screen",
            "Locks Windows straight away",
            &["lock", "away", "screen", "afk", "system"],
        ),
        /*
         * The bin, filed with the switches and asked about like the power
         * commands.
         *
         * The subtitle says what pressing it does rather than what is in
         * there, and that is the same rule the switches follow: a row that
         * carried the size would need the shell queried while the index is
         * being built and again on every keystroke that matched it. What is in
         * there is read once, at the moment somebody presses Enter, and it is
         * the question that says it.
         *
         * The keywords are narrow on purpose. "delete" and "clear" are words
         * people type about all sorts of things, and a row that empties the
         * recycle bin turning up in those searches is a row somebody arrows
         * onto by accident.
         */
        system_switch(
            crate::actions::EMPTY_RECYCLE_BIN,
            &recycle_bin_icon(),
            "Empty Recycle Bin",
            "Permanently deletes everything in it, on every drive",
            &["recycle", "bin", "trash", "empty", "system"],
        ),
    ];

    /*
     * The five ways to end a session, each of which stops to ask first.
     *
     * Walked out of `Power::ALL` rather than written out, because the enum is
     * what the action dispatches on and a row written here with an id nobody
     * recognises is a row that does nothing. The match is exhaustive, so a
     * sixth way to switch a machine off cannot be added to the enum and
     * forgotten here: it stops compiling until it has a title and the words
     * somebody would type to find it.
     *
     * The keywords are deliberately narrow. Every other row on this list takes
     * whatever synonyms might help; these take the ones that mean this and
     * nothing else, because a word that is loosely related brings a row that
     * closes everything into a search that was about something else.
     */
    for power in crate::system::Power::ALL {
        use crate::system::Power;

        let (icon, title, subtitle, keywords): (&str, &str, &str, &[&str]) = match power {
            Power::Sleep => (
                &standby,
                "Sleep",
                "Suspends the machine, leaving everything open",
                &["sleep", "suspend", "standby", "power", "system"],
            ),
            Power::Hibernate => (
                &standby,
                "Hibernate",
                "Writes memory to disk and switches off",
                &["hibernate", "hibernation", "suspend", "power", "system"],
            ),
            Power::SignOut => (
                &power_icon,
                "Sign Out",
                "Closes everything and returns to the sign-in screen",
                &[
                    "sign out", "signout", "log off", "logoff", "log out", "logout", "session",
                    "user", "power", "system",
                ],
            ),
            Power::Restart => (
                &power_icon,
                "Restart",
                "Closes everything and starts Windows again",
                &["restart", "reboot", "power", "system"],
            ),
            Power::Shutdown => (
                &power_icon,
                "Shut Down",
                "Closes everything and switches the machine off",
                &[
                    "shut down",
                    "shutdown",
                    "power off",
                    "poweroff",
                    "turn off",
                    "power",
                    "system",
                ],
            ),
        };

        rows.push(system_switch(power.id(), icon, title, subtitle, keywords));
    }

    /*
     * One row per thing sound can come out of.
     *
     * Built here, when the index is, so they cost nothing per keystroke. The
     * price is that plugging in headphones does not add a row until the next
     * scan, which is the trade the whole index makes.
     *
     * The one in use is still listed. Choosing it is a no-op that says which
     * it is, and hiding it would mean the list never answers "what am I on".
     */
    for output in crate::audio::outputs() {
        let name = crate::audio::short_name(&output.name);
        let id = format!("{}{}", crate::actions::AUDIO_OUTPUT, output.id);

        rows.push(system_switch(
            &id,
            &audio,
            &name,
            // The name Windows gives it in full, which is the part the title
            // drops. "Speakers" and "Speakers" are two rows that look the
            // same until the card each one is on is written underneath.
            //
            // Not "sound is going here": the switch on the row says that, and
            // saying it twice is not saying it better.
            &if output.name.trim() == name {
                String::new()
            } else {
                output.name.trim().to_string()
            },
            &[
                "audio",
                "sound",
                "output",
                "speakers",
                "headphones",
                "device",
                "system",
            ],
        ));
    }

    /*
     * One row per radio, if the machine has any.
     *
     * Named for what pressing it does rather than for the radio, because the
     * row is a switch: "Wi-Fi" alone reads as somewhere to go, and the settings
     * catalog already has several of those.
     */
    for radio in crate::radios::radios() {
        let id = format!("{}{}", crate::actions::RADIO, radio.kind);

        rows.push(system_switch(
            &id,
            // The network applet for one and the Bluetooth applet for the
            // other, which is what Windows draws them with.
            if radio.kind == "wifi" {
                &network
            } else {
                &bluetooth
            },
            &format!(
                "Turn {} {}",
                radio.name,
                if radio.on { "Off" } else { "On" }
            ),
            // Nothing. The switch on the row says whether it is on, and a
            // radio has nothing else to tell you about itself.
            "",
            /*
             * The words for this radio only.
             *
             * Both rows shared one list at first, which put the Bluetooth
             * switch above the Wi-Fi one for the query "wifi": the word was an
             * exact keyword on both, and an exact keyword outranks the
             * subsequence match that "wifi" makes against "Turn Wi-Fi Off".
             *
             * The unhyphenated spelling was here because the hyphen used to
             * make "wifi" a scattered subsequence against "Turn Wi-Fi Off".
             * The matcher now reads through a mark that joins one word, so the
             * title matches on its own; the keyword is kept because it costs a
             * string and still answers for the other spellings.
             */
            &if radio.kind == "wifi" {
                [
                    "wifi", "wi-fi", "wireless", "wlan", "internet", "network", "radio", "system",
                ]
            } else {
                [
                    "bluetooth",
                    "bt",
                    "wireless",
                    "pair",
                    "headphones",
                    "radio",
                    "toggle",
                    "system",
                ]
            },
        ));
    }

    rows
}

/// One of Windows' switches, shaped as a row.
///
/// Its own mode rather than `builtin`, so it groups apart and so an action can
/// accept it without accepting everything Flashrail does to itself. Its icon comes
/// from whichever Windows program owns the switch, because a row that changes
/// the machine should not be wearing the launcher's badge.
fn system_switch(
    id: &str,
    icon: &str,
    title: &str,
    subtitle: &str,
    keywords: &[&str],
) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        id: format!("flashrail:{id}"),
        extension: "system".to_string(),
        extension_title: "System".to_string(),
        command: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        description: String::new(),
        mode: "system".to_string(),
        entrypoint: id.to_string(),
        keywords: keywords.iter().map(|k| k.to_string()).collect(),
        icon: Some(icon.to_string()),
        // No panel. These do not appear in settings, and naming one would be
        // borrowing an icon that says the wrong thing anyway.
        toggle: None,
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// The recycle bin's own mark, full rather than empty.
///
/// Index 50, and the index is checked rather than trusted, the way the
/// Bluetooth one had to be. `imageres.dll` holds the empty bin at 49 and the
/// bin with paper in it at 50, which was established by extracting 48 to 55 as
/// a sheet and looking: the gold padlock lands at 54, which is the index the
/// Lock Screen row above has always used, so the numbering the sheet shows is
/// the numbering this file already depends on.
///
/// The full one deliberately. A row offering to empty the bin is a row about a
/// bin with something in it, and the empty glyph would say the opposite of
/// what pressing it is for.
fn recycle_bin_icon() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{root}\System32\imageres.dll,50")
}

/// Where Task Manager keeps its icon.
///
/// The program that already answers "what is running and what does it cost",
/// so the row that answers the same question wears the same mark. It is a
/// Windows program rather than one of Flashrail's, which is the whole reason this
/// row does not wear the settings gear.
fn task_manager_icon() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{root}\System32\Taskmgr.exe")
}

/// The one builtin whose row shows which way it is set.
///
/// Named once, because three places need the same string and they are in three
/// files: the row is built here, the search fills its state in, and the action
/// that flips it dispatches on it. Spelled out in any of them separately and
/// the row would silently stop showing its state, or stop working, with
/// nothing failing to compile.
pub const PRIVATE_MODE: &str = "private-mode";

/// The open bindings, each a switch row named once for the same reason: whether a tap of the
/// Windows key opens Flashrail, and whether Alt+Space does (D293, D294).
pub const WINDOWS_KEY: &str = "open-with-windows-key";
pub const ALT_SPACE: &str = "open-with-alt-space";

/// Whether `id` is one of the open bindings' switch rows.
pub fn is_open_binding(id: &str) -> bool {
    id == builtin_id(WINDOWS_KEY) || id == builtin_id(ALT_SPACE)
}

/// The shell's on-screen keyboard, which the control list wears.
///
/// `imageres.dll,88` is what Windows uses for its own keyboard, and a keyboard
/// is what this row is about: reaching a button without a mouse.
fn keyboard_icon() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{root}\System32\imageres.dll,88")
}

/// The shell's padlock, which two rows wear.
fn padlock_icon() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{root}\System32\imageres.dll,54")
}

/// Where the volume mixer keeps its icon.
///
/// Its own function because both this and the volume switches want it, and
/// they are built in different places.
fn mixer_icon() -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{root}\System32\SndVol.exe")
}

/// One of Flashrail's own commands, wearing a mark of its own rather than a panel's.
///
/// A row either names a settings panel and wears that panel's mark, or brings
/// its own. Anything that reaches outside Flashrail brings its own, because the
/// settings gear would say the thing belongs to Flashrail when it does not.
fn builtin_wearing(
    id: &str,
    icon: &str,
    title: &str,
    subtitle: &str,
    keywords: &[&str],
) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        panel: None,
        icon: Some(icon.to_string()),
        ..builtin(id, "general", title, subtitle, keywords)
    }
}

/// How a builtin's id is spelled, for anything that has to name one.
///
/// Shared rather than formatted again wherever it is needed. A second copy of
/// the format is a second thing to change, and the way it fails is silent: an
/// id that matches no row updates nothing and reports nothing.
pub fn builtin_id(id: &str) -> String {
    format!("flashrail:{id}")
}

/// A builtin that wears one of Flashrail's own marks rather than its panel's.
///
/// Most builtins are the command form of a settings panel, and wearing that
/// panel's icon is what makes the pair recognisable. Some are not a setting
/// at all, and for those the panel is only where their preferences happen to
/// live: throwing confetti is an action, and drawing it with the General gear
/// tells somebody it is a setting they have never found.
///
/// The whole `mark:name` string rather than the name, and that is not
/// clumsiness. `verify:source` finds every mark a row asks for by scanning
/// the source for that literal, so building it here with `format!` and
/// passing the bare name would leave nine rows naming marks that nothing
/// checks. Written out, a typo is a failed build instead of a broken image
/// on a row somebody meets before they ever open settings.
fn marked(
    icon: &str,
    id: &str,
    panel: &str,
    title: &str,
    subtitle: &str,
    keywords: &[&str],
) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        icon: Some(icon.to_string()),
        // One or the other, never both. `builtin` sets a panel so a row with
        // no picture of its own still wears one, and nothing else reads it: a
        // builtin launches by its own id, and `RunBuiltin` carries its own
        // list of which panel each one opens. A row leaving both set is a row
        // whose picture is decided by the order of two branches in the markup,
        // and `every_builtin_names_a_panel_that_exists` refuses it.
        panel: None,
        ..builtin(id, panel, title, subtitle, keywords)
    }
}

fn builtin(id: &str, panel: &str, title: &str, subtitle: &str, keywords: &[&str]) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        id: builtin_id(id),
        extension: "flashrail".to_string(),
        extension_title: "Flashrail".to_string(),
        command: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        description: String::new(),
        mode: "builtin".to_string(),
        entrypoint: id.to_string(),
        keywords: keywords.iter().map(|k| k.to_string()).collect(),
        icon: None,
        toggle: None,
        panel: Some(panel.to_string()),
        // Only extension commands carry any.
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// A folder offered as somewhere to move something, shaped as a row.
///
/// The title is the folder's own name and the subtitle is the path, which is
/// the pair that tells three folders called "src" apart. The same shape a file
/// result uses, because it is the same question with a different answer.
pub fn destination_record(folder: &str) -> CommandRecord {
    let path = std::path::Path::new(folder);
    let name = crate::files_ops::name_of(path);

    CommandRecord {
        tuning: Default::default(),
        id: format!("destination:{folder}"),
        extension: "destination".to_string(),
        extension_title: "Folders".to_string(),
        command: name.clone(),
        title: name,
        subtitle: folder.to_string(),
        description: String::new(),
        mode: "destination".to_string(),
        entrypoint: folder.to_string(),
        keywords: Vec::new(),
        // Nothing separate to point at. The row's own path is what the shell
        // is asked about, the way a file's is, and setting it here as well
        // would be dropped: a record's icon is thrown away when it is the same
        // string as its entrypoint, because that means "there is nothing extra
        // to look at".
        icon: None,
        toggle: None,
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// One program's volume, shaped as a row.
///
/// The switch shows whether you can hear it, not whether it is muted, because
/// **the switch answers the row's title**. The system row is called "Toggle
/// Mute" so its switch says whether mute is on; this row is called by the
/// program's name, so its switch says whether the program is.
/// One running program, shaped as a row.
///
/// The subtitle carries what it costs, because that is the column somebody
/// came to read. Sizes in whole units: a process list is scanned, not
/// audited, and "412 MB" is read faster than "412.7 MB".
pub fn process_record(process: &crate::processes::Process) -> CommandRecord {
    let mb = process.bytes / 1_048_576;

    let subtitle = if process.visible {
        format!("{mb} MB, has a window")
    } else {
        format!("{mb} MB")
    };

    CommandRecord {
        tuning: Default::default(),
        id: format!("process:{}", process.pid),
        extension: "process".to_string(),
        extension_title: "Processes".to_string(),
        command: process.name.clone(),
        title: process.name.clone(),
        subtitle,
        description: String::new(),
        mode: "process".to_string(),
        // The pid, which is what every action here needs and what stops
        // meaning anything the moment it exits.
        entrypoint: process.pid.to_string(),
        keywords: vec![
            "process".to_string(),
            "memory".to_string(),
            "quit".to_string(),
        ],
        // The program's own mark, the rule every other row follows.
        icon: process.path.clone(),
        toggle: None,
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// One control of a window somebody is looking at, shaped as a row.
///
/// `program` is the window's own application, so the row wears that program's
/// mark rather than Flashrail's: pressing a button in Character Map is Flashrail handing
/// the press to Character Map, and a launcher's gear on the row would say the
/// wrong thing about whose button it is. The same rule a tab row follows.
///
/// The subtitle is what kind of control it is. There is nothing else honest to
/// put there: a control has a name and a kind and no address, no size and no
/// description, and inventing a subtitle from the name would be a row that
/// repeats itself.
pub fn control_record(
    control: &crate::controls::Control,
    app: &str,
    program: Option<&str>,
) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        // The window and the provider's own identifier, which together are
        // what the control is. Both stop meaning anything the moment the
        // window closes, which is exactly as long as the row is worth having.
        id: format!("control:{}:{}", control.window, control.key),
        extension: "control".to_string(),
        // The program whose window it is, because "Close" on its own says
        // nothing about which window is about to close.
        extension_title: app.to_string(),
        command: control.name.clone(),
        title: control.name.clone(),
        subtitle: control.kind.said().to_string(),
        description: String::new(),
        mode: "control".to_string(),
        entrypoint: control.spotted().to_entrypoint(),
        keywords: Vec::new(),
        icon: program.map(str::to_string),
        toggle: None,
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

pub fn audio_session_record(session: &crate::app_volume::Session) -> CommandRecord {
    let percent = (session.volume * 100.0).round() as i32;

    CommandRecord {
        tuning: Default::default(),
        id: format!("audio-session:{}", session.id),
        extension: "audio-session".to_string(),
        extension_title: "App Volume".to_string(),
        command: session.name.clone(),
        title: session.name.clone(),
        subtitle: if session.muted {
            format!("Muted, was at {percent}%")
        } else {
            format!("{percent}%")
        },
        description: String::new(),
        mode: "audio-session".to_string(),
        // Windows' identifier for the session, which is what finds it again.
        entrypoint: session.id.clone(),
        keywords: vec!["volume".to_string(), "mute".to_string()],
        // The program itself, so the row wears its mark rather than Flashrail's.
        icon: (!session.path.is_empty()).then(|| session.path.clone()),
        toggle: Some(!session.muted),
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// What a script's `@raycast.icon` header amounts to, as something the row can
/// wear.
///
/// The header is free text and three kinds of thing get written in it. An
/// emoji is kept as it is: the row draws a character. A file name or a path
/// is resolved beside the script, the way an extension's icon is resolved
/// beside its bundle, and a path that climbs out of that folder is refused for
/// the same reason. A Raycast icon name (`Icon.Terminal`, `terminal-16`) is
/// dropped, because the launcher has no picture for it in this context and
/// the scripts panel mark says more than a letter would.
///
/// `None` means "wear the scripts panel's mark". The raw header used to be
/// handed to the shell as a file path, which failed for all three kinds and
/// left a script that declared an icon with a worse mark than one that did
/// not.
fn script_mark(header: Option<&str>, script: &std::path::Path) -> Option<String> {
    let named = header.map(str::trim).filter(|named| !named.is_empty())?;

    // The rule the extension host uses for an icon prop: one or two code
    // points that are not a word is a character to print.
    let is_glyph = named.chars().count() <= 2
        && !named
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if is_glyph {
        return Some(named.to_string());
    }

    let lower = named.to_ascii_lowercase();
    let looks_like_a_picture = [".png", ".jpg", ".jpeg", ".gif", ".svg", ".ico"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    if !looks_like_a_picture {
        return None;
    }

    let relative = std::path::Path::new(named);
    if !relative
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }

    // Forward slashes, as every other path the window reads back is written.
    Some(
        script
            .parent()?
            .join(relative)
            .to_string_lossy()
            .replace(std::path::MAIN_SEPARATOR, "/"),
    )
}

#[cfg(test)]
mod script_marks {
    use super::script_mark;
    use std::path::Path;

    const SCRIPT: &str = "C:/scripts/deploy.sh";

    #[test]
    fn no_header_means_the_panel_mark() {
        assert_eq!(script_mark(None, Path::new(SCRIPT)), None);
        assert_eq!(script_mark(Some("  "), Path::new(SCRIPT)), None);
    }

    #[test]
    fn an_emoji_is_kept_as_the_character() {
        assert_eq!(
            script_mark(Some("👋"), Path::new(SCRIPT)).as_deref(),
            Some("👋")
        );
        // A flag is two code points and one character.
        assert_eq!(
            script_mark(Some("🇬🇧"), Path::new(SCRIPT)).as_deref(),
            Some("🇬🇧")
        );
    }

    #[test]
    fn a_picture_is_resolved_beside_the_script() {
        assert_eq!(
            script_mark(Some("icon.png"), Path::new(SCRIPT)).as_deref(),
            Some("C:/scripts/icon.png")
        );
        assert_eq!(
            script_mark(Some("assets/deploy.svg"), Path::new(SCRIPT)).as_deref(),
            Some("C:/scripts/assets/deploy.svg")
        );
    }

    #[test]
    fn a_raycast_icon_name_falls_back_to_the_panel() {
        assert_eq!(script_mark(Some("Icon.Terminal"), Path::new(SCRIPT)), None);
        assert_eq!(script_mark(Some("terminal-16"), Path::new(SCRIPT)), None);
    }

    #[test]
    fn a_path_that_climbs_out_of_the_folder_is_refused() {
        assert_eq!(script_mark(Some("../secret.png"), Path::new(SCRIPT)), None);
        assert_eq!(script_mark(Some("/etc/x.png"), Path::new(SCRIPT)), None);
        assert_eq!(script_mark(Some("C:/x.png"), Path::new(SCRIPT)), None);
    }
}

/// A script command, shaped as a command like everything else.
///
/// The package name is the subtitle when there is one, because a folder of
/// scripts from one place is how people organise them and it is what tells two
/// scripts called "Deploy" apart.
pub fn script_record(script: &crate::scripts::Script) -> CommandRecord {
    let id = script.path.to_string_lossy().to_string();
    let script_icon = script_mark(script.icon.as_deref(), &script.path);

    CommandRecord {
        tuning: Default::default(),
        id: format!("script:{id}"),
        extension: "scripts".to_string(),
        extension_title: "Script".to_string(),
        command: id.clone(),
        title: script.title.clone(),
        subtitle: script
            .package
            .clone()
            .or_else(|| script.description.clone())
            .unwrap_or_else(|| {
                script
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default()
            }),
        description: script.description.clone().unwrap_or_default(),
        // Same shape as a quicklink: whether it stops to ask rides in the mode,
        // because the launcher has to know that before it opens anything.
        mode: if script.needs_argument {
            "script-arg".to_string()
        } else {
            "script".to_string()
        },
        entrypoint: id,
        keywords: Vec::new(),
        // One or the other, never both. A row that carries an icon and a
        // panel leaves the launcher guessing which mark to wear, and a script
        // that named an emoji in its header meant that one.
        icon: script_icon.clone(),
        toggle: None,
        panel: script_icon.is_none().then(|| "scripts".to_string()),
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// A quicklink, shaped as a command so the ranker treats it like anything
/// else.
///
/// `needs_argument` rides along in the mode rather than as another field: the
/// launcher has to know before it opens anything whether to ask for a query
/// or go straight there, and that is the only thing it needs to know.
pub fn quicklink_record(
    id: &str,
    name: &str,
    keyword: &str,
    link: &str,
    needs_argument: bool,
    tags: &[String],
) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        id: format!("quicklink:{id}"),
        extension: "quicklinks".to_string(),
        extension_title: "Quicklink".to_string(),
        command: id.to_string(),
        title: name.to_string(),
        // The target is the useful subtitle: two links called "Search" are
        // told apart by where they go, not by their names.
        subtitle: link.to_string(),
        description: String::new(),
        mode: if needs_argument {
            "quicklink-arg".to_string()
        } else {
            "quicklink".to_string()
        },
        entrypoint: id.to_string(),
        // The keyword, and each tag as a `#name` keyword so a plain word finds
        // a tagged link and `tag:name` keeps only those.
        keywords: keyword
            .is_empty()
            .then(Vec::new)
            .unwrap_or_else(|| vec![keyword.to_string()])
            .into_iter()
            .chain(tags.iter().map(|tag| tag_keyword(tag)))
            .collect(),
        icon: None,
        toggle: None,
        panel: Some("quicklinks".to_string()),
        // Only extension commands carry any.
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// A snippet, shaped as a command so the ranker treats it like anything else.
pub fn snippet_record(snippet: &crate::snippets::store::Snippet) -> CommandRecord {
    let id = &snippet.id;
    let keyword = snippet.keyword.trim();
    let preview = &snippet.content;
    let collection = snippet.collection.trim();

    CommandRecord {
        tuning: Default::default(),
        id: format!("snippet:{id}"),
        extension: "snippets".to_string(),
        // The group it is drawn under. A collection is a heading and nothing
        // else, so it goes where a heading goes rather than into a field of
        // its own that the window would have to be taught to read.
        extension_title: if collection.is_empty() {
            "Snippets".to_string()
        } else {
            collection.to_string()
        },
        command: id.to_string(),
        title: snippet.name.to_string(),
        // The keyword is worth showing: it is how the snippet is used when
        // the launcher is not open, and there is nowhere else to learn it.
        subtitle: if keyword.is_empty() {
            preview.to_string()
        } else {
            keyword.to_string()
        },
        description: String::new(),
        mode: "snippet".to_string(),
        entrypoint: id.to_string(),
        // Searchable by what is in it, by the group it is in and by its tags,
        // not only by what it is called.
        keywords: vec![
            keyword.to_string(),
            preview.to_string(),
            collection.to_string(),
        ]
        .into_iter()
        .chain(snippet.tags.iter().map(|tag| tag_keyword(tag)))
        .collect(),
        icon: None,
        toggle: None,
        // The Snippets panel's own mark.
        //
        // A snippet carried neither an icon nor a panel, so every one of them
        // drew a lettered tile of the first character of its name, and a
        // letter says nothing: "A" is the same tile whether the row is a
        // snippet, an application or a file. The panel it is managed on is
        // the one true thing available to say about it.
        panel: Some("snippets".to_string()),
        // Only extension commands carry any.
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// A calculator answer, shaped as a result so the list needs no special case.
///
/// Scored far above anything the ranker can produce, because when a query is
/// a sum the answer is the only thing being asked for.
/// The conversation you left, as a row offering it back.
///
/// A record rather than a row spliced in at the top, so that typing finds it
/// the way typing finds everything else. That matters more than it sounds:
/// Escape out of a conversation puts your search back in the field, and the
/// search is usually the question you asked, so the row you want is found by
/// the words already there.
pub fn conversation_record(id: &str, title: &str, said: &str) -> CommandRecord {
    CommandRecord {
        tuning: Default::default(),
        id: format!("flashrail:{id}"),
        extension: "flashrail".to_string(),
        extension_title: "Continue".to_string(),
        command: "conversation".to_string(),
        title: title.to_string(),
        subtitle: said.to_string(),
        description: String::new(),
        mode: "conversation".to_string(),
        // Which conversation to reopen. The row's own id carries a prefix so
        // it cannot collide with anything scanned; this is the bare one.
        entrypoint: id.to_string(),
        // Nobody types "conversation" to find one. They type the question, and
        // the question is the title.
        keywords: Vec::new(),
        icon: None,
        toggle: None,
        // Wears the mark of the panel it belongs to, like everything else Flashrail
        // owns.
        panel: Some("ai".to_string()),
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

/// What is playing, shaped as a row the search can splice in.
///
/// A `RankedCommand` rather than a `CommandRecord` for the reason the
/// calculator's answer is one: it was not found by ranking anything, so there
/// is no class for the matcher to have worked out. The class is
/// `ExactTitle` because the query really was the exact word that asks for
/// this, and it is what puts the row among the strong matches rather than
/// below the weak ones.
///
/// No file to draw. The only thing naming the player is an app user model id,
/// which is not a file the shell can be asked to draw, so the row wears
/// Flashrail's own mark for what is playing rather than a lettered tile or a
/// borrowed program.
pub fn now_playing_record(now: &crate::media::NowPlaying) -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            // Fixed, because there is only ever one. A row keyed on the track
            // would be a new row every time the track changed, and the
            // selection is held by id: the highlight would fall off the row
            // the moment the song did.
            id: "flashrail:now-playing".to_string(),
            extension: "flashrail".to_string(),
            // The player, which is the only place it is named: the title is
            // the track.
            extension_title: crate::media::player_for(now),
            command: "now-playing".to_string(),
            title: crate::media::title_for(now),
            subtitle: crate::media::subtitle_for(now),
            description: String::new(),
            mode: "media".to_string(),
            // Windows' own name for the player. Every action here acts on
            // whatever the current session is rather than on this, so it is
            // carried to say what was on screen rather than to find anything.
            entrypoint: now.source.clone(),
            keywords: Vec::new(),
            icon: Some("mark:media".to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// The id of the row that says extensions are behind.
///
/// Named once, because the row is built here, placed in `search.rs` and run in
/// `+page.svelte`, and the way a second spelling fails is silent: a row that
/// matches nothing does nothing and says nothing about it.
pub const EXTENSIONS_BEHIND: &str = "extensions-behind";

/// The row at the top of the launcher when something installed is out of date.
///
/// **Not spliced, and not ranked.** `splice_suggestions` puts a row above the
/// first weak match, which is the right placement for the emoji, the media row
/// and the terminal profiles, because all of them answer a word somebody typed.
/// This answers nothing anybody typed. On an empty query every row is classed
/// `ExactTitle`, so there is no weak match to sit above and a spliced row lands
/// at the **bottom** of the root list, which is where this one first appeared.
///
/// So it is put at the top of the root list, by the caller, and only there. A
/// row that led while something was typed would take Enter from the thing
/// somebody was reaching for, which is the argument the ranker already makes
/// for why a pin only leads on an empty query.
///
/// `score` is not used, because nothing sorts this. It is set to the maximum
/// anyway so that a later change which does sort it cannot quietly bury it.
pub fn extensions_behind_record(count: usize, titles: &[String]) -> RankedCommand {
    // Naming them is the difference between a row somebody trusts and a badge
    // they have to go and investigate. Past three it stops being a list and
    // starts being a paragraph in a row that has one line.
    let named = match titles.len() {
        0 => String::new(),
        1..=3 => titles.join(", "),
        _ => format!("{} and {} more", titles[..2].join(", "), titles.len() - 2),
    };

    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: builtin_id(EXTENSIONS_BEHIND),
            extension: "flashrail".to_string(),
            extension_title: "Extensions".to_string(),
            command: EXTENSIONS_BEHIND.to_string(),
            title: if count == 1 {
                "Update 1 extension".to_string()
            } else {
                format!("Update {count} extensions")
            },
            subtitle: named,
            description: String::new(),
            // **Its own mode rather than `builtin`.** A `builtin` row is one
            // the index carries, and `launch_command` looks those up; this one
            // is built per search and is in no index, so borrowing that mode
            // would be a row whose Enter answers "no such command". Every other
            // row built this way has a mode of its own for the same reason, and
            // `verify:source` holds the launcher to naming each of them.
            mode: EXTENSIONS_BEHIND.to_string(),
            entrypoint: EXTENSIONS_BEHIND.to_string(),
            // Nothing types its way here. It is found by being at the top.
            keywords: Vec::new(),
            // None, so it wears the extensions panel's own mark. A row mark of
            // its own would be a second drawing of the same subject, and
            // `SearchRow` already falls back to the panel when there is no
            // icon. This is the same thing the `store-updates` builtin does.
            icon: None,
            toggle: None,
            panel: Some("extensions".to_string()),
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// One document out of a jump list, shaped as a row.
///
/// **Deliberately an ordinary file row.** The mode is `file` or `folder`, the
/// id is the same `file:` id a result from search or from Explorer carries,
/// and the icon comes from the path the way every other file row's does. So it
/// arrives with Open, Reveal in Folder, Copy Path, Rename, Compress and the
/// rest already attached, ranking sees the same identity whichever way the
/// document was found, and nothing new has to be taught to draw it.
///
/// A row kind of its own would have been a second vocabulary for a thing the
/// launcher already has a word for, and every action would have had to be
/// told about it.
pub fn jumplist_record(one: &crate::jumplists::Recent) -> RankedCommand {
    RankedCommand {
        // Not found by matching: the query was the word that asks for this
        // list, and the words after it were a filter rather than a match. The
        // same reasoning `now_playing_record` uses.
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: format!("file:{}", one.path),
            extension: "files".to_string(),
            // What the right of the row says. Not the application that opened
            // it: Windows names the jump list after a hash of the program's
            // identity and keeps no table mapping that back to a name, so the
            // honest label is where the row came from.
            extension_title: "Recent".to_string(),
            command: crate::jumplists::title_for(one),
            title: crate::jumplists::title_for(one),
            subtitle: crate::jumplists::subtitle_for(one),
            description: String::new(),
            // `file` for a folder as well, which is what the file search
            // already does and what `list.ts` says about it: a folder found by
            // searching is one answer among many, and the window opens a
            // `file` row with the shell, which opens a folder in Explorer.
            // There is no `folder` branch in the root list's Enter, so a row
            // claiming that mode would fail to open at all.
            mode: "file".to_string(),
            entrypoint: one.path.clone(),
            keywords: Vec::new(),
            // The file's own icon. A record's icon is dropped when it is the
            // same string as its entrypoint, so `None` is how a row says "ask
            // the shell about my own path", which is what a file row wants.
            icon: None,
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// One way of opening a terminal, shaped as a row.
///
/// The title is the profile's own name, which is the string `wt -p` takes and
/// the one somebody recognises. The target says which program opens it, and
/// `terminals::target_of` is the only thing that writes it: the action reads
/// it back through `terminals::profile_from`, and the pair is round-tripped by
/// a test so a row cannot be built one way and read another.
///
/// No file to draw, and it was looked for. What is on `%PATH%` as `wt.exe` is
/// a **zero-byte execution alias** with nothing in it to draw, and the program
/// it stands for lives under `WindowsApps`, which Windows does not let a
/// program read. So these rows wear Flashrail's own mark for a terminal, rather
/// than a lettered tile or something borrowed from a different program.
pub fn terminal_record(profile: &crate::terminals::Profile) -> RankedCommand {
    RankedCommand {
        // Not found by matching: the query was one of the words that ask for
        // this list, and what followed narrowed it. The same reasoning
        // `now_playing_record` uses.
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: format!("terminal:{}", profile.name),
            extension: "terminals".to_string(),
            extension_title: "Terminal".to_string(),
            command: profile.name.clone(),
            title: profile.name.clone(),
            subtitle: if profile.default {
                "The default profile".to_string()
            } else if profile.distribution {
                "WSL distribution".to_string()
            } else {
                "Windows Terminal profile".to_string()
            },
            description: String::new(),
            mode: "terminal-profile".to_string(),
            entrypoint: crate::terminals::target_of(profile).to_string(),
            keywords: Vec::new(),
            icon: Some("mark:terminals".to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// One note, as a row the search can splice in.
///
/// A `RankedCommand` for the reason a terminal profile is one: it was not found
/// by matching a corpus, it is there because the query's first word asked for
/// notes, so there is no class for the matcher to have worked out.
pub fn note_record(note: &crate::notes::Note) -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            // Prefixed so it cannot collide with anything scanned, which is
            // the same shape `conversation_record` uses. The bare id is what
            // the action acts on.
            id: format!("note:{}", note.id),
            extension: "notes".to_string(),
            extension_title: "Notes".to_string(),
            command: note.id.clone(),
            title: note.title(),
            subtitle: note.glance(),
            description: String::new(),
            mode: "note".to_string(),
            entrypoint: note.id.clone(),
            keywords: Vec::new(),
            icon: Some("mark:notes".to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// The row that starts a new note.
///
/// An empty entrypoint, which is what `flashrail.note.open` reads as "there is no
/// note yet, make one". A sentinel rather than a second action because opening
/// a note and opening a note that does not exist yet are one act from where
/// somebody is standing: the window comes up with a cursor in it either way.
pub fn new_note_record() -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: "note:new".to_string(),
            extension: "notes".to_string(),
            extension_title: "Notes".to_string(),
            command: "new".to_string(),
            title: "New Note".to_string(),
            subtitle: "Open an empty one".to_string(),
            description: String::new(),
            mode: "note".to_string(),
            entrypoint: String::new(),
            keywords: Vec::new(),
            icon: Some("mark:notes".to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/**
The row offering to set a timer.

`entrypoint` is **the whole query, exactly as it was typed**, and that is the
design rather than an economy. The row has to show what it will do and the
action has to do it, which is two readings of one sentence, and the way those
two readings stop agreeing is for one of them to happen in the window. So the
window carries the words back unread and `timers::matched` is the only thing
that ever interprets them.
*/
pub fn reminder_record(
    query: &str,
    timer: &crate::timers::Timer,
    at: crate::timers::Local,
) -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: "flashrail:reminder".to_string(),
            extension: "timers".to_string(),
            extension_title: "Reminder".to_string(),
            command: "set".to_string(),
            title: timer.message.clone(),
            subtitle: format!("In {}, at {}", crate::timers::said(timer.after), at.clock()),
            description: String::new(),
            mode: "reminder".to_string(),
            entrypoint: query.trim().to_string(),
            keywords: Vec::new(),
            icon: Some("mark:reminders".to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

pub fn answer_record(text: &str, input: &str) -> RankedCommand {
    RankedCommand {
        // An answer is only ever produced because the query was a sum, so it
        // is always exactly what was asked for.
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: "flashrail:answer".to_string(),
            extension: "flashrail".to_string(),
            extension_title: "Calculator".to_string(),
            command: "answer".to_string(),
            title: text.to_string(),
            subtitle: input.to_string(),
            description: String::new(),
            mode: "answer".to_string(),
            // What Enter copies.
            entrypoint: text.to_string(),
            keywords: Vec::new(),
            icon: None,
            toggle: None,
            panel: None,
            // Only extension commands carry any.
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// A sum answered earlier, shaped as the answer row it was.
///
/// The same mode as a fresh answer, so Enter copies it the same way and the
/// same action remembers it again, which moves it back to the top. The index
/// is in the id because two past sums can have the same text, and a list
/// with two rows of one id draws one of them.
pub fn past_answer_record(at: usize, past: &crate::sums::Past) -> RankedCommand {
    RankedCommand {
        // Not found by matching: the query was the word that asks for the
        // list, and anything after it was a filter. The same reasoning
        // `jumplist_record` uses.
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: format!("flashrail:past-answer:{at}"),
            extension: "flashrail".to_string(),
            extension_title: "Calculator".to_string(),
            command: "answer".to_string(),
            title: past.text.clone(),
            subtitle: past.input.clone(),
            description: String::new(),
            mode: "answer".to_string(),
            entrypoint: past.text.clone(),
            keywords: Vec::new(),
            icon: None,
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// A colour in one of the forms it was not typed in, shaped as an answer row.
///
/// The same mode as a sum's answer, so Enter copies it the same way. The hex
/// rides in `icon`, which is what the window draws the swatch from: a colour
/// is its own icon, and a lettered tile beside it would be a worse drawing
/// of the same thing.
pub fn colour_record(which: &str, text: &str, input: &str, hex: &str) -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: format!("flashrail:colour:{which}"),
            extension: "flashrail".to_string(),
            extension_title: "Colour".to_string(),
            command: "answer".to_string(),
            title: text.to_string(),
            subtitle: input.to_string(),
            description: String::new(),
            mode: "answer".to_string(),
            entrypoint: text.to_string(),
            keywords: Vec::new(),
            icon: Some(hex.to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// The time somewhere, shaped as an answer row: Enter copies the clock.
pub fn clock_record(reading: &crate::zones::Reading) -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: format!("flashrail:clock:{}", reading.key),
            extension: "flashrail".to_string(),
            extension_title: "Time".to_string(),
            command: "answer".to_string(),
            title: format!("{} in {}", reading.clock, reading.city),
            subtitle: format!(
                "{}, {}",
                crate::zones::said(reading.offset_minutes),
                reading.weekday
            ),
            description: String::new(),
            mode: "answer".to_string(),
            entrypoint: reading.clock.clone(),
            keywords: Vec::new(),
            icon: None,
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// An installed font, shaped as a row: Enter copies its name, and the window
/// sets the row's sample line in the face itself.
pub fn font_record(name: &str) -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: format!("font:{name}"),
            extension: "flashrail".to_string(),
            extension_title: "Fonts".to_string(),
            command: "font".to_string(),
            title: name.to_string(),
            subtitle: "Installed font".to_string(),
            description: String::new(),
            mode: "font".to_string(),
            entrypoint: name.to_string(),
            keywords: Vec::new(),
            icon: Some("mark:fonts".to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// A mode a display can be in, shaped as a row: Enter sets it.
pub fn display_mode_record(mode: &crate::displays::Mode) -> RankedCommand {
    RankedCommand {
        class: MatchClass::ExactTitle,
        command: CommandRecord {
            tuning: Default::default(),
            id: format!(
                "display-mode:{}:{}x{}@{}",
                mode.device, mode.width, mode.height, mode.hz
            ),
            extension: "flashrail".to_string(),
            extension_title: "Displays".to_string(),
            command: "display-mode".to_string(),
            title: crate::displays::said(mode),
            subtitle: if mode.current {
                format!("Display {}, current", mode.display)
            } else {
                format!("Display {}", mode.display)
            },
            description: String::new(),
            mode: "display-mode".to_string(),
            entrypoint: crate::displays::target_of(mode),
            keywords: Vec::new(),
            icon: Some("mark:displays".to_string()),
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
        },
        score: i64::MAX,
        matched: Vec::new(),
    }
}

/// Splits a `tag:name` out of a query, leaving the rest to match as usual.
///
/// One tag, the first; a second is left in the query as a word. Nothing else
/// about the query changes, so a search with no tag in it costs one pass
/// over its words.
pub fn tag_operator(query: &str) -> (String, Option<String>) {
    let mut rest: Vec<&str> = Vec::new();
    let mut tag = None;

    for word in query.split_whitespace() {
        match word.strip_prefix("tag:") {
            Some(name) if !name.is_empty() && tag.is_none() => {
                tag = Some(name.to_ascii_lowercase());
            }
            _ => rest.push(word),
        }
    }

    (rest.join(" "), tag)
}

/// The keyword a tag is carried as, so a plain word finds a tagged row.
pub fn tag_keyword(tag: &str) -> String {
    format!("#{}", tag.trim())
}

/// Whether a record carries a tag, case not mattering.
pub fn tagged(record: &CommandRecord, tag: &str) -> bool {
    record.keywords.iter().any(|keyword| {
        keyword
            .strip_prefix('#')
            .is_some_and(|name| name.eq_ignore_ascii_case(tag.trim()))
    })
}

pub fn load_index(path: &Path) -> Vec<CommandRecord> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut records: Vec<CommandRecord> = serde_json::from_str(&text).unwrap_or_default();
    // An index written by an earlier build left `panel` empty on a command
    // with no picture. Dressed on the way in, so what was installed last
    // month wears the same mark as what is installed today.
    crate::extension_install::dress_old_index(&mut records);
    records
}

// ---------------------------------------------------------------- matching

// `match_name`, `MatchClass` and the helpers they share with the classifier here live in
// `flashrail-match`, so files and every other row judge with one copy.
use flashrail_match::matcher::{
    begins_a_word, find_run, fuzzy_with, initials, lower_one, widest_gap, MAX_GAP,
};
pub use flashrail_match::matcher::{match_name, MatchClass};

// --------------------------------------------------------------- frecency

/// How often and how recently each command was launched.
///
/// Frequency alone entrenches whatever was popular last month; recency alone
/// forgets a daily habit after one detour. The combination is what makes the
/// top result usually correct without the user typing anything.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Frecency {
    /// id -> (launch count, last launch as unix seconds)
    #[serde(default)]
    entries: HashMap<String, (u32, i64)>,
    /// query -> id -> (times chosen for that query, last time)
    ///
    /// What the user meant, as opposed to what they opened. Typing `ggm` and
    /// choosing Gmail says something the id alone does not: not "Gmail is
    /// popular" but "`ggm` means Gmail". That is an alias nobody had to sit
    /// down and configure, and it is the thing people miss most when they
    /// move between launchers.
    ///
    /// Nested rather than keyed on a joined string, because the lookup is per
    /// query and happens once per search rather than once per candidate: the
    /// inner map is fetched once and then asked about each id.
    #[serde(default)]
    learned: HashMap<String, HashMap<String, (u32, i64)>>,
    /// Queries that reached something, most recent first.
    ///
    /// Separate from `learned`, which answers "what does this query mean".
    /// This answers "what did I type last", which is a different question and
    /// needs an order rather than a map.
    ///
    /// Only queries that led somewhere. A shell recalls everything typed
    /// including the typos; a launcher recalling the half-finished strings
    /// somebody abandoned would mostly offer back their mistakes.
    #[serde(default)]
    history: Vec<String>,
}

/// How many past queries are kept.
///
/// Enough to hold a working session and short enough that walking back
/// through it stays faster than retyping. Beyond that, searching is the answer
/// rather than pressing Up forty times.
const HISTORY: usize = 50;

/// How many times one query has to reach one command before it counts.
///
/// Two, not one. Once is a keystroke that could have been a mistake, and a
/// single stray Enter would silently reorder a list for good. Twice is a
/// habit, and it still arrives on the second use rather than the tenth.
///
/// The first use is not wasted either: it already counts towards ordinary
/// frecency, which moves the result up within its match class.
pub const LEARNED_AT: u32 = 2;

/// The longest query worth remembering.
///
/// An abbreviation is short by definition. Somebody who typed the whole name
/// has already found the thing, and remembering that teaches nothing while
/// growing the file with one entry per keystroke of every long search.
const LEARNED_MAX_LEN: usize = 24;

/// How many distinct queries are kept.
///
/// Bounded because it is written to disk and read on every launch, and an
/// unbounded map of everything ever typed is exactly the kind of quiet growth
/// rule 23 exists to stop. The oldest are dropped first.
const LEARNED_QUERIES: usize = 400;

/// How many launched entries are kept.
///
/// Bounded for the same reason `learned` is: this is written on every launch
/// and read at every start, and a map of everything ever opened only grows.
/// Two thousand is far more than anybody reaches for and small enough that the
/// file stays a few hundred kilobytes at worst.
const REMEMBERED: usize = 2_000;

/// How long a single launch is remembered.
///
/// Opening something once is not a habit, and after three months it is not
/// even a memory. Anything launched twice is kept regardless of age, because
/// twice is the same threshold `LEARNED_AT` uses to call something deliberate.
const ONE_OFF_FADES_AFTER: i64 = 60 * 60 * 24 * 90;

/// Recency buckets, in seconds, and what each is worth.
const RECENCY_TIERS: [(i64, i64); 5] = [
    (60 * 60, 100),          // within the hour
    (60 * 60 * 24, 70),      // today
    (60 * 60 * 24 * 7, 40),  // this week
    (60 * 60 * 24 * 30, 20), // this month
    (i64::MAX, 5),           // ever
];

/// How the ranking history is kept. See `json_store` for what each part buys.
///
/// `Beside`, because this serialises as an object and none of its fields is
/// called `version`.
///
/// What it gains is being kept aside. A file that could not be read used to
/// fall back to nothing and then be written over on the very next launch, so
/// one torn write silently reset everybody's ranking to "never launched" with
/// no way to see that it had happened.
const FRECENCY_SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Beside,
    layout: crate::json_store::Layout::Compact,
    unreadable: crate::json_store::Unreadable::KeepAside,
    what: "the ranking history",
};

impl Frecency {
    /// Every id the person's use names: launched at least once, or learned for a query.
    pub fn ids_in_use(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .filter(|(_, (count, _))| *count > 0)
            .map(|(id, _)| id.as_str())
            .chain(
                self.learned
                    .values()
                    .flat_map(|ids| ids.keys().map(String::as_str)),
            )
    }

    pub fn load(path: &Path) -> Self {
        crate::json_store::load(path, &FRECENCY_SCHEMA)
    }

    /**
    Writes the ranking history.

    Compact rather than pretty, and staged rather than written in place.

    Pretty printing put a newline and an indent around every one of what can be
    thousands of entries, and this is written on **every launch**, on the
    registry lock, with the next keystroke waiting behind it. Nobody reads this
    file by hand; the one that people do read, `preferences.json`, is still
    printed properly.

    Staged and renamed for the same reason preferences are: an interrupted
    write left a truncated file, and a truncated file parses as nothing, which
    silently resets everybody's ranking to "never launched".
    */
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::json_store::save_atomic(path, self, &FRECENCY_SCHEMA)
    }

    /// The history as text, for a caller holding a lock.
    ///
    /// Split from `save` so it can be serialised under the lock and written
    /// outside it, which is what `launch_command` does: the write used to
    /// happen on the lock the next keystroke waits for.
    pub fn text(&self) -> Option<String> {
        crate::json_store::to_text(self, &FRECENCY_SCHEMA).ok()
    }

    /// Puts already-serialised history on disk.
    pub fn write(path: &Path, text: &str) -> std::io::Result<()> {
        crate::json_store::write_text(path, text)
    }

    /// How many times one entry has been launched.
    ///
    /// For a test that has to prove no launch was lost, which is the one
    /// question the count answers and the score does not: the score folds
    /// recency in, so two writers losing one launch each can still produce the
    /// same number.
    /// The ids opened most recently, newest first.
    ///
    /// Recency, not frecency. `score` blends how often with how lately and
    /// is the right answer for ordering a search; this answers a different
    /// question. Something opened once an hour ago leads this over something
    /// opened daily but not since Tuesday, and that is the point of it: it
    /// is a record of what somebody was just doing.
    ///
    /// Sorted whole rather than partially. This map holds what has actually
    /// been launched, which is hundreds of entries, not the tens of
    /// thousands the index carries.
    pub fn recent(&self, most: usize) -> Vec<&str> {
        let mut seen: Vec<(&str, i64)> = self
            .entries
            .iter()
            .map(|(id, (_, last))| (id.as_str(), *last))
            .collect();

        // The id breaks the tie, so two things launched in the same second
        // do not swap places between one summon and the next.
        seen.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        seen.into_iter().take(most).map(|(id, _)| id).collect()
    }

    pub fn count(&self, id: &str) -> u32 {
        self.entries.get(id).map(|(count, _)| *count).unwrap_or(0)
    }

    /// How many distinct entries have ever been launched.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Forgets one entry outright.
    ///
    /// Both maps, or it is not a reset. `entries` is what a row scores
    /// on, and `learned` is what a query taught: a row cleared from
    /// `entries` alone still leads for the shorthand somebody chose it
    /// under, which reads as the reset having silently not worked.
    ///
    /// `history` is left alone. It is what was typed, not what a query
    /// means, and forgetting a row is not a claim about anybody's typing.
    pub fn forget(&mut self, id: &str) {
        self.entries.remove(id);

        for chosen in self.learned.values_mut() {
            chosen.remove(id);
        }
    }

    pub fn record(&mut self, id: &str, now: i64) {
        let entry = self.entries.entry(id.to_string()).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;

        self.forget_stale_entries(now, id);
    }

    /// Keeps the launch history bounded.
    ///
    /// `entries` was the one map here with no limit at all: every application,
    /// file, setting and window ever opened stayed for good, in a file written
    /// on every launch and parsed at every start. On a machine used for a year
    /// that is thousands of things somebody opened once and never again, most
    /// of which no longer exist.
    ///
    /// Two rules, in order. A single launch fades after three months, because
    /// once is not a habit. Then, if the map is still over its cap, the oldest
    /// go, whatever their count.
    ///
    /// `keep` is what was just recorded and is never dropped, for the reason
    /// written on `forget_oldest_queries`: times are whole seconds, so
    /// everything used in the same second ties, and a tie among `HashMap` keys
    /// is broken by hash order.
    fn forget_stale_entries(&mut self, now: i64, keep: &str) {
        // Cheap enough to skip entirely most of the time: below the cap, and
        // with nothing old enough to have faded, there is nothing to do. The
        // scan below is O(n) and runs on the registry lock with the next
        // keystroke waiting behind it.
        let faded = now.saturating_sub(ONE_OFF_FADES_AFTER);
        let anything_to_do = self.entries.len() > REMEMBERED
            || self
                .entries
                .iter()
                .any(|(_, (count, at))| *count <= 1 && *at < faded);

        if !anything_to_do {
            return;
        }

        self.entries
            .retain(|id, (count, at)| id == keep || *count > 1 || *at >= faded);

        if self.entries.len() <= REMEMBERED {
            return;
        }

        let mut ages: Vec<(String, i64)> = self
            .entries
            .iter()
            .filter(|(id, _)| id.as_str() != keep)
            .map(|(id, (_, at))| (id.clone(), *at))
            .collect();

        // Oldest first, and the id breaks a tie so the same file always loses.
        ages.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let excess = self.entries.len() - REMEMBERED;
        for (id, _) in ages.into_iter().take(excess) {
            self.entries.remove(&id);
        }
    }

    /// Remembers that this query reached this command.
    ///
    /// Called with whatever was in the field when the user committed, which is
    /// what makes it an abbreviation rather than a name: the point is to learn
    /// the short thing they type, not the long thing they eventually matched.
    pub fn record_query(&mut self, query: &str, id: &str, now: i64) {
        let query = query.trim().to_lowercase();

        if query.is_empty() || query.chars().count() > LEARNED_MAX_LEN {
            return;
        }

        let seen = self.learned.entry(query.clone()).or_default();
        let entry = seen.entry(id.to_string()).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;

        self.forget_oldest_queries(&query);
    }

    /// Keeps the map bounded, dropping the least recently used queries.
    ///
    /// `keep` is what was just recorded, and it is never dropped. Times are
    /// whole seconds, so everything used in the same second ties, and a tie
    /// among `HashMap` keys is broken by hash order. Without this the query
    /// the user just used can be the one forgotten by the very write that
    /// recorded it, **intermittently**: the same test passed and failed on
    /// consecutive runs of unchanged code, which is how this was found.
    fn forget_oldest_queries(&mut self, keep: &str) {
        if self.learned.len() <= LEARNED_QUERIES {
            return;
        }

        // The freshest time any command was chosen for that query.
        let mut ages: Vec<(String, i64)> = self
            .learned
            .iter()
            .filter(|(query, _)| query.as_str() != keep)
            .map(|(query, seen)| {
                let newest = seen.values().map(|(_, at)| *at).max().unwrap_or(0);
                (query.clone(), newest)
            })
            .collect();

        // By time, then by name. The name is not meaningful ordering, only
        // something stable: without it, which of a set of equally old queries
        // gets dropped changes between runs of identical code.
        ages.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        for (query, _) in ages.into_iter().take(self.learned.len() - LEARNED_QUERIES) {
            self.learned.remove(&query);
        }
    }

    /// What this query has taught, if anything.
    ///
    /// Fetched once per search rather than once per candidate: the map is
    /// keyed by query, so the caller looks it up and then asks it about each
    /// id in turn.
    pub fn learned_for(&self, query: &str) -> Option<&HashMap<String, (u32, i64)>> {
        self.learned.get(query.trim().to_lowercase().as_str())
    }

    /// What `query` and every remembered query it begins taught, summed by id: the root list's
    /// learned picks (SECTION-CS-SORT 2.7), so "no" leads with what "notepad" was picked for.
    /// One pass over at most [`LEARNED_QUERIES`] queries, once per search.
    pub fn learned_by_prefix(&self, query: &str) -> HashMap<&str, u32> {
        let query = query.trim().to_lowercase();
        let mut picks: HashMap<&str, u32> = HashMap::new();
        if query.is_empty() {
            return picks;
        }
        for (asked, reached) in &self.learned {
            if asked.starts_with(query.as_str()) {
                for (id, (count, _)) in reached {
                    *picks.entry(id.as_str()).or_insert(0) += count;
                }
            }
        }
        picks
    }

    /// How many distinct queries have taught something. For diagnostics.
    pub fn learned_len(&self) -> usize {
        self.learned.len()
    }

    /// Puts a query at the front of the history.
    ///
    /// Deduplicated by moving rather than by refusing: searching for the same
    /// thing twice should not leave it buried under everything done since, and
    /// it should not appear twice either.
    pub fn remember(&mut self, query: &str) {
        let query = query.trim().to_string();
        if query.is_empty() {
            return;
        }

        self.history.retain(|past| past != &query);
        self.history.insert(0, query);
        self.history.truncate(HISTORY);
    }

    /// What was typed before, most recent first.
    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Higher is more likely to be what the user wants.
    ///
    /// Recency sets the magnitude and frequency multiplies within it, rather
    /// than the two being added. Addition lets a stale habit outrank something
    /// used minutes ago, which is exactly backwards for a launcher: what you
    /// did recently is the best predictor of what you are about to do.
    ///
    /// A command used constantly but not for a month lands near the bottom,
    /// while one used constantly *and* recently dominates, which is the
    /// behaviour that makes the root list usually right before you type.
    /// The ids under a prefix, the ones reached for most first.
    ///
    /// For corpora that are not the index: a folder somebody moves things to
    /// is worth offering again, and it has no command to be. The prefix keeps
    /// them out of the way of everything else stored here.
    ///
    /// Scored the same way commands are, so "most recently and most often"
    /// means the same thing here as everywhere else.
    pub fn recent_with_prefix(&self, prefix: &str, limit: usize) -> Vec<String> {
        let now = crate::state::now_seconds();

        let mut found: Vec<(&String, i64)> = self
            .entries
            .keys()
            .filter(|id| id.starts_with(prefix))
            .map(|id| (id, self.score(id, now)))
            .collect();

        found.sort_by(|(a_id, a), (b_id, b)| b.cmp(a).then_with(|| a_id.cmp(b_id)));

        found
            .into_iter()
            .take(limit)
            .map(|(id, _)| id[prefix.len()..].to_string())
            .collect()
    }

    pub fn score(&self, id: &str, now: i64) -> i64 {
        let Some(&(count, last)) = self.entries.get(id) else {
            return 0;
        };

        let age = (now - last).max(0);
        let recency = RECENCY_TIERS
            .iter()
            .find(|(window, _)| age <= *window)
            .map(|(_, points)| *points)
            .unwrap_or(5);

        // Capped so a command launched hundreds of times cannot permanently
        // outrank everything regardless of the query. The +10 keeps a
        // once-used command at its full recency value rather than a tenth.
        let frequency = 10 + count.min(20) as i64;

        recency * frequency / 10
    }
}

// ------------------------------------------------------------- aliases

/// One name the user chose for one thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alias {
    /// What they type. Stored lowercased, because that is how it is compared.
    pub alias: String,
    /// The command id it stands for.
    pub command: String,
}

/// The names the user has chosen, ready to be asked about.
///
/// Two lookups because both directions are needed and both are hot: ranking
/// asks "does this command have an alias" once per candidate, and the window
/// asks "what is the alias for this row" once per drawn row.
#[derive(Debug, Clone, Default)]
pub struct Aliases {
    by_command: std::collections::HashMap<String, String>,
}

impl Aliases {
    pub fn new(aliases: &[Alias]) -> Self {
        Self {
            by_command: aliases
                .iter()
                .filter(|a| !a.alias.trim().is_empty() && !a.command.is_empty())
                .map(|a| (a.command.clone(), a.alias.trim().to_lowercase()))
                .collect(),
        }
    }

    pub fn for_command(&self, id: &str) -> Option<&str> {
        self.by_command.get(id).map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.by_command.is_empty()
    }
}

#[cfg(test)]
mod word_runs {
    use super::{match_class, CommandRecord, MatchClass};

    fn named(title: &str) -> CommandRecord {
        CommandRecord {
            tuning: Default::default(),
            id: title.to_lowercase(),
            extension: "test".into(),
            extension_title: "Test".into(),
            command: "run".into(),
            title: title.to_string(),
            subtitle: String::new(),
            description: String::new(),
            mode: "app".into(),
            entrypoint: String::new(),
            keywords: Vec::new(),
            icon: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            toggle: None,
        }
    }

    /// A name that holds the letters twice is judged by the better one.
    ///
    /// `CoreRenderer.cs` has `re` in the middle of "Core" and again where
    /// "Renderer" begins. Asking only about the first occurrence called this
    /// a mid-word substring, which is the weakest evidence the ranker has,
    /// while the name plainly starts a word with it.
    #[test]
    fn a_run_that_begins_a_word_later_is_still_a_word_match() {
        assert_eq!(
            match_class("re", &named("CoreRenderer.cs")),
            Some(MatchClass::TitleWord)
        );
    }

    /// And one that never begins a word is still only a substring.
    #[test]
    fn a_run_that_begins_no_word_is_still_a_substring() {
        assert_eq!(
            match_class("ignore", &named(".gitignore")),
            Some(MatchClass::TitleSubstring)
        );
    }

    /// The ordinary case has not moved.
    #[test]
    fn a_run_at_a_word_start_is_where_it_always_was() {
        assert_eq!(
            match_class("render", &named("CoreRenderer.cs")),
            Some(MatchClass::TitleWord)
        );
    }
}

/// How this command matched, and which characters of its title to highlight.
///
/// `None` when it did not match at all, which is the answer for almost every
/// entry on almost every query.
fn classify(
    needle: &[char],
    command: &CommandRecord,
    alias: Option<&str>,
    learned: Option<&HashMap<String, (u32, i64)>>,
) -> Option<(MatchClass, Vec<usize>)> {
    // Checked before the title, because it outranks it. The alias is already
    // lowercased when it is stored, and the needle is lowercased by the
    // caller, so this is a comparison rather than a normalisation.
    if let Some(alias) = alias {
        if alias.chars().eq(needle.iter().copied()) {
            // No matched indices: the letters that matched are not in the
            // title, so highlighting positions in it would underline the
            // wrong characters.
            return Some((MatchClass::Alias, Vec::new()));
        }
    }

    // What this exact query has reached before. Checked after an alias, which
    // was stated, and before the title, which is inference.
    //
    // **This does not make a non-match into a match.** The command still has
    // to be something the query would have found anyway; learning promotes it
    // past the things that outranked it, rather than conjuring it out of a
    // corpus of fifteen hundred entries because the letters were typed once.
    // Without that rule a stray Enter puts an unrelated result at the top of a
    // query it has nothing to do with, which is unexplainable from the screen.
    let taught = learned
        .and_then(|seen| seen.get(&command.id))
        .is_some_and(|(count, _)| *count >= LEARNED_AT);

    // The text match still has to hold. Promotion is what learning does; it
    // does not create a match that was never there.
    let (class, matched) = classify_text(needle, command)?;

    Some(if taught {
        (MatchClass::Learned, matched)
    } else {
        (class, matched)
    })
}

/// Whether every word of a phrase lands somewhere on this command.
///
/// A match otherwise has to happen inside one field, and `audio output`
/// reached nothing at all: both words are keywords of the audio switches, and
/// no single field holds the phrase. The row was not ranked badly, it was not
/// there.
///
/// Strict on purpose. Each word has to be a whole word of the title or a
/// keyword of its own, never a subsequence, because a phrase matched loosely
/// would find something for almost anything typed. Two words minimum: a single
/// word has already been asked about everywhere this could ask.
fn every_word_lands(needle: &[char], command: &CommandRecord) -> bool {
    let typed: String = needle.iter().collect();
    let words: Vec<&str> = typed.split_whitespace().collect();

    if words.len() < 2 {
        return false;
    }

    words.iter().all(|word| {
        let word: Vec<char> = word.chars().collect();

        let in_title = match_name(&word, &command.title).is_some_and(|(class, _)| {
            matches!(class, MatchClass::ExactTitle | MatchClass::TitleWord)
        });

        in_title
            || command
                .keywords
                .iter()
                .any(|keyword| keyword.chars().map(lower_one).eq(word.iter().copied()))
    })
}

/// The longest a field can be and still be read as a name.
///
/// Beyond this it is prose, and the two clever rules below stop meaning
/// anything: the initials of a paragraph spell almost any short word, and a
/// scattered match has hundreds of places to find each letter. A snippet body
/// is prose. A keyword is a name; the longest Flashrail ships is under thirty
/// characters.
const NAME_LIMIT: usize = 48;

/// Whether the query matches a field that is not the title.
///
/// `fuzzy_with` on its own is an unbounded subsequence: over a long enough
/// string, almost any query matches. That is tolerable on a title, which is
/// short and which the caller already gates by word start and widest gap. It
/// was not tolerable here, because **a snippet's entire body is one of its
/// keywords**. A three hundred character snippet contains the letters of very
/// nearly anything in order, so every snippet matched every query and sat in
/// the results under whatever was actually being looked for.
///
/// Two rules for prose, three for a name.
///
/// The letters together always count, wherever they sit: that is what "that
/// phrase is in there" means, it is the only useful way to search a body of
/// text, and `mail` finding the keyword "email" is a contract this ranker
/// already had. On something short enough to be a name, the initials
/// of its words count too, so `vm` still finds the keyword "volume mixer", and
/// so does a scattered match held to the discipline a title gets: starting at
/// a word, never jumping more than [`MAX_GAP`].
///
/// Both of the extra rules are refused on prose, and each was refused for a
/// reason found by a test rather than guessed at. The initials of an ordinary
/// two-sentence snippet spell `figma`. A gap of three has hundreds of chances
/// to be met over that many characters.
fn matches_another_field(needle: &[char], text: &str) -> bool {
    if needle.is_empty() {
        return false;
    }

    let hay: Vec<char> = text.chars().collect();
    // `lower_one` is one character in and one out, so indices stay usable.
    let lower: Vec<char> = hay.iter().copied().map(lower_one).collect();

    // A contiguous run, anywhere, including inside a word: `mail` finds the
    // keyword "email", which is a contract this ranker already had a test for.
    // Position matters for a scattered match, where it is the only thing
    // separating intent from coincidence, and not for letters found together.
    if find_run(&lower, needle).is_some() {
        return true;
    }

    if hay.len() > NAME_LIMIT {
        return false;
    }

    if initials(needle, &hay).is_some() {
        return true;
    }

    let Some((_, matched)) = fuzzy_with(needle, text) else {
        return false;
    };

    matched.first().is_some_and(|&at| begins_a_word(&hay, at)) && widest_gap(&matched) <= MAX_GAP
}

fn classify_text(needle: &[char], command: &CommandRecord) -> Option<(MatchClass, Vec<usize>)> {
    if let Some(found) = match_name(needle, &command.title) {
        return Some(found);
    }

    /*
     * An extension's name is a name, not a category.
     *
     * `extension_title` is the category for everything else in the index:
     * "Application", "Windows Tools", "Notes". For a command an extension
     * provides it is the extension's own name, and that name is what somebody
     * types to reach it: "locals" for LocalSend's eight commands, none of
     * which has "local" in its title. Read as a category, that match was
     * `Elsewhere`, the weakest class there is, and every one of those
     * commands sat under a program that merely shared the name.
     *
     * So the name is matched the way a title is, and the commands take that
     * class. No highlight, because the letters matched are not in the title
     * the row draws. Typo forgiveness is not extended to it; that stays with
     * the title alone.
     */
    if from_an_extension(command) {
        if let Some((class, _)) = match_name(needle, &command.extension_title) {
            return Some((class, Vec::new()));
        }
    }

    // Nothing in the title. The other sources are searched but never
    // highlighted, since their indices would point into the wrong string.
    // No highlight for either of these: what matched is not in the title, so
    // marking positions in it would underline the wrong characters.
    if command
        .keywords
        .iter()
        .any(|keyword| keyword.chars().map(lower_one).eq(needle.iter().copied()))
    {
        return Some((MatchClass::KeywordExact, Vec::new()));
    }

    /*
     * The category, named exactly.
     *
     * "game" is the word for a kind of thing, and typing it is how somebody
     * asks for that kind. Answering it as `Elsewhere`, which is what a
     * category match used to be, put every installed game below anything that
     * merely had the letters in its name: searching "game" offered the emoji
     * called "video game" first, because that is a whole word of its title,
     * and the seven games underneath it were the weakest class the ranker
     * has.
     *
     * Exactly, not partly. A category that merely contains the letters is
     * still `Elsewhere` below, because "app" appearing inside "Application"
     * is a coincidence of spelling rather than somebody naming a kind.
     */
    if command
        .extension_title
        .chars()
        .map(lower_one)
        .eq(needle.iter().copied())
    {
        return Some((MatchClass::KeywordExact, Vec::new()));
    }

    // A setting's area is its subtitle and not a keyword (CS1 M2), and read as one more field
    // here (CS1 m6): the AI's tool finds "privacy" pages by their area.
    if matches_another_field(needle, &command.extension_title)
        || command
            .keywords
            .iter()
            .any(|keyword| matches_another_field(needle, keyword))
        || (command.mode == "setting" && matches_another_field(needle, &command.subtitle))
    {
        return Some((MatchClass::Elsewhere, Vec::new()));
    }

    // A phrase whose words are spread across the fields rather than sitting
    // together in one of them.
    if every_word_lands(needle, command) {
        return Some((MatchClass::Elsewhere, Vec::new()));
    }

    // Last resort. Nothing matched, so ask whether this was a slip of the
    // fingers. No highlight comes back: the characters that were typed are
    // not the characters in the title, and pointing at them would be a lie.
    let budget = typo_budget(needle.len());
    looks_like_a_typo_of(needle, &command.title, budget)
        .then(|| (MatchClass::TitleTypo, Vec::new()))
}

/// How many single-character mistakes are forgiven at this query length.
///
/// Nothing under four characters, because at three a budget of one matches an
/// enormous share of any index and the list fills with things the user did not
/// ask for. The allowance grows with length because a longer word gives the
/// distance more to work with before a match becomes a coincidence.
fn typo_budget(length: usize) -> usize {
    match length {
        0..=3 => 0,
        4..=6 => 1,
        _ => 2,
    }
}

/// Edit distance counting an adjacent swap as one mistake, not two.
///
/// Optimal string alignment rather than plain Levenshtein, and the difference
/// is the whole point: **transposition is the typo people actually make.**
/// `chorme` for `chrome` is one slip of the fingers and Levenshtein calls it
/// two edits, which puts it outside any budget tight enough to be useful.
///
/// Returns `None` as soon as the distance cannot come in under `budget`, so
/// the common case (two unrelated words) stops after a row or two.
fn near_miss(a: &[char], b: &[char], budget: usize) -> Option<usize> {
    // A length difference is already that many edits.
    if a.len().abs_diff(b.len()) > budget {
        return None;
    }

    // Three rows, rotated rather than reallocated. All three start at full
    // width: the rotation below hands the oldest row back as scratch, and an
    // empty one arrives at `current[0] = i` as an out-of-bounds write.
    let mut prev2: Vec<usize> = vec![0; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut current: Vec<usize> = vec![0; b.len() + 1];

    for i in 1..=a.len() {
        current[0] = i;
        let mut best = current[0];

        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut value = (current[j - 1] + 1)
                .min(prev[j] + 1)
                .min(prev[j - 1] + cost);

            // The transposition case: the two characters are swapped.
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                value = value.min(prev2[j - 2] + 1);
            }

            current[j] = value;
            best = best.min(value);
        }

        // Every alignment through this row already costs more than allowed.
        if best > budget {
            return None;
        }

        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut current);
    }

    (prev[b.len()] <= budget).then_some(prev[b.len()])
}

/// Whether some word of the title is a near-miss for what was typed.
///
/// Word by word rather than against the whole title, because a title is
/// usually several words and the typo is in one of them: `chorme` should find
/// Google Chrome, and comparing it against the whole name never will.
fn looks_like_a_typo_of(needle: &[char], title: &str, budget: usize) -> bool {
    if budget == 0 {
        return false;
    }

    /*
     * One buffer, filled a word at a time.
     *
     * This is the last thing asked of a candidate that matched nothing, which
     * means it is asked of nearly every entry in the index on nearly every
     * keystroke. `to_lowercase()` allocated a String for each of them, and
     * collecting each word allocated again. Neither survived the call.
     *
     * The rest of `fuzzy_with`'s doc comment makes the same point about the
     * same kind of waste, and this was the one place still doing it.
     */
    let mut word: Vec<char> = Vec::with_capacity(24);

    for c in title.chars() {
        if c.is_alphanumeric() {
            word.push(lower_one(c));
            continue;
        }

        if !word.is_empty() {
            if near_miss(needle, &word, budget).is_some() {
                return true;
            }
            word.clear();
        }
    }

    !word.is_empty() && near_miss(needle, &word, budget).is_some()
}

/// How a query matched this command, if it did.
///
/// Public because the class is a fact about the result worth having outside
/// ranking: the tests assert stability against it, and grouping the list by
/// it is the obvious next use.
pub fn match_class(query: &str, command: &CommandRecord) -> Option<MatchClass> {
    let needle: Vec<char> = query.trim().to_lowercase().chars().collect();
    classify(&needle, command, None, None).map(|(class, _)| class)
}

/// Whether a match is good enough to volunteer beside things that were asked
/// for.
///
/// A separate corpus appended to the root list has to earn its place. Emoji
/// matched loosely would put a smiley in the middle of every search: there are
/// nearly two thousand of them and their names are ordinary words, so a
/// scattered subsequence finds a dozen for almost anything typed.
///
/// So only the classes that mean the user named the thing: the whole title,
/// the start of it, a keyword exactly, or something they set or taught
/// themselves. Not a substring, not a subsequence, not a near miss.
pub fn is_strong(class: MatchClass) -> bool {
    matches!(
        class,
        MatchClass::Alias
            | MatchClass::Learned
            | MatchClass::ExactTitle
            | MatchClass::TitleWord
            | MatchClass::TitleWordStarts
            | MatchClass::KeywordExact
    )
}

/// The same, for a command the user has given a name of their own.
pub fn match_class_with_alias(
    query: &str,
    command: &CommandRecord,
    alias: &str,
) -> Option<MatchClass> {
    let needle: Vec<char> = query.trim().to_lowercase().chars().collect();
    classify(&needle, command, Some(alias), None).map(|(class, _)| class)
}

// ----------------------------------------------------------------- search

/// How many results a search may return.
///
/// History worth keeping, because both mistakes are easy to repeat. It was
/// first 50, which silently capped the root list at 50 of about 1,400 indexed
/// entries: every source added past that point was invisible, and the symptom
/// looked exactly like the indexing not working at all. It was then raised to
/// 2,000, above the corpus, which is not a limit at all and meant **every
/// search serialised the entire index across the IPC boundary**, measured at
/// 534 KB for an empty query against a list that draws about fifteen rows.
///
/// 120 is the number that is a limit without being a wall. Ranking still
/// considers every entry; this is only how many survive to be sent. Anything
/// past the first hundred was never going to be found by scrolling, only by
/// typing more, and typing more re-runs the search over the whole corpus.
pub const SEARCH_LIMIT: usize = 5000;

/// What a Windows switch is worth before anybody has ever pressed it.
///
/// Set just above a page opened **once earlier today**, which scores 77, and
/// below one opened several times in the last hour. So a switch beats a page
/// somebody happened to visit, and loses to one they actually rely on.
const SWITCH_FLOOR: i64 = 80;

/// Where the conversation you left ranks.
///
/// Above everything, including the empty query, which is the one place the
/// switch floor above deliberately does not apply. The reasoning differs
/// because the rows differ: there are twelve switches and they would bury a
/// list ordered by what you reach for, whereas there is only ever one of
/// these and it expires by itself within ten minutes.
///
/// The number is arithmetic rather than taste. Frecency tops out at 300: the
/// best recency tier is 100 and the capped frequency multiplier is 30, over
/// ten. So anything above 300 is first, and 400 says so without being
/// `i64::MAX`, which would also outrank a calculator answer.
const CONVERSATION_FLOOR: i64 = 400;

/// Ranks commands for a query.
///
/// An empty query is the root list, ordered purely by frecency, which is what
/// a user sees every time they summon without typing.
pub fn search(
    commands: &[CommandRecord],
    query: &str,
    frecency: &Frecency,
    now: i64,
    limit: usize,
) -> Vec<RankedCommand> {
    search_excluding(
        commands,
        query,
        frecency,
        &Aliases::default(),
        now,
        limit,
        Excluded::none(),
        // Nothing pinned: this wrapper is the plain ranking, not the root
        // list somebody has arranged.
        &[],
    )
}

/// The corpus is borrowed, never collected.
///
/// This runs on **every keystroke** against an index of well over a thousand
/// entries, so taking an iterator rather than a slice is what lets a caller
/// chain two sources together without deep-copying either. An earlier version
/// cloned the whole index per character typed, which is thousands of string
/// allocations for one keypress.

/// The same search, with the user's exclusion terms applied.
///
/// Mirrors `files::search` and `files::search_with`: the plain name is the
/// common case, the long one carries the settings.
pub fn search_excluding<'a>(
    commands: impl IntoIterator<Item = &'a CommandRecord>,
    query: &str,
    frecency: &Frecency,
    aliases: &Aliases,
    now: i64,
    limit: usize,
    off: Excluded<'_>,
    pinned: &[String],
) -> Vec<RankedCommand> {
    let query = query.trim();

    // Lowercased and collected once for the whole search rather than once per
    // candidate. See `fuzzy_with` for what that was costing.
    let needle: Vec<char> = query.to_lowercase().chars().collect();

    // Looked up once for the whole search. The map is keyed by query, so
    // fetching it per candidate would be a hash of the same string fifteen
    // hundred times per keystroke.
    let learned = frecency.learned_for(query);

    // Scored by reference, cloned afterwards.
    //
    // The previous version cloned a whole `CommandRecord`, keywords vector and
    // all, for every candidate that matched, and then threw all but the first
    // `limit` of them away. On an empty query that is fourteen hundred deep
    // clones to produce a hundred results. Borrowing until the truncation is
    // done means only the survivors are ever copied.
    //
    // (class, weight, command, matched). See the sort below for why the
    // ordering is these four things and not a single score.
    let mut scored: Vec<(MatchClass, i64, &CommandRecord, Vec<usize>)> = Vec::new();

    // Filtered here rather than at scan time so removing a term brings its
    // entries straight back, with no reindex.
    let excluded: Vec<String> = off
        .terms
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();

    for command in commands {
        if !excluded.is_empty() && is_excluded(command, &excluded) {
            continue;
        }

        if !off.ids.is_empty() && is_hidden(command, off.ids) {
            continue;
        }

        // An empty query is the root list, where everything matched equally
        // and the order is purely what you reach for most.
        let (class, matched) = if query.is_empty() {
            (MatchClass::ExactTitle, Vec::new())
        } else {
            match classify(&needle, command, aliases.for_command(&command.id), learned) {
                Some(found) => found,
                None => continue,
            }
        };

        let mut weight = frecency.score(&command.id, now);

        // A bare PATH executable is usually not what someone means. There are
        // roughly a thousand of them against a couple of hundred real
        // applications, so without this a CLI tool wins on any short query.
        // A penalty rather than exclusion: they are still reachable by name.
        if command.mode == "exe" {
            weight -= 12;
        }

        /*
         * A switch you have never pressed still ranks as a familiar one.
         *
         * `bluetooth` put three settings pages above "Turn Bluetooth Off". One
         * of them opens a window where the thing can be done and the other
         * does it, and somebody who typed the name of a switch asked for the
         * switch.
         *
         * A floor rather than a bonus, and the difference is the whole reason
         * this works. A bonus of a dozen points was swamped: a settings page
         * opened **once, earlier today** scores 77, because recency dominates
         * the frecency curve. The floor says a switch is never ranked as
         * though it were unknown, which is the honest claim: these are twelve
         * things Flashrail ships, not one of fifteen hundred scanned entries it
         * knows nothing about.
         *
         * `max`, so a switch that really is used keeps its own larger score,
         * and a page somebody opens *repeatedly* still wins. That is a
         * preference worth honouring; one visit is not.
         *
         * Not applied to the empty query, where every row matches and this
         * would push twelve switches to the top of a list that is supposed to
         * be ordered by what you reach for.
         */
        if !query.is_empty() && command.mode == "system" {
            weight = weight.max(SWITCH_FLOOR);
        }

        // Where you were, above what exists. On the empty query as well, for
        // the reason written on the constant.
        if command.mode == "conversation" {
            weight = weight.max(CONVERSATION_FLOOR);
        }

        scored.push((class, weight, command, matched));
    }

    /*
     * Four keys, and every one of them is stable while you type.
     *
     * Class first, so a result only changes position when the *kind* of match
     * changes. Then how much you reach for it. Then the shorter title, which
     * is the honest reading of two equally good matches: the query covers more
     * of it. Then the name, so ties are alphabetical rather than arbitrary.
     *
     * What is deliberately absent is the fuzzy score itself. It moves by a
     * point or two on every keystroke, so ordering by it lets results trade
     * places constantly and the row someone is reaching for slides out from
     * under their finger. It still decides the class; it just no longer
     * decides the position within one.
     *
     * ## Except with nothing typed
     *
     * The shorter title is only meaningful *against a query*: it says the
     * query covers more of that title. With nothing typed there is no query to
     * cover anything, so the rule stops being a reading of the match and turns
     * into "short names first", which is an order nobody chose and nobody can
     * predict. The opening list read Ai, Cmd, Edge, Gmail down to the longest
     * name on the machine.
     *
     * So with an empty query it is frecency, then alphabetical: what you reach
     * for, and then a list somebody can actually find their way down.
     */
    let typed = !query.is_empty();

    /*
     * Where a pinned entry sits, or nowhere.
     *
     * The position in the list is the order somebody arranged, so it is the
     * sort key rather than a bonus: a bonus large enough to beat frecency
     * would still let the most-launched pin drift to the top, which is
     * exactly the arranging being undone.
     *
     * Only on an empty query, and that is the whole design. With something
     * typed, a pin leading would put an unrelated pinned row above an exact
     * title match, which is a worse list than no pins at all. Pinning says
     * "keep this where I can see it when I have not asked for anything".
     */
    let pin_of = |id: &str| {
        if typed {
            return usize::MAX;
        }

        pinned
            .iter()
            .position(|one| one == id)
            .unwrap_or(usize::MAX)
    };

    /*
     * An extension's command before the application it is about.
     *
     * Typing "local" with LocalSend installed as a program and as an
     * extension put the program first: it had been launched before and the
     * extension had not, so frecency decided. But the extension is there
     * because somebody wanted LocalSend *inside Flashrail*, and an extension that
     * can only be reached after the program it wraps has been pushed aside
     * is an extension that never gets used. So within one match class an
     * extension command leads, and frecency orders what is left.
     *
     * Within a class only: a program whose title is the query still beats an
     * extension command that merely mentions it. And only with something
     * typed; the empty list is what you reach for, and an installed
     * extension is not a claim about that.
     *
     * A two-valued key rather than a rule about applications specifically,
     * because a comparator that orders one pair and leaves the rest to
     * frecency is not a total order, and `sort_by` is entitled to a total
     * order.
     */
    let reach_of = |command: &CommandRecord| {
        if typed && from_an_extension(command) {
            0
        } else {
            1
        }
    };

    scored.sort_by(
        |(a_class, a_weight, a, a_matched), (b_class, b_weight, b, b_matched)| {
            pin_of(&a.id)
                .cmp(&pin_of(&b.id))
                .then_with(|| a_class.cmp(b_class))
                .then_with(|| reach_of(a).cmp(&reach_of(b)))
                /*
                 * The row whose own title carries the match, before a row reached
                 * through its extension's name.
                 *
                 * "gen" is the start of "Generate UUID" and the start of a word
                 * in "UUID Generator", and the second reaches "View History" too.
                 * Same class; but one of them is underlined and the other is a
                 * sibling that happens to share a parent. A title match is the
                 * one with positions to draw, which is what tells them apart.
                 */
                .then_with(|| a_matched.is_empty().cmp(&b_matched.is_empty()))
                .then_with(|| b_weight.cmp(a_weight))
                .then_with(|| {
                    if typed {
                        a.title.chars().count().cmp(&b.title.chars().count())
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.title.cmp(&b.title))
        },
    );
    scored.truncate(limit);

    scored
        .into_iter()
        .map(|(class, weight, command, matched)| RankedCommand {
            class,
            command: command.clone(),
            score: weight,
            matched,
        })
        .collect()
}

/// How a root row was found (SECTION-CS-SORT 2.3, step 3): by its title, then by a name (an
/// extension's own, a program's, a snippet collection's), then by a keyword, a phrase across
/// fields or its category, then as a typo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FoundBy {
    Title,
    Name,
    Keyword,
    Typo,
}

/// Where a root row's kind sorts inside a level (SECTION-CS-SORT 2.4): applications; commands;
/// open windows; Windows Settings and Control Panel; Flashrail's own settings; PATH tools;
/// anything else.
pub fn root_kind(mode: &str) -> u8 {
    match mode {
        "app" | "cli" => 0,
        "builtin" | "view" | "no-view" | "script" | "script-arg" | "quicklink"
        | "quicklink-arg" | "snippet" | "system" | "workspace" | "conversation" => 1,
        "window" | "control" => 2,
        "setting" => 3,
        "flashrail-setting" => 4,
        "exe" => 5,
        _ => 6,
    }
}

/// What an application's usage is worth in the root list (D277, SECTION-CS-SORT 8): the points
/// of the first step whose usage weight ([`Frecency::score`]) it reaches. A daily habit used this
/// week weighs 120 or more; one open today, five this week or a habit stopped two weeks ago 60 to
/// 119; one open this week, weekly use or a habit stopped a month ago less. The weight falls as
/// the last open ages, so the lift fades with it. The first step's points are the bound.
const USAGE_LIFT: [(i64, i16); 2] = [(120, 2), (60, 1)];

/// The points [`USAGE_LIFT`] gives a usage weight; 0 below its last step.
fn usage_lift(weight: i64) -> i16 {
    USAGE_LIFT
        .iter()
        .find(|(at, _)| weight >= *at)
        .map_or(0, |(_, lift)| *lift)
}

/// For one title: Windows Settings, then Control Panel, then Windows Tools (2.3 step 9).
fn settings_rank(category: &str) -> u8 {
    match category {
        "Windows Settings" => 0,
        "Control Panel" => 1,
        "Windows Tools" => 2,
        _ => 3,
    }
}

/// The name a root row is also found by, for the modes whose `extension_title` is a name: an
/// extension's own, a window's or a control's program, a snippet's collection (not the filler
/// "Snippets"). Every other mode's `extension_title` is a category, which never matches.
fn root_name(command: &CommandRecord) -> Option<&str> {
    let name = command.extension_title.as_str();
    let named = match command.mode.as_str() {
        "view" | "no-view" | "window" | "control" => true,
        "snippet" => name != "Snippets",
        _ => false,
    };
    (named && !name.trim().is_empty()).then_some(name)
}

/// The keyword of a snippet's record that is its text (`snippet_record` writes the trigger, the
/// text, the collection and then the tags).
const SNIPPET_BODY: usize = 1;

/// How the typed query lists one row in the root list: its points, what found it and its
/// title's own points; `None` when nothing does (SECTION-CS-SORT 2.1, 2.2; D267).
pub(crate) fn root_found(
    needle: &crate::root_match::Needle,
    command: &CommandRecord,
    scratch: &mut crate::root_match::Scratch,
) -> Option<(i16, FoundBy, i16)> {
    use crate::root_match as root;

    let mut title = root::root_points(needle, &command.title, scratch)
        .filter(|points| *points >= 1)
        .unwrap_or(0);
    // D267 a: a switch that holds the query as a whole word leads every page that holds it.
    if title > 0 && command.mode == "system" && crate::system::is_switch(&command.entrypoint) {
        if let Some(lifted) = root::as_whole_title(needle, &command.title, scratch) {
            title = title.max(lifted);
        }
    }
    let mut best = (title > 0).then_some((title, FoundBy::Title, title));
    if let Some(name) = root_name(command) {
        if let Some(by_name) = root::root_points(needle, name, scratch)
            .filter(|points| *points >= 1 && *points > title)
        {
            best = Some((by_name, FoundBy::Name, title));
        }
    }
    if best.is_some() {
        return best;
    }

    let snippet = command.mode == "snippet";
    // A settings row's tuning is read as its keywords are, split as it goes (SECTION-CS2 4.3).
    let by_keyword = command.keywords.iter().enumerate().any(|(at, keyword)| {
        if snippet && at == SNIPPET_BODY {
            root::body_hit(needle, keyword)
        } else {
            root::keyword_hit(needle, keyword)
        }
    }) || command
        .tuning
        .split(';')
        .any(|word| !word.is_empty() && root::keyword_hit(needle, word));
    let area = (command.mode == "setting").then_some(command.subtitle.as_str());
    // D267 c: a game is listed for its category typed in full, below every name match.
    let category = command.mode == "app"
        && command.extension_title == "Game"
        && needle.chars.iter().copied().eq("game".chars());
    if by_keyword
        || category
        || root::phrase_hit(
            needle,
            &command.title,
            &command.keywords,
            &command.tuning,
            area,
        )
    {
        return Some((0, FoundBy::Keyword, 0));
    }

    let budget = typo_budget(needle.chars.len());
    looks_like_a_typo_of(&needle.chars, &command.title, budget).then_some((-1, FoundBy::Typo, 0))
}

/// One root row on its way through the sort.
#[derive(Clone, Copy)]
struct Rooted<'a> {
    command: &'a CommandRecord,
    /// 0 an alias typed in full, 1 a learned pick, 2 everything else.
    stated: u8,
    /// How often this exact query reached the row (CS1 M1): among learned picks it comes first,
    /// so picks made for longer queries that start with it never outvote it.
    exact: u32,
    /// How often this query and every remembered query it begins reached the row, summed.
    picks: u32,
    points: i16,
    by: FoundBy,
    own: i16,
    weight: i64,
    /// The points an application's usage adds (D277); a command that takes an application's
    /// place (D267 b) rises by that application's.
    lift: i16,
    /// Whose place it takes (D267 b): its own, or the application its extension is about.
    place: usize,
    /// 0 when it takes an application's place, just before it.
    lead: u8,
}

/// The root list: the launcher's search of everything it holds (SECTION-CS-SORT).
///
/// With something typed, every row is scored by how the letters land in its title (or its name),
/// and the list is one comparison, total: an alias typed in full, then a learned pick (by its
/// picks for this exact query, then for this query and the queries it begins); then points (an
/// application's usage lift added, [`USAGE_LIFT`]); then found by title, name,
/// keyword, typo; then kind; then the title's own points; then usage; then A to Z (accents and
/// case folded, digits as numbers); then the title as written; then Windows Settings, Control
/// Panel, Windows Tools; then the id. An extension's commands take the place of the application
/// they are about at equal points, just before it (D267 b).
///
/// It takes [`search_excluding`]'s duties (CS1 M3): excluded terms and hidden ids are left out
/// before anything is scored; aliases and learned picks lead; pins lead the empty query only. A
/// row's `class` is [`MatchClass::Alias`] or [`MatchClass::Learned`] for a stated row, and
/// otherwise strong exactly when it sits above SECTION-CS-SORT 2.9's line (found by its title or
/// a name with at least as many points as letters typed): `TitleWordStarts` above it,
/// `TitleSubsequence` below it, `TitleTypo` for a typo. `splice_suggestions` reads that line.
///
/// The empty query is the root list as it always was (pins, then usage, a PATH tool 12 below),
/// its ties A to Z.
#[allow(clippy::too_many_arguments)]
pub fn search_root<'a>(
    commands: impl IntoIterator<Item = &'a CommandRecord>,
    query: &str,
    frecency: &Frecency,
    aliases: &Aliases,
    now: i64,
    limit: usize,
    off: Excluded<'_>,
    pinned: &[String],
) -> Vec<RankedCommand> {
    use crate::root_match as root;
    use std::cmp::Ordering;

    let query = query.trim();
    let excluded: Vec<String> = off
        .terms
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let left_out = |command: &CommandRecord| {
        (!excluded.is_empty() && is_excluded(command, &excluded))
            || (!off.ids.is_empty() && is_hidden(command, off.ids))
    };
    let usage = |command: &CommandRecord| {
        let mut weight = frecency.score(&command.id, now);
        if command.mode == "exe" {
            weight -= 12;
        }
        if command.mode == "conversation" {
            weight = weight.max(CONVERSATION_FLOOR);
        }
        weight
    };

    if query.is_empty() {
        let pin_of = |id: &str| {
            pinned
                .iter()
                .position(|one| one == id)
                .unwrap_or(usize::MAX)
        };
        let mut rows: Vec<(usize, i64, &CommandRecord)> = commands
            .into_iter()
            .filter(|command| !left_out(command))
            .map(|command| (pin_of(&command.id), usage(command), command))
            .collect();
        rows.sort_by(|(a_pin, a_weight, a), (b_pin, b_weight, b)| {
            a_pin
                .cmp(b_pin)
                .then_with(|| b_weight.cmp(a_weight))
                .then_with(|| root::a_to_z(&a.title, &b.title))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.id.cmp(&b.id))
        });
        rows.truncate(limit);
        return rows
            .into_iter()
            .map(|(_, weight, command)| RankedCommand {
                command: command.clone(),
                score: weight,
                matched: Vec::new(),
                class: MatchClass::ExactTitle,
            })
            .collect();
    }

    let needle = root::Needle::new(query);
    let learned = frecency.learned_by_prefix(query);
    let learned_exactly = frecency.learned_for(query);
    let letters = needle.letters() as i16;
    let mut scratch = root::Scratch::default();
    let mut rows: Vec<Rooted<'a>> = Vec::new();

    for command in commands {
        if left_out(command) {
            continue;
        }
        let aliased = aliases
            .for_command(&command.id)
            .is_some_and(|alias| alias.chars().eq(needle.chars.iter().copied()));
        let mut found = root_found(&needle, command, &mut scratch);
        // Boost FlashRail Settings when the user types "settings" or "preferences"
        // (or a >= 4-letter prefix) so it ranks #1/#2 right beside Windows Settings (R1).
        if command.id == "flashrail:settings" {
            let q_lower = query.to_ascii_lowercase();
            let wants_settings = q_lower.len() >= 4
                && ("settings".starts_with(&q_lower) || "preferences".starts_with(&q_lower));
            if wants_settings {
                let target_points = root::root_points(&needle, "Settings", &mut scratch)
                    .or_else(|| root::root_points(&needle, "Preferences", &mut scratch))
                    .unwrap_or(letters + 4);
                let boosted = match found {
                    Some((pts, _, own)) => (
                        pts.max(target_points),
                        FoundBy::Title,
                        own.max(target_points),
                    ),
                    None => (target_points, FoundBy::Title, target_points),
                };
                found = Some(boosted);
            }
        }
        let picks = learned.get(command.id.as_str()).copied().unwrap_or(0);
        // A pick still needs the text to match: the root's rules, or the matcher the pick was
        // learned under, so one recorded before C-s keeps leading (R1 M6).
        let taught = picks >= LEARNED_AT
            && (found.is_some() || classify_text(&needle.chars, command).is_some());
        let stated = if aliased {
            0
        } else if taught {
            1
        } else {
            2
        };
        let Some((points, by, own)) = found.or((stated < 2).then_some((0, FoundBy::Keyword, 0)))
        else {
            continue;
        };
        let weight = usage(command);
        // D277: an application used often counts as a few points more, when its title already
        // puts it above 2.9's line, and never past a title whose first whole word was typed.
        let lift = if stated == 2
            && by == FoundBy::Title
            && root_kind(&command.mode) == 0
            && points >= letters
        {
            (points + usage_lift(weight)).min(points.max(root::first_whole_word(letters))) - points
        } else {
            0
        };
        let exact = learned_exactly
            .and_then(|reached| reached.get(&command.id))
            .map_or(0, |(count, _)| *count);
        let place = rows.len();
        rows.push(Rooted {
            command,
            stated,
            exact,
            picks,
            points,
            by,
            own,
            weight,
            lift,
            place,
            lead: 1,
        });
    }

    // D267 b: an extension's commands lead the program they are about at equal points.
    let mut programs: HashMap<(String, i16), usize> = HashMap::new();
    for (at, row) in rows.iter().enumerate() {
        if matches!(row.command.mode.as_str(), "app" | "cli") && row.stated == 2 {
            // Two programs of one name: the one with the first id, whatever order they came in.
            programs
                .entry((row.command.title.to_lowercase(), row.points))
                .and_modify(|kept| {
                    if rows[*kept].command.id > row.command.id {
                        *kept = at;
                    }
                })
                .or_insert(at);
        }
    }
    if !programs.is_empty() {
        for row in rows.iter_mut() {
            if from_an_extension(row.command) && row.stated == 2 {
                let about = (row.command.extension_title.to_lowercase(), row.points);
                if let Some(&program) = programs.get(&about) {
                    row.place = program;
                    row.lead = 0;
                }
            }
        }
    }
    // D277's lift, after D267 b has matched points: a command that takes an application's place
    // rises with it.
    for at in 0..rows.len() {
        let lift = rows[rows[at].place].lift;
        let row = &mut rows[at];
        row.points += lift;
        if row.place == at {
            row.own += lift;
        }
    }

    let place_order = |a: &Rooted<'_>, b: &Rooted<'_>| {
        a.by.cmp(&b.by)
            .then_with(|| root_kind(&a.command.mode).cmp(&root_kind(&b.command.mode)))
            .then_with(|| b.own.cmp(&a.own))
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| root::a_to_z(&a.command.title, &b.command.title))
            .then_with(|| a.command.title.cmp(&b.command.title))
            .then_with(|| {
                settings_rank(&a.command.extension_title)
                    .cmp(&settings_rank(&b.command.extension_title))
            })
    };
    let snapshot: Vec<Rooted<'a>> = rows.clone();
    rows.sort_by(|a, b| {
        let (a_place, b_place) = (&snapshot[a.place], &snapshot[b.place]);
        let order = a
            .stated
            .cmp(&b.stated)
            .then_with(|| {
                if a.stated == 1 && b.stated == 1 {
                    b.exact.cmp(&a.exact).then_with(|| b.picks.cmp(&a.picks))
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| b.points.cmp(&a.points))
            .then_with(|| place_order(a_place, b_place))
            .then_with(|| a_place.command.id.cmp(&b_place.command.id))
            .then_with(|| a.lead.cmp(&b.lead))
            .then_with(|| place_order(a, b));
        order.then_with(|| a.command.id.cmp(&b.command.id))
    });
    rows.truncate(limit);

    rows.into_iter()
        .map(|row| {
            let class = match (row.stated, row.by) {
                (0, _) => MatchClass::Alias,
                (1, _) => MatchClass::Learned,
                (_, FoundBy::Typo) => MatchClass::TitleTypo,
                (_, FoundBy::Title | FoundBy::Name) if row.points >= letters => {
                    MatchClass::TitleWordStarts
                }
                _ => MatchClass::TitleSubsequence,
            };
            let matched = if row.by == FoundBy::Title {
                root::highlight(&needle, &row.command.title)
            } else {
                Vec::new()
            };
            RankedCommand {
                command: row.command.clone(),
                score: row.weight,
                matched,
                class,
            }
        })
        .collect()
}

/// Whether this row is a command an installed extension provides.
///
/// By mode, which is what the manifest declared: a view or a command with no
/// view. Scripts, quicklinks and snippets are Flashrail's own kinds and are not
/// this, whatever they were installed from.
fn from_an_extension(command: &CommandRecord) -> bool {
    matches!(command.mode.as_str(), "view" | "no-view")
}

/// Whether an entry matches any exclusion term, by title or by path.
///
/// Path as well as title, because the useful exclusions are usually a folder:
/// hiding one vendor's whole Start Menu directory is a single term, where
/// hiding it by name is a dozen.
fn is_excluded(command: &CommandRecord, excluded: &[String]) -> bool {
    let title = command.title.to_lowercase();
    let target = command.entrypoint.to_lowercase();
    excluded
        .iter()
        .any(|term| title.contains(term.as_str()) || target.contains(term.as_str()))
}

/// What the user has switched off.
///
/// A type rather than two more arguments: the two are always passed together
/// and always mean the same pair, and the signature was already at the point
/// where the next `&[String]` would be indistinguishable from the last.
#[derive(Debug, Clone, Copy, Default)]
pub struct Excluded<'a> {
    /// Words matched against every title and path.
    pub terms: &'a [String],
    /// Individual entries switched off by id.
    pub ids: &'a [String],
}

impl Excluded<'_> {
    pub const fn none() -> Self {
        Self {
            terms: &[],
            ids: &[],
        }
    }

    /// Whether this switches `command` off, as a search leaves it out: a term in its title or
    /// its path, or its id among the hidden.
    pub fn leaves_out(&self, command: &CommandRecord) -> bool {
        let terms: Vec<String> = self
            .terms
            .iter()
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        (!terms.is_empty() && is_excluded(command, &terms)) || is_hidden(command, self.ids)
    }
}

/// Whether this entry was switched off individually.
///
/// Checked by id and by exact match, unlike the term list, because "not this
/// one" has to mean this one and nothing that happens to share a word with it.
pub fn is_hidden(command: &CommandRecord, hidden: &[String]) -> bool {
    hidden.iter().any(|id| id == &command.id)
}

/// Where the frecency file lives, given the app's data directory.
pub fn frecency_path(data_dir: &Path) -> PathBuf {
    data_dir.join("frecency.json")
}

#[cfg(test)]
mod behind_row {
    use super::*;

    /// One is one, not "1 extensions".
    #[test]
    fn one_extension_is_said_in_the_singular() {
        let row = extensions_behind_record(1, &["Brew".to_string()]);
        assert_eq!(row.command.title, "Update 1 extension");
        assert_eq!(row.command.subtitle, "Brew");
    }

    /// A short list is named outright. A badge with a number is a thing
    /// somebody has to go and investigate before they can decide.
    #[test]
    fn a_few_are_named_rather_than_counted() {
        let row = extensions_behind_record(
            3,
            &["Brew".to_string(), "GitHub".to_string(), "Jira".to_string()],
        );
        assert_eq!(row.command.title, "Update 3 extensions");
        assert_eq!(row.command.subtitle, "Brew, GitHub, Jira");
    }

    /// Past three the row has one line and the list does not fit on it.
    #[test]
    fn many_are_summarised_without_losing_the_count() {
        let titles: Vec<String> = ["Brew", "GitHub", "Jira", "Linear", "Slack"]
            .iter()
            .map(|it| it.to_string())
            .collect();

        let row = extensions_behind_record(titles.len(), &titles);
        assert_eq!(row.command.title, "Update 5 extensions");
        assert_eq!(row.command.subtitle, "Brew, GitHub and 3 more");
    }

    /// The row is drawn by the extensions panel's own mark rather than art of
    /// its own, so nothing has to be added to the icon set for it to appear.
    #[test]
    fn it_wears_the_panel_mark_rather_than_one_of_its_own() {
        let row = extensions_behind_record(1, &["Brew".to_string()]);
        assert_eq!(row.command.icon, None);
        assert_eq!(row.command.panel.as_deref(), Some("extensions"));
    }

    /// The id is spelled in three files. This is the one that decides.
    #[test]
    fn the_id_is_the_builtin_spelling_of_the_shared_name() {
        let row = extensions_behind_record(1, &["Brew".to_string()]);
        assert_eq!(row.command.id, builtin_id(EXTENSIONS_BEHIND));
    }

    /// **Not `builtin`.** A `builtin` row is one the index carries and
    /// `launch_command` can look up. This one is built per search and is in no
    /// index, so borrowing that mode would be a row whose Enter answers "no
    /// such command", which is the failure `verify:source` scans for.
    #[test]
    fn it_carries_a_mode_of_its_own_rather_than_borrowing_the_index_one() {
        let row = extensions_behind_record(1, &["Brew".to_string()]);
        assert_ne!(row.command.mode, "builtin");
        assert_eq!(row.command.mode, EXTENSIONS_BEHIND);
    }
}

#[cfg(test)]
mod on_disk {
    use super::*;

    fn record(id: &str) -> CommandRecord {
        CommandRecord {
            tuning: Default::default(),
            id: id.to_string(),
            extension: "test".into(),
            extension_title: "Test".into(),
            command: "run".into(),
            title: id.to_string(),
            subtitle: String::new(),
            description: String::new(),
            mode: "app".into(),
            entrypoint: String::new(),
            keywords: Vec::new(),
            icon: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            toggle: None,
        }
    }

    /// Every ranking file on disk is a bare object with no version in it.
    #[test]
    fn a_ranking_file_written_before_versioning_still_reads() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("frecency.json");
        std::fs::write(&path, r#"{"entries":{"app:notepad":[4,1700000000]}}"#).expect("writes");

        assert_eq!(
            Frecency::load(&path).count("app:notepad"),
            4,
            "everybody's ranking was reset to never launched"
        );
    }

    /// One writer serialises under the lock, another does not, and both have
    /// to produce the same file. Two ways to write one file is how one of
    /// them ends up missing whatever the other learned.
    #[test]
    fn both_ways_of_writing_the_ranking_agree() {
        let dir = tempfile::tempdir().expect("temp dir");
        let saved = dir.path().join("saved.json");
        let written = dir.path().join("written.json");

        let mut frecency = Frecency::default();
        frecency.record("app:notepad", 1_700_000_000);

        frecency.save(&saved).expect("saves");
        Frecency::write(&written, &frecency.text().expect("serialises")).expect("writes");

        assert_eq!(
            std::fs::read_to_string(&saved).expect("readable"),
            std::fs::read_to_string(&written).expect("readable")
        );
        assert_eq!(Frecency::load(&written).count("app:notepad"), 1);
    }

    /// A ranking file that cannot be read is kept, not left for the next
    /// launch to write nothing over.
    #[test]
    fn an_unreadable_ranking_file_is_kept_aside() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("frecency.json");
        std::fs::write(&path, "{ torn").expect("writes");

        assert_eq!(Frecency::load(&path).len(), 0);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.broken")).expect("kept aside"),
            "{ torn"
        );
    }

    /// Every index cache on disk is a bare list with no version in it.
    #[test]
    fn a_cache_written_before_versioning_still_reads() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("index-cache.json");
        let bare = serde_json::to_string(&[record("app:one")]).expect("serialises");
        std::fs::write(&path, bare).expect("writes");

        let cached = load_cache(&path);

        assert_eq!(cached.len(), 1, "a slower start for everybody on upgrade");
        assert_eq!(cached[0].id, "app:one");
    }

    #[test]
    fn a_cache_survives_the_round_trip_it_is_written_for() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("index-cache.json");

        save_cache(&path, &[record("app:one"), record("app:two")]).expect("saves");

        assert_eq!(load_cache(&path).len(), 2);
        assert!(!path.with_extension("json.partial").exists());
    }

    /// The cache is the one store that does not keep a bad file aside,
    /// because the scan behind it rebuilds the whole thing a second later.
    #[test]
    fn an_unreadable_cache_is_left_for_the_next_scan_rather_than_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("index-cache.json");
        std::fs::write(&path, "[ torn").expect("writes");

        assert!(load_cache(&path).is_empty());
        assert!(
            !path.with_extension("json.broken").exists(),
            "half a megabyte of rebuildable cache was kept for no reason"
        );
    }

    /// A cache from a later build is discarded rather than half-read.
    ///
    /// `CommandRecord` has required fields and no catch-all, so a build that
    /// changes the shape has nothing else to notice it with.
    #[test]
    fn a_cache_from_a_later_build_is_not_read() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("index-cache.json");

        // A record this build reads perfectly well, so the only thing that can
        // refuse the file is the version on it. Anything malformed here would
        // let the test pass while the version check did nothing at all.
        let document = serde_json::json!({
            "version": 99,
            "items": serde_json::to_value([record("app:one")]).expect("serialises"),
        });
        std::fs::write(&path, document.to_string()).expect("writes");

        assert!(
            load_cache(&path).is_empty(),
            "records from a later build were read as though the fields still meant what they did"
        );
    }

    /// One unreadable record costs that record, not the whole index.
    #[test]
    fn one_bad_record_does_not_empty_the_cache() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("index-cache.json");

        let mut good = serde_json::to_value([record("app:one"), record("app:two")])
            .expect("serialises")
            .as_array()
            .expect("a list")
            .clone();
        // No `command`, which is required and has no default.
        good.insert(1, serde_json::json!({ "id": "app:half" }));

        std::fs::write(
            &path,
            serde_json::to_string(&serde_json::Value::Array(good)).expect("serialises"),
        )
        .expect("writes");

        let cached = load_cache(&path);

        assert_eq!(cached.len(), 2, "the readable records survive");
        assert_eq!(cached[0].id, "app:one");
        assert_eq!(cached[1].id, "app:two");
    }
}

/// Pins: the rows somebody keeps at the top of an empty list.
///
#[cfg(test)]
mod extensions_first {
    use super::*;

    const NOW: i64 = 1_700_000_000;

    fn record(id: &str, title: &str, mode: &str) -> CommandRecord {
        named(
            id,
            title,
            mode,
            if mode == "app" {
                "Application"
            } else {
                "LocalSend"
            },
        )
    }

    fn named(id: &str, title: &str, mode: &str, extension_title: &str) -> CommandRecord {
        CommandRecord {
            tuning: Default::default(),
            id: id.to_string(),
            extension: "test".into(),
            extension_title: extension_title.into(),
            command: "run".into(),
            title: title.to_string(),
            subtitle: String::new(),
            description: String::new(),
            mode: mode.into(),
            entrypoint: String::new(),
            keywords: Vec::new(),
            icon: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            toggle: None,
        }
    }

    /// A program launched every day, and an extension about it that never
    /// has been.
    fn corpus() -> Vec<CommandRecord> {
        vec![
            record("app:localsend", "LocalSend", "app"),
            record("ext:localsend", "LocalSend", "view"),
            record("app:localhost", "Localhost Tools", "app"),
            // As the real extension names its commands: nothing in the title
            // says which extension they belong to.
            record("ext:send-files", "Send Files", "view"),
            record("ext:receive", "Receive", "view"),
        ]
    }

    fn ranked(query: &str, frecency: &Frecency) -> Vec<String> {
        search_root(
            &corpus(),
            query,
            frecency,
            &Aliases::default(),
            NOW,
            50,
            Excluded::none(),
            &[],
        )
        .into_iter()
        .map(|one| one.command.id)
        .collect()
    }

    /// The case that started this: the same name, and the program had been
    /// used and the extension had not.
    #[test]
    fn the_extension_leads_the_program_it_is_about() {
        let mut frecency = Frecency::default();
        for _ in 0..30 {
            frecency.record("app:localsend", NOW);
        }

        let order = ranked("local", &frecency);
        let program = order
            .iter()
            .position(|id| id == "app:localsend")
            .expect("the program matched");
        let extension = order
            .iter()
            .position(|id| id == "ext:localsend")
            .expect("the extension matched");
        assert!(
            extension < program,
            "thirty launches of the program outranked the extension: {order:?}"
        );
        assert!(
            order[..program].iter().all(|id| id.starts_with("ext:")),
            "something other than an extension sat above the program: {order:?}"
        );
    }

    /// Only within a match class: a program whose title *is* the query is
    /// not pushed under an extension the query merely reaches.
    #[test]
    fn a_better_match_still_wins() {
        let order = ranked("localhost tools", &Frecency::default());
        assert_eq!(order[0], "app:localhost");
    }

    /// Forgetting a row has to reach what a query taught, not just the
    /// score.
    ///
    /// The failure this catches is the quiet one: clearing `entries` alone
    /// looks right everywhere except on the shorthand the row was chosen
    /// under, where it still leads, and "Reset Ranking" that leaves a row
    /// first for `gg` has not reset anything the person was looking at.
    #[test]
    fn forgetting_a_row_clears_what_a_query_taught_as_well() {
        let mut frecency = Frecency::default();
        frecency.record("app:localsend", NOW);
        frecency.record_query("ls", "app:localsend", NOW);

        assert!(
            frecency.score("app:localsend", NOW) > 0,
            "the launch never registered, so this proves nothing"
        );
        assert!(
            frecency
                .learned_for("ls")
                .is_some_and(|chosen| chosen.contains_key("app:localsend")),
            "the query association never registered, so this proves nothing"
        );

        frecency.forget("app:localsend");

        assert_eq!(
            frecency.score("app:localsend", NOW),
            0,
            "the score survived the reset"
        );
        assert!(
            !frecency
                .learned_for("ls")
                .is_some_and(|chosen| chosen.contains_key("app:localsend")),
            "the row still leads for the query it was chosen under"
        );
    }

    /// The case as it actually presented: LocalSend's commands are called
    /// "Send Files" and "Receive", and only the extension is called LocalSend.
    /// Typing the extension's name reaches them, above the program.
    #[test]
    fn the_extensions_name_reaches_its_commands_above_the_program() {
        let mut frecency = Frecency::default();
        for _ in 0..30 {
            frecency.record("app:localsend", NOW);
        }

        let order = ranked("locals", &frecency);
        let program = order
            .iter()
            .position(|id| id == "app:localsend")
            .expect("the program matched");
        for id in ["ext:send-files", "ext:receive"] {
            let command = order
                .iter()
                .position(|one| one == id)
                .expect("the command matched");
            assert!(
                command < program,
                "{id} sat below the program it belongs to: {order:?}"
            );
        }
    }

    /// A category is still a category: "appl" does not turn every program
    /// into a name match on "Application".
    #[test]
    fn a_category_is_not_read_as_a_name() {
        let needle: Vec<char> = "applic".chars().collect();
        let program = named("app:notepad", "Notepad", "app", "Application");
        assert_eq!(
            classify_text(&needle, &program).map(|(class, _)| class),
            Some(MatchClass::Elsewhere)
        );

        let command = named("ext:send", "Send Files", "view", "LocalSend");
        let needle: Vec<char> = "locals".chars().collect();
        let class = classify_text(&needle, &command).map(|(class, _)| class);
        assert!(
            class.is_some_and(|class| class < MatchClass::Elsewhere),
            "an extension's name matched as something other than a name: {class:?}"
        );
    }

    /// The empty list is what you reach for; an extension is not that.
    #[test]
    fn nothing_typed_is_still_ordered_by_reaching() {
        let mut frecency = Frecency::default();
        for _ in 0..30 {
            frecency.record("app:localsend", NOW);
        }

        let order = ranked("", &frecency);
        assert_eq!(order[0], "app:localsend");
    }
}

/// In the library's own tests rather than `tests/registry.rs`, so running them
/// costs one test binary instead of linking a second executable of the whole
/// application.
#[cfg(test)]
mod pinned_rows {
    use super::*;

    const NOW: i64 = 1_700_000_000;

    fn corpus() -> Vec<CommandRecord> {
        [
            "view-history",
            "generate-uuid",
            "random-password",
            "search-emoji",
        ]
        .iter()
        .map(|id| CommandRecord {
            tuning: Default::default(),
            id: (*id).to_string(),
            extension: "test".into(),
            extension_title: "Test".into(),
            command: "run".into(),
            title: match *id {
                "view-history" => "View History",
                "generate-uuid" => "Generate UUID",
                "random-password" => "Generate Random Password",
                _ => "Search Emoji",
            }
            .to_string(),
            subtitle: String::new(),
            description: String::new(),
            mode: "app".into(),
            entrypoint: String::new(),
            keywords: Vec::new(),
            icon: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            toggle: None,
        })
        .collect()
    }

    fn ranked(query: &str, frecency: &Frecency, pinned: &[String]) -> Vec<String> {
        search_root(
            &corpus(),
            query,
            frecency,
            &Aliases::default(),
            NOW,
            50,
            Excluded::none(),
            pinned,
        )
        .into_iter()
        .map(|one| one.command.id)
        .collect()
    }

    /// Recency is not frecency, and this is the case that tells them apart.
    ///
    /// Fifty launches ending an hour ago lose to one launch a minute ago.
    /// `score` would say the opposite, correctly, for ordering a search.
    #[test]
    fn recents_are_ordered_by_when_not_by_how_often() {
        let mut frecency = Frecency::default();

        for _ in 0..50 {
            frecency.record("often", NOW - 3600);
        }
        frecency.record("just-now", NOW);
        frecency.record("a-while-back", NOW - 60);

        assert_eq!(
            frecency.recent(5),
            vec!["just-now", "a-while-back", "often"],
            "recents were ordered by count rather than by clock"
        );
    }

    /// Five rows is a glance. Asking for five and getting the whole history
    /// would push the rest of the root list off the screen.
    #[test]
    fn recents_stop_at_what_was_asked_for() {
        let mut frecency = Frecency::default();
        for n in 0..20 {
            frecency.record(&format!("thing-{n}"), NOW - i64::from(n));
        }

        let recent = frecency.recent(5);
        assert_eq!(recent.len(), 5);
        assert_eq!(recent[0], "thing-0", "the newest did not lead");
        assert_eq!(recent[4], "thing-4");
    }

    /// The whole point: the empty query is ordered by what you reach for most,
    /// and a pin says "this one, whatever the numbers say".
    #[test]
    fn a_pinned_entry_leads_the_empty_query() {
        let mut frecency = Frecency::default();
        for _ in 0..50 {
            frecency.record("generate-uuid", NOW);
        }

        let order = ranked("", &frecency, &["search-emoji".to_string()]);
        assert_eq!(
            order.first().map(String::as_str),
            Some("search-emoji"),
            "a pin did not beat fifty launches of something else"
        );
    }

    /// Several pins keep the order they were pinned in, which is the order
    /// somebody arranged them.
    #[test]
    fn pins_stay_in_the_order_they_were_arranged() {
        // Neither alphabetical nor the corpus order, so neither can produce
        // this by accident.
        let arranged = vec![
            "search-emoji".to_string(),
            "view-history".to_string(),
            "random-password".to_string(),
        ];

        let order = ranked("", &Frecency::default(), &arranged);
        assert_eq!(order[..3], arranged[..], "the arranging was re-sorted");
    }

    /// With something typed, a pin is not a way to the top.
    ///
    /// The pinned entry here **does** match what is typed, so it genuinely
    /// competes. An earlier version pinned something that matched nothing,
    /// which the ranker drops before the sort ever sees it, so the test passed
    /// with the guard removed and proved nothing.
    #[test]
    fn a_pin_does_not_lead_a_query_somebody_typed() {
        // The root's order for "generate" is A to Z between the two, so the pin is the one
        // that would sort second.
        let pinned = vec!["generate-uuid".to_string()];
        let order = ranked("generate", &Frecency::default(), &pinned);

        assert!(
            order.contains(&"generate-uuid".to_string()),
            "the pinned entry does not match this query, so this proves nothing"
        );
        assert_eq!(
            order.first().map(String::as_str),
            Some("random-password"),
            "a pin displaced the row A to Z puts first on a query somebody typed"
        );
    }

    /// A pin naming something no longer installed holds no place.
    #[test]
    fn a_pin_for_something_that_is_gone_changes_nothing() {
        let plain = ranked("", &Frecency::default(), &[]);
        let haunted = ranked("", &Frecency::default(), &["uninstalled".to_string()]);
        assert_eq!(plain, haunted);
    }
}

#[cfg(test)]
mod tags {
    use super::*;

    #[test]
    fn a_tag_operator_is_taken_out_of_the_query() {
        assert_eq!(
            tag_operator("gh tag:work"),
            ("gh".to_string(), Some("work".to_string()))
        );
        assert_eq!(
            tag_operator("tag:Work"),
            (String::new(), Some("work".to_string()))
        );
        assert_eq!(tag_operator("notepad"), ("notepad".to_string(), None));
        // A bare `tag:` is a word, and a second tag stays a word.
        assert_eq!(tag_operator("tag: gh"), ("tag: gh".to_string(), None));
        assert_eq!(
            tag_operator("tag:a tag:b x"),
            ("tag:b x".to_string(), Some("a".to_string()))
        );
    }

    #[test]
    fn a_tag_is_also_an_ordinary_keyword() {
        let snippet = crate::snippets::store::Snippet {
            name: "Signature".into(),
            content: "Regards".into(),
            tags: vec!["work".into(), "Email".into()],
            ..Default::default()
        };

        let record = snippet_record(&snippet);
        assert!(record.keywords.iter().any(|k| k == "#work"));
        assert!(record.keywords.iter().any(|k| k == "#Email"));
        assert!(tagged(&record, "work"));
        assert!(tagged(&record, "EMAIL"));
        assert!(!tagged(&record, "home"));
    }

    #[test]
    fn a_quicklink_carries_its_tags_the_same_way() {
        let link = crate::quicklinks::store::Quicklink {
            name: "Docs".into(),
            link: "https://example.com/{query}".into(),
            tags: vec!["docs".into()],
            ..Default::default()
        };

        let record = quicklink_record(
            &link.id,
            &link.name,
            &link.keyword,
            &link.link,
            link.needs_argument(),
            &link.tags,
        );
        assert!(tagged(&record, "docs"));
        assert!(!tagged(&record, "work"));
    }

    #[test]
    fn flashrail_settings_ranks_top_two_on_settings_and_preferences() {
        let mut corpus = builtins();
        corpus.push(CommandRecord {
            id: "setting:ms-settings".into(),
            extension: "setting".into(),
            extension_title: "Windows Settings".into(),
            command: "ms-settings".into(),
            title: "Settings".into(),
            subtitle: "System".into(),
            description: String::new(),
            mode: "setting".into(),
            entrypoint: "ms-settings:".into(),
            keywords: Vec::new(),
            icon: None,
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            tuning: String::new().into(),
        });
        corpus.push(CommandRecord {
            id: "setting:display".into(),
            extension: "setting".into(),
            extension_title: "Windows Settings".into(),
            command: "display".into(),
            title: "Display settings".into(),
            subtitle: "System".into(),
            description: String::new(),
            mode: "setting".into(),
            entrypoint: "ms-settings:display".into(),
            keywords: Vec::new(),
            icon: None,
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: None,
            tuning: String::new().into(),
        });
        let frecency = Frecency::default();
        let aliases = Aliases::default();
        for query in ["settings", "preferences"] {
            let hits = search_root(
                corpus.iter(),
                query,
                &frecency,
                &aliases,
                0,
                10,
                Excluded::none(),
                &[],
            );
            let pos = hits
                .iter()
                .position(|h| h.command.id == "flashrail:settings")
                .expect("flashrail:settings should appear");
            assert!(
                pos <= 1,
                "expected flashrail:settings in top 2 for {query:?}, got position {pos}: {:?}",
                hits.iter().map(|h| &h.command.title).collect::<Vec<_>>()
            );
        }
    }
}
