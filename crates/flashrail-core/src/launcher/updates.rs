//! The extension-updates row on the root list while a batch runs and after it ends (v0.4.8's
//! `extensionUpdates.ts` words, `store.ts` progress, and the page's row state).
//!
//! Pressing the row applies what can be applied and stays; while a batch runs a press does
//! nothing; once every extension left is waiting for a decision, a press opens the store on
//! them instead. The batch's words and its bar come from `flashrail://extension-updates` and,
//! while it runs, `store:install`.

use crate::extension_install::Progress;
use crate::store::updates::{Doing, Standing};

/// How much of the bar the download is worth.
pub const FETCH_SHARE: f32 = 0.34;

/// A list of titles as a person would say it.
pub fn said(titles: &[String]) -> String {
    match titles {
        [] => String::new(),
        [one] => one.clone(),
        [first, second] => format!("{first} and {second}"),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What a finished batch has to report, short and long: what could not be updated and what
/// waits because it asks for more than before.
fn settled(standing: &Standing) -> (String, String) {
    let mut lines = Vec::new();
    let mut detail = Vec::new();
    match standing.failed.as_slice() {
        [] => {}
        [one] => {
            let parts: Vec<&str> = one
                .why
                .split('\n')
                .map(str::trim)
                .filter(|it| !it.is_empty())
                .collect();
            lines.push(match parts.first() {
                Some(first) => format!("{}: {first}", one.title),
                None => format!("{} could not be updated.", one.title),
            });
            if parts.len() > 1 {
                detail.push(format!("{}: {}", one.title, one.why.trim()));
            }
        }
        several => {
            let titles: Vec<String> = several.iter().map(|it| it.title.clone()).collect();
            lines.push(format!("{} could not be updated.", said(&titles)));
            for one in several {
                detail.push(format!("{}: {}", one.title, one.why.trim()));
            }
        }
    }
    if !standing.asking.is_empty() {
        lines.push(if standing.asking.len() == 1 {
            format!(
                "{} asks for more than before. Enter to review it.",
                standing.asking[0]
            )
        } else {
            format!(
                "{} ask for more than before. Enter to review them.",
                said(&standing.asking)
            )
        });
        detail.push(format!(
            "{} reach something they were not granted, so they are waiting for you in the store.",
            said(&standing.asking)
        ));
    }
    let text = lines.join(" ");
    let detail = if detail.is_empty() {
        String::new()
    } else {
        std::iter::once(text.clone())
            .chain(detail)
            .collect::<Vec<_>>()
            .join(" ")
    };
    (text, detail)
}

/// The sentence for what is happening or just happened, or nothing worth saying.
pub fn words(standing: &Standing) -> Option<String> {
    if let Doing::Applying { title, done, total } = &standing.doing {
        return Some(if *total == 1 {
            format!("Updating {title}")
        } else {
            format!("Updating {title}, {done} of {total}")
        });
    }
    Some(settled(standing).0).filter(|text| !text.is_empty())
}

/// The whole of what the last batch left, for a hover; empty when the line says it all.
pub fn detail(standing: &Standing) -> String {
    settled(standing).1
}

/// One line for an install's progress, or nothing worth saying.
pub fn progress_line(progress: &Progress) -> String {
    match progress {
        Progress::Fetching { total: 0, .. } => "Fetching".to_string(),
        Progress::Fetching { done, total } => format!("Fetching {done} of {total} files"),
        Progress::Building {
            command,
            done,
            total,
        } => format!("Building {command} ({done} of {total})"),
        Progress::Dependencies { said } | Progress::Bundling { said } => {
            // npm and esbuild print blank lines and bars; punctuation is worse than the last word.
            let said = said.trim();
            if said.chars().count() < 3 {
                String::new()
            } else if matches!(progress, Progress::Dependencies { .. }) {
                format!("Dependencies: {said}")
            } else {
                said.to_string()
            }
        }
    }
}

/// How far along an install is, from nothing to one, or `None` where only lines are known.
pub fn progress_fraction(progress: &Progress) -> Option<f32> {
    let part = |done: usize, total: usize| {
        if total == 0 {
            0.0
        } else {
            done as f32 / total as f32
        }
    };
    match progress {
        Progress::Fetching { done, total } => Some(part(*done, *total) * FETCH_SHARE),
        Progress::Building { done, total, .. } => {
            Some(FETCH_SHARE + part(*done, *total) * (1.0 - FETCH_SHARE))
        }
        _ => None,
    }
}

/// How much of a bar's track the sweeping piece is, and how long each sweep takes.
pub const SWEEP_SHARE: f32 = 0.4;
pub const SWEEP_PERIOD_MS: u128 = 1_400;

/// How opaque the whole track is drawn while the bar stands still (v0.4.8's
/// `prefers-reduced-motion` rule).
pub const STILL_ALPHA: f32 = 0.4;

/// The bar's drawn piece on a track `track` wide: where it starts, how wide it is, and its
/// opacity. With a figure the piece is filled that far from the left; with none it sweeps across
/// every [`SWEEP_PERIOD_MS`], each sweep eased on `--ease`, `since` into the batch; and `still`
/// (less motion asked for, or behind another window) draws the whole track at [`STILL_ALPHA`],
/// which asks for no frame.
pub fn bar_piece(
    track: f32,
    far: Option<f32>,
    still: bool,
    since: std::time::Duration,
) -> (f32, f32, f32) {
    match far {
        Some(far) => (0.0, track * far.clamp(0.0, 1.0), 1.0),
        None if still => (0.0, track, STILL_ALPHA),
        None => {
            let width = track * SWEEP_SHARE;
            let p = crate::launcher::motion::ease(
                (since.as_millis() % SWEEP_PERIOD_MS) as f32 / SWEEP_PERIOD_MS as f32,
            );
            (width * (-1.0 + 3.5 * p), width, 1.0)
        }
    }
}

/// What a press on the row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// A batch runs: nothing.
    Nothing,
    /// Every one left waits for a decision: the store, on them.
    Store,
    /// Apply what can be applied, and stay.
    Apply,
}

/// The row's state while a batch runs and after it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Updating {
    /// A batch is running: the row shows progress rather than acting as a button.
    pub running: bool,
    /// The running batch's line.
    pub line: String,
    /// How far the running install is, when it can say.
    pub far: Option<f32>,
    /// What the last batch left to say.
    pub outcome: String,
    /// The rest of it, for a hover.
    pub detail: String,
    /// Every extension left needs looking at, so a press opens the store.
    pub parked: bool,
}

