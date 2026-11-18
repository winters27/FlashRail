// No console window: this is a GUI program. Its stderr reaches whoever redirected it (the tests).
#![windows_subsystem = "windows"]
//! Sill's app executable. The supervisor starts it with `--app` and its handles; started any
//! other way it hands the launch to the supervisor beside it and exits. Every exit
//! is `sill_supervisor::self_exit`.

use sill_supervisor::{code, flags, program, self_exit};

fn main() {
    let first = std::env::args_os().nth(1);
    if std::env::args_os().skip(1).any(|a| a == "--mcp") {
        // The MCP bridge lives in the brain, which this program does not hold yet. Refused rather than
        // handed to the supervisor, whose own --mcp starts this program again: that would loop.
        eprintln!("Sill: --mcp is not answered by this build yet");
        self_exit(code::REFUSED);
    }
    if first.as_deref() == Some(std::ffi::OsStr::new(flags::APP)) {
        // The pipes and the job the supervisor passes after --app are not read yet: nothing here
        // speaks the link to the supervisor.
        match sill_native::run() {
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
