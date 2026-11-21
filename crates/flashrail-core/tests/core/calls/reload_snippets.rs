//! The crate root's `reload_snippets`: the snippet file, read into the index and the keyboard hook together.

use crate::support::core_in;

/// The saved snippet is a row of the index, and the hook's keyword list has it.
#[test]
fn into_the_index_and_the_hook() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let snippet: flashrail_core::snippets::store::Snippet = serde_json::from_value(serde_json::json!({
        "id": "s1", "name": "Signature", "keyword": ";sig", "content": "Best, Sam",
    }))
    .expect("a snippet");
    flashrail_core::snippets::store::save(&flashrail_core::snippets::store::path(core), &[snippet])
        .expect("the snippet is saved");

    flashrail_core::reload_snippets(core);

    assert_eq!(
        core.registry
            .index()
            .snippets
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        vec!["Signature"]
    );
    assert_eq!(
        core.expander
            .snippets()
            .iter()
            .map(|one| one.keyword.as_str())
            .collect::<Vec<_>>(),
        vec![";sig"],
        "the hook expands what the launcher finds"
    );
}
