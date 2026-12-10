//! Hardware encoder probe worker, registry GPU/MFT fingerprinting, and machine-local `StateDir`
//! resolution. Zero module-global statics (Rule 2): state is held by [`ProbeCacheState`] on `Core`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::ffmpeg::{run_spec_quiet, VerifiedFfmpeg};
use crate::record::args::ProbeArgs;
use crate::record::capture::read_display_map;
use crate::record::contract::{
    even_dimension, EncoderKind, ExitFlag, ProbeResult, ProbeStatus, RecordArea, StateDir,
    StateSub, WallTime, LOCAL_FOLDER,
};
use crate::record::probe::{
    candidates, outputs_h264, size_class, vendor_of, CacheFile, HwFingerprint, KindRecord, Rung,
    CPU,
};

const DISPLAY_CLASS_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
const MFT_VIDEO_ENCODER_KEY: &str =
    r"SOFTWARE\Microsoft\Windows Media Foundation\Platform\VideoEncoders";

/// Per-core encoder probe state and cache (zero Rule 2 statics).
#[derive(Debug, Default)]
pub struct ProbeCacheState {
    in_memory: Mutex<Option<CacheFile>>,
    force_next: AtomicBool,
}

impl ProbeCacheState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cached(&self, cache_key: &str, hw_sig: &str) -> Option<EncoderKind> {
        let guard = self.in_memory.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .as_ref()
            .and_then(|c| c.cached_encoder(cache_key, hw_sig))
    }

    pub fn store(&self, cache_dir: &Path, cache_key: &str, hw_sig: &str, encoder: EncoderKind) {
        let mut guard = self.in_memory.lock().unwrap_or_else(|p| p.into_inner());
        let cache = guard.get_or_insert_with(|| load_cache_file(cache_dir).unwrap_or_default());
        if !cache.matches_env(hw_sig) {
            cache.hw_sig = hw_sig.to_owned();
            cache.args_version = crate::record::args::ARGS_VERSION;
            cache.records.clear();
            cache.rungs.clear();
        }
        cache.records.insert(
            cache_key.to_owned(),
            KindRecord {
                hw_sig: hw_sig.to_owned(),
                args_version: crate::record::args::ARGS_VERSION,
                encoder,
                proven_at: WallTime::now(),
            },
        );
        let _ = write_cache_file(cache_dir, cache);
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.in_memory.lock() {
            *guard = None;
        }
        self.force_next.store(true, Ordering::SeqCst);
    }

    pub fn clear_and_delete(&self, probe_dir: &Path) {
        self.clear();
        let _ = std::fs::remove_file(cache_path(probe_dir));
    }

    fn take_force_reprobe(&self) -> bool {
        self.force_next.swap(false, Ordering::SeqCst)
    }
}

/// Opens or creates `%LOCALAPPDATA%\FlashRail` as [`StateDir`], or `<root>` in tests.
pub fn resolve_state_dir(override_dir: Option<&Path>) -> Result<StateDir, String> {
    let dir = match override_dir {
        Some(p) => p.to_path_buf(),
        None => {
            let local = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| "LOCALAPPDATA is not set".to_owned())?;
            local.join(LOCAL_FOLDER)
        }
    };
    state_at(&dir)
}

/// Creates sub-folders inside `path` and returns a [`StateDir`] whose OS handle drops cleanly.
pub fn state_at(path: &Path) -> Result<StateDir, String> {
    std::fs::create_dir_all(path).map_err(|e| format!("state dir unavailable: {e}"))?;
    for sub in [
        StateSub::RecWork,
        StateSub::Journal,
        StateSub::Held,
        StateSub::Places,
        StateSub::Probe,
        StateSub::GifWork,
    ] {
        std::fs::create_dir_all(path.join(sub.folder()))
            .map_err(|e| format!("state subdir {}: {e}", sub.folder()))?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use std::os::windows::io::FromRawHandle as _;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_LIST_DIRECTORY.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|e| format!("open state dir handle: {e}"))?;
        let owned = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle.0) };
        Ok(StateDir::from_parts(path.to_path_buf(), Some(owned), true))
    }
    #[cfg(not(windows))]
    {
        Ok(StateDir::from_parts(path.to_path_buf(), true))
    }
}