impl Updating {
    /// The row pressed. An apply marks the batch running before any event says so.
    pub fn pressed(&mut self) -> Press {
        if self.running {
            return Press::Nothing;
        }
        if self.parked {
            return Press::Store;
        }
        self.running = true;
        self.line.clear();
        self.far = None;
        Press::Apply
    }

    /// The press's own work was refused or ended before the batch could say so (the core
    /// stopping, or a panic): no standing is coming, so the row is a row again, not running.
    pub fn refused(&mut self) {
        self.running = false;
        self.line.clear();
        self.far = None;
    }

    /// The standing changed.
    pub fn standing(&mut self, standing: &Standing) {
        self.running = matches!(standing.doing, Doing::Applying { .. });
        if self.running {
            self.outcome.clear();
            self.detail.clear();
            self.line = words(standing).unwrap_or_default();
        } else {
            self.line.clear();
            self.far = None;
            self.outcome = words(standing).unwrap_or_default();
            self.parked =
                !standing.asking.is_empty() && standing.asking.len() >= standing.behind.len();
            self.detail = detail(standing);
        }
    }

    /// The store's install said how far it is; read only while a batch runs.
    pub fn install(&mut self, progress: &Progress) {
        if !self.running {
            return;
        }
        let line = progress_line(progress);
        if !line.is_empty() {
            self.line = line;
        }
        if let Some(far) = progress_fraction(progress) {
            self.far = Some(far);
        }
    }

