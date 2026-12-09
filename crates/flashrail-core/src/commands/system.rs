//! Everything the launcher can do to itself or to the machine.


use crate::core::Core;
use crate::registry::Frecency;
use crate::state::data_dir;
use crate::{log, summon};

/// Rescans every enabled source.
///
/// Returns as soon as the scan is queued rather than waiting for it: the
/// launcher keeps answering from the old index and re-queries when
/// `flashrail://registry-updated` lands.
pub fn rebuild_index(core: &'static Core) {
    crate::reload_index(core);
}

/// Summons the launcher, optionally with something to run on arrival.
///
/// The notification-area menu is a separate window, so choosing an entry there
/// is an intent expressed from outside the launcher. The command is a thin
/// adapter over `summon::show_with`; which screen "clipboard" means is the
/// page's business, not Rust's.
pub fn summon_with(core: &'static Core, command: Option<String>) {
    summon::show_with(core, command);
}

/// Opens the log in whatever reads a text file.
pub fn open_log(core: &'static Core) -> Result<(), String> {
    let path = log::path().ok_or_else(|| "The log has not been opened".to_string())?;

    crate::reach::open(core, &path.to_string_lossy(), None)
}

/// Reveals the folder holding preferences, the index cache and the log.
pub fn open_data_folder(core: &'static Core) -> Result<(), String> {
    let dir = data_dir(core);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    crate::reach::open(core, &dir.to_string_lossy(), None)
}

/// Forgets which entries have been launched, so ranking starts over.
pub async fn clear_usage_history(core: &'static Core) -> Result<(), String> {
    let (path, text) = core.registry.record(|ranking| {
        ranking.frecency = Frecency::default();
        ranking.path.clone()
    });

    let text = text.ok_or_else(|| "could not write the ranking history".to_string())?;
    crate::registry::Frecency::write(&path, &text).map_err(|e| e.to_string())
}

/// The icon for a launchable, as a data URI.
///
/// Requested lazily per row rather than resolved for the whole index: a
/// machine has hundreds of Start Menu entries and only a handful are ever on
/// screen. Results are cached, misses included.
pub async fn app_icon(core: &'static Core, path: String) -> Result<Option<String>, String> {
    // Nothing here fails; the `Result` is the shape the window already reads.
    Ok(core.icons.data_uri(&path))
}

/// The icon for a launchable as PNG bytes, extracted where blocking is allowed: the native
/// launcher's ask, which draws the image itself.
///
/// Asked for every row drawn, so never on the blocking pool: the read is the core's icon table's
/// ([`Core::icon_reads`]), one per file and two to a volume on threads a quit does not wait for,
/// because the file can be on a share that does not answer. A picture file's is a table of its
/// own ([`Core::thumbnail_reads`], chosen by the name with no stat), so a slow thumbnail never
/// holds a place a program's icon is read in. The wait ends when this future is dropped, and a
/// read still queued for it is never started.
pub async fn app_icon_png(core: &'static Core, path: String) -> Result<Option<Vec<u8>>, String> {
    let reads = if crate::icons::thumbnailed_name(&path) {
        &core.thumbnail_reads
    } else {
        &core.icon_reads
    };
    let found = reads
        .of(&path, path.clone())
        .await
        .ok_or_else(|| "the icon could not be read: Flashrail is stopping".to_string())?;
    Ok((*found)
        .as_deref()
        .and_then(crate::launcher::marks::png_of))
}

/// Closes Flashrail entirely.
///
/// A launcher is normally dismissed rather than quit, so this is deliberately
/// only reachable from the menu: there is no accidental path to it.
pub fn quit_app(core: &'static Core) {
    crate::crash::quitting(core);
    core.shell.exit(0);
}

/// Puts the launcher away. Bound to Escape in the UI.
pub fn dismiss(core: &'static Core) {
    drop(summon::dismiss(core, crate::presenter::Dismiss::Restore));
}

/// Puts the picking overlay over every screen.
pub async fn begin_capture(core: &'static Core) -> Result<(), String> {
    put_overlay_up(core).await
}

/// Freezes the screen and asks for the picking overlay over it.
///
/// The overlay covers the virtual screen in physical pixels, deliberately,
/// and whatever draws it places it so: it has to line up with the screen
/// exactly or the rectangle somebody drags is not the rectangle that gets
/// copied, and logical pixels differ from physical ones by the display's
/// scaling. On a desk with a 150% display and a 100% one there is no single
/// scale that would work. The frozen picture says where it starts.
///
/// A presenter that cannot draw the overlay is asked before the screen is
/// read and before the launcher is held, so nothing is taken or held for an
/// overlay that will not appear.
pub async fn put_overlay_up(core: &'static crate::core::Core) -> Result<(), String> {
    // Refused here as well as at the picture, which is not the same check
    // twice. The overlay is a full-screen thing somebody drags a rectangle
    // across, and putting it up in order to say no at the end of it would be
    // a worse way of saying the same word.
    let allowed = crate::privacy::allow(&core.privacy)?;

    if !core.shell.can_open(crate::presenter::Window::Capture) {
        return Err(crate::presenter::NotNative(crate::presenter::Window::Capture).to_string());
    }

    let (left, top, width, height) = core.platform.virtual_screen();
    if width <= 0 || height <= 0 {
        return Err("no screens were found".to_string());
    }

    /*
     * The screen as it is at the press, before anything of Flashrail's appears.
     *
     * Showing the overlay takes the foreground, and whatever was hovered
     * (a tooltip, a hover state, an open menu) goes away when its window
     * loses it. Taken first, the picture still has it. The overlay shows
     * this picture rather than the live screen, and an area is cut from it
     * rather than read again, so what is dragged over is what is copied and
     * nothing of the overlay can be in it.
     */
    let platform = core.platform.clone();
    let shot = tokio::task::spawn_blocking(move || {
        platform.capture_region(&allowed, (left, top, width, height))
    })
    .await
    .map_err(|err| format!("the capture failed: {err}"))??;
    *core
        .frozen
        .0
        .lock()
        .map_err(|_| "frozen screen slot poisoned".to_string())? = Some(FrozenScreen {
        shot,
        left,
        top,
    });

    // The launcher stays where it is, and in the picture if that is what
    // somebody is after; a screenshot of Flashrail is a screenshot like any other.
    // The overlay is about to take the keyboard, which would otherwise read
    // as clicking away, so the hold is taken before it is asked for.
    crate::keep_main_through_capture(core);

    if let Err(refused) = core.shell.open(crate::presenter::Window::Capture, "capture") {
        forget_frozen(core);
        core.launcher.release_capture();
        return Err(refused.to_string());
    }

    Ok(())
}

/// The overlay or the editor is up, and `took_focus` says whether it got the keyboard.
///
/// Both want the keyboard: the overlay reads Escape and the mouse. A
/// screenshot key blocked by an elevated window in front used to do nothing
/// and say nothing, while the summon key in the same moment explained
/// itself; this is the same rule and the same report.
pub fn overlay_shown(core: &'static crate::core::Core, took_focus: bool) {
    #[cfg(windows)]
    crate::summon::report_capture_focus(core, took_focus);
    #[cfg(not(windows))]
    let _ = (core, took_focus);
}

/// The windows the picker can offer, topmost first.
///
/// Asked for once when the overlay opens rather than per pointer move: a
/// window list is a Win32 enumeration and the desk does not rearrange itself
/// while somebody is choosing.
///
/// The overlay itself is left out, or it would be the answer everywhere.
pub async fn capture_targets(core: &'static Core) -> Result<Vec<CaptureTarget>, String> {
    Ok(capture_targets_of(core, crate::windowing::list()))
}

/// The windows of `listed` a capture can offer: not minimised, and none of Flashrail's own.
pub fn capture_targets_of(
    core: &'static crate::core::Core,
    listed: Vec<crate::windowing::Window>,
) -> Vec<CaptureTarget> {
    let ours = core.shell.own_windows();

    listed
        .into_iter()
        .filter(|window| !window.minimized && !ours.contains(&window.id))
        .map(|window| CaptureTarget {
            id: window.id,
            title: window.title,
            app: window.app,
            left: window.rect.x,
            top: window.rect.y,
            width: window.rect.width,
            height: window.rect.height,
        })
        .collect()
}

/// A window the picker can capture, in the screen's own pixels.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTarget {
    pub id: isize,
    pub title: String,
    pub app: String,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// The whole screen as it was when the capture key was pressed.
///
/// Held only while the overlay is up: 33 MB across two displays is fine for
/// the seconds somebody spends choosing and not fine at rest, so every way
/// the overlay comes down drops it (`take_overlay_down`, `cancel_overlay`).
pub struct FrozenScreen {
    pub shot: crate::capture::Shot,
    /// Where the picture's first pixel is on the screen. The virtual screen
    /// can start at a negative x and y.
    pub left: i32,
    pub top: i32,
}

#[derive(Default)]
pub struct Frozen(pub std::sync::Mutex<Option<FrozenScreen>>);

