//! What the launcher asks of the brain, as one trait.
//!
//! [`CoreBrain`] answers from the running `Core`. [`FakeBrain`] records every
//! call and answers from what a test told it, and is ordinary public code so
//! the crate's integration tests can build the launcher over it. Each method
//! is one call into the brain: no rule about the launcher's behaviour lives
//! in either implementation.
//!
//! The calls that do brain work answer later, as an [`Answer`]: the work runs
//! on the brain's own runtime, never on the UI thread, which only awaits it.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use flashrail_core::action::ActionInfo;
use flashrail_core::core::Core;
use flashrail_core::launcher::enter::{Follow, Opened};
use flashrail_core::launcher::preview::Seen;
use flashrail_core::launcher::rows::{row, Row};
use flashrail_core::navigation::Move;
use flashrail_core::preferences::{Appearance, SummonOn};
use flashrail_core::presenter::{LauncherSize, Look};

/// The trouble raised when the launcher's window could not be made.
pub const WINDOW_TROUBLE: &str = flashrail_core::tray::WINDOW_TROUBLE;

/// The trouble raised when a summon could not place the launcher where it belongs.
pub const PLACEMENT_TROUBLE: &str = "launcher-placement";

/// Brain work the UI thread awaits.
pub type Answer<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// What the key handler reads from the preferences.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyPrefs {
    pub navigation: BTreeMap<String, Move>,
    pub hotkeys: Vec<String>,
    /// Ctrl and a digit pick a row.
    pub numeric: bool,
    /// The rows a screen moves.
    pub page: usize,
    /// A summon leaves the field's text as it was, caret at its end, rather than selecting it
    /// (`hotkey.selectQueryOnSummon` off; on, the default, selects it).
    pub keep_query_unselected: bool,
    /// A summon clears any typed query and open sub-view and returns to the top of the root list
    /// (`hotkey.resetOnSummon`).
    pub reset_on_summon: bool,
    /// What Enter does to an emoji (`emoji.primary`), which the footer names.
    pub emoji: flashrail_core::emoji::Primary,
}

