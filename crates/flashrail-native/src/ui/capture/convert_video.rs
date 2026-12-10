//! Pure Convert video dialog model: re-encode a clip with FFmpeg.
//!
//! Picks a video, container (`MP4`, `MOV`, `WEBM`, `MKV`, or `GIF`), quality
//! preset, size cap, and GIF frame rate. Inapplicable rows stay in place and
//! dim with Snapflare's exact reasons so the dialog height never moves across
//! formats.

use std::path::{Path, PathBuf};
use std::time::Instant;

use flashrail_core::convert::{GifOpts, VideoPlan};

use crate::ui::capture::convert_image::{
    convert_button, convert_button_on, draw_file_row, draw_segments, output_beside, Form, Status,
};
use crate::ui::capture::dialog_shell::{
    inside, DialogCursor, DialogEvent, DialogShell, Page, ShellInput,
};

pub const CARD_W: u32 = 760;
/// Output group's foot + 24 px + 34 px Convert button + 24 px bottom margin.
pub const CARD_H: u32 = 434;
pub const CARD: (u32, u32) = (CARD_W, CARD_H);

/// Video extensions accepted by the Convert video file picker.
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "webm", "mkv", "avi", "m4v", "gif"];

/// Exact Snapflare reasons for dimmed and active rows.
pub const COPIES: &str = "MKV copies the video as it is";
pub const GIF_ONLY: &str = "GIF only";
pub const GIF_SIZE: &str = "GIF sets its size by frame rate";
pub const QUALITY_LIT: &str = "Low makes the smallest file";
pub const RESIZE_LIT: &str = "Can only shrink";
pub const FPS_LIT: &str = "Fewer frames make a smaller file";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VidFormat {
    Mp4,
    Mov,
    Webm,
    Mkv,
    Gif,
}

pub const FORMATS: [VidFormat; 5] = [
    VidFormat::Mp4,
    VidFormat::Mov,
    VidFormat::Webm,
    VidFormat::Mkv,
    VidFormat::Gif,
];

impl VidFormat {
    pub fn ext(self) -> &'static str {
        match self {
            VidFormat::Mp4 => "mp4",
            VidFormat::Mov => "mov",
            VidFormat::Webm => "webm",
            VidFormat::Mkv => "mkv",
            VidFormat::Gif => "gif",
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            VidFormat::Mp4 => "MP4",
            VidFormat::Mov => "MOV",
            VidFormat::Webm => "WEBM",
            VidFormat::Mkv => "MKV",
            VidFormat::Gif => "GIF",
        }
    }
}

/// Size against looks, in three steps.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VidQuality {
    Low,
    Med,
    High,
}

pub const QUALITIES: [VidQuality; 3] = [VidQuality::Low, VidQuality::Med, VidQuality::High];

struct Knobs {
    x264_preset: &'static str,
    x264_crf: &'static str,
    vp9_crf: &'static str,
}

impl VidQuality {
    fn knobs(self) -> Knobs {
        let (x264_preset, x264_crf, vp9_crf) = match self {
            VidQuality::Low => ("fast", "28", "38"),
            VidQuality::Med => ("medium", "23", "32"),
            VidQuality::High => ("slow", "20", "28"),
        };
        Knobs {
            x264_preset,
            x264_crf,
            vp9_crf,
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            VidQuality::Low => "Low",
            VidQuality::Med => "Medium",
            VidQuality::High => "High",
        }
    }
}

/// Width cap. Only ever shrinks via `min(cap, iw)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VidResize {
    Source,
    P1080,
    P720,
    P480,
}

pub const SIZES: [VidResize; 4] = [
    VidResize::Source,
    VidResize::P1080,
    VidResize::P720,
    VidResize::P480,
];

impl VidResize {
    pub fn scale_expr(self) -> Option<&'static str> {
        match self {
            VidResize::Source => None,
            VidResize::P1080 => Some("scale='min(1920,iw)':'-2'"),
            VidResize::P720 => Some("scale='min(1280,iw)':'-2'"),
            VidResize::P480 => Some("scale='min(854,iw)':'-2'"),
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            VidResize::Source => "Source",
            VidResize::P1080 => "1080p",
            VidResize::P720 => "720p",
            VidResize::P480 => "480p",
        }
    }
}

/// GIF output frame rate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GifFps {
    Eight,
    Twelve,
    TwentyFour,
}

pub const FRAME_RATES: [GifFps; 3] = [GifFps::Eight, GifFps::Twelve, GifFps::TwentyFour];