/// Raw frozen screen geometry + fast-encoded PNG for the native GPUI capture overlay.
pub fn frozen_snapshot(core: &'static crate::core::Core) -> Option<(i32, i32, i32, i32, Vec<u8>)> {
    let held = core.frozen.0.lock().ok()?;
    let frozen = held.as_ref()?;
    let png = frozen.shot.to_png_for_showing().ok()?;
    Some((
        frozen.left,
        frozen.top,
        frozen.shot.width,
        frozen.shot.height,
        png,
    ))
}

/// Samples a single pixel from the frozen desktop at physical screen `(x, y)` for the live eyedropper loupe.
pub fn sample_frozen_pixel(
    core: &'static crate::core::Core,
    screen_x: i32,
    screen_y: i32,
) -> Option<crate::colour::Colour> {
    let held = core.frozen.0.lock().ok()?;
    let frozen = held.as_ref()?;
    let rx = screen_x - frozen.left;
    let ry = screen_y - frozen.top;
    if rx < 0 || ry < 0 || rx >= frozen.shot.width || ry >= frozen.shot.height {
        return None;
    }
    let idx = ((ry as usize) * (frozen.shot.width as usize) + (rx as usize)) * 4;
    if idx + 3 >= frozen.shot.pixels.len() {
        return None;
    }
    crate::colour::Colour::from_bgra(&frozen.shot.pixels[idx..idx + 4])
}

/// Captures a rectangle of the frozen screen with an explicit post-capture action override
/// (`Some(true)` forces Markup editor, `Some(false)` copies immediately without opening editor,
/// `None` honors `prefs.screenshot.after`).
pub async fn capture_area_mode(
    core: &'static Core,
    region: Region,
    open_editor: Option<bool>,
) -> Result<String, String> {
    let frozen = forget_frozen(core);
    take_overlay_down(core).await;

    let allowed = crate::privacy::allow(&core.privacy)?;
    let cut = frozen.and_then(|it| {
        it.shot
            .crop(region.left - it.left, region.top - it.top, region.width, region.height)
    });
    let platform = core.platform.clone();
    let shot = match cut {
        Some(shot) => shot,
        None => tokio::task::spawn_blocking(move || {
            platform.capture_region(
                &allowed,
                (region.left, region.top, region.width, region.height),
            )
        })
        .await
        .map_err(|err| format!("the capture failed: {err}"))??,
    };

    let size = format!("{}x{}", shot.width, shot.height);
    let png = shot.to_png()?;
    put_image_on_clipboard(core, shot)?;

    let should_edit = match open_editor {
        Some(v) => v,
        None => core.prefs.inner.lock().await.screenshot.after == crate::preferences::AfterCapture::Edit,
    };
    if should_edit {
        *core
            .marking
            .0
            .lock()
            .map_err(|_| "markup slot poisoned".to_string())? = Some(png);
        if let Ok(mut ed) = core.editable_markup.markup.lock() {
            *ed = None;
        }
        if let Err(refused) = core.shell.open(crate::presenter::Window::Markup, "markup") {
            forget_marking(core);
            crate::say!("the picture was copied, and not opened for marking up: {refused}");
        }
    }
    Ok(format!("Copied a {size} picture"))
}

/// Captures a rectangle of the frozen screen, copies it to the clipboard, and
/// pins the exact captured PNG directly (no clipboard-history race).
pub async fn capture_area_and_pin(core: &'static Core, region: Region) -> Result<String, String> {
    let frozen = forget_frozen(core);
    take_overlay_down(core).await;

    let allowed = crate::privacy::allow(&core.privacy)?;
    let cut = frozen.and_then(|it| {
        it.shot
            .crop(region.left - it.left, region.top - it.top, region.width, region.height)
    });
    let platform = core.platform.clone();
    let shot = match cut {
        Some(shot) => shot,
        None => tokio::task::spawn_blocking(move || {
            platform.capture_region(
                &allowed,
                (region.left, region.top, region.width, region.height),
            )
        })
        .await
        .map_err(|err| format!("the capture failed: {err}"))??,
    };

    let size = format!("{}x{}", shot.width, shot.height);
    let png = shot.to_png()?;
    put_image_on_clipboard(core, shot)?;
    pin_bytes(core, png, None)?;
    Ok(format!("Pinned a {size} picture"))
}

/// Captures a rectangle of the frozen screen and decodes any QR codes inside it,
/// copying the first decoded payload to the clipboard.
pub async fn scan_qr_region(core: &'static Core, region: Region) -> Result<Vec<String>, String> {
    take_overlay_down(core).await;
    let allowed = crate::privacy::allow(&core.privacy)?;
    let platform = core.platform.clone();
    let codes = tokio::task::spawn_blocking(move || {
        let shot = platform.capture_region(
            &allowed,
            (region.left, region.top, region.width, region.height),
        )?;
        crate::qr::decode_bgra(&shot.pixels, shot.width, shot.height)
    })
    .await
    .map_err(|err| format!("QR scan failed: {err}"))??;
    if let Some(first) = codes.first() {
        let _ = crate::selection::traced("copy qr code", || {
            core.platform.set_clipboard_text(first)
        });
    }
    Ok(codes)
}

/// Captures a vertically scrolling region by taking stacked frames while sending
/// downward mouse wheel ticks inside `region`, then stitching overlaps cleanly.
pub async fn capture_scrolling_region(
    core: &'static Core,
    region: Region,
) -> Result<String, String> {
    forget_frozen(core);
    take_overlay_down(core).await;

    crate::privacy::allow(&core.privacy)?;
    let platform = core.platform.clone();

    let shot = tokio::task::spawn_blocking(move || {
        const MAX_STEPS: usize = 24;
        let mut frames = Vec::with_capacity(MAX_STEPS);
        for step in 0..MAX_STEPS {
            // Re-check Private Mode on every step so enabling it mid-scroll stops immediately.
            let allowed = crate::privacy::allow(&core.privacy)?;
            let frame = platform.capture_region(
                &allowed,
                (region.left, region.top, region.width, region.height),
            )?;
            let unchanged = frames
                .last()
                .is_some_and(|prev: &crate::capture::Shot| prev.pixels == frame.pixels);
            frames.push(frame);
            if step > 0 && unchanged {
                break;
            }
            #[cfg(windows)]
            send_scroll_down(
                region.left + (region.width * 7) / 8,
                region.top + (region.height * 7) / 8,
            );
            std::thread::sleep(std::time::Duration::from_millis(260));
        }
        crate::markup::stitch_vertical(&frames)
    })
    .await
    .map_err(|err| format!("scrolling capture failed: {err}"))??;

    let size = format!("{}x{}", shot.width, shot.height);
    after_capture(core, shot).await?;
    Ok(format!("Captured scrolling {size} picture"))
}

