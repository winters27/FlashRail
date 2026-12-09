//! Saving finished, framed screenshots atomically to a configured destination
//! folder (resolved at write time) or a Save As path.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::atomic_file::AtomicFiles;
use crate::file_name::{self, NameFacts};
use crate::frame::{self, OutputFrame, RgbaImage};
use crate::threads::Threads;
use crate::workers::{AnswerGuard, WorkerKind, Workers};

/// Destination setting paired with a fallback folder checked at each save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteFolder {
    pub setting: String,
    pub fallback: PathBuf,
}

/// Resolves which folder to write into right now: `folder.setting` if it
/// currently names an existing directory, else `folder.fallback`. Read at each
/// write so network shares or removable drives mounted after startup work immediately.
pub fn at_write(folder: &WriteFolder) -> PathBuf {
    existing_folder(&folder.setting).unwrap_or_else(|| folder.fallback.clone())
}

fn existing_folder(setting: &str) -> Option<PathBuf> {
    if setting.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(setting.trim())).filter(|p| p.is_dir())
}

/// Destination description for a save request.
#[derive(Clone, Debug)]
pub enum SaveTo {
    Folder {
        folder: WriteFolder,
        pattern: String,
        facts: NameFacts,
        first_folder: bool,
    },
    Path(PathBuf),
}

/// Result of a completed save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub path: PathBuf,
    pub new_folder: Option<PathBuf>,
    pub folder: Option<PathBuf>,
}

/// Queued save request carrying correlation `tag`.
pub struct SaveJob {
    pub tag: u64,
    pub img: RgbaImage,
    pub frame: OutputFrame,
    pub to: SaveTo,
}

/// Save response carrying correlation `tag`.
pub struct SaveAnswer {
    pub tag: u64,
    pub result: Result<Saved, String>,
}

