//! Where things are on the machine that built this binary.

use std::path::PathBuf;

/// The repository this binary was built from, as `.cargo/config.toml` sets it.
///
/// A development path and nothing else: an installed copy runs somewhere
/// else, where this folder almost certainly does not exist. Every path into
/// the repository starts here rather than at a crate's own folder, so moving a
/// crate moves nothing it reads. Cargo finds `.cargo/config.toml` from the
/// working directory, so a build started outside the repository stops at this
/// line rather than reading the wrong place.
pub fn workspace_root() -> PathBuf {
    PathBuf::from(env!("SILL_WORKSPACE_ROOT"))
}
