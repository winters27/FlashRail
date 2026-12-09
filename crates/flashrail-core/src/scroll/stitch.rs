//! Scrolling capture's stitcher: frames of one area taken between scrolls,
//! joined into one tall picture.
//!
//! Each new frame is matched to the one before by its rows: a row is a
//! fingerprint of its pixels, the right edge left out (a scrollbar's thumb
//! moves as the page does). A band at the top or bottom that stays the same
//! in both frames (a sticky header, a footer, a toolbar) is not content: the
//! scroll is found in the rows between, as the offset where the most rows of
//! the new frame line up with rows of the last, and only the rows that are
//! new are added. The header is kept once, at the top, and the footer once,
//! at the bottom.
//!
//! The page can be scrolled either way. The stitcher keeps where each frame
//! sits on the page, so a frame that goes back over rows it already has adds
//! nothing, and one that goes past the top adds its new rows above.

use std::collections::VecDeque;

use image::RgbaImage;

/// The right edge left out of matching: wide enough for scrollbars and
/// gutters up to 200 % DPI.
pub const IGNORE_RIGHT: u32 = 40;

/// Maximum pixel count allowed in one stitched capture (32 megapixels).
pub const CAP_PIXELS: u64 = 32_000_000;

/// Maximum stitched height at unit width (`CAP_PIXELS` rows).
pub const MAX_HEIGHT: u32 = CAP_PIXELS as u32;

/// Horizontal buckets per row signature: enough resolution to tell text lines
/// apart while staying small (one `u64` bitmask per polarity) and tolerating
/// localized hover bars, floating pills, animated usernames and subpixel AA.
const BINS: usize = 64;

/// A compact, hover- and AA-tolerant fingerprint of one pixel row (excluding
/// the right scrollbar margin).
#[derive(Clone, Debug)]
struct RowSig {
    /// Exact FNV-1a hash over the row's kept pixels (fast path when unchanged).
    hash: u64,
    /// Bit `k` is set when bucket `k` has pixels noticeably brighter than `median`.
    hi_mask: u64,
    /// Bit `k` is set when bucket `k` has pixels noticeably darker than `median`.
    lo_mask: u64,
    /// Average luma (0..=255) in each horizontal bucket.
    luma: [u8; BINS],
    /// Median of `luma`: the row's dominant background luminance.
    median: u8,
    /// Average RGB across the row (distinguishes solid colored stripes).
    mean_rgb: [u8; 3],
    /// Every kept pixel in the row is within +/-2 of the first pixel.
    uniform: bool,
}

/// Diagnostic detail from the last `push` call, for the scroll trail log.
#[derive(Debug, Clone, Copy, Default)]
pub struct MatchInfo {
    pub top: u32,
    pub bottom: u32,
    pub score: f32,
}

/// What one new frame added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The view moved by this many rows; that many new rows were added.
    Moved(u32),
    /// The same picture as before: the end of the page, or it didn't scroll.
    Same,
    /// No offset lines the frames up: not a plain scroll (a page that
    /// redraws or animates). Nothing was added.
    NoMatch,
}

/// A stitch in progress.
///
/// Rows are placed on the page by where the first frame sat: its row 0 is
/// page row 0, and rows above it are negative.
pub struct Stitcher {
    width: u32,
    height: u32,
    /// The content known so far, top to bottom, without the header and
    /// footer bands. It starts as the whole first frame; the bands come off
    /// it as they are found.
    content: VecDeque<u8>,
    /// Each content row's signature, to find a frame anywhere in it.
    sigs: VecDeque<RowSig>,
    /// The last frame matched, its cached row signatures, and the page row of
    /// its row 0.
    last: RgbaImage,
    last_sigs: Vec<RowSig>,
    pos: i64,
    /// The frames that gave the content's first and last rows, with their
    /// page rows. The header comes from the top one, the footer from the
    /// bottom one, and the content always starts at the top one's band and
    /// ends at the bottom one's.
    top_frame: (RgbaImage, i64),
    bottom_frame: (RgbaImage, i64),
    /// The sticky bands found so far (rows), grown as frames show them.
    top: u32,
    bottom: u32,
    /// Which of the right edge's columns changed between matched rows: a
    /// scrollbar's thumb, cut off the finished picture.
    right_moves: [bool; IGNORE_RIGHT as usize],
    /// Diagnostic detail from the last `push`.
    last_info: MatchInfo,
}

impl Stitcher {
    pub fn new(first: RgbaImage) -> Stitcher {
        let (w, h) = first.dimensions();
        let first_sigs = row_sigs(&first);
        Stitcher {
            content: first.as_raw().iter().copied().collect(),
            sigs: first_sigs.iter().cloned().collect(),
            width: w,
            height: h,
            last: first.clone(),
            last_sigs: first_sigs,
            pos: 0,
            top_frame: (first.clone(), 0),
            bottom_frame: (first, 0),
            top: 0,
            bottom: 0,
            right_moves: [false; IGNORE_RIGHT as usize],
            last_info: MatchInfo::default(),
        }
    }

