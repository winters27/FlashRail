//! What a query asks for beyond a name: `ext:`, `.ext`, `*.ext`, `kind:`, `path:`, `size:`,
//! `date:`, `dm:` and `content:`.
//!
//! [`Filters::allows`] takes the entry's facts as numbers instead of the catalog's slot, so
//! every holder of an entry judges it with the same code; callers that have the settled full
//! path call [`Filters::allows_file`] so `path:` is honored, while [`Filters::allows`] refuses
//! any query carrying `path:` rather than ignoring it.

// --------------------------------------------------- asking for more than a name

/// A range of numbers a slot has to fall inside, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Between {
    pub low: u32,
    pub high: u32,
}

impl Between {
    pub fn holds(&self, value: u32) -> bool {
        value >= self.low && value <= self.high
    }
}

/// Fixed file categories for `kind:`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Folder,
}

impl FileKind {
    const ALL: [Self; 6] = [
        Self::Image,
        Self::Video,
        Self::Audio,
        Self::Document,
        Self::Archive,
        Self::Folder,
    ];

    fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Image => &[
                "image", "images", "photo", "photos", "pic", "pics", "picture", "pictures",
            ],
            Self::Video => &["video", "videos", "movie", "movies"],
            Self::Audio => &["audio", "music", "song", "songs"],
            Self::Document => &["document", "documents", "doc", "docs"],
            Self::Archive => &["archive", "archives"],
            Self::Folder => &["folder", "folders", "dir", "directory"],
        }
    }

    /// Parses a `kind:` word (case-insensitive): exact match on any alias, or a prefix of three
    /// or more letters that uniquely extends to one kind's aliases (`docu`, `direc`). One- and
    /// two-letter prefixes (`im`, `vi`, `fo`) stay plain text.
    pub fn parse(value: &str) -> Option<Self> {
        let lower = value.trim().to_ascii_lowercase();
        if let Some(exact) = Self::ALL
            .into_iter()
            .find(|kind| kind.aliases().contains(&lower.as_str()))
        {
            return Some(exact);
        }
        if lower.len() < 3 {
            return None;
        }
        let mut matched: Option<Self> = None;
        for kind in Self::ALL {
            if kind.aliases().iter().any(|alias| alias.starts_with(&lower)) {
                if matched.is_some() {
                    return None;
                }
                matched = Some(kind);
            }
        }
        matched
    }

    /// Lowercase extensions belonging to this kind; empty for [`Self::Folder`].
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Image => &[
                "png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff",
                "avif", "heic", "heif", "psd", "raw", "cr2", "nef", "arw", "dng",
            ],
            Self::Video => &[
                "mp4", "mkv", "mov", "avi", "webm", "wmv", "flv", "m4v", "mpeg", "mpg", "m2ts",
                "3gp",
            ],
            Self::Audio => &[
                "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "wma", "aiff", "alac", "mid",
                "midi",
            ],
            Self::Document => &[
                "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "rtf", "csv",
                "odt", "ods", "odp", "epub", "pages", "numbers",
            ],
            Self::Archive => &[
                "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "xz", "zst", "cab", "iso",
            ],
            Self::Folder => &[],
        }
    }

    pub fn matches(self, is_dir: bool, name: &str) -> bool {
        match self {
            Self::Folder => is_dir,
            other => !is_dir && other.extensions().iter().any(|ext| has_extension(name, ext)),
        }
    }
}