impl GifFps {
    pub fn per_second(self) -> u32 {
        match self {
            GifFps::Eight => 8,
            GifFps::Twelve => 12,
            GifFps::TwentyFour => 24,
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            GifFps::Eight => "8 fps",
            GifFps::Twelve => "12 fps",
            GifFps::TwentyFour => "24 fps",
        }
    }
}

/// Builds the FFmpeg or two-pass GIF plan for converting `src` into `dst`.
pub fn plan(
    format: VidFormat,
    src: &str,
    dst: &str,
    quality: VidQuality,
    size: VidResize,
    fps: GifFps,
) -> VideoPlan {
    let knobs = quality.knobs();
    let encode = match format {
        VidFormat::Gif => {
            return VideoPlan::Gif(GifOpts {
                fps: fps.per_second(),
                scale: size.scale_expr(),
            })
        }
        VidFormat::Mkv => vec!["-c", "copy"],
        VidFormat::Webm => vec![
            "-c:v",
            "libvpx-vp9",
            "-crf",
            knobs.vp9_crf,
            "-b:v",
            "0",
            "-c:a",
            "libopus",
            "-b:a",
            "128k",
        ],
        VidFormat::Mp4 | VidFormat::Mov => vec![
            "-c:v",
            "libx264",
            "-preset",
            knobs.x264_preset,
            "-crf",
            knobs.x264_crf,
            "-c:a",
            "aac",
            "-b:a",
            "160k",
            "-movflags",
            "+faststart",
        ],
    };
    let scale = match format {
        VidFormat::Mkv => None,
        _ => size.scale_expr(),
    };
    let mut args = vec!["-y", "-i", src];
    if let Some(filter) = scale {
        args.extend(["-vf", filter]);
    }
    args.extend(encode);
    args.push(dst);
    VideoPlan::Ffmpeg(args.into_iter().map(str::to_owned).collect())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Convert,
    Source,
    Format(VidFormat),
    Quality(VidQuality),
    Resize(VidResize),
    Fps(GifFps),
}

/// Whether `control` applies to `format`.
pub fn applies(format: VidFormat, control: Control) -> bool {
    match control {
        Control::Quality(_) => !matches!(format, VidFormat::Mkv | VidFormat::Gif),
        Control::Resize(_) => format != VidFormat::Mkv,
        Control::Fps(_) => format == VidFormat::Gif,
        _ => true,
    }
}

/// Helper text displayed under the Quality row for `format`.
pub fn quality_helper(format: VidFormat) -> &'static str {
    if applies(format, Control::Quality(VidQuality::Med)) {
        QUALITY_LIT
    } else if format == VidFormat::Gif {
        GIF_SIZE
    } else {
        COPIES
    }
}

/// Helper text displayed under the Size row for `format`.
pub fn resize_helper(format: VidFormat) -> &'static str {
    if applies(format, Control::Resize(VidResize::Source)) {
        RESIZE_LIT
    } else {
        COPIES
    }
}

/// Helper text displayed under the Frame rate row for `format`.
pub fn fps_helper(format: VidFormat) -> &'static str {
    if applies(format, Control::Fps(GifFps::Twelve)) {
        FPS_LIT
    } else {
        GIF_ONLY
    }
}

/// Side effect requested by [`ConvertVideoModel`] for the host to dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertVideoAction {
    PickFile {
        title: &'static str,
        extensions: &'static [&'static str],
    },
    StartConvert {
        src: PathBuf,
        dst: PathBuf,
        plan: VideoPlan,
    },
    CancelConvert,
}

/// Result of feeding one event into [`ConvertVideoModel`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConvertVideoStep {
    pub repaint: bool,
    pub cursor: DialogCursor,
    pub begin_drag: bool,
    pub minimize: bool,
    pub close: bool,
    pub resize: Option<(u32, u32)>,
    pub action: Option<ConvertVideoAction>,
    pub next_timer: Option<Instant>,
}

/// Pure, OS-handle-free state and software renderer for the Convert video dialog.
pub struct ConvertVideoModel {
    shell: DialogShell,
    form: Form<Control>,
    source: Option<PathBuf>,
    format: VidFormat,
    quality: VidQuality,
    resize: VidResize,
    fps: GifFps,
    hot: Option<Control>,
    status: Status,
    status_drawn: Option<(u128, u128)>,
    picking: bool,
}