#[cfg(windows)]
fn send_scroll_down(screen_x: i32, screen_y: i32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    };
    use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

    // SAFETY: moves cursor into the target scroll region and dispatches one wheel notch.
    unsafe {
        let _ = SetCursorPos(screen_x, screen_y);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: (-360i32) as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

/// Begins a screen video or GIF recording by letting the user choose a region,
/// then opening the native `Window::Record` countdown and REC HUD window.
pub async fn begin_recording(
    core: &'static Core,
    format: crate::record::RecordFormat,
) -> Result<String, String> {
    let purpose = match format {
        crate::record::RecordFormat::Gif => Purpose::RecordGif,
        _ => Purpose::RecordVideo,
    };
    let region = choose_region(core, purpose).await?;
    start_recording_region(core, region, format).await
}

/// Starts countdown + native Recording HUD for `region` and `format`.
pub async fn start_recording_region(
    core: &'static Core,
    region: Region,
    format: crate::record::RecordFormat,
) -> Result<String, String> {
    crate::privacy::allow(&core.privacy)?;
    let cfg = crate::record::RecordConfig {
        region: Some(region),
        format,
        ..crate::record::RecordConfig::default()
    };
    let (gen, secs) = core
        .recording
        .prepare_countdown(core.paths.data_dir(), cfg)?;

    if core.shell.can_open(crate::presenter::Window::Record) {
        let _ = core.shell.open(crate::presenter::Window::Record, "record");
    }

    // Warm hardware encoder probe during countdown & transition Window::Record cleanly at 0.
    core.run(async move {
        let probe_handle = tokio::task::spawn_blocking(move || {
            core.recording.warm_encoder_probe(core);
        });
        for left in (1..=secs).rev() {
            if !core.recording.tick_countdown(gen, left) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        let _ = probe_handle.await;
        let started = tokio::task::spawn_blocking(move || core.recording.begin_capture(core, gen))
            .await
            .unwrap_or_else(|e| {
                let msg = format!("recording failed: {e}");
                core.recording.mark_failed(&msg);
                Err(msg)
            });
        let show_hud = match started {
            Ok(()) => true,
            Err(err) => {
                crate::say!("recording could not start: {err}");
                matches!(
                    core.recording.snapshot(core.paths.data_dir()).phase,
                    crate::record::RecordPhase::Failed(_)
                )
            }
        };
        // Only resize/open the HUD when recording actually started or needs to display an error
        // (never reopen a zombie HUD if the user cancelled countdown).
        if show_hud && core.shell.can_open(crate::presenter::Window::Record) {
            let _ = core.shell.open(crate::presenter::Window::Record, "record");
        }
    });

    Ok(format!("Recording {} started", format.label()))
}

/// Stops the active recording, closes `Window::Record`, and returns the saved path message.
pub async fn stop_recording(core: &'static Core) -> Result<String, String> {
    let path = tokio::task::spawn_blocking(move || core.recording.stop(core))
        .await
        .map_err(|e| format!("stop recording failed: {e}"))??;
    drop(core.shell.put_away(crate::presenter::Window::Record));
    Ok(format!("Saved recording to {}", path.display()))
}

/// Discards the active recording or countdown and closes `Window::Record`.
pub fn discard_recording(core: &'static Core) {
    core.recording.discard();
    drop(core.shell.put_away(crate::presenter::Window::Record));
}

/// Drops the frozen screen, handing back what was held.
pub fn forget_frozen(core: &'static crate::core::Core) -> Option<FrozenScreen> {
    core.frozen.0.lock().ok().and_then(|mut held| held.take())
}

/// The frozen screen as a PNG, for the overlay to show behind the selection.
///
/// For the capture overlay and nobody else: the launcher, settings and every
/// other window have no business reading the screen, and which window is
/// asking is the one thing here a page cannot choose. A refusal is the status
/// a web page would be answered with: 403 for any other window, 404 with no
/// screen held, 500 for a picture that would not encode.
pub fn serve_frozen(
    core: &'static crate::core::Core,
    asker: crate::presenter::Window,
) -> Result<Vec<u8>, u16> {
    if asker != crate::presenter::Window::Capture {
        return Err(403);
    }

    let png = core
        .frozen
        .0
        .lock()
        .ok()
        .and_then(|held| held.as_ref().map(|it| it.shot.to_png_for_showing()));

    match png {
        Some(Ok(png)) => Ok(png),
        Some(Err(_)) => Err(500),
        None => Err(404),
    }
}

/// Takes the overlay down and returns once the screen no longer shows it.
///
/// Every capture that reads the screen comes after this, and the overlay is a
/// window like any other: still on screen, it is in its own picture. A fixed
/// 120 ms wait used to stand here, and Windows' fade-out on hiding a window
/// runs past it. Measured: the selection box and its size readout still on
/// screen 140 ms after the mouse came up, gone by 200 ms, so a picture taken
/// at 120 ms carried the box's 1px edge and a fifth-strength dimming.
/// The overlay is drawn with that fade turned off (`capture::without_fade`),
/// and the wait is for the compositor rather than for a guess: the presenter
/// answers once the screen no longer shows it (`capture::off_screen`).
pub async fn take_overlay_down(core: &'static crate::core::Core) {
    forget_frozen(core);
    let gone = core.shell.put_away(crate::presenter::Window::Capture);
    crate::capture_over(core);
    gone.await;
}

/// Takes the overlay away without capturing anything.
///
/// Whoever was waiting for a choice hears that there will not be one:
/// dropping their sender is what their receiver reads as cancelled. Nothing
/// is read afterwards, so nothing waits for the screen to clear.
pub fn cancel_overlay(core: &'static crate::core::Core) {
    forget_choice(core);
    forget_frozen(core);
    drop(core.shell.put_away(crate::presenter::Window::Capture));
    crate::capture_over(core);
}

/// Copies one window, whole, even where something is sitting on top of it.
pub async fn capture_window(core: &'static Core, id: isize) -> Result<String, String> {
    take_overlay_down(core).await;

    // Read again rather than trusting what the overlay was told: a handle can
    // be reused by a different window after the first one closes, and the one
    // it was holding may have moved while somebody was choosing.
    let found = crate::windowing::find(id).ok_or_else(|| "that window has gone".to_string())?;
    let rect = (
        found.rect.x,
        found.rect.y,
        found.rect.width,
        found.rect.height,
    );

    // Asked before the picture rather than after it, and asked of the one
    // thing that can say yes. `Allowed` cannot be made anywhere else, so this
    // line is not a check somebody remembered to write: without it the call
    // below does not compile.
    let allowed = crate::privacy::allow(&core.privacy)?;

    let platform = core.platform.clone();
    let shot = tokio::task::spawn_blocking(move || platform.capture_window(&allowed, id, rect))
        .await
        .map_err(|err| format!("the capture failed: {err}"))??;

    let size = format!("{}x{}", shot.width, shot.height);
    let named = if found.title.is_empty() {
        found.app
    } else {
        found.title
    };

    after_capture(core, shot).await?;
    Ok(format!("Copied {named}, {size}"))
}

/// Copies one whole display.
pub async fn capture_display(core: &'static Core, index: usize) -> Result<String, String> {
    take_overlay_down(core).await;

    let screen = crate::windowing::monitors()
        .into_iter()
        .find(|monitor| monitor.index == index)
        .ok_or_else(|| "there is no display with that number".to_string())?;

    let rect = screen.full;
    let allowed = crate::privacy::allow(&core.privacy)?;
    let platform = core.platform.clone();
    let shot = tokio::task::spawn_blocking(move || {
        platform.capture_region(&allowed, (rect.x, rect.y, rect.width, rect.height))
    })
    .await
    .map_err(|err| format!("the capture failed: {err}"))??;

    let size = format!("{}x{}", shot.width, shot.height);
    after_capture(core, shot).await?;

    Ok(format!("Copied display {}, {size}", index + 1))
}

/// Takes the overlay away without capturing anything.
pub async fn cancel_capture(core: &'static Core) -> Result<(), String> {
    cancel_overlay(core);
    Ok(())
}

/// What the overlay is up for.
///
/// One overlay, four askers. Copying a picture is the ordinary one. The
/// other three want the rectangle handed back to whoever put the overlay up
/// rather than copied anywhere: a region for the model to read, a pixel to
/// name the colour of, a code to decode. The overlay asks which on show,
/// because only the asker knows and a window cannot be given an argument
/// when it is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Purpose {
    #[default]
    Copy,
    Choose,
    Colour,
    Qr,
    Scroll,
    RecordVideo,
    RecordGif,
}

/// A rectangle of the screen, in the screen's own physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Region {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Whoever is waiting for the overlay to hand a rectangle back.
///
/// One at a time, like [`Marking`]: there is one overlay, so a second asker
/// replaces the first, whose receiver then reads the dropped sender as a
/// cancellation rather than waiting on a choice nobody can make any more.
#[derive(Default)]
pub struct Choosing(
    pub std::sync::Mutex<Option<(Purpose, tokio::sync::oneshot::Sender<Region>)>>,
);

/// How long a choice is waited for before the overlay is taken down.
const CHOOSE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// Lets go of whoever was waiting for a choice, who then reads it as cancelled.
pub fn forget_choice(core: &'static crate::core::Core) {
    if let Ok(mut held) = core.choosing.0.lock() {
        *held = None;
    }
}

/// Which purpose the overlay is up for right now.
pub fn capture_purpose(core: &'static Core) -> Purpose {
    overlay_purpose(core)
}

/// Which purpose the overlay is up for right now. Copying, unless somebody
/// is waiting for a choice.
pub fn overlay_purpose(core: &'static crate::core::Core) -> Purpose {
    core.choosing
        .0
        .lock()
        .ok()
        .and_then(|held| held.as_ref().map(|(purpose, _)| *purpose))
        .unwrap_or_default()
}

/// The overlay handing a rectangle back to whoever asked for one.
pub async fn chose_area(
    core: &'static Core,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> Result<(), String> {
    hand_back(
        core,
        Region {
            left,
            top,
            width,
            height,
        },
    )
    .await
}

/// Hands the chosen rectangle to whoever asked for one.
///
/// The overlay is taken down and waited on first, exactly as `capture_area`
/// does: the asker is about to read the screen, and the overlay is a window
/// like any other.
pub async fn hand_back(core: &'static crate::core::Core, region: Region) -> Result<(), String> {
    take_overlay_down(core).await;

    let waiting = core
        .choosing
        .0
        .lock()
        .map_err(|_| "choosing slot poisoned".to_string())?
        .take();

    let nobody = || "nobody was waiting for a choice".to_string();
    let (_, sender) = waiting.ok_or_else(nobody)?;
    sender.send(region).map_err(|_| nobody())
}

/// Puts the overlay up for a purpose and waits for the rectangle.
///
/// Whoever calls this is somebody about to read the screen, so what comes
/// back is where to read, never a picture: the reading is theirs to take
/// under their own privacy check. A minute without a choice takes the overlay
/// down as cancelling does, the launcher's hold with it.
pub async fn choose_region(
    core: &'static crate::core::Core,
    purpose: Purpose,
) -> Result<Region, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();

    *core
        .choosing
        .0
        .lock()
        .map_err(|_| "choosing slot poisoned".to_string())? = Some((purpose, sender));

    if let Err(why) = put_overlay_up(core).await {
        forget_choice(core);
        return Err(why);
    }

    match tokio::time::timeout(CHOOSE_PATIENCE, receiver).await {
        Ok(Ok(region)) => Ok(region),
        Ok(Err(_)) => Err("nothing was chosen".to_string()),
        Err(_) => {
            cancel_overlay(core);
            Err("nothing was chosen within a minute".to_string())
        }
    }
}

