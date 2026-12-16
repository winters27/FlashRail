//! Every file Flashrail keeps in its data folder, written by Flashrail's own writers into a folder given.
//!
//! The capture `probe_persisted_shapes` ran once on v0.4.8 to make the
//! goldens in `tests/fixtures/persisted_shapes/`, and the comparison the core
//! tests run on every build to show the writers still produce those shapes,
//! so an installed v0.4.8 can still read a data folder this build wrote. One
//! module, included by both binaries, so the two can never capture differently.
//!
//! Nothing here starts Flashrail or reads its real profile. Every writer is handed
//! a path inside a fresh temporary folder. `inventory.txt`, written beside the
//! others, says which writer produced each one and which writers were left
//! out and why.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// Every input that could carry a clock, fixed so a second run writes the same bytes.
const NOW: i64 = 1_700_000_000;
const TODAY: &str = "2023-11-14";

/// What each golden is and where it came from. Written as `inventory.txt`.
const INVENTORY: &str = "\
# Goldens, captured from v0.4.8 (5b7f6fa) by tests/probes/probe_persisted_shapes.rs.
# file | written by | how it was produced
preferences.json | preferences.rs:1428 Preferences::save | real writer, Preferences::default()
quicklinks.json | quicklinks/store.rs:109 save | real writer
snippets.json | snippets/store.rs:122 save | real writer; file name from snippets/store.rs:87-91
workspaces.json | profiles_store.rs:42 save | real writer; file name from profiles_store.rs:14-18
sums.json | sums.rs:76 Sums::remember | real writer
ai-usage.json | ai/ledger.rs:212 Ledger::write_to | real writer
conversations.json | ai/chat.rs:813 Chat::write_to | real writer
extension-preferences.json | exthost/preferences.rs:146 save | real writer
frecency.json | registry.rs:2577 Frecency::save | real writer
index-cache.json | registry.rs:413 save_cache | real writer
notes.json | notes.rs:384, needs an AppHandle | json_store::save_atomic with notes.rs:217-223's schema copied
extension-grants.json | exthost/grants.rs:133, needs an AppHandle | json_store::save_atomic with exthost/grants.rs:53-59's schema copied
icons.json | icons.rs:177 Icons::save | real writer; icon data and file stamp masked
whisper-engine.upstream.json | dictation/engine_update.rs:101 save | real writer
whisper-engine.active | dictation/engine.rs:480 set_active_in | real writer
store.updates.json | store/updates.rs:147 save | real writer
extensions.origin.json | store/mod.rs:561 write_origin_into | real writer
extensions.index.json | extension_install.rs:1202-1205 and store/install.rs:1110, inside an install | the writer's serializer call copied
store.catalog.json | store/catalog.rs:437 write_cache | real writer, no listings (Listing's shape is store/catalog.rs's source)
mcp.json | ai/mcp/mod.rs:168 write_config | real writer, fixed bridge path, port and token
dictation-history.jsonl | dictation/history.rs:118 record, needs an AppHandle | the line serializer at dictation/history.rs:128-129 copied
file-index.bin.json | catalog.rs:1537 Catalog::save | real writer, decoded; write times dropped, the root shown as <root>
clipboard.db.txt | clipboard/store.rs:155 Store::open | real opener; user_version, journal_mode, sqlite_master
extension-storage.db.txt | exthost/storage.rs:34 Storage::open | real opener; user_version, journal_mode, sqlite_master
export.flashrail-settings.json | preferences_transfer.rs:276 to_json | real writer, Preferences::default()
export.quicklinks.json | quicklinks/transfer.rs:232 to_json | real writer
export.snippets.json | snippets/transfer.rs:246 to_json | real writer
# Not captured, with the reason:
flashrail.log, flashrail.previous.log, the crash log | log.rs | lines of text, not a stored shape
ask/, the AI CLI's working folder | ai/claude_code.rs:516 | an empty folder
reports and exports written where the person chose | commands/diagnostics.rs:183, commands/settings.rs:1592, commands/system.rs:1022, quicklinks/commands.rs:164, snippets/commands.rs:100 | a report, or the to_json bytes captured above
files the person acts on | files_ops.rs, images.rs:153, tts/mod.rs:171, tts/piper.rs:265 | the person's files, not Flashrail's
downloads and unpacked packages | dictation/fetch.rs, dictation/engine.rs:214-372, store/packages.rs:522, store/source.rs:441, extension_install.rs:1135 | someone else's bytes
copies of browser history | browsers.rs:417 | a copy of another program's database
the dictation engine's log | dictation/engine.rs:266 | a child process's output
ai-keys.json | ai/catalog/facts.rs Facts::save | new after v0.4.8
";