impl ConvertVideoModel {
    pub fn new(scale: f64, work: Option<(i32, i32, i32, i32)>, glass: bool) -> Self {
        let shell = DialogShell::new("Convert video", CARD, scale, work, glass);
        Self {
            shell,
            form: form(),
            source: None,
            format: VidFormat::Mp4,
            quality: VidQuality::Med,
            resize: VidResize::Source,
            fps: GifFps::Twelve,
            hot: None,
            status: Status::Idle,
            status_drawn: None,
            picking: false,
        }
    }

    pub fn device_size(&self) -> (u32, u32) {
        self.shell.device_size()
    }

    /// Fixed logical body height across all formats.
    pub fn card_height(&self) -> u32 {
        CARD_H
    }

    pub fn format(&self) -> VidFormat {
        self.format
    }

    pub fn quality(&self) -> VidQuality {
        self.quality
    }

    pub fn resize_choice(&self) -> VidResize {
        self.resize
    }

    pub fn fps(&self) -> GifFps {
        self.fps
    }

    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    pub fn converting(&self) -> bool {
        self.status.working()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn form(&self) -> &Form<Control> {
        &self.form
    }

    pub fn next_frame_change(&self, now: Instant) -> Option<Instant> {
        self.status.next_frame_change(now)
    }

    pub fn set_picked(&mut self, picked: Option<Result<PathBuf, String>>) -> bool {
        let was_picking = self.picking;
        self.picking = false;
        match picked {
            Some(Ok(path)) => {
                self.source = Some(path);
                self.status = Status::Idle;
                true
            }
            Some(Err(why)) => {
                self.status = Status::Failed(why);
                true
            }
            None => was_picking,
        }
    }

    pub fn set_working(&mut self, now: Instant) {
        self.status = Status::Working(now);
    }

    pub fn set_result(&mut self, done: Result<PathBuf, String>) {
        self.status = match done {
            Ok(path) => Status::Saved(path),
            Err(why) => Status::Failed(why),
        };
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        self.status.frame_key(now) != self.status_drawn
    }

    pub fn handle_event(&mut self, event: DialogEvent, now: Instant) -> ConvertVideoStep {
        let mut step = ConvertVideoStep {
            next_timer: self.status.next_frame_change(now),
            ..ConvertVideoStep::default()
        };
        match self.shell.input(event) {
            ShellInput::Close => {
                step.close = true;
            }
            ShellInput::Minimize => {
                step.minimize = true;
            }
            ShellInput::BeginDrag => {
                step.begin_drag = true;
            }
            ShellInput::Rescaled(size) => {
                step.resize = Some(size);
                step.repaint = true;
            }
            ShellInput::Left { strip_changed } => {
                let body_changed = self.hot.take().is_some();
                step.repaint = strip_changed || body_changed;
                step.cursor = DialogCursor::Default;
            }
            ShellInput::Moved { strip_changed } => {
                let now_hot = self.control_at(self.shell.cursor);
                let changed = strip_changed || now_hot != self.hot;
                self.hot = now_hot;
                step.repaint = changed;
                step.cursor = if now_hot.is_some() || self.shell.hot_strip().is_some() {
                    DialogCursor::Pointer
                } else {
                    DialogCursor::Default
                };
            }
            ShellInput::Press => {
                if let Some(control) = self.control_at(self.shell.cursor) {
                    step.action = self.press(control);
                    self.hot = self.control_at(self.shell.cursor);
                    step.cursor = if self.hot.is_some() {
                        DialogCursor::Pointer
                    } else {
                        DialogCursor::Default
                    };
                    step.repaint = true;
                    step.next_timer = self.status.next_frame_change(now);
                }
            }
            ShellInput::Release | ShellInput::Nothing => {}
        }
        step
    }

    pub fn render_into(&mut self, out: &mut [u32], width: u32, height: u32) {
        self.status_drawn = self.status.frame_key(Instant::now());
        let Some(mut page) = self.shell.page(width, height) else {
            return;
        };
        let shown = Shown {
            source: self.source.as_deref(),
            format: self.format,
            quality: self.quality,
            resize: self.resize,
            fps: self.fps,
            hot: self.hot,
            status: &self.status,
        };
        paint_body(&mut page, &self.form, &shown);
        self.shell.present(page, out);
    }

    fn control_at(&self, p: (i32, i32)) -> Option<Control> {
        if inside(convert_button(CARD), p) {
            return Some(Control::Convert);
        }
        if self.status.working() {
            return None;
        }
        self.form.hit(p, |c| applies(self.format, c))
    }

    fn press(&mut self, control: Control) -> Option<ConvertVideoAction> {
        if self.status.working() {
            return (control == Control::Convert).then_some(ConvertVideoAction::CancelConvert);
        }
        match control {
            Control::Source if !self.picking => {
                self.picking = true;
                Some(ConvertVideoAction::PickFile {
                    title: "Choose a video",
                    extensions: VIDEO_EXTENSIONS,
                })
            }
            Control::Source => None,
            Control::Format(f) => {
                self.format = f;
                self.status = Status::Idle;
                None
            }
            Control::Quality(q) => {
                self.quality = q;
                None
            }
            Control::Resize(r) => {
                self.resize = r;
                None
            }
            Control::Fps(f) => {
                self.fps = f;
                None
            }
            Control::Convert => self.start_action(),
        }
    }

    fn start_action(&mut self) -> Option<ConvertVideoAction> {
        if self.status.working() {
            return None;
        }
        let Some(src) = self.source.clone() else {
            self.status = Status::Failed("Choose a video to convert first.".to_owned());
            return None;
        };
        let dst = output_beside(&src, self.format.ext());
        let plan = plan(
            self.format,
            &src.to_string_lossy(),
            &dst.to_string_lossy(),
            self.quality,
            self.resize,
            self.fps,
        );
        Some(ConvertVideoAction::StartConvert { src, dst, plan })
    }
}

pub fn form() -> Form<Control> {
    Form::new(CARD_W)
        .group("")
        .file("Video file", Control::Source)
        .group("Output")
        .segments(
            "Format",
            &FORMATS.map(Control::Format),
            &FORMATS.map(VidFormat::caption),
        )
        .segments(
            "Quality",
            &QUALITIES.map(Control::Quality),
            &QUALITIES.map(VidQuality::caption),
        )
        .segments(
            "Size",
            &SIZES.map(Control::Resize),
            &SIZES.map(VidResize::caption),
        )
        .segments(
            "Frame rate",
            &FRAME_RATES.map(Control::Fps),
            &FRAME_RATES.map(GifFps::caption),
        )
}

pub struct Shown<'a> {
    pub source: Option<&'a Path>,
    pub format: VidFormat,
    pub quality: VidQuality,
    pub resize: VidResize,
    pub fps: GifFps,
    pub hot: Option<Control>,
    pub status: &'a Status,
}

