//! What a query asks for beyond a name: `ext:`, `size:`, `date:` and `content:`.
//!
//! Moved without change from `flashrail-core`'s `catalog.rs`. [`Filters::allows`] takes the
//! entry's facts as numbers instead of the catalog's slot, so every holder of an entry judges
//! it with the same code.

// --------------------------------------------------- asking for more than a name

/// A range of numbers a slot has to fall inside, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Between {
    low: u32,
    high: u32,
}

impl Between {
    fn holds(&self, value: u32) -> bool {
        value >= self.low && value <= self.high
    }
}

/// What a query asked for beyond a name.
///
/// `ext:rs`, `size:>1mb` and `date:week`, which narrow a search rather than
/// being one. Everything here is compared against numbers and bytes already in
/// the index, so a filter is a handful of integer comparisons per candidate and
/// never a question put to the disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// Extensions, lower case and without the dot. Any one of them will do.
    ext: Vec<String>,
    /// Size in kibibytes.
    size: Option<Between>,
    /// Last written, in seconds since the epoch.
    modified: Option<Between>,
    /// Words to look for inside the file itself.
    ///
    /// Unlike the three above, this cannot be answered from the index: the
    /// index holds names. It is carried here so one parser reads every
    /// operator, and applied by `flashrail_core::content` after the name search has
    /// narrowed the field to something worth opening.
    content: Option<String>,
}

impl Filters {
    /// Whether the query narrowed anything, which is the ordinary case.
    ///
    /// Hoisted out of the per-candidate loop by the caller: typing does not pay
    /// for operators beyond one bool.
    pub fn asked_for_nothing(&self) -> bool {
        self.ext.is_empty()
            && self.size.is_none()
            && self.modified.is_none()
            && self.content.is_none()
    }

    /// What to look for inside a file, when the query asked for that.
    ///
    /// Deliberately not part of [`Self::allows`], which runs once per
    /// candidate against numbers the index already holds. Opening a file is
    /// not that, and doing it there would put a disk read on the keystroke
    /// path for every entry in the index.
    pub fn content(&self) -> Option<&str> {
        self.content.as_deref()
    }

    /// Whether one indexed file answers what was asked: `is_dir`, its size in kibibytes
    /// rounded up and its write time in seconds since the epoch, and its name.
    pub fn allows(&self, is_dir: bool, kib: u32, modified: u32, name: &str) -> bool {
        if let Some(size) = self.size {
            // A directory has no size worth comparing, so asking about size is
            // asking about files.
            if is_dir || !size.holds(kib) {
                return false;
            }
        }

        if let Some(window) = self.modified {
            if !window.holds(modified) {
                return false;
            }
        }

        if !self.ext.is_empty() && !self.ext.iter().any(|want| has_extension(name, want)) {
            return false;
        }

        true
    }
}

/// Whether a file name ends in one particular extension.
///
/// Written out rather than going through `Path`, because this runs once per
/// candidate and `Path::extension` on a borrowed name would allocate nothing
/// but would still walk the name twice. A dot at the start does not count:
/// `.gitignore` has no extension, it has a name beginning with a dot.
fn has_extension(name: &str, want: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };

    dot != 0 && name[dot + 1..].eq_ignore_ascii_case(want)
}

/// Splits a typed query into the text to match on and what it asked to narrow.
///
/// # What this costs a query with no operator in it
///
/// One scan for a colon, and then nothing. A query without one is handed back
/// **borrowed**, so the ordinary keystroke allocates nothing here and the
/// search that follows is the search that was there before. A query that has a
/// colon but no operator, which is what `C:\work` is, costs a walk over its
/// words and still allocates nothing.
///
/// The allocation only happens once a term is actually taken out, because that
/// is the only case where the remaining text is not a piece of the input.
pub fn operators(query: &str) -> (std::borrow::Cow<'_, str>, Filters) {
    operators_at(query, now())
}