    fn row_bytes(&self) -> usize {
        4 * self.width as usize
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    /// How tall the stitched picture is now, header and footer included.
    pub fn height(&self) -> u32 {
        let row_bytes = self.row_bytes();
        if row_bytes == 0 {
            return self.height;
        }
        self.top + (self.content.len() / row_bytes) as u32 + self.bottom
    }

    /// Maximum row height permitted for frames of `width` pixels under [`CAP_PIXELS`].
    pub fn max_height_for_width(width: u32) -> u32 {
        if width == 0 {
            MAX_HEIGHT
        } else {
            (CAP_PIXELS / width as u64).min(u32::MAX as u64) as u32
        }
    }

    /// True once the stitched picture has reached or passed [`CAP_PIXELS`].
    pub fn at_pixel_cap(&self) -> bool {
        (self.height() as u64).saturating_mul(self.width as u64) >= CAP_PIXELS
    }

    /// Diagnostic detail from the most recent `push` (sticky bands and match score).
    pub fn last_info(&self) -> MatchInfo {
        self.last_info
    }

    /// Add the next frame (same size as the first), scrolled either way.
    pub fn push(&mut self, next: RgbaImage) -> Step {
        if self.at_pixel_cap() {
            self.last_info = MatchInfo {
                top: self.top,
                bottom: self.bottom,
                score: 1.0,
            };
            return Step::Same;
        }
        if self.width == 0 || self.height == 0 || next.dimensions() != (self.width, self.height) {
            self.last_info = MatchInfo {
                top: self.top,
                bottom: self.bottom,
                score: 0.0,
            };
            return Step::NoMatch;
        }
        let a = &self.last_sigs;
        let b = row_sigs(&next);
        if a.iter().zip(&b).all(|(x, y)| x.hash == y.hash) {
            self.last_info = MatchInfo {
                top: self.top,
                bottom: self.bottom,
                score: 1.0,
            };
            return Step::Same;
        }
        let h = self.height as usize;
        let base_top = self.top as usize;
        let base_bottom = self.bottom as usize;
        let base_band = base_top..h.saturating_sub(base_bottom);

        // First check whether the page stayed at the exact same scroll offset
        // (`dy == 0`, e.g. only a hover highlight, animated nameplate, cursor
        // blink or fading date pill changed in place).
        let still = score_zero(&a[base_band.clone()], &b[base_band.clone()]);

        // Candidate sticky bands: exact-matching prefix/suffix rows, capped at
        // h/3 and never below already-confirmed bands.
        let raw_top = a
            .iter()
            .zip(&b)
            .take_while(|(x, y)| x.hash == y.hash)
            .count()
            .min(h / 3)
            .max(base_top);
        let raw_bottom = a
            .iter()
            .rev()
            .zip(b.iter().rev())
            .take_while(|(x, y)| x.hash == y.hash)
            .count()
            .min(h / 3)
            .max(base_bottom);

        let try_band = |t: usize, bt: usize| -> Option<(i64, CandidateScore)> {
            let band = t..h.saturating_sub(bt);
            if band.len() < 8 {
                return None;
            }
            let down = best_offset(&a[band.clone()], &b[band.clone()]).map(|(d, s)| (d as i64, s));
            let up =
                best_offset(&b[band.clone()], &a[band.clone()]).map(|(d, s)| (-(d as i64), s));
            match (down, up) {
                (Some(d), Some(u)) => Some(if better_cand(d, u) { d } else { u }),
                (d, u) => d.or(u),
            }
        };

        let mut used_raw = true;
        let mut moved = try_band(raw_top, raw_bottom);
        if moved.is_none() && (raw_top != base_top || raw_bottom != base_bottom) {
            used_raw = false;
            moved = try_band(base_top, base_bottom);
        }

        // Compare `dy == 0` (in-place visual change) against the best non-zero
        // scroll candidate. If `dy == 0` is accepted and wins, the page did
        // not scroll: return `Step::Same` without growing sticky bands or
        // counting a miss.
        let still_accept = still.is_some_and(|s| {
            let runner = moved.map_or(0.0, |(_, m)| m.fine);
            s.fine >= 0.78 || (s.fine >= 0.62 && s.fine >= runner + 0.15)
        });
        if let Some(s0) = still.filter(|_| still_accept) {
            let still_wins = match moved {
                None => true,
                Some((off, sm)) => {
                    // Smaller move (`dy == 0`) wins ties and wins whenever its
                    // fine score is at least as good as the non-zero candidate.
                    let _ = off;
                    s0.fine + 1e-4 >= sm.fine
                }
            };
            if still_wins {
                self.last_info = MatchInfo {
                    top: self.top,
                    bottom: self.bottom,
                    score: s0.fine,
                };
                return Step::Same;
            }
        }

        // Resolve `(top, bottom, off, score)` from the neighbor match or, on a
        // flick back into known content, from `locate`.
        let (top, bottom, off, score) = match moved {
            Some((off, sm)) => {
                let (mut t, mut bt) = if used_raw {
                    (raw_top, raw_bottom)
                } else {
                    (base_top, base_bottom)
                };
                // Peel back uniform rows that also match the scrolled content:
                // blank chat background at the top or bottom is scrolling space,
                // not a sticky header or footer.
                peel_uniform_bands(a, &b, off, base_top, base_bottom, &mut t, &mut bt);
                (t, bt, off, sm.fine)
            }
            None => match self.locate(&b) {
                Some((0, sc)) => {
                    self.last_info = MatchInfo {
                        top: self.top,
                        bottom: self.bottom,
                        score: sc,
                    };
                    return Step::Same;
                }
                Some((off, sc)) => (base_top, base_bottom, off, sc),
                None => {
                    let best_seen = still.map_or(0.0, |s| s.fine);
                    self.last_info = MatchInfo {
                        top: self.top,
                        bottom: self.bottom,
                        score: best_seen,
                    };
                    return Step::NoMatch;
                }
            },
        };
        let band = top..h - bottom;
        // Rows newly found to be a band come off the content's ends: they
        // are the top frame's first rows and the bottom frame's last, and
        // that frame's band now gives them once.
        let row_bytes = self.row_bytes();
        let (newly_header, newly_footer) = (top - self.top as usize, bottom - self.bottom as usize);
        self.content
            .drain(..(newly_header * row_bytes).min(self.content.len()));
        self.content
            .truncate(self.content.len().saturating_sub(newly_footer * row_bytes));
        self.sigs.drain(..newly_header.min(self.sigs.len()));
        self.sigs
            .truncate(self.sigs.len().saturating_sub(newly_footer));
        self.top = top as u32;
        self.bottom = bottom as u32;
        // Rows that line up but differ at the right edge (while the pixel just
        // left of the scrollbar zone stayed the same): a moving scrollbar thumb.
        if self.width > IGNORE_RIGHT {
            let x0 = self.width - IGNORE_RIGHT;
            for y in band.clone().step_by(3) {
                let in_last = y as i64 + off;
                if in_last < band.start as i64 || in_last >= band.end as i64 {
                    continue;
                }
                // Skip rows whose background just left of the scrollbar zone
                // shifted (e.g. a hovered Discord message) so hover highlights
                // don't falsely trim the right edge.
                if x0 > 0
                    && pixel_diff(
                        next.get_pixel(x0 - 1, y as u32),
                        self.last.get_pixel(x0 - 1, in_last as u32),
                    ) > 2
                {
                    continue;
                }
                for c in 0..IGNORE_RIGHT {
                    if pixel_diff(
                        next.get_pixel(x0 + c, y as u32),
                        self.last.get_pixel(x0 + c, in_last as u32),
                    ) > 8
                    {
                        self.right_moves[c as usize] = true;
                    }
                }
            }
        }
        // The new frame's content band on the page, and what is known.
        let pos = self.pos + off;
        let (band_lo, band_hi) = (pos + top as i64, pos + band.end as i64);
        let known_lo = self.top_frame.1 + top as i64;
        let known_hi = self.bottom_frame.1 + band.end as i64;
        let row = |page: i64| (page - pos) as usize;
        let raw = next.as_raw();
        if band_hi > known_hi {
            let new = row(known_hi.max(band_lo))..row(band_hi);
            self.content
                .extend(&raw[new.start * row_bytes..new.end * row_bytes]);
            self.sigs.extend(b[new].iter().cloned());
            self.bottom_frame = (next.clone(), pos);
        }
        if band_lo < known_lo {
            let new = row(band_lo)..row(known_lo.min(band_hi));
            for &byte in raw[new.start * row_bytes..new.end * row_bytes].iter().rev() {
                self.content.push_front(byte);
            }
            for sig in b[new].iter().rev() {
                self.sigs.push_front(sig.clone());
            }
            self.top_frame = (next.clone(), pos);
        }
        self.pos = pos;
        self.last = next;
        self.last_sigs = b;
        self.last_info = MatchInfo {
            top: self.top,
            bottom: self.bottom,
            score,
        };
        Step::Moved(off.unsigned_abs() as u32)
    }

    /// Where a frame (`b`, its rows' signatures) sits in the known content, as
    /// its offset from the last frame. Uses the same 2-stage tolerant matching
    /// as [`best_offset`]; among places that agree as well, the one nearest the
    /// last frame wins.
    fn locate(&self, b: &[RowSig]) -> Option<(i64, f32)> {
        let band = self.top as usize..self.height as usize - self.bottom as usize;
        let (n, m) = (band.len() as i64, self.sigs.len() as i64);
        if n < 8 || m < 8 {
            return None;
        }
        let need = min_overlap(n as usize) as i64;
        let known_lo = self.top_frame.1 + self.top as i64;
        let here = self.pos + self.top as i64 - known_lo;
        let b_band = &b[band];
        let tell = telling_indices(b_band);
        if tell.len() < 3 {
            return None;
        }
        let coarse_tell = sample_indices(&tell, 96);

        // Stage 1: fast bitmask scan over all valid placements `q`.
        let mut top_cands: Vec<(i64, f32)> = Vec::with_capacity(12);
        let mut best_coarse = 0.0f32;
        for q in need - n..=m - need {
            let lo = (-q).max(0) as usize;
            let hi = n.min(m - q) as usize;
            let (mut agree, mut count) = (0usize, 0usize);
            for &i in &coarse_tell {
                if i < lo || i >= hi {
                    continue;
                }
                count += 1;
                if sig_fast_match(&self.sigs[(q + i as i64) as usize], &b_band[i]) {
                    agree += 1;
                }
            }
            if count < 3 {
                continue;
            }
            let sc = agree as f32 / count as f32;
            if sc > best_coarse {
                best_coarse = sc;
            }
            if sc >= 0.55 {
                push_top_k(&mut top_cands, (q, sc), 8, |a, b| {
                    (a - here).abs() < (b - here).abs()
                });
            }
        }
        if best_coarse < 0.55 || top_cands.is_empty() {
            return None;
        }

        // Add +/-1 neighbors of top candidates so Stage 2 locks onto the exact pixel.
        let mut check_q: Vec<i64> = Vec::with_capacity(top_cands.len() * 3);
        let (q_min, q_max) = (need - n, m - need);
        for &(q, _) in &top_cands {
            for dq in -1..=1 {
                let qn = q + dq;
                if qn >= q_min && qn <= q_max && !check_q.contains(&qn) {
                    check_q.push(qn);
                }
            }
        }

        // Stage 2: fine verification over up to 400 telling rows.
        let fine_tell = sample_indices(&tell, 400);
        let mut best: Option<(i64, CandidateScore)> = None;
        let mut scored: Vec<(i64, CandidateScore)> = Vec::with_capacity(check_q.len());
        for q in check_q {
            let lo = (-q).max(0) as usize;
            let hi = n.min(m - q) as usize;
            let Some(cs) = eval_fine_deque(&self.sigs, b_band, q, lo, hi, &fine_tell) else {
                continue;
            };
            scored.push((q, cs));
            let better = match best {
                None => true,
                Some((bq, bs)) => better_score(cs, bs, (q - here).abs() < (bq - here).abs()),
            };
            if better {
                best = Some((q, cs));
            }
        }
        let (best_q, best_s) = best?;
        if best_s.fine >= 0.78 {
            return Some((best_q - here, best_s.fine));
        }
        if best_s.fine < 0.62 {
            return None;
        }
        // In the moderate band (0.62..0.78), verify against the strongest
        // non-adjacent placement in the entire stitched history.
        let mut runner = scored
            .iter()
            .filter(|(q, _)| (*q - best_q).abs() > 4)
            .map(|(_, s)| s.fine)
            .fold(0.0f32, f32::max);
        let mut best_other_q: Option<(i64, f32)> = None;
        for q in q_min..=q_max {
            if (q - best_q).abs() <= 4 {
                continue;
            }
            let lo = (-q).max(0) as usize;
            let hi = n.min(m - q) as usize;
            let (mut agree, mut count) = (0usize, 0usize);
            for &i in &coarse_tell {
                if i < lo || i >= hi {
                    continue;
                }
                count += 1;
                if sig_fast_match(&self.sigs[(q + i as i64) as usize], &b_band[i]) {
                    agree += 1;
                }
            }
            if count < 3 {
                continue;
            }
            let sc = agree as f32 / count as f32;
            if best_other_q.is_none_or(|(_, rs)| sc > rs) {
                best_other_q = Some((q, sc));
            }
        }
        if let Some((rq, _)) = best_other_q {
            let lo = (-rq).max(0) as usize;
            let hi = n.min(m - rq) as usize;
            if let Some(rs) = eval_fine_deque(&self.sigs, b_band, rq, lo, hi, &fine_tell) {
                runner = runner.max(rs.fine);
            }
        }
        (best_s.fine >= runner + 0.15).then_some((best_q - here, best_s.fine))
    }

    /// The stitched picture: the header from the top frame, the content,
    /// then the footer from the bottom frame.
    pub fn finish(self) -> RgbaImage {
        let row_bytes = self.row_bytes();
        if row_bytes == 0 || self.height == 0 {
            return self.last;
        }
        let h = self.height as usize;
        let (head, foot) = (self.top as usize, self.bottom as usize);
        let mut out = Vec::with_capacity((head + foot) * row_bytes + self.content.len());
        out.extend_from_slice(&self.top_frame.0.as_raw()[..head * row_bytes]);
        let (front, back) = self.content.as_slices();
        out.extend_from_slice(front);
        out.extend_from_slice(back);
        out.extend_from_slice(&self.bottom_frame.0.as_raw()[(h - foot) * row_bytes..h * row_bytes]);
        let rows = (out.len() / row_bytes) as u32;
        let img = RgbaImage::from_raw(self.width, rows, out).expect("whole rows");
        // A scrollbar's thumb stitched down the edge is no part of the page.
        match self.right_moves.iter().position(|m| *m) {
            Some(c) => {
                image::imageops::crop_imm(&img, 0, 0, self.width - IGNORE_RIGHT + c as u32, rows)
                    .to_image()
            }
            None => img,
        }
    }
}

fn pixel_diff(a: &image::Rgba<u8>, b: &image::Rgba<u8>) -> u8 {
    a.0[0]
        .abs_diff(b.0[0])
        .max(a.0[1].abs_diff(b.0[1]))
        .max(a.0[2].abs_diff(b.0[2]))
}

/// Peel back uniform rows from `top` and `bottom` that are scrolling background
/// rather than a sticky header or footer: a uniform edge row is peeled if it
/// either matches the scrolled content at `off` OR has the same uniform color
/// as blank background rows inside the scrolling band itself (e.g. blank chat
/// gaps in Discord, even if a floating hover bar sat at `y + off`).
fn peel_uniform_bands(
    a: &[RowSig],
    b: &[RowSig],
    off: i64,
    min_top: usize,
    min_bottom: usize,
    top: &mut usize,
    bottom: &mut usize,
) {
    let h = a.len();
    let band_end = h.saturating_sub(*bottom);
    let has_same_bg_in_band = |row: &RowSig, start: usize, end: usize| -> bool {
        b[start..end]
            .iter()
            .any(|r| r.uniform && r.hash == row.hash)
    };
    if off > 0 {
        let d = off as usize;
        while *top > min_top {
            let y = *top - 1;
            let scrolled_match = y + d < h && sig_fine_match(&b[y], &a[y + d]).0;
            if b[y].uniform && (scrolled_match || has_same_bg_in_band(&b[y], *top, band_end)) {
                *top -= 1;
            } else {
                break;
            }
        }
        while *bottom > min_bottom {
            let y = h - *bottom;
            let scrolled_match = y >= d && sig_fine_match(&a[y], &b[y - d]).0;
            if a[y].uniform && (scrolled_match || has_same_bg_in_band(&a[y], *top, y)) {
                *bottom -= 1;
            } else {
                break;
            }
        }
    } else if off < 0 {
        let d = (-off) as usize;
        while *top > min_top {
            let y = *top - 1;
            let scrolled_match = y + d < h && sig_fine_match(&a[y], &b[y + d]).0;
            if a[y].uniform && (scrolled_match || has_same_bg_in_band(&a[y], *top, band_end)) {
                *top -= 1;
            } else {
                break;
            }
        }
        while *bottom > min_bottom {
            let y = h - *bottom;
            let scrolled_match = y >= d && sig_fine_match(&b[y], &a[y - d]).0;
            if b[y].uniform && (scrolled_match || has_same_bg_in_band(&b[y], *top, y)) {
                *bottom -= 1;
            } else {
                break;
            }
        }
    }
}

/// Each row's signature, the right scrollbar margin left out.
fn row_sigs(img: &RgbaImage) -> Vec<RowSig> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let keep = w.saturating_sub(IGNORE_RIGHT).max(1) as usize;
    let raw = img.as_raw();
    let stride = w as usize * 4;
    (0..h as usize)
        .map(|y| {
            let row = &raw[y * stride..y * stride + keep * 4];
            let p0 = [row[0], row[1], row[2]];
            let mut uniform = true;
            let mut hash = 0xcbf2_9ce4_8422_2325u64;
            let (mut sum_r, mut sum_g, mut sum_b) = (0u64, 0u64, 0u64);
            let mut bin_sum = [0u32; BINS];
            let mut bin_cnt = [0u32; BINS];
            let mut bin_min = [255u8; BINS];
            let mut bin_max = [0u8; BINS];

            for (x, px) in row.as_chunks::<4>().0.iter().enumerate() {
                let (r, g, b) = (px[0], px[1], px[2]);
                let word = u32::from_le_bytes([r, g, b, px[3]]) as u64;
                hash = (hash ^ word).wrapping_mul(0x100_0000_01b3);
                if uniform
                    && (r.abs_diff(p0[0]) > 2 || g.abs_diff(p0[1]) > 2 || b.abs_diff(p0[2]) > 2)
                {
                    uniform = false;
                }
                sum_r += r as u64;
                sum_g += g as u64;
                sum_b += b as u64;
                let luma = ((r as u32 * 77 + g as u32 * 150 + b as u32 * 29) >> 8) as u8;
                let k = (x * BINS) / keep;
                bin_sum[k] += luma as u32;
                bin_cnt[k] += 1;
                if luma < bin_min[k] {
                    bin_min[k] = luma;
                }
                if luma > bin_max[k] {
                    bin_max[k] = luma;
                }
            }

            let mut luma = [0u8; BINS];
            if keep < BINS {
                // Very narrow captures (< 64 px): sample nearest pixel per bucket.
                for k in 0..BINS {
                    let x = (k * keep) / BINS;
                    let px = &row[x * 4..x * 4 + 3];
                    let l = ((px[0] as u32 * 77 + px[1] as u32 * 150 + px[2] as u32 * 29) >> 8)
                        as u8;
                    luma[k] = l;
                    bin_min[k] = l;
                    bin_max[k] = l;
                }
            } else {
                for k in 0..BINS {
                    luma[k] = bin_sum[k].checked_div(bin_cnt[k]).unwrap_or(0) as u8;
                }
            }
            let mut sorted = luma;
            sorted.sort_unstable();
            let median = sorted[BINS / 2];

            let mut hi_mask = 0u64;
            let mut lo_mask = 0u64;
            for k in 0..BINS {
                if bin_max[k] > median.saturating_add(12) {
                    hi_mask |= 1u64 << k;
                }
                if bin_min[k].saturating_add(12) < median {
                    lo_mask |= 1u64 << k;
                }
            }
            let n = keep as u64;
            RowSig {
                hash,
                hi_mask,
                lo_mask,
                luma,
                median,
                mean_rgb: [(sum_r / n) as u8, (sum_g / n) as u8, (sum_b / n) as u8],
                uniform,
            }
        })
        .collect()
}

