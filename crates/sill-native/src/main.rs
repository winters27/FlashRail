// No console window: this is a GUI program. Its stderr reaches whoever redirected it (the tests).
#![windows_subsystem = "windows"]
//! Sill's app executable. The supervisor starts it with `--app` and its handles, and with `--mcp`
//! for an MCP client; started any other way it hands the launch to the supervisor beside it and
//! exits. Every exit is `sill_supervisor::self_exit`.

use std::ffi::OsString;

use sill_supervisor::{code, flags, program, self_exit};

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.iter().skip(1).any(|a| a == flags::MCP) {
        // The MCP bridge: copies the client's pipes to the running Sill and back, and ends
        // with its own code. Nothing else of the app runs.
        let answer = sill_core::ai::mcp::link::bridge();
        self_exit(u32::try_from(answer).unwrap_or(code::REFUSED));
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new(flags::APP)) {
        match sill_native::run(&args) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Sill: refused to start: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    let supervisor = program();
    if !supervisor.is_file() {
        sill_native::launch::say_incomplete(&format!(
            "Sill is incomplete: {} is missing. Reinstall Sill.",
            supervisor.display()
        ));
        self_exit(code::REFUSED);
    }
    match sill_native::launch::start_with_my_arguments(&supervisor) {
        Ok(()) => self_exit(code::QUIT),
        Err(e) => {
            sill_native::launch::say_incomplete(&format!(
                "Sill could not start {}: {e}",
                supervisor.display()
            ));
            self_exit(code::REFUSED);
        }
    }
}
