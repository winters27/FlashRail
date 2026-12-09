//! Parent-side audio pump child control and active microphone discovery.
//!
//! Spawns `flashrail_supervisor::app_program()` with `--audio-pump` strictly through
//! [`crate::helper::spawn_helper`] / [`crate::helper::spawn_person`] (never raw `Command::new`
//! or app executable string literals). Counters live on `Core::recording` (zero Rule 2 statics).

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::core::Core;
use crate::helper::{spawn_person, Helper, Io, Spec, CREATE_NO_WINDOW};
use crate::job::Job;
use crate::record::contract::{MicList, PumpArg, PumpOpen, PumpReport, PumpRequest, PumpSource};
use crate::record::pump::{encode_arg, BUILD};

/// Runs the app executable with `--audio-pump --list mics` to enumerate active Windows capture microphones
/// out-of-process, keeping `MMDeviceEnumerator` COM probes isolated cleanly.
pub fn list_mics(list_counter: &AtomicU32) -> Result<MicList, String> {
    let _seq = list_counter.fetch_add(1, Ordering::Relaxed);
    let mut spec = Spec::new(flashrail_supervisor::app_program());
    spec.arg("--audio-pump")
        .arg("--list")
        .arg("mics")
        .stdin(Io::Null)
        .stdout(Io::Piped)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = spawn_person(&spec).map_err(|e| format!("list mics spawn failed: {e}"))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(String::from("microphone list timed out"));
            }
            Err(e) => return Err(format!("microphone list wait failed: {e}")),
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("microphone list output failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "microphone list exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .ok_or_else(|| String::from("microphone list returned no output"))?;
    serde_json::from_str::<MicList>(line).map_err(|e| format!("microphone list json: {e}"))
}

pub fn mic_pipe_name(serial: u64) -> String {
    format!(
        r"\\.\pipe\flashrail-mic-{}-{serial}",
        std::process::id()
    )
}

pub fn sys_pipe_name(serial: u64) -> String {
    format!(
        r"\\.\pipe\flashrail-sys-{}-{serial}",
        std::process::id()
    )
}

/// Live handle to an `--audio-pump` child process attached to a recording session.
pub struct PumpChild {
    helper: Helper,
    pub opens: Vec<PumpOpen>,
}

impl PumpChild {
    pub fn start(
        core: &'static Core,
        tree: Option<&Job>,
        opens: Vec<PumpOpen>,
    ) -> Result<Self, String> {
        let arg = PumpArg {
            build: BUILD.to_owned(),
            rate: 48_000,
            channels: 2,
            opens: opens.clone(),
        };
        let mut spec = Spec::new(flashrail_supervisor::app_program());
        spec.arg("--audio-pump")
            .arg(encode_arg(&arg))
            .stdin(Io::Piped)
            .stdout(Io::Piped)
            .stderr(Io::Null)
            .creation_flags(CREATE_NO_WINDOW);

        let mut helper = core
            .spawn_helper(&spec, tree)
            .map_err(|e| format!("audio pump start failed: {e}"))?;
        let Some(stdout) = helper.stdout.take() else {
            let _ = helper.kill();
            return Err(String::from("audio pump has no stdout pipe"));
        };
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            line.clear();
            let read = reader.read_line(&mut line).map_err(|e| e.to_string())?;
            if read == 0 {
                let _ = helper.kill();
                return Err(String::from("audio pump closed before becoming ready"));
            }
            if let Ok(report) = serde_json::from_str::<PumpReport>(line.trim()) {
                match report {
                    PumpReport::Ready { .. } => {
                        let _ = core.threads.spawn(
                            "audio-pump-drain",
                            crate::threads::Writes::No,
                            move |stop| {
                                let mut buf = String::new();
                                while !stop.requested() {
                                    buf.clear();
                                    match reader.read_line(&mut buf) {
                                        Ok(0) | Err(_) => break,
                                        Ok(_) => {}
                                    }
                                }
                            },
                        );
                        return Ok(Self { helper, opens });
                    }
                    PumpReport::Refused(r) => {
                        let _ = helper.kill();
                        return Err(format!(
                            "audio pump build mismatch: expected {}, got {}",
                            r.expected, r.got
                        ));
                    }
                    PumpReport::Fatal { message } => {
                        let _ = helper.kill();
                        return Err(format!("audio pump fatal: {message}"));
                    }
                    PumpReport::SourceState { .. } | PumpReport::PartEnded { .. } => {}
                }
            }
            if std::time::Instant::now() >= deadline {
                let _ = helper.kill();
                return Err(String::from("audio pump timed out waiting for ready"));
            }
        }
    }

    pub fn start_part(&mut self, base_ns: i64) -> io::Result<()> {
        self.send_cmd(&PumpRequest::StartPart { base_ns })
    }

    pub fn end_part(&mut self, end_ns: i64) -> io::Result<()> {
        self.send_cmd(&PumpRequest::EndPart { end_ns })
    }

    fn send_cmd(&mut self, req: &PumpRequest) -> io::Result<()> {
        let Some(stdin) = self.helper.stdin.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "no stdin"));
        };
        let line = serde_json::to_string(req).map_err(io::Error::other)?;
        writeln!(stdin, "{line}")?;
        stdin.flush()
    }

    pub fn stop(&mut self) {
        let _ = self.send_cmd(&PumpRequest::Quit);
        let _ = self.helper.stdin.take();
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while std::time::Instant::now() < deadline {
            if let Ok(Some(_)) = self.helper.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let _ = self.helper.kill();
        let _ = self.helper.wait();
    }

    pub fn sources_for_args(&self) -> Vec<crate::record::args::SoundIn> {
        self.opens
            .iter()
            .map(|o| crate::record::args::SoundIn {
                track: match o.source {
                    PumpSource::Sys => crate::record::args::Track::Sys,
                    PumpSource::Mic => crate::record::args::Track::Mic,
                },
                pipe: o.pipe.clone(),
            })
            .collect()
    }
}

impl Drop for PumpChild {
    fn drop(&mut self) {
        let _ = self.helper.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_names_are_distinct_per_serial() {
        assert_ne!(mic_pipe_name(1), mic_pipe_name(2));
        assert_ne!(mic_pipe_name(1), sys_pipe_name(1));
    }
}
