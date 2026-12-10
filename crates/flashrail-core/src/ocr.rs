//! Reading text and word bounding boxes from pictures via Windows Media OCR,
//! multi-pass contrast/upscale merging, strip splitting, and the `--ocr-worker`
//! 24-byte-header pipe wire protocol.

use crate::helper::{Helper, Io, SpawnError, Spec, CREATE_NO_WINDOW};
use crate::job::{Job, SessionJob};
use crate::read::WordBox;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrError {
    NoLanguage(String),
    Missing(String),
    Failed(String),
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OcrError::NoLanguage(s) | OcrError::Missing(s) | OcrError::Failed(s) => f.write_str(s),
        }
    }
}

pub fn ocr_worker_spec() -> Spec {
    let mut spec = Spec::new(flashrail_supervisor::app_program());
    spec.arg("--ocr-worker")
        .stdin(Io::Piped)
        .stdout(Io::Piped)
        .stderr(Io::Null)
        .creation_flags(CREATE_NO_WINDOW);
    spec
}

pub fn spawn_ocr_worker(
    session: Option<&SessionJob>,
    tree: Option<&Job>,
) -> Result<Helper, SpawnError> {
    crate::helper::spawn_helper(session, tree, &ocr_worker_spec())
}

#[cfg(windows)]
pub fn read_bgra(pixels: &[u8], width: i32, height: i32) -> Result<String, String> {
    crate::com::winrt("text recognition")?;
    if width <= 0 || height <= 0 {
        return Err("that picture has no size".to_string());
    }

    let wanted = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if pixels.len() < wanted {
        return Err(format!(
            "that picture is {} bytes short of the {wanted} its size claims",
            wanted - pixels.len()
        ));
    }

    let (pixels, width, height) = enlarged(pixels, width, height);
    recognise(&pixels, width, height)
}

#[cfg(not(windows))]
pub fn read_bgra(_pixels: &[u8], _width: i32, _height: i32) -> Result<String, String> {
    Err("text recognition needs Windows".to_string())
}

#[cfg(windows)]
pub fn read_words(pixels: &[u8], width: i32, height: i32) -> Result<Vec<WordBox>, OcrError> {
    if let Err(why) = crate::com::winrt("text recognition") {
        return Err(OcrError::Failed(why));
    }
    if width <= 0 || height <= 0 {
        return Err(OcrError::Failed("that picture has no size".to_string()));
    }
    let wanted = (width as usize).saturating_mul(height as usize).saturating_mul(4);
    if pixels.len() < wanted {
        return Err(OcrError::Failed(format!(
            "that picture is {} bytes short of the {wanted} its size claims",
            wanted - pixels.len()
        )));
    }
    let mut rgba = pixels[..wanted].to_vec();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| OcrError::Failed("invalid picture dimensions".to_string()))?;
    words_here(&img)
}

#[cfg(not(windows))]
pub fn read_words(_pixels: &[u8], _width: i32, _height: i32) -> Result<Vec<WordBox>, OcrError> {
    Err(OcrError::Missing(
        "text recognition needs Windows".to_string(),
    ))
}

const TOO_SMALL: i32 = 80;
const SCALE: i32 = 3;

fn enlarged(pixels: &[u8], width: i32, height: i32) -> (Vec<u8>, i32, i32) {
    if width >= TOO_SMALL && height >= TOO_SMALL {
        return (pixels.to_vec(), width, height);
    }

    let wide = width * SCALE;
    let tall = height * SCALE;
    let mut out = vec![0u8; (wide as usize) * (tall as usize) * 4];

    for y in 0..tall {
        for x in 0..wide {
            let from = (((y / SCALE) * width + (x / SCALE)) * 4) as usize;
            let to = ((y * wide + x) * 4) as usize;
            out[to..to + 4].copy_from_slice(&pixels[from..from + 4]);
        }
    }

    (out, wide, tall)
}

