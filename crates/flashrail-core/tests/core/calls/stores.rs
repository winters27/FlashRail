//! The files each store keeps are in the core's data folder.

use crate::support::core_in;

/// Every store names its file inside the data folder the core was built with.
#[test]
fn data_folder() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let data = temp.path();

    assert_eq!(
        flashrail_core::snippets::store::path(built.core),
        data.join("snippets.json")
    );
    assert_eq!(
        flashrail_core::profiles_store::path(built.core),
        data.join("workspaces.json")
    );
    assert_eq!(flashrail_core::quicklinks::store::data_dir(built.core), data);
    assert_eq!(flashrail_core::notes::data_dir(built.core), data);
    assert_eq!(
        flashrail_core::dictation::history::path(built.core).expect("a path"),
        data.join("dictation-history.jsonl")
    );
}
