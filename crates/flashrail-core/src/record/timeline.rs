//! Integer timebase arithmetic, keyframe seek solver, framecrc scan parsing, and finish output judges.

use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeBase {
    pub num: u32,
    pub den: u32,
}

impl TimeBase {
    pub const fn new(num: u32, den: u32) -> Self {
        Self { num, den }
    }

    pub fn ticks_to_us(self, ticks: u64) -> Option<u64> {
        if self.den == 0 {
            return None;
        }
        u64::try_from(
            (ticks as u128 * self.num as u128 * 1_000_000u128) / self.den as u128,
        )
        .ok()
    }

    pub fn us_to_ticks_floor(self, us: u64) -> Option<u64> {
        if self.num == 0 {
            return None;
        }
        u64::try_from(
            (us as u128 * self.den as u128) / (self.num as u128 * 1_000_000u128),
        )
        .ok()
    }
}

pub fn micros_text(us: u64) -> String {
    let secs = us / 1_000_000;
    let rem = us % 1_000_000;
    format!("{secs}.{rem:06}")
}

pub fn frames_text(frames: u64, fps: u32) -> String {
    if fps == 0 {
        return String::from("0.000000");
    }
    let us = (frames as u128 * 1_000_000u128) / fps as u128;
    micros_text(us as u64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub stream: usize,
    pub dts: i64,
    pub pts: i64,
    pub duration: i64,
    pub key: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    pub video: Vec<Packet>,
    pub sound: Vec<Vec<Packet>>,
}

impl Scan {
    /// Parses `ffmpeg -f framecrc -` text output into video and audio packet streams.
    pub fn read(text: &str) -> Result<Self, String> {
        let mut scan = Scan::default();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("#tb ") {
                let _ = rest;
                continue;
            }
            let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
            if parts.len() < 5 {
                continue;
            }
            let Ok(stream) = parts[0].parse::<usize>() else {
                continue;
            };
            let Ok(dts) = parts[1].parse::<i64>() else {
                continue;
            };
            let Ok(pts) = parts[2].parse::<i64>() else {
                continue;
            };
            let duration = parts[3].parse::<i64>().unwrap_or(1);
            let key = parts.last().is_some_and(|p| p.contains('K') || p.ends_with('K'));
            let pkt = Packet {
                stream,
                dts,
                pts,
                duration,
                key,
            };
            if stream == 0 {
                scan.video.push(pkt);
            } else {
                let track = stream - 1;
                while scan.sound.len() <= track {
                    scan.sound.push(Vec::new());
                }
                scan.sound[track].push(pkt);
            }
        }
        Ok(scan)
    }

    pub fn video_frames(&self) -> usize {
        self.video.len()
    }
}

/// Per-part trim and duration facts computed for `FinishArgs::graph`.
#[derive(Clone, Debug, PartialEq)]
pub struct PartFacts {
    pub cut_ticks: u32,
    pub length_secs: f64,
    pub audio_tracks: usize,
    pub video_frames: usize,
}

pub fn go_frame(fps: u32, go: Option<Duration>) -> u32 {
    let Some(delay) = go else {
        return 0;
    };
    let ticks = (delay.as_nanos() * u128::from(fps.max(1))) / 1_000_000_000u128;
    u32::try_from(ticks).unwrap_or(0)
}

pub fn go_key_text(cut_frame: u32, fps: u32) -> String {
    frames_text(u64::from(cut_frame), fps.max(1))
}

pub fn part_facts(scan: &Scan, fps: u32, go: Option<Duration>) -> PartFacts {
    let cut = go_frame(fps, go);
    let kept_frames = scan.video.len().saturating_sub(cut as usize);
    let length_secs = kept_frames as f64 / f64::from(fps.max(1));
    PartFacts {
        cut_ticks: cut,
        length_secs,
        audio_tracks: scan.sound.len(),
        video_frames: scan.video.len(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Good,
    MissingVideo,
    TooShort,
    AudioMissing,
}

pub fn judge_output(scan: &Scan, expected_min_frames: usize, expected_tracks: usize) -> Verdict {
    if scan.video.is_empty() {
        return Verdict::MissingVideo;
    }
    if scan.video.len() < expected_min_frames {
        return Verdict::TooShort;
    }
    if expected_tracks > 0 && scan.sound.len() < expected_tracks {
        return Verdict::AudioMissing;
    }
    Verdict::Good
}

pub fn judge_gif(scan: &Scan) -> Verdict {
    if scan.video.is_empty() {
        Verdict::MissingVideo
    } else {
        Verdict::Good
    }
}

pub fn judge_cut(before: &Scan, after: &Scan, cut_ticks: u32) -> bool {
    let expected = before.video.len().saturating_sub(cut_ticks as usize);
    after.video.len() >= expected.saturating_sub(2) && !after.video.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timebase_converts_micros_and_ticks_cleanly() {
        let tb = TimeBase::new(1, 30);
        assert_eq!(tb.ticks_to_us(30), Some(1_000_000));
        assert_eq!(tb.us_to_ticks_floor(500_000), Some(15));
        assert_eq!(micros_text(1_005_000), "1.005000");
        assert_eq!(frames_text(15, 30), "0.500000");
    }

    #[test]
    fn framecrc_scan_splits_video_and_audio_tracks() {
        let crc = "\
0, 0, 0, 1, 1024, 0x11223344
0, 1, 1, 1, 512, 0x55667788
1, 0, 0, 1024, 4096, 0xaaaa
2, 0, 0, 1024, 4096, 0xbbbb
";
        let scan = Scan::read(crc).unwrap();
        assert_eq!(scan.video.len(), 2);
        assert_eq!(scan.sound.len(), 2);
        let facts = part_facts(&scan, 30, Some(Duration::from_millis(34)));
        assert_eq!(facts.cut_ticks, 1);
        assert_eq!(judge_output(&scan, 1, 2), Verdict::Good);
    }
}