#[cfg(test)]
mod choosing {
    use super::*;

    /// A second asker replaces the first, and the first hears it at once
    /// rather than waiting for a choice the overlay will never make for it.
    #[test]
    fn a_second_choice_replaces_the_first() {
        use tokio::sync::oneshot::error::TryRecvError;

        let choosing = Choosing::default();
        let (first, mut first_hears) = tokio::sync::oneshot::channel::<Region>();
        let (second, mut second_hears) = tokio::sync::oneshot::channel::<Region>();

        *choosing.0.lock().unwrap() = Some((Purpose::Colour, first));
        *choosing.0.lock().unwrap() = Some((Purpose::Qr, second));

        assert!(matches!(first_hears.try_recv(), Err(TryRecvError::Closed)));

        let (purpose, sender) = choosing.0.lock().unwrap().take().expect("the second");
        assert_eq!(purpose, Purpose::Qr);

        let region = Region {
            left: 10,
            top: 20,
            width: 30,
            height: 40,
        };
        sender.send(region).unwrap();
        assert_eq!(second_hears.try_recv().unwrap(), region);
    }

    #[test]
    fn with_nobody_waiting_the_purpose_is_copying() {
        let choosing = Choosing::default();
        let purpose = choosing
            .0
            .lock()
            .unwrap()
            .as_ref()
            .map(|(purpose, _)| *purpose)
            .unwrap_or_default();

        assert_eq!(purpose, Purpose::Copy);
    }
}

/// Copies a rectangle of the screen, in the screen's own physical pixels.
///
/// The overlay is off the screen before anything is read
/// (`take_overlay_down`): it is a window like any other and would otherwise
/// be in its own picture, dimming included.
pub async fn capture_area(
    core: &'static Core,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> Result<String, String> {
    let frozen = forget_frozen(core);
    take_overlay_down(core).await;

    // Asked again at the picture, as every capture does: privacy can have
    // been turned on while somebody was choosing.
    let allowed = crate::privacy::allow(&core.privacy)?;

    // From the frozen screen, which is what was on show. Reading the screen
    // is only for an overlay that somehow came up without one.
    let cut = frozen.and_then(|it| it.shot.crop(left - it.left, top - it.top, width, height));
    let platform = core.platform.clone();
    let shot = match cut {
        Some(shot) => shot,
        None => tokio::task::spawn_blocking(move || {
            platform.capture_region(&allowed, (left, top, width, height))
        })
        .await
        .map_err(|err| format!("the capture failed: {err}"))??,
    };

    let size = format!("{}x{}", shot.width, shot.height);
    after_capture(core, shot).await?;

    Ok(format!("Copied a {size} picture"))
}

/// Copies the whole of every screen at once.
pub async fn capture_screen(core: &'static Core) -> Result<String, String> {
    copy_every_screen(core).await
}

/// Copies the whole of every screen at once, and says how big the picture was.
pub async fn copy_every_screen(core: &'static crate::core::Core) -> Result<String, String> {
    // Nothing is hidden first. If the launcher is up, it is part of the
    // screen being copied, which is what "every screen" means.
    let (left, top, width, height) = core.platform.virtual_screen();

    let allowed = crate::privacy::allow(&core.privacy)?;
    let platform = core.platform.clone();
    let shot = tokio::task::spawn_blocking(move || {
        platform.capture_region(&allowed, (left, top, width, height))
    })
    .await
    .map_err(|err| format!("the capture failed: {err}"))??;

    let size = format!("{}x{}", shot.width, shot.height);
    after_capture(core, shot).await?;

    Ok(format!("Copied a {size} picture"))
}

/// What happens to a picture once it has been taken.
///
/// One place, so the four ways of taking one cannot disagree about what
/// follows. The clipboard always gets it; whether the editor opens on top is
/// a setting, because somebody who marks up most of what they take should not
/// have to ask for it every time, and somebody who never does should not have
/// a window appear.
///
/// The editor reads its picture once it is up (`markup_image`), so the picture
/// is in place before it is asked for; a presenter that cannot draw it leaves
/// the picture on the clipboard and drops the copy held for the editor.
pub async fn after_capture(
    core: &'static crate::core::Core,
    shot: crate::capture::Shot,
) -> Result<(), String> {
    let png = shot.to_png()?;
    put_image_on_clipboard(core, shot)?;

    let wanted = core.prefs.inner.lock().await.screenshot.after;

    if wanted == crate::preferences::AfterCapture::Edit {
        // Straight from the picture rather than back out of the clipboard: the
        // history writes on its own thread and reading it back would be a race
        // with a listener.
        *core
            .marking
            .0
            .lock()
            .map_err(|_| "markup slot poisoned".to_string())? = Some(png);
        if let Ok(mut ed) = core.editable_markup.markup.lock() {
            *ed = None;
        }

        if let Err(refused) = core.shell.open(crate::presenter::Window::Markup, "markup") {
            forget_marking(core);
            crate::say!("the picture was copied, and not opened for marking up: {refused}");
        }
    }

    Ok(())
}

/// Hands a picture to the clipboard, which is where everything else finds it.
///
/// Deliberately not saved anywhere. The clipboard history already keeps
/// pictures, already prunes them and already knows how to show one, so a
/// second store of screenshots would be a second thing to manage and a second
/// place for them to pile up.
fn put_image_on_clipboard(
    core: &'static crate::core::Core,
    shot: crate::capture::Shot,
) -> Result<(), String> {
    // Rgba, which is what the clipboard holds a picture as, and what the
    // history stores. The same swap `to_png` does.
    let mut rgba = shot.pixels;
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }

    let image = crate::platform::ClipboardImage {
        width: shot.width.max(0) as usize,
        height: shot.height.max(0) as usize,
        rgba,
    };
    crate::selection::traced("capture image", || core.platform.set_clipboard_image(&image))
        .map_err(|err| format!("could not put that picture on the clipboard: {err}"))
}

/// The picture the markup window is currently working on.
///
/// Held rather than passed, because a window cannot be handed an argument when
/// it is shown. It asks for this once it is up.
///
/// One at a time on purpose: there is one markup window, so a second request
/// replaces the first rather than queueing behind it.
#[derive(Default)]
pub struct Marking(pub std::sync::Mutex<Option<Vec<u8>>>);

/// Live editable annotations paired with `Window::Markup` and `Window::Pin`
/// so reopening a pinned screenshot restores every vector mark cleanly.
#[derive(Default)]
pub struct EditableMarking {
    pub markup: std::sync::Mutex<Option<crate::markup::EditableMarkup>>,
    pub pin: std::sync::Mutex<Option<crate::markup::EditableMarkup>>,
}

/// Raw PNG bytes currently held for `Window::Markup`, plus any live editable marks.
pub fn marking_snapshot(
    core: &'static crate::core::Core,
) -> Option<(Vec<u8>, Option<crate::markup::EditableMarkup>)> {
    let png = core.marking.0.lock().ok()?.clone()?;
    let editable = core
        .editable_markup
        .markup
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    Some((png, editable))
}

/// Raw PNG bytes and dimensions currently held for `Window::Pin`.
pub fn pin_snapshot(core: &'static crate::core::Core) -> Option<(Vec<u8>, i32, i32, bool)> {
    let held = core.pinning.0.lock().ok()?;
    let pinned = held.as_ref()?;
    let has_editable = core
        .editable_markup
        .pin
        .lock()
        .ok()
        .is_some_and(|e| e.is_some());
    Some((pinned.png.clone(), pinned.width, pinned.height, has_editable))
}

/// Pins raw PNG bytes directly (no base64 round-trip) with optional live editable annotations.
pub fn pin_bytes(
    core: &'static crate::core::Core,
    bytes: Vec<u8>,
    editable: Option<crate::markup::EditableMarkup>,
) -> Result<(), String> {
    let (width, height) = png_size(&bytes)?;
    *core
        .pinning
        .0
        .lock()
        .map_err(|_| "pin slot poisoned".to_string())? = Some(Pinned {
        png: bytes,
        width,
        height,
    });
    if let Ok(mut slot) = core.editable_markup.pin.lock() {
        *slot = editable;
    }
    core.shell
        .open(crate::presenter::Window::Pin, "pin")
        .map_err(|refused| {
            forget_pin(core);
            format!("could not show the pin: {refused}")
        })
}