pub fn paint_body(page: &mut Page, form: &Form<Control>, s: &Shown<'_>) {
    let right = form.right();
    let working = s.status.working();
    form.paint(page, |page, row| {
        let Some(&(first, _)) = row.ctls.first() else {
            return;
        };
        let lit = !working && applies(s.format, first);
        match first {
            Control::Source => draw_file_row(
                page,
                row,
                right,
                s.source,
                "No video chosen",
                !working && s.hot == Some(Control::Source),
                working,
            ),
            Control::Format(_) => {
                let caption = |c: Control| {
                    if let Control::Format(f) = c {
                        f.caption()
                    } else {
                        ""
                    }
                };
                draw_segments(
                    page,
                    row,
                    right,
                    caption,
                    Control::Format(s.format),
                    s.hot,
                    None,
                    working,
                );
            }
            Control::Quality(_) => {
                let caption = |c: Control| {
                    if let Control::Quality(q) = c {
                        q.caption()
                    } else {
                        ""
                    }
                };
                draw_segments(
                    page,
                    row,
                    right,
                    caption,
                    Control::Quality(s.quality),
                    s.hot,
                    Some(quality_helper(s.format)),
                    !lit,
                );
            }
            Control::Resize(_) => {
                let caption = |c: Control| {
                    if let Control::Resize(z) = c {
                        z.caption()
                    } else {
                        ""
                    }
                };
                draw_segments(
                    page,
                    row,
                    right,
                    caption,
                    Control::Resize(s.resize),
                    s.hot,
                    Some(resize_helper(s.format)),
                    !lit,
                );
            }
            Control::Fps(_) => {
                let caption = |c: Control| {
                    if let Control::Fps(f) = c {
                        f.caption()
                    } else {
                        ""
                    }
                };
                draw_segments(
                    page,
                    row,
                    right,
                    caption,
                    Control::Fps(s.fps),
                    s.hot,
                    Some(fps_helper(s.format)),
                    !lit,
                );
            }
            Control::Convert => {}
        }
    });
    convert_button_on(
        page,
        CARD,
        s.hot == Some(Control::Convert),
        working,
    );
    s.status.paint(page, CARD);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::capture::backdrop::look::Look;
    use crate::ui::capture::dialog_shell::DIALOG_H;

    fn args(format: VidFormat, quality: VidQuality, size: VidResize) -> Vec<String> {
        match plan(format, "in.mov", "out.mp4", quality, size, GifFps::Twelve) {
            VideoPlan::Ffmpeg(a) => a,
            VideoPlan::Gif(_) => panic!("{format:?} should be a single run"),
        }
    }

    #[test]
    fn mp4_and_mov_encode_with_x264_and_aac() {
        let want = [
            "-y",
            "-i",
            "in.mov",
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            "23",
            "-c:a",
            "aac",
            "-b:a",
            "160k",
            "-movflags",
            "+faststart",
            "out.mp4",
        ];
        assert_eq!(
            args(VidFormat::Mp4, VidQuality::Med, VidResize::Source),
            want
        );
        assert_eq!(
            args(VidFormat::Mov, VidQuality::Med, VidResize::Source),
            want
        );
        let small = [
            "-y",
            "-i",
            "in.mov",
            "-vf",
            "scale='min(1280,iw)':'-2'",
            "-c:v",
            "libx264",
            "-preset",
            "fast",
            "-crf",
            "28",
            "-c:a",
            "aac",
            "-b:a",
            "160k",
            "-movflags",
            "+faststart",
            "out.mp4",
        ];
        assert_eq!(
            args(VidFormat::Mp4, VidQuality::Low, VidResize::P720),
            small
        );
        let sharp = args(VidFormat::Mov, VidQuality::High, VidResize::P1080);
        assert_eq!(
            &sharp[3..11],
            [
                "-vf",
                "scale='min(1920,iw)':'-2'",
                "-c:v",
                "libx264",
                "-preset",
                "slow",
                "-crf",
                "20",
            ]
        );
    }

    #[test]
    fn webm_encodes_with_vp9_and_opus() {
        assert_eq!(
            args(VidFormat::Webm, VidQuality::Med, VidResize::Source),
            [
                "-y",
                "-i",
                "in.mov",
                "-c:v",
                "libvpx-vp9",
                "-crf",
                "32",
                "-b:v",
                "0",
                "-c:a",
                "libopus",
                "-b:a",
                "128k",
                "out.mp4",
            ]
        );
        assert_eq!(
            args(VidFormat::Webm, VidQuality::Low, VidResize::P480),
            [
                "-y",
                "-i",
                "in.mov",
                "-vf",
                "scale='min(854,iw)':'-2'",
                "-c:v",
                "libvpx-vp9",
                "-crf",
                "38",
                "-b:v",
                "0",
                "-c:a",
                "libopus",
                "-b:a",
                "128k",
                "out.mp4",
            ]
        );
        assert_eq!(
            args(VidFormat::Webm, VidQuality::High, VidResize::Source)[6],
            "28"
        );
    }

    #[test]
    fn mkv_copies_the_streams_whatever_the_knobs_say() {
        let copy = ["-y", "-i", "in.mov", "-c", "copy", "out.mp4"];
        for q in QUALITIES {
            for s in SIZES {
                assert_eq!(args(VidFormat::Mkv, q, s), copy);
            }
        }
    }

    #[test]
    fn gif_takes_the_two_run_path_with_the_chosen_rate_and_cap() {
        let VideoPlan::Gif(opts) = plan(
            VidFormat::Gif,
            "in.mp4",
            "out.gif",
            VidQuality::Med,
            VidResize::P720,
            GifFps::Twelve,
        ) else {
            panic!("GIF must take the two-run path")
        };
        assert_eq!(opts.fps, 12);
        assert_eq!(opts.scale, Some("scale='min(1280,iw)':'-2'"));
        let VideoPlan::Gif(plain) = plan(
            VidFormat::Gif,
            "a",
            "b",
            VidQuality::Low,
            VidResize::Source,
            GifFps::TwentyFour,
        ) else {
            unreachable!()
        };
        assert_eq!((plain.fps, plain.scale), (24, None));
    }

    #[test]
    fn rows_dim_when_the_format_ignores_them_and_keep_snapflare_reasons() {
        let q = Control::Quality(VidQuality::Low);
        let s = Control::Resize(VidResize::P720);
        let f = Control::Fps(GifFps::Eight);
        assert!(
            applies(VidFormat::Mp4, q) && applies(VidFormat::Mp4, s) && !applies(VidFormat::Mp4, f)
        );
        assert!(
            applies(VidFormat::Mov, q) && applies(VidFormat::Mov, s) && !applies(VidFormat::Mov, f)
        );
        assert!(
            applies(VidFormat::Webm, q)
                && applies(VidFormat::Webm, s)
                && !applies(VidFormat::Webm, f)
        );
        assert!(
            !applies(VidFormat::Mkv, q)
                && !applies(VidFormat::Mkv, s)
                && !applies(VidFormat::Mkv, f)
        );
        assert!(
            !applies(VidFormat::Gif, q) && applies(VidFormat::Gif, s) && applies(VidFormat::Gif, f)
        );
        for format in FORMATS {
            assert!(
                applies(format, Control::Source)
                    && applies(format, Control::Format(VidFormat::Gif))
            );
        }

        assert_eq!(
            quality_helper(VidFormat::Mkv),
            "MKV copies the video as it is"
        );
        assert_eq!(
            resize_helper(VidFormat::Mkv),
            "MKV copies the video as it is"
        );
        assert_eq!(fps_helper(VidFormat::Mkv), "GIF only");
        assert_eq!(fps_helper(VidFormat::Mp4), "GIF only");
        assert_eq!(fps_helper(VidFormat::Mov), "GIF only");
        assert_eq!(fps_helper(VidFormat::Webm), "GIF only");
        assert_eq!(
            quality_helper(VidFormat::Gif),
            "GIF sets its size by frame rate"
        );
        assert_eq!(resize_helper(VidFormat::Gif), "Can only shrink");
        assert_eq!(
            fps_helper(VidFormat::Gif),
            "Fewer frames make a smaller file"
        );
    }

    #[test]
    fn every_state_draws_at_every_scale() {
        let src = Path::new(r"D:\Videos\clip.mp4");
        let failed = Status::Failed("FFmpeg stopped.".into());
        let working = Status::Working(Instant::now());
        let f = form();
        for s in [1.25f32, 1.5, 1.75, 2.0] {
            for (format, hot, status) in [
                (
                    VidFormat::Mp4,
                    Some(Control::Quality(VidQuality::High)),
                    &Status::Idle,
                ),
                (VidFormat::Gif, Some(Control::Convert), &working),
                (VidFormat::Webm, None, &failed),
            ] {
                let mut page = Page::offscreen_at(CARD_W, CARD_H, Look::EDITOR, s);
                let shown = Shown {
                    source: Some(src),
                    format,
                    quality: VidQuality::Med,
                    resize: VidResize::P720,
                    fps: GifFps::Twelve,
                    hot,
                    status,
                };
                paint_body(&mut page, &f, &shown);
                assert_eq!(page.counts(), (0, 0), "at {s}: {format:?}");
            }
        }
    }

    #[test]
    fn the_form_keeps_every_row_in_place() {
        let f = form();
        assert_eq!(f.rect_of(Control::Source), Some((24, 21, 712, 56)));
        for (c, row_y) in [
            (Control::Format(VidFormat::Gif), 124),
            (Control::Quality(VidQuality::High), 181),
            (Control::Resize(VidResize::P480), 238),
            (Control::Fps(GifFps::TwentyFour), 295),
        ] {
            let r = f.rect_of(c).unwrap();
            assert_eq!((r.0 + r.2 + 4, r.1, r.3), (f.right(), row_y + 28 - 13, 26));
        }
        assert_eq!(f.right(), 760 - 24 - 18);
        let eight = f.rect_of(Control::Fps(GifFps::Eight)).unwrap();
        let p = (eight.0 + 4, eight.1 + 4);
        assert!(f.hit(p, |c| applies(VidFormat::Mp4, c)).is_none());
        assert_eq!(
            f.hit(p, |c| applies(VidFormat::Gif, c)),
            Some(Control::Fps(GifFps::Eight))
        );
    }

    #[test]
    fn the_card_ends_24_px_under_the_button_and_keeps_constant_height() {
        let button = convert_button(CARD);
        assert_eq!(button.1, form().bottom() + 24);
        assert_eq!(button.1 + button.3 + 24, CARD_H as i32);

        let mut model = ConvertVideoModel::new(1.0, None, true);
        let initial_size = model.device_size();
        for fmt in FORMATS {
            let r = model.form().rect_of(Control::Format(fmt)).unwrap();
            let _ = model.handle_event(
                DialogEvent::LeftDown(r.0 + 4, r.1 + DIALOG_H + 4),
                Instant::now(),
            );
            assert_eq!(model.format(), fmt);
            assert_eq!(model.card_height(), CARD_H);
            assert_eq!(model.device_size(), initial_size);
        }
    }
}
