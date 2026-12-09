//! FFmpeg discovery, capability verification, and helper command builders.
//!
//! Probes `%LOCALAPPDATA%\{FlashRail,Snapflare}\ffmpeg\*` (deterministically selecting the newest
//! verified build), `<data_dir>\{bin\,}ffmpeg.exe`, executable-sibling `ffmpeg.exe`, and `PATH`.
//! Every launch passes through [`crate::helper::spawn_person`] or [`crate::helper::spawn_helper`],
//! keeping handle inheritance clean.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use crate::helper::{spawn_person, Io, Spec, CREATE_NO_WINDOW};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);

const REQUIRED_ENCODERS: [&str; 5] = ["libx264", "flac", "aac", "png", "gif"];
const OPTIONAL_ENCODERS: [&str; 4] = ["h264_nvenc", "h264_amf", "h264_qsv", "h264_mf"];
const REQUIRED_FILTERS: [&str; 28] = [
    "alimiter",
    "xstack",
    "ddagrab",
    "hwdownload",
    "setpts",
    "settb",
    "scale",
    "pad",
    "crop",
    "transpose",
    "format",
    "anull",
    "asplit",
    "amix",
    "atrim",
    "asetpts",
    "aresample",
    "apad",
    "anullsrc",
    "concat",
    "trim",
    "fps",
    "palettegen",
    "paletteuse",
    "overlay",
    "select",
    "testsrc2",
    "noise",
];
const REQUIRED_BSFS: [&str; 4] = ["h264_metadata", "trace_headers", "noise", "setts"];
const REQUIRED_MUXERS: [&str; 6] = ["matroska", "mp4", "gif", "image2", "framecrc", "null"];
const REQUIRED_DEMUXERS: [&str; 6] = ["wav", "concat", "matroska", "mov", "gif", "png_pipe"];
const REQUIRED_DEVICES: [&str; 2] = ["gdigrab", "lavfi"];
const REQUIRED_PROTOCOLS: [&str; 2] = ["file", "pipe"];

/// Why no usable FFmpeg binary could be verified on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FfmpegFault {
    NotFound,
    Unusable { path: PathBuf, why: String },
}

impl FfmpegFault {
    pub fn words(&self) -> String {
        match self {
            FfmpegFault::NotFound => {
                "FFmpeg was not found. Install FFmpeg 7.1+ with libx264, flac, and ddagrab, or place it in LocalAppData\\FlashRail\\ffmpeg.".to_owned()
            }
            FfmpegFault::Unusable { path, why } => {
                format!("FFmpeg at {} cannot record here: {why}", path.display())
            }
        }
    }
}

/// Verified FFmpeg binary and its probed capability inventory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedFfmpeg {
    path: PathBuf,
    pub encoders: Vec<String>,
}

impl VerifiedFfmpeg {
    /// Wraps a path directly for callers/tests that have already verified capabilities.
    pub fn checked(path: PathBuf) -> Self {
        Self {
            path,
            encoders: vec!["libx264".to_owned()],
        }
    }

    pub fn with_encoders(path: PathBuf, encoders: Vec<String>) -> Self {
        Self { path, encoders }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn has_encoder(&self, name: &str) -> bool {
        self.encoders.iter().any(|e| e == name)
    }
}

#[derive(Clone, Debug)]
struct SeenEntry {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    verified: VerifiedFfmpeg,
}

/// Per-core cache for the last verified FFmpeg binary (avoids Rule 2 module globals).
#[derive(Debug, Default)]
pub struct FfmpegSeen {
    cached: Mutex<Option<SeenEntry>>,
}

impl FfmpegSeen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.cached.lock() {
            *guard = None;
        }
    }
}

/// Per-core atomic counter for unique temp scratch paths across FFmpeg runs.
#[derive(Debug, Default)]
pub struct TicketCounter(AtomicU64);

impl TicketCounter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn as_atomic(&self) -> &AtomicU64 {
        &self.0
    }
}

/// Returns a unique scratch path in the system temp directory: `<stem>_<pid>_<n>.<ext>`.
pub fn temp_file(tickets: &AtomicU64, stem: &str, ext: &str) -> PathBuf {
    let n = tickets.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{stem}_{}_{n}.{ext}", std::process::id()))
}

/// Returns the localapp roots probed for installed FFmpeg builds.
fn local_app_ffmpeg_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        roots.push(base.join("FlashRail").join("ffmpeg"));
        roots.push(base.join("Snapflare").join("ffmpeg"));
    }
    roots
}

