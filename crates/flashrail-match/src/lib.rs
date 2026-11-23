//! What decides a file answer, shared by every holder of files.
//!
//! - [`matcher`]: today's `match_name` and `MatchClass`, and the file rule `matches` with the
//!   bucket letters it relies on, moved without change from `flashrail-core`.
//! - [`filters`]: `Filters` and the operator parser, moved without change.
//! - [`scope`]: `NOISE`, `SYSTEM`, today's `Folded` exclusion rule, and the root-down
//!   predicate the file index judges entries by.
//! - [`rules`]: the git rule inputs, every file today's walk reads to decide what it leaves
//!   out.

pub mod filters;
pub mod matcher;
pub mod rules;
pub mod scope;