/// Fast Stage-1 row comparison: exact hash fast path, then median/RGB guard
/// and 64-bit polarity-mask POPCNT (hover- and subpixel-AA-tolerant).
#[inline]
fn sig_fast_match(a: &RowSig, b: &RowSig) -> bool {
    if a.hash == b.hash {
        return true;
    }
    let dr = a.mean_rgb[0].abs_diff(b.mean_rgb[0]);
    let dg = a.mean_rgb[1].abs_diff(b.mean_rgb[1]);
    let db = a.mean_rgb[2].abs_diff(b.mean_rgb[2]);
    let rgb_diff = dr.max(dg).max(db);
    if rgb_diff > 28 || a.median.abs_diff(b.median) > 20 {
        return false;
    }
    let active = (a.hi_mask | a.lo_mask) | (b.hi_mask | b.lo_mask);
    if active == 0 {
        return rgb_diff <= 12;
    }
    let diff = (a.hi_mask ^ b.hi_mask) | (a.lo_mask ^ b.lo_mask);
    let mismatch = (diff & active).count_ones();
    let total = active.count_ones();
    mismatch <= 12 && mismatch * 4 <= total
}

/// Fine Stage-2 row comparison: contrast-normalized 64-bucket luma check.
/// Returns `(matched, mean_bucket_err)` for tie-breaking exact pixel alignment.
#[inline]
fn sig_fine_match(a: &RowSig, b: &RowSig) -> (bool, u32) {
    if a.hash == b.hash {
        return (true, 0);
    }
    let dr = a.mean_rgb[0].abs_diff(b.mean_rgb[0]);
    let dg = a.mean_rgb[1].abs_diff(b.mean_rgb[1]);
    let db = a.mean_rgb[2].abs_diff(b.mean_rgb[2]);
    let rgb_diff = dr.max(dg).max(db);
    if rgb_diff > 28 || a.median.abs_diff(b.median) > 20 {
        return (false, 255);
    }
    let a_med = a.median as i16;
    let b_med = b.median as i16;
    let active_bits = (a.hi_mask | a.lo_mask) | (b.hi_mask | b.lo_mask);
    let (mut all_agree, mut active_agree, mut active_total) = (0u32, 0u32, 0u32);
    let mut err_sum = 0u32;
    for k in 0..BINS {
        let ca = a.luma[k] as i16 - a_med;
        let cb = b.luma[k] as i16 - b_med;
        let d = u32::from((ca - cb).unsigned_abs());
        err_sum += d;
        let agree = d <= 10;
        if agree {
            all_agree += 1;
        }
        let is_active = ca.abs() > 3 || cb.abs() > 3 || ((active_bits >> k) & 1) != 0;
        if is_active {
            active_total += 1;
            if agree {
                active_agree += 1;
            }
        }
    }
    let mean_err = err_sum / BINS as u32;
    if active_total == 0 {
        (rgb_diff <= 12, mean_err + rgb_diff as u32)
    } else {
        (all_agree >= 52 && active_agree * 4 >= active_total * 3, mean_err)
    }
}

