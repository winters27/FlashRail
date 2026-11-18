//! `state`: a folder something was moved into is ranked, under its own prefix, for the next move.

use sill_core::state::MOVED_TO;

use crate::support::core_in;

#[test]
fn remember_destination() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());

    sill_core::state::remember_destination(built.core, r"C:\Users\me\Projects");
    sill_core::state::remember_destination(built.core, r"C:\Users\me\Archive");
    sill_core::state::remember_destination(built.core, r"C:\Users\me\Archive");

    let offered = built
        .core
        .registry
        .ranking()
        .frecency
        .recent_with_prefix(MOVED_TO, 8);
    assert_eq!(
        offered,
        vec![r"C:\Users\me\Archive".to_string(), r"C:\Users\me\Projects".to_string()],
        "the folder used more is offered first, and only destinations are offered"
    );
    assert!(
        built.core.registry.ranking().frecency.recent_with_prefix("", 8).len() == 2,
        "nothing but the two destinations was ranked"
    );
}
