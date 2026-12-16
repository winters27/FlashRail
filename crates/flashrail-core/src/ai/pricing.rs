//! What a model costs, for the services that do not say.
//!
//! Claude Code names the dollars on its result line, and OpenRouter names
//! them on its usage chunk when asked. Everybody else names tokens and leaves
//! the arithmetic to whoever is paying, so the published rates live here and
//! a turn is priced from them once its counts are in.
//!
//! ## Why a table, when the rule elsewhere is no tables
//!
//! `short_model` refuses a table of pretty names because a name on screen that
//! is merely stale is still the model's name. A price is different: a stale
//! one is a wrong number beside a dollar sign, and the window would rather
//! show tokens alone than a figure it cannot stand behind. So the table is
//! dated, matches only models it has actually seen a price for, and a model
//! it does not know is counted and not priced, with the pill saying so.
//!
//! Rates are the standard tier at the ordinary context length. The surcharge
//! some services add past 200k tokens of context is not modelled: a launcher
//! conversation is bounded at forty turns and never gets there. Cached input
//! is not modelled either, so what is shown is the ceiling, never less than
//! the bill.

use serde::Serialize;

use super::openai::Usage;
use crate::dates::Civil;

/// Dollars per million tokens, in and out.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rate {
    pub input: f64,
    pub output: f64,
}

const fn rate(input: f64, output: f64) -> Rate {
    Rate { input, output }
}

/// One model's published rate, and the rate it changes to on an announced date.
struct Row {
    id: &'static str,
    rate: Rate,
    from: Option<(&'static str, Rate)>,
}

impl Row {
    fn rate_on(&self, today: Civil) -> Rate {
        match self.from {
            Some((on, later)) if on_or_after(today, on) => later,
            _ => self.rate,
        }
    }
}

const fn row(id: &'static str, input: f64, output: f64) -> Row {
    Row { id, rate: rate(input, output), from: None }
}

const fn changing(id: &'static str, input: f64, output: f64, on: &'static str, later: Rate) -> Row {
    Row { id, rate: rate(input, output), from: Some((on, later)) }
}

/// Rows read from one page on one day.
pub struct Block {
    pub name: &'static str,
    pub checked: &'static str,
    pub source: &'static str,
    /// False for rows the service no longer publishes, kept so old ids still price.
    pub listed: bool,
    rows: &'static [Row],
}

impl Block {
    /// The model ids this block prices, in its order.
    pub fn ids(&self) -> impl Iterator<Item = &'static str> {
        self.rows.iter().map(|row| row.id)
    }
}

/// Anthropic's first-party rates: https://platform.claude.com/docs/en/about-claude/pricing
pub const ANTHROPIC_CHECKED: &str = "2026-12-16";
/// OpenAI's standard tier: https://developers.openai.com/api/docs/pricing
pub const OPENAI_CHECKED: &str = "2026-12-16";
/// xAI under 200k of context: https://docs.grok.com/docs/models
pub const XAI_CHECKED: &str = "2026-12-16";
/// Google's paid tier at the standard context: https://aistudio.google.com/docs/pricing
pub const GOOGLE_CHECKED: &str = "2026-12-16";
/// Rows the three pages above no longer carry: https://developers.openai.com/api/docs/pricing
pub const NO_LONGER_SOLD_CHECKED: &str = "2026-12-16";

const FLASH_FROM: &str = "2027-01-01";