/// The same, with the clock passed in.
///
/// Split out because `date:week` means "the last seven days" and a test that
/// asks what today is cannot say what the answer should be. This is the same
/// shape as `verdict` in `files`: the rule is worth pinning down, and the fact
/// about this particular moment is not part of it.
pub fn operators_at(query: &str, now: u32) -> (std::borrow::Cow<'_, str>, Filters) {
    let mut filters = Filters::default();

    // Every operator has one, so a query without one cannot contain any, and
    // this is the whole of what ordinary typing pays.
    if !query.contains(':') {
        return (std::borrow::Cow::Borrowed(query), filters);
    }

    // Built only once something has actually been taken out. Until then the
    // input is still the answer and copying it would be work for nothing.
    let mut kept: Option<String> = None;

    for term in query.split_whitespace() {
        if read_operator(term, now, &mut filters) {
            if kept.is_none() {
                // What came before the first operator, which is a piece of the
                // input and so is copied once rather than word by word.
                let from = term.as_ptr() as usize - query.as_ptr() as usize;
                kept = Some(query[..from].trim_end().to_string());
            }

            continue;
        }

        if let Some(text) = kept.as_mut() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(term);
        }
    }

    match kept {
        Some(text) => (std::borrow::Cow::Owned(text), filters),
        None => (std::borrow::Cow::Borrowed(query), filters),
    }
}

/// Reads one word as an operator, saying whether it was one.
///
/// A word with a name this understands but a value it does not is **not** an
/// operator, so it stays in the query as text. That is what makes typing one
/// letter at a time behave: `size:` and `size:>` on the way to `size:>1mb`
/// match nothing rather than suddenly listing every file on the machine.
fn read_operator(term: &str, now: u32, into: &mut Filters) -> bool {
    let Some((name, value)) = term.split_once(':') else {
        return false;
    };

    if value.is_empty() {
        return false;
    }

    match name.to_ascii_lowercase().as_str() {
        "ext" => match read_extensions(value) {
            Some(mut found) => {
                into.ext.append(&mut found);
                true
            }
            None => false,
        },
        "size" => match read_size(value) {
            Some(range) => {
                into.size = Some(both_of(into.size, range));
                true
            }
            None => false,
        },
        "date" => match read_date(value, now) {
            Some(range) => {
                into.modified = Some(both_of(into.modified, range));
                true
            }
            None => false,
        },
        // The first one wins. A second is left in the query as text, which is
        // the same answer the others give to a value they cannot read: a word
        // that was not taken out is a word to match names on.
        "content" => match into.content {
            Some(_) => false,
            None => {
                into.content = Some(value.to_string());
                true
            }
        },
        _ => false,
    }
}

/// Two of the same operator mean both, not the last one.
///
/// `size:>1mb size:<4mb` is the only way to write a band, since one term
/// carries one comparison. Taking the last would make the first silently
/// nothing, which is worse than a narrow answer.
fn both_of(had: Option<Between>, now: Between) -> Between {
    match had {
        Some(before) => Between {
            low: before.low.max(now.low),
            high: before.high.min(now.high),
        },
        None => now,
    }
}

/// `ext:rs` or `ext:.rs` or `ext:rs,md`.
fn read_extensions(value: &str) -> Option<Vec<String>> {
    let found: Vec<String> = value
        .split(',')
        .map(|one| one.trim().trim_start_matches('.'))
        .filter(|one| !one.is_empty())
        .map(|one| one.to_ascii_lowercase())
        .collect();

    (!found.is_empty()).then_some(found)
}