/// Reads the live display adapter + MFT encoder hardware fingerprint from the Windows Registry.
pub fn read_hw_fingerprint() -> HwFingerprint {
    let mut lines = Vec::new();
    #[cfg(windows)]
    {
        read_display_registry(&mut lines);
        read_mft_registry(&mut lines);
    }
    let map = read_display_map();
    for a in &map.adapters {
        lines.push(format!(
            "adapter {:04x}:{:04x} {} ({} out)",
            a.vendor_id,
            a.device_id,
            a.name,
            a.outputs.len()
        ));
    }
    let (w, h) = size_class(RecordArea::Monitor, &map);
    lines.push(format!("monitor_box {}x{}", w, h));
    let text = lines.join("\n");
    let digest = Sha256::digest(text.as_bytes());
    let mut hash_hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(hash_hex, "{b:02x}");
    }
    HwFingerprint { text, hash_hex }
}

#[cfg(windows)]
fn read_display_registry(out: &mut Vec<String>) {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let Some(root) = RegKey::open(HKEY_LOCAL_MACHINE, DISPLAY_CLASS_KEY) else {
        return;
    };
    for sub in root.subkeys() {
        let Some(k) = RegKey::open(HKEY_LOCAL_MACHINE, &format!(r"{DISPLAY_CLASS_KEY}\{sub}"))
        else {
            continue;
        };
        let desc = k.string("DriverDesc").unwrap_or_default();
        let ver = k.string("DriverVersion").unwrap_or_default();
        let match_id = k.string("MatchingDeviceId").unwrap_or_default();
        if !desc.is_empty() || !match_id.is_empty() {
            let ven = vendor_of(&match_id).map_or_else(String::new, |v| format!("{v:04x}"));
            out.push(format!("drv {sub}: {desc} | {ver} | ven={ven}"));
        }
    }
}

#[cfg(windows)]
fn read_mft_registry(out: &mut Vec<String>) {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let Some(root) = RegKey::open(HKEY_LOCAL_MACHINE, MFT_VIDEO_ENCODER_KEY) else {
        return;
    };
    for sub in root.subkeys() {
        let Some(k) = RegKey::open(
            HKEY_LOCAL_MACHINE,
            &format!(r"{MFT_VIDEO_ENCODER_KEY}\{sub}"),
        ) else {
            continue;
        };
        if let Some(bytes) = k.binary("OutputTypes") {
            if outputs_h264(&bytes) {
                out.push(format!("mft h264: {sub}"));
            }
        }
    }
}

#[cfg(windows)]
struct RegKey(windows::Win32::System::Registry::HKEY);

#[cfg(windows)]
impl RegKey {
    fn open(root: windows::Win32::System::Registry::HKEY, sub: &str) -> Option<Self> {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{RegOpenKeyExW, HKEY, KEY_READ};
        let w: Vec<u16> = std::ffi::OsStr::new(sub).encode_wide().chain([0]).collect();
        let mut h = HKEY::default();
        let st = unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), None, KEY_READ, &mut h) };
        (st == ERROR_SUCCESS).then_some(Self(h))
    }

    fn subkeys(&self) -> Vec<String> {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::RegEnumKeyExW;
        let mut out = Vec::new();
        for idx in 0u32.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let st = unsafe {
                RegEnumKeyExW(
                    self.0,
                    idx,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if st != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        out
    }

    fn string(&self, name: &str) -> Option<String> {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
        let w: Vec<u16> = std::ffi::OsStr::new(name).encode_wide().chain([0]).collect();
        let mut buf = [0u16; 512];
        let mut bytes = (buf.len() * 2) as u32;
        let st = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(w.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if st != ERROR_SUCCESS {
            return None;
        }
        let units = (bytes as usize / 2).min(buf.len());
        let s = &buf[..units];
        let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        Some(String::from_utf16_lossy(&s[..end]))
    }

    fn binary(&self, name: &str) -> Option<Vec<u8>> {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_BINARY};
        let w: Vec<u16> = std::ffi::OsStr::new(name).encode_wide().chain([0]).collect();
        let mut bytes = 0u32;
        let st = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(w.as_ptr()),
                RRF_RT_REG_BINARY,
                None,
                None,
                Some(&mut bytes),
            )
        };
        if st != ERROR_SUCCESS || bytes == 0 || bytes > 64 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; bytes as usize];
        let st = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(w.as_ptr()),
                RRF_RT_REG_BINARY,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        (st == ERROR_SUCCESS).then_some(buf)
    }
}