pub fn bgra_from_png(png: &[u8]) -> Result<(Vec<u8>, i32, i32), String> {
    let decoder = png::Decoder::new(std::io::Cursor::new(png));
    let mut reader = decoder
        .read_info()
        .map_err(|err| format!("that image could not be read: {err}"))?;

    let mut buffer = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|err| format!("that image could not be read: {err}"))?;

    let width = info.width as i32;
    let height = info.height as i32;

    let mut pixels = match info.color_type {
        png::ColorType::Rgba => buffer[..info.buffer_size()].to_vec(),
        other => return Err(format!("{other:?} images are not read yet")),
    };

    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    Ok((pixels, width, height))
}

pub fn read_size(w: u32, h: u32, limit: u32) -> (u32, u32) {
    let (w, h) = (w.max(1), h.max(1));
    if 2 * w.max(h) <= limit && (w as u64) * (h as u64) <= 4_000_000 {
        return (w * 2, h * 2);
    }
    if w.max(h) <= limit {
        return (w, h);
    }
    let k = limit as f64 / w.max(h) as f64;
    (
        ((w as f64 * k).round() as u32).max(1),
        ((h as f64 * k).round() as u32).max(1),
    )
}

fn prepared(img: &image::RgbaImage, limit: u32) -> image::RgbaImage {
    let (w, h) = read_size(img.width(), img.height(), limit);
    if (w, h) == img.dimensions() {
        return img.clone();
    }
    image::imageops::resize(img, w, h, image::imageops::FilterType::Triangle)
}

const STRIP: u32 = 1200;
const STRIP_OVERLAP: u32 = 120;

pub fn strips(h: u32) -> Vec<(u32, u32, (f32, f32))> {
    if h <= STRIP {
        return vec![(0, h, (0.0, h as f32))];
    }
    let step = STRIP - STRIP_OVERLAP;
    let mut out = Vec::new();
    let mut top = 0;
    loop {
        let height = STRIP.min(h - top);
        let last = top + height >= h;
        let keep_from = if top == 0 {
            0.0
        } else {
            (top + STRIP_OVERLAP / 2) as f32
        };
        let keep_to = if last {
            h as f32
        } else {
            (top + step + STRIP_OVERLAP / 2) as f32
        };
        out.push((top, height, (keep_from, keep_to)));
        if last {
            break;
        }
        top += step;
    }
    out
}