/// Every priced model, by block. A row prices its own id and that id with a snapshot suffix.
pub const BLOCKS: &[Block] = &[
    Block {
        name: "ANTHROPIC",
        checked: ANTHROPIC_CHECKED,
        source: "https://platform.claude.com/docs/en/about-claude/pricing",
        listed: true,
        rows: &[
            row("claude-fable-5-2", 8.0, 40.0),
            row("claude-mythos-5-2", 8.0, 40.0),
            row("claude-fable-5-1", 10.0, 50.0),
            row("claude-mythos-5-1", 10.0, 50.0),
            row("claude-fable-5", 10.0, 50.0),
            row("claude-mythos-5", 10.0, 50.0),
            row("claude-opus-5-5", 4.0, 20.0),
            row("claude-opus-5", 5.0, 25.0),
            row("claude-opus-4-8", 5.0, 25.0),
            row("claude-opus-4-7", 5.0, 25.0),
            row("claude-opus-4-6", 5.0, 25.0),
            row("claude-opus-4-5", 5.0, 25.0),
            row("claude-sonnet-5-5", 2.0, 10.0),
            row("claude-sonnet-5", 2.0, 10.0),
            row("claude-sonnet-4-6", 3.0, 15.0),
            row("claude-sonnet-4-5", 3.0, 15.0),
            row("claude-haiku-5-5", 0.1, 0.5),
            row("claude-haiku-4-5", 1.0, 5.0),
        ],
    },
    Block {
        name: "OPENAI",
        checked: OPENAI_CHECKED,
        source: "https://developers.openai.com/api/docs/pricing",
        listed: true,
        rows: &[
            row("gpt-6.3-astra", 8.0, 40.0),
            row("gpt-6.2-astra", 8.0, 40.0),
            row("gpt-6-astra", 10.0, 50.0),
            row("gpt-6.2-sol", 2.0, 10.0),
            row("gpt-6.1-sol", 2.0, 10.0),
            row("gpt-6-sol", 2.0, 10.0),
            row("gpt-6.1-terra", 1.0, 5.0),
            row("gpt-6-luna", 0.1, 0.5),
            row("gpt-5.6-sol", 5.0, 30.0),
            row("gpt-5.6-terra", 2.0, 12.0),
            row("gpt-5.6-luna", 0.2, 1.2),
            row("gpt-5.5-pro", 30.0, 180.0),
            row("gpt-5.5", 5.0, 30.0),
            row("gpt-5.4-pro", 30.0, 180.0),
            row("gpt-5.4-mini", 0.75, 4.5),
            row("gpt-5.4-nano", 0.2, 1.25),
            row("gpt-5.4", 2.5, 15.0),
            row("gpt-5.2-pro", 21.0, 168.0),
            row("gpt-5.2", 1.75, 14.0),
            row("gpt-5.1", 1.25, 10.0),
            row("gpt-4.1-mini", 0.4, 1.6),
            row("gpt-4.1", 2.0, 8.0),
            row("gpt-4o-mini", 0.15, 0.6),
            row("gpt-4o", 2.5, 10.0),
        ],
    },
    Block {
        name: "XAI",
        checked: XAI_CHECKED,
        source: "https://docs.grok.com/docs/models",
        listed: true,
        rows: &[
            row("grok-4.7", 2.0, 6.0),
            row("grok-4.6", 2.0, 6.0),
            row("grok-4.5", 2.0, 6.0),
            row("grok-4.3", 1.25, 2.5),
            row("grok-4.20", 1.25, 2.5),
        ],
    },
    Block {
        name: "GOOGLE",
        checked: GOOGLE_CHECKED,
        source: "https://aistudio.google.com/docs/pricing",
        listed: true,
        rows: &[
            row("gemini-4-carbon", 4.0, 20.0),
            row("gemini-4-neon", 3.0, 15.0),
            row("gemini-4-hydrogen", 1.5, 7.5),
            changing("gemini-3.8-flash", 0.75, 3.75, FLASH_FROM, rate(1.5, 7.5)),
            changing("gemini-3.7-flash", 0.75, 3.75, FLASH_FROM, rate(1.5, 7.5)),
            changing("gemini-3.6-flash", 0.75, 3.75, FLASH_FROM, rate(1.5, 7.5)),
            changing("gemini-3.5-flash", 0.75, 3.75, FLASH_FROM, rate(1.5, 7.5)),
            row("gemini-3.5-flash-lite", 0.3, 2.5),
            row("gemini-3.1-flash-lite", 0.25, 1.5),
            row("gemini-3.1-pro", 2.0, 12.0),
            row("gemini-3-flash", 0.5, 3.0),
            row("gemini-2.5-flash-lite", 0.1, 0.4),
        ],
    },
    Block {
        name: "NO_LONGER_SOLD",
        checked: NO_LONGER_SOLD_CHECKED,
        source: "https://developers.openai.com/api/docs/pricing, https://docs.grok.com/docs/models, https://aistudio.google.com/docs/pricing",
        listed: false,
        rows: &[
            row("gpt-5-pro", 15.0, 120.0),
            row("gpt-5-mini", 0.25, 2.0),
            row("gpt-5-nano", 0.05, 0.4),
            row("gpt-5", 1.25, 10.0),
            row("gpt-4.1-nano", 0.1, 0.4),
            row("o4-mini", 1.1, 4.4),
            row("o3-mini", 1.1, 4.4),
            row("o3", 2.0, 8.0),
            row("gpt-3.5-turbo", 0.5, 1.5),
            row("grok-build", 1.0, 2.0),
            row("grok-4-fast", 0.2, 0.5),
            row("grok-4", 3.0, 15.0),
            row("grok-3-mini", 0.3, 0.5),
            row("grok-3", 3.0, 15.0),
            row("grok-code-fast-1", 0.2, 1.5),
            row("gemini-3-pro", 2.0, 12.0),
            row("gemini-2.5-flash", 0.3, 2.5),
            row("gemini-2.5-pro", 1.25, 10.0),
        ],
    },
];