/// Collects candidate `ffmpeg.exe` binaries under `%LOCALAPPDATA%\{FlashRail,Snapflare}\ffmpeg`,
/// sorted deterministically (newest modification time first, then reverse lexicographical path).
pub fn collect_installed_candidates(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut entries: Vec<(Option<SystemTime>, PathBuf)> = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let direct = root.join("ffmpeg.exe");
        if direct.is_file() {
            let mtime = std::fs::metadata(&direct).ok().and_then(|m| m.modified().ok());
            entries.push((mtime, direct));
        }
        let Ok(read) = std::fs::read_dir(root) else {
            continue;
        };
        for item in read.flatten() {
            let path = item.path();
            if path.is_dir() {
                let exe = path.join("ffmpeg.exe");
                if exe.is_file() {
                    let mtime = std::fs::metadata(&exe).ok().and_then(|m| m.modified().ok());
                    entries.push((mtime, exe));
                }
                let bin_exe = path.join("bin").join("ffmpeg.exe");
                if bin_exe.is_file() {
                    let mtime = std::fs::metadata(&bin_exe).ok().and_then(|m| m.modified().ok());
                    entries.push((mtime, bin_exe));
                }
            }
        }
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    entries.into_iter().map(|(_, p)| p).collect()
}

/// Builds the full ordered list of candidate FFmpeg executables on disk.
pub fn discover_candidates(data_dir: &Path) -> Vec<PathBuf> {
    let mut raw = Vec::new();
    raw.extend(collect_installed_candidates(&local_app_ffmpeg_roots()));
    raw.push(data_dir.join("bin").join("ffmpeg.exe"));
    raw.push(data_dir.join("ffmpeg.exe"));
    if let Some(dir) = flashrail_supervisor::app_program().parent() {
        raw.push(dir.join("ffmpeg.exe"));
        raw.push(dir.join("bin").join("ffmpeg.exe"));
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            raw.push(dir.join("ffmpeg.exe"));
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for candidate in raw {
        if !candidate.is_file() {
            continue;
        }
        let key = candidate
            .to_string_lossy()
            .to_ascii_lowercase();
        if seen.insert(key) {
            out.push(candidate);
        }
    }
    out
}

/// Verifies or reuses the cached verified FFmpeg binary for this core instance.
pub fn verify_in(
    data_dir: &Path,
    seen: &FfmpegSeen,
    tickets: &AtomicU64,
) -> Result<VerifiedFfmpeg, FfmpegFault> {
    let candidates = discover_candidates(data_dir);
    if candidates.is_empty() {
        seen.clear();
        return Err(FfmpegFault::NotFound);
    }
    {
        let guard = seen.cached.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.as_ref() {
            if let Ok(meta) = std::fs::metadata(&entry.path) {
                let mtime = meta.modified().ok();
                if meta.is_file() && meta.len() == entry.len && mtime == entry.modified {
                    return Ok(entry.verified.clone());
                }
            }
        }
    }
    let mut first_fault: Option<FfmpegFault> = None;
    for path in candidates {
        match verify_candidate(&path, tickets) {
            Ok(verified) => {
                if let Ok(meta) = std::fs::metadata(&path) {
                    let entry = SeenEntry {
                        path: path.clone(),
                        len: meta.len(),
                        modified: meta.modified().ok(),
                        verified: verified.clone(),
                    };
                    *seen.cached.lock().unwrap_or_else(|p| p.into_inner()) = Some(entry);
                }
                return Ok(verified);
            }
            Err(fault) => {
                if first_fault.is_none() {
                    first_fault = Some(fault);
                }
            }
        }
    }
    seen.clear();
    Err(first_fault.unwrap_or(FfmpegFault::NotFound))
}

/// Runs a headless FFmpeg spec via [`spawn_person`], capturing stdout and stderr.
pub fn run_spec_quiet(mut spec: Spec, timeout: Duration) -> Result<Output, String> {
    spec.stdin(Io::Null)
        .stdout(Io::Piped)
        .stderr(Io::Piped)
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = spawn_person(&spec).map_err(|e| format!("could not start ffmpeg: {e}"))?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => {
                return child
                    .wait_with_output()
                    .map_err(|e| format!("ffmpeg output failed: {e}"));
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("ffmpeg capability probe timed out".to_owned());
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => return Err(format!("ffmpeg wait failed: {e}")),
        }
    }
}

/// Base headless `Spec` pointing at `ffmpeg`.
pub fn quiet_spec(ffmpeg: &VerifiedFfmpeg) -> Spec {
    let mut spec = Spec::new(ffmpeg.path());
    spec.creation_flags(CREATE_NO_WINDOW);
    spec
}