pub fn merge_strips(
    parts: Vec<(u32, u32, (f32, f32))>,
    read: Vec<Result<Vec<WordBox>, OcrError>>,
) -> Result<Vec<WordBox>, OcrError> {
    let mut out = Vec::new();
    let mut lines = 0;
    for ((top, _, (keep_from, keep_to)), words) in parts.into_iter().zip(read) {
        let words = words?;
        let mut last = 0;
        for mut w in words {
            w.rect.1 += top as f32;
            let mid = w.rect.1 + w.rect.3 / 2.0;
            if mid < keep_from || mid >= keep_to || w.text.trim().is_empty() {
                continue;
            }
            last = last.max(w.line + 1);
            w.line += lines;
            out.push(w);
        }
        lines += last;
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub rect: (f32, f32, f32, f32),
}

const MULTI_PASS_SIDE: u32 = 700;

pub fn passes(img: &image::RgbaImage, limit: u32) -> Vec<(image::RgbaImage, f32, u32)> {
    let (w, h) = (img.width().max(1), img.height().max(1));
    let base = prepared(img, limit);
    let base_scale = base.width() as f32 / w as f32;
    let side = w.max(h);
    let k = ((limit.saturating_sub(80)) / side).min(4);
    if side > MULTI_PASS_SIDE || k < 2 {
        return vec![(base, base_scale, 0)];
    }
    let big = image::imageops::resize(img, w * k, h * k, image::imageops::FilterType::Lanczos3);
    let luma: Vec<u32> = big
        .pixels()
        .map(|p| (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000)
        .collect();
    let pad = 10 * k;
    let mask = |ink: &dyn Fn(usize) -> bool| {
        let mut o = image::RgbaImage::from_pixel(
            big.width() + 2 * pad,
            big.height() + 2 * pad,
            image::Rgba([255, 255, 255, 255]),
        );
        for i in 0..luma.len() {
            if ink(i) {
                let (x, y) = (i as u32 % big.width(), i as u32 / big.width());
                o.put_pixel(x + pad, y + pad, image::Rgba([0, 0, 0, 255]));
            }
        }
        o
    };
    let local = local_means(
        &luma,
        big.width() as usize,
        big.height() as usize,
        5 * k as usize,
    );
    vec![
        (base, base_scale, 0),
        (mask(&|i| luma[i] >= 220), k as f32, pad),
        (mask(&|i| luma[i] >= 150), k as f32, pad),
        (mask(&|i| luma[i] < 110), k as f32, pad),
        (mask(&|i| luma[i] as i64 > local[i] + 30), k as f32, pad),
    ]
}

fn local_means(l: &[u32], w: usize, h: usize, r: usize) -> Vec<i64> {
    let mut integ = vec![0i64; (w + 1) * (h + 1)];
    for y in 0..h {
        for x in 0..w {
            let i = (y + 1) * (w + 1) + x + 1;
            integ[i] = l[y * w + x] as i64 + integ[i - 1] + integ[i - w - 1] - integ[i - w - 2];
        }
    }
    let mut out = vec![0i64; w * h];
    for y in 0..h {
        for x in 0..w {
            let (x0, y0, x1, y1) = (
                x.saturating_sub(r),
                y.saturating_sub(r),
                (x + r + 1).min(w),
                (y + r + 1).min(h),
            );
            let s = integ[y1 * (w + 1) + x1]
                - integ[y0 * (w + 1) + x1]
                - integ[y1 * (w + 1) + x0]
                + integ[y0 * (w + 1) + x0];
            out[y * w + x] = s / ((x1 - x0) * (y1 - y0)) as i64;
        }
    }
    out
}

pub fn merge_passes(passes: &[Vec<Line>]) -> Vec<String> {
    struct Group {
        rect: (f32, f32, f32, f32),
        seen: Vec<(usize, Line)>,
    }
    let overlaps = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| {
        let v = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
        let hz = (a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0);
        v >= 0.5 * a.3.min(b.3) && hz > 0.0
    };
    let union = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| {
        let (x0, y0) = (a.0.min(b.0), a.1.min(b.1));
        (
            x0,
            y0,
            (a.0 + a.2).max(b.0 + b.2) - x0,
            (a.1 + a.3).max(b.1 + b.3) - y0,
        )
    };
    let mut groups: Vec<Group> = Vec::new();
    for (p, lines) in passes.iter().enumerate() {
        for l in lines {
            if l.text.trim().is_empty() {
                continue;
            }
            match groups.iter_mut().find(|g| overlaps(g.rect, l.rect)) {
                Some(g) => {
                    g.rect = union(g.rect, l.rect);
                    match g.seen.iter_mut().find(|(q, _)| *q == p) {
                        Some((_, mine)) => {
                            let (a, b) = if l.rect.0 < mine.rect.0 {
                                (l.text.clone(), mine.text.clone())
                            } else {
                                (mine.text.clone(), l.text.clone())
                            };
                            mine.text = format!("{} {}", a.trim(), b.trim());
                            mine.rect = union(mine.rect, l.rect);
                        }
                        None => g.seen.push((p, l.clone())),
                    }
                }
                None => groups.push(Group {
                    rect: l.rect,
                    seen: vec![(p, l.clone())],
                }),
            }
        }
    }
    let need = if passes.len() > 1 { 2 } else { 1 };
    groups.retain(|g| g.seen.len() >= need);
    groups.sort_by(|a, b| {
        (a.rect.1 + a.rect.3 / 2.0)
            .total_cmp(&(b.rect.1 + b.rect.3 / 2.0))
            .then(a.rect.0.total_cmp(&b.rect.0))
    });
    groups
        .iter()
        .map(|g| {
            let texts: Vec<String> = g
                .seen
                .iter()
                .map(|(_, l)| l.text.trim().to_owned())
                .collect();
            let score = |i: usize| {
                let agree: f32 = texts
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .map(|(_, o)| likeness(&texts[i], o))
                    .sum();
                let alnum = texts[i].chars().filter(|c| c.is_alphanumeric()).count() as f32;
                agree + 0.5 * cleanness(&texts[i]) + 0.01 * alnum
            };
            let best = (0..texts.len())
                .max_by(|a, b| score(*a).total_cmp(&score(*b)))
                .unwrap_or(0);
            texts[best].clone()
        })
        .collect()
}

pub fn likeness(a: &str, b: &str) -> f32 {
    let (a, b): (Vec<char>, Vec<char>) = (
        a.to_uppercase().chars().collect(),
        b.to_uppercase().chars().collect(),
    );
    let n = a.len().max(b.len());
    if n == 0 {
        return 1.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
        }
        prev = cur;
    }
    1.0 - prev[b.len()] as f32 / n as f32
}

fn cleanness(t: &str) -> f32 {
    let n = t.chars().count();
    if n == 0 {
        return 0.0;
    }
    let ok = t
        .chars()
        .filter(|c| c.is_alphanumeric() || " .,:;-'\"!?()/&+%#@".contains(*c))
        .count();
    let odd = t
        .chars()
        .filter(|c| matches!(c, '\'' | '!' | ';' | '?'))
        .count();
    (ok as f32 - odd as f32 * 0.5) / n as f32
}

#[cfg(windows)]
fn words_here(img: &image::RgbaImage) -> Result<Vec<WordBox>, OcrError> {
    let parts = strips(img.height());
    let mut read = Vec::with_capacity(parts.len());
    for &(top, height, _) in &parts {
        let strip = image::imageops::crop_imm(img, 0, top, img.width(), height).to_image();
        read.push(winrt_imp::words(&strip));
    }
    merge_strips(parts, read)
}

#[cfg(windows)]
pub fn read_text_rgba(img: &image::RgbaImage) -> Result<String, OcrError> {
    if let Err(why) = crate::com::winrt("text recognition") {
        return Err(OcrError::Failed(why));
    }
    winrt_imp::read_text(img)
}

#[cfg(not(windows))]
pub fn read_text_rgba(_img: &image::RgbaImage) -> Result<String, OcrError> {
    Err(OcrError::Missing(
        "text recognition needs Windows".to_string(),
    ))
}

#[cfg(windows)]
fn recognise(pixels: &[u8], width: i32, height: i32) -> Result<String, String> {
    winrt_imp::read_bgra_text(pixels, width, height)
}

#[cfg(windows)]
mod winrt_imp {
    use super::*;
    use windows::Graphics::Imaging::{BitmapBufferAccessMode, BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::WinRT::IMemoryBufferByteAccess;

    fn engine() -> Result<OcrEngine, OcrError> {
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|err| {
            OcrError::NoLanguage(format!(
                "no text recognition is installed for your languages: {err}"
            ))
        })
    }

    pub fn read_bgra_text(pixels: &[u8], width: i32, height: i32) -> Result<String, String> {
        let mut rgba = pixels[..(width as usize * height as usize * 4)].to_vec();
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let img = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
            .ok_or_else(|| "invalid picture dimensions".to_string())?;
        read_text(&img).map_err(|e| e.to_string())
    }

    pub fn read_text(img: &image::RgbaImage) -> Result<String, OcrError> {
        let limit = OcrEngine::MaxImageDimension().unwrap_or(2600);
        let engine = engine()?;
        let passes = super::passes(img, limit);
        if passes.len() == 1 {
            let (p, _, _) = &passes[0];
            return Ok(lines(&engine, p)?
                .into_iter()
                .map(|l| l.text)
                .collect::<Vec<_>>()
                .join("\n"));
        }
        let mut read = Vec::new();
        for (p, scale, pad) in &passes {
            let ls = lines(&engine, p)?
                .into_iter()
                .map(|mut l| {
                    l.rect = (
                        (l.rect.0 - *pad as f32) / scale,
                        (l.rect.1 - *pad as f32) / scale,
                        l.rect.2 / scale,
                        l.rect.3 / scale,
                    );
                    l
                })
                .collect();
            read.push(ls);
        }
        Ok(super::merge_passes(&read).join("\n"))
    }

    pub fn words(img: &image::RgbaImage) -> Result<Vec<WordBox>, OcrError> {
        let fail = |e: windows::core::Error| OcrError::Failed(format!("Windows OCR: {e}"));
        let limit = OcrEngine::MaxImageDimension().unwrap_or(2600);
        let engine = engine()?;
        let p = super::prepared(img, limit);
        let k = p.width() as f32 / img.width().max(1) as f32;
        let result = engine
            .RecognizeAsync(&bitmap_rgba(&p)?)
            .map_err(fail)?
            .join()
            .map_err(fail)?;
        let mut out = Vec::new();
        for (line, l) in result.Lines().map_err(fail)?.into_iter().enumerate() {
            for word in l.Words().map_err(fail)? {
                let r = word.BoundingRect().map_err(fail)?;
                let text = word.Text().map_err(fail)?.to_string_lossy();
                out.push(WordBox {
                    text,
                    rect: (r.X / k, r.Y / k, r.Width / k, r.Height / k),
                    line,
                });
            }
        }
        Ok(out)
    }

    fn bitmap_rgba(img: &image::RgbaImage) -> Result<SoftwareBitmap, OcrError> {
        let fail = |e: windows::core::Error| OcrError::Failed(format!("Windows OCR: {e}"));
        let w = img.width() as i32;
        let h = img.height() as i32;
        let mut bgra = img.as_raw().clone();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        if let Ok(sb) = SoftwareBitmap::Create(BitmapPixelFormat::Bgra8, w, h) {
            let buffer = sb.LockBuffer(BitmapBufferAccessMode::Write).map_err(fail)?;
            let reference = buffer.CreateReference().map_err(fail)?;
            unsafe {
                let access: IMemoryBufferByteAccess =
                    windows::core::Interface::cast(&reference).map_err(fail)?;
                let mut at = std::ptr::null_mut();
                let mut room = 0u32;
                access.GetBuffer(&mut at, &mut room).map_err(fail)?;
                let into = std::slice::from_raw_parts_mut(at, room as usize);
                let len = into.len().min(bgra.len());
                into[..len].copy_from_slice(&bgra[..len]);
            }
            return Ok(sb);
        }
        let writer = DataWriter::new().map_err(fail)?;
        writer.WriteBytes(&bgra).map_err(fail)?;
        let buf = writer.DetachBuffer().map_err(fail)?;
        SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Bgra8, w, h).map_err(fail)
    }

    fn lines(engine: &OcrEngine, img: &image::RgbaImage) -> Result<Vec<Line>, OcrError> {
        let fail = |e: windows::core::Error| OcrError::Failed(format!("Windows OCR: {e}"));
        let result = engine
            .RecognizeAsync(&bitmap_rgba(img)?)
            .map_err(fail)?
            .join()
            .map_err(fail)?;
        let mut out = Vec::new();
        for line in result.Lines().map_err(fail)? {
            let text = line.Text().map_err(fail)?.to_string_lossy();
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for word in line.Words().map_err(fail)? {
                let r = word.BoundingRect().map_err(fail)?;
                x0 = x0.min(r.X);
                y0 = y0.min(r.Y);
                x1 = x1.max(r.X + r.Width);
                y1 = y1.max(r.Y + r.Height);
            }
            if x1 < x0 {
                x0 = 0.0;
                y0 = 0.0;
                x1 = 0.0;
                y1 = 0.0;
            }
            out.push(Line {
                text,
                rect: (x0, y0, x1 - x0, y1 - y0),
            });
        }
        Ok(out)
    }
}

