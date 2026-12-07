//! Windows platform implementation for `flashrail-index` (F1.4 and F1.5).
//!
//! All Win32 calls live strictly under `src/platform/windows/` (`verify-source` enforces this).
//! The engine runs over the platform traits only, so Linux and macOS builds compile the engine
//! without pulling in `windows`.

pub mod clock;
pub mod crawler;
pub mod faults;
pub mod handles;
pub mod lister;
pub mod memory;
pub mod port;
pub mod spellings;
pub mod volumes;
