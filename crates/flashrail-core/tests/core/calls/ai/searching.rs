//! `ai::searching`: the search address is read from the preferences the core was built on.

use crate::support::core_in;

#[test]
fn instance() {
    let typed = crate::support::data_dir();
    std::fs::write(
        typed.path().join("preferences.json"),
        r#"{ "ai": { "search": "  searx.example.org/  " } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(typed.path());

    let address = built
        .core
        .threads
        .handle()
        .block_on(flashrail_core::ai::searching::instance(built.core));
    assert_eq!(
        address.as_deref(),
        Some("http://searx.example.org"),
        "the address typed in Settings, with a scheme and without its trailing slash"
    );

    let fresh = crate::support::data_dir();
    let none = core_in(fresh.path());
    assert_eq!(
        none.core
            .threads
            .handle()
            .block_on(flashrail_core::ai::searching::instance(none.core)),
        None,
        "no preferences file is no search set up"
    );
}