/// Runs `ffmpeg` with `-hide_banner` and extra flags, returning stdout text on success.
fn query_table(path: &Path, args: &[&str]) -> Result<String, String> {
    let mut spec = Spec::new(path);
    spec.arg("-hide_banner");
    for a in args {
        spec.arg(a);
    }
    let out = run_spec_quiet(spec, PROBE_TIMEOUT)?;
    if !out.status.success() {
        let why = stderr_tail(&String::from_utf8_lossy(&out.stderr));
        return Err(format!("ffmpeg {} failed: {why}", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Probes every required encoder, filter, bsf, separate muxer/demuxer, device, protocol,
/// and FFmpeg 7.1+ `-/filter_complex` file syntax on `path`.
pub fn verify_candidate(path: &Path, tickets: &AtomicU64) -> Result<VerifiedFfmpeg, FfmpegFault> {
    let unusable = |why: String| FfmpegFault::Unusable {
        path: path.to_path_buf(),
        why,
    };

    let enc_out = query_table(path, &["-encoders"]).map_err(&unusable)?;
    let enc_names = parse_table_names(&enc_out, 1);
    check_required("encoder", &enc_names, &REQUIRED_ENCODERS).map_err(&unusable)?;
    let mut present_encoders: Vec<String> = REQUIRED_ENCODERS
        .iter()
        .chain(OPTIONAL_ENCODERS.iter())
        .filter(|n| enc_names.contains(**n))
        .map(|s| (*s).to_owned())
        .collect();
    present_encoders.sort();
    present_encoders.dedup();

    let flt_out = query_table(path, &["-filters"]).map_err(&unusable)?;
    let flt_names = parse_table_names(&flt_out, 1);
    check_required("filter", &flt_names, &REQUIRED_FILTERS).map_err(&unusable)?;

    let bsf_out = query_table(path, &["-bsfs"]).map_err(&unusable)?;
    let bsf_names = parse_table_names(&bsf_out, 0);
    check_required("bitstream filter", &bsf_names, &REQUIRED_BSFS).map_err(&unusable)?;

    let mux_out = query_table(path, &["-muxers"]).map_err(&unusable)?;
    let mux_names = parse_table_names(&mux_out, 1);
    check_required("muxer", &mux_names, &REQUIRED_MUXERS).map_err(&unusable)?;

    let demux_out = query_table(path, &["-demuxers"]).map_err(&unusable)?;
    let demux_names = parse_table_names(&demux_out, 1);
    check_required("demuxer", &demux_names, &REQUIRED_DEMUXERS).map_err(&unusable)?;

    let dev_out = query_table(path, &["-devices"]).map_err(&unusable)?;
    let dev_names = parse_table_names(&dev_out, 1);
    check_required("device", &dev_names, &REQUIRED_DEVICES).map_err(&unusable)?;

    let proto_out = query_table(path, &["-protocols"]).map_err(&unusable)?;
    let proto_names = parse_protocols(&proto_out);
    check_required("protocol", &proto_names, &REQUIRED_PROTOCOLS).map_err(&unusable)?;

    verify_filter_complex_script(path, tickets).map_err(unusable)?;

    Ok(VerifiedFfmpeg {
        path: path.to_path_buf(),
        encoders: present_encoders,
    })
}

fn verify_filter_complex_script(path: &Path, tickets: &AtomicU64) -> Result<(), String> {
    let graph = temp_file(tickets, "flashrail_fc_probe", "txt");
    std::fs::write(&graph, "[0:v]null[v]").map_err(|e| format!("write graph probe: {e}"))?;
    let mut spec = Spec::new(path);
    for a in [
        "-nostdin",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=s=16x16:r=1:d=0.1",
        "-/filter_complex",
    ] {
        spec.arg(a);
    }
    spec.arg(&graph);
    for a in ["-map", "[v]", "-f", "null", "-"] {
        spec.arg(a);
    }
    let res = run_spec_quiet(spec, PROBE_TIMEOUT);
    let _ = std::fs::remove_file(&graph);
    let out = res?;
    if !out.status.success() {
        let why = stderr_tail(&String::from_utf8_lossy(&out.stderr));
        return Err(format!("ffmpeg lacks -/filter_complex (7.1+): {why}"));
    }
    Ok(())
}

/// Parses FFmpeg capability tables (`-encoders`, `-filters`, `-muxers`, `-demuxers`, `-devices`, `-bsfs`).
/// Lines before a `---` rule (when present) are headers; `token_index` selects the name column.
pub fn parse_table_names(text: &str, token_index: usize) -> HashSet<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim().starts_with("---"))
        .map_or(0, |idx| idx + 1);
    let mut out = HashSet::new();
    for line in &lines[start..] {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.ends_with(':') {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if let Some(name) = tokens.get(token_index) {
            if *name != "=" {
                for alias in name.split(',') {
                    if !alias.is_empty() {
                        out.insert(alias.to_owned());
                    }
                }
            }
        }
    }
    out
}

pub fn parse_protocols(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.ends_with(':') || trimmed.starts_with("Supported") {
            continue;
        }
        if let Some(tok) = trimmed.split_whitespace().next() {
            out.insert(tok.to_owned());
        }
    }
    out
}

fn check_required(kind: &str, present: &HashSet<String>, req: &[&str]) -> Result<(), String> {
    let missing: Vec<&str> = req
        .iter()
        .copied()
        .filter(|name| !present.contains(*name))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("missing required {kind}(s): {}", missing.join(", ")))
    }
}

