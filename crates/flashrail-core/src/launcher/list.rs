//! The result list as drawn: its headings, its sections, and where it scrolls.
//!
//! The rows are put in the order the list draws them ([`in_display_order`]): grouped under
//! headings, each group where its best row put it, ranked inside it. Every index into the rows
//! (the selection, a `Ctrl N` hint, Ctrl and a digit, a section jump) is then the order on
//! screen, so Down steps to the row drawn below. v0.4.8 kept the ranked order under a grouped
//! screen, so Down could jump between groups; that is not copied. Every height here is fixed, so
//! where a row sits is arithmetic and never a measurement.

use crate::launcher::rows::Row;

/// A row's height.
pub const ROW: f32 = 40.0;
/// A row drawn with a second line under its title (the extension-updates row while a batch runs
/// or says what it left): a row and `--space-2` more, so a 20 px title, a 14 px line, a 4 px gap
/// and a 2 px bar sit inside it with air above and below.
pub const STACKED: f32 = 48.0;
/// A heading's height at the top of the list, and anywhere below it.
pub const HEADING_FIRST: f32 = 30.0;
pub const HEADING: f32 = 44.0;
/// The list's inset from its edges, above the first line and below the last.
pub const INSET: f32 = 4.0;
/// The room a row is kept from the list's edge when the selection brings it into view.
pub const EDGE_GAP: f32 = 8.0;

/// One line of the list: a heading, or the row at an index into the ranked rows, at a row's
/// height or stacked ([`STACKED`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Heading(String),
    Row(usize),
    Stacked(usize),
}

impl Line {
    /// The ranked index of the row this line draws, if it draws one.
    pub fn row(&self) -> Option<usize> {
        match self {
            Line::Row(at) | Line::Stacked(at) => Some(*at),
            Line::Heading(_) => None,
        }
    }
}

/// `lines` with the row at ranked index `row` drawn stacked, or every row at a row's height
/// for `None`.
pub fn stacked(lines: &mut [Line], row: Option<usize>) {
    for line in lines.iter_mut() {
        if let Some(at) = line.row() {
            *line = if Some(at) == row {
                Line::Stacked(at)
            } else {
                Line::Row(at)
            };
        }
    }
}

/// `rows` in the order the list draws them: each group in the order its best row was ranked,
/// and inside a group the ranked order kept.
pub fn in_display_order(rows: Vec<Row>) -> Vec<Row> {
    let mut order: Vec<String> = Vec::new();
    for row in &rows {
        if !order.contains(&row.group) {
            order.push(row.group.clone());
        }
    }
    let mut rows: Vec<(usize, Row)> = rows
        .into_iter()
        .map(|row| {
            let group = order.iter().position(|g| *g == row.group).unwrap_or(0);
            (group, row)
        })
        .collect();
    // Stable, so the ranked order holds inside each group.
    rows.sort_by_key(|(group, _)| *group);
    rows.into_iter().map(|(_, row)| row).collect()
}

/// The list's lines for `rows`: each group's heading, then its rows, the groups in the order
/// their first rows were ranked. Fewer than two groups is no grouping, and has no heading, but
/// for the fallback commands' section: it closes nearly every query's list under its heading,
/// and the section left alone keeps it, so it does not jump up the list as the rows above it go.
pub fn lines(rows: &[Row]) -> Vec<Line> {
    lines_for(rows, false)
}

/// [`lines`], for the answer to a typed query when `typed` ([`crate::launcher::elsewhere::wanted`]):
/// a list of one group then keeps its heading too, from its first paint, because tabs a
/// browser's read gives late may land below it as a group of their own, and a heading added
/// above the rows then would move every line in view (L1PASSB M8).
pub fn lines_for(rows: &[Row], typed: bool) -> Vec<Line> {
    let mut order: Vec<&str> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        match order.iter().position(|group| *group == row.group) {
            Some(group) => groups[group].push(at),
            None => {
                order.push(&row.group);
                groups.push(vec![at]);
            }
        }
    }
    let fallbacks = rows
        .first()
        .is_some_and(crate::launcher::elsewhere::is_fallback);
    if order.len() < 2 && !fallbacks && !typed {
        return (0..rows.len()).map(Line::Row).collect();
    }
    let mut lines = Vec::with_capacity(rows.len() + order.len());
    for (label, members) in order.iter().zip(groups) {
        lines.push(Line::Heading((*label).to_string()));
        lines.extend(members.into_iter().map(Line::Row));
    }
    lines
}

