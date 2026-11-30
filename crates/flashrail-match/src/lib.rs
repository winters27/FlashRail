//! What decides a file answer, shared by every holder of files.
//!
//! - [`matcher`]: today's `match_name` and `MatchClass`, and the file rule `matches` with the
//!   bucket letters it relies on, moved without change from `flashrail-core`.
//! - [`filters`]: `Filters` and the operator parser, moved without change.
//! - [`scope`]: `NOISE`, `SYSTEM`, today's `Folded` exclusion rule, and the root-down
//!   predicate the file index judges entries by.
//! - [`derive`]: what the file index derives from a name to find it again (its signature
//!   columns and its terms), and a word's test on that.
//! - [`prepared`]: a file query parsed once, and `match_file`'s class over bytes for an ASCII
//!   name, for the file index, which judges many names a query.
//! - [`rules`]: the git rule inputs, every file today's walk reads to decide what it leaves
//!   out.
//! - [`reference`] (feature `reference`, tests only): the reference model, its history and
//!   windows, the generator of operations, queries and names that the file index is checked
//!   against. It shares nothing with the index but this crate.

pub mod derive;
pub mod filters;
pub mod matcher;
pub mod prepared;
pub mod rules;
pub mod scope;

#[cfg(feature = "reference")]
pub mod reference;