#[cfg(windows)]
impl Drop for RegKey {
    fn drop(&mut self) {
        use windows::Win32::System::Registry::RegCloseKey;
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// Probes and caches the best working H.264 encoder for `area`/`prefer_cpu`.
pub fn pick_encoder(
    ffmpeg: &VerifiedFfmpeg,
    cache_state: &ProbeCacheState,
    state_root: &Path,
    area: RecordArea,
    size: (u32, u32),
    prefer_cpu: bool,
    exit: &ExitFlag,
) -> ProbeResult {
    if exit.is_set() {
        return ProbeResult {
            encoder: CPU,
            status: ProbeStatus::Failed,
        };
    }
    let hw = read_hw_fingerprint();
    let probe_dir = state_root.join(StateSub::Probe.folder());
    let key = format!(
        "{:?}:{}x{}:cpu={}",
        area,
        even_dimension(size.0),
        even_dimension(size.1),
        prefer_cpu
    );

    let forced = cache_state.take_force_reprobe();
    if forced {
        let _ = std::fs::remove_file(cache_path(&probe_dir));
    } else {
        if let Some(cached) = cache_state.cached(&key, &hw.hash_hex) {
            if ffmpeg.has_encoder(cached.ffmpeg_name()) {
                return ProbeResult {
                    encoder: cached,
                    status: ProbeStatus::Cached,
                };
            }
        }
        if let Some(disk_cache) = load_cache_file(&probe_dir) {
            if let Some(cached) = disk_cache.cached_encoder(&key, &hw.hash_hex) {
                if ffmpeg.has_encoder(cached.ffmpeg_name()) {
                    cache_state.store(&probe_dir, &key, &hw.hash_hex, cached);
                    return ProbeResult {
                        encoder: cached,
                        status: ProbeStatus::Cached,
                    };
                }
            }
        }
    }

    for enc in candidates(&ffmpeg.encoders, prefer_cpu) {
        if exit.is_set() {
            return ProbeResult {
                encoder: CPU,
                status: ProbeStatus::Failed,
            };
        }
        if enc == CPU || probe_one_encoder(ffmpeg, enc, (256, 256)) {
            cache_state.store(&probe_dir, &key, &hw.hash_hex, enc);
            return ProbeResult {
                encoder: enc,
                status: ProbeStatus::Fresh,
            };
        }
    }
    ProbeResult {
        encoder: CPU,
        status: ProbeStatus::Failed,
    }
}

/// Verifies a single H.264 encoder by encoding 3 black/test frames to null output.
pub fn probe_one_encoder(ffmpeg: &VerifiedFfmpeg, enc: EncoderKind, size: (u32, u32)) -> bool {
    let mut spec = crate::ffmpeg::quiet_spec(ffmpeg);
    let args = ProbeArgs::build(enc, crate::record::contract::RecordQuality::Balanced, size);
    spec.args(args);
    run_spec_quiet(spec, Duration::from_secs(4)).is_ok_and(|out| out.status.success())
}

/// Runs a multi-rung encoder benchmark on verified FFmpeg (`ladder` boxes).
pub fn run_ladder(ffmpeg: &VerifiedFfmpeg, area: RecordArea, source: (u32, u32)) -> Vec<Rung> {
    let mut out = Vec::new();
    let encs = candidates(&ffmpeg.encoders, false);
    for size in crate::record::probe::ladder(source) {
        for &enc in &encs {
            if probe_one_encoder(ffmpeg, enc, size) {
                out.push(Rung {
                    area,
                    fps: 60,
                    encoder: enc,
                    size,
                    proven_at: WallTime::now(),
                });
                break;
            }
        }
    }
    out
}

fn cache_path(probe_dir: &Path) -> PathBuf {
    probe_dir.join("probe-cache.json")
}

pub fn load_cache_file(probe_dir: &Path) -> Option<CacheFile> {
    let raw = std::fs::read_to_string(cache_path(probe_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn write_cache_file(probe_dir: &Path, cache: &CacheFile) -> Result<(), String> {
    std::fs::create_dir_all(probe_dir).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(cache).map_err(|e| e.to_string())?;
    let dest = cache_path(probe_dir);
    let serial = AtomicU64::new(0);
    crate::atomic_file::write_atomic_with(&serial, &dest, &bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_dir_drops_handle_cleanly_before_folder_removal() {
        let dir = std::env::temp_dir().join(format!("fr-state-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = state_at(&dir).unwrap();
        assert!(state.path().join(StateSub::Journal.folder()).is_dir());
        assert!(state.path().join(StateSub::Probe.folder()).is_dir());
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cache_file_honors_hw_sig_and_args_version() {
        let dir = std::env::temp_dir().join(format!("fr-probe-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = ProbeCacheState::new();
        state.store(&dir, "Monitor:1920x1080:cpu=false", "sig1", EncoderKind::H264Nvenc);
        assert_eq!(
            state.cached("Monitor:1920x1080:cpu=false", "sig1"),
            Some(EncoderKind::H264Nvenc)
        );
        assert_eq!(state.cached("Monitor:1920x1080:cpu=false", "sig2"), None);
        let disk = load_cache_file(&dir).unwrap();
        assert_eq!(
            disk.cached_encoder("Monitor:1920x1080:cpu=false", "sig1"),
            Some(EncoderKind::H264Nvenc)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_forces_fresh_probe_ignoring_stale_on_disk_cache() {
        let root = std::env::temp_dir().join(format!("fr-probe-reprobe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let probe_dir = root.join(StateSub::Probe.folder());
        let hw = read_hw_fingerprint();
        let key = "Monitor:256x256:cpu=true";

        let seed = ProbeCacheState::new();
        seed.store(&probe_dir, key, &hw.hash_hex, EncoderKind::H264Nvenc);
        assert!(cache_path(&probe_dir).is_file());

        let ffmpeg = VerifiedFfmpeg::with_encoders(
            PathBuf::from("ffmpeg.exe"),
            vec!["h264_nvenc".to_owned(), "libx264".to_owned()],
        );
        let exit = ExitFlag::new();

        let state = ProbeCacheState::new();
        let from_disk = pick_encoder(
            &ffmpeg,
            &state,
            &root,
            RecordArea::Monitor,
            (256, 256),
            true,
            &exit,
        );
        assert_eq!(from_disk.status, ProbeStatus::Cached);
        assert_eq!(from_disk.encoder, EncoderKind::H264Nvenc);

        state.clear();
        let fresh = pick_encoder(
            &ffmpeg,
            &state,
            &root,
            RecordArea::Monitor,
            (256, 256),
            true,
            &exit,
        );
        assert_eq!(fresh.status, ProbeStatus::Fresh);
        assert_eq!(fresh.encoder, EncoderKind::Libx264);

        let rewritten = load_cache_file(&probe_dir).expect("rewritten disk cache");
        assert_eq!(
            rewritten.cached_encoder(key, &hw.hash_hex),
            Some(EncoderKind::Libx264)
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