/// The height of the line at `at`.
pub fn height(lines: &[Line], at: usize) -> f32 {
    match lines[at] {
        Line::Heading(_) if at == 0 => HEADING_FIRST,
        Line::Heading(_) => HEADING,
        Line::Row(_) => ROW,
        Line::Stacked(_) => STACKED,
    }
}

/// The top of each line in the list's content, the inset above the first included, and the
/// content's whole height, the inset below the last included.
pub fn tops(lines: &[Line]) -> (Vec<f32>, f32) {
    let mut tops = Vec::with_capacity(lines.len());
    let mut y = INSET;
    for at in 0..lines.len() {
        tops.push(y);
        y += height(lines, at);
    }
    (tops, y + INSET)
}

/// The row drawn `y` down the list's content (the scroll included): none over a heading, the
/// insets, or past the last line.
pub fn row_at(lines: &[Line], y: f32) -> Option<usize> {
    let (tops, _) = tops(lines);
    let at = tops.iter().rposition(|top| *top <= y)?;
    if y < tops[at] + height(lines, at) {
        lines[at].row()
    } else {
        None
    }
}

/// The ranked index of the first row of each section, in the order the list draws them.
fn starts(lines: &[Line]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut after_heading = true;
    for line in lines {
        match line.row() {
            None => after_heading = true,
            Some(at) => {
                if after_heading {
                    starts.push(at);
                }
                after_heading = false;
            }
        }
    }
    starts
}

/// The next section's first row after the row at ranked index `from`: the first section start
/// drawn after `from`'s, or the last section's when there is none after it. No wrap.
pub fn section_next(lines: &[Line], from: usize) -> usize {
    let starts = starts(lines);
    let shown = drawn_at(lines, from);
    starts
        .iter()
        .find(|start| drawn_at(lines, **start) > shown)
        .or(starts.last())
        .copied()
        .unwrap_or(from)
}

/// The section start drawn last before the row at ranked index `from`, or the first section's
/// when none is before it, or `from` itself with no sections. No wrap.
pub fn section_previous(lines: &[Line], from: usize) -> usize {
    let starts = starts(lines);
    let shown = drawn_at(lines, from);
    starts
        .iter()
        .rev()
        .find(|start| drawn_at(lines, **start) < shown)
        .or(starts.first())
        .copied()
        .unwrap_or(from)
}

/// Where the row at ranked index `row` is drawn among `lines`.
fn drawn_at(lines: &[Line], row: usize) -> usize {
    lines
        .iter()
        .position(|line| line.row() == Some(row))
        .unwrap_or(usize::MAX)
}

/// Where the list scrolls so the row at ranked index `row` is in full view, from `scroll_top`
/// with `viewport` of the list showing: the first row takes the list to its top and the last
/// to its end; any other is moved just clear of the nearer edge by [`EDGE_GAP`], with the
/// heading directly above it brought along, or left where it is when it is in view already.
pub fn scroll_for(lines: &[Line], row: usize, scroll_top: f32, viewport: f32) -> f32 {
    let Some(at) = lines.iter().position(|line| line.row() == Some(row)) else {
        return scroll_top;
    };
    let (tops, content) = tops(lines);
    let end = (content - viewport).max(0.0);
    let first_row = lines.iter().position(|line| line.row().is_some());
    let last_row = lines.iter().rposition(|line| line.row().is_some());
    if Some(at) == first_row {
        return 0.0;
    }
    if Some(at) == last_row {
        return end;
    }
    let mut top = tops[at];
    let mut tall = height(lines, at);
    if at > 0 && matches!(lines[at - 1], Line::Heading(_)) {
        let heading = height(lines, at - 1);
        top -= heading;
        tall += heading;
    }
    // The list's own inset below the last line is not room a row can be shown in.
    let usable = viewport - INSET;
    let above = top - EDGE_GAP;
    let below = top + tall + EDGE_GAP - usable;
    let to = if scroll_top > above {
        above.max(0.0)
    } else if scroll_top < below {
        below
    } else {
        scroll_top
    };
    to.min(end)
}

