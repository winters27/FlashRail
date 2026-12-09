//! The brain's ordinary cases, one binary with a module per subject.
//!
//! A case that sets a process-wide value (the log's file, a hook, a COM
//! apartment on a shared thread) does not belong here: it gets a binary of its
//! own, listed in `tests/README.md`, so it cannot leak into another case.

mod bus;
mod calls;
mod capture_dpi;
mod core_build;
mod dismissal;
mod events;
mod helper;
mod paths;
#[path = "../probes/persisted_shapes.rs"]
mod persisted_shapes_capture;
mod persisted_shapes;
mod settings;
mod shell_map;
mod support;
mod threads;
