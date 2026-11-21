//! The crate root's `reload_quicklinks`: the quicklink file, read into the index.

use crate::support::core_in;

/// The saved link is a row of the index; an emptied file takes it out again.
#[test]
fn into_the_index() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let file = flashrail_core::quicklinks::store::path(&flashrail_core::quicklinks::store::data_dir(core));
    let link: flashrail_core::quicklinks::store::Quicklink = serde_json::from_value(serde_json::json!({
        "id": "q1", "name": "Docs", "link": "https://docs.example.org/?q={query}", "keyword": "docs",
    }))
    .expect("a quicklink");
    flashrail_core::quicklinks::store::save(&file, &[link]).expect("the link is saved");

    flashrail_core::reload_quicklinks(core);
    assert_eq!(
        core.registry
            .index()
            .quicklinks
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Docs"]
    );

    flashrail_core::quicklinks::store::save(&file, &[]).expect("the file is emptied");
    flashrail_core::reload_quicklinks(core);
    assert!(core.registry.index().quicklinks.is_empty());
}