/// Claims a fresh unused file path in `dir` matching `pattern` + `ext` via `create_new`.
pub fn claim(
    dir: &Path,
    pattern: &str,
    facts: &NameFacts,
    ext: &str,
) -> io::Result<(PathBuf, File)> {
    for i in 1..=file_name::CLAIM_TRIES {
        let path = dir.join(format!("{}.{ext}", file_name::candidate(pattern, facts, i)));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free file name"))
}

/// Executes a save synchronously (runs on `WorkerKind::SaveCopy` when scheduled via [`dispatch_save`]).
pub fn save_sync(
    atomic_files: &AtomicFiles,
    img: &RgbaImage,
    frame_style: OutputFrame,
    to: SaveTo,
) -> Result<Saved, String> {
    let framed = frame::apply(img, frame_style);
    let result = match to {
        SaveTo::Folder {
            folder,
            pattern,
            facts,
            first_folder,
        } => {
            let folder = at_write(&folder);
            save_capture(atomic_files, &folder, &pattern, &framed, &facts).map(|path| Saved {
                path,
                new_folder: first_folder.then(|| folder.clone()),
                folder: Some(folder),
            })
        }
        SaveTo::Path(path) => write_image(atomic_files, path, &framed).map(|path| Saved {
            path,
            new_folder: None,
            folder: None,
        }),
    };
    match &result {
        Ok(s) => crate::say!("screenshot written to {}", s.path.display()),
        Err(e) => crate::say!("screenshot not written: {e}"),
    }
    result
}

/// Submits `job` onto the persistent `SaveCopy` worker lane and delivers its [`SaveAnswer`]
/// on `reply`. Uses [`AnswerGuard`] so any panic still replies cleanly with `Err`.
pub fn dispatch_save(
    threads: &Threads,
    workers: &Workers,
    atomic_files: Arc<AtomicFiles>,
    job: SaveJob,
    reply: std::sync::mpsc::Sender<SaveAnswer>,
) -> Result<(), String> {
    let tag = job.tag;
    workers.dispatch(threads, WorkerKind::SaveCopy, move || {
        let guard = AnswerGuard::new(reply, move || SaveAnswer {
            tag,
            result: Err("save worker stopped before answering".to_owned()),
        });
        let result = save_sync(&atomic_files, &job.img, job.frame, job.to);
        guard.answer(SaveAnswer { tag, result });
    })
}

/// Encodes `img` as PNG into `file` and flushes explicitly so full-disk errors surface.
pub fn write_png(img: &RgbaImage, file: &mut File) -> io::Result<()> {
    let mut out = BufWriter::new(file);
    let mut encoder = png::Encoder::new(&mut out, img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer
        .write_image_data(&img.rgba)
        .map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    out.flush()
}

/// Encodes `img` as an uncompressed 24-bpp BMP laid over white (no alpha loss/black margins).
pub fn write_bmp(img: &RgbaImage, file: &mut File) -> io::Result<()> {
    let flat = frame::on_white(img);
    let w = flat.width;
    let h = flat.height;
    let row_bytes = (w as usize) * 3;
    let padded_row = (row_bytes + 3) & !3;
    let pixel_size = padded_row.saturating_mul(h as usize);
    let file_size = 54usize.saturating_add(pixel_size);

    let mut out = BufWriter::new(file);
    // BITMAPFILEHEADER (14 bytes)
    out.write_all(b"BM")?;
    out.write_all(&(file_size as u32).to_le_bytes())?;
    out.write_all(&0u32.to_le_bytes())?;
    out.write_all(&54u32.to_le_bytes())?;

    // BITMAPINFOHEADER (40 bytes)
    out.write_all(&40u32.to_le_bytes())?;
    out.write_all(&(w as i32).to_le_bytes())?;
    out.write_all(&(h as i32).to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&24u16.to_le_bytes())?;
    out.write_all(&0u32.to_le_bytes())?;
    out.write_all(&(pixel_size as u32).to_le_bytes())?;
    out.write_all(&0i32.to_le_bytes())?;
    out.write_all(&0i32.to_le_bytes())?;
    out.write_all(&0u32.to_le_bytes())?;
    out.write_all(&0u32.to_le_bytes())?;

    let pad_len = padded_row - row_bytes;
    let pad = [0u8; 3];
    let mut row_buf = Vec::with_capacity(row_bytes);
    // Standard BMP writes scanlines bottom-up.
    for y in (0..h).rev() {
        row_buf.clear();
        let row_start = (y as usize) * (w as usize) * 4;
        for px in flat.rgba[row_start..row_start + (w as usize) * 4].chunks_exact(4) {
            row_buf.push(px[2]);
            row_buf.push(px[1]);
            row_buf.push(px[0]);
        }
        out.write_all(&row_buf)?;
        if pad_len > 0 {
            out.write_all(&pad[..pad_len])?;
        }
    }
    out.flush()
}

fn save_capture(
    atomic_files: &AtomicFiles,
    folder: &Path,
    pattern: &str,
    framed: &RgbaImage,
    facts: &NameFacts,
) -> Result<PathBuf, String> {
    let folder_text = folder.display().to_string();
    std::fs::create_dir_all(folder)
        .map_err(|e| format!("could not prepare screenshots folder `{folder_text}`: {e}"))?;
    let (path, claimed) = claim(folder, pattern, facts, "png")
        .map_err(|e| format!("could not save screenshot in `{folder_text}`: {e}"))?;
    drop(claimed);
    if let Err(reason) = atomic_files.write_atomic_by(&path, |file| write_png(framed, file)) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("could not write `{}`: {reason}", path.display()));
    }
    Ok(path)
}

/// Writes `img` atomically to `path` supporting PNG, JPEG, WebP, BMP, TIFF, and ICO.
pub fn write_image(
    atomic_files: &AtomicFiles,
    path: PathBuf,
    img: &RgbaImage,
) -> Result<PathBuf, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let target = match ext.as_deref() {
        Some("bmp") => {
            atomic_files
                .write_atomic_by(&path, |file| write_bmp(img, file))
                .map_err(|e| format!("could not write `{}`: {e}", path.display()))?;
            return Ok(path);
        }
        Some("jpg" | "jpeg") => {
            write_jpeg(atomic_files, &path, img)?;
            return Ok(path);
        }
        Some("webp") => {
            write_via_image(atomic_files, &path, img, image::ImageFormat::WebP)?;
            return Ok(path);
        }
        Some("tif" | "tiff") => {
            write_via_image(atomic_files, &path, img, image::ImageFormat::Tiff)?;
            return Ok(path);
        }
        Some("ico") => {
            write_ico(atomic_files, &path, img)?;
            return Ok(path);
        }
        Some("png") => path,
        _ => {
            let mut named = path.into_os_string();
            named.push(".png");
            PathBuf::from(named)
        }
    };
    atomic_files
        .write_atomic_by(&target, |file| write_png(img, file))
        .map_err(|e| format!("could not write `{}`: {e}", target.display()))?;
    Ok(target)
}