const SUFFIX_WORDS: &[&str] = &[
    "latest", "preview", "exp", "reasoning", "non", "chat", "multi", "agent", "customtools",
];

/// Whether `id` is the model `row` names, exactly or with a snapshot or variant suffix.
pub fn same_model(id: &str, row: &str) -> bool {
    let Some(rest) = id.strip_prefix(row) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(rest) = rest.strip_prefix('-') else {
        return false;
    };
    rest.split('-').all(|segment| {
        ((2..=8).contains(&segment.len()) && segment.bytes().all(|byte| byte.is_ascii_digit()))
            || SUFFIX_WORDS.contains(&segment)
    })
}

/// A `YYYY-MM-DD` date, when `text` is one.
pub fn civil_of(text: &str) -> Option<Civil> {
    let mut parts = text.trim().splitn(3, '-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    Some(Civil { year, month, day })
}

/// Whether `today` is `date` or later; an unreadable date is never reached.
pub fn on_or_after(today: Civil, date: &str) -> bool {
    civil_of(date).is_some_and(|date| {
        (today.year, today.month, today.day) >= (date.year, date.month, date.day)
    })
}

/// The oldest `checked` date among the blocks still published.
pub fn oldest_checked() -> &'static str {
    BLOCKS
        .iter()
        .filter(|block| block.listed)
        .map(|block| block.checked)
        .min()
        .unwrap_or(GOOGLE_CHECKED)
}

/// The published rate for a model, when there is one.
///
/// Takes the id as it is asked for or as the service reported it back. Who
/// published it is not which model it is, so `anthropic/claude-sonnet-5` and
/// `claude-sonnet-5` are the same row, the way `short_model` reads them.
pub fn rate_for(model: &str) -> Option<Rate> {
    rate_on(model, crate::dates::today())
}

/// The published rate for a model on `today`, when there is one.
pub fn rate_on(model: &str, today: Civil) -> Option<Rate> {
    let bare = bare(model);

    if bare.is_empty() {
        return None;
    }

    BLOCKS
        .iter()
        .flat_map(|block| block.rows.iter())
        .filter(|row| same_model(&bare, row.id))
        .max_by_key(|row| row.id.len())
        .map(|row| row.rate_on(today))
}

/// What a request cost in dollars, when its model has a known rate.
pub fn cost(model: &str, usage: Usage) -> Option<f64> {
    let rate = rate_for(model)?;
    Some((usage.input as f64 * rate.input + usage.output as f64 * rate.output) / 1_000_000.0)
}