/// How many rows of a band of `n` two frames must share to be lined up: a
/// fifth, so a quick scroll (Notepad jumps lines at a time, with no smooth
/// scrolling) still overlaps.
fn min_overlap(n: usize) -> usize {
    (n / 5).max(4)
}

#[derive(Clone, Copy, Debug)]
struct CandidateScore {
    fine: f32,
    exact: f32,
    mean_err: f32,
}

fn better_score(a: CandidateScore, b: CandidateScore, a_prefer: bool) -> bool {
    if (a.fine - b.fine).abs() > 1e-4 {
        return a.fine > b.fine;
    }
    if (a.mean_err - b.mean_err).abs() > 0.25 {
        return a.mean_err < b.mean_err;
    }
    if (a.exact - b.exact).abs() > 1e-4 {
        return a.exact > b.exact;
    }
    a_prefer
}

fn better_cand(a: (i64, CandidateScore), b: (i64, CandidateScore)) -> bool {
    better_score(a.1, b.1, a.0.abs() <= b.0.abs())
}

/// Indices of informative rows in `b`: prefer non-uniform distinct rows; fall
/// back to color transitions when a page is mostly solid stripes.
fn telling_indices(b: &[RowSig]) -> Vec<usize> {
    let mut non_uniform = Vec::new();
    for y in 0..b.len() {
        if !b[y].uniform && (y == 0 || b[y].hash != b[y - 1].hash) {
            non_uniform.push(y);
        }
    }
    if non_uniform.len() >= 6 {
        return non_uniform;
    }
    (0..b.len())
        .filter(|&y| y == 0 || b[y].hash != b[y - 1].hash)
        .collect()
}

