//! The scrolling editor: a picture taller than the screen, drawn whole into
//! a page that scrolls inside the window, with the page map (the page drawn
//! small) beside it to see where the window is and to jump.

use std::hash::{Hash, Hasher};

use flashrail_core::markup::Annotation;

use super::event::{EdButton, EdDelta, EdEvent};
use super::geometry::{rect_contains, Rect4};
use super::wake::{waking_channel, Jobs};
use super::*;
use crate::ui::capture::page_map;

type Image = image::ImageBuffer<image::Rgba<u8>, Vec<u8>>;

/// Starts a `Thumb` job; a start that fails answers on the job's own
/// channel as a thumbnail that failed.
fn start_thumb_job(jobs: &dyn Jobs, img: Image, size: (u32, u32), answer: wake::WakingSender<Result<Image, String>>) {
    let failed = answer.clone();
    if let Err(why) = jobs.thumb(img, size, answer) {
        let _ = failed.send(Err(why));
    }
}

/// A fingerprint of the ink: how many, and where each one's bounds are.
/// It changes when one is added, moved, deleted or undone.
pub(super) fn ink_signature(ink: &[Annotation]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ink.len().hash(&mut h);
    for b in ink.iter().map(flashrail_core::markup::edit::bounds) {
        [b.x, b.y, b.w, b.h].map(f32::to_bits).hash(&mut h);
    }
    h.finish()
}

impl Overlay {
    /// A window point as a page point: down by the scroll in the scrolling
    /// editor, unchanged anywhere else.
    pub(super) fn page_point(&self, p: (i32, i32)) -> (i32, i32) {
        self.page.as_ref().map_or(p, |page| (p.0, p.1 + page.view.y))
    }

