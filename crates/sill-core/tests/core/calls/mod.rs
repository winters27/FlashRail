//! One case per function converted to take the core, named `calls::<module>::<function>`.
//!
//! Each runs the converted function on a core built on the fakes in a
//! temporary folder and checks what v0.4.8 made observable: what it wrote,
//! what it published, what it asked the presenter or the platform for.
//! `scripts/command-bodies.mjs` holds every converted name to a case here
//! that passed.

pub mod action;
pub mod actions;
pub mod activity;
pub mod ai;
pub mod apps;
pub mod apps_watch;
pub mod clipboard;
pub mod commands;
pub mod dictation;
pub mod everything_ipc;
pub mod exthost;
pub mod host;
pub mod host_bridge;
pub mod selection;
pub mod shell;
pub mod state;
pub mod status;
pub mod system;
pub mod terminals;
pub mod tts;
pub mod update;
pub mod windowing;