/// The scroll after the wheel moved it by `delta` (positive scrolls down), kept within the
/// list's content.
pub fn wheeled(lines: &[Line], scroll_top: f32, delta: f32, viewport: f32) -> f32 {
    let (_, content) = tops(lines);
    (scroll_top + delta).clamp(0.0, (content - viewport).max(0.0))
}

/// How much of the list a press on the scrollbar's track moves it by, as a share of what is in
/// view (Chromium's page step).
pub const PAGE: f32 = 0.875;

/// A track held down pages again after the first wait, then at each repeat, as Chromium's
/// scrollbar does.
pub const TRACK_FIRST_REPEAT: std::time::Duration = std::time::Duration::from_millis(250);
pub const TRACK_REPEAT: std::time::Duration = std::time::Duration::from_millis(50);

/// The scrollbar's thumb for `viewport` of `content` scrolled to `scroll_top`: its top and its
/// height in the track, never shorter than `least`; none while the whole list is in view.
pub fn thumb(scroll_top: f32, viewport: f32, content: f32, least: f32) -> Option<(f32, f32)> {
    if content <= viewport || viewport <= 0.0 {
        return None;
    }
    let tall = (viewport * viewport / content).max(least).min(viewport);
    let travel = viewport - tall;
    let top = travel * (scroll_top / (content - viewport)).clamp(0.0, 1.0);
    Some((top, tall))
}

/// The scroll after the thumb, taken at the scroll `from`, was dragged `moved` down the track:
/// the thumb follows the pointer, kept within the content.
pub fn thumb_dragged(from: f32, moved: f32, viewport: f32, content: f32, least: f32) -> f32 {
    let Some((_, tall)) = thumb(from, viewport, content, least) else {
        return 0.0;
    };
    let travel = viewport - tall;
    let end = content - viewport;
    if travel <= 0.0 {
        return from.clamp(0.0, end);
    }
    (from + moved * end / travel).clamp(0.0, end)
}

/// The scroll after a press on the track `at` (down the track, the scroll included in neither):
/// a page toward the press, never past the point where the thumb reaches it; where it was when
/// the press is on the thumb.
pub fn track_paged(scroll_top: f32, at: f32, viewport: f32, content: f32, least: f32) -> f32 {
    let Some((top, tall)) = thumb(scroll_top, viewport, content, least) else {
        return scroll_top;
    };
    let end = content - viewport;
    let page = viewport * PAGE;
    let travel = viewport - tall;
    // The scroll at which the thumb's middle would sit at the press.
    let reaching = if travel > 0.0 {
        ((at - tall / 2.0) / travel * end).clamp(0.0, end)
    } else {
        scroll_top
    };
    if at < top {
        (scroll_top - page).max(reaching).max(0.0)
    } else if at >= top + tall {
        (scroll_top + page).min(reaching).min(end)
    } else {
        scroll_top
    }
}

/// Whether some of the list runs on below what is in view at `scroll_top`, under the footer:
/// the list then fades into it.
pub fn runs_under(lines: &[Line], scroll_top: f32, viewport: f32) -> bool {
    let (_, content) = tops(lines);
    viewport > 0.0 && content - INSET > scroll_top + viewport + 0.5
}