    /// Scroll the page to `y`. `true` when it moved.
    fn scroll_page_to(&mut self, y: i32) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        if !page.view.set_y(y) { return false; }
        // The pointer stayed; the page under it moved.
        self.pointer = self.page_point(self.pointer_win);
        self.repaint();
        true
    }

    /// Draw the map's page again once the ink changed (added, moved,
    /// deleted, undone), not while something is still being drawn.
    pub(super) fn refresh_map(&mut self) {
        if matches!(self.state, State::Inking | State::Moving | State::Typing) { return; }
        let sig = ink_signature(&self.ink);
        let Some(page) = self.page.as_mut() else { return };
        if sig == page.ink_sig { return; }
        page.ink_sig = sig;
        // The whole picture with its ink, uncropped.
        let Some(img) = self.picture.map(|base| self.inked(base)) else { return };
        let Some((map, _)) = self.map_rects() else { return };
        self.draw_thumb(img, map);
    }

    /// A `Thumb` job draws `img` small for the map column `map` (device
    /// pixels), at its device size; the map keeps the last one meanwhile.
    pub(super) fn draw_thumb(&mut self, img: Image, map: (i32, i32, i32, i32)) {
        let Some(jobs) = self.jobs.clone() else { return };
        let s = self.ui();
        let Some(page) = self.page.as_mut() else { return };
        let size = page_map::thumb_size(img.dimensions(), map, s);
        let (answer, rx) = waking_channel(jobs.waker());
        start_thumb_job(&*jobs, img, size, answer);
        page.thumb_rx = Some(rx);
    }

    /// A thumbnail that landed goes into the map. True when it did.
    pub(super) fn take_thumb(&mut self) -> bool {
        use std::sync::mpsc::TryRecvError;
        let Some(page) = self.page.as_mut() else { return false };
        let Some(rx) = page.thumb_rx.as_ref() else { return false };
        match rx.try_recv() {
            Ok(Ok(thumb)) => {
                page.thumb = thumb;
                page.thumb_rx = None;
                true
            }
            Ok(Err(why)) => {
                flashrail_core::detail!("the page map couldn't be drawn: {why}");
                page.thumb_rx = None;
                false
            }
            Err(TryRecvError::Disconnected) => {
                page.thumb_rx = None;
                false
            }
            Err(TryRecvError::Empty) => false,
        }
    }

    /// While ink, a move or a crop is dragged near the window's top or
    /// foot, scroll the page on and carry the drag along, as if the pointer
    /// had moved.
    pub(super) fn edge_scroll(&mut self) {
        let pushed = self.page.as_ref().map_or(0, |page| {
            let dragging = matches!(self.state, State::Inking | State::Moving) || self.crop_drag.is_some();
            if !dragging || page.dragging { 0 } else { page_map::edge_push(self.pointer_win.1, page.view.view_h) }
        });
        if pushed == 0 { self.edge_at = None; return; }
        // One step a frame while the drag is held there, whatever else
        // wakes the loop meanwhile.
        let now = std::time::Instant::now();
        if self.edge_at.is_some_and(|t| now < t + crate::ui::capture::schedule::FRAME_STEP) { return; }
        self.edge_at = Some(now);
        let view_y = self.page.as_ref().map_or(0, |p| p.view.y);
        if self.scroll_page_to(view_y + pushed) {
            let _ = self.pointer_moved(self.pointer_win);
        }
    }

    /// The map's column and the page's picture inside it, in window pixels,
    /// the column at the chrome's scale.
    pub(super) fn map_rects(&self) -> Option<(Rect4, Rect4)> {
        let page = self.page.as_ref()?;
        let s = self.ui();
        let column = page_map::map_rect(self.host.size.0 as i32, page.view.view_h, page.map_left, s);
        Some((column, page_map::thumb_rect(column, page.thumb.dimensions(), s)))
    }

    /// The scrolling editor's own input, ahead of everything else: the
    /// wheel scrolls the page, a press or drag on the map jumps there.
    /// `None` passes the event on.
    pub(super) fn page_map_event(&mut self, event: &EdEvent) -> Option<OverlayOutcome> {
        let view = self.page.as_ref()?.view;
        let (column, thumb) = self.map_rects()?;
        let (_, pic_y, _, pic_h) = self.picture?;
        let jump = |me: &mut Self| {
            let y = page_map::y_for_map_point(view, thumb, pic_y, pic_h, me.pointer_win.1);
            me.scroll_page_to(y);
        };
        let page = self.page.as_ref()?;
        let (dragging, hovered) = (page.dragging, page.hovered);
        // The map takes no press before its first thumbnail is shown.
        let shown = page.thumb.width() > 0;
        let column = if shown { column } else { (0, 0, 0, 0) };
        let on_map = rect_contains(column, self.pointer_win);
        match event {
            EdEvent::Wheel(delta) => {
                let dy = match delta {
                    EdDelta::Lines(lines) => (-lines * page_map::NOTCH_PX as f32).round() as i32,
                    EdDelta::Pixels(y) => -y.round() as i32,
                };
                self.scroll_page_to(view.y + dy);
            }
            EdEvent::CursorMoved(x, y) => {
                self.pointer_win = (*x, *y);
                if !dragging {
                    let over = rect_contains(column, self.pointer_win);
                    if over != hovered {
                        if let Some(page) = self.page.as_mut() { page.hovered = over; }
                        self.repaint();
                    }
                    return None;
                }
                jump(self);
            }
            EdEvent::Mouse { button: EdButton::Left, pressed: true } if on_map => {
                if let Some(page) = self.page.as_mut() { page.dragging = true; }
                jump(self);
            }
            EdEvent::Mouse { button: EdButton::Left, pressed: false } if dragging => {
                if let Some(page) = self.page.as_mut() { page.dragging = false; }
            }
            _ => return None,
        }
        Some(OverlayOutcome::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::markup::{Point2, Stroke};

    #[test]
    fn a_thumbnail_that_cannot_start_answers_its_own_failure() {
        let jobs = StubJobs::new(wake::Waker::none());
        jobs.refuse.set(true);
        let (answer, answers) = waking_channel(jobs.waker());
        start_thumb_job(&jobs, Image::new(2, 2), (1, 1), answer);
        assert!(matches!(answers.try_recv(), Ok(Err(_))));
    }

    #[test]
    fn the_signature_follows_the_ink_and_nothing_else() {
        let mut a = Annotation::rectangle(Stroke::default(), Point2::new(10.0, 10.0));
        a.extend(Point2::new(40.0, 30.0));
        let one = vec![a.clone()];
        assert_eq!(ink_signature(&one), ink_signature(&[a.clone()]), "the same ink, the same signature");
        assert_ne!(ink_signature(&one), ink_signature(&[]), "added or removed");
        let moved = vec![flashrail_core::markup::edit::translated(&a, 5.0, 0.0)];
        assert_ne!(ink_signature(&one), ink_signature(&moved), "moved");
    }
}