/// Where the goldens are committed.
pub fn goldens() -> PathBuf {
    flashrail_core::paths::workspace_root()
        .join("crates")
        .join("flashrail-core")
        .join("tests")
        .join("fixtures")
        .join("persisted_shapes")
}

/// The default settings' export, naming v0.4.8 as the app that wrote it: the one field that
/// follows the version, so the rest is compared byte for byte at every release.
pub fn settings_export() -> String {
    let written =
        flashrail_core::preferences_transfer::to_json(&flashrail_core::preferences::Preferences::default())
            .expect("a settings export");
    let app = |version: &str| format!("\"app\": \"{version}\"");
    let ours = app(env!("CARGO_PKG_VERSION"));
    assert_eq!(written.matches(&ours).count(), 1, "the export names the version that wrote it");
    written.replace(&ours, &app("0.4.8"))
}

/// Copies one written file into `into` under `name`, byte for byte.
fn keep_in(into: &Path, from: &Path, name: &str) {
    let bytes = std::fs::read(from)
        .unwrap_or_else(|err| panic!("{} was not written: {err}", from.display()));
    std::fs::write(into.join(name), bytes).expect("a shape is written");
}

/// Writes a shape the capture produced itself (a decoded or described file).
fn keep_text_in(into: &Path, name: &str, text: &str) {
    std::fs::write(into.join(name), text.as_bytes()).expect("a shape is written");
}

/// The top level of Flashrail's real data folder: names, sizes and write times.
///
/// The probe compares it before and after; the core binary, which includes
/// this module too, does not, because a running Flashrail writes there.
#[allow(dead_code)]
pub fn real_profile() -> Vec<(String, u64, Option<std::time::SystemTime>)> {
    let Some(appdata) = std::env::var_os("APPDATA") else {
        return Vec::new();
    };
    let Ok(read) = std::fs::read_dir(PathBuf::from(appdata).join("app.winters.flashrail")) else {
        return Vec::new();
    };

    let mut out: Vec<(String, u64, Option<std::time::SystemTime>)> = read
        .flatten()
        .map(|entry| {
            let meta = entry.metadata().ok();
            (
                entry.file_name().to_string_lossy().into_owned(),
                meta.as_ref().map(|meta| meta.len()).unwrap_or(0),
                meta.and_then(|meta| meta.modified().ok()),
            )
        })
        .collect();
    out.sort();
    out
}

/// Reads the little-endian layout `catalog.rs:1537-1590` writes.
struct Reader<'a> {
    raw: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> &[u8] {
        assert!(self.at + n <= self.raw.len(), "file-index.bin ends early at byte {}", self.at);
        let piece = &self.raw[self.at..self.at + n];
        self.at += n;
        piece
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.bytes(4).try_into().expect("four bytes"))
    }

    fn text(&mut self) -> String {
        let len = self.u32() as usize;
        String::from_utf8(self.bytes(len).to_vec()).expect("UTF-8 text")
    }
}

