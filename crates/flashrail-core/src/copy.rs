//! Clipboard image and text writing with output framing, white shadow backing,
//! and Win32 clipboard-release touch.

use std::borrow::Cow;

use crate::frame::{self, OutputFrame, RgbaImage};
use crate::platform::{ClipboardImage, Platform};
use crate::threads::Threads;
use crate::workers::{AnswerGuard, WorkerKind, Workers};

/// Request payload dispatched to [`WorkerKind::SaveCopy`] for clipboard copies.
#[derive(Clone, Debug)]
pub enum CopyWhat {
    Picture { img: RgbaImage, frame: OutputFrame },
    Text(String),
    Release,
}

/// Completed clipboard action outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Copied {
    Picture((u32, u32)),
    Text,
    Released,
}

/// Request carrying correlation `tag`.
pub struct CopyJob {
    pub tag: u64,
    pub what: CopyWhat,
}

/// Answer carrying correlation `tag`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyAnswer {
    pub tag: u64,
    pub result: Result<Copied, String>,
}

/// Prepares `img` with `style` (compositing any transparent drop shadow onto
/// white) and converts it into Flashrail's [`ClipboardImage`].
pub fn prepare_clipboard_image(img: &RgbaImage, style: OutputFrame) -> ClipboardImage {
    let framed = frame::for_clipboard(img, style);
    ClipboardImage {
        width: framed.width as usize,
        height: framed.height as usize,
        rgba: framed.rgba,
    }
}

/// Puts a framed RGBA image onto the clipboard via `platform`.
pub fn copy_image_via(
    platform: &dyn Platform,
    img: &RgbaImage,
    style: OutputFrame,
) -> Result<(u32, u32), String> {
    let prepared = prepare_clipboard_image(img, style);
    let dims = (prepared.width as u32, prepared.height as u32);
    platform
        .set_clipboard_image(&prepared)
        .map_err(|e| e.to_string())?;
    crate::say!("{}x{} picture on the clipboard", dims.0, dims.1);
    Ok(dims)
}

/// Puts an RGBA bitmap directly onto the OS clipboard via `arboard`.
pub fn copy_image_arboard(img: &RgbaImage, style: OutputFrame) -> Result<(u32, u32), String> {
    let framed = frame::for_clipboard(img, style);
    let dims = (framed.width, framed.height);
    let data = arboard::ImageData {
        width: framed.width as usize,
        height: framed.height as usize,
        bytes: Cow::Borrowed(&framed.rgba),
    };
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_image(data).map_err(|e| e.to_string())?;
    Ok(dims)
}

/// Puts plain text directly onto the OS clipboard via `arboard`.
pub fn copy_text_arboard(text: &str) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_text(text.to_owned()).map_err(|e| e.to_string())
}

/// Opens and immediately closes the Windows clipboard so delayed-rendered
/// clipboard memory released by another app is reclaimed promptly.
#[cfg(target_os = "windows")]
pub fn touch_release() -> bool {
    use windows::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
    // SAFETY: passing `None` checks/closes process clipboard ownership safely.
    unsafe {
        let opened = OpenClipboard(None).is_ok();
        if opened {
            let _ = CloseClipboard();
        }
        opened
    }
}

#[cfg(not(target_os = "windows"))]
pub fn touch_release() -> bool {
    true
}

/// Executes a [`CopyJob`] against `platform` (testable without touching host clipboard).
pub fn run_with_platform(platform: &dyn Platform, job: CopyJob) -> CopyAnswer {
    let result = match job.what {
        CopyWhat::Picture { img, frame } => {
            copy_image_via(platform, &img, frame).map(Copied::Picture)
        }
        CopyWhat::Text(text) => platform
            .set_clipboard_text(&text)
            .map(|()| Copied::Text)
            .map_err(|e| e.to_string()),
        CopyWhat::Release => {
            let _ = touch_release();
            Ok(Copied::Released)
        }
    };
    CopyAnswer {
        tag: job.tag,
        result,
    }
}

/// Runs a [`CopyJob`] on `WorkerKind::SaveCopy` using `platform`.
pub fn dispatch_copy(
    threads: &Threads,
    workers: &Workers,
    platform: std::sync::Arc<dyn Platform>,
    job: CopyJob,
    reply: std::sync::mpsc::Sender<CopyAnswer>,
) -> Result<(), String> {
    let tag = job.tag;
    workers.dispatch(threads, WorkerKind::SaveCopy, move || {
        let guard = AnswerGuard::new(reply, move || CopyAnswer {
            tag,
            result: Err("copy worker stopped before answering".to_owned()),
        });
        let answer = run_with_platform(&*platform, job);
        guard.answer(answer);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{ClipboardImage, PlatformCall};
    use std::time::Duration;

    #[test]
    fn clipboard_copy_frames_shadow_over_white_and_preserves_size() {
        let img = RgbaImage::from_pixel(40, 30, [200, 30, 30, 255]);
        let prepared = prepare_clipboard_image(&img, OutputFrame::Shadow);
        assert_eq!(
            (prepared.width as u32, prepared.height as u32),
            frame::clipboard_size((40, 30), OutputFrame::Shadow)
        );
        // Top-left transparent margin must become opaque white [255, 255, 255, 255].
        assert_eq!(&prepared.rgba[0..4], &[255, 255, 255, 255]);
        assert!(prepared.rgba.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn copy_job_dispatches_through_worker_and_records_platform_payload() {
        let threads = Threads::new().expect("runtime");
        let workers = Workers::new();
        let fake = std::sync::Arc::new(crate::platform::FakePlatform::new());
        let (tx, rx) = std::sync::mpsc::channel();
        let img = RgbaImage::from_pixel(8, 6, [12, 34, 56, 255]);

        dispatch_copy(
            &threads,
            &workers,
            fake.clone(),
            CopyJob {
                tag: 19,
                what: CopyWhat::Picture {
                    img,
                    frame: OutputFrame::Border,
                },
            },
            tx,
        )
        .expect("dispatch copy");

        let answer = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("copy answer");
        assert_eq!(answer.tag, 19);
        assert_eq!(answer.result, Ok(Copied::Picture((12, 10))));

        let calls = fake.calls();
        assert!(matches!(
            calls.as_slice(),
            [PlatformCall::SetClipboardImage(ClipboardImage {
                width: 12,
                height: 10,
                ..
            })]
        ));

        let text_ans = run_with_platform(
            &*fake,
            CopyJob {
                tag: 20,
                what: CopyWhat::Text("hello".into()),
            },
        );
        assert_eq!(text_ans.result, Ok(Copied::Text));

        workers.close_all();
        let _ = threads.stop_all(std::time::Instant::now() + Duration::from_secs(5));
    }
}
