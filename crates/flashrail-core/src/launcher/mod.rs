//! The launcher's rules that hold whatever draws it.
//!
//! The presenter draws the launcher and hands its input here; what that input
//! means is decided in this module, as plain functions over plain values where
//! it can be, so every rule can be read and tested without a window.

pub mod chip;
pub mod elsewhere;
pub mod enter;
pub mod focus;
pub mod fold;
pub mod footer;
pub mod hint;
pub mod history;
pub mod keys;
pub mod lifecycle;
pub mod list;
pub mod marks;
pub mod motion;
pub mod panel;
#[cfg(windows)]
pub mod place;
pub mod preview;
pub mod question;
pub mod rows;
pub mod updates;
