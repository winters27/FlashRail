//! Flashrail's own file index (design slice F1): no tokio, no GPUI, Win32 only under
//! `platform/windows/`.
//!
//! - [`platform`]: the traits the engine runs over, and a fake of each that the reference
//!   harness drives.
//! - [`engine`]: what runs over them.

pub mod engine;
pub mod platform;