pub mod wire {
    use std::io::{self, Read, Write};

    use serde_json::{json, Value};

    use super::OcrError;
    use crate::read::WordBox;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OcrOp {
        Text,
        Words,
    }

    #[derive(Debug, PartialEq)]
    pub struct OcrFrame {
        pub id: u64,
        pub op: OcrOp,
        pub img: image::RgbaImage,
    }

    #[derive(Debug, PartialEq)]
    pub enum OcrGot {
        Text(String),
        Words(Vec<WordBox>),
    }

    pub type OcrReply = Result<OcrGot, OcrError>;

    pub const HEAD: usize = 24;
    pub const MOST: usize = 4 << 30;

    pub fn write_frame(w: &mut impl Write, frame: OcrFrame) -> io::Result<()> {
        let (width, height) = frame.img.dimensions();
        let op: u32 = match frame.op {
            OcrOp::Text => 0,
            OcrOp::Words => 1,
        };
        let mut head = Vec::with_capacity(HEAD);
        head.extend(op.to_le_bytes());
        head.extend(frame.id.to_le_bytes());
        head.extend(width.to_le_bytes());
        head.extend(height.to_le_bytes());
        head.extend((width * 4).to_le_bytes());
        w.write_all(&head)?;
        let mut bgra = frame.img.into_raw();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        w.write_all(&bgra)
    }

