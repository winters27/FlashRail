//! The persisted shapes of v0.4.8, captured once as the goldens.
//!
//! Every file Flashrail keeps in its data folder is written by Flashrail's own code into
//! a temporary folder, and what lands is copied into
//! `tests/fixtures/persisted_shapes/`. The core tests compare the writers
//! against those files on every build; this probe only captures.
//!
//! ```text
//! cargo test --locked --test probes \
//!   probe_persisted_shapes::probe_persisted_shapes -- --ignored --exact --nocapture
//! ```
//!
//! It fails if Flashrail's real data folder changes while it runs.

use crate::persisted_shapes::{capture, goldens, real_profile};

#[test]
#[ignore]
fn probe_persisted_shapes() {
    let before = real_profile();

    let _ = std::fs::remove_dir_all(goldens());
    capture(&goldens());

    assert_eq!(
        real_profile(),
        before,
        "Flashrail's real data folder changed while the probe ran"
    );

    let count = std::fs::read_dir(goldens()).map(|dir| dir.count()).unwrap_or(0);
    println!("persisted shapes: {count} files in {}", goldens().display());
}