/// What a query asked for beyond a name.
///
/// `ext:rs`, `.gif`, `kind:image`, `path:memes`, `size:>1mb`, `date:week` and `dm:2026-08-22`,
/// which narrow a search rather than being one. Everything here is compared against numbers and
/// bytes already in the index, so a filter is a handful of integer comparisons per candidate and
/// never a question put to the disk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// Extensions, lower case and without the dot. Any one of them will do.
    ext: Vec<String>,
    /// File categories (`kind:`). Any one of them will do.
    kind: Vec<FileKind>,
    /// Normalized path fragments (`path:`), lowercased with `\` separators. Every one must match.
    path: Vec<String>,
    /// Size in kibibytes.
    size: Option<Between>,
    /// Last written, in seconds since the epoch.
    modified: Option<Between>,
    /// Words to look for inside the file itself.
    ///
    /// Unlike the operators above, this cannot be answered from the index: the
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
            && self.kind.is_empty()
            && self.path.is_empty()
            && self.size.is_none()
            && self.modified.is_none()
            && self.content.is_none()
    }

    /// Whether a no-name query with these filters ranks newest first (`content:`, `ext:`, `kind:`).
    pub fn sorts_newest_first(&self) -> bool {
        self.content.is_some() || !self.ext.is_empty() || !self.kind.is_empty()
    }

    pub fn ext(&self) -> &[String] {
        &self.ext
    }

    pub fn kinds(&self) -> &[FileKind] {
        &self.kind
    }

    pub fn paths(&self) -> &[String] {
        &self.path
    }

    pub fn size(&self) -> Option<Between> {
        self.size
    }

    pub fn modified(&self) -> Option<Between> {
        self.modified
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

    /// Non-path operators shared by [`Self::allows`] and [`Self::allows_file`].
    fn allows_facts(&self, is_dir: bool, kib: u32, modified: u32, name: &str) -> bool {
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

        if !self.ext.is_empty()
            && (is_dir || !self.ext.iter().any(|want| has_extension(name, want)))
        {
            return false;
        }

        if !self.kind.is_empty() && !self.kind.iter().any(|kind| kind.matches(is_dir, name)) {
            return false;
        }

        true
    }

    /// Whether one indexed entry answers what was asked without a path.
    ///
    /// A query carrying `path:` never passes here: a caller that cannot check the path must
    /// answer nothing rather than returning every file in the index.
    pub fn allows(&self, is_dir: bool, kib: u32, modified: u32, name: &str) -> bool {
        self.path.is_empty() && self.allows_facts(is_dir, kib, modified, name)
    }

    /// Whether one indexed entry answers every operator, checking `path:` against `settled_path`
    /// (lowercased, `\`-separated full path).
    pub fn allows_file(
        &self,
        is_dir: bool,
        kib: u32,
        modified: u32,
        name: &str,
        settled_path: &str,
    ) -> bool {
        self.allows_facts(is_dir, kib, modified, name)
            && self
                .path
                .iter()
                .all(|fragment| settled_path.contains(fragment.as_str()))
    }
}

/// Whether a file name ends in one particular extension.
///
/// Written out rather than going through `Path`, because this runs once per
/// candidate and `Path::extension` on a borrowed name would allocate nothing
/// but would still walk the name twice. A dot at the start does not count:
/// `.gitignore` has no extension, it has a name beginning with a dot.
pub fn has_extension(name: &str, want: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };

    dot != 0 && name[dot + 1..].eq_ignore_ascii_case(want)
}

/// Splits a typed query into the text to match on and what it asked to narrow.
///
/// # What this costs a query with no operator in it
///
/// One scan for a colon or a dot (for `.ext` / `*.ext` shorthand), and then
/// nothing. A query without either is handed back **borrowed**, so the ordinary
/// keystroke allocates nothing here and the search that follows is the search
/// that was there before. A query that has a colon or dot but no operator, such
/// as `C:\work` or `file.json`, costs a walk over its words and still allocates
/// nothing.
///
/// The allocation only happens once a term is actually taken out, because that
/// is the only case where the remaining text is not a piece of the input.
pub fn operators(query: &str) -> (std::borrow::Cow<'_, str>, Filters) {
    if !query.contains(':') && !query.contains('.') {
        return (std::borrow::Cow::Borrowed(query), Filters::default());
    }
    operators_zoned(query, now(), local_offset_secs())
}

/// The same, with the clock passed in and the machine's current local UTC offset (from
/// [`local_offset_secs`]) applied to calendar dates. Tests or callers that need a fixed
/// offset (such as UTC `0`) call [`operators_zoned`].
///
/// Split out because `date:week` means "the last seven days" and a test that
/// asks what today is cannot say what the answer should be. This is the same
/// shape as `verdict` in `files`: the rule is worth pinning down, and the fact
/// about this particular moment is not part of it.
pub fn operators_at(query: &str, now: u32) -> (std::borrow::Cow<'_, str>, Filters) {
    if !query.contains(':') && !query.contains('.') {
        return (std::borrow::Cow::Borrowed(query), Filters::default());
    }
    operators_zoned(query, now, local_offset_secs())
}