/// The launcher's calls into the brain. Every method is called on the UI thread.
pub trait Brain: Send + Sync + 'static {
    /// A summon is about to place and show the launcher.
    fn showing(&self);
    /// The launcher is on the screen; `took_focus` says whether it got the keyboard.
    fn shown(&self, took_focus: bool);
    /// The first frame with the field focused and its text selected is on the screen.
    fn painted(&self);
    /// What the summon's parts took, timed by the presenter, said with the summon's line and
    /// counted from the key in `steps` when one asked; told just before [`Brain::shown`].
    fn summon_steps(&self, _steps: flashrail_core::timing::Steps) {}
    /// The launcher is putting itself away: counts the dismissal and runs what
    /// every dismissal runs. Handing the keyboard back is the caller's, after the hide.
    fn dismissing(&self);
    /// The launcher lost the keyboard at dismissal count `stamped`: whether that
    /// dismisses it. A yes has already counted the dismissal.
    fn blurred(&self, stamped: u64) -> bool;
    /// A program took the keyboard by itself at dismissal count `stamped`: whether the launcher
    /// stays up and takes it back.
    fn stays(&self, stamped: u64) -> bool;
    /// The dismissal count now, stamped when the window loses the keyboard.
    fn stamp(&self) -> u64;
    /// Which screen a summon puts the launcher on.
    fn summon_on(&self) -> SummonOn;
    /// The launcher's size and look as the preferences set them.
    fn appearance(&self) -> (LauncherSize, Look);
    /// Whether Windows asks for less motion, and how its caret blinks; every later change
    /// arrives as `SystemSettingChanged`.
    fn system_settings(&self) -> flashrail_core::session::SystemSettings;
    /// The window could not be made: say so, and keep the tray up so the person can quit.
    fn window_failed(&self, why: &str);
    /// The window was made: anything said about it not being made is over.
    fn window_made(&self);
    /// A summon could not place the launcher, or `None` when the last one could.
    fn placement(&self, failed: Option<&str>);
    /// The launcher is ready to be summoned, `since_start` after the process started.
    fn ready(&self, since_start: Duration);
    /// Starts the brain's background work, off the UI thread, and returns at once.
    /// Once; later calls do nothing. `then` runs once the start duties have run, on whichever
    /// thread ran them, or at once when they could not be started.
    fn start(&self, then: Box<dyn FnOnce() + Send>);
    /// Stops the brain, within its bound. Once; later calls return at once.
    fn shutdown(&self);
    /// The root search's rows for `query`.
    fn search(&self, query: String) -> Answer<Result<Vec<Row>, String>>;
    /// The files, open tabs and remembered pages found outside the index for `query`, as rows
    /// in that order, and whether a browser's tabs are still being read (`late_tabs` then
    /// gives them); the files are handed back on their own first, so nothing that waits for
    /// them waits for a browser's history (CB2B M4), and the pages apart, so nothing waits for
    /// a summon's update of the history copies (D250).
    fn elsewhere(&self, query: String) -> Looking;
    /// The open tabs for `query` once the reads `elsewhere` left out have landed: every tab
    /// rows for the view to put in place of the tab rows it shows.
    fn late_tabs(&self, query: String) -> Answer<Vec<Row>>;
    /// File-only query for live `FileIndexChanged` updates: runs ONLY the file index without
    /// cancelling an in-flight search or re-reading browser tabs/history.
    fn refresh_files(&self, query: String) -> Answer<Result<Vec<Row>, String>>;
    /// The offers for what was typed: open it as an address, open it as a path, search the web
    /// for it, each only where it applies.
    fn offers(&self, typed: String) -> Answer<Vec<Row>>;
    /// The row standing in for files that cannot be searched now, or none when they can or
    /// file search is off.
    fn file_search_gap(&self) -> Answer<Option<Row>>;
    /// Where an update to Flashrail stands now.
    fn update_progress(&self) -> flashrail_core::update::Progress;
    /// The update pill pressed: the newer Flashrail fetched and installed, or Flashrail restarted into
    /// the one already installed.
    fn start_update(
        &self,
        press: flashrail_core::launcher::footer::UpdatePress,
    ) -> Answer<Result<(), String>>;
    /// Enter on `row`, chosen with `query` in the field: what the row's kind
    /// does, the launcher put away when what opened is finished with it.
    /// Answers what it said it did and what the launcher does next.
    fn open(&self, row: Row, query: String) -> Answer<Result<Opened, String>>;
    /// The navigation chords, the hotkeys and the rest the key handler reads.
    fn keys(&self) -> Answer<KeyPrefs>;
    /// The icon of the file at `path`, as PNG bytes, or none when it has none.
    fn icon(&self, path: String) -> Answer<Result<Option<Vec<u8>>, String>>;
    /// The icon of the file at `path` as PNG bytes when the brain already holds it in memory: a
    /// look that waits only for the cache's brief lock (never held across I/O or an
    /// extraction), stats nothing and extracts nothing, so a row drawn for the first time draws
    /// its icon in that frame. `None` when it is not held or is not a PNG; the view asks
    /// [`Brain::icon`] all the same, which checks the file.
    fn held_icon(&self, _path: &str) -> Option<Vec<u8>> {
        None
    }
    /// Runs Flashrail's global hotkey `accelerator`, pressed while the launcher had the keyboard.
    fn press_hotkey(&self, accelerator: String);
    /// Opens Flashrail's settings, at `section` or their front page.
    fn open_settings(&self, section: Option<String>);
    /// Whether the first scan of what is installed is still running.
    fn building(&self) -> Answer<bool>;
    /// Launches the command `id` with nothing typed: its structured result, or why it could not.
    fn launch(
        &self,
        id: String,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>>;
    /// Opens `name`, a command of `extension`, with what `launchCommand` handed it.
    fn launch_with(
        &self,
        extension: String,
        name: String,
        given: flashrail_core::actions::Given,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>>;
    /// Every installed extension widget.
    fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>>;
    /// Starts a run of the widget `id`: its session, or why it cannot run. Only a run somebody
    /// `asked` for may ask for permissions outside an action.
    fn run_widget(&self, id: String, asked: bool) -> Answer<Result<String, String>>;
    /// The kept cards of `ids` that have one.
    fn saved_cards(
        &self,
        ids: Vec<String>,
    ) -> Answer<Vec<(String, flashrail_core::widgets::saved::Saved)>>;
    /// Keeps `saved` as the card `id`, off the UI thread.
    fn save_card(&self, id: String, saved: flashrail_core::widgets::saved::Saved);
    /// Lets the widget run `session` ask for permissions for a while: somebody pressed its card.
    fn widget_answering(&self, session: String);
    /// Quits Flashrail.
    fn quit(&self);
    /// What a summon's status line says before anything is done: the notice that Flashrail was
    /// started again after it stopped unexpectedly, withdrawn as it is shown, else that settings
    /// are not saved this session, or `None`.
    fn notice(&self) -> Option<String>;
    /// What every summon has the brain check, each on its own throttle: whether Flashrail or an
    /// extension has an update, and that the launcher reads again what it could not read.
    fn summon_checks(&self);
    /// The queries searched before, most recent first.
    fn history(&self) -> Answer<Vec<String>>;
    /// Who would answer a question asked now, for the AI chip and for Tab.
    fn ai_ready(&self) -> Answer<Result<flashrail_core::launcher::chip::Asker, String>>;
    /// The path `typed` finished as far as the folder it names allows, or none.
    fn complete_path(&self, typed: String) -> Answer<Option<String>>;
    /// What can be done to `row`, in the brain's order, its chords resolved.
    fn actions(&self, row: Row) -> Answer<Result<Vec<ActionInfo>, String>>;
    /// Runs the action `id` on `row`: what it said, and the activity entry that takes it back.
    fn run_action(&self, id: String, row: Row) -> Answer<Result<(String, Option<u64>), String>>;
    /// Runs the action `id` on `row` with an inline prompt/picker `argument`.
    fn run_action_with_arg(
        &self,
        id: String,
        row: Row,
        argument: Option<String>,
    ) -> Answer<Result<(String, Option<u64>), String>>;
    /// Takes back the activity entry `id`: what that said.
    fn undo(&self, id: u64) -> Answer<Result<String, String>>;
    /// Which way each switch of `ids` is set now, or none where it cannot be read.
    fn switches(&self, ids: Vec<String>) -> Answer<Result<Vec<Option<bool>>, String>>;
    /// What the file at `path` shows in the preview strip, read off the runtime's workers;
    /// `None` for most files.
    fn file_preview(&self, path: String) -> Answer<Result<Option<Seen>, String>>;
    /// Lets go of every look inside a file the brain holds.
    fn forget_file_previews(&self);
    /// The favorites, in the order pinned, as rows: what a compact bar draws as icons.
    fn favorites(&self) -> Answer<Vec<Row>>;
    /// A launch the supervisor forwarded, `argv` as it was started. One from
    /// a second launch that asked for nothing brings the launcher up. Returns
    /// once it has been handed on.
    fn forwarded(&self, from_a_second_launch: bool, argv: Vec<String>);
    /// The question in front as the brain holds it now, read when the launcher is made, at a
    /// summon and when a change says nothing is in front.
    fn question(&self) -> Option<flashrail_core::questions::FrontQuestion>;
    /// Answers question `id` with a press of its card.
    fn answer_question(&self, id: u64, answer: flashrail_core::questions::Answer);
    /// The Settings window's dedicated backend contract.
    fn settings_brain(&self) -> std::sync::Arc<dyn crate::ui::settings::brain::SettingsBrain>;

    /// Opens the standalone AI Chat window with `intent`.
    fn open_ask(&self, intent: flashrail_core::commands::ai::AskOpen);

    // ------------------------------------------------------------- emoji picker

    /// The preferred emoji skin tone.
    fn emoji_tone(&self) -> Answer<flashrail_core::emoji::Tone>;
    /// Searches the emoji corpus for `query` (or returns all emoji in Unicode order when empty).
    fn emoji_search(
        &self,
        query: String,
    ) -> Answer<Result<Vec<flashrail_core::registry::SearchResult>, String>>;
    /// Most recently used emoji in `tone`, newest first.
    fn emoji_recent(
        &self,
        tone: flashrail_core::emoji::Tone,
        limit: usize,
    ) -> Answer<Vec<flashrail_core::registry::CommandRecord>>;
    /// Picks an emoji (recording frecency without root query history) and pastes or copies it.
    fn emoji_pick(
        &self,
        id: String,
        glyph: String,
        query: String,
        action: Option<flashrail_core::emoji::Primary>,
    ) -> Answer<Result<String, String>>;
    /// Persists the preferred skin tone.
    fn emoji_set_tone(&self, tone: flashrail_core::emoji::Tone) -> Answer<Result<(), String>>;

    // ------------------------------------------------------------- clipboard history

    /// Searches clipboard history entries, optionally filtered by kind (`"text"`, `"link"`, etc.).
    fn clipboard_search(
        &self,
        query: String,
        kind: Option<String>,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Entry>, String>>;
    /// Reads one entry in full, including raw PNG bytes for screenshots and app icons.
    fn clipboard_entry(
        &self,
        id: i64,
    ) -> Answer<Result<Option<flashrail_core::clipboard::commands::RawDetail>, String>>;
    /// Puts an entry back on the clipboard and optionally pastes it.
    fn clipboard_paste(
        &self,
        id: i64,
        paste: bool,
        plain_text: bool,
    ) -> Answer<Result<(), String>>;
    /// Pins or unpins an entry.
    fn clipboard_pin(&self, id: i64, pinned: bool) -> Answer<Result<(), String>>;
    /// Deletes an entry.
    fn clipboard_delete(&self, id: i64) -> Answer<Result<(), String>>;
    /// Clears unpinned (or all) clipboard history entries.
    fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>>;
    /// Total number of stored clipboard entries.
    fn clipboard_count(&self) -> Answer<Result<i64, String>>;
    /// What was last declined for looking like a credential, if anything.
    fn clipboard_last_skipped(&self) -> Answer<Option<flashrail_core::clipboard::monitor::Skipped>>;
    /// Dismisses the skipped-credential notice in core so future refreshes do not resurrect it.
    fn clipboard_dismiss_skipped(&self);
    /// Forces recording of what is currently on the clipboard.
    fn clipboard_keep_current(&self) -> Answer<Result<(), String>>;
    /// Merges multiple entries into one string.
    fn clipboard_merge(&self, ids: Vec<i64>, separator: String) -> Answer<Result<String, String>>;
    /// Lists clipboard collections.
    fn clipboard_collections(
        &self,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Collection>, String>>;
    /// Creates a clipboard collection.
    fn clipboard_create_collection(&self, name: String) -> Answer<Result<i64, String>>;
    /// Adds entries to a clipboard collection.
    fn clipboard_add_to_collection(
        &self,
        collection: i64,
        ids: Vec<i64>,
    ) -> Answer<Result<usize, String>>;

    // ------------------------------------------------------------- Wave 2 views

    /// Searches active audio sessions for the embedded App Volume view.
    fn search_app_volume(&self, query: String) -> Answer<Result<Vec<Row>, String>>;
    /// Searches running processes for the embedded Processes view.
    fn search_processes(&self, query: String) -> Answer<Result<Vec<Row>, String>>;
    /// Searches pressable UI Automation controls of the previously focused window.
    fn search_controls(&self, query: String) -> Answer<Result<Vec<Row>, String>>;

    /// Counts open windows eligible for [`Self::save_workspace`].
    fn workspace_window_count(&self) -> Answer<usize>;
    /// Saves the current desktop window arrangement under `name`.
    fn save_workspace(&self, name: String) -> Answer<Result<usize, String>>;

    /// Reads the current Widgets preferences (`pinned`, `place`, `fahrenheit`, `seconds`, `clocks`).
    fn widgets_prefs(&self) -> Answer<flashrail_core::preferences::Widgets>;
    /// Pins or unpins a widget atomically and returns the updated preferences.
    fn set_widget_pinned(
        &self,
        id: String,
        pinned: bool,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>>;
    /// Places, removes, resizes or moves a card in the widget row; a refused change answers
    /// with its sentence.
    fn change_card(
        &self,
        change: flashrail_core::widgets::row::RowChange,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>>;
    /// Reads live Windows timezone readings for configured world-clock cities.
    fn world_clock_readings(
        &self,
    ) -> Answer<Result<Vec<(String, Option<flashrail_core::zones::Reading>)>, String>>;
    /// Fetches current weather for the configured place (refused when hidden).
    fn weather_now(&self) -> Answer<Result<flashrail_core::weather::Weather, String>>;
    /// Reads what is playing, for the Now Playing widget (refused when hidden).
    fn media_now(&self) -> Answer<crate::ui::media::Read>;
    /// Does what was pressed on the Now Playing widget.
    fn media_press(&self, press: flashrail_core::media::Press) -> Answer<Result<(), String>>;

    /// Browses the Raycast-compatible Extension Store catalog.
    fn store_browse(
        &self,
        query: flashrail_core::store::Query,
        refresh: bool,
    ) -> Answer<Result<flashrail_core::store::Browse, String>>;
    /// Loads screenshot gallery URLs for one store extension.
    fn store_gallery(&self, name: String) -> Answer<Result<Vec<String>, String>>;
    /// Stages and scans an extension for capability review before install.
    fn store_prepare(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Preparation, String>>;
    /// Builds and installs a prepared extension.
    fn store_install(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Done, String>>;
    /// Discards the currently staged store preparation and releases the staging lock.
    fn store_discard(&self) -> Answer<Result<(), String>>;
    /// Whether Node/esbuild runtime is ready to build store extensions.
    fn store_ready(&self) -> Answer<Result<bool, String>>;
    /// Whether the user's `store.windows_only` preference hides blocked extensions.
    fn store_windows_only(&self) -> Answer<bool>;

    /// Open desktop windows matching `query`, preserving Z-order when `query` is empty.
    fn search_windows(&self, query: String) -> Answer<Result<Vec<Row>, String>>;
    /// Raw PNG thumbnail bytes for the selected switcher window handle `id`.
    fn window_preview_raw(&self, id: String) -> Answer<Result<Option<Vec<u8>>, String>>;
    /// Drops cached switcher window thumbnails.
    fn forget_window_previews(&self);

    /// First-run welcome prose built from real hotkey registration facts.
    fn welcome(
        &self,
        again: bool,
    ) -> Answer<Result<Option<flashrail_core::welcome::Welcome>, String>>;
    /// Live keyboard shortcut reference assembled from registered bindings.
    fn key_sheet(&self) -> Answer<Result<Vec<flashrail_core::keysheet::KeySection>, String>>;

    /// Activates a registered callback in a running extension worker session.
    fn activate_handler(
        &self,
        session: String,
        handler: String,
        args: Option<serde_json::Value>,
    ) -> Answer<Result<serde_json::Value, String>>;
    /// Performs a Raycast built-in action (Copy, Paste, Open, OpenInBrowser, ShowInFinder, Trash).
    fn perform_builtin(
        &self,
        session: String,
        tag: String,
        props: serde_json::Value,
    ) -> Answer<Result<String, String>>;
    /// Tears down a running extension worker session.
    fn unload_extension(&self, session: String) -> Answer<Result<bool, String>>;
    /// Raw bytes and lowercase extension for an asset inside a running extension's `assets/`.
    fn extension_asset_raw(
        &self,
        session: String,
        name: String,
    ) -> Answer<Result<Option<(Vec<u8>, String)>, String>>;
    /// Fetches a remote `http://`/`https://` image for an extension icon or Grid thumbnail.
    fn extension_remote_image(&self, url: String) -> Answer<Result<Option<(Vec<u8>, String)>, String>>;
    /// Opens an allow-listed external URL safely off the UI thread.
    fn open_url(&self, url: String) -> Answer<Result<(), String>>;
    /// Reads one directory's entries and breadcrumbs off the UI thread.
    fn list_folder(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderListing, String>>;
    /// Reads a bounded quick summary of a subfolder for the split preview pane.
    fn folder_summary(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderSummary, String>>;
    /// Opens an unowned Windows file/folder picker for an extension `Form.FilePicker`.
    fn pick_files(
        &self,
        session: String,
        directories: bool,
        multiple: bool,
    ) -> Answer<Result<Vec<String>, String>>;
    /// Persists one `storeValue` field for an extension command off the UI thread.
    fn remember_extension_field(
        &self,
        extension: String,
        command: String,
        id: String,
        value: serde_json::Value,
    );
    /// The runtime capability approval card waiting on the user, if any.
    fn ai_outstanding(&self) -> Option<flashrail_core::ai::approval::Asking>;
    /// Answers a runtime capability approval card.
    fn ai_decide(&self, id: String, allowed: bool);

    /// Opens a saved quicklink by `id` with `query` substituted into its `{query}` placeholder.
    fn open_quicklink(&self, id: String, query: String) -> Answer<Result<String, String>>;
    /// Expands a snippet with all named field holes filled and pastes it into the prior window.
    fn paste_snippet_filled(
        &self,
        id: String,
        values: BTreeMap<String, String>,
    ) -> Answer<Result<String, String>>;
    /// Starts a script command asynchronously and returns its tracking job id.
    fn run_script(&self, path: String, args: Vec<String>) -> Answer<Result<String, String>>;
    /// Cancels a running script job; returns whether the job was still live.
    fn cancel_script(&self, job: String) -> bool;
    /// Searches candidate destination folders for moving `source`.
    fn search_destinations(&self, query: String, source: String) -> Answer<Result<Vec<Row>, String>>;
    /// Saved custom window layouts configured in Preferences.
    fn window_layouts(&self) -> Answer<Vec<flashrail_core::layouts::Layout>>;
    /// Writes plain text to the system clipboard off the UI thread.
    fn copy_text(&self, text: String) -> Answer<Result<(), String>>;
}

/// The search outside the index under way: its files as soon as they are found, ahead of the
/// pages and tabs a browser's history can hold up, then the files and tabs, then the remembered
/// pages on their own (D250).
pub struct Looking {
    /// The files' rows, marked as the whole answer marks them; none when the search failed or
    /// stopped before them.
    pub files: Answer<Vec<Row>>,
    /// The files and the tabs (and, from a brain that answers them together, pages).
    pub all: Answer<Result<FoundElsewhere, String>>,
    /// The remembered pages; none when the search failed or stopped before them.
    pub pages: Answer<FoundPages>,
}

/// What the search outside the index answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FoundElsewhere {
    pub rows: Vec<Row>,
    /// A browser's tabs are still being read: `late_tabs` gives them once they land.
    pub tabs_late: bool,
}

/// The remembered pages of a search outside the index, as rows, read from history copies the
/// summon's update has finished with (D255): never corrected after they land.
#[derive(Default)]
pub struct FoundPages {
    pub rows: Vec<Row>,
}

/// The pages a search outside the index handed apart (`handed`: `None` when it failed or stopped
/// before them, its sender dropped), as rows for `query`, and the line to say in the log when the
/// page search failed (CB4B m3): no footer, since the files and tabs still answered.
pub fn found_pages(
    handed: Option<Result<flashrail_core::commands::search::PagesFound, String>>,
    query: &str,
) -> (FoundPages, Option<String>) {
    match handed {
        Some(Ok(found)) => (
            FoundPages {
                rows: flashrail_core::commands::search::page_rows(&found.pages, query),
            },
            None,
        ),
        Some(Err(why)) => (
            FoundPages::default(),
            Some(format!("the remembered pages were not searched: {why}")),
        ),
        None => (FoundPages::default(), None),
    }
}

/// The size and look a set of appearance preferences gives the launcher.
pub fn appearance_of(appearance: &Appearance) -> (LauncherSize, Look) {
    (
        flashrail_core::launcher_size(appearance),
        Look::of(appearance),
    )
}

/// Where a summon's update checks ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SummonEndpoints {
    /// GitHub's releases and the store, as every installed Flashrail asks.
    Real,
    /// A test instance asks only what its case serves: `FLASHRAIL_UPDATE_ENDPOINT` for Flashrail's own
    /// update, `FLASHRAIL_STORE_INDEX` with `FLASHRAIL_STORE_LISTINGS` for the store; with neither set it
    /// asks nothing, so no case reaches the network or draws a pill for a real release.
    Test {
        update: Option<String>,
        store: Option<(String, String)>,
    },
}

/// Where the summon's update checks ask, for a test instance or not, reading `env`.
pub fn summon_endpoints(
    test_instance: bool,
    env: &dyn Fn(&str) -> Option<String>,
) -> SummonEndpoints {
    if !test_instance {
        return SummonEndpoints::Real;
    }
    let store = env("FLASHRAIL_STORE_INDEX").zip(env("FLASHRAIL_STORE_LISTINGS"));
    SummonEndpoints::Test {
        update: env("FLASHRAIL_UPDATE_ENDPOINT"),
        store,
    }
}

/// The brain of the running app.
pub struct CoreBrain(pub &'static Core);

/// What an action is done to: the row, as the brain names an object.
fn object_of(row: &Row) -> flashrail_core::commands::launch::ObjectRef {
    flashrail_core::commands::launch::ObjectRef {
        id: row.id.clone(),
        mode: row.mode.clone(),
        target: row.target.clone(),
        title: row.title.clone(),
        address: row.address.clone(),
        program: row.program.clone(),
    }
}

/// What a brain future answers when the brain is stopping and did not run it.
const STOPPING: &str = "Flashrail is stopping";

impl Brain for CoreBrain {
    fn showing(&self) {
        flashrail_core::summon::show(self.0);
    }

    fn shown(&self, took_focus: bool) {
        flashrail_core::summon::shown(self.0, took_focus);
    }

    fn painted(&self) {
        self.0.timings.summon_painted();
    }

    fn summon_steps(&self, steps: flashrail_core::timing::Steps) {
        self.0.timings.summon_steps(steps);
    }

    fn dismissing(&self) {
        flashrail_core::summon::put_away(self.0);
    }

    fn blurred(&self, stamped: u64) -> bool {
        flashrail_core::summon::blurred(self.0, stamped)
    }

    fn stays(&self, stamped: u64) -> bool {
        flashrail_core::summon::stays(self.0, stamped, std::time::Instant::now())
    }

    fn stamp(&self) -> u64 {
        self.0.launcher.stamp()
    }

    fn summon_on(&self) -> SummonOn {
        self.0.placement.get()
    }

    fn system_settings(&self) -> flashrail_core::session::SystemSettings {
        flashrail_core::session::settings(self.0)
    }

    fn appearance(&self) -> (LauncherSize, Look) {
        // The UI thread never waits on the preferences: busy, it draws the
        // defaults until the next save restyles and resizes it. Read once, at
        // start; every later change arrives as a restyle or a resize.
        match self.0.prefs.inner.try_lock() {
            Ok(prefs) => appearance_of(&prefs.appearance),
            Err(_) => {
                flashrail_core::say!(
                    "the preferences were busy at start; the launcher opens with the default look"
                );
                appearance_of(&Appearance::default())
            }
        }
    }

    fn window_failed(&self, why: &str) {
        // The details are for the log; the person is told what they can act on.
        flashrail_core::say!("the launcher's window could not be made: {why}");
        flashrail_core::status::report(
            self.0,
            WINDOW_TROUBLE,
            "Flashrail could not open its launcher. Press the summon key to try again, or quit Flashrail from its tray icon.",
            None,
        );
        flashrail_core::tray::apply(self.0, true);
    }

    fn window_made(&self) {
        flashrail_core::tray::window_back(self.0);
        flashrail_core::status::resolved(self.0, WINDOW_TROUBLE);
    }

    fn placement(&self, failed: Option<&str>) {
        match failed {
            Some(why) => {
                flashrail_core::say!("the launcher could not be placed: {why}");
                flashrail_core::status::report(
                    self.0,
                    PLACEMENT_TROUBLE,
                    "Flashrail could not fit its launcher to the screen it opened on, so it may look the wrong size there.",
                    None,
                );
            }
            None => flashrail_core::status::resolved(self.0, PLACEMENT_TROUBLE),
        }
    }

    fn ready(&self, since_start: Duration) {
        self.0.timings.ready(since_start);
    }

    fn start(&self, then: Box<dyn FnOnce() + Send>) {
        // On a thread of the brain's own: whatever the start does, the UI
        // thread neither runs it nor waits for it.
        let core = self.0;
        let then = std::sync::Arc::new(Mutex::new(Some(then)));
        let after = then.clone();
        let started = core.threads.spawn(
            "flashrail-start",
            flashrail_core::threads::Writes::No,
            move |_| {
                core.start();
                if let Some(then) = after.lock().unwrap_or_else(|p| p.into_inner()).take() {
                    then();
                }
            },
        );
        if let Err(err) = started {
            flashrail_core::say!("the brain's background work could not be started: {err}");
            if let Some(then) = then.lock().unwrap_or_else(|p| p.into_inner()).take() {
                then();
            }
        }
    }

    fn shutdown(&self) {
        self.0.shutdown();
        // The icon is the one platform object Windows does not remove for a process that ended.
        self.0.platform.destroy_tray();
    }

    fn search(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        let core = self.0;
        let work = core.run(async move {
            let found =
                flashrail_core::commands::search::search_commands(core, query.clone()).await;
            // A typed address goes to the top, wearing the default browser's mark (D217 f);
            // the browser is looked up only for an address.
            let browser = if flashrail_core::launcher::elsewhere::is_url(&query) {
                flashrail_core::commands::search::default_browser()
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            found.map(|results| {
                flashrail_core::launcher::elsewhere::with_typed_address(
                    results.iter().map(row).collect(),
                    &query,
                    browser.as_deref(),
                )
            })
        });
        Box::pin(async move {
            match work.await {
                Ok(Some(found)) => found,
                _ => Err(STOPPING.to_string()),
            }
        })
    }

    fn elsewhere(&self, query: String) -> Looking {
        let core = self.0;
        let (first, files) = async_channel::bounded(1);
        let (apart, pages) = async_channel::bounded(1);
        let work = core.run(flashrail_core::commands::search::search_elsewhere(
            core,
            query.clone(),
            Some(Box::new(move |hits| {
                let _ = first.try_send(hits);
            })),
            Some(Box::new(move |found| {
                let _ = apart.try_send(found);
            })),
        ));
        let typed = query.clone();
        let asked = query.clone();
        Looking {
            // None when the search failed or stopped before its pages: the sender is dropped.
            pages: Box::pin(async move {
                let (found, said) = found_pages(pages.recv().await.ok(), &asked);
                if let Some(line) = said {
                    flashrail_core::say!("{line}");
                }
                found
            }),
            // None when the search failed or stopped before its files: the sender is dropped.
            files: Box::pin(async move {
                files
                    .recv()
                    .await
                    .map(|hits| flashrail_core::commands::search::file_rows(&hits, &typed))
                    .unwrap_or_default()
            }),
            all: Box::pin(async move {
                match work.await {
                    Ok(Some(found)) => found.map(|found| FoundElsewhere {
                        rows: found.rows(&query),
                        tabs_late: found.tabs_late,
                    }),
                    _ => Err(STOPPING.to_string()),
                }
            }),
        }
    }

    fn late_tabs(&self, query: String) -> Answer<Vec<Row>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::late_tabs(
            core,
            query.clone(),
        ));
        Box::pin(async move {
            match work.await {
                Ok(Some(Ok(found))) => found.rows(&query),
                _ => Vec::new(),
            }
        })
    }

    fn refresh_files(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::search_files_only(
            core, query,
        ));
        Box::pin(async move {
            match work.await {
                Ok(Some(res)) => res,
                _ => Err(STOPPING.to_string()),
            }
        })
    }

    fn offers(&self, typed: String) -> Answer<Vec<Row>> {
        let core = self.0;
        let work = core.run(async move {
            let (search, web_search) = {
                let prefs = core.prefs.inner.lock().await;
                (prefs.search.clone(), prefs.web_search.clone())
            };
            let commands =
                flashrail_core::websearch::effective_commands(&search.fallbacks, &web_search);
            let browser = flashrail_core::commands::search::default_browser()
                .await
                .ok()
                .flatten();
            // The browser a web search opens in wears its rows: the one picked while it is
            // installed, else the default (D235 c), decided as the open decides it (CB3B m5).
            let picked = flashrail_core::websearch::opens_in(&*core.platform, &search.web_browser)
                .map(|program| program.to_string_lossy().into_owned());
            flashrail_core::launcher::elsewhere::offers(
                &typed,
                browser.as_deref(),
                &commands,
                picked.as_deref().or(browser.as_deref()),
            )
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn file_search_gap(&self) -> Answer<Option<Row>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::file_search_missing(core));
        Box::pin(async move {
            match work.await {
                Ok(Some(Ok(why))) => why.map(flashrail_core::launcher::elsewhere::gap_row),
                _ => None,
            }
        })
    }

    fn update_progress(&self) -> flashrail_core::update::Progress {
        flashrail_core::commands::update::update_state(self.0).progress
    }

    fn start_update(
        &self,
        press: flashrail_core::launcher::footer::UpdatePress,
    ) -> Answer<Result<(), String>> {
        use flashrail_core::launcher::footer::UpdatePress;
        let core = self.0;
        match press {
            UpdatePress::Restart => {
                flashrail_core::commands::update::restart_for_update(core);
                Box::pin(std::future::ready(Ok(())))
            }
            UpdatePress::Install => {
                let work = core.run(flashrail_core::commands::update::install_update());
                Box::pin(async move {
                    work.await
                        .ok()
                        .flatten()
                        .unwrap_or(Err(STOPPING.to_string()))
                })
            }
        }
    }

    fn open(&self, row: Row, query: String) -> Answer<Result<Opened, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::launcher::enter::open(core, row, query));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn keys(&self) -> Answer<KeyPrefs> {
        let core = self.0;
        let work = core.run(async move {
            let (numeric, page, keep_query_unselected, reset_on_summon, emoji) = {
                let prefs = core.prefs.inner.lock().await;
                (
                    prefs.navigation.numeric,
                    prefs.appearance.visible_rows as usize,
                    !prefs.hotkey.select_query_on_summon,
                    prefs.hotkey.reset_on_summon,
                    prefs.emoji.primary,
                )
            };
            KeyPrefs {
                navigation: flashrail_core::commands::settings::navigation_chords(core)
                    .await
                    .unwrap_or_default(),
                hotkeys: flashrail_core::commands::settings::hotkey_chords(core)
                    .await
                    .unwrap_or_default(),
                numeric,
                page,
                keep_query_unselected,
                reset_on_summon,
                emoji,
            }
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn icon(&self, path: String) -> Answer<Result<Option<Vec<u8>>, String>> {
        let core = self.0;
        // Dropping the answer ends its wait, and a read still queued for it is never started.
        let work = core.run_cancelling(flashrail_core::commands::system::app_icon_png(core, path));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn held_icon(&self, path: &str) -> Option<Vec<u8>> {
        let held = self.0.icons.peek(path)?;
        flashrail_core::launcher::marks::png_of(&held)
    }

    fn press_hotkey(&self, accelerator: String) {
        let core = self.0;
        drop(core.run(async move {
            if let Err(why) =
                flashrail_core::commands::settings::press_hotkey(core, accelerator).await
            {
                flashrail_core::say!("a hotkey pressed in the launcher did not run: {why}");
            }
        }));
    }

    fn open_settings(&self, section: Option<String>) {
        let core = self.0;
        drop(core.run(async move {
            if let Err(why) = flashrail_core::commands::settings::open_settings(core, section).await
            {
                flashrail_core::say!("the settings did not open: {why}");
            }
        }));
    }

    fn building(&self) -> Answer<bool> {
        let core = self.0;
        let work = core.run(async move { flashrail_core::commands::search::index_building(core) });
        Box::pin(async move { work.await.ok().flatten().unwrap_or(false) })
    }

    fn launch(
        &self,
        id: String,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>> {
        let core = self.0;
        let work =
            core.run(async move { flashrail_core::commands::launch::launch_command(core, id, None).await });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn launch_with(
        &self,
        extension: String,
        name: String,
        given: flashrail_core::actions::Given,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::launch::launch_with(core, extension, name, given).await
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || flashrail_core::commands::launch::installed_widgets(core))
                .await
                .unwrap_or_default()
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn run_widget(&self, id: String, asked: bool) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::launch::run_widget(core, id, asked).await
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn saved_cards(
        &self,
        ids: Vec<String>,
    ) -> Answer<Vec<(String, flashrail_core::widgets::saved::Saved)>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || flashrail_core::commands::launch::saved_cards(core, ids))
                .await
                .unwrap_or_default()
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn widget_answering(&self, session: String) {
        let core = self.0;
        let _ = core.run(async move {
            flashrail_core::commands::extensions::widget_answering(core, session).await;
        });
    }

    fn save_card(&self, id: String, saved: flashrail_core::widgets::saved::Saved) {
        let core = self.0;
        let _ = core.run(async move {
            let kept = core
                .threads
                .handle()
                .spawn_blocking(move || flashrail_core::commands::launch::save_card(core, id, saved))
                .await;
            if let Ok(Err(why)) = kept {
                flashrail_core::say!("{why}");
            }
        });
    }

    fn quit(&self) {
        flashrail_core::commands::system::quit_app(self.0);
    }

    fn notice(&self) -> Option<String> {
        flashrail_core::status::summon_notice(self.0)
    }

    fn summon_checks(&self) {
        let core = self.0;
        let asked = summon_endpoints(flashrail_supervisor::identity().test_instance, &|name| {
            std::env::var(name).ok()
        });
        drop(core.run(async move {
            flashrail_core::commands::settings::forget_unreadable(
                core,
                flashrail_core::status::Surface::Launcher,
            )
            .await;
            match asked {
                SummonEndpoints::Real => {
                    flashrail_core::commands::update::check_for_update(core, false).await;
                    flashrail_core::commands::extension_updates::check_extension_updates(
                        core, false,
                    )
                    .await;
                }
                SummonEndpoints::Test { update, store } => {
                    if let Some(update) = update {
                        flashrail_core::update::check_at(core, &[update.as_str()], false).await;
                    }
                    if let Some((index, listings)) = store {
                        let at = flashrail_core::commands::extension_updates::Endpoints {
                            index: &index,
                            listings: &listings,
                        };
                        flashrail_core::commands::extension_updates::check_at(core, at, false)
                            .await;
                    }
                }
            }
        }));
    }

    fn history(&self) -> Answer<Vec<String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::launch::query_history(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .and_then(Result::ok)
                .unwrap_or_default()
        })
    }

    fn ai_ready(&self) -> Answer<Result<flashrail_core::launcher::chip::Asker, String>> {
        if !flashrail_core::launcher::chip::available() {
            return Box::pin(std::future::ready(Err(
                flashrail_core::launcher::enter::not_drawn("AI Chat"),
            )));
        }
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_ready(core));
        Box::pin(async move {
            match work.await {
                Ok(Some(Ok(ready))) => Ok(flashrail_core::launcher::chip::Asker::from(&ready)),
                Ok(Some(Err(why))) => Err(why),
                _ => Err(STOPPING.to_string()),
            }
        })
    }

    fn complete_path(&self, typed: String) -> Answer<Option<String>> {
        let core = self.0;
        // It reads the folder named: off the UI thread, off the runtime's workers, one read per
        // folder, on a thread a quit does not wait for. Dropping the answer ends its wait.
        let work = core.run_cancelling(
            flashrail_core::commands::search::complete_path_off_the_workers(core, typed),
        );
        Box::pin(async move { work.await.ok().flatten().flatten() })
    }

    fn actions(&self, row: Row) -> Answer<Result<Vec<ActionInfo>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::launch::actions_for(
            core,
            row.mode.clone(),
            Some(object_of(&row)),
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn run_action(&self, id: String, row: Row) -> Answer<Result<(String, Option<u64>), String>> {
        self.run_action_with_arg(id, row, None)
    }

    fn run_action_with_arg(
        &self,
        id: String,
        row: Row,
        argument: Option<String>,
    ) -> Answer<Result<(String, Option<u64>), String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::launch::run_action(core, id, object_of(&row), argument)
                .await
                .map(|outcome| (outcome.message, outcome.undone_by))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn undo(&self, id: u64) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::undo_activity(core, id));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn switches(&self, ids: Vec<String>) -> Answer<Result<Vec<Option<bool>>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::system_states(core, ids));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn file_preview(&self, path: String) -> Answer<Result<Option<Seen>, String>> {
        let core = self.0;
        // Read here, on the thread that also forgets, so a hide between this ask and its read
        // keeps nothing.
        let asked_at = core.previews.generation();
        // Dropping the answer ends its wait, and a read still queued for it is never started.
        let work = core.run_cancelling(async move {
            flashrail_core::commands::search::file_preview(core, path, asked_at)
                .await
                .map(|look| {
                    look.as_ref()
                        .as_ref()
                        .and_then(flashrail_core::launcher::preview::seen)
                })
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn forget_file_previews(&self) {
        flashrail_core::commands::search::forget_file_previews(self.0);
    }

    fn favorites(&self) -> Answer<Vec<Row>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::favorites(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .map(|found| found.iter().map(row).collect())
                .unwrap_or_default()
        })
    }

    fn forwarded(&self, from_a_second_launch: bool, argv: Vec<String>) {
        if asks_for_memory(&argv) {
            // Off the UI thread: the readout walks the address space and each heap under its lock.
            let core = self.0;
            core.threads
                .handle()
                .spawn_blocking(move || flashrail_core::resources::say_readout(&core.resources));
            return;
        }
        let asked = flashrail_core::outside::arrived(self.0, &argv);
        if from_a_second_launch && !asked {
            flashrail_core::summon::from_a_second_launch(self.0);
        }
    }

    fn question(&self) -> Option<flashrail_core::questions::FrontQuestion> {
        self.0.questions.front()
    }

    fn answer_question(&self, id: u64, answer: flashrail_core::questions::Answer) {
        self.0.questions.answer(self.0, id, answer);
    }

    fn settings_brain(&self) -> std::sync::Arc<dyn crate::ui::settings::brain::SettingsBrain> {
        std::sync::Arc::new(crate::ui::settings::brain::CoreSettingsBrain(self.0))
    }

    fn open_ask(&self, intent: flashrail_core::commands::ai::AskOpen) {
        let core = self.0;
        let route = flashrail_core::commands::ai::encode_ask_route(&intent);
        drop(core.run(async move {
            if let Err(why) = flashrail_core::commands::ai::ask_window_route(core, &route) {
                flashrail_core::say!("AI Chat did not open: {why}");
            }
        }));
    }

    fn emoji_tone(&self) -> Answer<flashrail_core::emoji::Tone> {
        let core = self.0;
        let work = core.run(async move { core.prefs.inner.lock().await.emoji.tone });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn emoji_search(
        &self,
        query: String,
    ) -> Answer<Result<Vec<flashrail_core::registry::SearchResult>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::search_emoji(
            core, query, None,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn emoji_recent(
        &self,
        tone: flashrail_core::emoji::Tone,
        limit: usize,
    ) -> Answer<Vec<flashrail_core::registry::CommandRecord>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || flashrail_core::emoji::emoji_recent(core, tone, limit))
                .await
                .unwrap_or_default()
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn emoji_pick(
        &self,
        id: String,
        glyph: String,
        query: String,
        action: Option<flashrail_core::emoji::Primary>,
    ) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::emoji::emoji_pick(
            core, id, glyph, query, action,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn emoji_set_tone(&self, tone: flashrail_core::emoji::Tone) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::emoji::emoji_set_tone(core, tone));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_search(
        &self,
        query: String,
        kind: Option<String>,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Entry>, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_search(core, query, kind)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_entry(
        &self,
        id: i64,
    ) -> Answer<Result<Option<flashrail_core::clipboard::commands::RawDetail>, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_entry_raw(core, id)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_paste(
        &self,
        id: i64,
        paste: bool,
        plain_text: bool,
    ) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::clipboard::commands::clipboard_paste(
            core,
            id,
            paste,
            Some(plain_text),
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_pin(&self, id: i64, pinned: bool) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_pin(core, id, pinned)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_delete(&self, id: i64) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_delete(core, id)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_clear(core, everything)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_count(&self) -> Answer<Result<i64, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || flashrail_core::clipboard::commands::clipboard_count(core))
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_last_skipped(&self) -> Answer<Option<flashrail_core::clipboard::monitor::Skipped>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_last_skipped(core)
                })
                .await
                .ok()
                .flatten()
        });
        Box::pin(async move { work.await.ok().flatten().flatten() })
    }

    fn clipboard_dismiss_skipped(&self) {
        let core = self.0;
        drop(core.run(async move {
            flashrail_core::clipboard::commands::clipboard_dismiss_skipped(core);
        }));
    }

    fn clipboard_keep_current(&self) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_keep_current(core)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_merge(&self, ids: Vec<i64>, separator: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_merge(core, ids, separator)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_collections(
        &self,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Collection>, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_collections(core)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_create_collection(&self, name: String) -> Answer<Result<i64, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_create_collection(core, name)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn clipboard_add_to_collection(
        &self,
        collection: i64,
        ids: Vec<i64>,
    ) -> Answer<Result<usize, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::clipboard::commands::clipboard_add_to_collection(
                        core, collection, ids,
                    )
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn search_app_volume(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::search::search_app_volume(core, query)
                .await
                .map(|results| results.iter().map(row).collect())
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn search_processes(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::search::search_processes(core, query)
                .await
                .map(|results| results.iter().map(row).collect())
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn search_controls(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::search::search_controls(core, query)
                .await
                .map(|results| results.iter().map(row).collect())
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn workspace_window_count(&self) -> Answer<usize> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(flashrail_core::commands::system::workspace_window_count)
                .await
                .unwrap_or(0)
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or(0) })
    }

    fn save_workspace(&self, name: String) -> Answer<Result<usize, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::commands::system::save_workspace(core, name)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn widgets_prefs(&self) -> Answer<flashrail_core::preferences::Widgets> {
        let core = self.0;
        let work = core.run(async move { core.prefs.inner.lock().await.widgets.clone() });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn set_widget_pinned(
        &self,
        id: String,
        pinned: bool,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::set_widget_pinned(
            core, id, pinned,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn change_card(
        &self,
        change: flashrail_core::widgets::row::RowChange,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::change_card(core, change));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn world_clock_readings(
        &self,
    ) -> Answer<Result<Vec<(String, Option<flashrail_core::zones::Reading>)>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::world_clock_readings(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn weather_now(&self) -> Answer<Result<flashrail_core::weather::Weather, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::weather_now(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn media_now(&self) -> Answer<crate::ui::media::Read> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::media_now(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn media_press(&self, press: flashrail_core::media::Press) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::media_press(core, press));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn store_browse(
        &self,
        query: flashrail_core::store::Query,
        refresh: bool,
    ) -> Answer<Result<flashrail_core::store::Browse, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_browse(
            core, query, refresh,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn store_gallery(&self, name: String) -> Answer<Result<Vec<String>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_gallery(core, name));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn store_prepare(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Preparation, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_prepare(core, name));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn store_install(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Done, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_install(core, name));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn store_discard(&self) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_discard(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn store_ready(&self) -> Answer<Result<bool, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_ready(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn store_windows_only(&self) -> Answer<bool> {
        let core = self.0;
        let work = core.run(async move { core.prefs.inner.lock().await.store.windows_only });
        Box::pin(async move { work.await.ok().flatten().unwrap_or(true) })
    }

    fn search_windows(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::search::search_windows(core, query)
                .await
                .map(|results| results.iter().map(row).collect())
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn window_preview_raw(&self, id: String) -> Answer<Result<Option<Vec<u8>>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::window_preview_raw(core, id));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn forget_window_previews(&self) {
        flashrail_core::commands::search::forget_previews(self.0);
    }

    fn welcome(
        &self,
        again: bool,
    ) -> Answer<Result<Option<flashrail_core::welcome::Welcome>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::welcome(core, again));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn key_sheet(&self) -> Answer<Result<Vec<flashrail_core::keysheet::KeySection>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::keyboard_reference(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn activate_handler(
        &self,
        session: String,
        handler: String,
        args: Option<serde_json::Value>,
    ) -> Answer<Result<serde_json::Value, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::activate_handler(
            core, session, handler, args,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn perform_builtin(
        &self,
        session: String,
        tag: String,
        props: serde_json::Value,
    ) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::launch::perform_builtin(
            core, session, tag, props,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn unload_extension(&self, session: String) -> Answer<Result<bool, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::unload_extension(
            core, session,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn extension_asset_raw(
        &self,
        session: String,
        name: String,
    ) -> Answer<Result<Option<(Vec<u8>, String)>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::extension_asset_raw(
            core, session, name,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn extension_remote_image(&self, url: String) -> Answer<Result<Option<(Vec<u8>, String)>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::extension_remote_image(
            core, url,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn open_url(&self, url: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::open_safe_url(
            core, url,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn list_folder(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderListing, String>> {
        let core = self.0;
        let work = core.run_cancelling(flashrail_core::folder_browse::list_folder(path));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn folder_summary(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderSummary, String>> {
        let core = self.0;
        let work = core.run_cancelling(flashrail_core::folder_browse::summarize_folder(path));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn pick_files(
        &self,
        session: String,
        directories: bool,
        multiple: bool,
    ) -> Answer<Result<Vec<String>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::pick_files(
            core,
            session,
            directories,
            multiple,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn remember_extension_field(
        &self,
        extension: String,
        command: String,
        id: String,
        value: serde_json::Value,
    ) {
        let core = self.0;
        let _ = core.run(
            flashrail_core::commands::extensions::remember_extension_field_async(
                core, extension, command, id, value,
            ),
        );
    }

    fn ai_outstanding(&self) -> Option<flashrail_core::ai::approval::Asking> {
        flashrail_core::commands::ai::ai_outstanding(self.0)
    }

    fn ai_decide(&self, id: String, allowed: bool) {
        flashrail_core::commands::ai::ai_decide(self.0, id, allowed);
    }

    fn open_quicklink(&self, id: String, query: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    flashrail_core::quicklinks::commands::open_quicklink(core, id, query)
                })
                .await
                .map_err(|err| format!("Could not open quicklink: {err}"))?
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn paste_snippet_filled(
        &self,
        id: String,
        values: BTreeMap<String, String>,
    ) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::snippets::commands::paste_snippet_filled(
            core, id, values,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn run_script(&self, path: String, args: Vec<String>) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::scripts::run_script(
            core, path, args,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn cancel_script(&self, job: String) -> bool {
        flashrail_core::commands::scripts::cancel_script(self.0, job)
    }

    fn search_destinations(&self, query: String, source: String) -> Answer<Result<Vec<Row>, String>> {
        let core = self.0;
        let work = core.run(async move {
            let found =
                flashrail_core::commands::launch::search_destinations(core, query, source).await?;
            Ok(found.iter().map(row).collect())
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }

    fn window_layouts(&self) -> Answer<Vec<flashrail_core::layouts::Layout>> {
        let core = self.0;
        let work = core.run(async move { core.prefs.inner.lock().await.layouts.clone() });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn copy_text(&self, text: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || {
                    core.platform
                        .set_clipboard_text(&text)
                        .map_err(|err| err.to_string())
                })
                .await
                .map_err(|err| format!("Could not copy: {err}"))?
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or(Err(STOPPING.to_string()))
        })
    }
}

/// Whether a forwarded command line asks for the memory readout rather than a summon.
pub fn asks_for_memory(argv: &[String]) -> bool {
    argv.iter()
        .skip(1)
        .any(|a| a == flashrail_supervisor::flags::MEMORY)
}

/// One call [`FakeBrain`] saw.
#[derive(Clone, Debug, PartialEq)]
pub enum BrainCall {
    Showing,
    Shown(bool),
    Painted,
    Dismissing,
    Blurred(u64),
    Stamp,
    SummonOn,
    Appearance,
    WindowFailed(String),
    WindowMade,
    Placement(Option<String>),
    Ready,
    Start,
    Shutdown,
    Search(String),
    Elsewhere(String),
    LateTabs(String),
    RefreshFiles(String),
    Offers(String),
    FileSearchGap,
    UpdateProgress,
    StartUpdate(flashrail_core::launcher::footer::UpdatePress),
    Open(String, String),
    Keys,
    Icon(String),
    PressHotkey(String),
    OpenSettings(Option<String>),
    Building,
    Launch(String),
    Quit,
    Notice,
    SummonChecks,
    History,
    AiReady,
    CompletePath(String),
    Actions(String),
    RunAction(String, String),
    RunActionWithArg(String, String, Option<String>),
    Undo(u64),
    Switches(Vec<String>),
    FilePreview(String),
    ForgetFilePreviews,
    Favorites,
    Forwarded(bool, Vec<String>),
    AnswerQuestion(u64, flashrail_core::questions::Answer),
    OpenAsk(flashrail_core::commands::ai::AskOpen),
    EmojiPick(String, String, Option<flashrail_core::emoji::Primary>),
    EmojiSetTone(flashrail_core::emoji::Tone),
    ClipboardSearch(String, Option<String>),
    ClipboardPaste(i64, bool, bool),
    ClipboardPin(i64, bool),
    ClipboardDelete(i64),
    ClipboardClear(bool),
    ClipboardKeepCurrent,
    ClipboardMerge(Vec<i64>),
    SearchAppVolume(String),
    SearchProcesses(String),
    SearchControls(String),
    SaveWorkspace(String),
    SetWidgetPinned(String, bool),
    ChangeCard(flashrail_core::widgets::row::RowChange),
    LaunchWith(String, String, flashrail_core::actions::Given),
    RunWidget(String),
    /// A widget run somebody asked for, recorded after its [`BrainCall::RunWidget`].
    RunWidgetAsked(String),
    /// [`Brain::widget_answering`] on a session.
    WidgetAnswering(String),
    WorldClockReadings,
    WeatherNow,
    MediaNow,
    MediaPress(flashrail_core::media::Press),
    StoreBrowse(String, bool),
    StorePrepare(String),
    StoreInstall(String),
    StoreDiscard,
    SearchWindows(String),
    WindowPreview(String),
    ForgetWindowPreviews,
    Welcome(bool),
    KeySheet,
    ActivateHandler(String, String, Option<serde_json::Value>),
    PerformBuiltin(String, String, serde_json::Value),
    UnloadExtension(String),
    ExtensionAsset(String, String),
    PickFiles(String, bool, bool),
    RememberExtensionField(String, String, String, serde_json::Value),
    AiDecide(String, bool),
    OpenQuicklink(String, String),
    PasteSnippetFilled(String, BTreeMap<String, String>),
    RunScript(String, Vec<String>),
    CancelScript(String),
    SearchDestinations(String, String),
    WindowLayouts,
    CopyText(String),
    ExtensionRemoteImage(String),
    OpenUrl(String),
    ListFolder(String),
    FolderSummary(String),
}

/// The asks a [`FakeBrain`] holds until they are let go, as a share that does not answer holds
/// the read behind them.
#[derive(Default)]
struct Holding {
    previews: bool,
    icons: bool,
    searches: bool,
    /// Searches outside the index: their files and the rest both wait.
    elsewhere: bool,
    /// Searches outside the index: their pages alone wait, as pages waiting for the summon's
    /// update of the history copies do (D250).
    pages: bool,
    run_script: bool,
    destinations: bool,
    layouts: bool,
    actions: bool,
    remote_images: bool,
    folders: bool,
    waits: Vec<async_channel::Sender<()>>,
    /// The waits of the held searches' files alone, which [`FakeBrain::let_files_go`] ends
    /// while the rest still wait (CB3 M10).
    file_waits: Vec<async_channel::Sender<()>>,
}

/// A [`Brain`] that records every call and answers from what it was told.
pub struct FakeBrain {
    calls: Mutex<Vec<BrainCall>>,
    stamp: Mutex<u64>,
    dismisses: Mutex<bool>,
    summon_on: Mutex<SummonOn>,
    appearance: Mutex<Appearance>,
    rows: Mutex<Vec<Row>>,
    failing: Mutex<Option<String>>,
    found: Mutex<Result<Vec<Row>, String>>,
    late: Mutex<Option<Vec<Row>>>,
    apart: Mutex<Vec<Row>>,
    offered: Mutex<Vec<Row>>,
    gap: Mutex<Option<Row>>,
    update: Mutex<flashrail_core::update::Progress>,
    icons: Mutex<std::collections::HashMap<String, Result<Option<Vec<u8>>, String>>>,
    /// What `held_icon` answers: the icons the brain holds in memory.
    held_icons: Mutex<std::collections::HashMap<String, Vec<u8>>>,
    building: Mutex<bool>,
    opened: Mutex<Option<Result<Opened, String>>>,
    actions: Mutex<Vec<ActionInfo>>,
    actions_error: Mutex<Option<String>>,
    ran: Mutex<(String, Option<u64>)>,
    switched: Mutex<bool>,
    past: Mutex<Vec<String>>,
    notice: Mutex<Option<String>>,
    settings: Mutex<flashrail_core::session::SystemSettings>,
    asker: Mutex<Result<flashrail_core::launcher::chip::Asker, String>>,
    completion: Mutex<Option<String>>,
    /// While held, each completion waits here until it is let go.
    held: Mutex<Option<Vec<async_channel::Sender<()>>>>,
    /// Which other asks wait until let go, and the channel each waiting ask holds.
    holding: Mutex<Holding>,
    previews: Mutex<std::collections::HashMap<String, Result<Option<Seen>, String>>>,
    favorites: Mutex<Vec<Row>>,
    numeric: Mutex<bool>,
    reset_on_summon: Mutex<bool>,
    emoji: Mutex<flashrail_core::emoji::Primary>,
    emoji_tone: Mutex<flashrail_core::emoji::Tone>,
    emoji_recent_ids: Mutex<Vec<String>>,
    clipboard_entries: Mutex<Vec<flashrail_core::clipboard::store::Entry>>,
    clipboard_details:
        Mutex<std::collections::HashMap<i64, flashrail_core::clipboard::commands::RawDetail>>,
    clipboard_skipped: Mutex<Option<flashrail_core::clipboard::monitor::Skipped>>,
    clipboard_collections: Mutex<Vec<flashrail_core::clipboard::store::Collection>>,
    app_volume_rows: Mutex<Vec<Row>>,
    process_rows: Mutex<Vec<Row>>,
    control_rows: Mutex<Result<Vec<Row>, String>>,
    workspace_windows: Mutex<usize>,
    widgets_prefs: Mutex<flashrail_core::preferences::Widgets>,
    installed_widgets: Mutex<Vec<flashrail_core::widgets::installed::WidgetRecord>>,
    widget_runs: Mutex<usize>,
    saved_cards: Mutex<std::collections::HashMap<String, flashrail_core::widgets::saved::Saved>>,
    world_clocks: Mutex<Vec<(String, Option<flashrail_core::zones::Reading>)>>,
    weather: Mutex<Result<flashrail_core::weather::Weather, String>>,
    media: Mutex<crate::ui::media::Read>,
    media_press: Mutex<Result<(), String>>,
    store_browse: Mutex<Result<flashrail_core::store::Browse, String>>,
    store_gallery: Mutex<Vec<String>>,
    store_preparation: Mutex<Option<flashrail_core::store::install::Preparation>>,
    store_ready: Mutex<bool>,
    store_windows_only: Mutex<bool>,
    switcher_windows: Mutex<Vec<Row>>,
    window_previews: Mutex<std::collections::HashMap<String, Vec<u8>>>,
    welcome_data: Mutex<Option<flashrail_core::welcome::Welcome>>,
    key_sheet_data: Mutex<Vec<flashrail_core::keysheet::KeySection>>,
    ext_assets: Mutex<std::collections::HashMap<String, (Vec<u8>, String)>>,
    ext_remote_images: Mutex<std::collections::HashMap<String, (Vec<u8>, String)>>,
    folder_listings: Mutex<
        std::collections::HashMap<
            String,
            Result<flashrail_core::folder_browse::FolderListing, String>,
        >,
    >,
    folder_summaries: Mutex<
        std::collections::HashMap<
            String,
            Result<flashrail_core::folder_browse::FolderSummary, String>,
        >,
    >,
    ext_picked_files: Mutex<Vec<String>>,
    ext_pick_gate: Mutex<Option<async_channel::Receiver<Result<Vec<String>, String>>>>,
    ext_builtin_result: Mutex<Option<Result<String, String>>>,
    ext_stored_fields: Mutex<serde_json::Map<String, serde_json::Value>>,
    ai_asking: Mutex<Option<flashrail_core::ai::approval::Asking>>,
    ran_error: Mutex<Option<String>>,
    quicklink_result: Mutex<Result<String, String>>,
    snippet_result: Mutex<Result<String, String>>,
    script_job_result: Mutex<Result<String, String>>,
    destinations: Mutex<Result<Vec<Row>, String>>,
    layouts: Mutex<Vec<flashrail_core::layouts::Layout>>,
    launched: Mutex<Result<flashrail_core::commands::launch::LaunchedCommand, String>>,
    question: Mutex<Option<flashrail_core::questions::FrontQuestion>>,
    settings_brain: std::sync::Arc<crate::ui::settings::brain::FakeSettingsBrain>,
}

impl Default for FakeBrain {
    fn default() -> Self {
        FakeBrain {
            calls: Mutex::new(Vec::new()),
            stamp: Mutex::new(0),
            dismisses: Mutex::new(true),
            summon_on: Mutex::new(SummonOn::Primary),
            appearance: Mutex::new(Appearance::default()),
            rows: Mutex::new(Vec::new()),
            failing: Mutex::new(None),
            found: Mutex::new(Ok(Vec::new())),
            late: Mutex::new(None),
            apart: Mutex::new(Vec::new()),
            offered: Mutex::new(Vec::new()),
            gap: Mutex::new(None),
            update: Mutex::new(flashrail_core::update::Progress::Unknown),
            icons: Mutex::new(std::collections::HashMap::new()),
            held_icons: Mutex::new(std::collections::HashMap::new()),
            building: Mutex::new(false),
            opened: Mutex::new(None),
            actions: Mutex::new(Vec::new()),
            actions_error: Mutex::new(None),
            ran: Mutex::new((String::new(), None)),
            switched: Mutex::new(true),
            past: Mutex::new(Vec::new()),
            notice: Mutex::new(None),
            settings: Mutex::new(flashrail_core::session::SystemSettings::default()),
            asker: Mutex::new(Err("this brain has no AI".to_string())),
            completion: Mutex::new(None),
            held: Mutex::new(None),
            holding: Mutex::new(Holding::default()),
            previews: Mutex::new(std::collections::HashMap::new()),
            favorites: Mutex::new(Vec::new()),
            numeric: Mutex::new(false),
            reset_on_summon: Mutex::new(false),
            emoji: Mutex::new(flashrail_core::emoji::Primary::default()),
            emoji_tone: Mutex::new(flashrail_core::emoji::Tone::default()),
            emoji_recent_ids: Mutex::new(Vec::new()),
            clipboard_entries: Mutex::new(Vec::new()),
            clipboard_details: Mutex::new(std::collections::HashMap::new()),
            clipboard_skipped: Mutex::new(None),
            clipboard_collections: Mutex::new(Vec::new()),
            app_volume_rows: Mutex::new(Vec::new()),
            process_rows: Mutex::new(Vec::new()),
            control_rows: Mutex::new(Ok(Vec::new())),
            workspace_windows: Mutex::new(4),
            installed_widgets: Mutex::new(Vec::new()),
            widget_runs: Mutex::new(0),
            saved_cards: Mutex::new(std::collections::HashMap::new()),
            widgets_prefs: Mutex::new({
                let mut widgets = flashrail_core::preferences::Widgets::default();
                widgets.set_row(Vec::new());
                widgets
            }),
            world_clocks: Mutex::new(Vec::new()),
            media: Mutex::new(Ok(None)),
            media_press: Mutex::new(Ok(())),
            weather: Mutex::new(Err(
                "No place is set. Choose one in Settings under Widgets.".to_string(),
            )),
            store_browse: Mutex::new(Ok(flashrail_core::store::Browse {
                rows: Vec::new(),
                categories: Vec::new(),
                matched: 0,
                total: 0,
                hidden: 0,
                updates: 0,
                fetched_at: 0,
            })),
            store_gallery: Mutex::new(Vec::new()),
            store_preparation: Mutex::new(None),
            store_ready: Mutex::new(true),
            store_windows_only: Mutex::new(true),
            switcher_windows: Mutex::new(Vec::new()),
            window_previews: Mutex::new(std::collections::HashMap::new()),
            welcome_data: Mutex::new(None),
            key_sheet_data: Mutex::new(Vec::new()),
            ext_assets: Mutex::new(std::collections::HashMap::new()),
            ext_remote_images: Mutex::new(std::collections::HashMap::new()),
            folder_listings: Mutex::new(std::collections::HashMap::new()),
            folder_summaries: Mutex::new(std::collections::HashMap::new()),
            ext_picked_files: Mutex::new(Vec::new()),
            ext_pick_gate: Mutex::new(None),
            ext_builtin_result: Mutex::new(None),
            ext_stored_fields: Mutex::new(serde_json::Map::new()),
            ai_asking: Mutex::new(None),
            ran_error: Mutex::new(None),
            quicklink_result: Mutex::new(Ok("https://example.com".to_string())),
            snippet_result: Mutex::new(Ok("Pasted".to_string())),
            script_job_result: Mutex::new(Ok("job0".to_string())),
            destinations: Mutex::new(Ok(Vec::new())),
            layouts: Mutex::new(Vec::new()),
            launched: Mutex::new(Ok(flashrail_core::commands::launch::LaunchedCommand::default())),
            question: Mutex::new(None),
            settings_brain: std::sync::Arc::new(
                crate::ui::settings::brain::FakeSettingsBrain::new(),
            ),
        }
    }
}

impl FakeBrain {
    /// The question in front from now on, as `question` answers it; an answer takes it away.
    pub fn set_question(&self, front: Option<flashrail_core::questions::FrontQuestion>) {
        *self.question.lock().unwrap_or_else(|p| p.into_inner()) = front;
    }

    /// Sets the open windows returned by [`FakeBrain::search_windows`].
    pub fn set_switcher_windows(&self, rows: Vec<Row>) {
        *self
            .switcher_windows
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = rows;
    }

    /// Sets a PNG preview returned by [`FakeBrain::window_preview_raw`] for window handle `id`.
    pub fn set_window_preview(&self, id: impl Into<String>, png: Vec<u8>) {
        self.window_previews
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.into(), png);
    }

    /// Sets the first-run welcome returned by [`FakeBrain::welcome`].
    pub fn set_welcome(&self, welcome: Option<flashrail_core::welcome::Welcome>) {
        *self.welcome_data.lock().unwrap_or_else(|p| p.into_inner()) = welcome;
    }

    /// Sets the keyboard reference sections returned by [`FakeBrain::key_sheet`].
    pub fn set_key_sheet(&self, sections: Vec<flashrail_core::keysheet::KeySection>) {
        *self
            .key_sheet_data
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = sections;
    }

    pub fn set_ext_asset(&self, name: impl Into<String>, bytes: Vec<u8>, ext: impl Into<String>) {
        self.ext_assets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(name.into(), (bytes, ext.into()));
    }

    pub fn set_ext_picked_files(&self, files: Vec<String>) {
        *self
            .ext_picked_files
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = files;
    }

    pub fn set_ran_error(&self, err: Option<String>) {
        *self.ran_error.lock().unwrap_or_else(|p| p.into_inner()) = err;
    }

    pub fn set_quicklink_result(&self, res: Result<String, String>) {
        *self
            .quicklink_result
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = res;
    }

    pub fn set_snippet_result(&self, res: Result<String, String>) {
        *self
            .snippet_result
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = res;
    }

    pub fn set_script_job_result(&self, res: Result<String, String>) {
        *self
            .script_job_result
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = res;
    }

    pub fn set_destinations(&self, res: Result<Vec<Row>, String>) {
        *self.destinations.lock().unwrap_or_else(|p| p.into_inner()) = res;
    }

    pub fn set_layouts(&self, layouts: Vec<flashrail_core::layouts::Layout>) {
        *self.layouts.lock().unwrap_or_else(|p| p.into_inner()) = layouts;
    }

    pub fn hold_ext_pick(&self) -> async_channel::Sender<Result<Vec<String>, String>> {
        let (tx, rx) = async_channel::bounded(1);
        *self.ext_pick_gate.lock().unwrap_or_else(|p| p.into_inner()) = Some(rx);
        tx
    }

    pub fn set_ext_builtin_result(&self, result: Option<Result<String, String>>) {
        *self
            .ext_builtin_result
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = result;
    }

    pub fn set_ext_stored_fields(&self, fields: serde_json::Map<String, serde_json::Value>) {
        *self
            .ext_stored_fields
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = fields;
    }

    pub fn set_ai_asking(&self, asking: Option<flashrail_core::ai::approval::Asking>) {
        *self.ai_asking.lock().unwrap_or_else(|p| p.into_inner()) = asking;
    }

    pub fn set_launched(
        &self,
        launched: Result<flashrail_core::commands::launch::LaunchedCommand, String>,
    ) {
        *self.launched.lock().unwrap_or_else(|p| p.into_inner()) = launched;
    }

    /// Sets the extension widgets [`FakeBrain::installed_widgets`] answers.
    pub fn set_installed_widgets(
        &self,
        widgets: Vec<flashrail_core::widgets::installed::WidgetRecord>,
    ) {
        *self.installed_widgets.lock().unwrap_or_else(|p| p.into_inner()) = widgets;
    }

    /// The card kept as `id`, as [`FakeBrain::save_card`] last kept it.
    pub fn kept_card(&self, id: &str) -> Option<flashrail_core::widgets::saved::Saved> {
        self.saved_cards
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    /// Sets the emoji ids returned as recently used by [`FakeBrain::emoji_recent`].
    pub fn set_emoji_recent(&self, ids: Vec<String>) {
        *self
            .emoji_recent_ids
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = ids;
    }

    /// Sets the clipboard history rows served by [`FakeBrain::clipboard_search`].
    pub fn set_clipboard_entries(&self, entries: Vec<flashrail_core::clipboard::store::Entry>) {
        *self
            .clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = entries;
    }

    /// Sets a full [`RawDetail`] served by [`FakeBrain::clipboard_entry`].
    pub fn set_clipboard_detail(
        &self,
        id: i64,
        detail: flashrail_core::clipboard::commands::RawDetail,
    ) {
        self.clipboard_details
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, detail);
    }

    /// Sets the last skipped credential notice served by [`FakeBrain::clipboard_last_skipped`].
    pub fn set_clipboard_skipped(
        &self,
        skipped: Option<flashrail_core::clipboard::monitor::Skipped>,
    ) {
        *self
            .clipboard_skipped
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = skipped;
    }

    /// Sets the collections served by [`FakeBrain::clipboard_collections`].
    pub fn set_clipboard_collections(
        &self,
        collections: Vec<flashrail_core::clipboard::store::Collection>,
    ) {
        *self
            .clipboard_collections
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = collections;
    }

    pub fn set_app_volume_rows(&self, rows: Vec<Row>) {
        *self
            .app_volume_rows
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = rows;
    }

    pub fn set_process_rows(&self, rows: Vec<Row>) {
        *self.process_rows.lock().unwrap_or_else(|p| p.into_inner()) = rows;
    }

    pub fn set_control_rows(&self, rows: Result<Vec<Row>, String>) {
        *self.control_rows.lock().unwrap_or_else(|p| p.into_inner()) = rows;
    }

    pub fn set_workspace_windows(&self, count: usize) {
        *self
            .workspace_windows
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = count;
    }

    pub fn set_widgets_prefs(&self, prefs: flashrail_core::preferences::Widgets) {
        *self.widgets_prefs.lock().unwrap_or_else(|p| p.into_inner()) = prefs;
    }

    /// The widget preferences as they stand.
    pub fn widgets_prefs_now(&self) -> flashrail_core::preferences::Widgets {
        self.widgets_prefs.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn set_world_clocks(
        &self,
        clocks: Vec<(String, Option<flashrail_core::zones::Reading>)>,
    ) {
        *self.world_clocks.lock().unwrap_or_else(|p| p.into_inner()) = clocks;
    }

    /// What the player reports from here on.
    pub fn set_media(&self, read: crate::ui::media::Read) {
        *self.media.lock().unwrap_or_else(|p| p.into_inner()) = read;
    }

    /// How the player answers a press from here on.
    pub fn set_media_press(&self, answer: Result<(), String>) {
        *self.media_press.lock().unwrap_or_else(|p| p.into_inner()) = answer;
    }

    pub fn set_weather(&self, weather: Result<flashrail_core::weather::Weather, String>) {
        *self.weather.lock().unwrap_or_else(|p| p.into_inner()) = weather;
    }

    pub fn set_store_browse(&self, browse: Result<flashrail_core::store::Browse, String>) {
        *self.store_browse.lock().unwrap_or_else(|p| p.into_inner()) = browse;
    }

    pub fn set_store_gallery(&self, gallery: Vec<String>) {
        *self.store_gallery.lock().unwrap_or_else(|p| p.into_inner()) = gallery;
    }

    pub fn set_store_preparation(
        &self,
        prep: Option<flashrail_core::store::install::Preparation>,
    ) {
        *self
            .store_preparation
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = prep;
    }

    pub fn set_store_ready(&self, ready: bool) {
        *self.store_ready.lock().unwrap_or_else(|p| p.into_inner()) = ready;
    }

    /// Whether Ctrl and a digit pick a row, as the keys the next read answers from.
    pub fn set_numeric(&self, on: bool) {
        *self.numeric.lock().unwrap_or_else(|p| p.into_inner()) = on;
    }

    /// Whether a summon clears the query and returns to the root list.
    pub fn set_reset_on_summon(&self, on: bool) {
        *self
            .reset_on_summon
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = on;
    }

    /// What Enter does to an emoji, as the keys the next read answers from.
    pub fn set_emoji(&self, primary: flashrail_core::emoji::Primary) {
        *self.emoji.lock().unwrap_or_else(|p| p.into_inner()) = primary;
    }

    /// Dismisses on blur, summons on the primary screen, default appearance, no rows.
    pub fn new() -> FakeBrain {
        FakeBrain::default()
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<BrainCall> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Whether losing the keyboard dismisses, from now on.
    pub fn dismiss_on_blur(&self, yes: bool) {
        *self.dismisses.lock().unwrap_or_else(|p| p.into_inner()) = yes;
    }

    /// The appearance the next `appearance` answers from.
    pub fn set_appearance(&self, appearance: Appearance) {
        *self.appearance.lock().unwrap_or_else(|p| p.into_inner()) = appearance;
    }

    /// The favorites `favorites` answers from now on.
    pub fn set_favorites(&self, rows: Vec<Row>) {
        *self.favorites.lock().unwrap_or_else(|p| p.into_inner()) = rows;
    }

    /// The rows every search answers.
    pub fn set_rows(&self, rows: Vec<Row>) {
        *self.rows.lock().unwrap_or_else(|p| p.into_inner()) = rows;
    }

    /// Every search fails for `why` from now on, or answers its rows again for `None`.
    pub fn set_search_failing(&self, why: Option<&str>) {
        *self.failing.lock().unwrap_or_else(|p| p.into_inner()) = why.map(str::to_string);
    }

    /// What every search outside the index answers, the offers every query gets, and the row
    /// standing in for files that cannot be searched, from now on.
    pub fn set_elsewhere(
        &self,
        found: Result<Vec<Row>, String>,
        offered: Vec<Row>,
        gap: Option<Row>,
    ) {
        *self.found.lock().unwrap_or_else(|p| p.into_inner()) = found;
        *self.offered.lock().unwrap_or_else(|p| p.into_inner()) = offered;
        *self.gap.lock().unwrap_or_else(|p| p.into_inner()) = gap;
    }

    /// The tab rows `late_tabs` answers from now on, and every search outside the index then
    /// says its tabs are late; `None` for neither.
    pub fn set_late_tabs(&self, tabs: Option<Vec<Row>>) {
        *self.late.lock().unwrap_or_else(|p| p.into_inner()) = tabs;
    }

    /// The page rows every search outside the index answers apart from the rest, from now on
    /// (D250); none by default, its pages being among the rest.
    pub fn set_pages(&self, rows: Vec<Row>) {
        *self.apart.lock().unwrap_or_else(|p| p.into_inner()) = rows;
    }

    /// The pages of searches outside the index asked from now on wait, while their files and
    /// the rest answer, until [`Self::let_asks_go`].
    pub fn hold_pages(&self) {
        self.holding.lock().unwrap_or_else(|p| p.into_inner()).pages = true;
    }

    /// Where an update stands, as `update_progress` answers from now on.
    pub fn set_update(&self, progress: flashrail_core::update::Progress) {
        *self.update.lock().unwrap_or_else(|p| p.into_inner()) = progress;
    }

    /// The actions every row has from now on, and what running one says and leaves to undo.
    pub fn set_actions(&self, actions: Vec<ActionInfo>, ran: (String, Option<u64>)) {
        *self.actions.lock().unwrap_or_else(|p| p.into_inner()) = actions;
        *self.ran.lock().unwrap_or_else(|p| p.into_inner()) = ran;
    }

    /// The queries searched before, most recent first, as `history` answers from now on.
    pub fn set_history(&self, past: Vec<String>) {
        *self.past.lock().unwrap_or_else(|p| p.into_inner()) = past;
    }

    /// The notice the next summon's status line shows, given once, as the brain withdraws it.
    pub fn set_notice(&self, notice: &str) {
        *self.notice.lock().unwrap_or_else(|p| p.into_inner()) = Some(notice.to_string());
    }

    /// The system settings `system_settings` answers from now on.
    pub fn set_system_settings(&self, settings: flashrail_core::session::SystemSettings) {
        *self.settings.lock().unwrap_or_else(|p| p.into_inner()) = settings;
    }

    /// Who `ai_ready` says would answer from now on; by default it fails, so no chip is drawn.
    pub fn set_ai(&self, asker: Result<flashrail_core::launcher::chip::Asker, String>) {
        *self.asker.lock().unwrap_or_else(|p| p.into_inner()) = asker;
    }

    /// What every path finishes as from now on; none by default.
    pub fn set_completion(&self, finished: Option<&str>) {
        *self.completion.lock().unwrap_or_else(|p| p.into_inner()) = finished.map(str::to_string);
    }

    /// Completions asked from now on wait, as a folder on a share that does not answer does,
    /// until [`Self::let_completions_go`].
    pub fn hold_completions(&self) {
        *self.held.lock().unwrap_or_else(|p| p.into_inner()) = Some(Vec::new());
    }

    /// The `at`th completion held (from the first asked) answers; the rest still wait.
    pub fn let_completion_go(&self, at: usize) {
        let held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(one) = held.as_ref().and_then(|waiting| waiting.get(at)) {
            let _ = one.try_send(());
        }
    }

    /// Every completion waiting answers, and later ones answer at once.
    pub fn let_completions_go(&self) {
        let waiting = self.held.lock().unwrap_or_else(|p| p.into_inner()).take();
        for one in waiting.into_iter().flatten() {
            let _ = one.try_send(());
        }
    }

    /// How many held completions are still waited for: the view drops the answer it no longer
    /// wants, and its wait ends.
    pub fn waiting_completions(&self) -> usize {
        self.held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .flatten()
            .filter(|one| !one.is_closed())
            .count()
    }

    /// File previews asked from now on wait, as a file on a share that does not answer does,
    /// until [`Self::let_asks_go`].
    pub fn hold_previews(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .previews = true;
    }

    /// Row icons asked from now on wait until [`Self::let_asks_go`].
    pub fn hold_icons(&self) {
        self.holding.lock().unwrap_or_else(|p| p.into_inner()).icons = true;
    }

    /// Searches asked from now on wait, as one over a slow index does, until
    /// [`Self::let_asks_go`]; each then answers what the brain was told to answer when it was asked.
    pub fn hold_searches(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .searches = true;
    }

    /// Searches outside the index asked from now on wait, files and all, until
    /// [`Self::let_asks_go`], as a file search still running does.
    pub fn hold_elsewhere(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .elsewhere = true;
    }

    pub fn hold_run_script(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .run_script = true;
    }

    pub fn hold_destinations(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .destinations = true;
    }

    pub fn hold_layouts(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .layouts = true;
    }

    pub fn hold_actions(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .actions = true;
    }

    pub fn hold_remote_images(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remote_images = true;
    }

    pub fn set_ext_remote_image(&self, url: &str, bytes: Vec<u8>, ext: &str) {
        self.ext_remote_images
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(url.to_string(), (bytes, ext.to_string()));
    }

    pub fn set_actions_error(&self, err: Option<String>) {
        *self.actions_error.lock().unwrap_or_else(|p| p.into_inner()) = err;
    }

    /// How many held previews, icons and searches are still waited for.
    pub fn waiting_asks(&self) -> usize {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .waits
            .iter()
            .filter(|one| !one.is_closed())
            .count()
    }

    /// Every held preview, icon and search answers, and later ones answer at once.
    pub fn let_asks_go(&self) {
        let mut holding = self.holding.lock().unwrap_or_else(|p| p.into_inner());
        holding.previews = false;
        holding.icons = false;
        holding.searches = false;
        holding.elsewhere = false;
        holding.pages = false;
        holding.run_script = false;
        holding.destinations = false;
        holding.layouts = false;
        holding.actions = false;
        holding.remote_images = false;
        holding.folders = false;
        for one in holding.waits.drain(..) {
            let _ = one.try_send(());
        }
        holding.file_waits.clear();
    }

    /// The held searches outside the index answer their files, as a file search that ended
    /// before the browsers did; their pages and tabs still wait for [`Self::let_asks_go`].
    pub fn let_files_go(&self) {
        let mut holding = self.holding.lock().unwrap_or_else(|p| p.into_inner());
        for one in holding.file_waits.drain(..) {
            let _ = one.try_send(());
        }
    }

    /// The channel a held ask waits on, kept so it can be counted and let go.
    fn held_ask(&self) -> async_channel::Receiver<()> {
        let (go, wait) = async_channel::bounded(1);
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .waits
            .push(go);
        wait
    }

    /// Which way every switch reads from now on.
    pub fn set_switched(&self, on: bool) {
        *self.switched.lock().unwrap_or_else(|p| p.into_inner()) = on;
    }

    /// Whether the first scan is still running, as `building` answers from now on.
    pub fn set_building(&self, building: bool) {
        *self.building.lock().unwrap_or_else(|p| p.into_inner()) = building;
    }

    /// What every Enter answers from now on: by default it said nothing and nothing follows.
    pub fn set_opened(&self, opened: Result<Opened, String>) {
        *self.opened.lock().unwrap_or_else(|p| p.into_inner()) = Some(opened);
    }

    /// What an icon ask for `path` answers from now on; a path never set answers none.
    pub fn set_icon(&self, path: &str, answer: Result<Option<Vec<u8>>, String>) {
        self.icons
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(path.to_string(), answer);
    }

    /// What the brain holds in memory for the file at `path` from now on, which `held_icon`
    /// answers at once; `set_icon` still decides what the ask answers.
    pub fn set_held_icon(&self, path: &str, png: Vec<u8>) {
        self.held_icons
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(path.to_string(), png);
    }

    /// What the preview of the file at `path` answers from now on; a path never set shows
    /// nothing.
    pub fn set_preview(&self, path: &str, answer: Result<Option<Seen>, String>) {
        self.previews
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(path.to_string(), answer);
    }

    pub fn set_folder_listing(
        &self,
        path: &str,
        answer: Result<flashrail_core::folder_browse::FolderListing, String>,
    ) {
        self.folder_listings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                flashrail_core::folder_browse::normalize_display_path(path),
                answer,
            );
    }

    pub fn set_folder_summary(
        &self,
        path: &str,
        answer: Result<flashrail_core::folder_browse::FolderSummary, String>,
    ) {
        self.folder_summaries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                flashrail_core::folder_browse::normalize_display_path(path),
                answer,
            );
    }

    pub fn hold_folders(&self) {
        self.holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .folders = true;
    }

    fn record(&self, call: BrainCall) {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(call);
    }

    fn advance(&self) {
        *self.stamp.lock().unwrap_or_else(|p| p.into_inner()) += 1;
    }
}

impl Brain for FakeBrain {
    fn showing(&self) {
        self.record(BrainCall::Showing);
    }

    fn shown(&self, took_focus: bool) {
        self.record(BrainCall::Shown(took_focus));
    }

    fn painted(&self) {
        self.record(BrainCall::Painted);
    }

    fn dismissing(&self) {
        self.record(BrainCall::Dismissing);
        self.advance();
    }

    fn stays(&self, _stamped: u64) -> bool {
        false
    }

    fn blurred(&self, stamped: u64) -> bool {
        self.record(BrainCall::Blurred(stamped));
        let current = *self.stamp.lock().unwrap_or_else(|p| p.into_inner());
        let dismisses = *self.dismisses.lock().unwrap_or_else(|p| p.into_inner());
        if current != stamped || !dismisses {
            return false;
        }
        self.advance();
        true
    }

    fn stamp(&self) -> u64 {
        self.record(BrainCall::Stamp);
        *self.stamp.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn summon_on(&self) -> SummonOn {
        self.record(BrainCall::SummonOn);
        *self.summon_on.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn appearance(&self) -> (LauncherSize, Look) {
        self.record(BrainCall::Appearance);
        appearance_of(&self.appearance.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn system_settings(&self) -> flashrail_core::session::SystemSettings {
        *self.settings.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn window_failed(&self, why: &str) {
        self.record(BrainCall::WindowFailed(why.to_string()));
    }

    fn window_made(&self) {
        self.record(BrainCall::WindowMade);
    }

    fn placement(&self, failed: Option<&str>) {
        self.record(BrainCall::Placement(failed.map(str::to_string)));
    }

    fn ready(&self, _since_start: Duration) {
        self.record(BrainCall::Ready);
    }

    fn start(&self, then: Box<dyn FnOnce() + Send>) {
        self.record(BrainCall::Start);
        then();
    }

    fn shutdown(&self) {
        self.record(BrainCall::Shutdown);
    }

    fn search(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.record(BrainCall::Search(query));
        let answer: Result<Vec<Row>, String> = match self
            .failing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            Some(why) => Err(why),
            None => Ok(self.rows.lock().unwrap_or_else(|p| p.into_inner()).clone()),
        };
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .searches
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                answer
            });
        }
        Box::pin(std::future::ready(answer))
    }

    fn elsewhere(&self, query: String) -> Looking {
        self.record(BrainCall::Elsewhere(query));
        let found = self.found.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let tabs_late = self
            .late
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some();
        // The pages this brain finds are among the rest of what it found, but for those it was
        // told to answer apart.
        let apart = self.apart.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let pages = move || FoundPages { rows: apart };
        let pages_held = self.holding.lock().unwrap_or_else(|p| p.into_inner()).pages;
        let pages_wait = pages_held.then(|| self.held_ask());
        let files: Vec<Row> = found
            .as_ref()
            .map(|rows| {
                rows.iter()
                    .filter(|row| row.mode == "file")
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let all = found.map(|rows| FoundElsewhere { rows, tabs_late });
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .elsewhere
        {
            let (first, rest) = (self.held_ask(), self.held_ask());
            {
                let mut holding = self.holding.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(go) = holding.waits.iter().rev().nth(1).cloned() {
                    holding.file_waits.push(go);
                }
            }
            // The pages wait with the rest: let go, its channel's one message or its close ends
            // both waits.
            let pages_wait = rest.clone();
            return Looking {
                files: Box::pin(async move {
                    let _ = first.recv().await;
                    files
                }),
                all: Box::pin(async move {
                    let _ = rest.recv().await;
                    all
                }),
                pages: Box::pin(async move {
                    let _ = pages_wait.recv().await;
                    pages()
                }),
            };
        }
        Looking {
            files: Box::pin(std::future::ready(files)),
            all: Box::pin(std::future::ready(all)),
            pages: match pages_wait {
                Some(wait) => Box::pin(async move {
                    let _ = wait.recv().await;
                    pages()
                }),
                None => Box::pin(std::future::ready(pages())),
            },
        }
    }

    fn late_tabs(&self, query: String) -> Answer<Vec<Row>> {
        self.record(BrainCall::LateTabs(query));
        let late = self
            .late
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_default();
        Box::pin(std::future::ready(late))
    }

    fn refresh_files(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.record(BrainCall::RefreshFiles(query));
        let found = self.found.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let files = found.map(|rows| {
            rows.into_iter()
                .filter(|row| row.mode == "file")
                .collect()
        });
        Box::pin(std::future::ready(files))
    }

    fn offers(&self, typed: String) -> Answer<Vec<Row>> {
        self.record(BrainCall::Offers(typed));
        let offered = self
            .offered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(offered))
    }

    fn file_search_gap(&self) -> Answer<Option<Row>> {
        self.record(BrainCall::FileSearchGap);
        let gap = self.gap.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Box::pin(std::future::ready(gap))
    }

    fn update_progress(&self) -> flashrail_core::update::Progress {
        self.record(BrainCall::UpdateProgress);
        self.update
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn start_update(
        &self,
        press: flashrail_core::launcher::footer::UpdatePress,
    ) -> Answer<Result<(), String>> {
        self.record(BrainCall::StartUpdate(press));
        Box::pin(std::future::ready(Err("offline".to_string())))
    }

    fn open(&self, row: Row, query: String) -> Answer<Result<Opened, String>> {
        self.record(BrainCall::Open(row.id, query));
        let mut opened = self
            .opened
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or(Ok(Opened {
                message: String::new(),
                follow: Follow::Nothing,
            }));
        if let Ok(ref mut o) = opened {
            if let Follow::OpenExtension(ref mut ext_launch) = o.follow {
                if ext_launch.stored_fields.is_empty() {
                    ext_launch.stored_fields = self
                        .ext_stored_fields
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                }
            }
        }
        Box::pin(std::future::ready(opened))
    }

    fn keys(&self) -> Answer<KeyPrefs> {
        self.record(BrainCall::Keys);
        let navigation = flashrail_core::navigation::chords(&Default::default());
        Box::pin(std::future::ready(KeyPrefs {
            navigation,
            numeric: *self.numeric.lock().unwrap_or_else(|p| p.into_inner()),
            reset_on_summon: *self
                .reset_on_summon
                .lock()
                .unwrap_or_else(|p| p.into_inner()),
            emoji: *self.emoji.lock().unwrap_or_else(|p| p.into_inner()),
            page: Appearance::default().visible_rows as usize,
            ..KeyPrefs::default()
        }))
    }

    fn icon(&self, path: String) -> Answer<Result<Option<Vec<u8>>, String>> {
        self.record(BrainCall::Icon(path.clone()));
        let icon = self
            .icons
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&path)
            .cloned()
            .unwrap_or(Ok(None));
        if self.holding.lock().unwrap_or_else(|p| p.into_inner()).icons {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                icon
            });
        }
        Box::pin(std::future::ready(icon))
    }

    fn held_icon(&self, path: &str) -> Option<Vec<u8>> {
        self.held_icons
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(path)
            .cloned()
    }

    fn press_hotkey(&self, accelerator: String) {
        self.record(BrainCall::PressHotkey(accelerator));
    }

    fn open_settings(&self, section: Option<String>) {
        self.record(BrainCall::OpenSettings(section));
    }

    fn building(&self) -> Answer<bool> {
        self.record(BrainCall::Building);
        let building = *self.building.lock().unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(building))
    }

    fn launch(
        &self,
        id: String,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>> {
        self.record(BrainCall::Launch(id));
        let launched = self
            .launched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(launched))
    }

    fn launch_with(
        &self,
        extension: String,
        name: String,
        given: flashrail_core::actions::Given,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>> {
        self.record(BrainCall::LaunchWith(extension, name, given));
        let launched = self
            .launched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(launched))
    }

    fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>> {
        let widgets = self
            .installed_widgets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(widgets))
    }

    fn run_widget(&self, id: String, asked: bool) -> Answer<Result<String, String>> {
        self.record(BrainCall::RunWidget(id.clone()));
        if asked {
            self.record(BrainCall::RunWidgetAsked(id.clone()));
        }
        let mut runs = self.widget_runs.lock().unwrap_or_else(|p| p.into_inner());
        *runs += 1;
        Box::pin(std::future::ready(Ok(format!("widget-{runs}"))))
    }

    fn saved_cards(
        &self,
        ids: Vec<String>,
    ) -> Answer<Vec<(String, flashrail_core::widgets::saved::Saved)>> {
        let kept = self.saved_cards.lock().unwrap_or_else(|p| p.into_inner());
        let found = ids
            .into_iter()
            .filter_map(|id| kept.get(&id).cloned().map(|saved| (id, saved)))
            .collect();
        Box::pin(std::future::ready(found))
    }

    fn widget_answering(&self, session: String) {
        self.record(BrainCall::WidgetAnswering(session));
    }

    fn save_card(&self, id: String, saved: flashrail_core::widgets::saved::Saved) {
        self.saved_cards
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, saved);
    }

    fn quit(&self) {
        self.record(BrainCall::Quit);
    }

    fn notice(&self) -> Option<String> {
        self.record(BrainCall::Notice);
        self.notice.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn summon_checks(&self) {
        self.record(BrainCall::SummonChecks);
    }

    fn history(&self) -> Answer<Vec<String>> {
        self.record(BrainCall::History);
        let past = self.past.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Box::pin(std::future::ready(past))
    }

    fn ai_ready(&self) -> Answer<Result<flashrail_core::launcher::chip::Asker, String>> {
        self.record(BrainCall::AiReady);
        let asker = self.asker.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Box::pin(std::future::ready(asker))
    }

    fn complete_path(&self, typed: String) -> Answer<Option<String>> {
        self.record(BrainCall::CompletePath(typed));
        let finished = self
            .completion
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        match held.as_mut() {
            Some(waiting) => {
                let (go, wait) = async_channel::bounded(1);
                waiting.push(go);
                Box::pin(async move {
                    let _ = wait.recv().await;
                    finished
                })
            }
            None => Box::pin(std::future::ready(finished)),
        }
    }

    fn actions(&self, row: Row) -> Answer<Result<Vec<ActionInfo>, String>> {
        self.record(BrainCall::Actions(row.id));
        let answer = if let Some(err) = self
            .actions_error
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            Err(err)
        } else {
            Ok(self
                .actions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone())
        };
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .actions
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                answer
            });
        }
        Box::pin(std::future::ready(answer))
    }

    fn run_action(&self, id: String, row: Row) -> Answer<Result<(String, Option<u64>), String>> {
        self.record(BrainCall::RunAction(id, row.id));
        if let Some(err) = self.ran_error.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Box::pin(std::future::ready(Err(err)));
        }
        let ran = self.ran.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Box::pin(std::future::ready(Ok(ran)))
    }

    fn run_action_with_arg(
        &self,
        id: String,
        row: Row,
        argument: Option<String>,
    ) -> Answer<Result<(String, Option<u64>), String>> {
        self.record(BrainCall::RunActionWithArg(id, row.id, argument));
        if let Some(err) = self.ran_error.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Box::pin(std::future::ready(Err(err)));
        }
        let ran = self.ran.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Box::pin(std::future::ready(Ok(ran)))
    }

    fn undo(&self, id: u64) -> Answer<Result<String, String>> {
        self.record(BrainCall::Undo(id));
        Box::pin(std::future::ready(Ok("Put back".to_string())))
    }

    fn switches(&self, ids: Vec<String>) -> Answer<Result<Vec<Option<bool>>, String>> {
        self.record(BrainCall::Switches(ids.clone()));
        let on = *self.switched.lock().unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(Ok(ids
            .iter()
            .map(|_| Some(on))
            .collect())))
    }

    fn file_preview(&self, path: String) -> Answer<Result<Option<Seen>, String>> {
        self.record(BrainCall::FilePreview(path.clone()));
        let found = self
            .previews
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&path)
            .cloned()
            .unwrap_or(Ok(None));
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .previews
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                found
            });
        }
        Box::pin(std::future::ready(found))
    }

    fn forget_file_previews(&self) {
        self.record(BrainCall::ForgetFilePreviews);
    }

    fn favorites(&self) -> Answer<Vec<Row>> {
        self.record(BrainCall::Favorites);
        let favorites = self
            .favorites
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(favorites))
    }

    fn forwarded(&self, from_a_second_launch: bool, argv: Vec<String>) {
        self.record(BrainCall::Forwarded(from_a_second_launch, argv));
    }

    // A read of state, as the system settings are, and not recorded.
    fn question(&self) -> Option<flashrail_core::questions::FrontQuestion> {
        self.question
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn answer_question(&self, id: u64, answer: flashrail_core::questions::Answer) {
        self.record(BrainCall::AnswerQuestion(id, answer));
        let mut front = self.question.lock().unwrap_or_else(|p| p.into_inner());
        if front.as_ref().is_some_and(|front| front.id == id) {
            *front = None;
        }
    }

    fn settings_brain(&self) -> std::sync::Arc<dyn crate::ui::settings::brain::SettingsBrain> {
        self.settings_brain.clone()
    }

    fn open_ask(&self, intent: flashrail_core::commands::ai::AskOpen) {
        self.record(BrainCall::OpenAsk(intent));
    }

    fn emoji_tone(&self) -> Answer<flashrail_core::emoji::Tone> {
        let tone = *self.emoji_tone.lock().unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(tone))
    }

    fn emoji_search(
        &self,
        query: String,
    ) -> Answer<Result<Vec<flashrail_core::registry::SearchResult>, String>> {
        let tone = *self.emoji_tone.lock().unwrap_or_else(|p| p.into_inner());
        let records = flashrail_core::emoji::records(tone);
        let q = query.trim().to_ascii_lowercase();
        let results: Vec<flashrail_core::registry::SearchResult> = if q.is_empty() {
            records
                .into_iter()
                .map(flashrail_core::registry::SearchResult::from_record)
                .collect()
        } else {
            records
                .into_iter()
                .filter(|r| {
                    r.title.to_ascii_lowercase().contains(&q)
                        || r.extension_title.to_ascii_lowercase().contains(&q)
                        || r.keywords.iter().any(|k| k.to_ascii_lowercase().contains(&q))
                })
                .take(flashrail_core::registry::SEARCH_LIMIT)
                .map(flashrail_core::registry::SearchResult::from_record)
                .collect()
        };
        Box::pin(std::future::ready(Ok(results)))
    }

    fn emoji_recent(
        &self,
        tone: flashrail_core::emoji::Tone,
        limit: usize,
    ) -> Answer<Vec<flashrail_core::registry::CommandRecord>> {
        let ids = self
            .emoji_recent_ids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let records = flashrail_core::emoji::records(tone);
        let mut out = Vec::new();
        for id in ids.into_iter().take(limit) {
            if let Some(rec) = records.iter().find(|r| r.id == id) {
                out.push(rec.clone());
            }
        }
        Box::pin(std::future::ready(out))
    }

    fn emoji_pick(
        &self,
        id: String,
        glyph: String,
        _query: String,
        action: Option<flashrail_core::emoji::Primary>,
    ) -> Answer<Result<String, String>> {
        self.record(BrainCall::EmojiPick(id.clone(), glyph.clone(), action));
        {
            let mut recent = self
                .emoji_recent_ids
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            recent.retain(|existing| existing != &id);
            recent.insert(0, id);
        }
        let resolved = action.unwrap_or_else(|| *self.emoji.lock().unwrap_or_else(|p| p.into_inner()));
        let msg = match resolved {
            flashrail_core::emoji::Primary::Copy => format!("Copied {glyph}"),
            flashrail_core::emoji::Primary::Paste => format!("Pasted {glyph}"),
        };
        Box::pin(std::future::ready(Ok(msg)))
    }

    fn emoji_set_tone(&self, tone: flashrail_core::emoji::Tone) -> Answer<Result<(), String>> {
        self.record(BrainCall::EmojiSetTone(tone));
        *self.emoji_tone.lock().unwrap_or_else(|p| p.into_inner()) = tone;
        Box::pin(std::future::ready(Ok(())))
    }

    fn clipboard_search(
        &self,
        query: String,
        kind: Option<String>,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Entry>, String>> {
        self.record(BrainCall::ClipboardSearch(query.clone(), kind.clone()));
        let filter = kind
            .as_deref()
            .filter(|k| *k != "all")
            .map(flashrail_core::clipboard::kind::Kind::from_str);
        let needle = query.trim().to_ascii_lowercase();
        let entries = self
            .clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|e| filter.is_none_or(|k| e.kind == k))
            .filter(|e| {
                needle.is_empty()
                    || e.text.to_ascii_lowercase().contains(&needle)
                    || e.title
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&needle))
                    || e.app
                        .as_deref()
                        .is_some_and(|a| a.to_ascii_lowercase().contains(&needle))
            })
            .cloned()
            .collect();
        Box::pin(std::future::ready(Ok(entries)))
    }

    fn clipboard_entry(
        &self,
        id: i64,
    ) -> Answer<Result<Option<flashrail_core::clipboard::commands::RawDetail>, String>> {
        if let Some(detail) = self
            .clipboard_details
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id)
            .cloned()
        {
            return Box::pin(std::future::ready(Ok(Some(detail))));
        }
        let found = self
            .clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .map(|entry| flashrail_core::clipboard::commands::RawDetail {
                entry,
                image_png: None,
                app_icon_png: None,
            });
        Box::pin(std::future::ready(Ok(found)))
    }

    fn clipboard_paste(
        &self,
        id: i64,
        paste: bool,
        plain_text: bool,
    ) -> Answer<Result<(), String>> {
        self.record(BrainCall::ClipboardPaste(id, paste, plain_text));
        Box::pin(std::future::ready(Ok(())))
    }

    fn clipboard_pin(&self, id: i64, pinned: bool) -> Answer<Result<(), String>> {
        self.record(BrainCall::ClipboardPin(id, pinned));
        let mut entries = self
            .clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
            entry.pinned = pinned;
        }
        Box::pin(std::future::ready(Ok(())))
    }

    fn clipboard_delete(&self, id: i64) -> Answer<Result<(), String>> {
        self.record(BrainCall::ClipboardDelete(id));
        self.clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|e| e.id != id);
        self.clipboard_details
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        Box::pin(std::future::ready(Ok(())))
    }

    fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>> {
        self.record(BrainCall::ClipboardClear(everything));
        let mut entries = self
            .clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let before = entries.len();
        if everything {
            entries.clear();
        } else {
            entries.retain(|e| e.pinned);
        }
        Box::pin(std::future::ready(Ok(before - entries.len())))
    }

    fn clipboard_count(&self) -> Answer<Result<i64, String>> {
        let count = self
            .clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len() as i64;
        Box::pin(std::future::ready(Ok(count)))
    }

    fn clipboard_last_skipped(&self) -> Answer<Option<flashrail_core::clipboard::monitor::Skipped>> {
        let skipped = self
            .clipboard_skipped
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(skipped))
    }

    fn clipboard_dismiss_skipped(&self) {
        *self
            .clipboard_skipped
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn clipboard_keep_current(&self) -> Answer<Result<(), String>> {
        self.record(BrainCall::ClipboardKeepCurrent);
        *self
            .clipboard_skipped
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        Box::pin(std::future::ready(Ok(())))
    }

    fn clipboard_merge(&self, ids: Vec<i64>, separator: String) -> Answer<Result<String, String>> {
        self.record(BrainCall::ClipboardMerge(ids.clone()));
        let entries = self
            .clipboard_entries
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let parts: Vec<String> = ids
            .iter()
            .filter_map(|id| entries.iter().find(|e| e.id == *id).map(|e| e.text.clone()))
            .collect();
        if parts.is_empty() {
            Box::pin(std::future::ready(Err("nothing left to merge".to_string())))
        } else {
            Box::pin(std::future::ready(Ok(parts.join(&separator))))
        }
    }

    fn clipboard_collections(
        &self,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Collection>, String>> {
        let list = self
            .clipboard_collections
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(list)))
    }

    fn clipboard_create_collection(&self, name: String) -> Answer<Result<i64, String>> {
        let mut cols = self
            .clipboard_collections
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let id = cols.len() as i64 + 1;
        cols.push(flashrail_core::clipboard::store::Collection {
            id,
            name,
            created: 0,
            count: 0,
        });
        Box::pin(std::future::ready(Ok(id)))
    }

    fn clipboard_add_to_collection(
        &self,
        _collection: i64,
        ids: Vec<i64>,
    ) -> Answer<Result<usize, String>> {
        Box::pin(std::future::ready(Ok(ids.len())))
    }

    fn search_app_volume(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.record(BrainCall::SearchAppVolume(query.clone()));
        let needle = query.trim().to_ascii_lowercase();
        let rows: Vec<Row> = self
            .app_volume_rows
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|r| needle.is_empty() || r.title.to_ascii_lowercase().contains(&needle))
            .cloned()
            .collect();
        Box::pin(std::future::ready(Ok(rows)))
    }

    fn search_processes(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.record(BrainCall::SearchProcesses(query.clone()));
        let needle = query.trim().to_ascii_lowercase();
        let rows: Vec<Row> = self
            .process_rows
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|r| needle.is_empty() || r.title.to_ascii_lowercase().contains(&needle))
            .cloned()
            .collect();
        Box::pin(std::future::ready(Ok(rows)))
    }

    fn search_controls(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.record(BrainCall::SearchControls(query.clone()));
        let needle = query.trim().to_ascii_lowercase();
        let res = self
            .control_rows
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .map(|list| {
                list.into_iter()
                    .filter(|r| needle.is_empty() || r.title.to_ascii_lowercase().contains(&needle))
                    .collect()
            });
        Box::pin(std::future::ready(res))
    }

    fn workspace_window_count(&self) -> Answer<usize> {
        let n = *self
            .workspace_windows
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(n))
    }

    fn save_workspace(&self, name: String) -> Answer<Result<usize, String>> {
        self.record(BrainCall::SaveWorkspace(name.clone()));
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Box::pin(std::future::ready(Err("Give the workspace a name.".into())));
        }
        let n = *self
            .workspace_windows
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if n == 0 {
            Box::pin(std::future::ready(Err("Nothing is open to arrange.".into())))
        } else {
            Box::pin(std::future::ready(Ok(n)))
        }
    }

    fn widgets_prefs(&self) -> Answer<flashrail_core::preferences::Widgets> {
        let w = self
            .widgets_prefs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(w))
    }

    fn set_widget_pinned(
        &self,
        id: String,
        pinned: bool,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>> {
        self.record(BrainCall::SetWidgetPinned(id.clone(), pinned));
        let Some(card) = flashrail_core::widgets::row::built_in_of_pin(&id) else {
            return Box::pin(std::future::ready(Err("Flashrail doesn't know that widget.".into())));
        };
        let change = if pinned {
            flashrail_core::widgets::row::RowChange::Place(card.to_string())
        } else {
            flashrail_core::widgets::row::RowChange::Remove(card.to_string())
        };
        let mut w = self
            .widgets_prefs
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Ok(row) = change.apply(&w.row_or_pins()) {
            w.set_row(row);
        }
        Box::pin(std::future::ready(Ok(w.clone())))
    }

    fn change_card(
        &self,
        change: flashrail_core::widgets::row::RowChange,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>> {
        self.record(BrainCall::ChangeCard(change.clone()));
        let mut w = self
            .widgets_prefs
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let answer = change
            .apply(&w.row_or_pins())
            .map(|row| {
                w.set_row(row);
                w.clone()
            })
            .map_err(|why| why.sentence().to_string());
        Box::pin(std::future::ready(answer))
    }

    fn world_clock_readings(
        &self,
    ) -> Answer<Result<Vec<(String, Option<flashrail_core::zones::Reading>)>, String>> {
        self.record(BrainCall::WorldClockReadings);
        let list = self
            .world_clocks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(list)))
    }

    fn weather_now(&self) -> Answer<Result<flashrail_core::weather::Weather, String>> {
        self.record(BrainCall::WeatherNow);
        let res = self
            .weather
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(res))
    }

    fn media_now(&self) -> Answer<crate::ui::media::Read> {
        self.record(BrainCall::MediaNow);
        let read = self.media.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Box::pin(std::future::ready(read))
    }

    fn media_press(&self, press: flashrail_core::media::Press) -> Answer<Result<(), String>> {
        self.record(BrainCall::MediaPress(press));
        let answer = self
            .media_press
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(answer))
    }

    fn store_browse(
        &self,
        query: flashrail_core::store::Query,
        refresh: bool,
    ) -> Answer<Result<flashrail_core::store::Browse, String>> {
        self.record(BrainCall::StoreBrowse(query.text.clone(), refresh));
        let needle = query.text.trim().to_ascii_lowercase();
        let res = self
            .store_browse
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .map(|mut b| {
                b.rows.retain(|r| {
                    if !needle.is_empty()
                        && !r.title.to_ascii_lowercase().contains(&needle)
                        && !r.description.to_ascii_lowercase().contains(&needle)
                        && !r.name.to_ascii_lowercase().contains(&needle)
                    {
                        return false;
                    }
                    if let Some(cat) = &query.category {
                        if !r.categories.iter().any(|c| c.eq_ignore_ascii_case(cat)) {
                            return false;
                        }
                    }
                    if query.installed_only && r.installed.is_none() {
                        return false;
                    }
                    if query.updates_only
                        && !r.installed.as_ref().is_some_and(|i| i.outdated)
                    {
                        return false;
                    }
                    true
                });
                b.matched = b.rows.len();
                b
            });
        Box::pin(std::future::ready(res))
    }

    fn store_gallery(&self, _name: String) -> Answer<Result<Vec<String>, String>> {
        let g = self
            .store_gallery
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(g)))
    }

    fn store_prepare(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Preparation, String>> {
        self.record(BrainCall::StorePrepare(name.clone()));
        let prep = self
            .store_preparation
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        match prep {
            Some(p) => Box::pin(std::future::ready(Ok(p))),
            None => Box::pin(std::future::ready(Err(format!("No fake preparation for {name}")))),
        }
    }

    fn store_install(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Done, String>> {
        self.record(BrainCall::StoreInstall(name.clone()));
        Box::pin(std::future::ready(Ok(
            flashrail_core::store::install::Done {
                installed: flashrail_core::extension_install::Installed {
                    extension: name.clone(),
                    title: name,
                    commands: vec!["Run".into()],
                    refused: Vec::new(),
                    widgets: Vec::new(),
                },
                revision: "abc1234".into(),
                capabilities: Vec::new(),
                granted_beyond_listed: Vec::new(),
            },
        )))
    }

    fn store_discard(&self) -> Answer<Result<(), String>> {
        self.record(BrainCall::StoreDiscard);
        Box::pin(std::future::ready(Ok(())))
    }

    fn store_ready(&self) -> Answer<Result<bool, String>> {
        let ready = *self.store_ready.lock().unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(Ok(ready)))
    }

    fn store_windows_only(&self) -> Answer<bool> {
        let only = *self
            .store_windows_only
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(only))
    }

    fn search_windows(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.record(BrainCall::SearchWindows(query.clone()));
        let needle = query.trim().to_ascii_lowercase();
        let rows = self
            .switcher_windows
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|r| {
                needle.is_empty()
                    || r.title.to_ascii_lowercase().contains(&needle)
                    || r.subtitle.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        Box::pin(std::future::ready(Ok(rows)))
    }

    fn window_preview_raw(&self, id: String) -> Answer<Result<Option<Vec<u8>>, String>> {
        self.record(BrainCall::WindowPreview(id.clone()));
        let bytes = self
            .window_previews
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id)
            .cloned();
        Box::pin(std::future::ready(Ok(bytes)))
    }

    fn forget_window_previews(&self) {
        self.record(BrainCall::ForgetWindowPreviews);
    }

    fn welcome(
        &self,
        again: bool,
    ) -> Answer<Result<Option<flashrail_core::welcome::Welcome>, String>> {
        self.record(BrainCall::Welcome(again));
        let data = self
            .welcome_data
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(data)))
    }

    fn key_sheet(&self) -> Answer<Result<Vec<flashrail_core::keysheet::KeySection>, String>> {
        self.record(BrainCall::KeySheet);
        let sections = self
            .key_sheet_data
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(sections)))
    }

    fn activate_handler(
        &self,
        session: String,
        handler: String,
        args: Option<serde_json::Value>,
    ) -> Answer<Result<serde_json::Value, String>> {
        self.record(BrainCall::ActivateHandler(session, handler, args));
        Box::pin(std::future::ready(Ok(serde_json::Value::Null)))
    }

    fn perform_builtin(
        &self,
        session: String,
        tag: String,
        props: serde_json::Value,
    ) -> Answer<Result<String, String>> {
        self.record(BrainCall::PerformBuiltin(session, tag.clone(), props));
        if let Some(res) = self
            .ext_builtin_result
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            return Box::pin(std::future::ready(res));
        }
        let msg = match tag.as_str() {
            "Action.CopyToClipboard" => "Copied",
            "Action.Paste" => "Pasted",
            "Action.ShowInFinder" => "Revealed",
            "Action.Trash" => "Moved to Recycle Bin",
            _ => "Opened",
        };
        Box::pin(std::future::ready(Ok(msg.to_string())))
    }

    fn unload_extension(&self, session: String) -> Answer<Result<bool, String>> {
        self.record(BrainCall::UnloadExtension(session));
        Box::pin(std::future::ready(Ok(true)))
    }

    fn extension_asset_raw(
        &self,
        session: String,
        name: String,
    ) -> Answer<Result<Option<(Vec<u8>, String)>, String>> {
        self.record(BrainCall::ExtensionAsset(session, name.clone()));
        let got = self
            .ext_assets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&name)
            .cloned();
        Box::pin(std::future::ready(Ok(got)))
    }

    fn pick_files(
        &self,
        session: String,
        directories: bool,
        multiple: bool,
    ) -> Answer<Result<Vec<String>, String>> {
        self.record(BrainCall::PickFiles(session, directories, multiple));
        if let Some(rx) = self
            .ext_pick_gate
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            return Box::pin(async move {
                rx.recv()
                    .await
                    .unwrap_or_else(|_| Err("picker cancelled".to_string()))
            });
        }
        let picked = self
            .ext_picked_files
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(picked)))
    }

    fn remember_extension_field(
        &self,
        extension: String,
        command: String,
        id: String,
        value: serde_json::Value,
    ) {
        self.record(BrainCall::RememberExtensionField(
            extension,
            command,
            id.clone(),
            value.clone(),
        ));
        self.ext_stored_fields
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, value);
    }

    fn ai_outstanding(&self) -> Option<flashrail_core::ai::approval::Asking> {
        self.ai_asking
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn ai_decide(&self, id: String, allowed: bool) {
        self.record(BrainCall::AiDecide(id, allowed));
        *self.ai_asking.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn open_quicklink(&self, id: String, query: String) -> Answer<Result<String, String>> {
        self.record(BrainCall::OpenQuicklink(id, query));
        let res = self
            .quicklink_result
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(res))
    }

    fn paste_snippet_filled(
        &self,
        id: String,
        values: BTreeMap<String, String>,
    ) -> Answer<Result<String, String>> {
        self.record(BrainCall::PasteSnippetFilled(id, values));
        let res = self
            .snippet_result
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(res))
    }

    fn run_script(&self, path: String, args: Vec<String>) -> Answer<Result<String, String>> {
        self.record(BrainCall::RunScript(path, args));
        let res = self
            .script_job_result
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .run_script
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                res
            });
        }
        Box::pin(std::future::ready(res))
    }

    fn cancel_script(&self, job: String) -> bool {
        self.record(BrainCall::CancelScript(job));
        true
    }

    fn search_destinations(&self, query: String, source: String) -> Answer<Result<Vec<Row>, String>> {
        self.record(BrainCall::SearchDestinations(query.clone(), source));
        let res = self
            .destinations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .map(|rows| {
                let q = query.trim().to_ascii_lowercase();
                if q.is_empty() {
                    rows
                } else {
                    rows.into_iter()
                        .filter(|r| {
                            r.title.to_ascii_lowercase().contains(&q)
                                || r.target.to_ascii_lowercase().contains(&q)
                        })
                        .collect()
                }
            });
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .destinations
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                res
            });
        }
        Box::pin(std::future::ready(res))
    }

    fn window_layouts(&self) -> Answer<Vec<flashrail_core::layouts::Layout>> {
        self.record(BrainCall::WindowLayouts);
        let list = self.layouts.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .layouts
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                list
            });
        }
        Box::pin(std::future::ready(list))
    }

    fn copy_text(&self, text: String) -> Answer<Result<(), String>> {
        self.record(BrainCall::CopyText(text));
        Box::pin(std::future::ready(Ok(())))
    }

    fn extension_remote_image(&self, url: String) -> Answer<Result<Option<(Vec<u8>, String)>, String>> {
        self.record(BrainCall::ExtensionRemoteImage(url.clone()));
        let found = self
            .ext_remote_images
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&url)
            .cloned();
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remote_images
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                Ok(found)
            });
        }
        Box::pin(std::future::ready(Ok(found)))
    }

    fn open_url(&self, url: String) -> Answer<Result<(), String>> {
        self.record(BrainCall::OpenUrl(url));
        Box::pin(std::future::ready(Ok(())))
    }

    fn list_folder(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderListing, String>> {
        let key = flashrail_core::folder_browse::normalize_display_path(&path);
        self.record(BrainCall::ListFolder(key.clone()));
        let found = self
            .folder_listings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .cloned()
            .unwrap_or_else(|| Err(format!("Folder not found: {key}")));
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .folders
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                found
            });
        }
        Box::pin(std::future::ready(found))
    }

    fn folder_summary(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderSummary, String>> {
        let key = flashrail_core::folder_browse::normalize_display_path(&path);
        self.record(BrainCall::FolderSummary(key.clone()));
        let found = self
            .folder_summaries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .cloned()
            .unwrap_or_else(|| {
                Ok(flashrail_core::folder_browse::FolderSummary {
                    path: key,
                    item_count: 0,
                    folder_count: 0,
                    file_count: 0,
                    hidden_count: 0,
                    truncated: false,
                    sample_names: Vec::new(),
                    hidden_sample_names: Vec::new(),
                })
            });
        if self
            .holding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .previews
        {
            let wait = self.held_ask();
            return Box::pin(async move {
                let _ = wait.recv().await;
                found
            });
        }
        Box::pin(std::future::ready(found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A forwarded `--memory` asks for the readout wherever it sits after the program's name, and
    /// a plain launch or the program's own name does not.
    #[test]
    fn a_forwarded_memory_flag_asks_for_the_readout() {
        let argv = |all: &[&str]| -> Vec<String> { all.iter().map(|a| a.to_string()).collect() };
        assert!(asks_for_memory(&argv(&["flashrail.exe", "--memory"])));
        assert!(asks_for_memory(&argv(&[
            "flashrail.exe",
            "--restarted",
            "--memory"
        ])));
        assert!(!asks_for_memory(&argv(&["flashrail.exe"])));
        assert!(!asks_for_memory(&argv(&[
            "flashrail.exe",
            "flashrail://open"
        ])));
        assert!(
            !asks_for_memory(&argv(&["--memory"])),
            "the program's own name is not a flag"
        );
    }

    /// A test instance asks only the endpoints its case names, and nothing with none named; an
    /// installed or development Flashrail asks the real ones.
    #[test]
    fn a_test_instance_asks_only_what_its_case_serves() {
        let none = |_: &str| None;
        assert_eq!(summon_endpoints(false, &none), SummonEndpoints::Real);
        assert_eq!(
            summon_endpoints(true, &none),
            SummonEndpoints::Test {
                update: None,
                store: None
            },
            "a test instance with nothing named reaches the network"
        );
        let served = |name: &str| match name {
            "FLASHRAIL_UPDATE_ENDPOINT" => Some("http://127.0.0.1:9/releases".to_string()),
            "FLASHRAIL_STORE_INDEX" => Some("http://127.0.0.1:9/index".to_string()),
            "FLASHRAIL_STORE_LISTINGS" => Some("http://127.0.0.1:9/listings".to_string()),
            _ => None,
        };
        assert_eq!(
            summon_endpoints(true, &served),
            SummonEndpoints::Test {
                update: Some("http://127.0.0.1:9/releases".to_string()),
                store: Some((
                    "http://127.0.0.1:9/index".to_string(),
                    "http://127.0.0.1:9/listings".to_string()
                )),
            }
        );
    }
}
