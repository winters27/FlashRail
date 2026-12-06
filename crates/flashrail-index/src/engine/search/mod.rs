//! F1.3b search coordinator over a [`Published`] snapshot (SECTION-F13B 1, 3.4, 6.6, 6.7, 6.9).
//!
//! Each present unit is routed through the indexed routes when strict and handled by the current
//! card (`one.rs` in H1; `several.rs` in H2; `path.rs` in H3; `loose.rs` in H4), or falls back to
//! `publish::walk_unit` into the same [`Top`] heap so mixed units tie-break identically to the
//! model.

pub mod one;
pub mod path;
pub mod several;
pub mod sides;
pub mod top;

use std::cell::Cell;
use std::collections::BTreeSet;

use flashrail_match::filters::operators_zoned;
use flashrail_match::matcher::MatchClass;
use flashrail_match::prepared::{FileQuery, Word};

use super::index::{guarded, ForceRoute, SearchBounds};
use super::publish::{walk_unit_into_top, Published, Row};
use super::scan::Scan;
use super::terms::TermsError;
use crate::platform::{Storage, StoreError};

use one::{judging, search_strict_one};
use path::search_strict_path;
use several::search_strict_several;
use top::{PublishedPaths, Top};

/// Returned when a query's `stop` hook cancels it early (SECTION-F13B 6.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stopped;

/// Aggregate work counters for one query across all routed units (SECTION-F13B 3.4, 5.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchWork {
    pub postings: u64,
    pub sig_tests: u64,
    pub pass_entries: u64,
    pub filter_passes: u64,
    pub class_tests: u64,
    pub tails: u64,
    pub seeds: u64,
    pub exact: u64,
    pub side_read: u64,
    pub change_read: u64,
    pub folder_terms: u64,
    pub folders: u64,
    pub s2_sig_passes: u64,
    pub base_read: u64,
}

/// Per-unit work breakdown for the 3.4 read-bound assertion.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct UnitWork {
    pub base_read: u64,
    pub change_read: u64,
    pub unit_changes: u64,
    pub exact: u64,
    pub seeds: u64,
    pub one_word_counted: u64,
    pub ran_pass_or_side: bool,
    pub ran_stage_before_pass: bool,
    pub m11_fallback_allowance: u64,
    pub max_form_terms: u64,
}

impl UnitWork {
    /// Asserts SECTION-F13B 3.4 on one routed unit under unforced bounds.
    pub fn assert_bound(&self, base_entries: u32, bounds: SearchBounds) {
        let pass_allow = if self.ran_pass_or_side {
            u64::from(base_entries)
        } else {
            0
        };
        let stage_allow = if self.ran_stage_before_pass {
            u64::from(base_entries) / u64::from(bounds.route_share.max(1))
        } else {
            0
        };
        let max_base = pass_allow
            + stage_allow
            + self.one_word_counted
            + self.seeds
            + self.exact
            + self.m11_fallback_allowance;
        assert!(
            self.base_read <= max_base,
            "3.4 read bound exceeded: base_read={} > max_base={} (entries={}, pass={}, stage={}, one_word={}, seeds={}, exact={}, m11={})",
            self.base_read,
            max_base,
            base_entries,
            pass_allow,
            stage_allow,
            self.one_word_counted,
            self.seeds,
            self.exact,
            self.m11_fallback_allowance
        );
        assert!(
            self.change_read <= self.unit_changes,
            "3.4 change bound exceeded: change_read={} > unit_changes={}",
            self.change_read,
            self.unit_changes
        );
        assert!(
            self.max_form_terms <= u64::from(bounds.folder_terms) + 1,
            "3.4 folder_terms bound exceeded: max_form_terms={} > {}",
            self.max_form_terms,
            u64::from(bounds.folder_terms) + 1
        );
    }
}

/// Internal error returned by a unit's route.
#[derive(Debug)]
pub(super) enum QueryErr {
    Store,
    Corrupt,
    Stopped,
}

impl From<StoreError> for QueryErr {
    fn from(_: StoreError) -> Self {
        QueryErr::Store
    }
}

impl From<TermsError> for QueryErr {
    fn from(_: TermsError) -> Self {
        QueryErr::Corrupt
    }
}

