// No console window: this is a GUI program. Its stderr reaches whoever redirected it (the tests).
#![windows_subsystem = "windows"]
//! Flashrail's app executable. The supervisor starts it with `--app` and its handles, and with `--mcp`
//! for an MCP client; started any other way it hands the launch to the supervisor beside it and
//! exits. Every exit is `flashrail_supervisor::self_exit`.

use std::ffi::OsString;

use flashrail_supervisor::{code, flags, program, self_exit};

/// The system allocator, counting what Rust holds live, for the memory readout and its budgets.
#[global_allocator]
static ALLOCATOR: flashrail_core::resources::Counting = flashrail_core::resources::Counting;

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.iter().skip(1).any(|a| a == flags::MCP) {
        // The MCP bridge: copies the client's pipes to the running Flashrail and back, and ends
        // with its own code. Nothing else of the app runs.
        let answer = flashrail_core::ai::mcp::link::bridge();
        self_exit(u32::try_from(answer).unwrap_or(code::REFUSED));
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--audio-pump")) {
        self_exit(flashrail_core::record::pump::run_pump(&args[2..]));
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--scroll-parts")) {
        // SAFETY: promotes child DPI awareness to Per-Monitor v2 before initializing UIA.
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        self_exit(flashrail_core::scroll::parts::run_scroll_parts_child());
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--ocr-worker")) {
        let status = flashrail_core::ocr::run_ocr_worker();
        self_exit(u32::try_from(status).unwrap_or(code::REFUSED));
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--settings-shot")) {
        match flashrail_native::ui::settings::shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: settings-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave1-shot")) {
        match flashrail_native::ui::wave1_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave1-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave2-shot")) {
        match flashrail_native::ui::wave2_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave2-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--redesign-shot")) {
        match flashrail_native::ui::wave2_shot::run_redesign(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: redesign-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave3-shot")) {
        match flashrail_native::ui::wave3_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave3-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave4a-shot")) {
        match flashrail_native::ui::wave4a_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave4a-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave4b-shot")) {
        match flashrail_native::ui::wave4b_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave4b-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave4c-shot")) {
        match flashrail_native::ui::wave4c_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave4c-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave4d-shot")) {
        match flashrail_native::ui::wave4d_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave4d-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new("--wave5-shot")) {
        match flashrail_native::ui::wave5_shot::run(&args[2..]) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: wave5-shot failed: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    if args.get(1).map(OsString::as_os_str) == Some(std::ffi::OsStr::new(flags::APP)) {
        match flashrail_native::run(&args) {
            Ok(()) => self_exit(code::QUIT),
            Err(e) => {
                eprintln!("Flashrail: refused to start: {e}");
                self_exit(code::REFUSED);
            }
        }
    }
    let supervisor = program();
    if !supervisor.is_file() {
        flashrail_native::launch::say_incomplete(&format!(
            "Flashrail is incomplete: {} is missing. Reinstall Flashrail.",
            supervisor.display()
        ));
        self_exit(code::REFUSED);
    }
    match flashrail_native::launch::start_with_my_arguments(&supervisor) {
        Ok(()) => self_exit(code::QUIT),
        Err(e) => {
            flashrail_native::launch::say_incomplete(&format!(
                "Flashrail could not start {}: {e}",
                supervisor.display()
            ));
            self_exit(code::REFUSED);
        }
    }
}