/// Reopens the currently pinned image inside `Window::Markup`, restoring live
/// annotations if present, and closes `Window::Pin` so the topmost pin never
/// occludes the editor canvas.
pub fn reopen_pin_in_markup(core: &'static crate::core::Core) -> Result<(), String> {
    let editable = core
        .editable_markup
        .pin
        .lock()
        .ok()
        .and_then(|e| e.clone());
    let png = match editable.as_ref() {
        Some(ed) => ed.base_png.clone(),
        None => core
            .pinning
            .0
            .lock()
            .map_err(|_| "pin slot poisoned".to_string())?
            .as_ref()
            .map(|p| p.png.clone())
            .ok_or_else(|| "there is no pin".to_string())?,
    };
    *core
        .marking
        .0
        .lock()
        .map_err(|_| "markup slot poisoned".to_string())? = Some(png);
    if let Ok(mut slot) = core.editable_markup.markup.lock() {
        *slot = editable;
    }
    drop(core.shell.put_away(crate::presenter::Window::Pin));
    forget_pin(core);
    core.shell
        .open(crate::presenter::Window::Markup, "markup")
        .map_err(|refused| {
            forget_marking(core);
            format!("could not show the markup window: {refused}")
        })
}

/// Copies raw PNG bytes to the clipboard, closes `Window::Markup`, and drops held bytes.
pub fn finish_marking_bytes(
    core: &'static crate::core::Core,
    bytes: &[u8],
) -> Result<String, String> {
    let (bgra, width, height) = crate::ocr::bgra_from_png(bytes)?;
    let shot = crate::capture::Shot {
        pixels: bgra,
        width,
        height,
    };
    put_image_on_clipboard(core, shot)?;
    drop(core.shell.put_away(crate::presenter::Window::Markup));
    forget_marking(core);
    Ok(format!("Copied a marked-up {width}x{height} picture"))
}

/// Saves raw PNG bytes via the native Save dialog without closing `Window::Markup`.
pub async fn save_markup_bytes(
    core: &'static Core,
    bytes: Vec<u8>,
) -> Result<Option<String>, String> {
    let chosen = crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::save_file(
            "Save screenshot",
            &format!("flashrail-{}.png", crate::bundle::filed()),
            "PNG picture",
            &["png"],
        ),
        crate::pickers::Back::Stay,
    )
    .await
    .path();
    let Some(path) = chosen else {
        return Ok(None);
    };
    std::fs::write(&path, bytes).map_err(|err| format!("could not write that file: {err}"))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Uploads raw PNG bytes through the configured image host and copies the returned link.
pub async fn upload_markup_bytes(core: &'static Core, bytes: Vec<u8>) -> Result<String, String> {
    use base64::Engine;
    let uri = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    upload_markup(core, uri).await
}

/// Extracts text from raw PNG bytes via Windows OCR and copies it to the clipboard.
pub async fn ocr_markup_bytes(core: &'static Core, bytes: Vec<u8>) -> Result<String, String> {
    crate::privacy::allow(&core.privacy)?;
    let text = tokio::task::spawn_blocking(move || {
        let (bgra, w, h) = crate::ocr::bgra_from_png(&bytes)?;
        crate::ocr::read_bgra(&bgra, w, h)
    })
    .await
    .map_err(|e| format!("text recognition failed: {e}"))??;
    if text.trim().is_empty() {
        return Err("no readable text was found in this image".to_string());
    }
    crate::selection::traced("copy extracted text", || {
        core.platform.set_clipboard_text(&text)
    })
    .map_err(|err| format!("could not copy extracted text: {err}"))?;
    Ok(format!("Copied {} characters of text", text.chars().count()))
}

/// The pixels of `img` as the BGRA bytes text recognition reads.
fn bgra_of(img: &image::RgbaImage) -> Vec<u8> {
    let mut bgra = img.as_raw().clone();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    bgra
}

/// Every word in `img` and where it is, for the editor's Highlight.
///
/// A plain body: it never dispatches or waits on a lane, so the editor runs it from its own
/// `Read` job.
pub fn read_words_rgba(img: &image::RgbaImage) -> Result<Vec<crate::read::WordBox>, String> {
    let (width, height) = img.dimensions();
    crate::ocr::read_words(&bgra_of(img), width as i32, height as i32).map_err(|e| e.to_string())
}

/// `img` shrunk to exactly `width` by `height` (at least 1 by 1), for the scrolling editor's page
/// map. A plain body, run from the editor's own `Thumb` job.
pub fn thumb_rgba(img: &image::RgbaImage, width: u32, height: u32) -> image::RgbaImage {
    image::imageops::resize(
        img,
        width.max(1),
        height.max(1),
        image::imageops::FilterType::Triangle,
    )
}

/// A pinned picture, and the size the window has to be to hold it.
///
/// The size is carried rather than worked out each time it is wanted. Scaling
/// happens a step per notch of the wheel, and decoding a whole-screen PNG for
/// its two dimensions is thirty megabytes allocated and thrown away per notch.
pub struct Pinned {
    pub png: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

/// The picture the pin window is showing, on the same terms as `Marking`.
///
/// Its own slot rather than a shared one. A pin outlives the editor that made
/// it, so sharing would mean the next markup replaced a picture somebody had
/// deliberately left on their screen.
#[derive(Default)]
pub struct Pinning(pub std::sync::Mutex<Option<Pinned>>);

/// How small and how large a pinned picture may be scaled.
///
/// Bounded both ways because the scale arrives from a page. Below a quarter it
/// is a smudge nobody can hit with a pointer to close it, and above twice it
/// is a screenshot enlarged past its own pixels, which is only blurrier.
const PIN_SCALE: std::ops::RangeInclusive<f64> = 0.25..=2.0;

/// Leaves a picture floating over everything until it is closed.
pub async fn pin_shot(core: &'static Core, png: String) -> Result<(), String> {
    pin(core, &png)
}

/// Holds a picture for the pin window and asks for it.
///
/// The window reads its picture once it is up (`pin_image`) and takes its
/// size from [`fit_pin`] at a scale of one, so the arithmetic sits beside the
/// picture's real dimensions. A presenter that cannot draw the pin drops the
/// picture again: it is a picture of somebody's screen.
pub fn pin(core: &'static crate::core::Core, png: &str) -> Result<(), String> {
    let bytes = png_bytes(png)?;
    // The header only. It is read before anything is shown, so a picture that
    // cannot be read fails here rather than as an empty window, and reading
    // the header rather than the frame means the pixels are never decoded on
    // this side at all: the window itself is the thing that draws them.
    let (width, height) = png_size(&bytes)?;

    *core
        .pinning
        .0
        .lock()
        .map_err(|_| "pin slot poisoned".to_string())? = Some(Pinned {
        png: bytes,
        width,
        height,
    });

    core.shell
        .open(crate::presenter::Window::Pin, "pin")
        .map_err(|refused| {
            forget_pin(core);
            format!("could not show the pin: {refused}")
        })
}

/// How big a PNG is, without decoding a pixel of it.
///
/// `read_info` stops at the header, which is the whole of what is wanted here.
/// `bgra_from_png` would answer the same question and allocate the entire
/// picture to do it.
fn png_size(bytes: &[u8]) -> Result<(i32, i32), String> {
    // Wrapped because the decoder seeks, and a byte slice on its own cannot.
    let reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .map_err(|err| format!("that image could not be read: {err}"))?;

    let info = reader.info();
    Ok((info.width as i32, info.height as i32))
}

/// The scale a pin is drawn at, and the size its window takes for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinFit {
    /// The scale applied, which is the one asked for kept within bounds.
    pub scale: f64,
    /// Physical pixels, so a picture pins at one to one on the display it
    /// came from. Logical pixels would shrink it by the scale factor on a 150%
    /// screen, which is exactly the display somebody notices it on.
    pub width: u32,
    pub height: u32,
}

/// The size the pin window takes for its picture at a scale.
///
/// The two numbers are read, not the picture: this is asked once per notch
/// of the wheel. Signed dimensions because that is what the decoder answers
/// with, and the conversion is where a negative or a zero would otherwise
/// become an enormous unsigned number and ask Windows for a window the size
/// of the address space.
pub fn fit_pin(core: &'static crate::core::Core, scale: f64) -> Result<PinFit, String> {
    let (width, height) = core
        .pinning
        .0
        .lock()
        .map_err(|_| "pin slot poisoned".to_string())?
        .as_ref()
        .map(|pinned| (pinned.width, pinned.height))
        .ok_or_else(|| "there is no pin".to_string())?;

    let scale = scale.clamp(*PIN_SCALE.start(), *PIN_SCALE.end());
    let sized = |side: i32| ((side.max(1) as f64) * scale).round().max(1.0) as u32;

    Ok(PinFit {
        scale,
        width: sized(width),
        height: sized(height),
    })
}