/// Downsample `indices` evenly to at most `cap` entries (keeps all when small).
fn sample_indices(indices: &[usize], cap: usize) -> Vec<usize> {
    if indices.len() <= cap {
        return indices.to_vec();
    }
    (0..cap).map(|i| indices[i * indices.len() / cap]).collect()
}

fn push_top_k<K: Copy + PartialEq>(
    list: &mut Vec<(K, f32)>,
    cand: (K, f32),
    k: usize,
    prefer_key: impl Fn(K, K) -> bool,
) {
    if let Some(pos) = list.iter().position(|(x, _)| *x == cand.0) {
        if cand.1 > list[pos].1 {
            list[pos].1 = cand.1;
        }
        return;
    }
    if list.len() < k {
        list.push(cand);
    } else if let Some((min_i, _)) = list.iter().enumerate().min_by(|(_, a), (_, b)| {
        a.1.total_cmp(&b.1).then_with(|| {
            if prefer_key(a.0, b.0) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }
        })
    }) {
        let cur = list[min_i];
        if cand.1 > cur.1 + 1e-6 || ((cand.1 - cur.1).abs() <= 1e-6 && prefer_key(cand.0, cur.0)) {
            list[min_i] = cand;
        }
    }
}

fn eval_fine_slice(
    a: &[RowSig],
    b: &[RowSig],
    dy: usize,
    fine_tell: &[usize],
) -> Option<CandidateScore> {
    let overlap = b.len() - dy;
    let (mut agree, mut exact, mut count, mut err_sum) = (0usize, 0usize, 0usize, 0u64);
    for &y in fine_tell {
        if y >= overlap {
            break;
        }
        count += 1;
        let (ok, err) = sig_fine_match(&a[y + dy], &b[y]);
        if ok {
            agree += 1;
        }
        if a[y + dy].hash == b[y].hash {
            exact += 1;
        }
        err_sum += err as u64;
    }
    if count < 3 {
        return None;
    }
    Some(CandidateScore {
        fine: agree as f32 / count as f32,
        exact: exact as f32 / count as f32,
        mean_err: err_sum as f32 / count as f32,
    })
}

fn eval_fine_deque(
    a: &VecDeque<RowSig>,
    b: &[RowSig],
    q: i64,
    lo: usize,
    hi: usize,
    fine_tell: &[usize],
) -> Option<CandidateScore> {
    let (mut agree, mut exact, mut count, mut err_sum) = (0usize, 0usize, 0usize, 0u64);
    for &i in fine_tell {
        if i < lo || i >= hi {
            continue;
        }
        count += 1;
        let a_row = &a[(q + i as i64) as usize];
        let (ok, err) = sig_fine_match(a_row, &b[i]);
        if ok {
            agree += 1;
        }
        if a_row.hash == b[i].hash {
            exact += 1;
        }
        err_sum += err as u64;
    }
    if count < 3 {
        return None;
    }
    Some(CandidateScore {
        fine: agree as f32 / count as f32,
        exact: exact as f32 / count as f32,
        mean_err: err_sum as f32 / count as f32,
    })
}

/// Score `dy == 0` (the page stayed in place, only localized pixels changed).
fn score_zero(a: &[RowSig], b: &[RowSig]) -> Option<CandidateScore> {
    if a.len() < 8 {
        return None;
    }
    let tell = telling_indices(b);
    if tell.len() < 3 {
        return None;
    }
    let fine_tell = sample_indices(&tell, 400);
    eval_fine_slice(a, b, 0, &fine_tell)
}

