//! Seeds `resources/windows-settings/history.json` with every id today's settings catalog ships
//! (SECTION-CS2 2.3, step B0): the rows of `settings_catalog::load()`, each with its title, area,
//! command, kind and alternate names, so the generator's id history starts from the product's own
//! ids rather than a copy of how they were made.
//!
//! Ignored: it writes a file in the repository. Run it deliberately, once.
//!
//!     cargo test --test probes probe_settings_history -- --ignored --nocapture

use std::collections::BTreeMap;

#[test]
#[ignore = "writes resources/windows-settings/history.json"]
fn write_the_id_history_from_todays_catalog() {
    let mut ids = BTreeMap::new();
    for row in flashrail_core::settings_catalog::load() {
        let record = serde_json::json!({
            "title": row.title,
            "area": row.subtitle,
            "command": row.entrypoint,
            "kind": row.extension_title,
            "altNames": row.keywords,
        });
        assert!(
            ids.insert(row.id.clone(), record).is_none(),
            "{} twice",
            row.id
        );
    }
    let count = ids.len();
    let history = serde_json::json!({ "version": 1, "ids": ids });
    let path = concat!(
        env!("FLASHRAIL_WORKSPACE_ROOT"),
        "/resources/windows-settings/history.json"
    );
    std::fs::create_dir_all(std::path::Path::new(path).parent().expect("a folder"))
        .expect("the folder");
    let mut text = serde_json::to_string_pretty(&history).expect("json");
    text.push('\n');
    std::fs::write(path, text).expect("written");
    println!("{count} ids written to {path}");
}