/// `size:>1mb`, `size:<=500kb`, `size:1gb`.
///
/// A bare value reads as "at least", which is not what a whole-volume indexer
/// means by it: there, `size:1mb` is a file of exactly that many bytes.
/// Deliberately different, because an exact byte count is a thing nobody knows
/// and so a thing nobody is searching for, and answering nothing to somebody
/// who typed `size:100mb` looking for the big files is a worse default than
/// answering the big files.
fn read_size(value: &str) -> Option<Between> {
    let (compare, rest) = comparator(value);
    let kib = read_bytes(rest)?.div_ceil(1024);
    // Held as a `u32` of kibibytes, so a threshold past four terabytes is the
    // largest thing the index can describe rather than a wrap to nothing.
    let kib = u32::try_from(kib).unwrap_or(u32::MAX);

    Some(match compare {
        Compare::More => Between {
            low: kib.saturating_add(1),
            high: u32::MAX,
        },
        Compare::AtLeast => Between {
            low: kib,
            high: u32::MAX,
        },
        Compare::Less => Between {
            low: 0,
            high: kib.saturating_sub(1),
        },
        Compare::AtMost => Between { low: 0, high: kib },
        Compare::Exactly => Between {
            low: kib,
            high: kib,
        },
    })
}

/// How a value is being compared, and what is left of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compare {
    More,
    AtLeast,
    Less,
    AtMost,
    Exactly,
}

fn comparator(value: &str) -> (Compare, &str) {
    for (mark, compare) in [
        (">=", Compare::AtLeast),
        ("<=", Compare::AtMost),
        (">", Compare::More),
        ("<", Compare::Less),
        ("=", Compare::Exactly),
    ] {
        if let Some(rest) = value.strip_prefix(mark) {
            return (compare, rest);
        }
    }

    // Nothing said, so "at least". See [`read_size`].
    (Compare::AtLeast, value)
}

/// A number with an optional unit, in bytes.
///
/// Binary units, because that is what Windows shows in a file's properties and
/// what somebody comparing against a size they read there means.
fn read_bytes(value: &str) -> Option<u64> {
    let value = value.trim();
    let digits = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());

    let number: u64 = value.get(..digits)?.parse().ok()?;

    let scale = match value[digits..].trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1u64,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        "t" | "tb" | "tib" => 1024u64 * 1024 * 1024 * 1024,
        _ => return None,
    };

    number.checked_mul(scale)
}

/// `date:today`, `date:week`, `date:7d`, `date:6h`.
///
/// Always "written within the last so long", and never a comparison. A `>` on a
/// duration reads two ways round: greater than seven days could be the date or
/// the age, and the two mean opposite sets of files. One meaning is better than
/// a coin toss.
///
/// The windows roll from now rather than falling on calendar boundaries, so
/// `date:today` is the last twenty-four hours rather than since midnight.
/// Midnight needs the machine's timezone, which needs a date library this does
/// not have, and the difference is never the difference between finding a file
/// and not.
fn read_date(value: &str, now: u32) -> Option<Between> {
    let value = value.trim().to_ascii_lowercase();

    let seconds: u64 = match value.as_str() {
        "today" => 24 * 60 * 60,
        "week" => 7 * 24 * 60 * 60,
        "month" => 30 * 24 * 60 * 60,
        "year" => 365 * 24 * 60 * 60,
        _ => {
            let digits = value
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(value.len());

            let number: u64 = value.get(..digits)?.parse().ok()?;

            let scale = match &value[digits..] {
                "h" => 60 * 60,
                "d" => 24 * 60 * 60,
                "w" => 7 * 24 * 60 * 60,
                "m" => 30 * 24 * 60 * 60,
                "y" => 365 * 24 * 60 * 60,
                _ => return None,
            };

            number.checked_mul(scale)?
        }
    };

    let ago = u32::try_from(seconds).unwrap_or(u32::MAX);

    Some(Between {
        low: now.saturating_sub(ago),
        // Not `now`. A clock that has been put back, or a file copied off a
        // machine an hour ahead, leaves a write time in the future, and those
        // are the most recently written things there are.
        high: u32::MAX,
    })
}