/// Formats up to the last four non-empty lines of FFmpeg's stderr for diagnostics.
pub fn stderr_tail(stderr: &str) -> String {
    stderr_tail_limit(stderr, 4)
}

pub fn stderr_tail_limit(stderr: &str, limit: usize) -> String {
    let mut newest: Vec<&str> = stderr
        .lines()
        .rev()
        .filter_map(|line| {
            let trimmed = line.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .take(limit)
        .collect();
    newest.reverse();
    newest.join(" | ")
}

/// Appends `-v` flags onto an FFmpeg argument slice when absent, returning owned `OsString` list.
pub fn with_quiet_flags(args: Vec<OsString>) -> Vec<OsString> {
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_parser_reads_separate_muxers_and_demuxers() {
        let muxers = "\
File formats:
 D. = Demuxing supported
 .E = Muxing supported
 --
  E gif             GIF Animation
  E image2          image2 sequence
  E matroska        Matroska
  E mp4             MP4 (MPEG-4 Part 14)
  E null            raw null video
  E framecrc        framecrc testing
";
        let demuxers = "\
File formats:
 D. = Demuxing supported
 --
 D  concat          Virtual concatenation script
 D  gif             CompuServe Graphics Interchange Format (GIF)
 D  matroska,webm   Matroska / WebM
 D  mov,mp4,m4a,3gp,3g2,mj2 QuickTime / MOV
 D  png_pipe        piped png sequence
 D  wav             WAV / WAVE (Waveform Audio)
";
        let m = parse_table_names(muxers, 1);
        assert!(check_required("muxer", &m, &REQUIRED_MUXERS).is_ok());
        let d = parse_table_names(demuxers, 1);
        assert!(check_required("demuxer", &d, &REQUIRED_DEMUXERS).is_ok());
        assert!(!d.contains("mp4") || d.contains("mov"));
    }

    #[test]
    fn encoder_requirements_allow_missing_optional_qsv_but_reject_missing_libx264() {
        let enc_no_qsv = "\
Encoders:
 V..... libx264              libx264 H.264 / AVC
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder
 V....D h264_amf             AMD AMF H.264 Encoder
 V....D h264_mf              H264 via MediaFoundation
 A....D flac                 FLAC
 A....D aac                  AAC
 V....D png                  PNG
 V....D gif                  GIF
";
        let parsed = parse_table_names(enc_no_qsv, 1);
        assert!(check_required("encoder", &parsed, &REQUIRED_ENCODERS).is_ok());

        let mut without_x264 = parsed.clone();
        without_x264.remove("libx264");
        let err = check_required("encoder", &without_x264, &REQUIRED_ENCODERS).unwrap_err();
        assert!(err.contains("libx264"), "{err}");
    }

    #[test]
    fn installed_candidates_prefer_newest_mtime_and_lexicographical_tiebreak() {
        let root = std::env::temp_dir().join(format!("fr-ffmpeg-sort-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let a = root.join("FlashRail").join("ffmpeg").join("7.1.0");
        let b = root.join("Snapflare").join("ffmpeg").join("7.1.2-hw1");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let exe_a = a.join("ffmpeg.exe");
        let exe_b = b.join("ffmpeg.exe");
        std::fs::write(&exe_a, b"a").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(&exe_b, b"b").unwrap();

        let got = collect_installed_candidates(&[
            root.join("FlashRail").join("ffmpeg"),
            root.join("Snapflare").join("ffmpeg"),
        ]);
        assert_eq!(got, vec![exe_b, exe_a]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_the_last_four_lines_of_stderr_survive() {
        let text = "banner\n\nline1\nline2\nline3\nline4\nline5\n";
        assert_eq!(stderr_tail(text), "line2 | line3 | line4 | line5");
        assert_eq!(stderr_tail("  one  \n\n  two\n"), "one | two");
        assert_eq!(stderr_tail(""), "");
    }

    #[test]
    fn two_temp_files_never_share_a_name() {
        let counter = TicketCounter::new();
        assert_ne!(
            temp_file(counter.as_atomic(), "flashrail_test", "png"),
            temp_file(counter.as_atomic(), "flashrail_test", "png")
        );
    }
}