/// The model without its publisher, lowercased.
fn bare(model: &str) -> String {
    let model = model.trim();
    let name = match model.rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => name,
        _ => model,
    };
    name.to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one the table is shaped around. `gpt-5` is a prefix of nearly the
    /// whole OpenAI block, and a first-match table would have priced every
    /// mini and nano as the flagship.
    #[test]
    fn the_longest_prefix_wins() {
        assert_eq!(rate_for("gpt-5-mini"), Some(rate(0.25, 2.0)));
        assert_eq!(rate_for("gpt-5"), Some(rate(1.25, 10.0)));
        assert_eq!(rate_for("claude-opus-4-6"), Some(rate(5.0, 25.0)));
        assert_eq!(rate_for("gemini-2.5-flash-lite"), Some(rate(0.1, 0.4)));
        assert_eq!(rate_for("grok-4.6"), Some(rate(2.0, 6.0)));
        assert_eq!(rate_for("grok-4"), Some(rate(3.0, 15.0)));
    }

    /// Who published it is not which model it is.
    #[test]
    fn a_publisher_prefix_is_not_part_of_the_name() {
        assert_eq!(
            rate_for("anthropic/claude-sonnet-5"),
            rate_for("claude-sonnet-5")
        );
        assert_eq!(rate_for("openai/gpt-5.2"), rate_for("gpt-5.2"));
        assert_eq!(rate_for("google/gemini-3-flash"), Some(rate(0.5, 3.0)));
    }

    /// A dated snapshot is the same model at the same price.
    #[test]
    fn a_dated_snapshot_matches_its_undated_row() {
        assert_eq!(
            rate_for("claude-sonnet-4-5-20250929"),
            Some(rate(3.0, 15.0))
        );
        assert_eq!(rate_for("GPT-4o-2024-08-06"), Some(rate(2.5, 10.0)));
    }

    /// A model on somebody's own machine, or one this has never heard of,
    /// is counted and not priced. Guessing would put a wrong number beside
    /// a dollar sign.
    #[test]
    fn a_model_nobody_priced_is_not_priced() {
        assert_eq!(rate_for("qwen3:9b"), None);
        assert_eq!(rate_for("huihui_ai/qwen3.5-abliterated:9b"), None);
        assert_eq!(rate_for("llama3.2"), None);
        assert_eq!(rate_for(""), None);
        assert_eq!(rate_for("something/"), None);
    }

    #[test]
    fn a_turn_is_priced_from_both_counts() {
        // A million in and a million out, at $2 and $6.
        let usage = Usage {
            input: 1_000_000,
            output: 1_000_000,
        };
        assert_eq!(cost("grok-4.6", usage), Some(8.0));

        // Small numbers stay small: a thousand in and a hundred out at
        // sonnet's rates is two tenths of a cent plus a tenth of a cent.
        let usage = Usage {
            input: 1_000,
            output: 100,
        };
        let cost = cost("claude-sonnet-5", usage).expect("priced");
        assert!((cost - 0.003).abs() < 1e-9, "{cost}");

        assert_eq!(cost_of_unknown(), None);
    }

    fn cost_of_unknown() -> Option<f64> {
        cost(
            "qwen3:9b",
            Usage {
                input: 5,
                output: 5,
            },
        )
    }

    /// Two rows for one model would make the price depend on table order.
    #[test]
    fn no_model_is_listed_twice() {
        let mut seen = std::collections::HashSet::new();
        for row in BLOCKS.iter().flat_map(|block| block.rows.iter()) {
            assert!(seen.insert(row.id), "{} is listed twice", row.id);
        }
    }

    /// A rate of nothing is a missing row, not a free model.
    #[test]
    fn every_row_names_a_price() {
        for row in BLOCKS.iter().flat_map(|block| block.rows.iter()) {
            let later = row.from.map(|(_, later)| later).unwrap_or(row.rate);
            for rate in [row.rate, later] {
                assert!(rate.input > 0.0 && rate.output > 0.0, "{} is free", row.id);
            }
        }
    }

    const DAY: Civil = Civil { year: 2026, month: 12, day: 16 };

    #[test]
    fn a_newer_version_never_inherits_its_parents_price() {
        for id in ["gpt-5.7", "grok-4.8", "claude-opus-5-7", "gemini-3.8-flash-lite"] {
            assert_eq!(rate_on(id, DAY), None, "{id} was priced");
        }
        assert_eq!(rate_on("grok-4.7", DAY), Some(rate(2.0, 6.0)));
        assert_eq!(rate_on("claude-opus-5-5", DAY), Some(rate(4.0, 20.0)));
    }

    #[test]
    fn no_longer_sold_rows_still_price() {
        assert_eq!(rate_on("gpt-5", DAY), Some(rate(1.25, 10.0)));
        assert_eq!(rate_on("grok-4", DAY), Some(rate(3.0, 15.0)));
        assert_eq!(rate_on("gemini-2.5-pro", DAY), Some(rate(1.25, 10.0)));
        assert!(BLOCKS.iter().filter(|block| !block.listed).all(|block| block.name == "NO_LONGER_SOLD"));
        assert_eq!(oldest_checked(), "2026-12-16");
    }

    #[test]
    fn snapshot_and_variant_suffixes_keep_their_row() {
        assert_eq!(rate_on("grok-4.20-0309-reasoning", DAY), Some(rate(1.25, 2.5)));
        assert_eq!(rate_on("grok-4-fast-non-reasoning", DAY), Some(rate(0.2, 0.5)));
        assert_eq!(rate_on("gemini-3-flash-preview", DAY), Some(rate(0.5, 3.0)));
        assert_eq!(rate_on("claude-sonnet-4-5-20250929", DAY), Some(rate(3.0, 15.0)));
        assert_eq!(rate_on("gpt-4o-2024-08-06", DAY), Some(rate(2.5, 10.0)));
    }

    #[test]
    fn flash_doubles_on_the_first_of_january() {
        let last = Civil { year: 2026, month: 12, day: 31 };
        let first = Civil { year: 2027, month: 1, day: 1 };
        assert_eq!(rate_on("gemini-3.8-flash", last), Some(rate(0.75, 3.75)));
        assert_eq!(rate_on("gemini-3.8-flash", first), Some(rate(1.5, 7.5)));
        assert_eq!(rate_on("gemini-3.5-flash", first), Some(rate(1.5, 7.5)));
        assert_eq!(rate_on("gemini-3.5-flash-lite", first), Some(rate(0.3, 2.5)));
    }
}
