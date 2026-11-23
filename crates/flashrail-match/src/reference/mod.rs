//! The reference the file index is checked against (design section 11).
//!
//! - [`model`]: units of plain trees, the scope, today's walk rules and today's search.
//! - [`history`]: every version of what the model admitted since the last rest check.
//! - [`windows`]: what an answer may be inside a step, from the model's own operations.
//! - [`generator`]: seeded bursts of operations, points inside the index's steps, crashes.
//! - [`queries`]: the rest check's queries.
//! - [`names`]: names as NTFS holds and compares them.
//!
//! Nothing here reads the index: `verify-source` refuses an import of `flashrail_index`
//! under `reference/`.

pub mod generator;
pub mod history;
pub mod model;
pub mod names;
pub mod queries;
pub mod windows;
