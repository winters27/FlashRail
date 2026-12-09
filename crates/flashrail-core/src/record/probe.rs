//! Pure encoder ladder, probe cache model, hardware key fingerprinting, and output judges.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::record::args::ARGS_VERSION;
use crate::record::capture::DisplayMap;
use crate::record::contract::{even_dimension, EncoderKind, RecordArea, WallTime};

pub const CPU: EncoderKind = EncoderKind::Libx264;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rung {
    pub area: RecordArea,
    pub fps: u32,
    pub encoder: EncoderKind,
    pub size: (u32, u32),
    pub proven_at: WallTime,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindRecord {
    pub hw_sig: String,
    pub args_version: u32,
    pub encoder: EncoderKind,
    pub proven_at: WallTime,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheFile {
    pub hw_sig: String,
    pub args_version: u32,
    pub records: BTreeMap<String, KindRecord>,
    pub rungs: Vec<Rung>,
}

impl CacheFile {
    pub fn matches_env(&self, hw_sig: &str) -> bool {
        self.args_version == ARGS_VERSION && self.hw_sig == hw_sig
    }

    pub fn cached_encoder(&self, key: &str, hw_sig: &str) -> Option<EncoderKind> {
        if !self.matches_env(hw_sig) {
            return None;
        }
        self.records
            .get(key)
            .filter(|r| r.args_version == ARGS_VERSION && r.hw_sig == hw_sig)
            .map(|r| r.encoder)
    }
}

/// Ordered candidate H.264 encoders filtered to those present in verified FFmpeg.
pub fn candidates(ffmpeg_encoders: &[String], prefer_cpu: bool) -> Vec<EncoderKind> {
    if prefer_cpu {
        return vec![CPU];
    }
    let order = [
        EncoderKind::H264Nvenc,
        EncoderKind::H264Amf,
        EncoderKind::H264Qsv,
        EncoderKind::H264Mf,
        EncoderKind::Libx264,
    ];
    let mut out: Vec<EncoderKind> = order
        .into_iter()
        .filter(|enc| *enc == CPU || ffmpeg_encoders.iter().any(|e| e == enc.ffmpeg_name()))
        .collect();
    if !out.contains(&CPU) {
        out.push(CPU);
    }
    out
}

/// Generates decreasing test boxes (`source -> 1440 -> 1080 -> 720`) that keep aspect ratio.
pub fn ladder(source: (u32, u32)) -> Vec<(u32, u32)> {
    let base = (even_dimension(source.0), even_dimension(source.1));
    let mut boxes = vec![base];
    for target_short in [1440u32, 1080, 720] {
        let fitted = fitted_box(base, target_short);
        if !boxes.contains(&fitted) {
            boxes.push(fitted);
        }
    }
    boxes
}

pub fn fitted_box(source: (u32, u32), short_side: u32) -> (u32, u32) {
    let (w, h) = (even_dimension(source.0), even_dimension(source.1));
    let min_side = w.min(h);
    if min_side <= short_side || short_side == 0 {
        return (w, h);
    }
    let scale = f64::from(short_side) / f64::from(min_side);
    (
        even_dimension((f64::from(w) * scale).round() as u32),
        even_dimension((f64::from(h) * scale).round() as u32),
    )
}

pub fn judge_shape(got: (u32, u32), want: (u32, u32)) -> bool {
    got == (even_dimension(want.0), even_dimension(want.1))
}

pub fn judge_quality(frames: usize, expected_min: usize) -> bool {
    frames >= expected_min && frames > 0
}

pub fn judge_colour(luma_delta_max: u8) -> bool {
    luma_delta_max <= 16
}

pub fn judge_jitter(max_pts_gap_ms: u64, fps: u32) -> bool {
    let frame_ms = (1000 / u64::from(fps.max(1))).max(16);
    max_pts_gap_ms <= frame_ms * 4
}

/// Hardware + display + driver fingerprint parsed from Windows Registry and DXGI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HwFingerprint {
    pub text: String,
    pub hash_hex: String,
}

pub fn vendor_of(pnp_id: &str) -> Option<u32> {
    let lower = pnp_id.to_ascii_lowercase();
    let idx = lower.find("ven_")?;
    let hex = lower.get(idx + 4..idx + 8)?;
    u32::from_str_radix(hex, 16).ok()
}

pub fn outputs_h264(bytes: &[u8]) -> bool {
    // H264 FourCC in little/big byte layout inside MF OutputTypes REG_BINARY (`48 32 36 34` / `H264`)
    bytes.windows(4).any(|w| w == b"H264" || w == b"462H")
}

pub fn dll_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        p
    } else {
        PathBuf::from(r"C:\Windows\System32").join(trimmed)
    }
}

pub fn size_class(area: RecordArea, map: &DisplayMap) -> (u32, u32) {
    match area {
        RecordArea::All => {
            let b = map.virtual_bounds();
            (even_dimension(b.width), even_dimension(b.height))
        }
        RecordArea::Monitor => map
            .largest_monitor()
            .map(|(w, h)| (even_dimension(w), even_dimension(h)))
            .unwrap_or((1920, 1080)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_and_ladder_preserve_cpu_fallback_and_order() {
        let have = vec!["h264_nvenc".to_owned(), "libx264".to_owned()];
        assert_eq!(
            candidates(&have, false),
            vec![EncoderKind::H264Nvenc, EncoderKind::Libx264]
        );
        assert_eq!(candidates(&have, true), vec![EncoderKind::Libx264]);
        let l = ladder((2560, 1440));
        assert_eq!(l[0], (2560, 1440));
        assert!(l.contains(&(1920, 1080)));
        assert!(l.contains(&(1280, 720)));
    }

    #[test]
    fn vendor_and_h264_binary_parsers_match_registry_shapes() {
        assert_eq!(vendor_of(r"pci\ven_10de&dev_2208"), Some(0x10de));
        assert_eq!(vendor_of(r"PCI\VEN_8086&DEV_A780"), Some(0x8086));
        assert_eq!(vendor_of(r"root\basicdisplay"), None);
        assert!(outputs_h264(b"\x00\x01H264\x00"));
        assert!(!outputs_h264(b"\x00\x01HEVC\x00"));
    }
}