/// Now, in seconds since the epoch.
pub fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|since| u32::try_from(since.as_secs()).unwrap_or(u32::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------ asking for more

    /// What an operator costs a query that does not use one.
    ///
    /// This is the whole guard. `ext:` is three characters somebody types on
    /// the way to something else, and the parser runs on every keystroke
    /// whether or not one is there. A query with no colon in it is handed
    /// **back**, not copied: the `Cow` is borrowed and points at the very bytes
    /// that came in, so the ordinary keystroke allocates nothing here and
    /// splits nothing.
    #[test]
    fn a_query_with_no_operator_in_it_is_not_even_copied() {
        for typed in [
            "budget",
            "quarterly budget report",
            "",
            "   spaced out   ",
            "*.json",
        ] {
            let (asked, filters) = operators_at(typed, 1_700_000_000);

            assert!(
                matches!(asked, std::borrow::Cow::Borrowed(_)),
                "{typed:?} was copied when nothing was taken out of it"
            );
            assert!(
                std::ptr::eq(asked.as_ptr(), typed.as_ptr()),
                "{typed:?} came back as different bytes"
            );
            assert!(filters.asked_for_nothing());
        }
    }

    /// And a colon on its own is not an operator either.
    ///
    /// `C:\work` is a thing people type into a launcher. It reaches the slow
    /// half of the parser, because the only cheap way to rule a query out is
    /// the colon, but it still comes back borrowed and narrowing nothing.
    #[test]
    fn a_drive_letter_is_not_an_operator() {
        for typed in [r"C:\work", "notes: a list", "colour:red", "12:30"] {
            let (asked, filters) = operators_at(typed, 1_700_000_000);

            assert!(
                std::ptr::eq(asked.as_ptr(), typed.as_ptr()),
                "{typed:?} was rewritten"
            );
            assert!(filters.asked_for_nothing(), "{typed:?} narrowed something");
        }
    }

    /// The parse is not allowed to become the expensive part of typing.
    ///
    /// A generous ceiling rather than a tight one: this runs in a debug build
    /// on whatever machine happens to be free. It is here to catch the ordinary
    /// path growing a `to_lowercase` or a `split`, which would be orders away
    /// from this, not to measure the machine.
    #[test]
    fn parsing_an_ordinary_query_is_not_where_a_keystroke_goes() {
        const ROUNDS: usize = 100_000;

        let began = std::time::Instant::now();
        for _ in 0..ROUNDS {
            let asked = operators_at(std::hint::black_box("quarterly budget report"), 0);
            std::hint::black_box(asked);
        }
        let took = began.elapsed();

        assert!(
            took < std::time::Duration::from_millis(250),
            "{ROUNDS} parses took {took:?}, which is work a keystroke should not be doing"
        );
    }

    #[test]
    fn an_extension_is_taken_out_of_the_query() {
        let (asked, filters) = operators_at("budget ext:pdf", 1_700_000_000);

        assert_eq!(asked, "budget");
        assert_eq!(filters.ext, vec!["pdf".to_string()]);
        assert!(filters.size.is_none());
        assert!(filters.modified.is_none());
    }

    #[test]
    fn an_operator_may_come_first_or_last_or_in_the_middle() {
        for typed in [
            "ext:pdf budget report",
            "budget ext:pdf report",
            "budget report ext:pdf",
        ] {
            let (asked, filters) = operators_at(typed, 1_700_000_000);
            assert_eq!(asked, "budget report", "{typed:?}");
            assert_eq!(filters.ext, vec!["pdf".to_string()], "{typed:?}");
        }
    }

    #[test]
    fn an_extension_may_be_written_with_a_dot_or_as_a_list() {
        for typed in ["ext:.rs", "ext:RS"] {
            let (_, filters) = operators_at(&format!("code {typed}"), 0);
            assert_eq!(filters.ext, vec!["rs".to_string()], "{typed:?}");
        }

        let (_, filters) = operators_at("photo ext:png,jpg,.JPEG", 0);
        assert_eq!(
            filters.ext,
            vec!["png".to_string(), "jpg".to_string(), "jpeg".to_string()]
        );
    }

    #[test]
    fn a_size_reads_its_comparator_and_its_unit() {
        // Binary units, because that is what a file's properties dialog shows.
        assert_eq!(read_bytes("1mb"), Some(1024 * 1024));
        assert_eq!(read_bytes("1MiB"), Some(1024 * 1024));
        assert_eq!(read_bytes("512"), Some(512));
        assert_eq!(read_bytes("2 gb"), Some(2 * 1024 * 1024 * 1024));
        assert_eq!(read_bytes("big"), None);
        assert_eq!(read_bytes("4pb"), None);

        // Held in kibibytes, so a megabyte is 1024 of them.
        assert_eq!(
            read_size(">1mb"),
            Some(Between {
                low: 1025,
                high: u32::MAX
            })
        );
        assert_eq!(
            read_size(">=1mb"),
            Some(Between {
                low: 1024,
                high: u32::MAX
            })
        );
        assert_eq!(read_size("<1mb"), Some(Between { low: 0, high: 1023 }));
        assert_eq!(read_size("<=1mb"), Some(Between { low: 0, high: 1024 }));
        assert_eq!(
            read_size("=1mb"),
            Some(Between {
                low: 1024,
                high: 1024
            })
        );

        // Nothing said means at least, which is what somebody typing
        // `size:100mb` looking for the big files means.
        assert_eq!(read_size("1mb"), read_size(">=1mb"));
    }

    /// A half-typed operator is text, not an operator that matches everything.
    ///
    /// `size:>1mb` is typed one character at a time and passes through `size:`
    /// and `size:>` on the way. If those parsed as "any size" the list would
    /// flash the whole index for two keystrokes.
    #[test]
    fn a_half_typed_operator_stays_in_the_query() {
        for typed in [
            "size:", "size:>", "size:>x", "ext:", "ext:.", "date:", "date:3",
        ] {
            let (asked, filters) = operators_at(typed, 1_700_000_000);

            assert_eq!(asked, typed, "{typed:?} was taken out of the query");
            assert!(
                filters.asked_for_nothing(),
                "{typed:?} narrowed something before it was finished"
            );
        }
    }

    #[test]
    fn a_date_window_rolls_back_from_now() {
        let now = 1_700_000_000u32;
        let day = 24 * 60 * 60;

        let (asked, filters) = operators_at("notes date:week", now);
        assert_eq!(asked, "notes");
        assert_eq!(
            filters.modified,
            Some(Between {
                low: now - 7 * day,
                high: u32::MAX
            })
        );

        assert_eq!(read_date("today", now), read_date("1d", now));
        assert_eq!(read_date("month", now), read_date("30d", now));
        assert_eq!(read_date("year", now), read_date("365d", now));
        assert_eq!(
            read_date("6h", now),
            Some(Between {
                low: now - 6 * 60 * 60,
                high: u32::MAX
            })
        );

        // Not "up to now". A file copied off a machine an hour ahead has a
        // write time in the future, and it is the newest thing there is.
        assert_eq!(
            read_date("today", now).map(|window| window.high),
            Some(u32::MAX)
        );
    }

    #[test]
    fn two_of_the_same_operator_narrow_rather_than_replace() {
        // The only way to write a band, since one term carries one comparison.
        let (asked, filters) = operators_at("log size:>1mb size:<4mb", 0);

        assert_eq!(asked, "log");
        assert_eq!(
            filters.size,
            Some(Between {
                low: 1025,
                high: 4095
            })
        );
    }

    #[test]
    fn a_dot_at_the_start_of_a_name_is_not_an_extension() {
        // `.gitignore` is a name that begins with a dot, not a file of type
        // "gitignore". Matching it would make `ext:` answer things nobody
        // asked about.
        assert!(!has_extension(".gitignore", "gitignore"));
        assert!(has_extension("notes.md", "md"));
        assert!(has_extension("NOTES.MD", "md"));
        assert!(has_extension("archive.tar.gz", "gz"));
        assert!(!has_extension("archive.tar.gz", "tar"));
        assert!(!has_extension("Makefile", "makefile"));
    }
}