/// `file-index.bin`, decoded: the magic, the roots and each slot, without write times.
fn describe_index(path: &Path, root: &Path) -> String {
    let raw = std::fs::read(path).expect("file-index.bin was written");
    let root_text = root.to_string_lossy().into_owned();
    let mut reader = Reader { raw: &raw, at: 0 };

    let magic = String::from_utf8_lossy(reader.bytes(8)).into_owned();

    let roots: Vec<String> = (0..reader.u32())
        .map(|_| reader.text().replace(&root_text, "<root>"))
        .collect();

    let text = reader.text();

    // Each slot: where its own text starts, its length and where its name starts in it, the
    // folder's slot it is written after (none: its text is the whole path), size, write time,
    // and its flags (is a folder, is alive).
    let mut paths: Vec<String> = Vec::new();
    let mut slots: Vec<(String, Value)> = (0..reader.u32())
        .map(|_| {
            let at = reader.u32() as usize;
            let lengths = reader.u32() as usize;
            let (len, name_from) = (lengths & 0xffff, lengths >> 16);
            let parent = reader.u32();
            let kib = reader.u32();
            let _modified = reader.u32();
            let is_dir = reader.u32() & 1;
            let end = at + len;
            let outside = |from: usize| -> ! {
                panic!(
                    "file-index.bin slot offsets {from}..{end} are outside its text of {} bytes: the layout changed",
                    text.len()
                )
            };
            let own = text.get(at..end).unwrap_or_else(|| outside(at));
            let name = text
                .get(at + name_from..end)
                .unwrap_or_else(|| outside(at + name_from))
                .to_string();
            let full = match parent {
                u32::MAX => own.to_string(),
                parent => format!("{}\\{own}", paths[parent as usize]),
            };
            paths.push(full.clone());
            let path = full.replace(&root_text, "<root>");
            (
                path.clone(),
                json!({ "path": path, "name": name, "kib": kib, "isDir": is_dir }),
            )
        })
        .collect();

    assert_eq!(reader.at, raw.len(), "file-index.bin holds bytes after its last slot");

    slots.sort_by(|a, b| a.0.cmp(&b.0));
    let slots: Vec<Value> = slots.into_iter().map(|(_, slot)| slot).collect();

    let described = json!({ "magic": magic, "roots": roots, "slots": slots });
    format!("{}\n", serde_json::to_string_pretty(&described).expect("the description serialises"))
}

/// A database's version, journal mode and schema, one `sqlite_master` row a line.
fn describe_database(path: &Path) -> String {
    let db = rusqlite::Connection::open(path).expect("the database opens");
    let version: u32 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("user_version");
    let journal: String = db
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("journal_mode");

    let mut out = format!("user_version={version}\njournal_mode={journal}\n");

    let mut statement = db
        .prepare("SELECT type, name, tbl_name, COALESCE(sql, '') FROM sqlite_master ORDER BY type, name")
        .expect("sqlite_master is readable");
    let rows = statement
        .query_map([], |row| {
            Ok(format!(
                "{}|{}|{}|{}",
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?
            ))
        })
        .expect("rows");

    for row in rows {
        out.push_str(&row.expect("a row"));
        out.push('\n');
    }

    out
}