fn write_jpeg(atomic_files: &AtomicFiles, path: &Path, img: &RgbaImage) -> Result<(), String> {
    let flat = frame::on_white(img);
    let buf = image::RgbaImage::from_raw(flat.width, flat.height, flat.rgba)
        .ok_or_else(|| "invalid image buffer for JPEG encode".to_string())?;
    let rgb = image::DynamicImage::ImageRgba8(buf).to_rgb8();
    atomic_files
        .write_atomic_by(path, |file| {
            let mut out = BufWriter::new(file);
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92)
                .encode_image(&rgb)
                .map_err(io::Error::other)?;
            out.flush()
        })
        .map_err(|e| format!("could not write `{}`: {e}", path.display()))
}

fn write_via_image(
    atomic_files: &AtomicFiles,
    path: &Path,
    img: &RgbaImage,
    format: image::ImageFormat,
) -> Result<(), String> {
    let buf = image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
        .ok_or_else(|| "invalid image buffer for encode".to_string())?;
    atomic_files
        .write_atomic_by(path, |file| {
            let mut out = BufWriter::new(file);
            image::DynamicImage::ImageRgba8(buf.clone())
                .write_to(&mut out, format)
                .map_err(io::Error::other)?;
            out.flush()
        })
        .map_err(|e| format!("could not write `{}`: {e}", path.display()))
}