/// The same, with both the clock and the local UTC offset in seconds (e.g. `-28800` for UTC-8,
/// or `0` for UTC) passed in so calendar dates (`date:2026-08-22`, `dm:2026-08-22`) cover the
/// person's local day.
pub fn operators_zoned(
    query: &str,
    now: u32,
    offset_secs: i32,
) -> (std::borrow::Cow<'_, str>, Filters) {
    let mut filters = Filters::default();

    // Every operator has a colon or a leading dot (`.ext` / `*.ext`), so a query without either
    // cannot contain any, and this is the whole of what ordinary typing pays.
    if !query.contains(':') && !query.contains('.') {
        return (std::borrow::Cow::Borrowed(query), filters);
    }

    // Built only once something has actually been taken out. Until then the
    // input is still the answer and copying it would be work for nothing.
    let mut kept: Option<String> = None;

    for term in query.split_whitespace() {
        if read_operator(term, now, offset_secs, &mut filters) {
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

/// Current local UTC offset in seconds (e.g. `-28800` for UTC-8), read on each call so a
/// daylight-saving switch or time-zone change takes effect without restarting the launcher.
///
/// Uses the machine's current offset, so a calendar date in the opposite half of the
/// daylight-saving year is one hour off at midnight.
#[cfg(windows)]
pub fn local_offset_secs() -> i32 {
    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        _standard_name: [u16; 32],
        _standard_date: [u16; 8],
        standard_bias: i32,
        _daylight_name: [u16; 32],
        _daylight_date: [u16; 8],
        daylight_bias: i32,
    }
    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    const TIME_ZONE_ID_INVALID: u32 = u32::MAX;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetTimeZoneInformation(lp_time_zone_information: *mut TimeZoneInformation) -> u32;
    }
    let mut info = std::mem::MaybeUninit::<TimeZoneInformation>::zeroed();
    // SAFETY: `info` is a valid writable `TimeZoneInformation` buffer.
    let state = unsafe { GetTimeZoneInformation(info.as_mut_ptr()) };
    if state == TIME_ZONE_ID_INVALID {
        return 0;
    }
    // SAFETY: `GetTimeZoneInformation` initializes `info` whenever it does not return INVALID.
    let info = unsafe { info.assume_init() };
    // Windows defines UTC = local + bias (in minutes), so local = UTC - bias.
    let minutes = match state {
        TIME_ZONE_ID_DAYLIGHT => info.bias.saturating_add(info.daylight_bias),
        TIME_ZONE_ID_STANDARD => info.bias.saturating_add(info.standard_bias),
        _ => info.bias,
    };
    minutes.saturating_neg().saturating_mul(60)
}

#[cfg(not(windows))]
pub fn local_offset_secs() -> i32 {
    0
}

/// Reads one word as an operator, saying whether it was one.
///
/// A word with a name this understands but a value it does not is **not** an
/// operator, so it stays in the query as text. That is what makes typing one
/// letter at a time behave: `size:` and `size:>` on the way to `size:>1mb`
/// match nothing rather than suddenly listing every file on the machine.
fn read_operator(term: &str, now: u32, offset_secs: i32, into: &mut Filters) -> bool {
    if let Some(ext) = read_ext_shorthand(term) {
        into.ext.push(ext);
        return true;
    }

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
        "kind" => match read_kinds(value) {
            Some(mut found) => {
                into.kind.append(&mut found);
                true
            }
            None => false,
        },
        "path" => {
            let normalized = value.replace('/', "\\").to_lowercase();
            if normalized.is_empty() {
                false
            } else {
                into.path.push(normalized);
                true
            }
        }
        "size" => match read_size(value) {
            Some(range) => {
                into.size = Some(both_of(into.size, range));
                true
            }
            None => false,
        },
        "date" | "dm" => match read_date(value, now, offset_secs) {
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

/// `.gif` or `*.gif` shorthand for `ext:gif`.
fn read_ext_shorthand(term: &str) -> Option<String> {
    let rest = term
        .strip_prefix("*.")
        .or_else(|| term.strip_prefix('.'))?;
    if !(1..=10).contains(&rest.len()) {
        return None;
    }
    if !rest.bytes().all(|b| b.is_ascii_alphanumeric())
        || !rest.bytes().any(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    Some(rest.to_ascii_lowercase())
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

/// `ext:rs`, `ext:.rs`, `ext:rs,md` or Everything's `ext:jpg;png`.
fn read_extensions(value: &str) -> Option<Vec<String>> {
    let found: Vec<String> = value
        .split([',', ';'])
        .map(|one| one.trim().trim_start_matches('.'))
        .filter(|one| !one.is_empty())
        .map(|one| one.to_ascii_lowercase())
        .collect();

    (!found.is_empty()).then_some(found)
}

/// `kind:image` or `kind:image,video` (every part must be a known kind).
fn read_kinds(value: &str) -> Option<Vec<FileKind>> {
    let mut found = Vec::new();
    for part in value.split([',', ';']) {
        if part.is_empty() {
            return None;
        }
        found.push(FileKind::parse(part)?);
    }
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

/// `date:today`, `date:week`, `date:7d`, `date:6h`, `date:2026-08-22`, `dm:>=2026-08-20`, or
/// `date:2026-08-20..2026-08-22`.
///
/// Rolling durations (`today`, `week`, `month`, `year`, `Nh`/`Nd`/`Nw`/`Nm`/`Ny`) always mean
/// "written within the last so long" and never take a comparator, because `>7d` reads two ways
/// round (date vs age).
///
/// ISO calendar dates (`YYYY-MM-DD`, with optional comparators or `..` range) cover the local
/// day shifted by `offset_secs` (using the machine's current offset in [`operators`] and
/// [`operators_at`], so a date in the opposite half of the daylight-saving year is one hour off
/// at midnight).
fn read_date(value: &str, now: u32, offset_secs: i32) -> Option<Between> {
    let value = value.trim().to_ascii_lowercase();

    if let Some((start, end)) = value.split_once("..") {
        let low = parse_iso_day_zoned(start, offset_secs)?.0;
        let high = parse_iso_day_zoned(end, offset_secs)?.1;
        return Some(Between { low, high });
    }

    if let Some((compare, rest)) = date_comparator(&value) {
        let (day_start, day_end) = parse_iso_day_zoned(rest, offset_secs)?;
        return Some(match compare {
            Compare::More => Between {
                low: day_end.saturating_add(1),
                high: u32::MAX,
            },
            Compare::AtLeast => Between {
                low: day_start,
                high: u32::MAX,
            },
            Compare::Less => Between {
                low: 0,
                high: day_start.saturating_sub(1),
            },
            Compare::AtMost => Between {
                low: 0,
                high: day_end,
            },
            Compare::Exactly => Between {
                low: day_start,
                high: day_end,
            },
        });
    }

    if let Some((low, high)) = parse_iso_day_zoned(&value, offset_secs) {
        return Some(Between { low, high });
    }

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

fn date_comparator(value: &str) -> Option<(Compare, &str)> {
    for (mark, compare) in [
        (">=", Compare::AtLeast),
        ("<=", Compare::AtMost),
        (">", Compare::More),
        ("<", Compare::Less),
        ("=", Compare::Exactly),
    ] {
        if let Some(rest) = value.strip_prefix(mark) {
            return Some((compare, rest));
        }
    }
    None
}

/// Parses `YYYY-MM-DD` into UTC `[day_start, day_end]` seconds covering that local calendar day
/// at `offset_secs` (`local = UTC + offset_secs`, so `UTC = local - offset_secs`).
fn parse_iso_day_zoned(value: &str, offset_secs: i32) -> Option<(u32, u32)> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y: i64 = value[0..4].parse().ok()?;
    let m: u32 = value[5..7].parse().ok()?;
    let d: u32 = value[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let max_day = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if d > max_day {
        return None;
    }
    // Howard Hinnant's days_from_civil algorithm.
    let y_adj = y - i64::from(m <= 2);
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let m_adj = i64::from(m) + if m > 2 { -3 } else { 9 };
    let doy = (153 * m_adj + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let utc_midnight = days.checked_mul(86_400)?.checked_sub(i64::from(offset_secs))?;
    let utc_end = utc_midnight.checked_add(86_399)?;
    if utc_end < 0 {
        return None;
    }
    let start = u32::try_from(utc_midnight.max(0)).ok()?;
    let end = u32::try_from(utc_end).ok()?;
    Some((start, end))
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
            "file.json",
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

        assert_eq!(read_date("today", now, 0), read_date("1d", now, 0));
        assert_eq!(read_date("month", now, 0), read_date("30d", now, 0));
        assert_eq!(read_date("year", now, 0), read_date("365d", now, 0));
        assert_eq!(
            read_date("6h", now, 0),
            Some(Between {
                low: now - 6 * 60 * 60,
                high: u32::MAX
            })
        );

        // Not "up to now". A file copied off a machine an hour ahead has a
        // write time in the future, and it is the newest thing there is.
        assert_eq!(
            read_date("today", now, 0).map(|window| window.high),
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

    #[test]
    fn dot_and_star_dot_ext_parse_as_ext_filter() {
        for (typed, want_text, want_ext) in [
            (".gif", "", "gif"),
            ("*.gif", "", "gif"),
            ("cat .GIF", "cat", "gif"),
            ("backup *.7z", "backup", "7z"),
            ("*.mp4 clip", "clip", "mp4"),
        ] {
            let (asked, filters) = operators_at(typed, 1_700_000_000);
            assert_eq!(asked, want_text, "{typed:?}");
            assert_eq!(filters.ext(), &[want_ext.to_string()], "{typed:?}");
            assert!(filters.sorts_newest_first(), "{typed:?}");
        }

        for plain in [".", "*.", "..", "./foo", ".5", "file.json", ".a.b"] {
            let (asked, filters) = operators_at(plain, 1_700_000_000);
            assert!(
                std::ptr::eq(asked.as_ptr(), plain.as_ptr()),
                "{plain:?} was rewritten"
            );
            assert!(filters.asked_for_nothing(), "{plain:?} narrowed something");
        }
    }

    #[test]
    fn ext_operator_skips_folders_and_accepts_semicolons() {
        let (asked, filters) = operators_at("photo ext:png;jpg", 0);
        assert_eq!(asked, "photo");
        assert_eq!(filters.ext(), &["png".to_string(), "jpg".to_string()]);
        assert!(filters.allows(false, 1, 100, "pic.png"));
        assert!(filters.allows(false, 1, 100, "pic.JPG"));
        assert!(!filters.allows(true, 0, 100, "pics.png"));
    }

    #[test]
    fn kind_operator_matches_fixed_sets_and_rejects_half_typed() {
        for (typed, expected) in [
            ("kind:image", FileKind::Image),
            ("kind:photos", FileKind::Image),
            ("kind:pic", FileKind::Image),
            ("kind:picture", FileKind::Image),
            ("kind:pictures", FileKind::Image),
            ("kind:video", FileKind::Video),
            ("kind:movies", FileKind::Video),
            ("kind:audio", FileKind::Audio),
            ("kind:music", FileKind::Audio),
            ("kind:document", FileKind::Document),
            ("kind:docs", FileKind::Document),
            ("kind:docu", FileKind::Document),
            ("kind:archive", FileKind::Archive),
            ("kind:archives", FileKind::Archive),
            ("kind:folder", FileKind::Folder),
            ("kind:folders", FileKind::Folder),
            ("kind:direc", FileKind::Folder),
        ] {
            let (asked, filters) = operators_at(typed, 0);
            assert_eq!(asked, "", "{typed:?}");
            assert_eq!(filters.kinds(), &[expected], "{typed:?}");
            assert!(filters.sorts_newest_first(), "{typed:?}");
        }

        let (_, img) = operators_at("kind:image", 0);
        assert!(img.allows(false, 1, 100, "cat.gif"));
        assert!(img.allows(false, 1, 100, "web.jfif"));
        assert!(!img.allows(true, 0, 100, "photo.png"));

        let (_, vid) = operators_at("kind:video", 0);
        assert!(vid.allows(false, 1, 100, "clip.mp4"));
        assert!(vid.allows(false, 1, 100, "clip.m2ts"));
        assert!(vid.allows(false, 1, 100, "phone.3gp"));
        assert!(!vid.allows(false, 1, 100, "main.ts"));
        assert!(!vid.allows(false, 1, 100, "paint_codecs.d.mts"));

        let (_, doc) = operators_at("kind:document", 0);
        assert!(doc.allows(false, 1, 100, "notes.pdf"));
        assert!(!doc.allows(false, 1, 100, "id_ed25519.key"));

        let (_, folder) = operators_at("kind:folder", 0);
        assert!(folder.allows(true, 0, 100, "photo.png"));
        assert!(!folder.allows(false, 1, 100, "photo.png"));

        let (_, both) = operators_at("kind:image,video", 0);
        assert_eq!(both.kinds(), &[FileKind::Image, FileKind::Video]);

        for half in ["kind:", "kind:im", "kind:vi", "kind:fo", "kind:image,bogus"] {
            let (asked, filters) = operators_at(half, 0);
            assert_eq!(asked, half, "{half:?}");
            assert!(filters.asked_for_nothing(), "{half:?}");
        }
    }

    #[test]
    fn path_operator_filters_normalized_full_path() {
        let (asked, filters) = operators_at("cat path:pictures/memes path:users", 0);
        assert_eq!(asked, "cat");
        assert_eq!(
            filters.paths(),
            &["pictures\\memes".to_string(), "users".to_string()]
        );
        assert!(filters.allows_file(
            false,
            1,
            100,
            "cat.gif",
            "c:\\users\\b\\pictures\\memes\\cat.gif",
        ));
        assert!(!filters.allows_file(
            false,
            1,
            100,
            "cat.gif",
            "c:\\users\\b\\docs\\cat.gif",
        ));
    }

    #[test]
    fn a_path_filter_never_passes_without_a_path() {
        let (asked, filters) = operators_at("path:downloads", 0);
        assert_eq!(asked, "");
        assert!(!filters.asked_for_nothing());
        assert!(!filters.allows(false, 1, 100, "report.pdf"));
        assert!(filters.allows_file(
            false,
            1,
            100,
            "report.pdf",
            "c:\\users\\b\\downloads\\report.pdf",
        ));
        assert!(!filters.allows_file(
            false,
            1,
            100,
            "report.pdf",
            "c:\\users\\b\\documents\\report.pdf",
        ));
    }

    #[test]
    fn dm_and_iso_calendar_dates_parse_and_filter_in_local_time() {
        let now = 1_787_500_000u32;
        let (asked, dm_week) = operators_zoned("notes dm:week", now, 0);
        let (_, date_week) = operators_zoned("notes date:week", now, 0);
        assert_eq!(asked, "notes");
        assert_eq!(dm_week, date_week);

        // 2026-08-22 00:00:00 UTC is 1_787_356_800.
        // At UTC-8 (-28_800), local 2026-08-22 runs from 2026-08-22 08:00:00 UTC
        // (1_787_385_600) through 2026-08-23 07:59:59 UTC (1_787_471_999).
        let (_, local_day) = operators_zoned("date:2026-08-22", now, -28_800);
        let utc_2026_08_23_01 = 1_787_356_800 + 25 * 3_600;
        let utc_2026_08_22_07 = 1_787_356_800 + 7 * 3_600;
        assert!(local_day.allows(false, 1, utc_2026_08_23_01, "late.txt"));
        assert!(!local_day.allows(false, 1, utc_2026_08_22_07, "early.txt"));

        let (_, ge) = operators_zoned("dm:>=2026-08-22", now, 0);
        assert!(ge.allows(false, 1, 1_787_356_800, "on.txt"));
        assert!(!ge.allows(false, 1, 1_787_356_799, "before.txt"));

        let (_, band) = operators_zoned("date:2026-08-20..2026-08-22", now, 0);
        assert!(band.allows(false, 1, 1_787_356_800 + 86_399, "end.txt"));
        assert!(!band.allows(false, 1, 1_787_356_800 + 86_400, "after.txt"));

        // Invalid calendar date stays plain text.
        let (asked, bad) = operators_zoned("date:2026-02-30", now, 0);
        assert_eq!(asked, "date:2026-02-30");
        assert!(bad.asked_for_nothing());
    }

    #[cfg(windows)]
    #[test]
    fn the_local_offset_is_the_one_windows_applies() {
        #[repr(C)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn FileTimeToLocalFileTime(
                lp_file_time: *const FileTime,
                lp_local_file_time: *mut FileTime,
            ) -> i32;
        }
        const WINDOWS_TO_UNIX_SECS: u64 = 11_644_473_600;
        const TICKS_PER_SEC: u64 = 10_000_000;
        let utc_ticks = (u64::from(now()) + WINDOWS_TO_UNIX_SECS) * TICKS_PER_SEC;
        let utc = FileTime {
            low: utc_ticks as u32,
            high: (utc_ticks >> 32) as u32,
        };
        let mut local = FileTime { low: 0, high: 0 };
        // SAFETY: both pointers refer to valid `FileTime` values.
        let ok = unsafe { FileTimeToLocalFileTime(&utc, &mut local) };
        assert_ne!(ok, 0, "FileTimeToLocalFileTime failed");
        let local_ticks = u64::from(local.low) | (u64::from(local.high) << 32);
        let shift_secs = ((local_ticks as i128 - utc_ticks as i128) / TICKS_PER_SEC as i128) as i32;
        assert_eq!(local_offset_secs(), shift_secs);
        assert_eq!(
            operators_at("date:2026-08-22", 1_787_500_000).1,
            operators_zoned("date:2026-08-22", 1_787_500_000, shift_secs).1
        );
    }
}