/// Drops the pinned picture.
pub fn forget_pin(core: &'static crate::core::Core) {
    if let Ok(mut held) = core.pinning.0.lock() {
        *held = None;
    }
    if let Ok(mut ed) = core.editable_markup.pin.lock() {
        *ed = None;
    }
}

/// The picture the pin window should be showing, as a data URI.
pub async fn pin_image(core: &'static Core) -> Result<Option<String>, String> {
    use base64::Engine;

    let held = core
        .pinning
        .0
        .lock()
        .map_err(|_| "pin slot poisoned".to_string())?;

    Ok(held.as_ref().map(|pinned| {
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&pinned.png)
        )
    }))
}

/// Scales the pinned picture, and the window with it.
pub async fn scale_pin(core: &'static Core, scale: f64) -> Result<f64, String> {
    // Answered rather than assumed, so the page draws at the scale that was
    // actually applied instead of the one it asked for and was refused. The
    // window's size for it is whatever draws the pin's to apply.
    fit_pin(core, scale).map(|fit| fit.scale)
}

/// Takes the pin off the screen and gives its picture back.
pub async fn close_pin(core: &'static Core) -> Result<(), String> {
    unpin(core);
    Ok(())
}

/// Puts the pin window away and drops its picture.
///
/// The same reason `forget_marking` exists: this is a picture of somebody's
/// screen, and on this desk a whole-screen capture is a 3640x2241 PNG.
pub fn unpin(core: &'static crate::core::Core) {
    drop(core.shell.put_away(crate::presenter::Window::Pin));
    forget_pin(core);
}

/// The row number of the last picture copied.
///
/// The one place that knows, shared with the key bindings, so two ways of
/// saying "the last picture" cannot mean two different pictures.
pub async fn last_image_entry(core: &'static Core) -> Result<Option<i64>, String> {
    match crate::bindings::last_image(core) {
        Ok(object) => Ok(object.id.parse().ok()),
        // Nothing copied yet is an ordinary state, not a failure.
        Err(_) => Ok(None),
    }
}

/// Opens the markup window on a picture from the clipboard history.
pub async fn open_markup(core: &'static Core, entry: i64) -> Result<(), String> {
    mark_up(core, entry)
}

/// Puts a picture from the clipboard history in the markup window.
///
/// The launcher is put away before the editor is asked for, so the focus it
/// hands back cannot land after the editor has taken it. The picture is in
/// place before the ask, so an editor already open swaps to the new one
/// rather than showing the last. A presenter that cannot draw the editor is
/// asked before anything is read or put away.
pub fn mark_up(core: &'static crate::core::Core, entry: i64) -> Result<(), String> {
    use crate::presenter::{NotNative, Window};

    let clipboard = core
        .clipboard_history
        .as_ref()
        .ok_or_else(|| "clipboard history is not running".to_string())?;

    if !core.shell.can_open(Window::Markup) {
        return Err(NotNative(Window::Markup).to_string());
    }

    let png = clipboard
        .store()
        .blob(entry)
        .map_err(|err| format!("could not read that entry: {err}"))?
        .ok_or_else(|| "there is no picture on that row".to_string())?;

    *core
        .marking
        .0
        .lock()
        .map_err(|_| "markup slot poisoned".to_string())? = Some(png);
    if let Ok(mut ed) = core.editable_markup.markup.lock() {
        *ed = None;
    }

    crate::dismiss_main(core);

    core.shell.open(Window::Markup, "markup").map_err(|refused| {
        forget_marking(core);
        format!("could not show the markup window: {refused}")
    })
}

/// The picture the markup window should be showing.
///
/// A data URI rather than bytes: it goes straight into an `img`, and the
/// alternative is the window decoding a byte array it was handed over IPC.
pub async fn markup_image(core: &'static Core) -> Result<Option<String>, String> {
    use base64::Engine;

    let held = core
        .marking
        .0
        .lock()
        .map_err(|_| "markup slot poisoned".to_string())?;

    Ok(held.as_ref().map(|png| {
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        )
    }))
}

/// The bytes behind a `data:image/png;base64,...` URI.
///
/// One function, because both things the editor can do with a finished picture
/// start here and a second copy would drift on the prefix.
fn png_bytes(png: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;

    png.strip_prefix("data:image/png;base64,")
        .ok_or_else(|| "that is not a picture".to_string())
        .and_then(|body| {
            base64::engine::general_purpose::STANDARD
                .decode(body)
                .map_err(|err| format!("that picture could not be read: {err}"))
        })
}

/// Writes the marked-up picture to a file somebody chooses.
///
/// **The dialog runs in Rust rather than in the window**, which is why nothing
/// in `capabilities/` grants the markup window a save. A window that could
/// choose where to write is a window that could be talked into writing
/// somewhere. `export_preferences` is the same shape for the same reason, and
/// `capabilities/file-picker.json` says so where somebody looking for the
/// missing permission would find it.
///
/// The clipboard is not touched and the window stays open. Saving and copying
/// are two intents rather than two names for one, and a save that closed the
/// editor would cost the marks to anybody who wanted both.
pub async fn save_markup(core: &'static Core, png: String) -> Result<Option<String>, String> {
    // Decoded before the dialog, so a picture that cannot be read says so
    // rather than after somebody has chosen where to put it.
    let bytes = png_bytes(&png)?;

    let chosen = crate::pickers::pick(
        core,
        crate::presenter::DialogRequest::save_file(
            "Save screenshot",
            // The stamp the diagnostics bundle already uses, rather than a
            // second date format in the same application.
            &format!("flashrail-{}.png", crate::bundle::filed()),
            "PNG picture",
            &["png"],
        ),
        crate::pickers::Back::Stay,
    )
    .await
    .path();

    // Nothing chosen is not a failure. Somebody opened the dialog and changed
    // their mind, which is an ordinary thing to do and needs no message.
    let Some(path) = chosen else {
        return Ok(None);
    };

    std::fs::write(&path, bytes).map_err(|err| format!("could not write that file: {err}"))?;

    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Sends the picture somewhere that answers with a link, and copies the link.
///
/// **The one thing in Flashrail that puts a picture of somebody's screen on a
/// machine that is not theirs**, which is why three things have to be true
/// before it runs: private mode is not on, a service has been named, and a
/// person pressed the button. Nothing is configured out of the box and no
/// credential is shipped, so on an install nobody has touched this refuses.
///
/// Private mode is asked the same way a capture asks. Refusing to photograph
/// the screen while still being willing to publish a photograph of it would be
/// a gap in the same promise.
pub async fn upload_markup(core: &'static Core, png: String) -> Result<String, String> {
    use crate::upload::Target;

    crate::privacy::allow(&core.privacy)?;

    let settings = core.prefs.inner.lock().await.screenshot.upload.clone();

    let target = crate::upload::target(&settings).map_err(|why| why.reason().to_string())?;
    let bytes = png_bytes(&png)?;

    // Named after the moment rather than after the window, because this is
    // what the service shows people and `blob` is not a name.
    let filename = format!("flashrail-{}.png", crate::bundle::filed());

    /*
     * Bounded both ways, or a service that accepts the connection and never
     * answers leaves the button disabled and the word "Uploading" on screen
     * with no way out but closing the window.
     *
     * The overall bound is generous rather than tight: this is a whole-screen
     * PNG, which is megabytes, and somebody on a slow link uploading a real
     * picture must not be cut off at the same moment as somebody whose
     * service is simply not there.
     */
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|err| format!("could not prepare the upload: {err}"))?;

    let (request, json_path) = match target {
        Target::Imgur { client_id } => (
            client
                .post("https://api.imgur.com/3/image")
                .header("Authorization", format!("Client-ID {client_id}"))
                .multipart(reqwest::multipart::Form::new().part(
                    "image",
                    reqwest::multipart::Part::bytes(bytes)
                        .file_name(filename)
                        .mime_str("image/png")
                        .map_err(|err| format!("could not describe the picture: {err}"))?,
                )),
            "data.link".to_string(),
        ),

        Target::Custom {
            url,
            field,
            json_path,
        } => (
            client.post(url).multipart(
                reqwest::multipart::Form::new().part(
                    field,
                    reqwest::multipart::Part::bytes(bytes)
                        .file_name(filename)
                        .mime_str("image/png")
                        .map_err(|err| format!("could not describe the picture: {err}"))?,
                ),
            ),
            json_path,
        ),
    };

    let answer = request
        .send()
        .await
        .map_err(|err| format!("the upload did not reach the service: {err}"))?;

    // Read before the status is judged, because a service that refuses puts
    // the reason in the body and the code alone names nothing.
    let status = answer.status();
    let body = answer
        .text()
        .await
        .map_err(|err| format!("the service answered with something unreadable: {err}"))?;

    if !status.is_success() {
        return Err(format!("the service refused it: {status}"));
    }

    let link = crate::upload::link_in(&body, &json_path)?;

    // The link is the whole point, so it goes where a link is used from.
    crate::selection::traced("copy link", || core.platform.set_clipboard_text(&link))
        .map_err(|err| format!("could not copy the link: {err}"))?;

    Ok(link)
}

