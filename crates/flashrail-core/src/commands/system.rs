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

/// Capture overlay mode requested by a global hotkey (`Scroll`, `Text`, `Qr`, or `Record`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyCaptureMode {
    Scroll,
    Text,
    Qr,
    Record,
}

/// Takes any pending hotkey capture mode queued for the next capture overlay session.
pub fn take_pending_hotkey_mode(core: &'static Core) -> Option<HotkeyCaptureMode> {
    core.pending_hotkey_mode
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
}

/// Clears any unconsumed hotkey capture mode before opening a plain capture overlay.
pub fn clear_pending_hotkey_mode(core: &'static Core) {
    if let Ok(mut slot) = core.pending_hotkey_mode.lock() {
        *slot = None;
    }
}

/// Queues `mode` for the native capture overlay and brings the overlay up.
/// Clears the pending mode if opening the overlay is refused.
pub async fn open_overlay_for_hotkey(
    core: &'static Core,
    mode: HotkeyCaptureMode,
) -> Result<(), String> {
    if let Ok(mut slot) = core.pending_hotkey_mode.lock() {
        *slot = Some(mode);
    }
    let res = put_overlay_up(core).await;
    if res.is_err() {
        if let Ok(mut slot) = core.pending_hotkey_mode.lock() {
            if *slot == Some(mode) {
                *slot = None;
            }
        }
    }
    res
}

/// Puts the picking overlay over every screen.
pub async fn begin_capture(core: &'static Core) -> Result<(), String> {
    clear_pending_hotkey_mode(core);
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
///
/// `core.capturing` is held across the screen read and no longer. A capture
/// overlay then holds `core.editor_open` for as long as it exists, in the
/// frozen screen's slot until the window takes it ([`take_editor_held`]), so a
/// second capture, a recording or a mark-up that starts meanwhile is refused
/// with [`BUSY`] instead of wiping the first one's ink.
pub async fn put_overlay_up(core: &'static crate::core::Core) -> Result<(), String> {
    put_overlay_for(core, OverlayFor::Capture).await
}

/// The words a start is refused with while a capture or an editor is open.
pub const BUSY: &str = "Finish what is open first, then try again.";

/// The words a second delayed capture is refused with while a countdown runs.
pub const COUNTDOWN_RUNNING: &str = "A countdown is already running.";

/// A delayed capture waiting out its countdown while holding `core.capturing`.
pub struct PendingCountdown {
    pub guard: crate::workers::CaptureFlightGuard<'static>,
    pub secs: u32,
}

/// Starts a delayed capture after `secs` seconds by holding `core.capturing` in
/// `core.countdown` and asking the presenter for `countdown:{secs}`.
pub fn capture_after(core: &'static Core, secs: u32) -> Result<(), String> {
    crate::privacy::allow(&core.privacy)?;
    {
        let slot = core
            .countdown
            .lock()
            .map_err(|_| "countdown slot poisoned".to_string())?;
        if slot.is_some() {
            return Err(COUNTDOWN_RUNNING.to_string());
        }
    }
    refuse_when_busy(core)?;
    let guard = core
        .capturing
        .try_acquire()
        .ok_or_else(|| BUSY.to_string())?;
    let secs = secs.max(1);
    {
        let mut slot = core
            .countdown
            .lock()
            .map_err(|_| "countdown slot poisoned".to_string())?;
        if slot.is_some() {
            return Err(COUNTDOWN_RUNNING.to_string());
        }
        *slot = Some(PendingCountdown { guard, secs });
    }
    if let Err(refused) = core
        .shell
        .open(crate::presenter::Window::Capture, &format!("countdown:{secs}"))
    {
        cancel_countdown(core);
        return Err(refused.to_string());
    }
    Ok(())
}

/// Drops any pending delayed-capture countdown, releasing its `core.capturing` guard.
pub fn cancel_countdown(core: &'static Core) -> bool {
    core.countdown
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .is_some()
}

/// What an open editor holds, inline or in a window of its own. Released when it drops.
pub type EditorHeld = crate::workers::CaptureFlightGuard<'static>;

/// What the capture window is put up for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayFor {
    /// A capture, or an editor over the frozen screen: holds `editor_open`.
    Capture,
    /// The editor's eyedropper, over the screen frozen again. The editor already holds
    /// `editor_open`, so this checks only `capturing` and never touches `editor_open`.
    ColorPick,
}

fn refused_while_busy(
    capturing: &crate::workers::CapturingFlag,
    editor: &crate::workers::CapturingFlag,
) -> Result<(), String> {
    if capturing.is_capturing() || editor.is_capturing() {
        Err(BUSY.to_string())
    } else {
        Ok(())
    }
}

/// Refuses with [`BUSY`] while a grab or countdown is in flight or an editor exists: the check
/// every capture, recording and mark-up start makes.
pub fn refuse_when_busy(core: &'static Core) -> Result<(), String> {
    refused_while_busy(&core.capturing, &core.editor_open)
}

/// The flag held across the screen read for `what`: a capture is refused while either flag is
/// held, the eyedropper only while a grab is in flight.
fn read_flight<'a>(
    capturing: &'a crate::workers::CapturingFlag,
    editor: &'a crate::workers::CapturingFlag,
    what: OverlayFor,
) -> Result<crate::workers::CaptureFlightGuard<'a>, String> {
    if what == OverlayFor::Capture {
        refused_while_busy(capturing, editor)?;
    }
    capturing.try_acquire().ok_or_else(|| BUSY.to_string())
}

/// The editor flag a session of `what` takes when it opens: only a capture does.
fn editor_flight<'a>(
    editor: &'a crate::workers::CapturingFlag,
    what: OverlayFor,
) -> Result<Option<crate::workers::CaptureFlightGuard<'a>>, String> {
    match what {
        OverlayFor::ColorPick => Ok(None),
        OverlayFor::Capture => editor
            .try_acquire()
            .map(Some)
            .ok_or_else(|| BUSY.to_string()),
    }
}

/// Takes `editor_open` for an editor that opens without a frozen screen of its own: a picture
/// opened from the recent list, a clip to annotate, the last region taken again.
pub fn hold_editor(core: &'static Core) -> Result<EditorHeld, String> {
    core.editor_open
        .try_acquire()
        .ok_or_else(|| BUSY.to_string())
}

/// Hands the capture overlay's `editor_open` to the window that shows the editor, which keeps it
/// until the editor closes. `None` when the overlay holds none (an eyedropper, or already taken).
pub fn take_editor_held(core: &'static Core) -> Option<EditorHeld> {
    core.frozen
        .0
        .lock()
        .ok()
        .and_then(|mut held| held.as_mut().and_then(|frozen| frozen.editor.take()))
}