/// Runs `query` across all present units of `value`, handling per-unit decode errors/panics
/// (recording `(unit, n, k)` in `sick` and retrying once per sick unit) and clearing `under`
/// around every `flashrail-match` call (SECTION-F13B 6.6, 6.7, 6.9).
#[allow(clippy::too_many_arguments)]
pub fn query_published<F>(
    value: &Published,
    scan: &Scan,
    store: &dyn Storage,
    bounds: SearchBounds,
    query: &str,
    only_in: &[String],
    limit: usize,
    now: u32,
    offset_secs: i32,
    bucket: bool,
    stop: &mut dyn FnMut() -> bool,
    judge_word: &mut F,
    sick_out: &mut BTreeSet<(u32, u64, u64)>,
) -> Result<(Vec<Row>, SearchWork), Stopped>
where
    F: FnMut(&Word, &str) -> Option<MatchClass>,
{
    if limit == 0 {
        return Ok((Vec::new(), SearchWork::default()));
    }
    let under: Cell<Option<(u32, u64, u64)>> = Cell::new(None);
    let parsed = match guarded(|| -> Result<_, StoreError> {
        let (asked, filters) = operators_zoned(query, now, offset_secs);
        let fq = FileQuery::new(&asked);
        Ok((fq, filters))
    }) {
        Ok(Some(p)) => p,
        _ => return Ok((Vec::new(), SearchWork::default())),
    };
    let (fq, filters) = parsed;
    if fq.words.is_empty() && filters.asked_for_nothing() {
        return Ok((Vec::new(), SearchWork::default()));
    }

    let Ok(slots) = scan.view(store) else {
        return Ok((Vec::new(), SearchWork::default()));
    };
    let Ok(rank_order) = scan.rank_order(store) else {
        return Ok((Vec::new(), SearchWork::default()));
    };
    let Ok(time_order) = scan.time_order(store) else {
        return Ok((Vec::new(), SearchWork::default()));
    };

    let mut skip_units: BTreeSet<u32> = BTreeSet::new();
    let max_tries = value.units.len() + 1;

    for _ in 0..max_tries {
        if stop() {
            return Err(Stopped);
        }
        under.set(None);
        let mut work = SearchWork::default();
        let attempt = guarded(|| -> Result<Result<Vec<Row>, QueryErr>, StoreError> {
            let paths = PublishedPaths::new(value, store, slots, Some(&under));
            let mut top = Top::new(limit);
            let no_path = filters.paths().is_empty();
            let mut walked_judge: Option<super::publish::WalkJudge> = None;

            for unit in value.units.iter().filter(|u| u.present) {
                if skip_units.contains(&unit.unit) {
                    continue;
                }
                if judging(&under, || stop()) {
                    return Ok(Err(QueryErr::Stopped));
                }
                under.set(Some((unit.unit, unit.n, unit.k)));
                if unit.strict && !no_path && fq.words.is_empty() {
                    match search_strict_path(
                        value,
                        unit,
                        store,
                        slots,
                        &paths,
                        &filters,
                        only_in,
                        bounds,
                        &under,
                        stop,
                        &mut top,
                        &mut work,
                    ) {
                        Ok(()) => {}
                        Err(e) => return Ok(Err(e)),
                    }
                } else if unit.strict && fq.words.len() <= 1 {
                    match search_strict_one(
                        value,
                        unit,
                        store,
                        slots,
                        rank_order,
                        time_order,
                        &paths,
                        &fq,
                        &filters,
                        only_in,
                        bucket,
                        bounds,
                        &under,
                        stop,
                        judge_word,
                        &mut top,
                        &mut work,
                    ) {
                        Ok(()) => {}
                        Err(e) => return Ok(Err(e)),
                    }
                } else if unit.strict && fq.words.len() <= 64 {
                    match search_strict_several(
                        value,
                        unit,
                        store,
                        slots,
                        rank_order,
                        &paths,
                        &fq,
                        &filters,
                        only_in,
                        bucket,
                        bounds,
                        &under,
                        stop,
                        judge_word,
                        &mut top,
                        &mut work,
                    ) {
                        Ok(()) => {}
                        Err(e) => return Ok(Err(e)),
                    }
                } else {
                    let judge = walked_judge.get_or_insert_with(|| {
                        judging(&under, || {
                            super::publish::WalkJudge::new(&fq.text, &filters, only_in, bucket)
                        })
                    });
                    match walk_unit_into_top(
                        value,
                        unit,
                        store,
                        slots,
                        &under,
                        judge,
                        &paths,
                        &mut top,
                    ) {
                        Ok(()) => {}
                        Err(_) => return Ok(Err(QueryErr::Store)),
                    }
                }
            }
            under.set(None);
            // Final materialization can read base/list bytes of kept entries; guard per-unit?
            // All kept entries were already decoded above, so materialization reads valid ranges.
            let rows = top.finish(&paths);
            Ok(Ok(rows))
        });

        match attempt {
            Ok(Some(Ok(rows))) => return Ok((rows, work)),
            Ok(Some(Err(QueryErr::Stopped))) => return Err(Stopped),
            Ok(Some(Err(QueryErr::Store))) | Err(_) => {
                return Ok((Vec::new(), SearchWork::default()));
            }
            Ok(Some(Err(QueryErr::Corrupt))) | Ok(None) => {
                // Decode error or panic: if a unit was active, mark it sick and retry once without
                // it; if `under` is `None` (a judge panic), blame no unit and return empty!
                if let Some((u, n, k)) = under.get() {
                    sick_out.insert((u, n, k));
                    if skip_units.insert(u) {
                        continue;
                    }
                }
                return Ok((Vec::new(), SearchWork::default()));
            }
        }
    }

    Ok((Vec::new(), SearchWork::default()))
}

/// Ensures `ForceRoute` is imported and referenced cleanly for future H2/H3/H4 modules.
pub(super) fn _keep_force_route(_: ForceRoute) {}
