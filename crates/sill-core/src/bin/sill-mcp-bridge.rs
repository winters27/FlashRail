//! The MCP bridge, as the process an MCP client starts with `--mcp`.
//!
//! It connects back to the running Sill and copies bytes between the client's
//! pipes and that socket; `ai::mcp::link` holds all of it. This binary exists
//! so the bridge can be run and tested as a real process, and it answers
//! nothing but `--mcp`.

use std::process::ExitCode;

fn main() -> ExitCode {
    if !sill_core::ai::mcp::link::asked_for_bridge() {
        eprintln!("sill-mcp-bridge only runs as the MCP bridge, with --mcp");
        return ExitCode::from(2);
    }

    ExitCode::from(u8::try_from(sill_core::ai::mcp::link::bridge()).unwrap_or(1))
}
