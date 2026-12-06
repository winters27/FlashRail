//! The engine, written over the platform traits only (design 3.1).
//!
//! - [`records`]: the change list's format, the difference a `REPL` holds, names as WTF-8.
//! - [`scope`]: a unit's scope as its list holds it, and the settings resolved to a unit.
//! - [`order`]: the displayed path's byte order from the tree, and the rank and time orders.
//! - [`base`]: a unit's base, read in place.
//! - [`build`]: building a base from the live tree in fixed runs.
//! - [`tables`]: the writer's tables, the known set and the content stamps.
//! - [`tree`]: `current_tree`, what answers.
//! - [`publish`]: what a publish hands the search side, and the search side.
//! - [`scan`]: the scan array, the entries that answer from the list.
//! - [`storage`]: `LOCK`, `CURRENT`, the handle rename, deletes and their retries.
//! - [`index`]: the writer: batches, publishes, the rebuild, the switch and the rewrite.
//! - [`memory`]: the one memory state.
//! - [`crawl`]: the deep and compare listings in chunks, the follower's filters, the probe.
//! - [`follow`]: the follower: each wake's records, debts, listings, batch and timer.

pub mod base;
pub mod build;
pub mod crawl;
pub mod follow;
pub mod index;
pub mod memory;
pub mod order;
pub mod pending;
pub mod publish;
pub mod records;
pub mod retry;
pub mod scan;
pub mod scope;
pub mod search;
pub mod storage;
pub mod tables;
pub mod terms;
pub mod tree;