fn write_ico(atomic_files: &AtomicFiles, path: &Path, img: &RgbaImage) -> Result<(), String> {
    let (w, h) = (img.width.clamp(1, 256), img.height.clamp(1, 256));
    let mut raw = image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
        .ok_or_else(|| "invalid image buffer for ICO encode".to_string())?;
    if img.width > 256 || img.height > 256 {
        raw = image::imageops::resize(&raw, w, h, image::imageops::FilterType::Lanczos3);
    }
    atomic_files
        .write_atomic_by(path, |file| {
            let mut out = BufWriter::new(file);
            image::DynamicImage::ImageRgba8(raw.clone())
                .write_to(&mut out, image::ImageFormat::Ico)
                .map_err(io::Error::other)?;
            out.flush()
        })
        .map_err(|e| format!("could not write `{}`: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flashrail-save-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn facts(pic: &RgbaImage) -> NameFacts {
        NameFacts::at(chrono::Local::now(), pic.width, pic.height)
    }

    fn decode_png_dims(path: &Path) -> (u32, u32) {
        let file = File::open(path).expect("open png");
        let decoder = png::Decoder::new(std::io::BufReader::new(file));
        let reader = decoder.read_info().expect("decode png header");
        let info = reader.info();
        (info.width, info.height)
    }

    fn run_via_worker(img: RgbaImage, frame: OutputFrame, to: SaveTo) -> SaveAnswer {
        let threads = Threads::new().expect("runtime");
        let workers = Workers::new();
        let atomic_files = Arc::new(AtomicFiles::new());
        let (tx, rx) = std::sync::mpsc::channel();
        dispatch_save(
            &threads,
            &workers,
            atomic_files,
            SaveJob {
                tag: 7,
                img,
                frame,
                to,
            },
            tx,
        )
        .expect("dispatch save");
        let answer = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("worker answered");
        workers.close_all();
        let _ = threads.stop_all(std::time::Instant::now() + Duration::from_secs(5));
        answer
    }

    fn setting(dir: &Path) -> WriteFolder {
        WriteFolder {
            setting: dir.to_string_lossy().into_owned(),
            fallback: dir.join("never"),
        }
    }

    #[test]
    fn a_save_writes_the_framed_picture_through_the_worker_and_answers() {
        let dir = scratch_dir("job");
        let pic = RgbaImage::from_pixel(6, 6, [1, 2, 3, 255]);
        let to = SaveTo::Folder {
            folder: setting(&dir),
            pattern: "shot".into(),
            facts: facts(&pic),
            first_folder: true,
        };
        let SaveAnswer {
            tag: 7,
            result: Ok(saved),
        } = run_via_worker(pic.clone(), OutputFrame::Border, to)
        else {
            panic!("saved with tag 7");
        };
        assert_eq!(saved.path, dir.join("shot.png"));
        assert_eq!(saved.new_folder, Some(dir.clone()));
        assert_eq!(decode_png_dims(&saved.path), (10, 10));

        let again = SaveTo::Folder {
            folder: setting(&dir),
            pattern: "shot".into(),
            facts: facts(&pic),
            first_folder: false,
        };
        let SaveAnswer {
            result: Ok(second), ..
        } = run_via_worker(pic, OutputFrame::None, again)
        else {
            panic!("second saved");
        };
        assert_eq!(second.path, dir.join("shot (2).png"));
        assert_eq!(second.new_folder, None);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_folder_is_decided_at_each_save() {
        let dir = scratch_dir("atwrite");
        let (configured, fallback) = (dir.join("share"), dir.join("pictures"));
        let pic = RgbaImage::from_pixel(4, 4, [1, 2, 3, 255]);
        let folder = WriteFolder {
            setting: configured.to_string_lossy().into_owned(),
            fallback: fallback.clone(),
        };
        let to = |f: &WriteFolder| SaveTo::Folder {
            folder: f.clone(),
            pattern: "shot".into(),
            facts: facts(&pic),
            first_folder: false,
        };

        let SaveAnswer {
            result: Ok(first), ..
        } = run_via_worker(pic.clone(), OutputFrame::None, to(&folder))
        else {
            panic!("saved fallback");
        };
        assert_eq!(first.folder.as_deref(), Some(fallback.as_path()));
        assert_eq!(first.path, fallback.join("shot.png"));
        assert!(
            !configured.exists(),
            "missing configured folder must not be created ahead of time"
        );

        std::fs::create_dir_all(&configured).unwrap();
        let next_to = to(&folder);
        let SaveAnswer {
            result: Ok(next), ..
        } = run_via_worker(pic, OutputFrame::None, next_to)
        else {
            panic!("saved configured");
        };
        assert_eq!(next.folder.as_deref(), Some(configured.as_path()));
        assert_eq!(next.path, configured.join("shot.png"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bmp_lays_transparency_on_white_and_encodes_valid_header() {
        let dir = scratch_dir("bmp");
        let atomic_files = AtomicFiles::new();
        let clear = RgbaImage::from_pixel(5, 3, [0, 0, 0, 0]);
        let path = write_image(&atomic_files, dir.join("clear.bmp"), &clear).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..2], b"BM");
        let w = i32::from_le_bytes(bytes[18..22].try_into().unwrap());
        let h = i32::from_le_bytes(bytes[22..26].try_into().unwrap());
        assert_eq!((w, h), (5, 3));
        // Row stride for 5 px at 24bpp = 15 bytes padded to 16 bytes; 3 rows = 48 pixel bytes + 54 header.
        assert_eq!(bytes.len(), 54 + 16 * 3);
        // Bottom-left pixel BGR is pure white (255, 255, 255).
        assert_eq!(&bytes[54..57], &[255, 255, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_without_an_image_extension_gets_png() {
        let dir = scratch_dir("noext");
        let atomic_files = AtomicFiles::new();
        let pic = RgbaImage::from_pixel(4, 4, [10, 20, 30, 255]);
        let written = write_image(&atomic_files, dir.join("shot"), &pic).unwrap();
        assert_eq!(written, dir.join("shot.png"));
        assert_eq!(decode_png_dims(&written), (4, 4));

        let upper = write_image(&atomic_files, dir.join("TWO.PNG"), &pic).unwrap();
        assert_eq!(upper, dir.join("TWO.PNG"));
        let smaller = RgbaImage::from_pixel(2, 2, [1, 1, 1, 255]);
        let replaced = write_image(&atomic_files, dir.join("TWO.PNG"), &smaller).unwrap();
        assert_eq!(decode_png_dims(&replaced), (2, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jpeg_webp_tiff_and_ico_encode_cleanly() {
        let dir = scratch_dir("codecs");
        let atomic_files = AtomicFiles::new();
        let clear = RgbaImage::from_pixel(16, 12, [10, 20, 30, 0]);
        for (ext, magic) in [
            ("jpg", &[0xffu8, 0xd8][..]),
            ("webp", b"RIFF"),
            ("tiff", b"II*\0"),
            ("ico", &[0x00, 0x00, 0x01, 0x00][..]),
        ] {
            let p = write_image(&atomic_files, dir.join(format!("shot.{ext}")), &clear).unwrap();
            let bytes = std::fs::read(&p).unwrap();
            assert!(!bytes.is_empty(), "{ext}");
            if ext == "tiff" {
                assert!(bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*"));
            } else {
                assert!(bytes.starts_with(magic), "{ext} magic mismatch: {:?}", &bytes[..4]);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_that_cannot_be_made_names_itself() {
        let dir = scratch_dir("nofolder");
        let atomic_files = AtomicFiles::new();
        let blocker = dir.join("file");
        std::fs::write(&blocker, b"x").unwrap();
        let pic = RgbaImage::from_pixel(4, 4, [10, 20, 30, 255]);
        let err = save_capture(
            &atomic_files,
            &blocker.join("inside"),
            "shot",
            &pic,
            &facts(&pic),
        )
        .unwrap_err();
        assert!(err.contains("inside"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
