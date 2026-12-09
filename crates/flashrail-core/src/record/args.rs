//! FFmpeg CLI and `-/filter_complex` argument builders across probe, record, scan, finish,
//! cut, GIF palette conversion, and annotation burn.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::record::capture::{Capture, DdaInput, Rotation};
use crate::record::contract::{
    even_dimension, EncoderKind, RecId, RecordArea, RecordFormat, RecordQuality, RecordSize,
};

pub const ARGS_VERSION: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Track {
    Mic,
    Sys,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundIn {
    pub track: Track,
    pub pipe: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodeFacts {
    pub encoder: EncoderKind,
    pub hw_verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub area: RecordArea,
    pub fps: u32,
    pub size: RecordSize,
    pub quality: RecordQuality,
    pub encoder: EncoderKind,
    pub proven: EncodeFacts,
    pub format: RecordFormat,
    pub tracks: bool,
    pub kbps: u32,
    pub cursor: bool,
    pub gif_fps: u32,
    pub gif_width: u32,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            area: RecordArea::Monitor,
            fps: 60,
            size: RecordSize::Source,
            quality: RecordQuality::Balanced,
            encoder: EncoderKind::Libx264,
            proven: EncodeFacts {
                encoder: EncoderKind::Libx264,
                hw_verified: false,
            },
            format: RecordFormat::Mp4,
            tracks: false,
            kbps: 160,
            cursor: true,
            gif_fps: 15,
            gif_width: 1280,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub id: RecId,
    pub part: u32,
    pub base_wall_us: u64,
    pub go: Option<Duration>,
    pub work: PathBuf,
    pub graph: PathBuf,
    pub size: Option<(u32, u32)>,
}

impl Run {
    pub fn sound_graph(&self) -> PathBuf {
        let name = self
            .graph
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("graph.txt");
        self.graph.with_file_name(format!("sound-{name}"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sources {
    pub capture: Capture,
    pub sound: Vec<SoundIn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Names {
    pub output_dir: PathBuf,
    pub stem: String,
}

pub struct RecordArgs;

impl RecordArgs {
    pub fn graphs(profile: &Profile, run: &Run, sources: &Sources) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        out.push((run.graph.clone(), Self::graph(profile, run, sources)));
        if let Some(sg) = Self::sound_graph(sources, profile) {
            out.push((run.sound_graph(), sg));
        }
        out
    }

    pub fn graph(profile: &Profile, run: &Run, sources: &Sources) -> String {
        let target_fps = profile.fps.clamp(1, 60);
        let (out_w, out_h) = run.size.unwrap_or_else(|| scaled_size(sources.capture.size(), profile.size));
        let mut g = String::new();
        match &sources.capture {
            Capture::Gdigrab { .. } => {
                let _ = write!(
                    g,
                    "[0:v]fps={target_fps},scale={out_w}:{out_h}:flags=lanczos,pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p[v]"
                );
            }
            Capture::Ddagrab { crop, inputs, .. } => {
                if inputs.len() == 1 {
                    let inp = &inputs[0];
                    let mut chain = String::from("[0:v]hwdownload,format=bgra");
                    if let Some(tr) = inp.rotation.ffmpeg_transpose() {
                        let _ = write!(chain, ",{tr}");
                    }
                    if let Some(c) = crop {
                        let _ = write!(chain, ",crop={}:{}:{}:{}", c.width, c.height, c.left, c.top);
                    }
                    let _ = write!(
                        chain,
                        ",fps={target_fps},scale={out_w}:{out_h}:flags=lanczos,pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p[v]"
                    );
                    g.push_str(&chain);
                } else {
                    let mut stack_labels = Vec::with_capacity(inputs.len());
                    let mut layout_parts = Vec::with_capacity(inputs.len());
                    for (idx, inp) in inputs.iter().enumerate() {
                        let lbl = format!("[m{idx}]");
                        let _ = write!(g, "[{idx}:v]hwdownload,format=bgra");
                        if let Some(tr) = inp.rotation.ffmpeg_transpose() {
                            let _ = write!(g, ",{tr}");
                        }
                        if let Some(gb) = inp.grab {
                            let _ = write!(g, ",crop={}:{}:{}:{}", gb.width, gb.height, gb.left, gb.top);
                        }
                        let _ = write!(g, ",settb=AVTB,fps={target_fps}{lbl};");
                        stack_labels.push(lbl);
                        layout_parts.push(format!("{}_{}", inp.at.0.max(0), inp.at.1.max(0)));
                    }
                    let joined = stack_labels.join("");
                    let layout = layout_parts.join("|");
                    let _ = write!(
                        g,
                        "{joined}xstack=inputs={}:layout={layout}:fill=black[st];[st]scale={out_w}:{out_h}:flags=lanczos,pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p[v]",
                        inputs.len()
                    );
                }
            }
        }
        g
    }

    pub fn sound_graph(sources: &Sources, profile: &Profile) -> Option<String> {
        if sources.sound.is_empty() {
            return None;
        }
        let video_inputs = match &sources.capture {
            Capture::Gdigrab { .. } => 1,
            Capture::Ddagrab { inputs, .. } => inputs.len().max(1),
        };
        if profile.tracks && sources.sound.len() > 1 {
            let mut chains = Vec::with_capacity(sources.sound.len());
            for (idx, _) in sources.sound.iter().enumerate() {
                let in_idx = video_inputs + idx;
                chains.push(format!(
                    "[{in_idx}:a]aresample=48000,alimiter=limit=0.95[a{idx}]"
                ));
            }
            Some(chains.join(";"))
        } else if sources.sound.len() == 1 {
            Some(format!(
                "[{video_inputs}:a]aresample=48000,alimiter=limit=0.95[a0]"
            ))
        } else {
            let inputs: String = (0..sources.sound.len())
                .map(|i| format!("[{}:a]", video_inputs + i))
                .collect();
            Some(format!(
                "{inputs}amix=inputs={}:duration=longest:dropout_transition=0:normalize=0,aresample=48000,alimiter=limit=0.95[a0]",
                sources.sound.len()
            ))
        }
    }

    pub fn build(profile: &Profile, run: &Run, sources: &Sources) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        let push = |a: &mut Vec<OsString>, s: &str| a.push(OsString::from(s));

        push(&mut args, "-y");
        push(&mut args, "-hide_banner");
        push(&mut args, "-v");
        push(&mut args, "verbose");

        let fps = profile.fps.clamp(1, 60).to_string();
        match &sources.capture {
            Capture::Gdigrab { region, .. } => {
                push(&mut args, "-f");
                push(&mut args, "gdigrab");
                push(&mut args, "-framerate");
                push(&mut args, &fps);
                push(&mut args, "-draw_mouse");
                push(&mut args, if profile.cursor { "1" } else { "0" });
                if let Some(r) = region {
                    push(&mut args, "-offset_x");
                    push(&mut args, &r.left.to_string());
                    push(&mut args, "-offset_y");
                    push(&mut args, &r.top.to_string());
                    push(&mut args, "-video_size");
                    push(
                        &mut args,
                        &format!("{}x{}", even_dimension(r.width), even_dimension(r.height)),
                    );
                }
                push(&mut args, "-i");
                push(&mut args, "desktop");
            }
            Capture::Ddagrab {
                adapter, inputs, ..
            } => {
                for inp in inputs {
                    push(&mut args, "-f");
                    push(&mut args, "lavfi");
                    push(&mut args, "-i");
                    let draw = if profile.cursor { 1 } else { 0 };
                    let idx = *adapter;
                    let out_idx = inp.output;
                    push(
                        &mut args,
                        &format!(
                            "ddagrab=output_idx={out_idx}:draw_mouse={draw}:framerate={fps}:dup_frames=0:offset_x={}:offset_y={}",
                            0, idx
                        ),
                    );
                }
            }
        }

        for s in &sources.sound {
            push(&mut args, "-f");
            push(&mut args, "wav");
            push(&mut args, "-max_size");
            push(&mut args, "4096");
            push(&mut args, "-i");
            push(&mut args, &s.pipe);
        }

        push(&mut args, "-/filter_complex");
        args.push(run.graph.as_os_str().to_os_string());
        if Self::sound_graph(sources, profile).is_some() {
            push(&mut args, "-/filter_complex");
            args.push(run.sound_graph().as_os_str().to_os_string());
        }

        push(&mut args, "-map");
        push(&mut args, "[v]");
        if !sources.sound.is_empty() {
            let count = if profile.tracks && sources.sound.len() > 1 {
                sources.sound.len()
            } else {
                1
            };
            for i in 0..count {
                push(&mut args, "-map");
                push(&mut args, &format!("[a{i}]"));
            }
        }

        let (w, h) = run.size.unwrap_or_else(|| scaled_size(sources.capture.size(), profile.size));
        let enc = effective_encoder(profile.encoder, (w, h));
        append_video_codec(&mut args, enc, profile.quality, &fps);

        if !sources.sound.is_empty() {
            push(&mut args, "-c:a");
            push(&mut args, "flac");
        }

        push(&mut args, "-f");
        push(&mut args, "matroska");
        args.push(run.work.as_os_str().to_os_string());
        args
    }

    pub fn identity(
        _profile: &Profile,
        _run: &Run,
        sources: &Sources,
    ) -> Option<crate::record::capture::Identity> {
        let Capture::Ddagrab { ids, inputs, .. } = &sources.capture else {
            return None;
        };
        Some(crate::record::capture::Identity {
            ids: *ids,
            inputs: inputs
                .iter()
                .map(|i| crate::record::capture::IdentityInput {
                    output: i.output,
                    texture: i.texture,
                })
                .collect(),
        })
    }
}

pub fn scaled_size(raw: (u32, u32), preset: RecordSize) -> (u32, u32) {
    let (w, h) = (even_dimension(raw.0), even_dimension(raw.1));
    let Some(short) = preset.short_side() else {
        return (w, h);
    };
    let min_side = w.min(h);
    if min_side <= short {
        return (w, h);
    }
    let scale = f64::from(short) / f64::from(min_side);
    let nw = even_dimension((f64::from(w) * scale).round() as u32);
    let nh = even_dimension((f64::from(h) * scale).round() as u32);
    (nw, nh)
}

fn effective_encoder(requested: EncoderKind, size: (u32, u32)) -> EncoderKind {
    if requested.hardware() && (size.0 < 160 || size.1 < 64) {
        EncoderKind::Libx264
    } else {
        requested
    }
}

fn append_video_codec(
    args: &mut Vec<OsString>,
    enc: EncoderKind,
    quality: RecordQuality,
    fps: &str,
) {
    let push = |a: &mut Vec<OsString>, s: &str| a.push(OsString::from(s));
    let q = quality.crf().to_string();
    push(args, "-c:v");
    push(args, enc.ffmpeg_name());
    push(args, "-pix_fmt");
    push(args, enc.pixel_format());
    push(args, "-g");
    push(args, fps);

    match enc {
        EncoderKind::H264Nvenc => {
            push(args, "-preset");
            push(args, "p4");
            push(args, "-rc");
            push(args, "vbr");
            push(args, "-cq");
            push(args, &q);
        }
        EncoderKind::H264Amf => {
            push(args, "-quality");
            push(args, "balanced");
            push(args, "-rc");
            push(args, "cqp");
            push(args, "-qp_p");
            push(args, &q);
        }
        EncoderKind::H264Qsv => {
            push(args, "-preset");
            push(args, "veryfast");
            push(args, "-global_quality");
            push(args, &q);
        }
        EncoderKind::H264Mf => {
            push(args, "-rate_control");
            push(args, "quality");
            push(args, "-quality");
            push(args, "80");
        }
        EncoderKind::Libx264 => {
            push(args, "-preset");
            push(args, "veryfast");
            push(args, "-crf");
            push(args, &q);
        }
    }
}

pub struct ProbeArgs;

impl ProbeArgs {
    pub fn build(encoder: EncoderKind, quality: RecordQuality, size: (u32, u32)) -> Vec<OsString> {
        let mut args = Vec::new();
        for s in [
            "-y",
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
        ] {
            args.push(OsString::from(s));
        }
        args.push(OsString::from(format!(
            "testsrc2=s={}x{}:r=30:d=0.2",
            even_dimension(size.0),
            even_dimension(size.1)
        )));
        append_video_codec(&mut args, encoder, quality, "30");
        args.push(OsString::from("-frames:v"));
        args.push(OsString::from("3"));
        args.push(OsString::from("-f"));
        args.push(OsString::from("null"));
        args.push(OsString::from("-"));
        args
    }
}

pub struct ScanArgs;

impl ScanArgs {
    pub fn build(input: &Path) -> Vec<OsString> {
        let mut args = Vec::new();
        for s in ["-hide_banner", "-nostdin", "-v", "error", "-i"] {
            args.push(OsString::from(s));
        }
        args.push(input.as_os_str().to_os_string());
        for s in ["-map", "0:v?", "-map", "0:a?", "-f", "framecrc", "-"] {
            args.push(OsString::from(s));
        }
        args
    }
}

pub struct CutArgs;

impl CutArgs {
    pub fn build(input: &Path, ticks_before_key: u32, key_text: &str, out: &Path) -> Vec<OsString> {
        let mut args = Vec::new();
        for s in ["-y", "-hide_banner", "-nostdin", "-v", "error", "-ss"] {
            args.push(OsString::from(s));
        }
        args.push(OsString::from(key_text));
        args.push(OsString::from("-i"));
        args.push(input.as_os_str().to_os_string());
        args.push(OsString::from("-vf"));
        args.push(OsString::from(format!(
            "select=gte(n\\,{ticks_before_key}),setpts=PTS-STARTPTS"
        )));
        args.push(OsString::from("-af"));
        args.push(OsString::from("asetpts=PTS-STARTPTS"));
        for s in ["-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-c:a", "flac"] {
            args.push(OsString::from(s));
        }
        args.push(out.as_os_str().to_os_string());
        args
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct JoinPart {
    pub path: PathBuf,
    pub cut_ticks: u32,
    pub length_secs: f64,
    pub audio_tracks: usize,
}

pub fn concat_list(parts: &[PathBuf]) -> String {
    let mut out = String::new();
    for p in parts {
        let escaped = p.to_string_lossy().replace('\'', r"'\''");
        let _ = writeln!(out, "file '{escaped}'");
    }
    out
}

pub struct FinishArgs;

impl FinishArgs {
    /// Builds the `-/filter_complex` script combining recorded parts cleanly, applying per-piece
    /// `cut_ticks` trimming on `[i:v:0]` and `anullsrc` synthesis for missing audio tracks.
    pub fn graph(parts: &[JoinPart], target_tracks: usize) -> String {
        let mut g = String::new();
        let mut concat_inputs = String::new();
        for (idx, part) in parts.iter().enumerate() {
            let v_lbl = format!("[v{idx}]");
            if part.cut_ticks > 0 {
                let _ = write!(
                    g,
                    "[{idx}:v:0]trim=start_frame={},setpts=PTS-STARTPTS{v_lbl};",
                    part.cut_ticks
                );
            } else {
                let _ = write!(g, "[{idx}:v:0]setpts=PTS-STARTPTS{v_lbl};");
            }
            concat_inputs.push_str(&v_lbl);

            for tr in 0..target_tracks {
                let a_lbl = format!("[a{idx}_{tr}]");
                if tr < part.audio_tracks {
                    let _ = write!(
                        g,
                        "[{idx}:a:{tr}]asetpts=PTS-STARTPTS,aresample=48000{a_lbl};"
                    );
                } else {
                    let len = part.length_secs.max(0.001);
                    let _ = write!(
                        g,
                        "anullsrc=r=48000:cl=stereo:d={len:.6},aresample=48000{a_lbl};"
                    );
                }
                concat_inputs.push_str(&a_lbl);
            }
        }
        let mut out_pins = String::from("[outv]");
        for tr in 0..target_tracks {
            let _ = write!(out_pins, "[outa{tr}]");
        }
        let _ = write!(
            g,
            "{concat_inputs}concat=n={}:v=1:a={target_tracks}{out_pins}",
            parts.len()
        );
        g
    }

    pub fn build(
        parts: &[JoinPart],
        target_tracks: usize,
        graph_file: &Path,
        kbps: u32,
        format: RecordFormat,
        out: &Path,
    ) -> Vec<OsString> {
        let mut args = Vec::new();
        for s in ["-y", "-hide_banner", "-nostdin", "-v", "error"] {
            args.push(OsString::from(s));
        }
        for part in parts {
            args.push(OsString::from("-i"));
            args.push(part.path.as_os_str().to_os_string());
        }
        args.push(OsString::from("-/filter_complex"));
        args.push(graph_file.as_os_str().to_os_string());
        args.push(OsString::from("-map"));
        args.push(OsString::from("[outv]"));
        for tr in 0..target_tracks {
            args.push(OsString::from("-map"));
            args.push(OsString::from(format!("[outa{tr}]")));
        }
        args.push(OsString::from("-c:v"));
        args.push(OsString::from("libx264"));
        args.push(OsString::from("-preset"));
        args.push(OsString::from("veryfast"));
        args.push(OsString::from("-crf"));
        args.push(OsString::from("18"));
        args.push(OsString::from("-pix_fmt"));
        args.push(OsString::from("yuv420p"));
        if target_tracks > 0 {
            args.push(OsString::from("-c:a"));
            if format == RecordFormat::Mkv {
                args.push(OsString::from("flac"));
            } else {
                args.push(OsString::from("aac"));
                args.push(OsString::from("-b:a"));
                args.push(OsString::from(format!("{kbps}k")));
            }
        }
        match format {
            RecordFormat::Mp4 | RecordFormat::Gif => {
                args.push(OsString::from("-movflags"));
                args.push(OsString::from("+faststart"));
                args.push(OsString::from("-f"));
                args.push(OsString::from("mp4"));
            }
            RecordFormat::Mkv => {
                args.push(OsString::from("-f"));
                args.push(OsString::from("matroska"));
            }
        }
        args.push(out.as_os_str().to_os_string());
        args
    }
}

pub struct GifArgs;

impl GifArgs {
    pub fn palette_graph(fps: u32, width: u32) -> String {
        let fps = fps.clamp(5, 30);
        if width > 0 {
            format!("fps={fps},scale={width}:-1:flags=lanczos,palettegen=stats_mode=diff[p]")
        } else {
            format!("fps={fps},palettegen=stats_mode=diff[p]")
        }
    }

    pub fn render_graph(fps: u32, width: u32) -> String {
        let fps = fps.clamp(5, 30);
        if width > 0 {
            format!(
                "[0:v]fps={fps},scale={width}:-1:flags=lanczos[x];[x][1:v]paletteuse=dither=sierra2_4a[g]"
            )
        } else {
            format!("[0:v]fps={fps}[x];[x][1:v]paletteuse=dither=sierra2_4a[g]")
        }
    }

    pub fn pass1(input: &Path, graph_file: &Path, palette_png: &Path) -> Vec<OsString> {
        let mut args = Vec::new();
        for s in ["-y", "-hide_banner", "-nostdin", "-v", "error", "-i"] {
            args.push(OsString::from(s));
        }
        args.push(input.as_os_str().to_os_string());
        args.push(OsString::from("-/filter_complex"));
        args.push(graph_file.as_os_str().to_os_string());
        args.push(OsString::from("-map"));
        args.push(OsString::from("[p]"));
        args.push(palette_png.as_os_str().to_os_string());
        args
    }

    pub fn pass2(
        input: &Path,
        palette_png: &Path,
        graph_file: &Path,
        out_gif: &Path,
    ) -> Vec<OsString> {
        let mut args = Vec::new();
        for s in ["-y", "-hide_banner", "-nostdin", "-v", "error", "-i"] {
            args.push(OsString::from(s));
        }
        args.push(input.as_os_str().to_os_string());
        args.push(OsString::from("-i"));
        args.push(palette_png.as_os_str().to_os_string());
        args.push(OsString::from("-/filter_complex"));
        args.push(graph_file.as_os_str().to_os_string());
        args.push(OsString::from("-map"));
        args.push(OsString::from("[g]"));
        args.push(OsString::from("-f"));
        args.push(OsString::from("gif"));
        args.push(out_gif.as_os_str().to_os_string());
        args
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OverlayWindow {
    pub path: PathBuf,
    pub start_secs: f32,
    pub end_secs: Option<f32>,
}

pub struct BurnArgs;

impl BurnArgs {
    pub fn graph(overlays: &[OverlayWindow]) -> String {
        if overlays.is_empty() {
            return String::from("[0:v]null[vout]");
        }
        let mut g = String::new();
        let mut current = String::from("[0:v]");
        for (idx, ov) in overlays.iter().enumerate() {
            let in_idx = idx + 1;
            let next = if idx + 1 == overlays.len() {
                String::from("[vout]")
            } else {
                format!("[b{idx}]")
            };
            let enable = match ov.end_secs {
                Some(end) => format!(":enable='between(t,{:.3},{:.3})'", ov.start_secs, end),
                None if ov.start_secs > 0.0 => format!(":enable='gte(t,{:.3})'", ov.start_secs),
                None => String::new(),
            };
            let _ = write!(g, "{current}[{in_idx}:v]overlay=0:0{enable}{next}");
            if idx + 1 < overlays.len() {
                g.push(';');
            }
            current = next;
        }
        g
    }

    pub fn build(
        video: &Path,
        overlays: &[OverlayWindow],
        graph_file: &Path,
        out_part: &Path,
    ) -> Vec<OsString> {
        let mut args = Vec::new();
        for s in ["-y", "-hide_banner", "-nostdin", "-v", "error", "-i"] {
            args.push(OsString::from(s));
        }
        args.push(video.as_os_str().to_os_string());
        for ov in overlays {
            args.push(OsString::from("-i"));
            args.push(ov.path.as_os_str().to_os_string());
        }
        args.push(OsString::from("-/filter_complex"));
        args.push(graph_file.as_os_str().to_os_string());
        args.push(OsString::from("-map"));
        args.push(OsString::from("[vout]"));
        args.push(OsString::from("-map"));
        args.push(OsString::from("0:a?"));
        for s in [
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "copy",
            "-f",
            "mp4",
        ] {
            args.push(OsString::from(s));
        }
        args.push(out_part.as_os_str().to_os_string());
        args
    }
}

#[allow(dead_code)]
fn _keep_dda_used(_: &DdaInput, _: Rotation) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::capture::{DdaInput, Rect};

    #[test]
    fn finish_graph_fills_missing_sound_tracks_and_applies_cut_ticks() {
        let parts = vec![
            JoinPart {
                path: PathBuf::from("p1.mkv"),
                cut_ticks: 4,
                length_secs: 2.5,
                audio_tracks: 0,
            },
            JoinPart {
                path: PathBuf::from("p2.mkv"),
                cut_ticks: 0,
                length_secs: 3.0,
                audio_tracks: 2,
            },
        ];
        let g = FinishArgs::graph(&parts, 2);
        assert!(g.contains("[0:v:0]trim=start_frame=4,setpts=PTS-STARTPTS[v0];"));
        assert!(g.contains("anullsrc=r=48000:cl=stereo:d=2.500000"));
        assert!(g.contains("concat=n=2:v=1:a=2[outv][outa0][outa1]"));
    }

    #[test]
    fn multi_monitor_ddagrab_graph_uses_xstack_and_separate_sound_graph() {
        let profile = Profile {
            fps: 30,
            tracks: true,
            ..Profile::default()
        };
        let run = Run {
            id: RecId(1),
            part: 1,
            base_wall_us: 0,
            go: None,
            work: PathBuf::from("out.mkv"),
            graph: PathBuf::from("v.txt"),
            size: None,
        };
        let sources = Sources {
            capture: Capture::Ddagrab {
                adapter: 0,
                ids: (0, 0),
                crop: None,
                inputs: vec![
                    DdaInput {
                        output: 0,
                        rotation: Rotation::Rotate0,
                        grab: None,
                        texture: (1920, 1080),
                        opened: (0, 0),
                        at: (0, 0),
                    },
                    DdaInput {
                        output: 1,
                        rotation: Rotation::Rotate270,
                        grab: Some(Rect {
                            left: 0,
                            top: 0,
                            width: 1080,
                            height: 1920,
                        }),
                        texture: (1920, 1080),
                        opened: (1920, 0),
                        at: (1920, 0),
                    },
                ],
            },
            sound: vec![
                SoundIn {
                    track: Track::Mic,
                    pipe: r"\\.\pipe\mic".into(),
                },
                SoundIn {
                    track: Track::Sys,
                    pipe: r"\\.\pipe\sys".into(),
                },
            ],
        };
        let vg = RecordArgs::graph(&profile, &run, &sources);
        assert!(vg.contains("xstack=inputs=2:layout=0_0|1920_0:fill=black[st]"));
        let sg = RecordArgs::sound_graph(&sources, &profile).unwrap();
        assert!(sg.contains("[2:a]aresample=48000,alimiter=limit=0.95[a0]"));
        assert!(sg.contains("[3:a]aresample=48000,alimiter=limit=0.95[a1]"));
    }
}