    /// Whether the row draws a second line under its title.
    pub fn stacked(&self) -> bool {
        self.running || !self.outcome.is_empty()
    }

    /// What a pointer resting on the second line shows once a batch has ended: the whole of
    /// what it left, or the line itself when there is no more; nothing while a batch runs.
    pub fn hint(&self) -> &str {
        if self.running {
            ""
        } else if !self.detail.is_empty() {
            &self.detail
        } else {
            &self.outcome
        }
    }

    /// The second line's words: while a batch runs, its line, or "Updating" until it has one.
    pub fn under(&self) -> &str {
        if self.running {
            if self.line.is_empty() {
                "Updating"
            } else {
                &self.line
            }
        } else {
            &self.outcome
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::updates::Failure;

    /// A bar of 128: filled as far as it has got, still at 0.4 across the whole track when it
    /// cannot say, and otherwise a 40 % piece that starts off the left edge and ends off the right.
    #[test]
    fn a_bar_is_filled_still_or_swept() {
        use std::time::Duration;
        let at = |far, still, ms| bar_piece(128.0, far, still, Duration::from_millis(ms));
        assert_eq!(at(Some(0.5), false, 0), (0.0, 64.0, 1.0));
        assert_eq!(at(Some(7.0), true, 0), (0.0, 128.0, 1.0), "a figure past one fills the track");
        assert_eq!(at(None, true, 500), (0.0, 128.0, 0.4), "still: the whole track at 0.4");
        let (left, width, alpha) = at(None, false, 0);
        assert!((left + 51.2).abs() < 0.01 && (width - 51.2).abs() < 0.01 && alpha == 1.0);
        let (left, _, _) = at(None, false, 1_399);
        assert!(left > 120.0, "the sweep ends off the right: {left}");
        assert_eq!(at(None, false, 1_400), at(None, false, 0), "each sweep begins again");
    }

    fn applying(title: &str, done: usize, total: usize) -> Standing {
        Standing {
            doing: Doing::Applying {
                title: title.to_string(),
                done,
                total,
            },
            ..Standing::default()
        }
    }

    /// v0.4.8's words: a running batch names the one being applied, a finished one says what
    /// failed and what waits, and a batch where everything worked says nothing.
    #[test]
    fn the_rows_words_are_v048s() {
        assert_eq!(
            words(&applying("Git", 0, 1)).as_deref(),
            Some("Updating Git")
        );
        assert_eq!(
            words(&applying("Git", 1, 3)).as_deref(),
            Some("Updating Git, 1 of 3")
        );
        assert_eq!(words(&Standing::default()), None);
        let failed = |title: &str, why: &str| Failure {
            title: title.to_string(),
            why: why.to_string(),
        };
        let one = Standing {
            failed: vec![failed("Git", "npm was not found\nInstall Node")],
            ..Standing::default()
        };
        assert_eq!(words(&one).as_deref(), Some("Git: npm was not found"));
        assert_eq!(
            detail(&one),
            "Git: npm was not found Git: npm was not found\nInstall Node"
        );
        let silent = Standing {
            failed: vec![failed("Git", "  ")],
            ..Standing::default()
        };
        assert_eq!(words(&silent).as_deref(), Some("Git could not be updated."));
        let both = Standing {
            failed: vec![failed("A", "x"), failed("B", "y"), failed("C", "z")],
            asking: vec!["D".to_string()],
            ..Standing::default()
        };
        assert_eq!(
            words(&both).as_deref(),
            Some(
                "A, B and C could not be updated. D asks for more than before. Enter to review it."
            )
        );
        assert_eq!(said(&["A".to_string(), "B".to_string()]), "A and B");
    }

    /// The install's line and its share of the bar: fetching the first third, building the rest,
    /// npm's and esbuild's own lines with no position.
    #[test]
    fn an_installs_progress_reads_as_v048s() {
        assert_eq!(
            progress_line(&Progress::Fetching { done: 0, total: 0 }),
            "Fetching"
        );
        assert_eq!(
            progress_line(&Progress::Fetching { done: 3, total: 9 }),
            "Fetching 3 of 9 files"
        );
        assert_eq!(
            progress_line(&Progress::Dependencies {
                said: " added 4 ".into()
            }),
            "Dependencies: added 4"
        );
        assert_eq!(progress_line(&Progress::Bundling { said: "--".into() }), "");
        assert_eq!(
            progress_fraction(&Progress::Fetching { done: 1, total: 2 }),
            Some(0.17)
        );
        let built = progress_fraction(&Progress::Building {
            command: "index".into(),
            done: 1,
            total: 1,
        });
        assert!(
            built.is_some_and(|far| (far - 1.0).abs() < 1e-6),
            "{built:?}"
        );
        assert_eq!(
            progress_fraction(&Progress::Dependencies { said: "x".into() }),
            None
        );
    }

    /// A press applies and stays; pressed again while running it does nothing; once every one
    /// left asks for more, a press opens the store; the bar reads the install only while running.
    #[test]
    fn a_press_applies_waits_or_opens_the_store() {
        let mut row = Updating::default();
        row.install(&Progress::Fetching { done: 1, total: 2 });
        assert_eq!(
            row.far, None,
            "an install nobody pressed for is not this row's"
        );
        assert_eq!(row.pressed(), Press::Apply);
        assert!(row.running && row.stacked());
        assert_eq!(
            row.under(),
            "Updating",
            "the line before the batch's first word, as v0.4.8's `working.line || \"Updating\"`"
        );
        assert_eq!(row.pressed(), Press::Nothing);
        row.refused();
        assert!(!row.running, "a refused press left the row running");
        assert_eq!(
            row.pressed(),
            Press::Apply,
            "a refused press can be pressed again"
        );
        row.standing(&applying("Git", 0, 2));
        assert_eq!(row.under(), "Updating Git, 0 of 2");
        row.install(&Progress::Fetching { done: 1, total: 2 });
        assert_eq!(row.under(), "Fetching 1 of 2 files");
        assert_eq!(row.far, Some(0.17));
        let parked = Standing {
            behind: Vec::new(),
            asking: vec!["Git".to_string()],
            ..Standing::default()
        };
        row.standing(&parked);
        assert!(!row.running && row.parked);
        assert_eq!(row.far, None);
        assert_eq!(
            row.under(),
            "Git asks for more than before. Enter to review it."
        );
        assert_eq!(row.pressed(), Press::Store);
        row.standing(&Standing::default());
        assert!(
            !row.stacked(),
            "a batch where everything worked leaves nothing to say"
        );
    }

    /// The second line's tooltip once a batch has ended: the whole of what failed, or the line
    /// itself; nothing while a batch runs.
    #[test]
    fn the_second_lines_tooltip_is_the_whole_of_what_a_batch_left() {
        let mut row = Updating::default();
        row.standing(&Standing {
            failed: vec![Failure {
                title: "Git".to_string(),
                why: "npm was not found\nInstall Node".to_string(),
            }],
            ..Standing::default()
        });
        assert_eq!(row.under(), "Git: npm was not found");
        assert_eq!(
            row.hint(),
            "Git: npm was not found Git: npm was not found\nInstall Node"
        );
        row.standing(&Standing {
            failed: vec![Failure {
                title: "Git".to_string(),
                why: "npm was not found".to_string(),
            }],
            ..Standing::default()
        });
        assert_eq!(
            row.hint(),
            "Git: npm was not found",
            "with no more to say, the line itself"
        );
        row.standing(&applying("Git", 0, 1));
        assert_eq!(row.hint(), "", "a running batch has no tooltip");
    }
}