/// Takes the marked-up picture back, and puts it on the clipboard.
pub async fn finish_markup(core: &'static Core, png: String) -> Result<String, String> {
    finish_marking(core, &png)
}

/// Puts the marked-up picture on the clipboard, puts the editor away and
/// drops the picture it was holding.
pub fn finish_marking(core: &'static crate::core::Core, png: &str) -> Result<String, String> {
    let bytes = png_bytes(png)?;

    // Back through the same decode the recogniser uses, so the clipboard gets
    // real pixels rather than a file the plugin would have to parse.
    let (bgra, width, height) = crate::ocr::bgra_from_png(&bytes)?;

    let shot = crate::capture::Shot {
        pixels: bgra,
        width,
        height,
    };

    put_image_on_clipboard(core, shot)?;

    drop(core.shell.put_away(crate::presenter::Window::Markup));

    // The same tidy-up cancelling does, and for the same reason. Only
    // cancelling did it, so finishing a markup left a full screenshot in
    // memory for the rest of the run: on this machine that is a 2560 by 1440
    // PNG, and it is a picture of somebody's screen.
    forget_marking(core);

    Ok(format!("Copied a marked-up {width}x{height} picture"))
}

/// Drops the picture waiting to be marked up.
///
/// It is a picture of somebody's screen and nothing needs it once the window
/// is gone. One function because every way out of that window has to do it
/// and only one of them did.
pub fn forget_marking(core: &'static crate::core::Core) {
    if let Ok(mut held) = core.marking.0.lock() {
        *held = None;
    }
    if let Ok(mut ed) = core.editable_markup.markup.lock() {
        *ed = None;
    }
}

/// Closes the markup window without keeping anything.
pub async fn cancel_markup(core: &'static Core) -> Result<(), String> {
    cancel_marking(core);
    Ok(())
}

/// Puts the editor away and drops its picture: closing it, however it is
/// asked for, is cancelling.
pub fn cancel_marking(core: &'static crate::core::Core) {
    drop(core.shell.put_away(crate::presenter::Window::Markup));
    forget_marking(core);
}

/// Which downloaded voices are present, for the Speech settings panel.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub id: String,
    pub label: String,
    pub locale: String,
    pub note: String,
    pub installed: bool,
    /// What downloading this one costs, engine included when it is the first.
    pub bytes: u64,
}

pub fn piper_voices(core: &'static Core) -> Vec<VoiceStatus> {
    crate::tts::piper::VOICES
        .iter()
        .map(|voice| {
            // The engine is fetched once and shared, so only the first
            // download pays for it. Saying "82 MB" beside every voice after
            // the first would be a number nobody is going to be charged.
            let engine_too = !crate::tts::piper::exe(core).is_file();

            VoiceStatus {
                id: voice.id.to_string(),
                label: voice.label.to_string(),
                locale: voice.locale.to_string(),
                note: voice.note.to_string(),
                installed: crate::tts::piper::is_installed(core, voice.id),
                bytes: crate::tts::piper::VOICE_BYTES
                    + if engine_too {
                        crate::tts::piper::ENGINE_BYTES
                    } else {
                        0
                    },
            }
        })
        .collect()
}

/// Downloads the speech engine and one voice, reporting progress as it goes.
///
/// Progress is an event rather than a return value, for the reason the model
/// download already is one: a bar that only moves when the call finishes is a
/// bar that never moves.
pub async fn install_piper_voice(core: &'static Core, voice: String) -> Result<(), String> {
    crate::tts::piper::install(core, &voice, move |fraction, stage| {
        core.bus.publish::<VoiceDownload>(VoiceDownloading {
            fraction,
            stage: stage.to_string(),
        });
    })
    .await
}

/// A voice being downloaded moved on: how much of it is here, and what is happening.
pub struct VoiceDownload;

impl crate::bus::Event for VoiceDownload {
    const NAME: &'static str = "flashrail://tts-download";
    type Payload = VoiceDownloading;
}

/// Where a voice download has got to, from 0 to 1, and the stage it is in.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct VoiceDownloading {
    pub fraction: f64,
    pub stage: String,
}

pub fn remove_piper_voice(core: &'static Core, voice: String) -> Result<bool, String> {
    crate::tts::piper::remove(core, &voice)
}

/// Says something in whichever voice is set up, for the settings panel's
/// preview button.
pub async fn speak_sample(core: &'static Core, text: String) -> Result<(), String> {
    crate::tts::aloud(core, &text).await
}

/// Speaks in one downloaded voice, whether or not it is the chosen one.
///
/// Its own command rather than reusing `speak_sample`, because the point of
/// the button is to hear a voice **before** picking it. Making somebody select
/// a voice to find out what it sounds like is the thing this avoids.
pub async fn speak_piper_sample(
    core: &'static Core,
    voice: String,
    text: String,
) -> Result<(), String> {
    let wav = crate::tts::piper::speak(core, &voice, &text).await?;
    crate::tts::play_bytes(core, &wav)
}

/// What Flashrail has done this run, newest first.
pub fn activity(core: &'static Core) -> Vec<crate::activity::Done> {
    core.activity.recent()
}

/// Takes back one thing, named by its entry rather than by its descriptor.
///
/// The window sends an id, never an undo token. A token is an instruction to
/// change the machine, and one held by the page is one that can be replayed
/// after the log has moved on.
pub async fn undo_activity(core: &'static Core, id: u64) -> Result<String, String> {
    let undo = core
        .activity
        .take(id)
        .ok_or("That cannot be taken back any more.")?;

    crate::action::undo(core, &undo)
}

pub fn clear_activity(core: &'static Core) {
    core.activity.clear();
}

/// Looks a place up by name, for the weather widget's setting.
pub async fn find_place(name: String) -> Result<crate::weather::Place, String> {
    crate::weather::find(&name).await
}

/// The screen the launcher was summoned on, in physical pixels.
///
/// Confetti is a reply to something somebody just did in the launcher, so it
/// belongs on the screen they did it on. Sized to the virtual screen instead
/// it lands on every other monitor as well, and on a desk that has them those
/// are showing work nobody asked to have confetti thrown over.
///
/// Read off the launcher window rather than from the `SummonOn` preference,
/// because that preference says where the *next* summon will go and this
/// wants where the last one actually went: under `cursor` the pointer may
/// have moved to another screen since.
///
/// The launcher is hidden before this runs, which does not matter: hiding
/// does not move a window, so it is still on the monitor it was summoned on.
/// The virtual screen is the fallback for having no launcher window at all,
/// or for Windows naming no monitor for it.
pub fn launcher_screen(core: &'static crate::core::Core) -> (i32, i32, i32, i32) {
    core.shell
        .launcher_hwnd()
        .and_then(monitor_of)
        .unwrap_or_else(crate::capture::virtual_screen)
}

/// The whole of the monitor a window is on, as left, top, width and height.
#[cfg(windows)]
fn monitor_of(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL,
    };

    // SAFETY: a handle that has gone answers a null monitor, which is
    // handled; the structure is sized as the call requires and is a local.
    unsafe {
        let monitor = MonitorFromWindow(HWND(hwnd as *mut core::ffi::c_void), MONITOR_DEFAULTTONULL);
        if monitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let area = info.rcMonitor;
        Some((area.left, area.top, area.right - area.left, area.bottom - area.top))
    }
}

#[cfg(not(windows))]
fn monitor_of(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

/// Throws confetti over the screen the launcher is on.
pub async fn throw_confetti(core: &'static Core) -> Result<(), String> {
    confetti(core)
}

/// Asks for the confetti window, which starts falling as it opens.
///
/// Whatever draws it covers [`launcher_screen`] in physical pixels, the way
/// the capture overlay covers its own, and puts it away once every piece has
/// fallen off the bottom ([`confetti_fallen`]).
pub fn confetti(core: &'static crate::core::Core) -> Result<(), String> {
    let (_, _, width, height) = launcher_screen(core);
    if width <= 0 || height <= 0 {
        return Err("no screens were found".to_string());
    }

    core.shell
        .open(crate::presenter::Window::Confetti, "confetti")
        .map_err(|refused| format!("could not show the confetti: {refused}"))
}

/// The confetti window putting itself away once the last piece has fallen.
pub async fn finish_confetti(core: &'static Core) -> Result<(), String> {
    confetti_fallen(core);
    Ok(())
}

/// The last piece has fallen: the confetti window is put away.
pub fn confetti_fallen(core: &'static crate::core::Core) {
    drop(core.shell.put_away(crate::presenter::Window::Confetti));
}

/// The cities the world clock shows, each with the name the widget's own
/// clock understands.
///
/// Asked once when the widget is drawn and again when the list changes, and
/// never on a tick: the ticking is the machine's own time formatted for a
/// zone the browser already knows, so a minute passing asks Rust nothing.
/// The zone table is read on the first ask and held for an hour.
pub async fn world_clocks(core: &'static Core) -> Result<Vec<crate::zones::Shown>, String> {
    let wanted = core.prefs.inner.lock().await.widgets.clocks.clone();

    if wanted.is_empty() {
        return Ok(Vec::new());
    }

    let table = core.fresh_zones.get(|| std::sync::Arc::new(crate::zones::all()));

    Ok(crate::zones::shown(&wanted, &table, crate::zones::iana_of))
}

/// Live formatted Windows timezone readings for the configured world-clock cities.
///
/// Uses Windows' own timezone table (`zones::read`) so native GPUI renders live
/// local times for every city without bundling an IANA database.
pub async fn world_clock_readings(
    core: &'static Core,
) -> Result<Vec<(String, Option<crate::zones::Reading>)>, String> {
    let wanted = core.prefs.inner.lock().await.widgets.clocks.clone();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || {
        let table = core
            .fresh_zones
            .get(|| std::sync::Arc::new(crate::zones::all()));
        wanted
            .into_iter()
            .map(|city| {
                let reading = crate::zones::find(&city, &table)
                    .into_iter()
                    .next()
                    .and_then(|z| crate::zones::read(z, &city));
                (city, reading)
            })
            .collect()
    })
    .await
    .map_err(|e| format!("could not read world clock zones: {e}"))
}

