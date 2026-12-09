//! Entry point and protocol framing for the `--audio-pump` child mode.
//!
//! Runs standalone without initializing `Core` (`main.rs` dispatches `--audio-pump` before
//! `enter_apartment()` or `--app`). Returns explicit `u32` exit codes to [`flashrail_supervisor::self_exit`].

use std::ffi::OsString;
use std::io::{self, Write as _};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;

use crate::record::contract::{BuildLine, PumpArg, PumpReport, RefusedLine};

pub const BUILD: &str = flashrail_supervisor::BUILD;

pub const EXIT_OK: u32 = 0;
pub const EXIT_REFUSED: u32 = 2;
pub const EXIT_OPEN_FAILED: u32 = 3;
pub const EXIT_FATAL: u32 = 4;
pub const EXIT_PANIC: u32 = 5;

pub fn encode_arg(arg: &PumpArg) -> String {
    let json = serde_json::to_vec(arg).unwrap_or_default();
    B64.encode(json)
}

pub fn decode_arg(raw: &str) -> Result<PumpArg, String> {
    let bytes = B64
        .decode(raw.trim().as_bytes())
        .map_err(|e| format!("invalid pump argument base64: {e}"))?;
    serde_json::from_slice::<PumpArg>(&bytes)
        .map_err(|e| format!("invalid pump argument json: {e}"))
}

pub fn build_line() -> BuildLine {
    BuildLine {
        build: BUILD.to_owned(),
    }
}

/// Runs the `--audio-pump` child command. Accepts `--list mics` or `<base64 PumpArg>`.
pub fn run_pump(args: &[OsString]) -> u32 {
    if args.first().and_then(|a| a.to_str()) == Some("--list")
        && args.get(1).and_then(|a| a.to_str()) == Some("mics")
    {
        return match crate::record::pump_win32::enumerate_mics() {
            Ok(list) => {
                if let Ok(line) = serde_json::to_string(&list) {
                    let mut out = io::stdout().lock();
                    let _ = writeln!(out, "{line}");
                    let _ = out.flush();
                }
                EXIT_OK
            }
            Err(e) => {
                let mut err = io::stderr().lock();
                let _ = writeln!(err, "audio-pump list mics failed: {e}");
                EXIT_OPEN_FAILED
            }
        };
    }

    let Some(raw_arg) = args.first().and_then(|a| a.to_str()) else {
        let _ = writeln!(io::stderr(), "audio-pump: missing argument");
        return EXIT_REFUSED;
    };
    let arg = match decode_arg(raw_arg) {
        Ok(a) => a,
        Err(why) => {
            let report = PumpReport::Fatal { message: why };
            if let Ok(line) = serde_json::to_string(&report) {
                let _ = writeln!(io::stdout(), "{line}");
            }
            return EXIT_FATAL;
        }
    };

    if arg.build != BUILD {
        let refused = PumpReport::Refused(RefusedLine {
            expected: BUILD.to_owned(),
            got: arg.build,
        });
        if let Ok(line) = serde_json::to_string(&refused) {
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
        return EXIT_REFUSED;
    }

    let mut out = io::stdout().lock();
    if let Ok(b) = serde_json::to_string(&build_line()) {
        let _ = writeln!(out, "{b}");
        let _ = out.flush();
    }
    drop(out);

    let panicked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pan_flag = panicked.clone();
    std::panic::set_hook(Box::new(move |info| {
        pan_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        let msg = format!("audio-pump panicked: {info}");
        let report = PumpReport::Fatal { message: msg };
        if let Ok(line) = serde_json::to_string(&report) {
            let _ = writeln!(io::stdout(), "{line}");
        }
    }));

    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::record::pump_win32::run_session(arg)
    }));
    match res {
        Ok(code) => code,
        Err(_) => EXIT_PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::contract::{PumpOpen, PumpSource};

    #[test]
    fn build_line_uses_supervisor_build_and_round_trips_pump_arg() {
        let arg = PumpArg {
            build: BUILD.to_owned(),
            rate: 48_000,
            channels: 2,
            opens: vec![PumpOpen {
                source: PumpSource::Sys,
                pipe: r"\\.\pipe\test".to_owned(),
                device_id: None,
            }],
        };
        let encoded = encode_arg(&arg);
        let decoded = decode_arg(&encoded).unwrap();
        assert_eq!(decoded, arg);
        assert_eq!(build_line().build, flashrail_supervisor::BUILD);
    }
}
