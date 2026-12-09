//! Integration tests for child worker subcommands on `flashrail-app.exe`:
//! `--audio-pump` (handshake, mismatched build refusal, `--list mics`), `--scroll-parts`
//! (Per-Monitor v2 DPI awareness + clean EOF exit), and `--ocr-worker` (24-byte wire framing).

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::PathBuf;

use flashrail_core::helper::{spawn_person, Io, Spec, CREATE_NO_WINDOW};
use flashrail_core::ocr::wire::HEAD;
use flashrail_core::record::contract::{MicList, PumpArg, PumpReport};
use flashrail_core::record::pump::{encode_arg, EXIT_REFUSED};

fn resolve_app_exe() -> PathBuf {
    if let Some(p) = std::env::var_os("FLASHRAIL_APP_EXE").map(PathBuf::from) {
        if p.is_file() {
            return p;
        }
    }
    if let Ok(me) = std::env::current_exe() {
        for anc in [me.parent(), me.parent().and_then(|p| p.parent())] {
            if let Some(dir) = anc {
                let candidate = dir.join("flashrail-app.exe");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    if let Some(p) = option_env!("CARGO_BIN_EXE_flashrail-app").map(PathBuf::from) {
        if p.is_file() {
            return p;
        }
    }
    panic!("could not locate flashrail-app.exe via FLASHRAIL_APP_EXE, sibling lookup, or CARGO_BIN_EXE_flashrail-app");
}

#[test]
fn audio_pump_refuses_mismatched_build_and_lists_mics_with_matching_protocol() {
    let exe = resolve_app_exe();

    let bad = PumpArg {
        build: String::from("0.0.0-mismatch"),
        rate: 48_000,
        channels: 2,
        opens: Vec::new(),
    };
    let mut bad_spec = Spec::new(&exe);
    bad_spec
        .arg("--audio-pump")
        .arg(encode_arg(&bad))
        .stdin(Io::Null)
        .stdout(Io::Piped)
        .stderr(Io::Null)
        .creation_flags(CREATE_NO_WINDOW);
    let out = spawn_person(&bad_spec)
        .expect("spawn mismatched --audio-pump")
        .wait_with_output()
        .expect("wait mismatched --audio-pump");
    assert_eq!(out.status.code(), Some(EXIT_REFUSED as i32));
    let line = String::from_utf8_lossy(&out.stdout);
    let report: PumpReport =
        serde_json::from_str(line.trim()).expect("valid JSON Refused report");
    match report {
        PumpReport::Refused(refused) => {
            assert_eq!(refused.expected, flashrail_supervisor::BUILD);
            assert_eq!(refused.got, "0.0.0-mismatch");
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    let mut list_spec = Spec::new(&exe);
    list_spec
        .args(["--audio-pump", "--list", "mics"])
        .stdin(Io::Null)
        .stdout(Io::Piped)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);
    let list_out = spawn_person(&list_spec)
        .expect("spawn --audio-pump --list mics")
        .wait_with_output()
        .expect("wait --audio-pump --list mics");
    assert!(
        list_out.status.success(),
        "--list mics failed: {}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_json = String::from_utf8_lossy(&list_out.stdout);
    let list: MicList = serde_json::from_str(list_json.trim()).expect("valid JSON MicList");
    for mic in &list.mics {
        assert!(!mic.id.is_empty());
    }
}

#[test]
fn scroll_parts_runs_per_monitor_dpi_aware_and_exits_cleanly_on_eof() {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::UI::HiDpi::{GetProcessDpiAwareness, PROCESS_PER_MONITOR_DPI_AWARE};

    let exe = resolve_app_exe();
    let mut spec = Spec::new(&exe);
    spec.arg("--scroll-parts")
        .stdin(Io::Piped)
        .stdout(Io::Piped)
        .stderr(Io::Null)
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = spawn_person(&spec).expect("spawn --scroll-parts");

    let mut stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    writeln!(stdin, "{{\"hwnd\":0,\"x\":0,\"y\":0}}").unwrap();
    stdin.flush().unwrap();

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let n = reader.read_line(&mut line).expect("read scroll-parts reply");
    assert!(n > 0);
    assert!(line.contains("\"part\""), "unexpected reply: {line}");

    let awareness = unsafe {
        GetProcessDpiAwareness(Some(HANDLE(child.as_raw_handle())))
            .expect("query child DPI awareness")
    };
    assert_eq!(awareness, PROCESS_PER_MONITOR_DPI_AWARE);

    drop(stdin);
    let status = child.wait().expect("wait --scroll-parts");
    assert!(status.success(), "expected clean exit, got {status}");
}

#[test]
fn ocr_worker_speaks_wire_protocol_end_to_end() {
    let exe = resolve_app_exe();
    let mut spec = Spec::new(&exe);
    spec.arg("--ocr-worker")
        .stdin(Io::Piped)
        .stdout(Io::Piped)
        .stderr(Io::Null)
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = spawn_person(&spec).expect("spawn --ocr-worker");

    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = child.stdout.take().expect("piped stdout");

    let (w, h): (u32, u32) = (32, 16);
    let mut frame = Vec::with_capacity(HEAD + (w * h * 4) as usize);
    frame.extend(0u32.to_le_bytes()); // OcrOp::Text
    frame.extend(7u64.to_le_bytes()); // request id
    frame.extend(w.to_le_bytes());
    frame.extend(h.to_le_bytes());
    frame.extend((w * 4).to_le_bytes()); // stride
    assert_eq!(frame.len(), HEAD);
    frame.resize(HEAD + (w * h * 4) as usize, 0xff);

    stdin.write_all(&frame).expect("write 24B wire frame");
    stdin.flush().unwrap();

    let mut len_buf = [0u8; 4];
    stdout.read_exact(&mut len_buf).expect("read reply length");
    let len = u32::from_le_bytes(len_buf) as usize;
    assert!(len > 0 && len < 65_536, "unexpected reply length {len}");
    let mut json_bytes = vec![0u8; len];
    stdout.read_exact(&mut json_bytes).expect("read JSON reply");
    let v: serde_json::Value = serde_json::from_slice(&json_bytes).expect("valid JSON reply");
    assert_eq!(v.get("id").and_then(|x| x.as_u64()), Some(7));
    assert!(v.get("text").is_some() || v.get("error").is_some());

    drop(stdin);
    let status = child.wait().expect("wait --ocr-worker");
    assert!(status.success(), "expected clean exit, got {status}");
}