/// The lines at least partly in view at `scroll_top`, as a range of indices into `lines`.
pub fn visible(lines: &[Line], scroll_top: f32, viewport: f32) -> std::ops::Range<usize> {
    let (tops, _) = tops(lines);
    let start = tops
        .iter()
        .enumerate()
        .position(|(at, top)| top + height(lines, at) > scroll_top)
        .unwrap_or(lines.len());
    let end = tops
        .iter()
        .position(|top| *top >= scroll_top + viewport)
        .unwrap_or(lines.len());
    start..end.max(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(groups: &[&str]) -> Vec<Row> {
        groups
            .iter()
            .enumerate()
            .map(|(at, group)| Row {
                id: format!("r{at}"),
                group: (*group).to_string(),
                ..Row::default()
            })
            .collect()
    }

    /// Rows ranked with a group split by another are put in the order they are drawn: each
    /// group whole where its best row ranked it, ranked inside; the lines then run through the
    /// rows in order, so every index into them is a place on screen, and a section jump lands
    /// on the row drawn first in the next group.
    #[test]
    fn the_rows_are_in_the_order_they_are_drawn() {
        let ranked = rows(&["Apps", "Settings", "Apps", "Files", "Settings"]);
        let shown = in_display_order(ranked);
        let ids: Vec<&str> = shown.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["r0", "r2", "r1", "r4", "r3"]);
        let drawn: Vec<usize> = lines(&shown).iter().filter_map(Line::row).collect();
        assert_eq!(drawn, [0, 1, 2, 3, 4], "the lines skip about the rows");
        let lines = lines(&shown);
        assert_eq!(section_next(&lines, 0), 2, "Apps to Settings");
        assert_eq!(section_next(&lines, 2), 4, "Settings to Files");
        assert_eq!(
            section_previous(&lines, 3),
            2,
            "back to the start of Settings"
        );
        // One group, or none, keeps the ranked order whole.
        let one = in_display_order(rows(&["Apps", "Apps"]));
        assert_eq!(one[0].id, "r0");
    }

    fn heading(label: &str) -> Line {
        Line::Heading(label.to_string())
    }

    /// A stacked row is 48 tall and pushes the rows under it down by the 8 it takes; it is the
    /// same row to every move, and stacking another or none puts it back.
    #[test]
    fn a_stacked_row_is_taller_and_still_the_same_row() {
        let mut lines = vec![Line::Row(0), Line::Row(1), Line::Row(2)];
        stacked(&mut lines, Some(1));
        assert_eq!(lines, vec![Line::Row(0), Line::Stacked(1), Line::Row(2)]);
        assert_eq!(height(&lines, 1), STACKED);
        assert_eq!(
            tops(&lines).0,
            vec![INSET, INSET + ROW, INSET + ROW + STACKED]
        );
        assert_eq!(drawn_at(&lines, 1), 1);
        stacked(&mut lines, None);
        assert_eq!(lines, vec![Line::Row(0), Line::Row(1), Line::Row(2)]);
    }

    /// A point down the content names the row drawn there: none in the inset above the first
    /// line, over a heading, or past the last line; a stacked row's whole height is its own.
    #[test]
    fn a_point_down_the_list_names_the_row_drawn_there() {
        let lines = vec![
            Line::Heading("Apps".into()),
            Line::Row(0),
            Line::Stacked(1),
            Line::Row(2),
        ];
        let first = INSET + HEADING_FIRST;
        assert_eq!(row_at(&lines, 0.0), None, "the inset");
        assert_eq!(row_at(&lines, INSET + 1.0), None, "the heading");
        assert_eq!(row_at(&lines, first), Some(0));
        assert_eq!(row_at(&lines, first + ROW - 0.5), Some(0));
        assert_eq!(row_at(&lines, first + ROW), Some(1));
        assert_eq!(row_at(&lines, first + ROW + STACKED - 0.5), Some(1));
        assert_eq!(row_at(&lines, first + ROW + STACKED), Some(2));
        assert_eq!(
            row_at(&lines, first + 2.0 * ROW + STACKED),
            None,
            "past the end"
        );
    }

    #[test]
    fn one_kind_of_result_gets_no_heading_at_all() {
        assert_eq!(
            lines(&rows(&["Applications", "Applications"])),
            vec![Line::Row(0), Line::Row(1)]
        );
    }

    /// The fallback commands' section left alone keeps its heading, so it sits where it sat
    /// under the rows that went; another group alone has none.
    #[test]
    fn a_web_search_alone_keeps_its_heading() {
        let mut alone = rows(&["Use \"q\" with\u{2026}"]);
        alone[0].id = "fallback:google".into();
        assert_eq!(
            lines(&alone),
            vec![heading("Use \"q\" with\u{2026}"), Line::Row(0)]
        );
        assert_eq!(lines(&rows(&["Web Search"])), vec![Line::Row(0)]);
    }

    #[test]
    fn two_kinds_get_a_heading_each_ordered_by_their_best_member() {
        assert_eq!(
            lines(&rows(&["Files", "Applications", "Files"])),
            vec![
                heading("Files"),
                Line::Row(0),
                Line::Row(2),
                heading("Applications"),
                Line::Row(1),
            ]
        );
    }

    #[test]
    fn a_heading_is_shorter_at_the_top_of_the_list() {
        let lines = lines(&rows(&["A", "B"]));
        assert_eq!(height(&lines, 0), HEADING_FIRST);
        assert_eq!(height(&lines, 2), HEADING);
        assert_eq!(height(&lines, 1), ROW);
        let (tops, content) = tops(&lines);
        assert_eq!(tops, vec![4.0, 34.0, 74.0, 118.0]);
        assert_eq!(content, 162.0);
    }

    #[test]
    fn sections_step_through_the_drawn_order_and_stop_at_the_ends() {
        // Drawn: A(0, 2), B(1), C(3).
        let lines = lines(&rows(&["A", "B", "A", "C"]));
        assert_eq!(section_next(&lines, 0), 1);
        assert_eq!(
            section_next(&lines, 2),
            1,
            "a row's section follows its drawn place"
        );
        assert_eq!(section_next(&lines, 1), 3);
        assert_eq!(
            section_next(&lines, 3),
            3,
            "the last section has none after it"
        );
        assert_eq!(section_previous(&lines, 3), 1);
        assert_eq!(section_previous(&lines, 1), 0);
        assert_eq!(section_previous(&lines, 2), 0);
        assert_eq!(
            section_previous(&lines, 0),
            0,
            "the first section has none before it"
        );
    }

    #[test]
    fn a_list_with_one_section_moves_to_its_first_row() {
        let lines = lines(&rows(&["A", "A", "A"]));
        assert_eq!(section_next(&lines, 2), 0);
        assert_eq!(section_previous(&lines, 2), 0);
    }

    fn flat(count: usize) -> Vec<Line> {
        (0..count).map(Line::Row).collect()
    }

    #[test]
    fn a_row_already_in_view_does_not_move_the_list() {
        assert_eq!(scroll_for(&flat(30), 3, 0.0, 408.0), 0.0);
        assert_eq!(scroll_for(&flat(30), 12, 200.0, 408.0), 200.0);
    }

    #[test]
    fn a_row_below_the_view_is_brought_up_to_it_with_the_gap() {
        // Row 12's top is 4 + 480; its bottom plus the gap, less the usable 404, is 128.
        assert_eq!(scroll_for(&flat(30), 12, 0.0, 408.0), 128.0);
    }

    #[test]
    fn a_row_above_the_view_is_brought_down_to_it_with_the_gap() {
        assert_eq!(scroll_for(&flat(30), 5, 400.0, 408.0), 196.0);
    }

    #[test]
    fn the_first_row_goes_all_the_way_to_the_top_and_the_last_to_the_end() {
        assert_eq!(scroll_for(&flat(30), 0, 300.0, 408.0), 0.0);
        assert_eq!(scroll_for(&flat(30), 29, 0.0, 408.0), 1208.0 - 408.0);
    }

    #[test]
    fn a_row_near_the_top_never_asks_for_a_negative_position() {
        assert_eq!(scroll_for(&flat(30), 1, 30.0, 408.0), 30.0);
        assert_eq!(scroll_for(&flat(30), 1, 100.0, 408.0), 36.0);
    }

    #[test]
    fn a_heading_directly_above_a_row_comes_into_view_with_it() {
        let groups: Vec<&str> = std::iter::repeat_n("A", 11)
            .chain(std::iter::repeat_n("B", 20))
            .collect();
        let lines = lines(&rows(&groups));
        // Row 11 is the first of B, its heading's top at 474.
        assert_eq!(scroll_for(&lines, 11, 900.0, 408.0), 474.0 - EDGE_GAP);
    }

    #[test]
    fn the_wheel_stays_within_the_content() {
        assert_eq!(wheeled(&flat(30), 0.0, -50.0, 408.0), 0.0);
        assert_eq!(wheeled(&flat(30), 700.0, 500.0, 408.0), 800.0);
        assert_eq!(wheeled(&flat(3), 0.0, 100.0, 408.0), 0.0);
    }

    #[test]
    fn the_list_runs_under_the_footer_only_while_lines_are_hidden_below() {
        assert!(runs_under(&flat(30), 0.0, 408.0));
        assert!(runs_under(&flat(30), 790.0, 408.0));
        assert!(
            !runs_under(&flat(30), 800.0, 408.0),
            "scrolled to the end, the last row sits clear of the footer"
        );
        assert!(
            !runs_under(&flat(3), 0.0, 408.0),
            "a short list ends in view"
        );
        assert!(!runs_under(&flat(30), 0.0, 0.0), "a list not drawn yet");
    }

    #[test]
    fn only_the_lines_in_view_are_drawn() {
        assert_eq!(visible(&flat(30), 0.0, 408.0), 0..11);
        assert_eq!(visible(&flat(30), 128.0, 408.0), 3..14);
        assert_eq!(visible(&flat(0), 0.0, 408.0), 0..0);
    }

    /// The thumb is the share of the list in view, at least its least height; a drag moves the
    /// list by the thumb's travel scaled to the content, kept inside it.
    #[test]
    fn the_thumb_follows_a_drag_down_its_track() {
        // 400 in view of 1600: a thumb 100 tall with 300 to travel over 1200 of scroll.
        assert_eq!(thumb(0.0, 400.0, 1600.0, 18.0), Some((0.0, 100.0)));
        assert_eq!(thumb(600.0, 400.0, 1600.0, 18.0), Some((150.0, 100.0)));
        assert_eq!(
            thumb(0.0, 400.0, 400.0, 18.0),
            None,
            "a list that fits has no thumb"
        );
        assert_eq!(thumb(0.0, 400.0, 40000.0, 18.0).map(|t| t.1), Some(18.0));
        assert_eq!(thumb_dragged(0.0, 30.0, 400.0, 1600.0, 18.0), 120.0);
        assert_eq!(thumb_dragged(600.0, -30.0, 400.0, 1600.0, 18.0), 480.0);
        assert_eq!(thumb_dragged(600.0, 9000.0, 400.0, 1600.0, 18.0), 1200.0);
        assert_eq!(thumb_dragged(600.0, -9000.0, 400.0, 1600.0, 18.0), 0.0);
    }

    /// A press on the track below the thumb pages down, above it pages up, never past where the
    /// thumb reaches the press; a press on the thumb itself moves nothing.
    #[test]
    fn a_press_on_the_track_pages_toward_it() {
        // A page is 350; the thumb is 100 tall.
        assert_eq!(track_paged(0.0, 390.0, 400.0, 1600.0, 18.0), 350.0);
        assert_eq!(track_paged(1200.0, 10.0, 400.0, 1600.0, 18.0), 850.0);
        // The thumb at 0 to 100; a press at 160 wants its middle there: scroll 440, but a page
        // is less.
        assert_eq!(track_paged(0.0, 160.0, 400.0, 1600.0, 18.0), 350.0);
        // From 350 (thumb 87.5 to 187.5) a press at 200 stops where the thumb's middle reaches
        // it: (200 - 50) / 300 * 1200 = 600.
        assert_eq!(track_paged(350.0, 200.0, 400.0, 1600.0, 18.0), 600.0);
        assert_eq!(track_paged(350.0, 120.0, 400.0, 1600.0, 18.0), 350.0);
        assert_eq!(track_paged(0.0, 300.0, 400.0, 400.0, 18.0), 0.0);
    }
}