/// How far `b` scrolled past `a` (rows of the same band): 2-stage search
/// (fast bitmask coarse scan over all valid offsets, then fine 64-bucket
/// verification on top candidates and their +/-1 neighbors). Accepts a strong
/// match (`fine >= 0.78`) or a clear isolated peak (`fine >= 0.62` and at
/// least `0.15` above the best non-adjacent offset).
fn best_offset(a: &[RowSig], b: &[RowSig]) -> Option<(usize, CandidateScore)> {
    let n = a.len();
    if n < 8 {
        return None;
    }
    let tell = telling_indices(b);
    if tell.len() < 3 {
        return None;
    }
    let coarse_tell = sample_indices(&tell, 128);
    let max_dy = n - min_overlap(n);

    // Stage 1: fast coarse scan.
    let mut top_cands: Vec<(usize, f32)> = Vec::with_capacity(12);
    let mut best_coarse = 0.0f32;
    let mut best_coarse_dy = 0usize;
    for dy in 1..=max_dy {
        let overlap = n - dy;
        let (mut agree, mut count) = (0usize, 0usize);
        for &y in &coarse_tell {
            if y >= overlap {
                break;
            }
            count += 1;
            if sig_fast_match(&a[y + dy], &b[y]) {
                agree += 1;
            }
        }
        if count < 3 {
            continue;
        }
        let sc = agree as f32 / count as f32;
        if sc > best_coarse {
            best_coarse = sc;
            best_coarse_dy = dy;
        }
        if sc >= 0.55 {
            push_top_k(&mut top_cands, (dy, sc), 8, |x, y| x < y);
        }
    }
    if best_coarse < 0.55 || top_cands.is_empty() {
        return None;
    }

    // Ensure at least one strong non-adjacent offset is evaluated in Stage 2
    // so the peak-margin check has a real runner-up score.
    let mut runner_coarse: Option<(usize, f32)> = None;
    for dy in 1..=max_dy {
        if dy.abs_diff(best_coarse_dy) <= 4 {
            continue;
        }
        let overlap = n - dy;
        let (mut agree, mut count) = (0usize, 0usize);
        for &y in &coarse_tell {
            if y >= overlap {
                break;
            }
            count += 1;
            if sig_fast_match(&a[y + dy], &b[y]) {
                agree += 1;
            }
        }
        if count < 3 {
            continue;
        }
        let sc = agree as f32 / count as f32;
        if runner_coarse.is_none_or(|(_, rs)| sc > rs) {
            runner_coarse = Some((dy, sc));
        }
    }

    let mut check_dy: Vec<usize> = Vec::with_capacity(top_cands.len() * 3 + 2);
    for &(dy, _) in &top_cands {
        for d in [dy.saturating_sub(1), dy, dy + 1] {
            if d >= 1 && d <= max_dy && !check_dy.contains(&d) {
                check_dy.push(d);
            }
        }
    }
    if let Some((rdy, _)) = runner_coarse {
        if !check_dy.contains(&rdy) {
            check_dy.push(rdy);
        }
    }

    // Stage 2: fine verification.
    let fine_tell = sample_indices(&tell, 400);
    let mut best: Option<(usize, CandidateScore)> = None;
    let mut scored: Vec<(usize, CandidateScore)> = Vec::with_capacity(check_dy.len());
    for dy in check_dy {
        let Some(cs) = eval_fine_slice(a, b, dy, &fine_tell) else {
            continue;
        };
        scored.push((dy, cs));
        let better = match best {
            None => true,
            Some((bdy, bs)) => better_score(cs, bs, dy < bdy),
        };
        if better {
            best = Some((dy, cs));
        }
    }
    let (best_dy, best_s) = best?;
    let runner = scored
        .iter()
        .filter(|(dy, _)| dy.abs_diff(best_dy) > 4)
        .map(|(_, s)| s.fine)
        .fold(0.0f32, f32::max);
    if best_s.fine >= 0.78 || (best_s.fine >= 0.62 && best_s.fine >= runner + 0.15) {
        Some((best_dy, best_s))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tall "page": rows of varied stripes, so every row is distinct (no
    /// repeat a long scroll could line up with).
    fn page(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            // Non-linear mix of `y` so no two rows repeat (a plain linear
            // multiplier has near-periods like Δy = 366 within +/-1/255).
            let mut r = y.wrapping_mul(0x9E37_79B9);
            r ^= r >> 16;
            r = r.wrapping_mul(0x85EB_CA6B);
            r ^= r >> 13;
            let v = (r.wrapping_add((x / 7).wrapping_mul(0x045D_9F3B)) >> 24) as u8;
            image::Rgba([v, v.wrapping_mul(3), 255 - v, 255])
        })
    }

    /// The view of `page` scrolled to `top`, `h` tall, with a fixed header
    /// and footer of `band` rows, and a scrollbar column that changes.
    fn view(page: &RgbaImage, top: u32, h: u32, band: u32) -> RgbaImage {
        let w = page.width();
        RgbaImage::from_fn(w, h, |x, y| {
            if x >= w - 10 {
                return image::Rgba([top as u8, 0, 0, 255]);
            }
            if y < band {
                return image::Rgba([20, 20, 20, 255]);
            }
            if y >= h - band {
                return image::Rgba([60, 60, 60, 255]);
            }
            *page.get_pixel(x, top + y - band)
        })
    }

    #[test]
    fn a_scrolled_page_stitches_back_into_the_page_with_one_header_and_footer() {
        let p = page(120, 600);
        let (h, band) = (200, 20);
        let mut s = Stitcher::new(view(&p, 0, h, band));
        let content = h - 2 * band;
        let mut top = 0;
        // Each step at most two thirds of the view (the engine scrolls less
        // than that), the last a short one at the end of the page.
        for step in [70, 70, 100, 90, 100, 100] {
            let next = (top + step).min(p.height() - content);
            let moved = next - top;
            top = next;
            assert_eq!(s.push(view(&p, top, h, band)), Step::Moved(moved), "at {top}");
        }
        assert_eq!(s.push(view(&p, top, h, band)), Step::Same, "the end");
        let out = s.finish();
        assert_eq!(
            out.height(),
            band + (top + content) + band,
            "header, all the content seen, footer"
        );
        assert_eq!(
            out.width(),
            p.width() - 10,
            "the moving scrollbar column is cut off"
        );
        // The content matches the page, row for row (the scrollbar aside).
        for y in 0..top + content {
            for x in [0, 50, 100] {
                assert_eq!(out.get_pixel(x, band + y), p.get_pixel(x, y), "row {y}");
            }
        }
        assert_eq!(out.get_pixel(5, 0)[0], 20, "header on top");
        assert_eq!(
            out.get_pixel(5, out.height() - 1)[0],
            60,
            "footer at the bottom"
        );
    }

    /// Spike: scroll the window under `FF_SCROLL_RECT` ("x,y,w,h", desktop
    /// pixels) one wheel notch at a time, stitching what shows, and save the
    /// result to `FF_SCROLL_OUT`. Prints each step.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn spike_scroll_a_real_window() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
        };
        use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
        let r: Vec<i32> = std::env::var("FF_SCROLL_RECT")
            .unwrap()
            .split(',')
            .map(|v| v.trim().parse().unwrap())
            .collect();
        let out = std::env::var("FF_SCROLL_OUT").unwrap();
        let allowed = crate::privacy::allowed_regardless();
        let reader =
            crate::capture::AreaReader::open(&allowed, (r[0], r[1], r[2] as u32, r[3] as u32))
                .unwrap();
        let grab = || -> RgbaImage {
            let mut raw = Vec::new();
            reader.grab_into(&mut raw).unwrap();
            RgbaImage::from_raw(r[2] as u32, r[3] as u32, raw).unwrap()
        };
        let settled = |prev: &RgbaImage| {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(600);
            let mut last = grab();
            let mut moved = last != *prev;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(35));
                let now = grab();
                if now == last && (moved || std::time::Instant::now() >= until) {
                    return now;
                }
                if now != *prev {
                    moved = true;
                }
                last = now;
                if std::time::Instant::now() >= until {
                    return last;
                }
            }
        };
        let wheel = |delta: i32| unsafe {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: delta as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        };
        unsafe {
            let _ = SetCursorPos(r[0] + r[2] - 40, r[1] + r[3] / 2);
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        let t0 = std::time::Instant::now();
        let mut prev = grab();
        let mut s = Stitcher::new(prev.clone());
        let (mut same, mut notches, mut per_notch) = (0, 1, 0u32);
        for i in 0..80 {
            for _ in 0..notches {
                wheel(-120);
            }
            let next = settled(&prev);
            let step = s.push(next.clone());
            prev = next;
            println!(
                "step {i}: {notches} notch(es) {step:?} (height {})",
                s.height()
            );
            if step == Step::Same {
                let (vx, vy, vw, vh) = crate::capture::virtual_screen();
                let shot = crate::capture::region(&allowed, vx, vy, vw, vh).unwrap();
                let mut rgba = shot.pixels;
                for px in rgba.chunks_exact_mut(4) {
                    px.swap(0, 2);
                    px[3] = 255;
                }
                let desktop =
                    RgbaImage::from_raw(shot.width as u32, shot.height as u32, rgba).unwrap();
                let (cx, cy) = ((r[0] - vx).max(0) as u32, (r[1] - vy).max(0) as u32);
                let full =
                    image::imageops::crop_imm(&desktop, cx, cy, r[2] as u32, r[3] as u32).to_image();
                println!(
                    "  area grab == whole-screen grab: {}, == previous: {}",
                    full == prev,
                    full == grab()
                );
            }
            match step {
                Step::Same => {
                    same += 1;
                    if same >= 2 {
                        break;
                    }
                }
                Step::Moved(d) => {
                    same = 0;
                    if per_notch == 0 {
                        per_notch = (d / notches as u32).max(1);
                    }
                    if std::env::var("FF_SCROLL_FIXED").is_err() {
                        notches = ((r[3] as u32 / 2) / per_notch).max(1) as i32;
                    }
                }
                Step::NoMatch => {
                    same = 0;
                    notches = 1;
                }
            }
        }
        let img = s.finish();
        println!(
            "done in {:.1}s: {}x{}",
            t0.elapsed().as_secs_f32(),
            img.width(),
            img.height()
        );
        img.save(&out).unwrap();
    }

    #[test]
    fn a_page_that_redraws_is_not_stitched() {
        let mut s = Stitcher::new(page(100, 120));
        let other = RgbaImage::from_fn(100, 120, |x, y| {
            image::Rgba([(x * y % 256) as u8, 9, 9, 255])
        });
        assert_eq!(s.push(other), Step::NoMatch);
        assert_eq!(s.finish().height(), 120, "nothing added");
    }

    /// The content rows of a stitched picture match the page from `from`.
    fn assert_is_page(out: &RgbaImage, p: &RgbaImage, band: u32, from: u32, rows: u32) {
        assert_eq!(
            out.height(),
            band + rows + band,
            "header, {rows} rows of content, footer"
        );
        for y in 0..rows {
            for x in [0, 50, 100] {
                assert_eq!(
                    out.get_pixel(x, band + y),
                    p.get_pixel(x, from + y),
                    "row {y}"
                );
            }
        }
        assert_eq!(out.get_pixel(5, 0)[0], 20, "header on top");
        assert_eq!(
            out.get_pixel(5, out.height() - 1)[0],
            60,
            "footer at the bottom"
        );
    }

    #[test]
    fn a_page_started_in_the_middle_stitches_down_then_back_up_past_where_it_began() {
        let p = page(120, 900);
        let (h, band) = (200, 20);
        let content = h - 2 * band;
        let end = p.height() - content;
        let mut top = 400;
        let mut s = Stitcher::new(view(&p, top, h, band));
        // Down to the end.
        while top < end {
            let next = (top + 60).min(end);
            assert_eq!(s.push(view(&p, next, h, band)), Step::Moved(next - top));
            top = next;
        }
        let tall = s.height();
        // Back up over what it has (nothing added), then on to the top.
        while top > 0 {
            let next = top.saturating_sub(70);
            assert_eq!(
                s.push(view(&p, next, h, band)),
                Step::Moved(top - next),
                "up to {next}"
            );
            if next >= 400 {
                assert_eq!(s.height(), tall, "rows it already had add nothing");
            }
            top = next;
        }
        assert_eq!(s.push(view(&p, 0, h, band)), Step::Same, "the top");
        let out = s.finish();
        assert_is_page(&out, &p, band, 0, p.height());
        assert_eq!(
            out.width(),
            p.width() - 10,
            "the moving scrollbar column is cut off"
        );
    }

    #[test]
    fn a_flick_too_far_is_skipped_and_scrolling_back_goes_on_from_where_it_was() {
        let p = page(120, 900);
        let (h, band) = (200, 20);
        let mut s = Stitcher::new(view(&p, 0, h, band));
        assert_eq!(s.push(view(&p, 80, h, band)), Step::Moved(80));
        // Flicked past: nothing of it overlaps the last frame.
        assert_eq!(s.push(view(&p, 500, h, band)), Step::NoMatch);
        // Scrolled back near where it was, it goes on from there.
        assert_eq!(s.push(view(&p, 140, h, band)), Step::Moved(60));
        assert_is_page(&s.finish(), &p, band, 0, 140 + h - 2 * band);
    }

    #[test]
    fn after_a_flick_scrolling_back_anywhere_it_has_picks_up_again() {
        let p = page(120, 900);
        let (h, band) = (200, 20);
        let mut s = Stitcher::new(view(&p, 0, h, band));
        assert_eq!(s.push(view(&p, 80, h, band)), Step::Moved(80));
        assert_eq!(s.push(view(&p, 160, h, band)), Step::Moved(80));
        assert_eq!(s.push(view(&p, 600, h, band)), Step::NoMatch, "flicked past");
        // Back near the top: it no longer overlaps the last frame enough,
        // but it is in what was stitched.
        assert_eq!(s.push(view(&p, 20, h, band)), Step::Moved(140));
        let tall = s.height();
        assert_eq!(s.push(view(&p, 100, h, band)), Step::Moved(80));
        assert_eq!(s.height(), tall, "rows it had add nothing");
        assert_eq!(s.push(view(&p, 210, h, band)), Step::Moved(110));
        assert_is_page(&s.finish(), &p, band, 0, 210 + h - 2 * band);
    }

    #[test]
    fn a_page_started_at_its_end_stitches_upward() {
        // A chat: it opens at its last message.
        let p = page(120, 700);
        let (h, band) = (200, 20);
        let content = h - 2 * band;
        let mut top = p.height() - content;
        let mut s = Stitcher::new(view(&p, top, h, band));
        assert_eq!(s.push(view(&p, top, h, band)), Step::Same, "nothing below");
        while top > 100 {
            let next = top - 90;
            assert_eq!(s.push(view(&p, next, h, band)), Step::Moved(90));
            top = next;
        }
        // Stopped partway (Esc): from there to the end.
        assert_is_page(&s.finish(), &p, band, top, p.height() - top);
    }

    /// A synthetic Discord-like chat page: `#313338` background, message groups
    /// with avatars, username headers (every other one an animated nameplate),
    /// varied message text lines, and tall blank gaps between messages.
    fn discord_chat(w: u32, h: u32) -> RgbaImage {
        let bg = image::Rgba([0x31, 0x33, 0x38, 255]);
        let mut img = RgbaImage::from_pixel(w, h, bg);
        let mut y = 20u32;
        let mut msg = 0u32;
        while y + 110 < h {
            // Avatar circle (left margin).
            for dy in 0..36 {
                for dx in 0..36 {
                    let shade = ((msg * 37 + dx * 5 + dy * 3) % 160 + 60) as u8;
                    img.put_pixel(
                        16 + dx,
                        y + dy,
                        image::Rgba([shade, shade.wrapping_add(20), 180, 255]),
                    );
                }
            }
            // Username header row (y..y+18).
            let name_w = 90 + (msg % 3) * 24;
            for dy in 2..16 {
                for dx in 0..name_w {
                    if (dx / 6 + dy / 4 + msg).is_multiple_of(2) {
                        img.put_pixel(64 + dx, y + dy, image::Rgba([230, 232, 236, 255]));
                    }
                }
            }
            // Message body: 2-4 varied text lines.
            let lines = 2 + (msg % 3);
            for line in 0..lines {
                let ly = y + 24 + line * 22;
                let seed = msg.wrapping_mul(31).wrapping_add(line * 17 + 7);
                let words = 3 + (seed % 7);
                let mut x = 64u32;
                for word in 0..words {
                    let ww = 28 + ((seed + word * 13) % 52);
                    if x + ww + 50 >= w {
                        break;
                    }
                    for dy in 0..12 {
                        for dx in 0..ww {
                            if !(dx + dy + word + seed).is_multiple_of(3) {
                                img.put_pixel(x + dx, ly + dy, image::Rgba([219, 222, 225, 255]));
                            }
                        }
                    }
                    x += ww + 12;
                }
            }
            // Include one tall blank gap around msg 3 to test sticky-band peeling.
            y += 24 + lines * 22 + if msg == 3 { 260 } else { 26 };
            msg += 1;
        }
        img
    }

    /// Crop a viewport from `chat`, optionally applying:
    /// - a Discord hover highlight (`#313338` -> `#2e3035` + floating right action bar)
    /// - animated shimmering nameplates on every even message header
    /// - +/-2 subpixel AA jitter on text pixels
    /// - a moving 34px HiDPI scrollbar on the right edge
    fn discord_view(
        chat: &RgbaImage,
        top: u32,
        h: u32,
        hover_rows: Option<(u32, u32)>,
        shimmer_phase: u32,
        aa_jitter: i16,
        scrollbar: bool,
    ) -> RgbaImage {
        let w = chat.width();
        let mut frame = image::imageops::crop_imm(chat, 0, top, w, h).to_image();
        // Hover highlight + floating action bar on the right.
        if let Some((hy0, hy1)) = hover_rows {
            for y in hy0..hy1.min(h) {
                for x in 0..w {
                    let p = frame.get_pixel_mut(x, y);
                    if p.0[0] == 0x31 && p.0[1] == 0x33 && p.0[2] == 0x38 {
                        *p = image::Rgba([0x2e, 0x30, 0x35, 255]);
                    }
                }
                // Floating 36px-tall action bar on the right of the hovered message.
                if y >= hy0 && y < (hy0 + 36).min(h) && w > 180 {
                    for x in w - 160..w - 44 {
                        frame.put_pixel(x, y, image::Rgba([0x23, 0x24, 0x28, 255]));
                    }
                }
            }
        }
        // Shimmering animated gradient across the username area (x=64..170) on
        // every visible header band (rows with bright pixels in x=64..150).
        if shimmer_phase > 0 {
            for y in 0..h {
                let mut is_name = false;
                for x in 64..150.min(w) {
                    let p = frame.get_pixel(x, y).0;
                    if p[0] > 225 && p[1] > 225 {
                        is_name = true;
                        break;
                    }
                }
                if is_name {
                    let band_x = 64 + ((shimmer_phase * 23) % 80);
                    for x in band_x..(band_x + 36).min(w) {
                        let p = frame.get_pixel_mut(x, y);
                        if p.0[0] > 100 {
                            *p = image::Rgba([140, 210, 255, 255]);
                        }
                    }
                }
            }
        }
        // Subtle 150% DPI subpixel AA jitter on non-background pixels.
        if aa_jitter != 0 {
            for y in 0..h {
                for x in 0..w {
                    let p = frame.get_pixel_mut(x, y);
                    if p.0[0] > 80 {
                        p.0[0] = (p.0[0] as i16 + aa_jitter).clamp(0, 255) as u8;
                        p.0[1] = (p.0[1] as i16 - aa_jitter).clamp(0, 255) as u8;
                    }
                }
            }
        }
        // 34px-wide HiDPI scrollbar on the far right (wider than the old 24px margin).
        if scrollbar && w > 34 {
            let thumb_y = (top * (h - 80)) / (chat.height() - h).max(1);
            for y in 0..h {
                let c = if y >= thumb_y && y < thumb_y + 80 {
                    image::Rgba([0x1a, 0x1b, 0x1e, 255])
                } else {
                    image::Rgba([0x2b, 0x2d, 0x31, 255])
                };
                for x in w - 34..w {
                    frame.put_pixel(x, y, c);
                }
            }
        }
        frame
    }

    #[test]
    fn discord_hover_shimmer_aa_and_hidpi_scrollbar_stitch_every_tick() {
        let chat = discord_chat(900, 2200);
        let h = 700;
        let mut s = Stitcher::new(discord_view(&chat, 0, h, Some((200, 380)), 1, 0, true));
        // In-place shimmer + hover change without scrolling must be `Step::Same`,
        // never `NoMatch` (which previously triggered "Too fast to follow").
        assert_eq!(
            s.push(discord_view(&chat, 0, h, Some((360, 520)), 2, 2, true)),
            Step::Same,
            "in-place hover and animated nameplate shimmer stay Same"
        );
        // Scroll down 1 tick (150 px) at a time with changing hover, animated
        // nameplates, AA jitter, tall blank gaps, and a 34px HiDPI scrollbar.
        let mut top = 0u32;
        for tick in 1..=8 {
            top += 150;
            let hover = Some((180 + (tick % 3) * 60, 340 + (tick % 3) * 60));
            let jitter = if tick % 2 == 0 { 3 } else { -2 };
            let step = s.push(discord_view(&chat, top, h, hover, tick + 2, jitter, true));
            assert_eq!(
                step,
                Step::Moved(150),
                "tick {tick} at top={top} (info {:?})",
                s.last_info()
            );
            // Tall blank chat gaps must never permanently inflate sticky bands.
            assert_eq!(s.last_info().top, 0, "no false sticky header at tick {tick}");
            assert_eq!(
                s.last_info().bottom,
                0,
                "no false sticky footer at tick {tick}"
            );
        }
        let out = s.finish();
        assert_eq!(out.height(), top + h, "exact stitched height");
        assert_eq!(
            out.width(),
            chat.width() - 34,
            "34px HiDPI scrollbar trimmed cleanly"
        );
    }

    #[test]
    fn hover_highlight_without_scrollbar_does_not_trim_right_edge() {
        let chat = discord_chat(600, 1400);
        let h = 500;
        let mut s = Stitcher::new(discord_view(&chat, 0, h, Some((100, 260)), 0, 0, false));
        assert_eq!(
            s.push(discord_view(&chat, 150, h, Some((200, 360)), 0, 0, false)),
            Step::Moved(150)
        );
        assert_eq!(
            s.finish().width(),
            600,
            "hover background shift must not trigger scrollbar crop"
        );
    }

    #[test]
    fn flick_past_and_return_with_different_hover_still_recovers() {
        let chat = discord_chat(800, 2200);
        let h = 600;
        let mut s = Stitcher::new(discord_view(&chat, 0, h, Some((100, 240)), 1, 0, false));
        assert_eq!(
            s.push(discord_view(&chat, 150, h, Some((160, 300)), 2, 0, false)),
            Step::Moved(150)
        );
        assert_eq!(
            s.push(discord_view(&chat, 300, h, Some((220, 360)), 3, 0, false)),
            Step::Moved(150)
        );
        // Flick far past overlap.
        assert_eq!(
            s.push(discord_view(&chat, 1400, h, Some((100, 220)), 4, 0, false)),
            Step::NoMatch
        );
        // Scroll back into known content with a different hover & shimmer phase.
        assert_eq!(
            s.push(discord_view(&chat, 150, h, Some((320, 480)), 5, 2, false)),
            Step::Moved(150)
        );
        assert_eq!(s.height(), 900, "already-known rows add nothing");
    }

    #[test]
    fn pixel_cap_32mp_stops_further_growth() {
        assert_eq!(CAP_PIXELS, 32_000_000);
        assert_eq!(MAX_HEIGHT, 32_000_000);
        assert_eq!(Stitcher::max_height_for_width(32_000), 1000);
        assert_eq!(Stitcher::max_height_for_width(10_000), 3200);

        let w = 32_000u32;
        let frame_h = 600u32;
        let total_h = 1500u32;
        let mut raw = vec![0u8; (w as usize) * (total_h as usize) * 4];
        for y in 0..total_h as usize {
            let mut r = (y as u32).wrapping_mul(0x9E37_79B9);
            r ^= r >> 16;
            r = r.wrapping_mul(0x85EB_CA6B);
            r ^= r >> 13;
            let row = &mut raw[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
            for (chunk_i, px) in row.chunks_exact_mut(4).enumerate() {
                let x_bin = (chunk_i as u32) / 500;
                let v = (r.wrapping_add(x_bin.wrapping_mul(0x045D_9F3B)) >> 24) as u8;
                px[0] = v;
                px[1] = v.wrapping_mul(3);
                px[2] = 255 - v;
                px[3] = 255;
            }
        }
        let slice_frame = |top: u32| -> RgbaImage {
            let start = (top as usize) * (w as usize) * 4;
            let len = (frame_h as usize) * (w as usize) * 4;
            RgbaImage::from_raw(w, frame_h, raw[start..start + len].to_vec()).unwrap()
        };

        let mut s = Stitcher::new(slice_frame(0));
        assert!(!s.at_pixel_cap(), "initial 19.2 MP frame is below 32 MP");

        assert_eq!(s.push(slice_frame(450)), Step::Moved(450));
        assert_eq!(s.height(), 1050);
        assert!(
            s.at_pixel_cap(),
            "32,000 * 1,050 = 33.6 MP crosses the 32 MP ceiling"
        );

        assert_eq!(
            s.push(slice_frame(800)),
            Step::Same,
            "pushes after hitting the 32 MP cap stop growing"
        );
        assert_eq!(s.finish().height(), 1050);
    }
}