/// The current conditions where the user said.
///
/// Reads the place out of preferences rather than taking it as an argument, so
/// the window never has to hold a location and cannot ask about one that was
/// never set up.
pub async fn weather_now(core: &'static Core) -> Result<crate::weather::Weather, String> {
    // Refused when nothing is on screen: this is a network call, and a
    // reading nobody can see is work done for nobody.
    if !crate::summon::anything_visible(core) {
        return Err("Nothing is on screen to show the weather in.".to_string());
    }

    let (place, fahrenheit) = {
        let held = core.prefs.inner.lock().await;
        (held.widgets.place.clone(), held.widgets.fahrenheit)
    };

    if place.name.trim().is_empty() {
        return Err("No place is set. Choose one in Settings under Widgets.".to_string());
    }

    core.forecast.at(&place, fahrenheit).await
}

/// Counts how many open windows would be captured by [`save_workspace`] right now.
pub fn workspace_window_count() -> usize {
    let works: Vec<crate::windowing::Rect> = crate::windowing::monitors()
        .into_iter()
        .map(|monitor| monitor.work)
        .collect();
    crate::profiles::capture("", &crate::windowing::list(), &works)
        .windows
        .len()
}

/// Saves the current arrangement of windows under a name.
pub fn save_workspace(core: &'static Core, name: String) -> Result<usize, String> {
    let name = name.trim();

    if name.is_empty() {
        return Err("Give the workspace a name.".to_string());
    }

    let works: Vec<crate::windowing::Rect> = crate::windowing::monitors()
        .into_iter()
        .map(|monitor| monitor.work)
        .collect();

    let profile = crate::profiles::capture(name, &crate::windowing::list(), &works);
    let count = profile.windows.len();

    if count == 0 {
        return Err("Nothing is open to arrange.".to_string());
    }

    let file = crate::profiles_store::path(core);
    let all = crate::profiles_store::put(crate::profiles_store::load(&file), profile);

    crate::profiles_store::save(&file, &all)
        .map_err(|err| format!("could not save the workspace: {err}"))?;

    crate::reload_index(core);
    Ok(count)
}

/// Rewrites a saved arrangement as named positions, where they fit.
///
/// Separate from saving because it is a decision, not a detail. A captured
/// arrangement is exactly where the windows were, which is right on the desk
/// it was captured on and approximate everywhere else. Converting it says
/// "what I meant was left half, right half", which is exact on any display
/// and no longer records the pixel widths somebody dragged to.
///
/// Answers how many windows became a named position, so the outcome can say
/// whether it did anything. A window that fits no slot keeps its rectangle,
/// so this never makes an arrangement worse, only more portable where it can
/// be.
pub fn make_workspace_portable(core: &'static crate::core::Core, name: String) -> Result<usize, String> {
    let file = crate::profiles_store::path(core);
    let all = crate::profiles_store::load(&file);

    let profile = all
        .iter()
        .find(|one| one.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| format!("There is no workspace called \"{name}\"."))?;

    let works: Vec<crate::windowing::Rect> = crate::windowing::monitors()
        .into_iter()
        .map(|monitor| monitor.work)
        .collect();

    let portable = crate::profiles::to_slots(profile, &works);
    let named = portable
        .windows
        .iter()
        .filter(|placed| placed.slot.is_some())
        .count();

    let all = crate::profiles_store::put(all, portable);
    crate::profiles_store::save(&file, &all)
        .map_err(|err| format!("could not save the workspace: {err}"))?;

    Ok(named)
}

/// Puts a saved arrangement back.
pub async fn restore_workspace(core: &'static crate::core::Core, name: String) -> Result<usize, String> {
    let file = crate::profiles_store::path(core);

    let profile = crate::profiles_store::load(&file)
        .into_iter()
        .find(|one| one.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| format!("There is no workspace called \"{name}\"."))?;

    /*
     * Whatever is closed is opened first, and then waited for.
     *
     * Restoring only the windows that happened to be open was most of an
     * arrangement: an arrangement is what was on the desk, and half of it is
     * usually shut. A window cannot be placed before it exists, so this starts
     * what is missing and waits, briefly and with a ceiling, for it to appear.
     *
     * Bounded and best effort on purpose. A program that is slow to start, or
     * that opens no window at all, must cost a couple of seconds and then let
     * the rest of the arrangement happen, rather than holding it up.
     */
    let wanted = crate::profiles::missing(&profile, &crate::windowing::list());

    // An arrangement is a saved file, and a saved file can be handed to
    // somebody. Restoring one must not be a way of running an address.
    for path in &wanted {
        let started = crate::reach::open(core, path, None);

        if let Err(err) = started {
            crate::say!("workspace: could not start {path}: {err}");
        }
    }

    if !wanted.is_empty() {
        wait_for_windows(&profile).await;
    }

    let works: Vec<crate::windowing::Rect> = crate::windowing::monitors()
        .into_iter()
        .map(|monitor| monitor.work)
        .collect();

    let moves = crate::profiles::plan(&profile, &crate::windowing::list(), &works);
    let mut moved = 0;

    for (id, rect, _) in &moves {
        // A window that has closed since the profile was made is skipped
        // rather than failing the rest: putting four of five windows back is
        // most of what was asked for.
        if crate::windowing::place(*id, *rect).is_ok() {
            moved += 1;
        }
    }

    Ok(moved)
}

/// Waits for the programs just started to put windows on screen.
///
/// Polled rather than subscribed to: there is no event for "a window somebody
/// might have meant appeared", and a poll that runs for at most a couple of
/// seconds after a deliberate action is not the kind of waking this codebase
/// refuses. It stops the moment every saved program has a window, so the
/// ceiling is only reached when something genuinely did not start.
async fn wait_for_windows(profile: &crate::profiles::Profile) {
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(4);
    const EVERY: std::time::Duration = std::time::Duration::from_millis(250);

    let started = std::time::Instant::now();

    while started.elapsed() < PATIENCE {
        tokio::time::sleep(EVERY).await;

        if crate::profiles::missing(profile, &crate::windowing::list()).is_empty() {
            return;
        }
    }
}

/// Forgets one.
pub fn forget_workspace(core: &'static crate::core::Core, name: String) -> Result<(), String> {
    let file = crate::profiles_store::path(core);

    let left: Vec<crate::profiles::Profile> = crate::profiles_store::load(&file)
        .into_iter()
        .filter(|one| !one.name.eq_ignore_ascii_case(name.trim()))
        .collect();

    crate::profiles_store::save(&file, &left)
        .map_err(|err| format!("could not save the workspaces: {err}"))?;

    crate::reload_index(core);
    Ok(())
}

#[cfg(test)]
mod editor_jobs {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn a_thumbnail_comes_back_at_the_size_asked() {
        let img = RgbaImage::from_pixel(100, 4000, Rgba([9, 9, 9, 255]));
        assert_eq!(thumb_rgba(&img, 5, 200).dimensions(), (5, 200));
    }

    #[test]
    fn a_thumbnail_is_never_smaller_than_one_pixel() {
        let img = RgbaImage::from_pixel(8, 8, Rgba([9, 9, 9, 255]));
        assert_eq!(thumb_rgba(&img, 0, 0).dimensions(), (1, 1));
    }

    #[test]
    fn text_recognition_is_handed_blue_green_red_alpha() {
        let img = RgbaImage::from_pixel(2, 1, Rgba([1, 2, 3, 4]));
        assert_eq!(bgra_of(&img), vec![3, 2, 1, 4, 3, 2, 1, 4]);
    }

    #[test]
    fn a_picture_with_no_size_reads_no_words() {
        assert!(read_words_rgba(&RgbaImage::new(0, 0)).is_err());
    }
}