    pub fn read_frame(r: &mut impl Read) -> io::Result<Option<OcrFrame>> {
        let mut head = [0u8; HEAD];
        match r.read_exact(&mut head) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            other => other?,
        }
        let word =
            |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        let op = match word(0) {
            0 => OcrOp::Text,
            1 => OcrOp::Words,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let mut id = [0u8; 8];
        id.copy_from_slice(&head[4..12]);
        let (width, height, stride) = (word(12), word(16), word(20) as usize);
        let row = width as usize * 4;
        let len = stride.saturating_mul(height as usize);
        if stride < row || len > MOST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut px = vec![0u8; len];
        r.read_exact(&mut px)?;
        let mut rgba = Vec::with_capacity(row * height as usize);
        for line in px.chunks_exact(stride.max(1)).take(height as usize) {
            rgba.extend_from_slice(&line[..row]);
        }
        for p in rgba.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        let img = image::RgbaImage::from_raw(width, height, rgba)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(Some(OcrFrame {
            id: u64::from_le_bytes(id),
            op,
            img,
        }))
    }

    pub fn write_reply(w: &mut impl Write, id: u64, reply: &OcrReply) -> io::Result<()> {
        let v = match reply {
            Ok(OcrGot::Text(t)) => json!({ "id": id, "text": t }),
            Ok(OcrGot::Words(words)) => json!({
                "id": id,
                "words": words
                    .iter()
                    .map(|w| json!([w.text, w.rect.0, w.rect.1, w.rect.2, w.rect.3, w.line]))
                    .collect::<Vec<_>>(),
            }),
            Err(e) => {
                let (kind, why) = match e {
                    OcrError::NoLanguage(s) => ("no_language", s),
                    OcrError::Missing(s) => ("missing", s),
                    OcrError::Failed(s) => ("failed", s),
                };
                json!({ "id": id, "error": kind, "why": why })
            }
        };
        let bytes = v.to_string().into_bytes();
        w.write_all(&(bytes.len() as u32).to_le_bytes())?;
        w.write_all(&bytes)
    }

