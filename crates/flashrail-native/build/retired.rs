//! The build variables the app was named by before it was renamed. Set, they would be read by
//! nothing: a build meant to need its fonts would draw without them, and one meant to need the
//! built index would run without it. So `build.rs` stops the build and names the variable to use.
//!
//! Its own file so the rule is tested: `build.rs` includes it, and so does `tests/fonts.rs`, whose
//! case holds it to its answers (a build script has no test target of its own).

/// Each retired variable, with the one to set instead.
pub const RETIRED: [(&str, &str); 2] = [
    ("SILL_FONT", "FLASHRAIL_FONT"),
    ("SILL_BUILT_INDEX", "FLASHRAIL_BUILT_INDEX"),
];

/// Why the build stops when `is_set` says a retired variable is set: the first one set, named
/// with its replacement; `None` when none is.
pub fn refused(is_set: impl Fn(&str) -> bool) -> Option<String> {
    RETIRED
        .iter()
        .find(|(old, _)| is_set(old))
        .map(|(old, new)| format!("{old} is no longer read: set {new} instead"))
}