/// Freezes the screen and asks for the capture window for `what`.
pub async fn put_overlay_for(
    core: &'static crate::core::Core,
    what: OverlayFor,
) -> Result<(), String> {
    // Refused here as well as at the picture, which is not the same check
    // twice. The overlay is a full-screen thing somebody drags a rectangle
    // across, and putting it up in order to say no at the end of it would be
    // a worse way of saying the same word.
    let allowed = crate::privacy::allow(&core.privacy)?;

    if !core.shell.can_open(crate::presenter::Window::Capture) {
        return Err(crate::presenter::NotNative(crate::presenter::Window::Capture).to_string());
    }

    let flight = read_flight(&core.capturing, &core.editor_open, what)?;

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
    let capture_cursor = what == OverlayFor::Capture
        && core.prefs.inner.lock().await.screenshot.capture.capture_cursor;
    let platform = core.platform.clone();
    let shot = tokio::task::spawn_blocking(move || {
        let mut shot = platform.capture_region(&allowed, (left, top, width, height))?;
        if capture_cursor {
            composite_cursor_into_shot(&allowed, &mut shot, left, top);
        }
        Ok::<_, String>(shot)
    })
    .await
    .map_err(|err| format!("the capture failed: {err}"))??;

    // Taken before the read's flag is let go, so no start can slip between the two.
    let editor = editor_flight(&core.editor_open, what)?;
    drop(flight);

    *core
        .frozen
        .0
        .lock()
        .map_err(|_| "frozen screen slot poisoned".to_string())? = Some(FrozenScreen {
        shot,
        left,
        top,
        editor,
    });

    // The launcher stays where it is, and in the picture if that is what
    // somebody is after; a screenshot of Flashrail is a screenshot like any other.
    // The overlay is about to take the keyboard, which would otherwise read
    // as clicking away, so the hold is taken before it is asked for. An eyedropper
    // opens over an editor that already holds it.
    if what == OverlayFor::Capture {
        crate::keep_main_through_capture(core);
    }

    if let Err(refused) = core.shell.open(crate::presenter::Window::Capture, "capture") {
        forget_frozen(core);
        if what == OverlayFor::Capture {
            core.launcher.release_capture();
        }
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
    /// The overlay's `editor_open`, until the window that shows the editor takes it
    /// ([`take_editor_held`]). Dropped with the frozen screen when the overlay never opened.
    pub editor: Option<EditorHeld>,
}

#[derive(Default)]
pub struct Frozen(pub std::sync::Mutex<Option<FrozenScreen>>);

/// The frozen screen's origin and size and its bytes as the screen gave them, blue-green-red-alpha,
/// with no PNG made: what the capture editor draws over.
pub fn frozen_raw_snapshot(
    core: &'static crate::core::Core,
) -> Option<(i32, i32, i32, i32, Vec<u8>)> {
    let held = core.frozen.0.lock().ok()?;
    raw_of(held.as_ref()?)
}

fn raw_of(frozen: &FrozenScreen) -> Option<(i32, i32, i32, i32, Vec<u8>)> {
    let (width, height) = (frozen.shot.width, frozen.shot.height);
    let wanted = (width.max(0) as usize)
        .checked_mul(height.max(0) as usize)?
        .checked_mul(4)?;
    (width > 0 && height > 0 && frozen.shot.pixels.len() == wanted).then(|| {
        (
            frozen.left,
            frozen.top,
            width,
            height,
            frozen.shot.pixels.clone(),
        )
    })
}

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

/// Captures a rectangle of the screen and reads text (OCR) or QR codes inside it,
/// copying the result to the clipboard (or opening a QR link when enabled) and posting
/// a passive capture notice.
pub async fn read_region(
    core: &'static Core,
    kind: crate::read::ReadKind,
) -> Result<String, String> {
    let purpose = match kind {
        crate::read::ReadKind::Text => Purpose::Text,
        crate::read::ReadKind::Qr => Purpose::Qr,
    };
    let region = choose_region(core, purpose).await?;
    take_overlay_down(core).await;
    let allowed = crate::privacy::allow(&core.privacy)?;
    let platform = core.platform.clone();
    let answer = tokio::task::spawn_blocking(move || {
        let shot = platform.capture_region(
            &allowed,
            (region.left, region.top, region.width, region.height),
        )?;
        let rgba = shot_to_rgba(&shot)
            .ok_or_else(|| "the captured picture could not be read".to_string())?;
        Ok::<_, String>(read_rgba(&rgba, kind))
    })
    .await
    .map_err(|err| format!("reading failed: {err}"))??;

    let open_links = core
        .prefs
        .inner
        .lock()
        .await
        .screenshot
        .capture
        .open_qr_links;
    let link = answer.link_to_open(open_links);
    let text = match &link {
        Some((_, host)) => crate::read::opened_notice(host),
        None => answer.notice(kind),
    };
    let warn = matches!(
        answer,
        crate::read::ReadAnswer::Nothing | crate::read::ReadAnswer::Failed(_)
    );
    if let Some((url, _)) = link {
        let copy_instead = answer.clipboard_text().unwrap_or_else(|| url.clone());
        if crate::opener::open(&url, None).is_err() {
            let _ = crate::selection::traced("copy read link", || {
                core.platform.set_clipboard_text(&copy_instead)
            });
        }
    } else if let Some(copied) = answer.clipboard_text() {
        let _ = crate::selection::traced("copy read region", || {
            core.platform.set_clipboard_text(&copied)
        });
    }
    core.capture_notices.push(CaptureNotice {
        title: text.clone(),
        detail: None,
        warn,
    });
    match answer {
        crate::read::ReadAnswer::Failed(why) => Err(why),
        _ => Ok(text),
    }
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
    start_recording_covering(core, Some(region), crate::record::RecordArea::Monitor, format).await
}

/// Starts countdown + native Recording HUD over what a pick covers: `region` when it is a
/// rectangle, else the monitor or every monitor `area` names.
pub async fn start_recording_covering(
    core: &'static Core,
    region: Option<Region>,
    area: crate::record::RecordArea,
    format: crate::record::RecordFormat,
) -> Result<String, String> {
    crate::privacy::allow(&core.privacy)?;
    refuse_when_busy(core)?;
    let (rec, pattern) = {
        let prefs = core.prefs.inner.lock().await;
        (
            prefs.screenshot.record.clone(),
            prefs.screenshot.capture.file_name_pattern.clone(),
        )
    };
    let enc_pref = rec.resolved_encoder();
    core.recording.set_encoder_pref(enc_pref);
    let cfg = crate::record::RecordConfig {
        region,
        area,
        format,
        size: rec.resolved_size(),
        quality: rec.resolved_quality(),
        encoder: crate::record::EncoderKind::Libx264,
        fps: rec.fps.clamp(15, 60),
        gif_fps: rec.gif_fps.clamp(5, 30),
        gif_width: rec.gif_width,
        include_cursor: rec.show_cursor,
        countdown_seconds: rec.countdown_seconds.min(10),
        sound: crate::record::Sound::parse(&rec.sound),
        mic_id: (!rec.mic_id.trim().is_empty()).then(|| rec.mic_id.clone()),
        separate_tracks: rec.separate_tracks,
        audio_kbps: rec.audio_kbps.clamp(96, 320),
        file_name_pattern: pattern,
        destination: None,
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

/// Stops or cancels an active recording, or starts a new recording using the configured format.
pub async fn toggle_recording(core: &'static Core) -> Result<String, String> {
    let phase = core.recording.snapshot(core.paths.data_dir()).phase;
    if recording_busy(&phase) {
        match phase {
            crate::record::RecordPhase::Countdown { .. }
            | crate::record::RecordPhase::Starting => {
                discard_recording(core);
                Ok("Recording cancelled".to_string())
            }
            crate::record::RecordPhase::Finalizing => {
                Ok("Recording is still finishing.".to_string())
            }
            _ => stop_recording(core).await,
        }
    } else {
        let format = core
            .prefs
            .inner
            .lock()
            .await
            .screenshot
            .record
            .resolved_format();
        begin_recording(core, format).await
    }
}

/// Whether a screen recording is currently counting down, starting, recording, paused, or finalizing.
pub fn is_recording_active(core: &'static Core) -> bool {
    let phase = core.recording.snapshot(core.paths.data_dir()).phase;
    recording_busy(&phase)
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
    cancel_countdown(core);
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
    Text,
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

/// Copies the whole of every screen at once, honoring `after_plan`, `output_frame`, `keep_recent`,
/// and passive capture toast notifications.
pub async fn copy_every_screen(core: &'static crate::core::Core) -> Result<String, String> {
    let (left, top, width, height) = core.platform.virtual_screen();

    let capture_cursor = core.prefs.inner.lock().await.screenshot.capture.capture_cursor;
    let allowed = crate::privacy::allow(&core.privacy)?;
    let platform = core.platform.clone();
    let shot = tokio::task::spawn_blocking(move || {
        let mut shot = platform.capture_region(&allowed, (left, top, width, height))?;
        if capture_cursor {
            composite_cursor_into_shot(&allowed, &mut shot, left, top);
        }
        Ok::<_, String>(shot)
    })
    .await
    .map_err(|err| format!("the capture failed: {err}"))??;

    finish_direct_capture(core, shot, true).await
}

fn composite_cursor_into_shot(
    allowed: &crate::privacy::Allowed,
    shot: &mut crate::capture::Shot,
    left: i32,
    top: i32,
) {
    if shot.width <= 0 || shot.height <= 0 {
        return;
    }
    let mut rgba = crate::frame::RgbaImage::from_shot(shot);
    let map = crate::display_map::DisplayMap::from_monitors(&[
        crate::display_map::MonitorGeometry::new(
            left,
            top,
            shot.width as u32,
            shot.height as u32,
            1.0,
        ),
    ]);
    if crate::cursor::draw_into(allowed, &mut rgba, &map).is_some() {
        for (dst, src) in shot
            .pixels
            .chunks_exact_mut(4)
            .zip(rgba.rgba.chunks_exact(4))
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
    }
}

fn copy_framed_shot(
    core: &'static Core,
    shot: &crate::capture::Shot,
    frame: crate::preferences::OutputFrame,
    keep_recent: bool,
) -> Result<(u32, u32), String> {
    if keep_recent {
        if let Some(rgba) = shot_to_rgba(shot) {
            let session = core.recent.new_session();
            let _ = core.recent.write(core, session, rgba);
        }
    }
    let src = crate::frame::RgbaImage::from_shot(shot);
    let prepared = crate::copy::prepare_clipboard_image(&src, frame);
    let dims = (prepared.width as u32, prepared.height as u32);
    crate::selection::traced("capture image", || core.platform.set_clipboard_image(&prepared))
        .map_err(|err| format!("could not put that picture on the clipboard: {err}"))?;
    Ok(dims)
}

fn push_copied_notice(core: &'static Core, dims: (u32, u32)) {
    core.capture_notices.push(CaptureNotice {
        title: "Copied to clipboard".to_string(),
        detail: Some(format!("{} \u{00D7} {} PNG", dims.0, dims.1)),
        warn: false,
    });
}

async fn finish_direct_capture(
    core: &'static Core,
    shot: crate::capture::Shot,
    fallback_copy_on_refused_editor: bool,
) -> Result<String, String> {
    let shot_prefs = core.prefs.inner.lock().await.screenshot.clone();
    let plan = after_plan(&shot_prefs, false);
    let frame = shot_prefs.output_frame();
    let keep_recent = shot_prefs.capture.keep_recent;
    let raw_size = format!("{}x{}", shot.width, shot.height);
    let png = if plan.opens_editor {
        Some(shot.to_png()?)
    } else {
        None
    };

    let mut copied_dims = if plan.copy_first {
        Some(copy_framed_shot(core, &shot, frame, keep_recent)?)
    } else {
        None
    };

    if let Some(png) = png {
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
            if copied_dims.is_none() {
                if fallback_copy_on_refused_editor {
                    let dims = copy_framed_shot(core, &shot, frame, keep_recent)?;
                    push_copied_notice(core, dims);
                    copied_dims = Some(dims);
                } else {
                    return Err(format!("could not open the editor: {refused}"));
                }
            }
            crate::say!("the picture was copied, and not opened for marking up: {refused}");
        } else if copied_dims.is_none() {
            return Ok(format!("Opened a {raw_size} picture"));
        }
    } else if let Some(dims) = copied_dims {
        push_copied_notice(core, dims);
    }

    let dims = copied_dims.unwrap_or((shot.width.max(0) as u32, shot.height.max(0) as u32));
    Ok(format!("Copied a {}x{} picture", dims.0, dims.1))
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

/// Live editable annotations paired with `Window::Markup` so reopening an
/// annotated capture restores every vector mark cleanly.
#[derive(Default)]
pub struct EditableMarking {
    pub markup: std::sync::Mutex<Option<crate::markup::EditableMarkup>>,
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

/// Drains every picture queued in the pin inbox in FIFO order.
pub fn take_pending_pins(core: &'static crate::core::Core) -> Vec<Pinned> {
    let Ok(mut queue) = core.pinning.0.lock() else {
        return Vec::new();
    };
    queue.drain(..).collect()
}

/// Enqueues raw PNG bytes (with optional live editable annotations) for a new floating pin window.
pub fn pin_bytes(
    core: &'static crate::core::Core,
    bytes: Vec<u8>,
    editable: Option<crate::markup::EditableMarkup>,
) -> Result<(), String> {
    let (width, height) = png_size(&bytes)?;
    core.pinning
        .0
        .lock()
        .map_err(|_| "pin queue poisoned".to_string())?
        .push_back(Pinned {
            png: bytes,
            width,
            height,
            editable,
        });
    core.shell
        .open(crate::presenter::Window::Pin, "pin")
        .map_err(|refused| {
            if let Ok(mut queue) = core.pinning.0.lock() {
                let _ = queue.pop_back();
            }
            format!("could not show the pin: {refused}")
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

/// What reading `img` for text or QR codes found. A plain body: it never dispatches or waits on
/// a lane, so the capture host runs it from its own `Read` job.
pub fn read_rgba(img: &image::RgbaImage, kind: crate::read::ReadKind) -> crate::read::ReadAnswer {
    match kind {
        crate::read::ReadKind::Qr => {
            let codes = crate::qr::decode_codes(img);
            if codes.is_empty() {
                crate::read::ReadAnswer::Nothing
            } else {
                crate::read::ReadAnswer::Qr(codes)
            }
        }
        crate::read::ReadKind::Text => {
            text_answer(crate::ocr::read_text_rgba(img).map_err(|e| e.to_string()))
        }
    }
}

fn text_answer(read: Result<String, String>) -> crate::read::ReadAnswer {
    match read {
        Ok(text) if text.trim().is_empty() => crate::read::ReadAnswer::Nothing,
        Ok(text) => crate::read::ReadAnswer::Text(text),
        Err(why) => crate::read::ReadAnswer::Failed(why),
    }
}

/// A rectangle as `(left, top, width, height)` in virtual-screen pixels.
pub type Rect4 = (i32, i32, i32, i32);

/// The file holding the rectangle the picker last took, beside the preferences.
const LAST_REGION_FILE: &str = "last-region.json";

/// Kept readable and beside its version, like the other small files a person may open.
const LAST_REGION_SCHEMA: crate::json_store::Schema = crate::json_store::Schema {
    version: 1,
    shape: crate::json_store::Shape::Beside,
    layout: crate::json_store::Layout::Readable,
    unreadable: crate::json_store::Unreadable::KeepAside,
    what: "the last captured region",
};

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LastRegionFile {
    region: Option<[i32; 4]>,
}

/// What to say when "Capture last region" has nothing to take again.
pub const NO_LAST_REGION: &str =
    "Capture a region once; Capture last region then takes it again.";

/// What to say when the saved last region no longer intersects any connected screen.
pub const LAST_REGION_OFF_SCREEN: &str = "The last region is off screen now. Drag a new one.";

/// Passive toast message emitted by core capture flows such as [`run_last_region`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CaptureNotice {
    pub title: String,
    pub detail: Option<String>,
    pub warn: bool,
}

/// Core-owned inbox of passive capture toast notices waiting for the presenter to display.
#[derive(Default)]
pub struct CaptureNotices {
    queue: std::sync::Mutex<std::collections::VecDeque<CaptureNotice>>,
    wake: std::sync::Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
}

impl CaptureNotices {
    /// Registers a presenter wake callback invoked whenever a new notice is pushed.
    pub fn set_wake(&self, wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {
        if let Ok(mut slot) = self.wake.lock() {
            *slot = wake;
        }
    }

    /// Enqueues `notice` and wakes the presenter if one is attached.
    pub fn push(&self, notice: CaptureNotice) {
        if let Ok(mut q) = self.queue.lock() {
            q.push_back(notice);
        }
        let wake = self.wake.lock().ok().and_then(|slot| slot.clone());
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Drains all queued notices in FIFO order.
    pub fn take_all(&self) -> Vec<CaptureNotice> {
        let Ok(mut q) = self.queue.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }
}

/// Drains all passive capture toast notices queued on `core`.
pub fn take_capture_notices(core: &'static Core) -> Vec<CaptureNotice> {
    core.capture_notices.take_all()
}

/// Converts a BGRA [`crate::capture::Shot`] into an opaque RGBA image for recent storage.
pub fn shot_to_rgba(shot: &crate::capture::Shot) -> Option<image::RgbaImage> {
    if shot.width <= 0 || shot.height <= 0 {
        return None;
    }
    let mut rgba = shot.pixels.clone();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    image::RgbaImage::from_raw(shot.width as u32, shot.height as u32, rgba)
}

/// A rectangle a capture could have taken: positive size, and no edge past what `i32` math can
/// reach.
pub fn valid_region(r: [i32; 4]) -> bool {
    let [x, y, w, h] = r;
    w > 0
        && h > 0
        && w <= 1 << 16
        && h <= 1 << 16
        && x.checked_add(w).is_some()
        && y.checked_add(h).is_some()
        && x.abs() < 1 << 20
        && y.abs() < 1 << 20
}

fn last_region_at(path: &std::path::Path) -> Option<[i32; 4]> {
    let file: LastRegionFile = crate::json_store::load(path, &LAST_REGION_SCHEMA);
    file.region.filter(|r| valid_region(*r))
}

/// Writes `region` when it is a region a capture could have taken and not the one already kept.
fn remember_region_at(path: &std::path::Path, region: Rect4) -> bool {
    let rect = [region.0, region.1, region.2, region.3];
    if !valid_region(rect) || last_region_at(path) == Some(rect) {
        return false;
    }
    let file = LastRegionFile { region: Some(rect) };
    match crate::json_store::save_atomic(path, &file, &LAST_REGION_SCHEMA) {
        Ok(()) => true,
        Err(err) => {
            crate::say!("the last captured region was not kept: {err}");
            false
        }
    }
}

/// The rectangle the picker last took, if one was kept.
pub fn last_region(core: &'static Core) -> Option<Rect4> {
    last_region_at(&data_dir(core).join(LAST_REGION_FILE)).map(|r| (r[0], r[1], r[2], r[3]))
}

/// Keeps `region` for "Capture last region". Written on the save lane, off the caller's thread;
/// the lane runs in order, so the newest wins. Refused with an `Err` while Flashrail is stopping.
pub fn remember_region(core: &'static Core, region: Rect4) -> Result<(), String> {
    let path = data_dir(core).join(LAST_REGION_FILE);
    core.workers
        .dispatch(&core.threads, crate::workers::WorkerKind::SaveCopy, move || {
            remember_region_at(&path, region);
        })
}

/// The screens as "Capture last region" read them.
pub struct LastRegionShot {
    /// The region to take again, in virtual-screen pixels.
    pub region: Rect4,
    /// Where the first pixel of `shot` is on the virtual screen.
    pub left: i32,
    pub top: i32,
    /// Every screen.
    pub shot: crate::capture::Shot,
    /// The windows on screen, frontmost first, as the frozen picture shows them.
    pub windows: Vec<crate::windows_list::OnScreenWindow>,
}

impl LastRegionShot {
    /// The part of `shot` the region still covers: where it is in virtual-screen pixels and its
    /// picture. `None` when no part of the region is on any screen now.
    pub fn cut(&self) -> Option<(Rect4, crate::capture::Shot)> {
        let local = (
            self.region.0 - self.left,
            self.region.1 - self.top,
            self.region.2,
            self.region.3,
        );
        let whole = (0, 0, self.shot.width, self.shot.height);
        let (x, y, w, h) = crate::display_map::intersect_rect(local, whole)?;
        let picture = self.shot.crop(x, y, w, h)?;
        Some(((x + self.left, y + self.top, w, h), picture))
    }
}

/// "Capture last region": every screen read with `core.capturing` held across the read, and the
/// region kept from the last pick. Refused with [`BUSY`] while a capture or an editor is open,
/// and with [`NO_LAST_REGION`] before there is one.
pub async fn capture_last_region(core: &'static Core) -> Result<LastRegionShot, String> {
    refuse_when_busy(core)?;
    let region = last_region(core).ok_or_else(|| NO_LAST_REGION.to_string())?;
    let allowed = crate::privacy::allow(&core.privacy)?;
    let flight = core
        .capturing
        .try_acquire()
        .ok_or_else(|| BUSY.to_string())?;

    let (left, top, width, height) = core.platform.virtual_screen();
    if width <= 0 || height <= 0 {
        return Err("no screens were found".to_string());
    }
    let capture_cursor = core.prefs.inner.lock().await.screenshot.capture.capture_cursor;
    let platform = core.platform.clone();
    let (shot, windows) = tokio::task::spawn_blocking(move || {
        let mut shot = platform.capture_region(&allowed, (left, top, width, height))?;
        if capture_cursor {
            composite_cursor_into_shot(&allowed, &mut shot, left, top);
        }
        Ok::<_, String>((shot, crate::windows_list::on_screen_windows(&allowed)))
    })
    .await
    .map_err(|err| format!("the capture failed: {err}"))??;
    drop(flight);

    Ok(LastRegionShot {
        region,
        left,
        top,
        shot,
        windows,
    })
}

/// End-to-end "Capture last region": grabs the last saved region, applies [`after_plan`] and
/// `output_frame()`, copies to the clipboard and records into `core.recent` when configured,
/// opens the editor when `opens_editor`, and publishes a capture toast when copied without an editor.
pub async fn run_last_region(core: &'static Core) -> Result<String, String> {
    let grabbed = capture_last_region(core).await?;
    let Some((_rect, shot)) = grabbed.cut() else {
        return Err(LAST_REGION_OFF_SCREEN.to_string());
    };
    finish_direct_capture(core, shot, false).await
}

/// What follows a region once it is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AfterPlan {
    /// The picture opens in the editor; otherwise it is copied and that is all.
    pub opens_editor: bool,
    /// The clipboard holds the picture before the editor opens.
    pub copy_first: bool,
}

/// Routes a region by `after` and whether the switch key was held as it was picked: Edit opens
/// the editor, Copy + edit copies first and opens it, Copy only copies. Holding the switch key
/// does the other of open and not open.
pub fn after_plan(shot: &crate::preferences::Screenshot, switch_held: bool) -> AfterPlan {
    AfterPlan {
        opens_editor: shot.opens_editor(switch_held),
        copy_first: shot.after_mode() != crate::preferences::AfterCapture3::Edit,
    }
}

/// The same for a scrolling capture, which has its own setting. Edit flipped into copy only is
/// copied.
pub fn scroll_after_plan(shot: &crate::preferences::Screenshot, flip: bool) -> AfterPlan {
    use crate::preferences::AfterCapture3;
    let mode = AfterCapture3::parse(&shot.capture.scroll_after_capture);
    let opens_editor = (mode != AfterCapture3::CopyOnly) != flip;
    AfterPlan {
        opens_editor,
        copy_first: mode != AfterCapture3::Edit || !opens_editor,
    }
}

/// Where finished screenshots go when no folder is set: the Pictures folder's `FlashRail`, else
/// `screenshots` in the data folder.
pub fn screenshots_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{FOLDERID_Pictures, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
        // SAFETY: the known folder's name is the shell's allocation, read and freed here.
        unsafe {
            if let Ok(name) = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) {
                let pictures = name.to_string().ok();
                windows::Win32::System::Com::CoTaskMemFree(Some(name.0.cast()));
                if let Some(base) = pictures.filter(|s| !s.is_empty()) {
                    return std::path::PathBuf::from(base).join("FlashRail");
                }
            }
        }
    }
    data_dir.join("screenshots")
}

/// Where a finished screenshot is written: the folder set in Settings (read as it is written),
/// else `fallback`, named by the pattern from `facts`.
pub fn screenshot_target(
    shot: &crate::preferences::Screenshot,
    fallback: std::path::PathBuf,
    facts: crate::file_name::NameFacts,
) -> crate::save::SaveTo {
    crate::save::SaveTo::Folder {
        folder: shot.folders.save_target(fallback),
        pattern: shot.capture.file_name_pattern.clone(),
        facts,
        first_folder: shot.folders.save_directory.is_empty(),
    }
}

/// The clip "Annotate last recording" opened: where it is, its first frame at its own size, and
/// how long it runs when that is known.
#[derive(Debug)]
pub struct VideoOpened {
    pub video: std::path::PathBuf,
    pub frame: image::RgbaImage,
    pub duration: Option<f32>,
}

/// What opening a clip to annotate came to.
#[derive(Debug)]
pub enum AnnotateAnswer {
    Opened(VideoOpened),
    NoRecording,
    Failed(String),
}

/// What is said when "Annotate last recording" finds no recording on disk.
pub const NO_RECORDING_FOUND: &str = "No recording found. Record something first.";

/// Pending clip queued for the native video annotation editor.
#[derive(Default)]
pub struct VideoAnnotating(pub std::sync::Mutex<Option<VideoOpened>>);

/// Takes the clip queued for the native video annotation editor, if any.
pub fn take_video_annotating(core: &'static Core) -> Option<VideoOpened> {
    core.video_annotating
        .0
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
}

/// What is said while a recording is being made or finished.
pub const ANNOTATE_RECORDING_BUSY: &str =
    "Stop the current recording first, and let its GIF finish.";

fn recording_busy(phase: &crate::record::RecordPhase) -> bool {
    use crate::record::RecordPhase;
    match phase {
        RecordPhase::Countdown { .. }
        | RecordPhase::Starting
        | RecordPhase::Recording
        | RecordPhase::Paused
        | RecordPhase::Finalizing => true,
        RecordPhase::Idle | RecordPhase::Done { .. } | RecordPhase::Failed(_) => false,
    }
}

/// "Annotate last recording": finds the newest clip (`last` first when it is still there), reads
/// its first frame and length on the `VideoOpen` lane, and answers on `reply`. Refused with
/// [`BUSY`] while a capture or an editor is open, with [`ANNOTATE_RECORDING_BUSY`] while a
/// recording is made, and with an `Err` while Flashrail is stopping (nothing is answered).
pub fn annotate_last_recording(
    core: &'static Core,
    last: Option<std::path::PathBuf>,
    reply: std::sync::mpsc::Sender<AnnotateAnswer>,
) -> Result<(), String> {
    refuse_when_busy(core)?;
    if recording_busy(&core.recording.snapshot(core.paths.data_dir()).phase) {
        return Err(ANNOTATE_RECORDING_BUSY.to_string());
    }
    let tickets = core.recording.tickets().as_atomic();
    annotate_on(
        &core.workers,
        &core.threads,
        tickets,
        move || {
            crate::ffmpeg::verify_in(core.paths.data_dir(), core.recording.ffmpeg_seen(), tickets)
                .map_err(|fault| fault.words())
        },
        last,
        core.recording.resolve_recordings_dir(core),
        reply,
    )
}

/// End-to-end "Annotate last recording": finds the newest clip via
/// [`annotate_last_recording`], parks its first frame for the video editor, and
/// opens `Window::Markup`.
pub async fn open_annotate_last_recording(core: &'static Core) -> Result<String, String> {
    if !core.shell.can_open(crate::presenter::Window::Markup) {
        return Err(crate::presenter::NotNative(crate::presenter::Window::Markup).to_string());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    annotate_last_recording(core, None, tx)?;
    let answer = tokio::task::spawn_blocking(move || rx.recv())
        .await
        .map_err(|e| format!("annotate recording failed: {e}"))?
        .map_err(|_| "the clip could not be read".to_string())?;
    match answer {
        AnnotateAnswer::NoRecording => Err(NO_RECORDING_FOUND.to_string()),
        AnnotateAnswer::Failed(why) => Err(why),
        AnnotateAnswer::Opened(opened) => {
            refuse_when_busy(core)?;
            *core
                .video_annotating
                .0
                .lock()
                .map_err(|_| "video annotation slot poisoned".to_string())? = Some(opened);
            crate::dismiss_main(core);
            core.shell
                .open(crate::presenter::Window::Markup, "markup")
                .map_err(|refused| {
                    let _ = take_video_annotating(core);
                    format!("could not open the video editor: {refused}")
                })?;
            Ok(String::new())
        }
    }
}

fn annotate_on(
    workers: &crate::workers::Workers,
    threads: &crate::threads::Threads,
    tickets: &'static std::sync::atomic::AtomicU64,
    ffmpeg: impl FnOnce() -> Result<crate::ffmpeg::VerifiedFfmpeg, String> + Send + 'static,
    last: Option<std::path::PathBuf>,
    folder: std::path::PathBuf,
    reply: std::sync::mpsc::Sender<AnnotateAnswer>,
) -> Result<(), String> {
    workers.dispatch(threads, crate::workers::WorkerKind::VideoOpen, move || {
        let answer = crate::workers::AnswerGuard::new(reply, || {
            AnnotateAnswer::Failed("the clip could not be read".to_string())
        });
        let found = match crate::record::video::opened(last, &folder) {
            crate::record::video::VideoOpenAnswer::NoRecording => AnnotateAnswer::NoRecording,
            crate::record::video::VideoOpenAnswer::Opened(video) => {
                let opened = ffmpeg().and_then(|ffmpeg| {
                    let duration = crate::record::video::probe_duration(&ffmpeg, &video).ok();
                    crate::record::video::extract_frame_at(&ffmpeg, &video, 0.0, tickets).map(
                        |frame| VideoOpened {
                            video: video.clone(),
                            frame,
                            duration,
                        },
                    )
                });
                match opened {
                    Ok(opened) => AnnotateAnswer::Opened(opened),
                    Err(why) => AnnotateAnswer::Failed(why),
                }
            }
        };
        answer.answer(found);
    })
}

/// A pinned picture queued for a new floating pin window, with its pixel
/// dimensions and optional live editable annotations.
pub struct Pinned {
    pub png: Vec<u8>,
    pub width: i32,
    pub height: i32,
    pub editable: Option<crate::markup::EditableMarkup>,
}

/// Inbox of pictures queued for floating pin windows. Each entry opens as its
/// own window and carries its own optional live ink so back-to-back pins never
/// overwrite one another.
#[derive(Default)]
pub struct Pinning(pub std::sync::Mutex<std::collections::VecDeque<Pinned>>);

/// Leaves a picture floating over everything until it is closed.
pub async fn pin_shot(core: &'static Core, png: String) -> Result<(), String> {
    pin(core, &png)
}

/// Enqueues a base64/data-URI PNG for a new pin window and asks the presenter
/// to open it. A presenter that cannot draw the pin pops the entry back off.
pub fn pin(core: &'static crate::core::Core, png: &str) -> Result<(), String> {
    let bytes = png_bytes(png)?;
    pin_bytes(core, bytes, None)
}

/// How big a PNG is, without decoding a pixel of it.
fn png_size(bytes: &[u8]) -> Result<(i32, i32), String> {
    let reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .map_err(|err| format!("that image could not be read: {err}"))?;

    let info = reader.info();
    Ok((info.width as i32, info.height as i32))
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

    refuse_when_busy(core)?;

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

/// What is playing, for the Now Playing widget; refused while nothing is on screen to show it.
pub async fn media_now(core: &'static Core) -> Result<Option<crate::media::Track>, String> {
    if !crate::summon::anything_visible(core) {
        return Err("Nothing is on screen to show what is playing in.".to_string());
    }
    tokio::task::spawn_blocking(move || core.media_widget.read())
        .await
        .map_err(|err| format!("could not read what is playing: {err}"))?
}

/// A press on the Now Playing widget.
pub async fn media_press(core: &'static Core, pressed: crate::media::Press) -> Result<(), String> {
    let done = tokio::task::spawn_blocking(move || crate::media::press(pressed))
        .await
        .map_err(|err| format!("could not reach the player: {err}"))?;
    crate::media::forget(&core.fresh_media);
    done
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

    #[test]
    fn a_blank_picture_has_no_qr_code_to_read() {
        let img = RgbaImage::from_pixel(64, 64, Rgba([255, 255, 255, 255]));
        assert_eq!(
            read_rgba(&img, crate::read::ReadKind::Qr),
            crate::read::ReadAnswer::Nothing
        );
    }

    #[test]
    fn text_that_is_only_blanks_reads_as_nothing_and_a_failure_keeps_its_words() {
        use crate::read::ReadAnswer;
        assert_eq!(text_answer(Ok("  \n ".to_string())), ReadAnswer::Nothing);
        assert_eq!(
            text_answer(Ok("hello".to_string())),
            ReadAnswer::Text("hello".to_string())
        );
        assert_eq!(
            text_answer(Err("no language".to_string())),
            ReadAnswer::Failed("no language".to_string())
        );
    }
}

#[cfg(test)]
mod editor_flags {
    use super::*;
    use crate::workers::CapturingFlag;

    #[test]
    fn a_capture_is_refused_while_a_grab_or_an_editor_is_open() {
        let (capturing, editor) = (CapturingFlag::new(), CapturingFlag::new());
        assert!(read_flight(&capturing, &editor, OverlayFor::Capture).is_ok());

        let grab = capturing.try_acquire().expect("free");
        assert_eq!(
            read_flight(&capturing, &editor, OverlayFor::Capture).err(),
            Some(BUSY.to_string())
        );
        drop(grab);

        let open = editor.try_acquire().expect("free");
        assert_eq!(
            read_flight(&capturing, &editor, OverlayFor::Capture).err(),
            Some(BUSY.to_string())
        );
        assert_eq!(refused_while_busy(&capturing, &editor), Err(BUSY.to_string()));
        drop(open);
        assert_eq!(refused_while_busy(&capturing, &editor), Ok(()));
    }

    #[test]
    fn the_flag_for_the_read_is_let_go_before_the_editor_one_is_kept() {
        let (capturing, editor) = (CapturingFlag::new(), CapturingFlag::new());
        let flight = read_flight(&capturing, &editor, OverlayFor::Capture).expect("free");
        assert!(capturing.is_capturing());
        let held = editor_flight(&editor, OverlayFor::Capture).expect("free");
        assert!(held.is_some());
        drop(flight);
        assert!(!capturing.is_capturing(), "the read is over");
        assert!(editor.is_capturing(), "the editor still holds its own");
    }

    #[test]
    fn the_eyedropper_waits_only_for_a_grab_and_never_takes_the_editor_flag() {
        let (capturing, editor) = (CapturingFlag::new(), CapturingFlag::new());
        let open = editor.try_acquire().expect("free");

        let flight = read_flight(&capturing, &editor, OverlayFor::ColorPick)
            .expect("an open editor does not stop its own eyedropper");
        assert!(matches!(editor_flight(&editor, OverlayFor::ColorPick), Ok(None)));
        assert!(editor.is_capturing(), "the editor's flag is untouched");
        assert!(
            read_flight(&capturing, &editor, OverlayFor::ColorPick).is_err(),
            "one grab at a time"
        );
        drop(flight);
        drop(open);
        assert!(!editor.is_capturing());
    }

    #[test]
    fn a_second_editor_flag_is_refused_with_the_busy_words() {
        let editor = CapturingFlag::new();
        let _first = editor_flight(&editor, OverlayFor::Capture).expect("free");
        assert_eq!(
            editor_flight(&editor, OverlayFor::Capture).err(),
            Some(BUSY.to_string())
        );
    }

    fn frozen(width: i32, height: i32, bytes: usize) -> FrozenScreen {
        FrozenScreen {
            shot: crate::capture::Shot {
                pixels: (0..bytes).map(|i| i as u8).collect(),
                width,
                height,
            },
            left: -4,
            top: 7,
            editor: None,
        }
    }

    #[test]
    fn the_raw_snapshot_is_the_screens_own_bytes_with_no_picture_made() {
        let (left, top, width, height, bytes) = raw_of(&frozen(2, 2, 16)).expect("a snapshot");
        assert_eq!((left, top, width, height), (-4, 7, 2, 2));
        assert_eq!(bytes, (0..16).map(|i| i as u8).collect::<Vec<_>>());
    }

    #[test]
    fn a_snapshot_of_a_screen_that_does_not_add_up_is_none() {
        assert!(raw_of(&frozen(2, 2, 15)).is_none());
        assert!(raw_of(&frozen(0, 2, 0)).is_none());
    }

    #[test]
    fn the_editor_flag_stays_with_the_frozen_screen_until_the_window_takes_it() {
        let editor: &'static CapturingFlag = Box::leak(Box::new(CapturingFlag::new()));
        let mut screen = frozen(1, 1, 4);
        screen.editor = editor.try_acquire();
        let taken = screen.editor.take();
        assert!(taken.is_some() && editor.is_capturing());
        drop(screen);
        assert!(editor.is_capturing(), "the screen going away keeps what the window took");
        drop(taken);
        assert!(!editor.is_capturing());
    }
}

#[cfg(test)]
mod last_region {
    use super::*;

    #[test]
    fn only_a_rectangle_a_capture_could_have_taken_is_valid() {
        assert!(valid_region([-1920, 0, 800, 600]));
        assert!(!valid_region([0, 0, 0, 10]));
        assert!(!valid_region([0, 0, 10, -1]));
        assert!(!valid_region([0, 0, i32::MAX, 1]));
        assert!(!valid_region([1 << 20, 0, 10, 10]));
        assert!(!valid_region([i32::MAX, 0, 10, 10]));
    }

    #[test]
    fn a_region_kept_is_read_back_and_the_same_one_is_not_written_twice() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join(LAST_REGION_FILE);
        assert_eq!(last_region_at(&path), None, "nothing kept yet");

        assert!(remember_region_at(&path, (-1920, 0, 800, 600)));
        assert_eq!(last_region_at(&path), Some([-1920, 0, 800, 600]));
        assert!(!remember_region_at(&path, (-1920, 0, 800, 600)), "already kept");

        assert!(remember_region_at(&path, (5, 6, 7, 8)));
        assert_eq!(last_region_at(&path), Some([5, 6, 7, 8]), "the newest wins");
    }

    #[test]
    fn a_region_that_is_not_valid_is_never_kept() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join(LAST_REGION_FILE);
        assert!(!remember_region_at(&path, (0, 0, 0, 0)));
        assert!(!path.exists());
    }

    #[test]
    fn a_file_holding_an_impossible_region_reads_as_nothing_kept() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join(LAST_REGION_FILE);
        std::fs::write(&path, r#"{"version":1,"region":[0,0,0,10]}"#).expect("written");
        assert_eq!(last_region_at(&path), None);
    }

    fn screens() -> LastRegionShot {
        LastRegionShot {
            region: (-3, 1, 2, 1),
            left: -4,
            top: 0,
            shot: crate::capture::Shot {
                pixels: (0..32).map(|i| i as u8).collect(),
                width: 4,
                height: 2,
            },
            windows: Vec::new(),
        }
    }

    #[test]
    fn the_region_is_cut_from_every_screen_where_it_was() {
        let ((x, y, w, h), picture) = screens().cut().expect("on screen");
        assert_eq!((x, y, w, h), (-3, 1, 2, 1));
        assert_eq!((picture.width, picture.height), (2, 1));
        assert_eq!(picture.pixels, (20..28).map(|i| i as u8).collect::<Vec<_>>());
    }

    #[test]
    fn a_region_half_off_the_screens_is_cut_to_what_is_left() {
        let mut at = screens();
        at.region = (-5, 0, 3, 2);
        let ((x, y, w, h), picture) = at.cut().expect("part of it is on screen");
        assert_eq!((x, y, w, h), (-4, 0, 2, 2));
        assert_eq!((picture.width, picture.height), (2, 2));
    }

    #[test]
    fn a_region_no_screen_shows_any_more_cuts_nothing() {
        let mut at = screens();
        at.region = (100, 100, 10, 10);
        assert!(at.cut().is_none());
    }
}

#[cfg(test)]
mod after_routing {
    use super::*;
    use crate::preferences::{AfterCapture, AfterCapture3, Screenshot};

    fn after(mode: AfterCapture3) -> Screenshot {
        let mut shot = Screenshot::default();
        shot.after = if mode == AfterCapture3::CopyOnly {
            AfterCapture::Copy
        } else {
            AfterCapture::Edit
        };
        shot.capture.copy_and_edit = mode == AfterCapture3::CopyAndEdit;
        shot
    }

    #[test]
    fn a_region_is_routed_by_the_after_capture_choice_and_the_switch_key() {
        let plan = |mode, switch| {
            let p = after_plan(&after(mode), switch);
            (p.opens_editor, p.copy_first)
        };
        assert_eq!(plan(AfterCapture3::Edit, false), (true, false));
        assert_eq!(plan(AfterCapture3::CopyAndEdit, false), (true, true));
        assert_eq!(plan(AfterCapture3::CopyOnly, false), (false, true));
        assert_eq!(plan(AfterCapture3::Edit, true), (false, false));
        assert_eq!(plan(AfterCapture3::CopyOnly, true), (true, true));
    }

    #[test]
    fn a_scrolling_capture_has_its_own_choice() {
        let plan = |mode: AfterCapture3, flip| {
            let mut shot = after(AfterCapture3::CopyOnly);
            shot.capture.scroll_after_capture = mode.name().to_owned();
            let p = scroll_after_plan(&shot, flip);
            (p.opens_editor, p.copy_first)
        };
        assert_eq!(plan(AfterCapture3::Edit, false), (true, false));
        assert_eq!(plan(AfterCapture3::Edit, true), (false, true), "flipped into copy only");
        assert_eq!(plan(AfterCapture3::CopyAndEdit, false), (true, true));
        assert_eq!(plan(AfterCapture3::CopyOnly, false), (false, true));
        assert_eq!(plan(AfterCapture3::CopyOnly, true), (true, true));
    }

    #[test]
    fn a_screenshot_is_named_by_the_pattern_and_remembers_the_first_folder_it_used() {
        let facts = crate::file_name::NameFacts::at(chrono::Local::now(), 4, 3);
        let mut shot = Screenshot::default();
        let fallback = std::path::PathBuf::from("fallback");
        let crate::save::SaveTo::Folder {
            folder,
            pattern,
            first_folder,
            ..
        } = screenshot_target(&shot, fallback.clone(), facts.clone())
        else {
            panic!("a folder");
        };
        assert_eq!(folder.fallback, fallback);
        assert_eq!(pattern, shot.capture.file_name_pattern);
        assert!(first_folder, "no folder was ever set");

        shot.folders.save_directory = "somewhere".to_owned();
        let crate::save::SaveTo::Folder {
            folder,
            first_folder,
            ..
        } = screenshot_target(&shot, fallback, facts)
        else {
            panic!("a folder");
        };
        assert_eq!(folder.setting, "somewhere");
        assert!(!first_folder);
    }
}

#[cfg(test)]
mod annotate_open {
    use super::*;
    use crate::ffmpeg::VerifiedFfmpeg;
    use crate::threads::Threads;
    use crate::workers::Workers;
    use std::sync::mpsc;
    use std::time::Duration;

    fn leaked_threads() -> &'static Threads {
        Box::leak(Box::new(Threads::new().expect("runtime")))
    }

    fn leaked_tickets() -> &'static std::sync::atomic::AtomicU64 {
        Box::leak(Box::new(std::sync::atomic::AtomicU64::new(1)))
    }

    fn open_with(
        folder: &std::path::Path,
        ffmpeg: impl FnOnce() -> Result<VerifiedFfmpeg, String> + Send + 'static,
    ) -> AnnotateAnswer {
        let threads = leaked_threads();
        let workers = Workers::new();
        let (reply, answered) = mpsc::channel();
        annotate_on(
            &workers,
            threads,
            leaked_tickets(),
            ffmpeg,
            None,
            folder.to_path_buf(),
            reply,
        )
        .expect("the open starts");
        let got = answered
            .recv_timeout(Duration::from_secs(5))
            .expect("the open answers");
        workers.close_all();
        let report = threads.stop_all(std::time::Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
        got
    }

    #[test]
    fn a_folder_with_no_clip_in_it_answers_no_recording_without_asking_for_ffmpeg() {
        let dir = tempfile::tempdir().expect("a folder");
        let got = open_with(dir.path(), || panic!("ffmpeg is not needed for nothing"));
        assert!(matches!(got, AnnotateAnswer::NoRecording), "{got:?}");
    }

    #[test]
    fn a_clip_that_cannot_be_read_answers_why() {
        let dir = tempfile::tempdir().expect("a folder");
        std::fs::write(dir.path().join("clip.mp4"), b"not a video").expect("written");
        let got = open_with(dir.path(), || Err("no ffmpeg here".to_string()));
        assert!(matches!(&got, AnnotateAnswer::Failed(why) if why == "no ffmpeg here"), "{got:?}");
    }

    #[test]
    fn a_job_that_panics_still_answers() {
        let dir = tempfile::tempdir().expect("a folder");
        std::fs::write(dir.path().join("clip.mp4"), b"not a video").expect("written");
        let got = open_with(dir.path(), || panic!("simulated panic"));
        assert!(matches!(got, AnnotateAnswer::Failed(_)), "{got:?}");
    }

    #[test]
    fn an_open_is_refused_while_flashrail_is_stopping_and_answers_nothing() {
        let threads = leaked_threads();
        let workers = Workers::new();
        let report = threads.stop_all(std::time::Instant::now() + Duration::from_secs(5));
        assert!(report.not_stopped.is_empty(), "{report:?}");
        let (reply, answered) = mpsc::channel();
        let refused = annotate_on(
            &workers,
            threads,
            leaked_tickets(),
            || Err("never asked".to_string()),
            None,
            std::path::PathBuf::from("nowhere"),
            reply,
        );
        assert!(refused.is_err());
        assert!(answered.recv().is_err(), "nothing is answered for a refused open");
    }

    #[test]
    fn a_recording_in_any_stage_but_idle_or_done_keeps_a_clip_from_being_annotated() {
        use crate::record::RecordPhase;
        assert!(!recording_busy(&RecordPhase::Idle));
        assert!(!recording_busy(&RecordPhase::Done {
            path: std::path::PathBuf::from("a.mp4")
        }));
        assert!(!recording_busy(&RecordPhase::Failed("x".to_string())));
        assert!(recording_busy(&RecordPhase::Countdown { remaining: 3 }));
        assert!(recording_busy(&RecordPhase::Starting));
        assert!(recording_busy(&RecordPhase::Recording));
        assert!(recording_busy(&RecordPhase::Paused));
        assert!(recording_busy(&RecordPhase::Finalizing));
    }
}