/// Writes every shape into `into`, which must be empty or absent.
pub fn capture(into: &Path) {
    use flashrail_core::json_store::{save_atomic, Layout, Schema, Shape, Unreadable};
    use flashrail_core::preferences::Preferences;

    let keep = |from: &Path, name: &str| keep_in(into, from, name);
    let keep_text = |name: &str, text: &str| keep_text_in(into, name, text);

    let temp = tempfile::tempdir().expect("a temporary folder");
    assert!(
        temp.path().starts_with(std::env::temp_dir()),
        "the capture writes only under the OS temporary folder, not {}",
        temp.path().display()
    );
    let data = temp.path().join("data");
    std::fs::create_dir_all(&data).expect("the data folder");

    std::fs::create_dir_all(into).expect("the shapes folder");

    // ------------------------------------------------ JSON stores, real writers

    let preferences_at = flashrail_core::preferences::path(&data);
    Preferences::default()
        .save(&preferences_at)
        .expect("preferences are saved");
    keep(&preferences_at, "preferences.json");

    let link = flashrail_core::quicklinks::store::Quicklink {
        id: "quicklink-1".into(),
        name: "Search the docs".into(),
        link: "https://example.com/search?q={query}".into(),
        keyword: "docs".into(),
        tags: vec!["work".into()],
        uses: 3,
        created: NOW,
        ..Default::default()
    };
    let quicklinks_at = flashrail_core::quicklinks::store::path(&data);
    flashrail_core::quicklinks::store::save(&quicklinks_at, &[link.clone()]).expect("quicklinks are saved");
    keep(&quicklinks_at, "quicklinks.json");

    let snippet = flashrail_core::snippets::store::Snippet {
        id: "snippet-1".into(),
        name: "Sign off".into(),
        keyword: ";sig".into(),
        content: "Best regards".into(),
        uses: 2,
        created: NOW,
        collection: "Mail".into(),
        tags: vec!["mail".into()],
        only_in: vec!["outlook".into()],
        ..Default::default()
    };
    let snippets_at = data.join("snippets.json");
    flashrail_core::snippets::store::save(&snippets_at, &[snippet.clone()]).expect("snippets are saved");
    keep(&snippets_at, "snippets.json");

    let workspace = flashrail_core::profiles::Profile {
        name: "Desk".into(),
        windows: vec![flashrail_core::profiles::Placed {
            app: "Code".into(),
            title: "flashrail".into(),
            rect: flashrail_core::windowing::Rect::new(0, 0, 960, 1040),
            work: flashrail_core::windowing::Rect::new(0, 0, 1920, 1040),
            maximized: false,
            path: "C:\\Program Files\\Microsoft VS Code\\Code.exe".into(),
            slot: None,
            display: None,
        }],
    };
    let workspaces_at = data.join("workspaces.json");
    flashrail_core::profiles_store::save(&workspaces_at, &[workspace]).expect("workspaces are saved");
    keep(&workspaces_at, "workspaces.json");

    let sums_at = flashrail_core::sums::path(&data);
    flashrail_core::sums::Sums::default()
        .remember(&sums_at, "2+2", "4", NOW)
        .expect("a sum is remembered");
    keep(&sums_at, "sums.json");

    let ledger = flashrail_core::ai::ledger::Ledger::new();
    ledger.load(&data);
    let finished = flashrail_core::ai::chat::Finished {
        model: "model-a".into(),
        usage: Some(flashrail_core::ai::openai::Usage { input: 120, output: 40 }),
        duration_ms: 1500,
        generating_ms: 900,
        cost: Some(0.0125),
        ..Default::default()
    };
    ledger.record("anthropic", "model-a", &finished, NOW, TODAY);
    ledger.write_to(&data).expect("the AI ledger is written");
    keep(&data.join("ai-usage.json"), "ai-usage.json");

    let chat = flashrail_core::ai::chat::Chat::new();
    chat.load(&data);
    chat.begin("What changed in the last release?", NOW);
    chat.write_to(&data).expect("conversations are written");
    keep(&data.join("conversations.json"), "conversations.json");

    let mut scope = Map::new();
    scope.insert("units".into(), json!("metric"));
    let values = flashrail_core::exthost::preferences::Values(BTreeMap::from([(
        flashrail_core::exthost::preferences::extension_scope("weather"),
        scope,
    )]));
    flashrail_core::exthost::preferences::save(&data, &values).expect("extension preferences are saved");
    keep(
        &flashrail_core::exthost::preferences::path(&data),
        "extension-preferences.json",
    );

    let mut frecency = flashrail_core::registry::Frecency::default();
    frecency.record("app:notepad", NOW);
    frecency.record_query("note", "app:notepad", NOW);
    frecency.remember("note");
    let frecency_at = flashrail_core::registry::frecency_path(&data);
    frecency.save(&frecency_at).expect("the ranking history is saved");
    keep(&frecency_at, "frecency.json");

    let record: flashrail_core::registry::CommandRecord = serde_json::from_value(json!({
        "id": "uuid-generator:viewHistory",
        "extension": "uuid-generator",
        "extensionTitle": "UUID Generator",
        "command": "viewHistory",
        "title": "View History",
        "mode": "view",
        "entrypoint": "C:\\extensions\\uuid-generator\\viewHistory.js"
    }))
    .expect("a command record from its required fields");
    let cache_at = flashrail_core::registry::cache_path(&data);
    flashrail_core::registry::save_cache(&cache_at, &[record.clone()]).expect("the index cache is saved");
    keep(&cache_at, "index-cache.json");

    // ------------------- JSON stores whose writer needs an AppHandle: schema copied

    // notes.rs:217-223, private there, copied value for value.
    let notes_schema = Schema {
        version: 1,
        shape: Shape::Around,
        layout: Layout::Readable,
        unreadable: Unreadable::KeepAside,
        what: "notes",
    };
    let note = flashrail_core::notes::Note {
        id: "note-1".into(),
        text: "Groceries\nmilk, eggs".into(),
        created: NOW,
        updated: NOW,
    };
    let notes_at = flashrail_core::notes::path(&data);
    save_atomic(&notes_at, &vec![note], &notes_schema).expect("notes are saved");
    keep(&notes_at, "notes.json");

    // exthost/grants.rs:53-59, private there, copied value for value; the file
    // name is exthost/grants.rs:39.
    let grants_schema = Schema {
        version: 1,
        shape: Shape::Around,
        layout: Layout::Readable,
        unreadable: Unreadable::KeepAside,
        what: "extension grants",
    };
    let granting: BTreeMap<String, Vec<flashrail_core::action::Capability>> = BTreeMap::from([(
        "raycast/clipboard-history".to_string(),
        vec![
            flashrail_core::action::Capability::ClipboardRead,
            flashrail_core::action::Capability::ClipboardWrite,
        ],
    )]);
    let grants_at = data.join("extension-grants.json");
    save_atomic(&grants_at, &granting, &grants_schema).expect("grants are saved");
    keep(&grants_at, "extension-grants.json");

    // ------------------------------------------------ plain files, real writers

    let icons_at = data.join("icons.json");
    let icons = flashrail_core::icons::Icons::new(Some(icons_at.clone()));
    let _ = icons.data_uri("C:\\Windows\\explorer.exe");
    icons.save();
    let icons_text = std::fs::read_to_string(&icons_at).expect("icons.json was written");
    let mut saved: Value = serde_json::from_str(&icons_text).expect("icons.json is JSON");
    let entries = saved.as_array_mut().expect("icons.json is a list");
    assert_eq!(entries.len(), 1, "one icon was extracted and saved");
    for one in entries.iter_mut() {
        if one["icon"]
            .as_str()
            .is_some_and(|icon| icon.starts_with("data:image/"))
        {
            one["icon"] = json!("<data-uri>");
        }
        one["stamped"] = json!(0);
    }
    keep_text(
        "icons.json",
        &serde_json::to_string(&saved).expect("icons.json serialises"),
    );

    let engines = data.join("whisper-engine");
    // FORMAT is dictation/engine_update.rs:49.
    let engine_known = flashrail_core::dictation::engine_update::Known {
        format: 1,
        checked_at: NOW,
        latest: None,
        rejected: None,
        error: Some("offline".into()),
    };
    flashrail_core::dictation::engine_update::save(&engines, &engine_known)
        .expect("the engine check is saved");
    keep(&engines.join("upstream.json"), "whisper-engine.upstream.json");
    flashrail_core::dictation::engine::set_active_in(&engines, "b6000").expect("the active build is written");
    keep(&engines.join("active"), "whisper-engine.active");

    // FORMAT is store/updates.rs:79.
    let updates = flashrail_core::store::updates::Known {
        format: 1,
        checked_at: NOW,
        behind: vec![flashrail_core::store::updates::Behind {
            extension: "uuid-generator".into(),
            listing: "uuid-generator".into(),
            author: "someone".into(),
            folder: "extensions/uuid-generator".into(),
            title: "UUID Generator".into(),
            from: "aaaa111".into(),
            to: "bbbb222".into(),
        }],
    };
    flashrail_core::store::updates::save(&data, &updates).expect("the update check is saved");
    keep(
        &flashrail_core::store::updates::cache_path(&data),
        "store.updates.json",
    );

    let home = flashrail_core::store::extensions_home(&data);
    let origin = flashrail_core::store::Origin {
        source: "store".into(),
        revision: "aaaa111".into(),
        path: "extensions/uuid-generator".into(),
        listing: "uuid-generator".into(),
        author: "someone".into(),
        capabilities: vec!["clipboardWrite".into()],
        api: 1,
        installed_at: NOW,
    };
    let installed = home.join("uuid-generator");
    flashrail_core::store::write_origin_into(&installed, &origin).expect("the origin is written");
    keep(
        &installed.join(flashrail_core::store::ORIGIN_FILE),
        "extensions.origin.json",
    );

    // FORMAT is store/catalog.rs:86.
    let catalog_at = flashrail_core::store::catalog::cache_path(&data);
    flashrail_core::store::catalog::write_cache(
        &catalog_at,
        &flashrail_core::store::catalog::Catalog {
            format: 3,
            fetched_at: NOW,
            listings: Vec::new(),
        },
    );
    keep(&catalog_at, "store.catalog.json");

    let config = flashrail_core::ai::mcp::write_config(
        &data,
        Path::new("C:\\Sill\\flashrail-mcp-bridge.exe"),
        47123,
        "token-for-the-probe",
    )
    .expect("the MCP config is written");
    keep(&data.join("mcp.json"), "mcp.json");
    drop(config);

    // ------------------- plain files written inside a bigger operation: call copied

    // extension_install.rs:1202-1205 (and store/install.rs:1110 on removal).
    let index_at = flashrail_core::store::index_file(&home);
    let written = serde_json::to_string_pretty(&vec![record.clone()]).expect("the index serialises");
    std::fs::write(&index_at, format!("{written}\n")).expect("the extension index is written");
    keep(&index_at, "extensions.index.json");

    // dictation/history.rs:128-129; `record` needs an AppHandle.
    let entry = flashrail_core::dictation::history::Entry {
        at: NOW,
        text: "send the report on friday".into(),
        words: 5,
        spoken_ms: 2100,
        transcribe_ms: 340,
        provider: "parakeet".into(),
        model: "parakeet-tdt-0.6b-v3".into(),
        app: Some("notepad".into()),
    };
    let mut line = serde_json::to_string(&entry).expect("an entry serialises");
    line.push('\n');
    keep_text("dictation-history.jsonl", &line);

    // ------------------------------------------------ binary and databases

    let root = temp.path().join("tree");
    std::fs::create_dir_all(root.join("folder")).expect("the tree");
    std::fs::write(root.join("alpha.txt"), b"alpha").expect("a file");
    std::fs::write(root.join("folder").join("beta.md"), b"# beta\n").expect("a file");
    let catalog = flashrail_core::catalog::Catalog::build(&[root.clone()], &flashrail_core::threads::Stop::default());
    let file_index_at = data.join("file-index.bin");
    catalog.save(&file_index_at).expect("the file index is saved");
    keep_text("file-index.bin.json", &describe_index(&file_index_at, &root));

    let clipboard_at = data.join("clipboard.db");
    drop(flashrail_core::clipboard::store::Store::open(&clipboard_at).expect("the clipboard history opens"));
    keep_text("clipboard.db.txt", &describe_database(&clipboard_at));

    let storage_at = flashrail_core::exthost::storage::path(&data);
    drop(flashrail_core::exthost::storage::Storage::open(&storage_at).expect("extension storage opens"));
    keep_text("extension-storage.db.txt", &describe_database(&storage_at));

    // ------------------------------------------------ exports a person keeps

    keep_text(
        "export.flashrail-settings.json",
        &settings_export(),
    );
    keep_text("export.quicklinks.json", &flashrail_core::quicklinks::transfer::to_json(&[link]));
    keep_text("export.snippets.json", &flashrail_core::snippets::transfer::to_json(&[snippet]));

    keep_text("inventory.txt", INVENTORY);
}