    pub fn read_reply(r: &mut impl Read) -> io::Result<OcrReply> {
        let mut len = [0u8; 4];
        r.read_exact(&mut len)?;
        let mut bytes = vec![0u8; u32::from_le_bytes(len) as usize];
        r.read_exact(&mut bytes)?;
        let v: Value =
            serde_json::from_slice(&bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        if let Some(t) = text("text") {
            return Ok(Ok(OcrGot::Text(t)));
        }
        if let Some(all) = v.get("words").and_then(Value::as_array) {
            let num = |w: &Value, i: usize| w.get(i).and_then(Value::as_f64).unwrap_or(0.0);
            let words = all
                .iter()
                .map(|w| WordBox {
                    text: w.get(0).and_then(Value::as_str).unwrap_or_default().to_owned(),
                    rect: (
                        num(w, 1) as f32,
                        num(w, 2) as f32,
                        num(w, 3) as f32,
                        num(w, 4) as f32,
                    ),
                    line: num(w, 5) as usize,
                })
                .collect();
            return Ok(Ok(OcrGot::Words(words)));
        }
        let why = text("why").unwrap_or_default();
        Ok(Err(match text("error").as_deref() {
            Some("no_language") => OcrError::NoLanguage(why),
            Some("missing") => OcrError::Missing(why),
            _ => OcrError::Failed(why),
        }))
    }
}

pub fn run_ocr_worker() -> i32 {
    use std::io::Write;
    let mut input = std::io::BufReader::new(std::io::stdin().lock());
    let mut out = std::io::stdout().lock();
    loop {
        let frame = match wire::read_frame(&mut input) {
            Ok(Some(f)) => f,
            Ok(None) => return 0,
            Err(_) => return 1,
        };
        #[cfg(windows)]
        let reply = match frame.op {
            wire::OcrOp::Text => read_text_rgba(&frame.img).map(wire::OcrGot::Text),
            wire::OcrOp::Words => {
                if let Err(why) = crate::com::winrt("text recognition") {
                    Err(OcrError::Failed(why))
                } else {
                    words_here(&frame.img).map(wire::OcrGot::Words)
                }
            }
        };
        #[cfg(not(windows))]
        let reply: wire::OcrReply = match frame.op {
            wire::OcrOp::Text | wire::OcrOp::Words => {
                Err(OcrError::Missing("text recognition needs Windows".to_string()))
            }
        };
        if wire::write_reply(&mut out, frame.id, &reply)
            .and_then(|()| out.flush())
            .is_err()
        {
            return 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_of(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("header");
            writer.write_image_data(rgba).expect("pixels");
        }
        out
    }

    #[test]
    fn a_stored_image_comes_back_with_its_channels_in_the_order_windows_wants() {
        let png = png_of(1, 1, &[10, 20, 30, 255]);
        let (pixels, width, height) = bgra_from_png(&png).expect("decodes");
        assert_eq!((width, height), (1, 1));
        assert_eq!(pixels, vec![30, 20, 10, 255]);
    }

    #[test]
    fn the_size_comes_back_with_it() {
        let png = png_of(3, 2, &[0u8; 3 * 2 * 4]);
        let (pixels, width, height) = bgra_from_png(&png).expect("decodes");
        assert_eq!((width, height), (3, 2));
        assert_eq!(pixels.len(), 3 * 2 * 4);
    }

    #[test]
    fn something_that_is_not_a_picture_says_so() {
        assert!(bgra_from_png(b"not a png at all").is_err());
    }

    #[test]
    fn a_small_picture_is_enlarged_before_it_is_read() {
        let pixels = vec![7u8; 4 * 4 * 4];
        let (out, width, height) = enlarged(&pixels, 4, 4);
        assert_eq!((width, height), (12, 12));
        assert_eq!(out.len(), 12 * 12 * 4);
        assert!(out.iter().all(|byte| *byte == 7));
    }

    #[test]
    fn a_large_enough_picture_is_left_alone() {
        let pixels = vec![3u8; 100 * 90 * 4];
        let (out, width, height) = enlarged(&pixels, 100, 90);
        assert_eq!((width, height), (100, 90));
        assert_eq!(out, pixels);
    }

    #[test]
    fn enlarging_repeats_pixels_rather_than_blending_them() {
        let pixels = vec![0, 0, 0, 255, 255, 255, 255, 255];
        let (out, width, height) = enlarged(&pixels, 2, 1);
        assert_eq!((width, height), (6, 3));
        let row: Vec<u8> = out
            .chunks_exact(4)
            .take(width as usize)
            .map(|pixel| pixel[0])
            .collect();
        assert_eq!(row, vec![0, 0, 0, 255, 255, 255]);
    }

    #[test]
    fn a_picture_shorter_than_it_claims_is_refused() {
        let err = read_bgra(&[0u8; 16], 100, 100).expect_err("should refuse");
        assert!(err.contains("short"), "{err}");
    }

    #[test]
    fn a_picture_with_no_size_is_refused() {
        assert!(read_bgra(&[], 0, 0).is_err());
    }

    #[test]
    fn wire_protocol_round_trips_frames_and_replies_in_process() {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let mut buf = Vec::new();
        wire::write_frame(
            &mut buf,
            wire::OcrFrame {
                id: 42,
                op: wire::OcrOp::Words,
                img: img.clone(),
            },
        )
        .unwrap();
        assert_eq!(buf.len(), wire::HEAD + 3 * 2 * 4);
        assert_eq!(u32::from_le_bytes(buf[0..4].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(buf[4..12].try_into().unwrap()), 42);
        assert_eq!(&buf[wire::HEAD..wire::HEAD + 4], &[30, 20, 10, 255]);

        let mut cursor = std::io::Cursor::new(&buf);
        let decoded = wire::read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(decoded.id, 42);
        assert_eq!(decoded.op, wire::OcrOp::Words);
        assert_eq!(decoded.img, img);
        assert_eq!(wire::read_frame(&mut cursor).unwrap(), None);

        let reply = Ok(wire::OcrGot::Words(vec![WordBox {
            text: "Hello".into(),
            rect: (1.5, 2.5, 20.0, 12.0),
            line: 0,
        }]));
        let mut rbuf = Vec::new();
        wire::write_reply(&mut rbuf, 42, &reply).unwrap();
        let mut rcur = std::io::Cursor::new(&rbuf);
        assert_eq!(wire::read_reply(&mut rcur).unwrap(), reply);

        let err_reply = Err(OcrError::NoLanguage("missing pack".into()));
        rbuf.clear();
        wire::write_reply(&mut rbuf, 43, &err_reply).unwrap();
        let mut rcur = std::io::Cursor::new(&rbuf);
        assert_eq!(wire::read_reply(&mut rcur).unwrap(), err_reply);
    }

    #[test]
    fn multi_pass_merge_and_strips_keep_consensus_and_reading_order() {
        let p = strips(2500);
        assert_eq!(p.len(), 3);
        let merged = merge_strips(
            p,
            vec![
                Ok(vec![WordBox {
                    text: "top".into(),
                    rect: (10.0, 20.0, 30.0, 14.0),
                    line: 0,
                }]),
                Ok(vec![WordBox {
                    text: "mid".into(),
                    rect: (10.0, 200.0, 30.0, 14.0),
                    line: 0,
                }]),
                Ok(vec![WordBox {
                    text: "bot".into(),
                    rect: (10.0, 220.0, 30.0, 14.0),
                    line: 0,
                }]),
            ],
        )
        .unwrap();
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[2].line, 2);

        let passes = vec![
            vec![
                Line {
                    text: "1.6.2".into(),
                    rect: (10.0, 10.0, 40.0, 12.0),
                },
                Line {
                    text: "stray".into(),
                    rect: (10.0, 80.0, 30.0, 10.0),
                },
            ],
            vec![Line {
                text: "1.6.2".into(),
                rect: (10.0, 10.0, 40.0, 12.0),
            }],
            vec![Line {
                text: "1.62".into(),
                rect: (10.0, 10.0, 40.0, 12.0),
            }],
        ];
        assert_eq!(merge_passes(&passes), vec!["1.6.2"]);
        assert!(likeness("Frame", "frame") == 1.0);
        assert_eq!(read_size(50, 20, 2600), (100, 40));
    }
}
