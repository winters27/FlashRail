//! Every persisted file keeps the shape v0.4.8 wrote, so v0.4.8 can read a folder this build wrote.

use std::collections::BTreeMap;
use std::path::Path;

use crate::persisted_shapes_capture::{capture, goldens};

fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("{} cannot be read: {err}", dir.display()))
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = std::fs::read(entry.path()).expect("a file is readable");
            (name, bytes)
        })
        .collect()
}

#[test]
fn the_writers_keep_the_v048_shapes() {
    // No check of the real data folder here: a running Flashrail writes there
    // whenever it likes. The capture writes only under its own temporary
    // folder, and the probe, run by hand with Flashrail closed, checks the rest.
    let temp = tempfile::tempdir().expect("a temporary folder");
    let now = temp.path().join("shapes");

    capture(&now);

    let expected = files(&goldens());
    let written = files(&now);
    assert!(!expected.is_empty(), "no goldens in {}", goldens().display());
    assert_eq!(
        written.keys().collect::<Vec<_>>(),
        expected.keys().collect::<Vec<_>>(),
        "the set of persisted files changed"
    );
    for (name, bytes) in &expected {
        let ours = &written[name];
        assert!(
            ours == bytes,
            "{name} no longer has v0.4.8's shape:\n--- golden\n{}\n--- now\n{}",
            String::from_utf8_lossy(bytes),
            String::from_utf8_lossy(ours)
        );
    }
}
