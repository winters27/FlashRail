//! Open browser tabs, read through UI Automation when somebody asks.
//!
//! A tab is the one thing a launcher on this platform cannot reach any other
//! way. Windows knows about windows; it knows nothing about the twenty
//! documents inside one of them. UI Automation is the only interface a browser
//! offers to that list without an extension installed into the browser itself,
//! which is a thing Flashrail deliberately does not ask anybody to do.
//!
//! ## Nothing lives between two questions
//!
//! This is the whole design, and it is the reason this module is written the
//! way it is rather than the way a UI Automation client is usually written.
//!
//! The normal shape is an `IUIAutomation` held for the life of the process,
//! event handlers registered on the windows of interest, and a cached tree
//! kept up to date by those events. Every part of that is refused here.
//! Registering **any** automation event handler makes Windows switch
//! accessibility instrumentation on inside every process the handler can
//! reach, and it stays on. The cost of that does not appear in Flashrail's numbers;
//! it appears in the browser's, which is worse, because it is invisible to the
//! person who could act on it.
//!
//! So: the automation object is created when a query arrives and released
//! before the answer is returned. No handler is ever registered. No element,
//! no pattern and no tree survives the call. Two reads of the same tab strip
//! share nothing.
//!
//! **Standing that client up costs 0.1 ms**, measured, against 35 for the walk
//! it is used for. Which is the answer to the obvious objection: a client held
//! for the life of the process would save a fifth of a millisecond per search
//! and would be a permanent object existing to be ready for a question nobody
//! has asked.
//!
//! The real cost of the rule is that a tab cannot be remembered as an element.
//! It is remembered as a [`Where`] instead, and activating it reads the strip
//! a second time. Two cheap reads rather than one read and a residency.
//!
//! ## The walk stops at the level that has the tabs
//!
//! A browser's own furniture is exposed to UI Automation whatever else is
//! going on, because the browser draws it. The **contents of a page** are a
//! different matter: Chromium builds that tree per renderer only when a client
//! asks, and asking is expensive inside the browser and lasts as long as the
//! tab does. Asking for every descendant of a browser window asks for that.
//!
//! Every tab of a window is a sibling of every other, so a breadth-first walk
//! that stops the moment a level yields a tab never goes below the strip.
//! [`TAB_STRIP_DEPTH`], [`ELEMENT_BUDGET`] and the refusal to descend through
//! a document are the belts on top of it, for a browser that has no strip at
//! all and would otherwise be walked to the bottom.
//!
//! ## Firefox is not Chromium
//!
//! Chromium's browser UI is exposed whether or not anybody is listening.
//! Firefox, and so Zen, keeps its whole accessibility engine switched off
//! until a client asks, and the asking is `WM_GETOBJECT`, which is what
//! `ElementFromHandle` sends.
//!
//! Reading Zen's tabs therefore switches Firefox accessibility on inside Zen,
//! **and it stays on**. Measured on this machine: the first read took 374 ms
//! and cost that browser about 10 MB in its window's process and 85 MB across
//! its content processes; a read twenty minutes later, with none in between,
//! took 40 ms rather than 374, which is what says the engine never went back
//! down. That is why the Firefox half has a setting of its own and why the
//! settings pane prints those numbers rather than describing them.
//!
//! `suite::real_tabs` is where all of that is measured, and it is the only
//! place it can be: none of it is a fact about this code.

use std::sync::Arc;

use crate::browsers::Family;

/// A running browser window, and what it takes to read it.
///
/// Worked out from the ordinary window list rather than from a process scan,
/// so a browser that is installed and not running never appears here and
/// nothing below it ever runs. That is the whole of "a browser that is not
/// running costs nothing": the automation object is not created either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    pub window: isize,
    pub browser: String,
    pub family: Family,
    /// The browser's own program, for the row's icon.
    pub program: Option<String>,
}

/// Whether an edit field is its browser's address field, by the identity the browser gives
/// it rather than by where it sits: Chromium's omnibox by its class (`OmniboxViewViews`, read
/// with UI Automation on Edge, 2026-11-21, beside a find field of class `Textfield` two levels
/// down), Firefox's by its id (`urlbar-input`, the element's id in Firefox's own interface).
pub(crate) fn is_address_field(family: Family, class_name: &str, automation_id: &str) -> bool {
    match family {
        Family::Chromium => class_name == "OmniboxViewViews",
        Family::Firefox => automation_id == "urlbar-input",
    }
}

/// Whether an element of a `family` browser's window, of UI Automation control type `kind`, is
/// its address field: an edit field for Chromium; for Gecko (Firefox, Zen and the rest), whose
/// address box is a combo box holding its text as its Value (`urlbar-input` carries
/// `role="combobox"`), a combo box or an edit field (D230 b, D231 c).
pub(crate) fn address_field(
    family: Family,
    kind: i32,
    class_name: &str,
    automation_id: &str,
) -> bool {
    let shaped = kind == EDIT_CONTROL || (family == Family::Firefox && kind == COMBO_BOX_CONTROL);
    shaped && is_address_field(family, class_name, automation_id)
}

/// UI Automation's control types for an edit field and a combo box (`UIA_EditControlTypeId`,
/// `UIA_ComboBoxControlTypeId`).
const EDIT_CONTROL: i32 = 50004;
const COMBO_BOX_CONTROL: i32 = 50003;

/// Whether a button on a tab is its close button: by its class where the browser names one
/// (Chromium's `TabCloseButton`, Gecko's `tab-close-button`), whatever the language, else by
/// its English name ("Close", "Close Tab").
pub(crate) fn is_close_button(name: &str, class_name: &str) -> bool {
    let class = class_name.to_lowercase();
    if class.contains("tabclosebutton") || class.contains("tab-close-button") {
        return true;
    }
    let name = name.trim().to_lowercase();
    name == "close" || name.starts_with("close ")
}

/// The address the tab in front of a window may be given: the address field's text, only when
/// exactly one of its tabs is selected (two selected, as in a split view or a multi-selection,
/// would give one address to both). Whether it is shown is the browser's history's to say
/// ([`vouched`]).
pub(crate) fn front_address(field: Option<&str>, selected: usize) -> Option<String> {
    let value = field.filter(|_| selected == 1)?.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// The spellings a browser's history can hold an address field's text under: as it is, and,
/// for the display form a field shows without its scheme, with `https://` and `http://`, each
/// also with `www.`; each of those also as a URL parser writes it, which is how the histories
/// store it (`de.wikipedia.org/wiki/München` is held as `.../wiki/M%C3%BCnchen`, an
/// international host in punycode); every one with and without a trailing `/`.
pub fn history_forms(address: &str) -> Vec<String> {
    let address = address.trim();
    let mut bases = vec![address.to_string()];
    if !address.contains("://") {
        for scheme in ["https://", "http://"] {
            bases.push(format!("{scheme}{address}"));
            if !address.starts_with("www.") {
                bases.push(format!("{scheme}www.{address}"));
            }
        }
    }
    let written: Vec<String> = bases
        .iter()
        .filter(|base| base.contains("://"))
        .filter_map(|base| url::Url::parse(base).ok().map(|url| url.to_string()))
        .collect();
    for one in written {
        if !bases.contains(&one) {
            bases.push(one);
        }
    }
    let mut forms = Vec::new();
    for base in bases {
        let other = match base.strip_suffix('/') {
            Some(bare) => bare.to_string(),
            None => format!("{base}/"),
        };
        for form in [base, other] {
            if !forms.contains(&form) {
                forms.push(form);
            }
        }
    }
    forms
}

/// Whether a browser's regular history holds one of an address's [`history_forms`]: the
/// browser's name, then the forms.
pub type Vouch = Arc<dyn Fn(&str, &[String]) -> bool + Send + Sync>;

/// `tabs` with each address kept only where the browser's regular history already holds it.
///
/// **The one trust rule for an address.** A private or guest window writes no history, in any
/// browser and any language, so its pages never show an address; neither does text somebody
/// is half way through typing into the field, which is not a visited page. A private page also
/// visited normally shows nothing the person's own history does not already hold.
pub fn vouched(mut tabs: Vec<Tab>, vouch: &Vouch) -> Vec<Tab> {
    for tab in &mut tabs {
        if let Some(address) = tab.address.take() {
            tab.address = vouch(&tab.browser, &history_forms(&address)).then_some(address);
        }
    }
    tabs
}

/// Which of the open windows belong to a browser Flashrail knows.
///
/// `families` says which families are wanted. Firefox is separable from
/// Chromium here and nowhere else, because reading a Firefox window has a
/// cost inside Firefox that reading a Chromium one does not. See the module
/// note.
pub fn browser_windows(windows: &[crate::windowing::Window], families: &[Family]) -> Vec<Open> {
    windows
        .iter()
        .filter_map(|window| {
            let exe = std::path::Path::new(&window.app_path)
                .file_name()?
                .to_str()?;
            let (browser, family) = crate::browsers::known_by_exe(exe)?;

            families.contains(&family).then(|| Open {
                window: window.id,
                browser: browser.to_string(),
                family,
                program: (!window.app_path.is_empty()).then(|| window.app_path.clone()),
            })
        })
        .collect()
}

/// One open tab of one browser.
///
/// Not the shape the window is handed. That is `commands::search::TabRow`,
/// which carries a written `Where` rather than the pieces of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    /// What the browser calls itself, which is the group the row appears under.
    pub browser: String,
    /// The program behind it, so the row wears the browser's own mark rather
    /// than Flashrail's. Same rule as a history hit.
    pub program: Option<String>,
    /// The top-level window holding the strip this tab is in.
    pub window: isize,
    /// Where in that strip it sits, counting from zero.
    pub index: usize,
    pub title: String,
    /// Already the tab in front in its own window.
    pub active: bool,
    /// Its address. A Gecko window's come from its profile's session file for every tab it
    /// holds ([`crate::gecko_sessions::addressed`]). A window no session file holds (every
    /// Chromium window, whose session file the browser keeps unshared) has its address field's
    /// for the tab in front ([`front_address`]), kept only where the browser's history holds it
    /// ([`vouched`]), and `None` for every other tab, whose address the strip does not give.
    pub address: Option<String>,
    /// What the browser's own interface calls the tab element (its UI Automation id): in Zen
    /// the tab's sync id, which its session file keeps the tab by. Empty when there is none.
    pub id: String,
    /// What the browser calls this element, for finding it again.
    ///
    /// Empty when the browser would not say, which is not fatal: the position
    /// and the title still find it. See [`pick`].
    pub key: String,
}

impl Tab {
    /// The description this tab's row carries, so it can be found again.
    pub fn located(&self) -> Where {
        Where {
            window: self.window,
            index: self.index,
            title: self.title.clone(),
            key: self.key.clone(),
        }
    }
}

/// Where a tab was when it was listed, written down so it can be found again.
///
/// Deliberately not an element. See the module note: nothing survives a query,
/// so the row carries a description rather than a reference, and the
/// description has to be enough to re-find the tab in a strip that may have
/// changed since.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Where {
    pub window: isize,
    pub index: usize,
    pub title: String,
    pub key: String,
}

impl Where {
    /// Written into a row's entrypoint.
    ///
    /// The title goes last and is never escaped, because a title may hold any
    /// character at all including the separator, and the parser below stops
    /// splitting after four fields for exactly that reason. A scheme that
    /// escaped it would be a second thing to keep in step with this one.
    ///
    /// Everything before the title is digits, dots and minus signs, so no
    /// field but the last can ever contain the separator.
    pub fn to_entrypoint(&self) -> String {
        format!("{}:{}:{}:{}", self.window, self.index, self.key, self.title)
    }

    /// Reads one back, or nothing if the text is not one.
    pub fn parse(text: &str) -> Option<Where> {
        let mut parts = text.splitn(4, ':');
        let window = parts.next()?.parse::<isize>().ok()?;
        let index = parts.next()?.parse::<usize>().ok()?;
        let key = parts.next()?.to_string();
        let title = parts.next()?.to_string();

        // A key is a run of numbers joined by dots, or nothing at all. Anything
        // else is a mangled entrypoint rather than a browser that declined to
        // identify a tab, and reading it as the latter would silently fall back
        // to matching by title on text that is not a title either.
        if !key.is_empty() && !key.split('.').all(|part| part.parse::<i32>().is_ok()) {
            return None;
        }

        Some(Where {
            window,
            index,
            key,
            title,
        })
    }
}

/// A tab as the strip has it right now, for [`pick`] to choose between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub key: String,
    pub title: String,
}

/// Which tab in a strip is the one that was asked for.
///
/// The strip is read a second time to activate, and by then it may not be the
/// strip that was listed: tabs get opened, closed, dragged and renamed, and a
/// page that finished loading renames itself without anybody touching it.
///
/// **A position is not an identity and a title is not an identity.** Position
/// alone activates whatever slid into that slot, which is the failure that
/// makes a feature like this worse than not having it. A title alone picks the
/// wrong one of two tabs on the same site, and worse, a Chromium tab's name
/// carries that tab's memory use, so the title read a second later is not even
/// the same string.
///
/// So the browser's own identifier decides, and it decides alone: if a key was
/// recorded and no tab now carries it, that tab has gone, and the position it
/// used to be at belongs to somebody else.
///
/// The position and title are the fallback for a provider that will not give
/// an identifier, which is why they are still recorded. There, the position
/// wins while it still holds the title, then the nearest tab that does, then
/// nothing.
pub fn pick(strip: &[Found], want: &Where) -> Option<usize> {
    if !want.key.is_empty() {
        return strip.iter().position(|tab| tab.key == want.key);
    }

    if strip
        .get(want.index)
        .is_some_and(|tab| tab.title == want.title)
    {
        return Some(want.index);
    }

    strip
        .iter()
        .enumerate()
        .filter(|(_, tab)| tab.title == want.title)
        .min_by_key(|(at, _)| at.abs_diff(want.index))
        .map(|(at, _)| at)
}

/// The tab `want` names in `strip` by the browser's own identifier alone (CB2 m4): what a close
/// acts on. The title and position [`pick`] falls back to can name another tab of the same title
/// once the one wanted has gone, and a wrong close is not harmless as a wrong switch is.
pub fn pick_exact(strip: &[Found], want: &Where) -> Option<usize> {
    if want.key.is_empty() {
        return None;
    }
    strip.iter().position(|tab| tab.key == want.key)
}

/// The best of them for a query, most useful first.
pub fn rank(mut tabs: Vec<Tab>, query: &str, limit: usize) -> Vec<Tab> {
    let needle = query.trim().to_lowercase();

    if needle.is_empty() {
        tabs.truncate(limit);
        return tabs;
    }

    // Through the matcher a remembered page goes through, on the title and the address
    // (D217 d); then the shorter title, a closer match.
    let mut scored: Vec<(crate::browsers::Answer, Tab)> = tabs
        .drain(..)
        .filter_map(|tab| {
            let address = tab.address.as_deref().unwrap_or_default();
            crate::browsers::answers(query, &tab.title, address).map(|answer| (answer, tab))
        })
        .collect();

    /*
     * The tab already in front comes after the others of its strength.
     *
     * Somebody typing a launcher query for the tab they are already looking at is the one
     * case where the answer is "you are already there", so it should not sit above the tab
     * they cannot see. Stable beneath that, so two tabs that match alike keep the order the
     * browser has them in rather than an order that changes per keystroke.
     */
    scored.sort_by(|(a_answer, a), (b_answer, b)| {
        a_answer
            .rank
            .cmp(&b_answer.rank)
            .then_with(|| a.active.cmp(&b.active))
            .then_with(|| a.title.len().cmp(&b.title.len()))
    });
    scored.truncate(limit);
    scored.into_iter().map(|(_, tab)| tab).collect()
}

/// How deep below a browser window the tab strip is looked for.
///
/// Measured rather than guessed. Chromium buries the strip further than
/// anybody would predict: on this machine the tab items sit **nine** levels
/// below the window, under half a dozen anonymous panes. Twelve leaves room
/// for a browser that adds a layer and still stops long before the depth at
/// which a page's own structure lives.
const TAB_STRIP_DEPTH: usize = 12;

/// The most elements looked at while finding one window's tabs.
///
/// The stop that matters. Depth alone does not bound a walk, because a level
/// can be arbitrarily wide, and this walk runs against a program somebody else
/// wrote and can change. Reached, the answer is whatever was found so far
/// rather than an error: a partial tab list is still useful and an unbounded
/// read on a keystroke is not.
const ELEMENT_BUDGET: usize = 2000;

/// The most tabs read from one window.
///
/// A ceiling rather than a limit anybody meets. It exists so a browser session
/// restored with several hundred tabs cannot turn one keystroke into an
/// unbounded read.
const TABS_PER_WINDOW: usize = 300;

/// How long UI Automation waits for a browser to answer a connection (the first message to a
/// window), in milliseconds, against its own 2 s. Reading Zen's tabs the first time, which
/// wakes Firefox's accessibility engine, took 374 ms in all; a Chromium strip, 35 to 43 ms.
const CONNECTION_TIMEOUT_MS: u32 = 1000;

/// How long one call waits, against UI Automation's own 20 s: 2 s. No keystroke waits on a tab
/// read past [`FIRST_WAIT`] whatever this is (a read that outlives it answers late), so a short
/// wait would buy nothing and would only decide how much load on the machine loses a browser's
/// tabs. A read's call that runs out is tried once more before the read gives none.
///
/// **One value for every client in the process.** UI Automation keeps its timeouts per process,
/// not per client: a client made with 500 ms set them for a client made before it with 2 s
/// (both read back 500, and a 700 ms call through the first then ran out at 525 ms; measured
/// 2026-11-22). So a switch or a press cannot have a shorter wait than a read; what bounds the
/// wait a person sees is [`SWITCH_WAIT`] and `controls::PRESS_WAIT`, with their deadlines.
const TRANSACTION_TIMEOUT_MS: u32 = 2000;

/// The longest one read of a window walks, whatever each call costs: a browser that answers
/// every call slowly but within its wait gives no tabs past this, rather than holding its
/// late answer past [`LATE_WAIT`]. Each step of a read (a call into the browser, the session
/// file's parse, the history's vouch) starts only while the read's [`Deadline`] allows it.
const READ_DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);

/// The longest a vouch for one address waits for the history's lookup ([`Vouch`]), which runs
/// on the page search's lane, behind a copy being made: past it the address is not shown.
pub const VOUCH_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The longest one step of a read runs past the moment its [`Deadline`] stops allowing: a call
/// into the browser (its transaction wait) or a vouch ([`VOUCH_WAIT`]); a session file's parse
/// stops within one read of its file.
const STEP_AT_MOST: std::time::Duration = {
    let call = std::time::Duration::from_millis(TRANSACTION_TIMEOUT_MS as u64);
    if call.as_millis() > VOUCH_WAIT.as_millis() {
        call
    } else {
        VOUCH_WAIT
    }
};

/// The longest the keystroke that starts a window's read waits for it, so the tabs of a
/// browser that answers come in the same answer as the files: a Chromium strip read in 35 to
/// 43 ms here. A read that outlives it goes on, on its own thread; its tabs come later, as an
/// answer of their own ([`OpenTabs::landed`]). A keystroke that finds a read in flight does not
/// wait at all.
const FIRST_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

/// The longest a late answer waits for the reads still in flight, **derived from what it waits
/// for** (L1FIX7 M11): a read begun in an earlier summon, which stops at its next step once its
/// summon has ended ([`Deadline::while_summon`]), so it leaves within [`STEP_AT_MOST`]; then
/// this summon's read, [`READ_DEADLINE`] and the one step that may run past it; and a second
/// of room.
const LATE_WAIT: std::time::Duration = std::time::Duration::from_millis(
    READ_DEADLINE.as_millis() as u64 + 2 * STEP_AT_MOST.as_millis() as u64 + 1000,
);

/// How many levels below the strip's the address field is still looked for, and how many
/// elements at most down there. Two, the bound before any was measured, until every Chromium
/// browser read by family is (CB1 M8): Chrome, Brave, Vivaldi, Opera and Arc are not measured,
/// and a bound of "the largest gap measured, plus one" holds only for what was measured.
/// Measured on scratch instances (their own profiles), 2026-11-22 and again 2026-11-24: Edge has
/// its omnibox (`OmniboxViewViews`) at the tab items' own level, the eighth, a gap of none. Zen
/// exposes no edit field at all within twelve levels in either layout: its address box is a
/// combo box ("Search with Google or enter address"), at the tabs' level (the fifth) in its
/// default layout and one below them with its toolbar above the page as Firefox lays it out
/// (`zen.view.use-single-toolbar` off), and the walk takes only an edit, so a Gecko window gives
/// no field and its addresses come from its session file. Firefox's address box is a combo box
/// too (its `urlbar-input` carries `role="combobox"`). The walk below the strip is capped by
/// [`FIELD_BUDGET`] elements whatever the depth. A window with no field (a web app's window, a
/// popup, DevTools) costs about what its strip walk costs.
const FIELD_BELOW_STRIP: usize = 2;
const FIELD_BUDGET: usize = 200;

/// The longest a switch to a tab waits for its browser: the connection, the strip walk and the
/// selection, each under the client's timeouts. The switch's own thread honours it too
/// ([`Deadline`]): past it, the tab is not selected and the browser not brought forward.
pub(crate) const SWITCH_WAIT: std::time::Duration = std::time::Duration::from_millis(2500);

/// The moment past which work that was given up must not act: an abandoned wait does not stop
/// its thread, so a thread with a side effect to make (select a tab, bring a window forward,
/// press a control) asks this immediately before making it. A tab read's deadline also ends
/// once the summon it reads for has ended ([`Deadline::while_summon`]).
#[derive(Debug, Clone)]
pub struct Deadline {
    at: std::time::Instant,
    summon: Option<(Arc<std::sync::atomic::AtomicU64>, u64)>,
}

impl Deadline {
    /// `wait` from now.
    pub fn after(wait: std::time::Duration) -> Self {
        Self {
            at: std::time::Instant::now() + wait,
            summon: None,
        }
    }

    /// This deadline, ending too once `current` (the summon now) is no longer `summon`.
    pub fn while_summon(self, current: Arc<std::sync::atomic::AtomicU64>, summon: u64) -> Self {
        Self {
            summon: Some((current, summon)),
            ..self
        }
    }

    /// Whether it is not yet past.
    pub fn allows(&self) -> bool {
        std::time::Instant::now() < self.at
            && self.summon.as_ref().is_none_or(|(current, summon)| {
                current.load(std::sync::atomic::Ordering::Acquire) == *summon
            })
    }
}

/// The open tabs of the browser windows, read once per summon and kept for it.
///
/// Each window is read on a thread of its own that a quit does not wait for, **one read in
/// flight per window across summons** however many keystrokes and summons ask
/// ([`crate::reads::Reads`], keyed by the window): a browser that has stopped answering holds
/// one thread, for its bounded calls, and stalls no search and no quit, and a slow one is never
/// read twice at once (its interface thread serves UI Automation one call at a time). Only the
/// keystroke that starts a read waits for it, [`FIRST_WAIT`] at most. What a read finds is kept
/// until the summon ends: the next keystroke ranks the same tabs without crossing into the
/// browser again. Answers are by summon: a read begun in an earlier summon answers nobody in a
/// later one, and once it lands the later summon's late answer reads the window again
/// ([`OpenTabs::landed`]). A hide forgets everything, so nothing is held at rest.
pub struct OpenTabs {
    reads: crate::reads::Reads<crate::reads::Job<(u64, Arc<Vec<Tab>>)>, (u64, Arc<Vec<Tab>>)>,
    switches: crate::reads::Reads<crate::reads::Job<Result<(), String>>, Result<(), String>>,
    /// The closes in flight, one per tab, as the switches are.
    closes: crate::reads::Reads<crate::reads::Job<Result<Closed, String>>, Result<Closed, String>>,
    held: Arc<std::sync::Mutex<Held>>,
    reader: Reader,
    switcher: Switcher,
    /// What closes one tab, as `switcher` brings one forward.
    closer: Closer,
    /// The session files a Gecko window's addresses come from, held for the summon.
    sessions: Arc<crate::gecko_sessions::Sessions>,
    /// Each share server's clock, one call a server (CB3 m1), its answers held for the summon.
    clocks: Arc<crate::gecko_sessions::ShareClocks>,
    /// Where the Gecko profiles are.
    profiles: Profiles,
    /// The summon now, as [`Held::summon`], for a read's [`Deadline`] to end with its summon.
    current: Arc<std::sync::atomic::AtomicU64>,
}

/// The Gecko profile folders whose session files are read, given the processes of the windows
/// being read: only profiles one of them runs on.
pub type Profiles = Arc<dyn Fn(&[u32]) -> Vec<std::path::PathBuf> + Send + Sync>;

/// What reads one window's tabs, making each call into the browser only while the
/// [`Deadline`] allows.
pub type Reader = Arc<dyn Fn(&Open, &Deadline) -> Vec<Tab> + Send + Sync>;

/// What brings one tab to the front, acting only while its [`Deadline`] allows.
pub type Switcher = Arc<dyn Fn(&Where, &Deadline) -> Result<(), String> + Send + Sync>;

/// What closes one tab, acting only while its [`Deadline`] allows and only once its [`Asking`]
/// says it may ask the browser.
pub type Closer = Arc<dyn Fn(&Where, &Deadline, &Asking) -> Result<Closed, String> + Send + Sync>;

/// Whether a close has asked the browser yet, settled once between the closer and the wait for
/// it (CB2 m5): the closer asks only while the wait has not given up, and a wait that gives up
/// after the closer asked says that it asked, never that nothing happened.
#[derive(Default)]
pub struct Asking(std::sync::atomic::AtomicU8);

impl Asking {
    const WAITING: u8 = 0;
    const ASKED: u8 = 1;
    const GIVEN_UP: u8 = 2;

    /// The closer is about to press or send its keys: true, and from then on it has asked,
    /// unless the wait gave up first, when it must do nothing.
    pub fn ask(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.0
            .compare_exchange(Self::WAITING, Self::ASKED, SeqCst, SeqCst)
            .is_ok()
    }

    /// The wait ends: whether the closer had asked the browser by then. A closer that has not
    /// asked yet never will.
    fn give_up(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        match self
            .0
            .compare_exchange(Self::WAITING, Self::GIVEN_UP, SeqCst, SeqCst)
        {
            Ok(_) => false,
            Err(now) => now == Self::ASKED,
        }
    }
}

/// How a close ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closed {
    /// The tab is gone from its window's strip, read again after the browser was asked.
    Done,
    /// The browser was asked to close it, and had not answered when the wait ended.
    Asked,
    /// The browser was asked and the tab is still in its strip [`KEPT_AFTER`] later. Why is not
    /// guessed (a pinned tab, a page asking first, a browser still busy): it stayed open.
    Kept,
    /// The tab asked for is still there and another, titled this, is gone: the keys reached
    /// another tab (CB3 M9).
    Instead(String),
}

/// How long a tab may stay in its strip after the browser was asked to close it before it is
/// said to have stayed open, judged from readings that begin past it (CB3B M4): twice the slowest
/// close measured on the largest strips (2026-11-25): a scratch Edge 158 of 200 tabs, closed
/// through its close button's Invoke, answered gone within 556 ms of the asking (a bound from
/// above: its button search and its last reading are inside it; 66 tabs in view, read in 155 to
/// 367 ms), and a scratch Zen 1.24.3b of 200 tabs dropped a tab within 352 ms of Ctrl+W (its
/// strip read in 243 to 350 ms). Inside [`SWITCH_WAIT`], with room for the selection, the window
/// brought forward and one reading of a 200-tab strip after the bound. (CB3 M9 measured seven
/// tabs of a ten-tab Zen gone 143 to 203 ms after Ctrl+W; a pinned tab, an Essential and a page
/// asking before it leaves were still there 10 s after.)
pub const KEPT_AFTER: std::time::Duration = std::time::Duration::from_millis(1200);

/// How a close the browser was asked for came out, read from the window's strip as it was before
/// the asking (`before`, the last reading before the keys or the press, whose selected tab was
/// `selected`) and again until it settles (`read`, `None` when a reading could not be made):
/// [`Closed::Done`] once the recorded tab is gone from it; [`Closed::Kept`] when it is still there
/// in a reading that **began** [`KEPT_AFTER`] or more after the asking (CB3B M4: a reading of a
/// long strip that began before the bound and returned after it may show a tab that has left
/// since); at that same bound [`Closed::Instead`] in its place, when the tab `selected` names,
/// another than the one asked for, is gone (CB3B m1: the keys reached the tab in front, and a tab
/// that closed on its own sooner is no answer); [`Closed::Asked`] when `until` ends first. Never
/// "closed" on the keys or the press alone (CB2B M7).
pub fn settled_close(
    want: &Where,
    before: &[Found],
    selected: Option<&str>,
    until: &Deadline,
    read: &mut dyn FnMut() -> Option<Vec<Found>>,
) -> Closed {
    let asked = std::time::Instant::now();
    loop {
        if !until.allows() {
            return Closed::Asked;
        }
        let began = std::time::Instant::now();
        if let Some(strip) = read() {
            if pick_exact(&strip, want).is_none() {
                return Closed::Done;
            }
            if began.duration_since(asked) >= KEPT_AFTER {
                let instead = before.iter().find(|tab| {
                    !tab.key.is_empty()
                        && tab.key != want.key
                        && selected == Some(tab.key.as_str())
                        && !strip.iter().any(|now| now.key == tab.key)
                });
                return match instead {
                    Some(tab) => Closed::Instead(tab.title.clone()),
                    None => Closed::Kept,
                };
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// How Close Tab asked the browser to close a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Ctrl+W to the tab's window, the tab selected first.
    Keys,
    /// The tab's own close button, through UI Automation's Invoke.
    Invoke,
}

/// The tab an asking `sent` could have closed instead of the one asked for, for
/// [`settled_close`]'s `selected` (CB4 m1): for the keys, the tab in front before them
/// (`in_front`), which they reach should the selection move; for a close button's Invoke, none,
/// since it closes its own tab and no other, so a tab that closed on its own meanwhile is never
/// named instead.
pub fn could_reach(sent: Sent, in_front: Option<String>) -> Option<String> {
    match sent {
        Sent::Keys => in_front,
        Sent::Invoke => None,
    }
}

/// How a close is sent for a tab whose close `button` was found or not (CB4B m4): through the
/// button's Invoke when it has one, else Ctrl+W.
pub fn sent_by<T>(button: Option<&T>) -> Sent {
    match button {
        Some(_) => Sent::Invoke,
        None => Sent::Keys,
    }
}

/// Ctrl+W for the tab `title` names, once it is selected (D236 a): its window brought to the
/// front and seen there (`forward`), then, immediately before the keys, the recorded tab seen
/// still the selected one (`still_selected`, CB2B M6: a restored window, a new tab, a click or
/// a workspace switch can select another meanwhile), then the keys sent (`send`) once the wait
/// has not given up. Nothing is sent otherwise.
pub fn send_close_keys(
    title: &str,
    until: &Deadline,
    asking: &Asking,
    forward: &mut dyn FnMut() -> Result<(), String>,
    still_selected: &mut dyn FnMut() -> bool,
    send: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    let late = || "that browser is not answering".to_string();
    if !until.allows() {
        return Err(late());
    }
    forward()?;
    if !still_selected() {
        return Err(format!(
            "{title} is no longer the tab in front, so nothing was closed"
        ));
    }
    if !until.allows() || !asking.ask() {
        return Err(late());
    }
    if send() {
        Ok(())
    } else {
        Err(format!(
            "another window took the keyboard before {title} could be closed"
        ))
    }
}

/// What this summon has read, by window, which summon it is, and when it began.
struct Held {
    summon: u64,
    began: std::time::SystemTime,
    tabs: std::collections::HashMap<isize, Arc<Vec<Tab>>>,
}

impl Default for Held {
    fn default() -> Self {
        Self {
            summon: 0,
            began: std::time::SystemTime::now(),
            tabs: std::collections::HashMap::new(),
        }
    }
}

impl OpenTabs {
    /// Reads with [`read_window`] and switches with [`activate`], every wait ending once
    /// `quitting` is raised.
    pub fn new(quitting: crate::threads::Stop) -> Self {
        let tabs = Self::reading_with(
            quitting.clone(),
            Arc::new(read_window_until),
            Arc::new(activate_until),
        );
        // A share's clock is waited for no longer once Flashrail is quitting (CB3 m1).
        let clocks = Arc::clone(&tabs.clocks);
        tabs.with_profiles(Arc::new(move |browsers: &[u32]| {
            crate::gecko_sessions::profiles_on_disk(browsers, &clocks, &quitting)
        }))
    }

    /// Reads with `reader` and switches with `switcher`, for a case that stands in for a
    /// browser; no Gecko profile is read, so every window keeps its address field, until
    /// [`OpenTabs::with_profiles`] names some.
    pub fn reading_with(
        quitting: crate::threads::Stop,
        reader: Reader,
        switcher: Switcher,
    ) -> Self {
        Self {
            reads: crate::reads::Reads::jobs(quitting.clone()),
            switches: crate::reads::Reads::jobs(quitting.clone()),
            closes: crate::reads::Reads::jobs(quitting),
            held: Arc::default(),
            reader,
            switcher,
            closer: Arc::new(close_until),
            sessions: Arc::default(),
            clocks: Arc::default(),
            profiles: Arc::new(|_: &[u32]| Vec::new()),
            current: Arc::default(),
        }
    }

    /// Takes the Gecko profiles whose session files are read from `profiles`.
    pub fn with_profiles(mut self, profiles: Profiles) -> Self {
        self.profiles = profiles;
        self
    }

    /// Closes tabs with `closer`, for a case that stands in for a browser.
    pub fn closing_with(mut self, closer: Closer) -> Self {
        self.closer = closer;
        self
    }

    /// Closes the tab `want` describes (D217 b, D236 a: its own close button where the browser
    /// draws one, else the tab brought forward and Ctrl+W sent to its window), as
    /// [`OpenTabs::switch`] brings one forward: on a thread of its own, one in flight per tab,
    /// asking the browser nothing past [`SWITCH_WAIT`]. A browser asked that has not answered by
    /// then is said to have been asked (CB2 m5).
    pub async fn close(&self, want: &Where) -> Result<Closed, String> {
        let (closer, one) = (Arc::clone(&self.closer), want.clone());
        let key = format!("close:{}", want.to_entrypoint());
        let until = Deadline::after(SWITCH_WAIT);
        let asking = Arc::new(Asking::default());
        let asked = Arc::clone(&asking);
        let closing = self
            .closes
            .of(&key, Box::new(move || closer(&one, &until, &asked)));
        let closed = match tokio::time::timeout(SWITCH_WAIT, closing).await {
            Ok(Some(done)) => (*done).clone(),
            Ok(None) => Err("Flashrail is stopping".to_string()),
            Err(_) if asking.give_up() => Ok(Closed::Asked),
            Err(_) => Err("that browser is not answering".to_string()),
        };
        // The strip read this summon may no longer hold that tab: the next ask reads it again.
        if closed.is_ok() {
            let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
            held.tabs.remove(&want.window);
        }
        closed
    }

    /// How many session files this summon holds.
    pub fn sessions_held(&self) -> usize {
        self.sessions.held()
    }

    /// Brings the tab `want` describes to the front, on a thread of its own a quit does not
    /// wait for (one in flight per tab however often it is asked), so a browser that has
    /// stopped answering holds no runtime worker: past [`SWITCH_WAIT`] it is said to be not
    /// answering.
    pub async fn switch(&self, want: &Where) -> Result<(), String> {
        let (switcher, one) = (Arc::clone(&self.switcher), want.clone());
        let key = want.to_entrypoint();
        // The same moment the wait below ends at: a switch still running then selects nothing
        // and brings nothing forward, so the answer "not answering" stays true.
        let until = Deadline::after(SWITCH_WAIT);
        let switching = self
            .switches
            .of(&key, Box::new(move || switcher(&one, &until)));
        match tokio::time::timeout(SWITCH_WAIT, switching).await {
            Ok(Some(done)) => (*done).clone(),
            Ok(None) => Err("Flashrail is stopping".to_string()),
            Err(_) => Err("that browser is not answering".to_string()),
        }
    }

    /// A summon began or ended: what was read is let go, and the next ask reads again.
    pub fn forget(&self) {
        let mut held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        held.summon += 1;
        held.began = std::time::SystemTime::now();
        held.tabs = std::collections::HashMap::new();
        // A read for the summon that ended stops at its next step.
        self.current
            .store(held.summon, std::sync::atomic::Ordering::Release);
        drop(held);
        self.sessions.forget();
        self.clocks.forget();
    }

    /// When the summon held now began (or the last one ended): a browser history copy older
    /// than this may lack a page opened in it.
    pub fn summon_began(&self) -> std::time::SystemTime {
        self.held.lock().unwrap_or_else(|p| p.into_inner()).began
    }

    /// How many windows are being read now.
    pub fn in_flight(&self) -> usize {
        self.reads.in_flight()
    }

    /// How many windows' tabs this summon holds.
    pub fn held(&self) -> usize {
        self.held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .tabs
            .len()
    }

    /// The tabs of `windows` this summon holds, in their order; each other window's read is
    /// started, and waited for [`FIRST_WAIT`] at most, by the ask that starts it, or found in
    /// flight and not waited for. `late` when a read is still out: its tabs come with
    /// [`OpenTabs::landed`]. The read keeps each address only where `vouch` finds it in that
    /// browser's history ([`vouched`]).
    pub async fn of(&self, windows: &[Open], vouch: &Vouch) -> Asked {
        let asks = windows.iter().map(|open| self.of_window(open, vouch));
        let answers = futures_util::future::join_all(asks).await;
        Asked {
            late: answers.iter().any(|(_, late)| *late),
            tabs: answers
                .iter()
                .flat_map(|(tabs, _)| tabs.iter().cloned())
                .collect(),
        }
    }

    /// The tabs of `windows` once every read for them has landed, [`LATE_WAIT`] at most:
    /// everything this summon holds for them then. A window whose read in flight began in an
    /// earlier summon is read again for this one once that read leaves (its answer dropped),
    /// so there is still one read per window at a time.
    pub async fn landed(&self, windows: &[Open], vouch: &Vouch) -> Vec<Tab> {
        let waits = windows.iter().map(|open| async move {
            let landing = async {
                let summon = match self.holding(open.window) {
                    Ok(tabs) => return tabs,
                    Err(summon) => summon,
                };
                if let Some(answer) = self.reads.running(&read_key(open.window)).await {
                    if answer.0 == summon {
                        return Arc::clone(&answer.1);
                    }
                }
                match self.holding(open.window) {
                    Ok(tabs) => return tabs,
                    Err(now) if now != summon => return Arc::default(),
                    Err(_) => {}
                }
                match self.read(open, vouch, summon).await {
                    Some((of, tabs)) if of == summon => tabs,
                    _ => Arc::default(),
                }
            };
            tokio::time::timeout(LATE_WAIT, landing)
                .await
                .unwrap_or_default()
        });
        futures_util::future::join_all(waits)
            .await
            .iter()
            .flat_map(|tabs| tabs.iter().cloned())
            .collect()
    }

    /// What this summon holds for `window`, or the summon it is when it holds nothing.
    fn holding(&self, window: isize) -> Result<Arc<Vec<Tab>>, u64> {
        let held = self.held.lock().unwrap_or_else(|p| p.into_inner());
        match held.tabs.get(&window) {
            Some(tabs) => Ok(Arc::clone(tabs)),
            None => Err(held.summon),
        }
    }

    /// A window's tabs, and whether its read is still out.
    async fn of_window(&self, open: &Open, vouch: &Vouch) -> (Arc<Vec<Tab>>, bool) {
        let summon = match self.holding(open.window) {
            Ok(tabs) => return (tabs, false),
            Err(summon) => summon,
        };
        // A read in flight, this summon's or an earlier one's, is not waited for and not
        // joined by a second: its tabs, or this summon's read after it, come late.
        if self.reads.is_running(&read_key(open.window)) {
            return (Arc::default(), true);
        }
        match tokio::time::timeout(FIRST_WAIT, self.read(open, vouch, summon)).await {
            Ok(Some((of, tabs))) if of == summon => (tabs, false),
            Ok(Some(_)) | Err(_) => (Arc::default(), true),
            Ok(None) => (Arc::default(), false),
        }
    }

    /// The read of `open` for `summon`, or the read already in flight for that window, which
    /// answers the summon it began in.
    fn read(
        &self,
        open: &Open,
        vouch: &Vouch,
        summon: u64,
    ) -> impl std::future::Future<Output = Option<(u64, Arc<Vec<Tab>>)>> + '_ {
        let (reader, one) = (Arc::clone(&self.reader), open.clone());
        let (sessions, profiles) = (Arc::clone(&self.sessions), Arc::clone(&self.profiles));
        let held = Arc::clone(&self.held);
        let key = read_key(open.window);
        // Every step of the read starts only while this allows: past READ_DEADLINE, or once
        // the summon it reads for has ended, the read leaves within one step (LATE_WAIT).
        let until = Deadline::after(READ_DEADLINE).while_summon(Arc::clone(&self.current), summon);
        let vouch: Vouch = {
            let (vouch, until) = (Arc::clone(vouch), until.clone());
            Arc::new(move |browser: &str, forms: &[String]| until.allows() && vouch(browser, forms))
        };
        async move {
            self.reads
                .of(&key, Box::new(move || {
                    let read = reader(&one, &until);
                    // A Gecko window's addresses from its session file; a window none holds
                    // (Chromium's are unshared) keeps its address field, vouched.
                    let saved = match one.family {
                        Family::Firefox if until.allows() => sessions.of_until(
                            &profiles(&window_process(one.window)),
                            &|| until.allows(),
                        ),
                        _ => Vec::new(),
                    };
                    let tabs = match crate::gecko_sessions::addressed(read, &saved) {
                        Ok(found) => {
                            let mut tabs = found.tabs;
                            for at in found.to_vouch {
                                let mut kept = vouched(vec![tabs[at].clone()], &vouch);
                                tabs[at].address = kept.pop().and_then(|tab| tab.address);
                            }
                            tabs
                        }
                        Err(tabs) => vouched(tabs, &vouch),
                    };
                    let tabs = Arc::new(tabs);
                    // Kept by the read itself, so a search that stopped waiting still finds it.
                    let mut held = held.lock().unwrap_or_else(|p| p.into_inner());
                    if held.summon == summon {
                        held.tabs.insert(one.window, Arc::clone(&tabs));
                    }
                    (summon, tabs)
                }))
                .await
                .map(|answer| (answer.0, Arc::clone(&answer.1)))
        }
    }
}

/// What a search's ask for tabs found.
#[derive(Debug, Default)]
pub struct Asked {
    pub tabs: Vec<Tab>,
    /// A read of this summon is still out: its tabs come with [`OpenTabs::landed`].
    pub late: bool,
}

/// A read's key in the table: the window, so one window is read once at a time whichever
/// summon asks; the summon a read belongs to travels with its answer.
fn read_key(window: isize) -> String {
    window.to_string()
}

/// The process that owns `window`, alone; none when the window is gone.
#[cfg(windows)]
fn window_process(window: isize) -> Vec<u32> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    // SAFETY: a window handle is only read by the call, and a gone one answers 0.
    unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut pid)) };
    if pid == 0 {
        Vec::new()
    } else {
        vec![pid]
    }
}

#[cfg(not(windows))]
fn window_process(_window: isize) -> Vec<u32> {
    Vec::new()
}

#[cfg(windows)]
pub use windows_impl::{
    activate, activate_until, close_until, read, read_window, read_window_until,
};

/// The plumbing, for the other thing in this codebase that talks to UI
/// Automation.
///
/// [`crate::controls`] presses a named control in somebody else's window, and
/// it needs exactly these four: an apartment that will not hang, an element's
/// name, an element's kind, and the provider's own identifier for it. Written
/// again over there they would be a second answer to "which apartment" and a
/// second answer to "what is a thing's identity", which is the shape rule 22
/// exists to stop. The rules in the note at the top of this file are the rules
/// over there too, and sharing the code is what keeps that true.
#[cfg(windows)]
pub(crate) use windows_impl::{client, control_type, name_of, runtime_id, with_com};

#[cfg(all(windows, test))]
pub(crate) use windows_impl::{cost, dump, read_window_then};

#[cfg(windows)]
mod windows_impl {
    use super::{
        Deadline, Tab, Where, CONNECTION_TIMEOUT_MS, ELEMENT_BUDGET, FIELD_BELOW_STRIP,
        FIELD_BUDGET, READ_DEADLINE, TABS_PER_WINDOW, TRANSACTION_TIMEOUT_MS,
        TAB_STRIP_DEPTH,
    };
    use crate::browsers::Family;

    use windows::core::Interface;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Ole::{
        SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
    };
    use windows::Win32::System::Variant::{VariantClear, VT_BOOL, VT_BSTR};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest,
        IUIAutomationElement, IUIAutomationSelectionItemPattern, TreeScope_Children,
        UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
        UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_NamePropertyId,
        UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
        UIA_TabItemControlTypeId, UIA_ValueValuePropertyId, UIA_E_TIMEOUT, UIA_PROPERTY_ID,
    };

    /// What every element in a walk is asked for, in one go.
    ///
    /// **This is not a cache in the sense rule 2 forbids.** It is created
    /// inside the call that uses it and dropped before that call returns, and
    /// it holds nothing between two queries. What it does is say, once,
    /// "whenever you hand me an element, hand me its type and its name with
    /// it", which turns three round trips into another program's process per
    /// element into one.
    ///
    /// The walk is where the whole read spends itself, measured, so this is
    /// where the only optimisation in this module belongs.
    fn asking_for(automation: &IUIAutomation) -> windows::core::Result<IUIAutomationCacheRequest> {
        // SAFETY: the request comes from the automation object and both are
        // released by Drop.
        unsafe {
            let request = automation.CreateCacheRequest()?;
            request.AddProperty(UIA_ControlTypePropertyId)?;
            request.AddProperty(UIA_NamePropertyId)?;
            // Which edit field is the address field and what it holds, and which tab is
            // selected, at no crossing of their own: once the walk has ended, nothing in a
            // read crosses into the browser again, so a browser that stops answering after its
            // strip holds the read for one transaction at most.
            request.AddProperty(UIA_ClassNamePropertyId)?;
            request.AddProperty(UIA_AutomationIdPropertyId)?;
            request.AddProperty(UIA_ValueValuePropertyId)?;
            request.AddProperty(UIA_SelectionItemIsSelectedPropertyId)?;
            Ok(request)
        }
    }

    /// Runs some work with COM up, and takes it down again.
    ///
    /// **Multi-threaded, unlike every other COM user in this codebase.** The
    /// others talk to an in-process audio API. This one makes calls that cross
    /// into another program's process, and a single-threaded apartment that
    /// does that without pumping messages is the classic way to hang. There is
    /// no message loop on a blocking pool thread, so the apartment has to be
    /// one that does not need one.
    ///
    /// `RPC_E_CHANGED_MODE` means somebody already put this thread in an
    /// apartment. That is fine to work in and must not be torn down here,
    /// which is what the flag carries.
    pub(crate) fn with_com<T>(
        work: impl FnOnce() -> windows::core::Result<T>,
    ) -> windows::core::Result<T> {
        // Never on the UI thread, where a cross-process wait pumps the
        // window's messages.
        crate::com::refuse_on_ui_thread(&"UI Automation")?;

        // SAFETY: initialised and uninitialised on the same thread around the
        // whole call, and every interface is released by its own Drop before
        // the uninitialise below.
        unsafe {
            let initialised = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let result = work();

            if initialised {
                CoUninitialize();
            }

            result
        }
    }

    /// The name of an element, or an empty string.
    ///
    /// From what the walk already asked for where there is one, and from the
    /// element itself otherwise, so this reads correctly whether or not it was
    /// handed an element that came out of a cached walk.
    pub(crate) fn name_of(element: &IUIAutomationElement) -> String {
        // SAFETY: reads one property from a live element.
        unsafe {
            element
                .CachedName()
                .or_else(|_| element.CurrentName())
                .map(|name| name.to_string())
                .unwrap_or_default()
        }
    }

    /// The provider's own identifier for an element, as text.
    ///
    /// **This is what a tab is remembered by.** A title is not an identity: a
    /// page renames itself when it finishes loading, two tabs of the same site
    /// carry the same one, and a Chromium tab's accessible name has the tab's
    /// memory use appended to it, which is a different string every few
    /// seconds. A position is not an identity either, for the obvious reason.
    ///
    /// A runtime identifier is what UI Automation offers instead. It is
    /// assigned by whoever provides the element, it does not change while that
    /// element lives, and it is not reused by a later one. It means nothing
    /// outside this desktop session and is never persisted.
    pub(crate) fn runtime_id(element: &IUIAutomationElement) -> Option<String> {
        // SAFETY: the array comes from the call above, is read only between
        // the bounds it reports for the one dimension a runtime identifier
        // has, and is destroyed on every way out including the early ones.
        unsafe {
            let array = element.GetRuntimeId().ok()?;

            let read = (|| {
                let low = SafeArrayGetLBound(array, 1).ok()?;
                let high = SafeArrayGetUBound(array, 1).ok()?;
                let mut parts: Vec<String> = Vec::new();

                for at in low..=high {
                    let mut value = 0i32;
                    SafeArrayGetElement(array, &at, (&raw mut value).cast()).ok()?;
                    parts.push(value.to_string());
                }

                (!parts.is_empty()).then(|| parts.join("."))
            })();

            let _ = SafeArrayDestroy(array);
            read
        }
    }

    /// What kind of control an element is. See [`name_of`] on the two reads.
    pub(crate) fn control_type(element: &IUIAutomationElement) -> i32 {
        // SAFETY: reads one property from a live element.
        unsafe {
            element
                .CachedControlType()
                .or_else(|_| element.CurrentControlType())
                .map(|it| it.0)
                .unwrap_or(0)
        }
    }

    /// Every tab item under a window, in the order the strip has them.
    ///
    /// Breadth first, and it stops as soon as a level has produced any tab.
    /// **That is the important clause, not the depth.** Every tab of a window
    /// is a sibling of every other, so the level holding the first one holds
    /// them all, and there is never a reason to look below it. A browser
    /// window's whole tree runs to thousands of elements once a page is
    /// involved; the furniture above the strip runs to a few dozen.
    ///
    /// Bounded three ways beyond that: a depth, an element budget, and a tab
    /// count. See the module note for why a read on a keystroke is the one
    /// place a tree walk has to be able to say "enough".
    #[cfg(test)]
    fn tab_items(
        automation: &IUIAutomation,
        asking: &IUIAutomationCacheRequest,
        root: &IUIAutomationElement,
    ) -> Vec<IUIAutomationElement> {
        walk(automation, asking, root, None, &Deadline::after(READ_DEADLINE)).tabs
    }

    /// What a walk of one window found.
    struct Walked {
        tabs: Vec<IUIAutomationElement>,
        field: Option<IUIAutomationElement>,
        /// A call ran out of the client's transaction, or the walk ran out of its time: the
        /// browser is not answering.
        timed_out: bool,
    }

    /// The tab items under a window as [`tab_items`] finds them, and, when `address` names the
    /// window's family, its address field ([`super::is_address_field`]) met on the way.
    ///
    /// The field is looked for at the levels the strip walk passes anyway (Edge has both at
    /// the eighth level), from the properties each element already came with, so finding it
    /// costs no crossing; below the strip's level it is looked for [`FIELD_BELOW_STRIP`]
    /// levels and [`FIELD_BUDGET`] elements at most, never through a page and never past the
    /// budget. A call that times out ends the walk and says so: the browser is not answering,
    /// and every further call would wait as long. So does reaching `until`: one call is made
    /// per parent element walked, so a browser answering each call slowly but within its wait
    /// would otherwise hold the read for as many calls as it has parents.
    fn walk(
        automation: &IUIAutomation,
        asking: &IUIAutomationCacheRequest,
        root: &IUIAutomationElement,
        address: Option<Family>,
        until: &Deadline,
    ) -> Walked {
        let mut walked = Walked {
            tabs: Vec::new(),
            field: None,
            timed_out: false,
        };
        // SAFETY: everything below comes from the automation object passed in
        // and releases on Drop.
        unsafe {
            let Ok(anything) = automation.CreateTrueCondition() else {
                return walked;
            };

            let mut level = vec![root.clone()];
            let (mut seen, mut below) = (0usize, 0usize);
            // The level whose children were the strip's tabs, once they were found.
            let mut strip_at: Option<usize> = None;
            let timed_out = windows::core::HRESULT(UIA_E_TIMEOUT as i32);

            for depth in 0..TAB_STRIP_DEPTH {
                let mut next = Vec::new();

                for parent in &level {
                    if !until.allows() {
                        walked.timed_out = true;
                        return walked;
                    }
                    /*
                     * A whole level of children in one crossing.
                     *
                     * Asking for the first child and then for each next
                     * sibling is the obvious way to write this and it was
                     * measurably the wrong one: every step is a call into the
                     * browser's process, and the walk was **39 of the 43
                     * milliseconds** a read took. Asking for all the children
                     * of a node at once, with the properties already attached,
                     * makes a level cost one crossing instead of one per
                     * element.
                     */
                    let children =
                        match parent.FindAllBuildCache(TreeScope_Children, &anything, asking) {
                            Ok(children) => children,
                            Err(err) if err.code() == timed_out => {
                                walked.timed_out = true;
                                return walked;
                            }
                            Err(_) => continue,
                        };

                    let count = children.Length().unwrap_or(0);

                    for at in 0..count {
                        let Ok(one) = children.GetElement(at) else {
                            continue;
                        };

                        seen += 1;
                        if strip_at.is_some() {
                            below += 1;
                        }

                        let kind = cached_kind(&one);

                        if kind == UIA_TabItemControlTypeId.0 {
                            // Tabs come from one level only: a level below the strip is
                            // somebody else's.
                            if strip_at.is_none() && walked.tabs.len() < TABS_PER_WINDOW {
                                walked.tabs.push(one);
                            }
                        } else if kind != UIA_DocumentControlTypeId.0 {
                            if walked.field.is_none()
                                && address.is_some_and(|family| {
                                    super::address_field(
                                        family,
                                        kind,
                                        &cached_text(one.CachedClassName()),
                                        &cached_text(one.CachedAutomationId()),
                                    )
                                })
                            {
                                walked.field = Some(one.clone());
                            }
                            // A document is a page. Everything else is
                            // furniture, and furniture is what a strip is
                            // made of.
                            next.push(one);
                        }

                        if seen >= ELEMENT_BUDGET || below >= FIELD_BUDGET {
                            return walked;
                        }
                    }
                }

                if strip_at.is_none() && !walked.tabs.is_empty() {
                    strip_at = Some(depth);
                }
                let done = strip_at.is_some_and(|at| {
                    address.is_none() || walked.field.is_some() || depth >= at + FIELD_BELOW_STRIP
                });
                if done || next.is_empty() {
                    break;
                }

                level = next;
            }

            walked
        }
    }

    fn cached_text(text: windows::core::Result<windows::core::BSTR>) -> String {
        text.map(|text| text.to_string()).unwrap_or_default()
    }

    /// An element's kind as its walk brought it, with no crossing of its own.
    fn cached_kind(element: &IUIAutomationElement) -> i32 {
        // SAFETY: reads one cached property from a live element.
        unsafe { element.CachedControlType().map(|it| it.0).unwrap_or(0) }
    }

    /// An element's name as its walk brought it, with no crossing of its own.
    fn cached_name(element: &IUIAutomationElement) -> String {
        // SAFETY: reads one cached property from a live element.
        cached_text(unsafe { element.CachedName() })
    }

    /// A text property the walk's request brought, read with no crossing of its own; `None`
    /// when it did not come as text.
    fn cached_string(element: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<String> {
        // SAFETY: the variant comes from the element and is cleared before it goes; its text
        // is read only when its type says it holds text.
        unsafe {
            let mut value = element.GetCachedPropertyValue(id).ok()?;
            let text = (value.Anonymous.Anonymous.vt == VT_BSTR)
                .then(|| value.Anonymous.Anonymous.Anonymous.bstrVal.to_string());
            let _ = VariantClear(&mut value);
            text
        }
    }

    /// A yes-or-no property the walk's request brought, read with no crossing of its own;
    /// no when it did not come.
    fn cached_bool(element: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> bool {
        // SAFETY: as `cached_string`, the flag read only when the type says it holds one.
        unsafe {
            let Ok(mut value) = element.GetCachedPropertyValue(id) else {
                return false;
            };
            let on = value.Anonymous.Anonymous.vt == VT_BOOL
                && value.Anonymous.Anonymous.Anonymous.boolVal.0 != 0;
            let _ = VariantClear(&mut value);
            on
        }
    }

    /// What a window's address field holds, as the walk brought it; `None` when it did not
    /// come.
    fn field_of(element: &IUIAutomationElement) -> Option<String> {
        cached_string(element, UIA_ValueValuePropertyId)
    }

    /// Whether a tab is the one in front of its own window, as the walk brought it.
    fn is_selected(element: &IUIAutomationElement) -> bool {
        cached_bool(element, UIA_SelectionItemIsSelectedPropertyId)
    }

    /// The open tabs of the given browser windows, one [`read_window`] each, for the probes.
    ///
    /// Called with an empty list it creates no automation object at all, which is what makes
    /// a machine with no browser running cost nothing: the caller filters the window list
    /// first and this never runs.
    pub fn read(windows: &[super::Open]) -> Vec<Tab> {
        windows.iter().flat_map(read_window).collect()
    }

    /// The client every UI Automation call in Flashrail is made through, with the connection and
    /// transaction timeouts set (they are the process's, [`TRANSACTION_TIMEOUT_MS`]). The only
    /// place one is made. Called with COM up.
    pub(crate) fn client() -> windows::core::Result<IUIAutomation2> {
        // SAFETY: made and configured on the calling thread, released by Drop.
        unsafe {
            let client: IUIAutomation2 = crate::com::create(&CUIAutomation8, CLSCTX_ALL)?;
            client.SetConnectionTimeout(CONNECTION_TIMEOUT_MS)?;
            client.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS)?;
            Ok(client)
        }
    }

    /// The open tabs of one browser window, the tab in front with its address
    /// ([`super::front_address`]).
    ///
    /// The client is `CUIAutomation8`, whose connection and transaction timeouts are set
    /// ([`CONNECTION_TIMEOUT_MS`], [`TRANSACTION_TIMEOUT_MS`]), and every fact of a tab comes
    /// with the walk's own requests, so a browser that has stopped answering costs the
    /// connection's wait or two calls' (a call that runs out is tried once more), not UI
    /// Automation's own 20 s per call; the walk ends at [`READ_DEADLINE`] whatever its calls
    /// cost. A walk that timed out twice gives no tabs: a partial strip is not answered.
    pub fn read_window(open: &super::Open) -> Vec<Tab> {
        read_window_until(open, &Deadline::after(READ_DEADLINE))
    }

    /// [`read_window`], each call into the browser made only while `until` allows.
    pub fn read_window_until(open: &super::Open, until: &Deadline) -> Vec<Tab> {
        read_window_then(open, until, &|| {})
    }

    /// [`read_window_until`], running `again` before it walks a second time after a call ran
    /// out: the moment a case's stand-in browser, slow once, is let go.
    pub(crate) fn read_window_then(
        open: &super::Open,
        until: &Deadline,
        again: &dyn Fn(),
    ) -> Vec<Tab> {
        with_com(|| {
            // SAFETY: every interface below comes from the call above it and
            // releases on Drop before COM is torn down.
            unsafe {
                let automation: IUIAutomation = client()?.cast()?;
                let asking = asking_for(&automation)?;
                let mut out = Vec::new();

                // A window that closed between being listed and being read has no tabs.
                let Ok(root) = automation.ElementFromHandle(HWND(open.window as *mut _)) else {
                    return Ok(out);
                };

                let mut walked = walk(&automation, &asking, &root, Some(open.family), &until);
                if walked.timed_out && until.allows() {
                    // One call ran out: under load a browser can be slow once, and losing its
                    // tabs for the summon is worse than a second try.
                    again();
                    walked = walk(&automation, &asking, &root, Some(open.family), &until);
                }
                if walked.timed_out {
                    return Ok(out);
                }
                let items = walked.tabs;
                let selected: Vec<bool> = items.iter().map(is_selected).collect();
                let field = walked.field.as_ref().and_then(field_of);
                // What the field holds, unvouched: the history decides whether it is shown.
                let front = super::front_address(
                    field.as_deref(),
                    selected.iter().filter(|it| **it).count(),
                );

                for (index, (item, active)) in items.into_iter().zip(selected).enumerate() {
                    let title = cached_name(&item);

                    if title.is_empty() {
                        continue;
                    }

                    out.push(Tab {
                        address: front.clone().filter(|_| active),
                        id: cached_string(&item, UIA_AutomationIdPropertyId).unwrap_or_default(),
                        browser: open.browser.clone(),
                        program: open.program.clone(),
                        window: open.window,
                        index,
                        title,
                        active,
                        key: runtime_id(&item).unwrap_or_default(),
                    });
                }

                Ok(out)
            }
        })
        .unwrap_or_default()
    }

    /// Brings one tab to the front of its window, and the window to the front.
    ///
    /// Reads the strip again rather than trusting the position it was listed
    /// at. See [`super::pick`] for why, and for what happens when the tab that
    /// was listed is no longer there: this returns an error saying so, because
    /// activating the wrong tab is worse than activating none.
    ///
    /// With [`client`]'s timeouts, as a read; [`super::OpenTabs::switch`]
    /// runs it on a thread of its own. Past `until` (the switch's wait given up) it selects no
    /// tab and brings no window forward: it asks after the walk, before the selection and
    /// before the focus.
    pub fn activate(want: &Where) -> Result<(), String> {
        activate_until(want, &Deadline::after(super::SWITCH_WAIT))
    }

    /// [`activate`], acting only while `until` allows.
    pub fn activate_until(want: &Where, until: &Deadline) -> Result<(), String> {
        let late =|| "that browser is not answering".to_string();
        with_com(|| {
            // SAFETY: as `read`.
            unsafe {
                let automation: IUIAutomation = client()?.cast()?;
                let asking = asking_for(&automation)?;
                let root = automation.ElementFromHandle(HWND(want.window as *mut _))?;
                let walked = walk(&automation, &asking, &root, None, until);
                if walked.timed_out || !until.allows() {
                    return Ok(Err(late()));
                }
                let items = walked.tabs;

                let strip: Vec<super::Found> = items
                    .iter()
                    .map(|item| super::Found {
                        key: runtime_id(item).unwrap_or_default(),
                        title: cached_name(item),
                    })
                    .collect();

                let Some(at) = super::pick(&strip, want) else {
                    return Ok(Err(format!("{} is no longer open", want.title)));
                };

                let pattern = items[at]
                    .GetCurrentPattern(UIA_SelectionItemPatternId)?
                    .cast::<IUIAutomationSelectionItemPattern>()?;

                if !until.allows() {
                    return Ok(Err(late()));
                }
                pattern.Select()?;
                Ok(Ok(()))
            }
        })
        .map_err(|err| format!("that browser would not answer: {err}"))?
        .and_then(|()| {
            // The tab is in front of its window; the window may be behind
            // three others. Both halves or the row did nothing visible.
            if !until.allows() {
                return Err(late());
            }
            crate::windowing::focus(want.window)
        })
    }

    /// How long a close by the keyboard waits for its tab to be selected and its window to come
    /// to the front, inside the close's own deadline.
    const IN_FRONT_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

    /// Closes one tab (D217 b, D236 a). Where the browser draws a close button on the tab that UI
    /// Automation reaches (Chromium's "Close"), it is pressed through its Invoke pattern: the
    /// browser closes the tab as a click would, asking first where the page asks. Where it draws
    /// none (Zen's tabs are one element, the button drawn only under the pointer), the tab is
    /// selected, its window brought to the front, and once both hold, Ctrl+W is sent to that
    /// window alone ([`crate::input::ctrl_to`]): the browser closes the tab in front and shows the
    /// next. Reads the strip again and acts only on the tab whose identifier the row recorded
    /// ([`super::pick_exact`]); a tab that is gone is said, and nothing is pressed or sent. Past
    /// `until`, or once the wait for it gave up (`gate`), nothing is pressed or sent. Ctrl+W goes
    /// only to a tab seen still selected right before it ([`super::send_close_keys`]), and the
    /// answer is read back from the strip ([`super::settled_close`]).
    pub fn close_until(
        want: &Where,
        until: &Deadline,
        gate: &super::Asking,
    ) -> Result<super::Closed, String> {
        use windows::Win32::UI::Accessibility::{
            IUIAutomationInvokePattern, UIA_ButtonControlTypeId, UIA_InvokePatternId,
        };
        let late = || "that browser is not answering".to_string();
        // One COM scope from the first reading of the strip to the last, so the recorded tab's
        // element and its selection pattern live through the wait for the window (CB2B M6).
        let closed = with_com(|| {
            // SAFETY: as `read`.
            unsafe {
                let automation: IUIAutomation = client()?.cast()?;
                let asking = asking_for(&automation)?;
                let root = automation.ElementFromHandle(HWND(want.window as *mut _))?;
                let read = |until: &Deadline| {
                    let walked = walk(&automation, &asking, &root, None, until);
                    (!walked.timed_out && until.allows()).then(|| {
                        let found: Vec<super::Found> = walked
                            .tabs
                            .iter()
                            .map(|item| super::Found {
                                key: runtime_id(item).unwrap_or_default(),
                                title: cached_name(item),
                            })
                            .collect();
                        (walked.tabs, found)
                    })
                };
                let Some((items, strip)) = read(until) else {
                    return Ok(Err(late()));
                };
                let Some(at) = super::pick_exact(&strip, want) else {
                    return Ok(Err(format!("{} is no longer open", want.title)));
                };
                // The tab in front in this last reading before the keys or the press: the one
                // keys would reach were the selection not to move (CB3B m1).
                let in_front = items
                    .iter()
                    .position(is_selected)
                    .map(|front| strip[front].key.clone());
                let anything = automation.CreateTrueCondition()?;
                let below = items[at].FindAllBuildCache(
                    windows::Win32::UI::Accessibility::TreeScope_Descendants,
                    &anything,
                    &asking,
                )?;
                let mut button = None;
                for index in 0..below.Length().unwrap_or(0) {
                    let Ok(one) = below.GetElement(index) else {
                        continue;
                    };
                    if cached_kind(&one) == UIA_ButtonControlTypeId.0
                        && super::is_close_button(
                            &cached_name(&one),
                            &cached_text(one.CachedClassName()),
                        )
                    {
                        button = Some(one);
                        break;
                    }
                }
                let sent = super::sent_by(button.as_ref());
                match button {
                    None => {
                        // Selected, then seen selected, before any key is sent.
                        let pattern = items[at]
                            .GetCurrentPattern(UIA_SelectionItemPatternId)?
                            .cast::<IUIAutomationSelectionItemPattern>()?;
                        if !until.allows() {
                            return Ok(Err(late()));
                        }
                        pattern.Select()?;
                        let seen = std::time::Instant::now() + IN_FRONT_WAIT;
                        while !pattern.CurrentIsSelected()?.as_bool() {
                            if !until.allows() || std::time::Instant::now() > seen {
                                return Ok(Err(format!(
                                    "{} could not be brought forward, so nothing was closed",
                                    want.title
                                )));
                            }
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        let sent = super::send_close_keys(
                            &want.title,
                            until,
                            gate,
                            &mut || bring_forward(want, until),
                            // Read again from the browser, not the cache: a tab gone answers
                            // an error, which is not selected.
                            &mut || {
                                pattern
                                    .CurrentIsSelected()
                                    .is_ok_and(|selected| selected.as_bool())
                            },
                            &mut || crate::input::ctrl_to(want.window, crate::input::VK_W),
                        );
                        if let Err(why) = sent {
                            return Ok(Err(why));
                        }
                    }
                    Some(button) => {
                        let pattern = button
                            .GetCurrentPattern(UIA_InvokePatternId)?
                            .cast::<IUIAutomationInvokePattern>()?;
                        if !until.allows() || !gate.ask() {
                            return Ok(Err(late()));
                        }
                        pattern.Invoke()?;
                    }
                }
                // What the browser did, read back from its strip against the strip before
                // (CB2B M7, CB3 M9).
                Ok(Ok(super::settled_close(
                    want,
                    &strip,
                    super::could_reach(sent, in_front).as_deref(),
                    until,
                    &mut || read(until).map(|(_, found)| found),
                )))
            }
        })
        .map_err(|err| format!("that browser would not answer: {err}"))?;
        closed
    }

    /// The window holding the tab `want` describes brought to the front and seen there, past
    /// [`IN_FRONT_WAIT`] or `until` given up.
    fn bring_forward(want: &Where, until: &Deadline) -> Result<(), String> {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        crate::windowing::focus(want.window)?;
        let seen = std::time::Instant::now() + IN_FRONT_WAIT;
        // SAFETY: takes nothing and returns a handle or null.
        while unsafe { GetForegroundWindow() }.0 as isize != want.window {
            if !until.allows() || std::time::Instant::now() > seen {
                return Err(format!(
                    "the window holding {} did not come to the front, so nothing was closed",
                    want.title
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(())
    }

    /// Where the time in a read goes, for a probe to print.
    ///
    /// The phases are separately interesting because they are separately
    /// avoidable. Standing the automation client up is the price of keeping
    /// nothing alive between queries and is paid once per query however many
    /// browsers are open; the walk and the per-tab reads are paid per window
    /// and per tab. Knowing which dominates is what says whether the "nothing
    /// lives between two questions" rule is expensive or free.
    #[cfg(test)]
    pub(crate) fn cost(windows: &[super::Open]) -> String {
        use std::time::Instant;

        let mut out = String::new();

        let _ = with_com(|| {
            // SAFETY: as `read`.
            unsafe {
                let at = Instant::now();
                let automation: IUIAutomation = client()?.cast()?;
                let asking = asking_for(&automation)?;
                out.push_str(&format!("  client stood up   {:?}\n", at.elapsed()));

                for open in windows {
                    let at = Instant::now();
                    let root = automation.ElementFromHandle(HWND(open.window as *mut _))?;
                    out.push_str(&format!(
                        "  {} window reached {:?}\n",
                        open.browser,
                        at.elapsed()
                    ));

                    let at = Instant::now();
                    let items = tab_items(&automation, &asking, &root);
                    out.push_str(&format!(
                        "  {} strip found    {:?} ({} tabs)\n",
                        open.browser,
                        at.elapsed(),
                        items.len()
                    ));

                    let at = Instant::now();
                    for item in &items {
                        let _ = name_of(item);
                    }
                    out.push_str(&format!(
                        "  {} names          {:?}\n",
                        open.browser,
                        at.elapsed()
                    ));

                    let at = Instant::now();
                    for item in &items {
                        let _ = runtime_id(item);
                    }
                    out.push_str(&format!(
                        "  {} keys           {:?}\n",
                        open.browser,
                        at.elapsed()
                    ));

                    let at = Instant::now();
                    for item in &items {
                        let _ = is_selected(item);
                    }
                    out.push_str(&format!(
                        "  {} which is front {:?}\n",
                        open.browser,
                        at.elapsed()
                    ));
                }

                Ok(())
            }
        });

        out
    }

    /// Dumps a window's tree, for a probe to print.
    ///
    /// Only ever called from `suite::real_tabs`. It exists because the shape
    /// of these trees is the one thing that cannot be reasoned about from
    /// here: it is whatever two browser vendors happen to build this year.
    #[cfg(test)]
    pub(crate) fn dump(handle: isize, depth: usize) -> String {
        let mut out = String::new();

        let _ = with_com(|| {
            // SAFETY: as `read`.
            unsafe {
                let automation: IUIAutomation = client()?.cast()?;
                let asking = asking_for(&automation)?;
                let root = automation.ElementFromHandle(HWND(handle as *mut _))?;

                let anything = automation.CreateTrueCondition()?;
                let mut level = vec![root];

                for at in 0..depth {
                    let mut next = Vec::new();

                    for parent in &level {
                        let Ok(children) =
                            parent.FindAllBuildCache(TreeScope_Children, &anything, &asking)
                        else {
                            continue;
                        };

                        for index in 0..children.Length().unwrap_or(0) {
                            let Ok(one) = children.GetElement(index) else {
                                continue;
                            };

                            // The level, counted as the walk counts it: the window's children
                            // are level 1.
                            out.push_str(&format!(
                                "{}L{} type {} name {:?}",
                                "  ".repeat(at + 1),
                                at + 1,
                                control_type(&one),
                                name_of(&one)
                            ));

                            if control_type(&one) == UIA_EditControlTypeId.0
                                || control_type(&one) == super::COMBO_BOX_CONTROL
                                || control_type(&one)
                                    == windows::Win32::UI::Accessibility::UIA_ButtonControlTypeId.0
                            {
                                out.push_str(&format!(
                                    " id {:?} class {:?}",
                                    cached_text(one.CachedAutomationId()),
                                    cached_text(one.CachedClassName()),
                                ));
                            }

                            if control_type(&one) == UIA_TabItemControlTypeId.0 {
                                out.push_str(&format!(
                                    " id {:?} runtime {:?} class {:?}",
                                    one.CurrentAutomationId()
                                        .map(|it| it.to_string())
                                        .unwrap_or_default(),
                                    runtime_id(&one),
                                    one.CurrentClassName()
                                        .map(|it| it.to_string())
                                        .unwrap_or_default(),
                                ));
                            }

                            out.push('\n');

                            if control_type(&one) != UIA_DocumentControlTypeId.0 {
                                next.push(one.clone());
                            }
                        }
                    }

                    if next.is_empty() {
                        break;
                    }

                    level = next;
                }

                Ok(())
            }
        });

        out
    }
}

#[cfg(not(windows))]
pub fn read(_windows: &[Open]) -> Vec<Tab> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn read_window(_open: &Open) -> Vec<Tab> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn read_window_until(_open: &Open, _until: &Deadline) -> Vec<Tab> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn activate(_want: &Where) -> Result<(), String> {
    Err("browser tabs are a Windows feature".to_string())
}

#[cfg(not(windows))]
pub fn activate_until(_want: &Where, _until: &Deadline) -> Result<(), String> {
    Err("browser tabs are a Windows feature".to_string())
}

#[cfg(not(windows))]
pub fn close_until(_want: &Where, _until: &Deadline, _asking: &Asking) -> Result<Closed, String> {
    Err("browser tabs are a Windows feature".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(index: usize, title: &str) -> Tab {
        Tab {
            browser: "Zen".to_string(),
            program: None,
            window: 42,
            index,
            title: title.to_string(),
            active: false,
            address: None,
            id: String::new(),
            key: format!("42.7.{index}"),
        }
    }

    /// A Gecko window's tabs take their addresses from the session file of a profile found on
    /// disk, unvouched, every tab not only the one in front; a Chromium window, which no session
    /// file holds, keeps its address field's, vouched. The summon's end lets the file go.
    #[test]
    fn a_gecko_window_takes_its_addresses_from_its_session_file() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(profile.join("sessionstore-backups")).expect("a profile");
        let json = r#"{"windows":[{"tabs":[
            {"entries":[{"url":"https://inbox.example/","title":"Inbox"}],"index":1},
            {"entries":[{"url":"https://board.example/","title":"Board"}],"index":1}]}]}"#;
        std::fs::write(
            profile.join(crate::gecko_sessions::RECOVERY),
            crate::gecko_sessions::tests::compressed(json.as_bytes()),
        )
        .expect("a session file");
        let reader: Reader = Arc::new(|open: &Open, _: &Deadline| {
            // Windows 9 and 10 have a tab in front opened since the browser last saved.
            let (titles, field): (&[&str], &str) = match open.window {
                9 => (&["New page", "Inbox", "Board"], "https://new.example/"),
                10 => (
                    &["Private page", "Inbox", "Board"],
                    "https://private.example/",
                ),
                _ => (&["Inbox", "Board"], "https://field.example/"),
            };
            titles
                .iter()
                .enumerate()
                .map(|(index, title)| {
                    let mut one = tab(index, title);
                    one.window = open.window;
                    one.browser = open.browser.clone();
                    one.active = index == 0;
                    // What the address field held for the tab in front.
                    one.address = (index == 0).then(|| field.to_string());
                    one
                })
                .collect()
        });
        let threads = crate::threads::Threads::new().expect("the threads");
        let profiles: Profiles = {
            let profile = profile.clone();
            Arc::new(move |_: &[u32]| vec![profile.clone()])
        };
        let tabs = OpenTabs::reading_with(
            threads.quitting(),
            reader,
            Arc::new(|_: &Where, _: &Deadline| Ok(())),
        )
        .with_profiles(profiles);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let windows = [
            Open {
                window: 7,
                browser: "Some Gecko".to_string(),
                family: Family::Firefox,
                program: None,
            },
            Open {
                window: 8,
                browser: "Some Chromium".to_string(),
                family: Family::Chromium,
                program: None,
            },
            Open {
                window: 9,
                browser: "Some Gecko".to_string(),
                family: Family::Firefox,
                program: None,
            },
            Open {
                window: 10,
                browser: "Some Gecko".to_string(),
                family: Family::Firefox,
                program: None,
            },
        ];
        // The history holds every page but the private one.
        let vouch: Vouch = Arc::new(|_: &str, forms: &[String]| {
            !forms.iter().any(|form| form.contains("private.example"))
        });
        // The keystroke waits a moment for the reads it starts; one that outlasts it (a loaded
        // machine, the session file read cold) gives its tabs in the late answer instead.
        let asked = runtime.block_on(async {
            let first = tabs.of(&windows, &vouch).await;
            if first.late {
                tabs.landed(&windows, &vouch).await
            } else {
                first.tabs
            }
        });
        let of = |window: isize| -> Vec<Option<String>> {
            asked
                .iter()
                .filter(|tab| tab.window == window)
                .map(|tab| tab.address.clone())
                .collect()
        };
        assert_eq!(
            of(7),
            [
                Some("https://inbox.example/".to_string()),
                Some("https://board.example/".to_string())
            ]
        );
        assert_eq!(of(8), [Some("https://field.example/".to_string()), None]);
        // L1PASSB M10: a Gecko window the file holds, whose tab in front is newer than the file,
        // keeps that tab's address field's address when the history vouches for it.
        let inbox_and_board = [
            Some("https://inbox.example/".to_string()),
            Some("https://board.example/".to_string()),
        ];
        assert_eq!(of(9)[0].as_deref(), Some("https://new.example/"));
        assert_eq!(of(9)[1..], inbox_and_board);
        assert_eq!(
            of(10)[0],
            None,
            "a page the history does not hold was shown"
        );
        assert_eq!(of(10)[1..], inbox_and_board);
        assert_eq!(tabs.sessions_held(), 1);
        tabs.forget();
        assert_eq!(tabs.sessions_held(), 0, "the session file is held past the summon");
    }

    /// A window of this process that receives no messages, destroyed when dropped.
    #[cfg(windows)]
    struct OwnWindow(isize);

    #[cfg(windows)]
    impl OwnWindow {
        fn new() -> Self {
            use windows::core::w;
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
            };
            // SAFETY: a predefined class, no creation data; destroyed by Drop on this thread.
            let window = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                )
            }
            .expect("a window");
            OwnWindow(window.0 as isize)
        }
    }

    #[cfg(windows)]
    impl Drop for OwnWindow {
        fn drop(&mut self) {
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            // SAFETY: a window this value made, on the thread that made it.
            let _ = unsafe { DestroyWindow(windows::Win32::Foundation::HWND(self.0 as *mut _)) };
        }
    }

    /// **A Gecko address box is a combo box** (D230 b, D231 c): Firefox's and Zen's
    /// `urlbar-input` is taken as a combo box or an edit field, Chromium's omnibox only as an
    /// edit field, and a combo box of another id is not an address field.
    #[test]
    #[cfg(windows)]
    fn a_gecko_address_box_is_a_combo_box() {
        use windows::Win32::UI::Accessibility::{
            UIA_ButtonControlTypeId, UIA_ComboBoxControlTypeId, UIA_EditControlTypeId,
        };
        let (combo, edit) = (UIA_ComboBoxControlTypeId.0, UIA_EditControlTypeId.0);
        assert!(address_field(Family::Firefox, combo, "", "urlbar-input"));
        assert!(address_field(Family::Firefox, edit, "", "urlbar-input"));
        assert!(!address_field(Family::Firefox, combo, "", "searchbar"));
        assert!(!address_field(Family::Firefox, UIA_ButtonControlTypeId.0, "", "urlbar-input"));
        assert!(address_field(Family::Chromium, edit, "OmniboxViewViews", ""));
        assert!(!address_field(Family::Chromium, combo, "OmniboxViewViews", ""));
    }

    /// A tab's close button is known by its class in any language (Chromium's, Gecko's) and by
    /// its English name; another button on the tab is not it.
    #[test]
    fn a_tabs_close_button_is_known_by_its_class_or_its_name() {
        assert!(is_close_button("Schließen", "TabCloseButton"));
        assert!(is_close_button("", "tab-close-button close-icon"));
        assert!(is_close_button("Close", ""));
        assert!(is_close_button("Close Tab", ""));
        assert!(!is_close_button("Mute tab", "TabAlertIndicator"));
        assert!(!is_close_button("Closed captions", ""));
    }

    /// **Closing a tab presses through the browser, and the summon's strip forgets it** (D217 b):
    /// the closer is asked with the tab's description, and the tabs this summon held for that
    /// window are read again at the next ask.
    #[test]
    fn closing_a_tab_presses_its_close_button_and_reads_the_strip_again() {
        let pressed: Arc<std::sync::Mutex<Vec<Where>>> = Arc::default();
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reader: Reader = {
            let reads = Arc::clone(&reads);
            Arc::new(move |open: &Open, _: &Deadline| {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut one = tab(0, "Inbox");
                one.window = open.window;
                vec![one]
            })
        };
        let threads = crate::threads::Threads::new().expect("the threads");
        let tabs = OpenTabs::reading_with(
            threads.quitting(),
            reader,
            Arc::new(|_: &Where, _: &Deadline| Ok(())),
        )
        .closing_with({
            let pressed = Arc::clone(&pressed);
            Arc::new(move |want: &Where, _: &Deadline, asking: &Asking| {
                assert!(asking.ask());
                pressed.lock().expect("pressed").push(want.clone());
                Ok(Closed::Done)
            })
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let windows = [Open {
            window: 5,
            browser: "Some Chromium".to_string(),
            family: Family::Chromium,
            program: None,
        }];
        let vouch: Vouch = Arc::new(|_: &str, _: &[String]| false);
        let want = tab(0, "Inbox").located();
        let want = Where { window: 5, ..want };
        runtime.block_on(async {
            tabs.landed(&windows, &vouch).await;
            tabs.close(&want).await.expect("closed");
            tabs.landed(&windows, &vouch).await;
        });
        assert_eq!(pressed.lock().expect("pressed").as_slice(), [want]);
        assert_eq!(
            reads.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "the strip was not read again after a tab closed"
        );
    }

    /// **A close acts only on the tab whose identifier the row recorded** (CB2 m4): with the key
    /// read, another tab of the same title at the same place is never the one closed; with no
    /// key, none is, where a switch would still take the title's nearest.
    #[test]
    fn a_close_picks_a_tab_by_its_identifier_alone() {
        let found = |key: &str, title: &str| Found {
            key: key.to_string(),
            title: title.to_string(),
        };
        let strip = [found("7", "Inbox"), found("9", "Inbox")];
        let want = |key: &str| Where {
            window: 1,
            index: 0,
            title: "Inbox".to_string(),
            key: key.to_string(),
        };
        assert_eq!(pick_exact(&strip, &want("9")), Some(1));
        assert_eq!(
            pick_exact(&strip, &want("3")),
            None,
            "a gone tab named another"
        );
        assert_eq!(
            pick_exact(&strip, &want("")),
            None,
            "a tab with no key was closed"
        );
        assert_eq!(pick(&strip, &want("")), Some(0));
    }

    /// **A close the browser answers late is said to have asked** (CB2 m5): a closer that asks and
    /// then takes past [`SWITCH_WAIT`] is answered "asked", and the strip is read again; one still
    /// waiting to ask when the wait ends is answered "not answering" and, waking, asks nothing.
    #[test]
    fn a_close_answered_late_says_it_asked() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let threads = crate::threads::Threads::new().expect("the threads");
        let reader: Reader = Arc::new(|_: &Open, _: &Deadline| Vec::new());
        let still: Switcher = Arc::new(|_: &Where, _: &Deadline| Ok(()));
        let late = SWITCH_WAIT + std::time::Duration::from_millis(300);
        let asked = OpenTabs::reading_with(threads.quitting(), reader.clone(), still.clone())
            .closing_with(Arc::new(move |_: &Where, _: &Deadline, asking: &Asking| {
                assert!(asking.ask());
                std::thread::sleep(late);
                Ok(Closed::Done)
            }));
        let want = Where {
            window: 5,
            ..tab(0, "Inbox").located()
        };
        assert_eq!(runtime.block_on(asked.close(&want)), Ok(Closed::Asked));

        let refused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waking = Arc::clone(&refused);
        let slow = OpenTabs::reading_with(threads.quitting(), reader, still).closing_with(
            Arc::new(move |_: &Where, _: &Deadline, asking: &Asking| {
                std::thread::sleep(late);
                waking.store(!asking.ask(), std::sync::atomic::Ordering::SeqCst);
                Ok(Closed::Done)
            }),
        );
        assert_eq!(
            runtime.block_on(slow.close(&want)),
            Err("that browser is not answering".to_string())
        );
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(
            refused.load(std::sync::atomic::Ordering::SeqCst),
            "a closer that woke after the wait gave up was let ask"
        );
    }

    /// **Ctrl+W goes only to a tab still selected right before it** (CB2B M6): with its window
    /// in front but another tab selected meanwhile, nothing is sent and the answer says so; with
    /// it still selected, the keys are sent once; a window that never came forward sends nothing.
    #[test]
    fn a_tab_deselected_before_the_keys_is_never_closed() {
        let until = Deadline::after(std::time::Duration::from_secs(5));
        let sent = std::cell::Cell::new(0);
        let mut send = || {
            sent.set(sent.get() + 1);
            true
        };
        let answer = send_close_keys(
            "Inbox",
            &until,
            &Asking::default(),
            &mut || Ok(()),
            &mut || false,
            &mut send,
        );
        assert_eq!(
            answer,
            Err("Inbox is no longer the tab in front, so nothing was closed".to_string())
        );
        assert_eq!(sent.get(), 0, "the keys were sent to another tab");
        let behind = send_close_keys(
            "Inbox",
            &until,
            &Asking::default(),
            &mut || Err("not in front".to_string()),
            &mut || true,
            &mut send,
        );
        assert!(behind.is_err());
        assert_eq!(sent.get(), 0);
        let asking = Asking::default();
        let answer = send_close_keys(
            "Inbox",
            &until,
            &asking,
            &mut || Ok(()),
            &mut || true,
            &mut send,
        );
        assert_eq!(answer, Ok(()));
        assert_eq!(sent.get(), 1);
    }

    /// **A close is said to have happened only once its tab is gone from the strip** (CB2B M7,
    /// CB3 M9), read against the strip before: a tab gone at the second reading is closed; one
    /// that takes three quarters of [`KEPT_AFTER`] to leave (a close a busy browser animates) is
    /// closed, not said to have stayed; one still there [`KEPT_AFTER`] later stayed open; with
    /// the deadline passed first the browser was only asked; and when the tab that was in front is
    /// gone at the bound while the one asked for is still there, that other tab is named.
    #[test]
    fn a_tab_still_in_its_strip_is_said_to_have_stayed_open() {
        let want = Where {
            window: 1,
            index: 0,
            title: "Inbox".to_string(),
            key: "7".to_string(),
        };
        let strip = |keys: &[&str]| -> Vec<Found> {
            keys.iter()
                .map(|key| Found {
                    key: key.to_string(),
                    title: if *key == "9" { "Drafts" } else { "Inbox" }.to_string(),
                })
                .collect()
        };
        let before = strip(&["7", "9"]);
        let until = Deadline::after(std::time::Duration::from_secs(10));
        let reads = std::cell::Cell::new(0);
        let gone = settled_close(&want, &before, Some("7"), &until, &mut || {
            reads.set(reads.get() + 1);
            Some(if reads.get() < 2 {
                strip(&["7", "9"])
            } else {
                strip(&["9"])
            })
        });
        assert_eq!(gone, Closed::Done);
        let began = std::time::Instant::now();
        let slow = settled_close(&want, &before, Some("7"), &until, &mut || {
            Some(if began.elapsed() < KEPT_AFTER * 3 / 4 {
                strip(&["7", "9"])
            } else {
                strip(&["9"])
            })
        });
        assert_eq!(
            slow,
            Closed::Done,
            "a slow close was said to have stayed open"
        );
        let began = std::time::Instant::now();
        let kept = settled_close(&want, &before, Some("7"), &until, &mut || {
            Some(strip(&["7", "9"]))
        });
        assert_eq!(kept, Closed::Kept, "a tab still open was said to be closed");
        assert!(began.elapsed() >= KEPT_AFTER);
        // The tab in front before the keys gone, the one asked for still there: said at the
        // bound, never sooner (CB4 M6).
        let began = std::time::Instant::now();
        let other = settled_close(&want, &before, Some("9"), &until, &mut || {
            Some(strip(&["7"]))
        });
        assert_eq!(other, Closed::Instead("Drafts".to_string()));
        assert!(
            began.elapsed() >= KEPT_AFTER,
            "another tab was named instead before the bound, at {:?}",
            began.elapsed()
        );
        let over = Deadline::after(std::time::Duration::ZERO);
        assert_eq!(
            settled_close(&want, &before, Some("7"), &over, &mut || {
                Some(strip(&["7", "9"]))
            }),
            Closed::Asked
        );
    }

    /// **A close is judged from when each reading began** (CB3B M4): a strip whose readings take
    /// 200 ms longer than [`KEPT_AFTER`] each (a long strip) and whose tab leaves 300 ms after the
    /// asking is closed, not said to have stayed open because a reading that began before the
    /// bound returned after it.
    #[test]
    fn a_reading_that_began_before_the_bound_does_not_say_a_tab_stayed() {
        let want = Where {
            window: 1,
            index: 0,
            title: "Inbox".to_string(),
            key: "7".to_string(),
        };
        let strip = |keys: &[&str]| -> Vec<Found> {
            keys.iter()
                .map(|key| Found {
                    key: key.to_string(),
                    title: key.to_string(),
                })
                .collect()
        };
        let before = strip(&["7", "9"]);
        let until = Deadline::after(std::time::Duration::from_secs(10));
        let asked = std::time::Instant::now();
        let answer = settled_close(&want, &before, Some("7"), &until, &mut || {
            // What the strip held when the reading began, returned past the bound.
            let held = if asked.elapsed() < std::time::Duration::from_millis(300) {
                strip(&["7", "9"])
            } else {
                strip(&["9"])
            };
            std::thread::sleep(KEPT_AFTER + std::time::Duration::from_millis(200));
            Some(held)
        });
        assert_eq!(answer, Closed::Done, "a slow reading said the tab stayed open");
    }

    /// **"Instead" waits for the bound, and names only the tab that was in front** (CB3B m1):
    /// another tab of the strip before that vanishes on its own at 50 ms, the one asked for gone
    /// at 200 ms, is closed; another tab that vanished while the one asked for stays is no answer
    /// unless it was the tab in front before the keys.
    #[test]
    fn a_tab_that_closed_on_its_own_is_not_named_instead() {
        let want = Where {
            window: 1,
            index: 0,
            title: "Inbox".to_string(),
            key: "7".to_string(),
        };
        let strip = |keys: &[&str]| -> Vec<Found> {
            keys.iter()
                .map(|key| Found {
                    key: key.to_string(),
                    title: if *key == "9" { "Drafts" } else { "Inbox" }.to_string(),
                })
                .collect()
        };
        let before = strip(&["7", "9"]);
        let until = Deadline::after(std::time::Duration::from_secs(10));
        let asked = std::time::Instant::now();
        let answer = settled_close(&want, &before, Some("7"), &until, &mut || {
            let now = asked.elapsed();
            Some(if now < std::time::Duration::from_millis(50) {
                strip(&["7", "9"])
            } else if now < std::time::Duration::from_millis(200) {
                strip(&["7"])
            } else {
                strip(&[])
            })
        });
        assert_eq!(answer, Closed::Done, "a tab that closed on its own was named instead");
        // The tab in front itself vanishing at 50 ms, the one asked for at 200 ms: closed, the
        // tab in front never named before the bound (CB4 M6).
        let asked = std::time::Instant::now();
        let answer = settled_close(&want, &before, Some("9"), &until, &mut || {
            let now = asked.elapsed();
            Some(if now < std::time::Duration::from_millis(50) {
                strip(&["7", "9"])
            } else if now < std::time::Duration::from_millis(200) {
                strip(&["7"])
            } else {
                strip(&[])
            })
        });
        assert_eq!(
            answer,
            Closed::Done,
            "the tab in front, gone before the bound, was named instead"
        );
        let kept = settled_close(&want, &before, Some("7"), &until, &mut || {
            Some(strip(&["7"]))
        });
        assert_eq!(
            kept,
            Closed::Kept,
            "a tab not in front that vanished was named instead"
        );
    }

    /// **Only the keys can reach another tab** (CB4 m1): the tab in front before the asking gone
    /// at the bound, the one asked for still there, is named instead after Ctrl+W, and after a
    /// close button's Invoke, which closes its own tab and no other, the tab asked for stayed.
    #[test]
    fn a_close_through_its_button_never_names_another_tab_instead() {
        let want = Where {
            window: 1,
            index: 0,
            title: "Inbox".to_string(),
            key: "7".to_string(),
        };
        let strip = |keys: &[&str]| -> Vec<Found> {
            keys.iter()
                .map(|key| Found {
                    key: key.to_string(),
                    title: if *key == "9" { "Drafts" } else { "Inbox" }.to_string(),
                })
                .collect()
        };
        let before = strip(&["7", "9"]);
        let until = Deadline::after(std::time::Duration::from_secs(10));
        let after = |sent: Sent| {
            settled_close(
                &want,
                &before,
                could_reach(sent, Some("9".to_string())).as_deref(),
                &until,
                &mut || Some(strip(&["7"])),
            )
        };
        assert_eq!(after(Sent::Keys), Closed::Instead("Drafts".to_string()));
        assert_eq!(
            after(Sent::Invoke),
            Closed::Kept,
            "a close through its button named another tab instead"
        );
    }

    /// **A close is sent by the tab's button when it has one, else by the keys** (CB4B m4), so
    /// only a close with no button hands [`could_reach`] the tab in front.
    #[test]
    fn a_close_is_sent_by_the_button_the_tab_has() {
        let button = "Close tab";
        assert_eq!(sent_by(Some(&button)), Sent::Invoke);
        assert_eq!(sent_by::<&str>(None), Sent::Keys);
        assert_eq!(
            could_reach(sent_by(Some(&button)), Some("9".to_string())),
            None,
            "a close through its button could name the tab in front"
        );
        assert_eq!(
            could_reach(sent_by::<&str>(None), Some("9".to_string())),
            Some("9".to_string())
        );
    }

    /// **The process a window belongs to** is the one Windows names for it: this process for a
    /// window it made, none once the window is gone.
    #[test]
    #[cfg(windows)]
    fn a_windows_process_is_the_one_that_owns_it() {
        let window = OwnWindow::new();
        let handle = window.0;
        assert_eq!(window_process(handle), [std::process::id()]);
        drop(window);
        assert_eq!(window_process(handle), Vec::<u32>::new(), "a gone window had a process");
    }

    /// **A Gecko window's read asks for the profiles of its own process** (CB1B M5): a window of
    /// this process read as a Gecko window asks the profile finder with this process's id and
    /// nothing else.
    #[test]
    #[cfg(windows)]
    fn a_gecko_windows_read_asks_for_the_profiles_of_its_own_process() {
        let window = OwnWindow::new();
        let reader: Reader = Arc::new(|open: &Open, _: &Deadline| {
            let mut one = tab(0, "A page");
            one.window = open.window;
            one.active = true;
            vec![one]
        });
        let asked: Arc<std::sync::Mutex<Vec<Vec<u32>>>> = Arc::default();
        let profiles: Profiles = {
            let asked = Arc::clone(&asked);
            Arc::new(move |pids: &[u32]| {
                asked.lock().expect("asked").push(pids.to_vec());
                Vec::new()
            })
        };
        let threads = crate::threads::Threads::new().expect("the threads");
        let tabs = OpenTabs::reading_with(
            threads.quitting(),
            reader,
            Arc::new(|_: &Where, _: &Deadline| Ok(())),
        )
        .with_profiles(profiles);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let windows = [Open {
            window: window.0,
            browser: "Some Gecko".to_string(),
            family: Family::Firefox,
            program: None,
        }];
        let vouch: Vouch = Arc::new(|_: &str, _: &[String]| false);
        runtime.block_on(async {
            if tabs.of(&windows, &vouch).await.late {
                tabs.landed(&windows, &vouch).await;
            }
        });
        assert_eq!(
            asked.lock().expect("asked").as_slice(),
            [vec![std::process::id()]],
            "the profiles were not asked for with the window's own process"
        );
    }

    /// A strip as a provider that identifies its tabs reports it.
    fn keyed(titles: &[&str]) -> Vec<Found> {
        titles
            .iter()
            .enumerate()
            .map(|(at, title)| Found {
                key: format!("42.7.{at}"),
                title: (*title).to_string(),
            })
            .collect()
    }

    /// A strip as a provider that will not identify its tabs reports it.
    fn unkeyed(titles: &[&str]) -> Vec<Found> {
        titles
            .iter()
            .map(|title| Found {
                key: String::new(),
                title: (*title).to_string(),
            })
            .collect()
    }

    fn window(id: isize, path: &str) -> crate::windowing::Window {
        crate::windowing::Window {
            id,
            title: "a window".to_string(),
            app: "something".to_string(),
            app_path: path.to_string(),
            pid: 1,
            minimized: false,
            maximized: false,
            rect: crate::windowing::Rect::new(0, 0, 100, 100),
            monitor: 0,
            elsewhere: false,
            desktop: None,
        }
    }

    #[test]
    fn an_entrypoint_survives_the_round_trip() {
        for title in [
            "Plain",
            "",
            "One: two: three",
            "1234",
            "Trailing spaces   ",
            "unicode \u{2014} and \u{1f600}",
            // What a Chromium tab is really called, memory reading and all.
            "Alpha Tab - Memory usage - 21.0 MB",
        ] {
            for key in ["", "42.16190184.4.0.0.753", "-1.-2"] {
                let want = Where {
                    window: -1234,
                    index: 7,
                    title: title.to_string(),
                    key: key.to_string(),
                };

                let back = Where::parse(&want.to_entrypoint())
                    .unwrap_or_else(|| panic!("{title:?} with key {key:?} did not parse back"));

                assert_eq!(back, want, "{title:?} changed on the way round");
            }
        }
    }

    #[test]
    fn nonsense_is_not_a_tab() {
        assert_eq!(Where::parse(""), None);
        assert_eq!(Where::parse("nothing"), None);
        assert_eq!(Where::parse("12"), None);
        assert_eq!(Where::parse("12:notanumber:1.2:Title"), None);
        // Three fields, so no title at all, which is not an empty one.
        assert_eq!(Where::parse("12:3:1.2"), None);
        // A key that is not a run of numbers. Read as an empty key it would
        // quietly fall back to matching on a title that is not a title.
        assert_eq!(Where::parse("12:3:notakey:Title"), None);
    }

    #[test]
    fn the_browsers_own_identifier_decides() {
        let strip = keyed(&["A", "B", "C"]);
        let want = Where {
            window: 1,
            index: 0,
            title: "wrong".to_string(),
            key: "42.7.2".to_string(),
        };

        // Neither the position nor the title agrees, and neither gets a say.
        assert_eq!(pick(&strip, &want), Some(2));
    }

    #[test]
    fn a_renamed_tab_is_still_the_same_tab() {
        // Which is what a Chromium tab does every few seconds: its accessible
        // name carries its memory use.
        let strip = keyed(&["Alpha Tab - Memory usage - 22.4 MB", "Beta Tab"]);
        let want = Where {
            window: 1,
            index: 0,
            title: "Alpha Tab - Memory usage - 21.0 MB".to_string(),
            key: "42.7.0".to_string(),
        };

        assert_eq!(pick(&strip, &want), Some(0));
    }

    #[test]
    fn a_tab_whose_identifier_has_gone_activates_nothing() {
        let strip = keyed(&["A", "B", "C"]);
        let want = Where {
            window: 1,
            index: 1,
            // The title is still in the strip, at the position it was at. The
            // tab that had it was closed and another took the name. Activating
            // that one is the failure this whole design exists to refuse.
            title: "B".to_string(),
            key: "42.7.99".to_string(),
        };

        assert_eq!(pick(&strip, &want), None);
    }

    #[test]
    fn the_position_wins_while_it_still_holds_the_title() {
        let want = Where {
            window: 1,
            index: 1,
            title: "B".to_string(),
            key: String::new(),
        };

        assert_eq!(pick(&unkeyed(&["A", "B", "C"]), &want), Some(1));
    }

    #[test]
    fn a_tab_that_moved_is_found_by_its_title() {
        // One opened to its left, so everything slid right by one.
        let want = Where {
            window: 1,
            index: 1,
            title: "B".to_string(),
            key: String::new(),
        };

        assert_eq!(pick(&unkeyed(&["New", "A", "B", "C"]), &want), Some(2));
    }

    #[test]
    fn the_nearer_of_two_tabs_with_the_same_title_wins() {
        let strip = unkeyed(&["Inbox", "Other", "Inbox", "Inbox"]);

        let want = Where {
            window: 1,
            index: 3,
            title: "Inbox".to_string(),
            key: String::new(),
        };

        assert_eq!(pick(&strip, &want), Some(3));

        let want = Where {
            window: 1,
            index: 1,
            title: "Inbox".to_string(),
            key: String::new(),
        };

        // Position 1 no longer holds it, and 0 and 2 are equally far. The
        // first wins, so the answer does not depend on iteration order.
        assert_eq!(pick(&strip, &want), Some(0));
    }

    #[test]
    fn a_tab_that_closed_activates_nothing() {
        let want = Where {
            window: 1,
            index: 5,
            title: "Gone".to_string(),
            key: String::new(),
        };

        assert_eq!(pick(&unkeyed(&["A", "B"]), &want), None);
    }

    #[test]
    fn a_strip_that_emptied_activates_nothing() {
        let want = Where {
            window: 1,
            index: 0,
            title: "A".to_string(),
            key: "42.7.0".to_string(),
        };

        assert_eq!(pick(&[], &want), None);
    }

    #[test]
    fn a_row_carries_where_its_tab_was() {
        let one = tab(3, "Mail");
        let back = Where::parse(&one.located().to_entrypoint()).expect("parses");

        assert_eq!(back, one.located());
        assert_eq!(back.window, 42);
        assert_eq!(back.index, 3);
    }

    #[test]
    fn ranking_prefers_a_title_that_starts_with_the_query() {
        let ranked = rank(
            vec![
                tab(0, "The mail app"),
                tab(1, "Mail"),
                tab(2, "Something else about mail"),
            ],
            "mail",
            10,
        );

        assert_eq!(
            ranked.iter().map(|t| t.index).collect::<Vec<_>>(),
            vec![1, 0, 2],
            "an exact title should beat a word start, which should beat a \
             substring"
        );
    }

    /// **Tabs rank through the index's matcher** (D217 d), as remembered pages do: a letter
    /// skipped still finds the tab, a word of the address in front finds it, and the words of a
    /// query match in any order.
    #[test]
    fn a_tab_is_matched_as_the_index_matches() {
        let mut inbox = tab(2, "Inbox (3)");
        inbox.address = Some("https://mail.example.com/inbox".to_string());
        let tabs = vec![tab(0, "StreamNook"), tab(1, "Zen Browser"), inbox];
        let titles = |query: &str| {
            rank(tabs.clone(), query, 10)
                .into_iter()
                .map(|tab| tab.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(titles("strnook"), ["StreamNook"]);
        assert_eq!(titles("streamnok"), ["StreamNook"]);
        assert_eq!(titles("mail"), ["Inbox (3)"]);
        assert_eq!(titles("browser zen"), ["Zen Browser"]);
    }

    #[test]
    fn ranking_drops_what_does_not_match_at_all() {
        let ranked = rank(vec![tab(0, "Mail"), tab(1, "Calendar")], "mail", 10);

        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].title, "Mail");
    }

    #[test]
    fn ranking_puts_a_tab_already_in_front_below_one_that_is_not() {
        let mut front = tab(0, "Mail");
        front.active = true;

        let ranked = rank(vec![front, tab(1, "Mail")], "mail", 10);

        assert_eq!(
            ranked.iter().map(|t| t.active).collect::<Vec<_>>(),
            vec![false, true],
            "the tab somebody is already looking at is the one answer they \
             did not need"
        );
    }

    #[test]
    fn an_empty_query_keeps_the_browsers_own_order() {
        let ranked = rank(vec![tab(0, "A"), tab(1, "B"), tab(2, "C")], "  ", 2);

        assert_eq!(
            ranked.iter().map(|t| t.index).collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn a_window_that_is_not_a_browser_is_not_read() {
        let windows = vec![
            window(1, r"C:\Program Files\Zen Browser\zen.exe"),
            window(2, r"C:\Windows\explorer.exe"),
            window(
                3,
                r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            ),
            window(4, ""),
        ];

        let open = browser_windows(&windows, &[Family::Chromium, Family::Firefox]);

        assert_eq!(
            open.iter().map(|one| one.window).collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(open[0].browser, "Zen");
        assert_eq!(open[1].browser, "Edge");
    }

    #[test]
    fn a_family_that_was_not_asked_for_is_not_read() {
        let windows = vec![
            window(1, r"C:\Program Files\Zen Browser\zen.exe"),
            window(
                2,
                r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            ),
        ];

        assert_eq!(
            browser_windows(&windows, &[Family::Chromium])
                .iter()
                .map(|one| one.window)
                .collect::<Vec<_>>(),
            vec![2],
            "asking for Chromium alone must not reach a Firefox, because \
             reaching one switches its accessibility engine on"
        );

        assert!(browser_windows(&windows, &[]).is_empty());
    }

    /// The tab in front may be given the field's text only when it is the one tab selected.
    #[test]
    fn the_front_tab_gets_the_field_only_when_it_alone_is_selected() {
        let page = "https://a.example/";
        assert_eq!(front_address(Some(page), 1).as_deref(), Some(page));
        assert_eq!(
            front_address(Some(page), 2),
            None,
            "two selected tabs shared one"
        );
        assert_eq!(front_address(Some(page), 0), None);
        assert_eq!(front_address(Some("  "), 1), None);
        assert_eq!(front_address(None, 1), None);
    }

    /// A field's display form meets the history's stored address with or without its scheme,
    /// `www.` and trailing slash; a full address meets itself with and without the slash.
    #[test]
    fn an_address_is_looked_up_in_every_form_the_history_holds_it() {
        let forms = history_forms("example.com/path");
        for stored in [
            "https://example.com/path",
            "http://www.example.com/path/",
            "example.com/path",
        ] {
            assert!(
                forms.iter().any(|form| form == stored),
                "{stored}: {forms:?}"
            );
        }
        assert_eq!(
            history_forms("https://a.example/"),
            ["https://a.example/", "https://a.example"]
        );
        // As the histories store an address with international characters: percent-encoded,
        // and the host in punycode.
        let forms = history_forms("de.wikipedia.org/wiki/München");
        assert!(
            forms.iter().any(|form| form == "https://de.wikipedia.org/wiki/M%C3%BCnchen"),
            "{forms:?}"
        );
        let forms = history_forms("https://bücher.example/");
        assert!(
            forms.iter().any(|form| form == "https://xn--bcher-kva.example/"),
            "{forms:?}"
        );
    }

    /// The tab in front keeps its address only when the browser's history holds it: a private
    /// or guest window's page and half-typed text are in no history, whatever its title says,
    /// and a tab with no address gets none.
    #[test]
    fn an_address_is_shown_only_when_the_history_holds_it() {
        let visited = "https://bank.example/statements/2026-11".to_string();
        let vouch: Vouch = {
            let visited = visited.clone();
            Arc::new(move |browser: &str, forms: &[String]| {
                browser == "Zen" && forms.contains(&visited)
            })
        };
        let with = |title: &str, address: &str| {
            let mut one = tab(0, title);
            one.active = true;
            one.address = Some(address.to_string());
            one
        };
        let tabs = vouched(
            vec![
                with("Statements", "bank.example/statements/2026-11"),
                // Chrome's Incognito window titles carry no mark (Chromium writes it only in
                // the accessible title), so a title rule would have let this one through.
                with(
                    "Bank statement - Google Chrome",
                    "https://bank.example/private",
                ),
                with("New Tab", "quarterly rep"),
                tab(1, "Another"),
            ],
            &vouch,
        );
        assert_eq!(
            tabs.iter()
                .map(|tab| tab.address.as_deref())
                .collect::<Vec<_>>(),
            [Some("bank.example/statements/2026-11"), None, None, None]
        );
    }

    #[test]
    fn the_address_field_is_known_by_its_identity_not_its_place() {
        assert!(is_address_field(
            Family::Chromium,
            "OmniboxViewViews",
            "view_1017"
        ));
        assert!(
            !is_address_field(Family::Chromium, "Textfield", ""),
            "Edge's find field"
        );
        assert!(!is_address_field(Family::Chromium, "Edit", "urlbar-input"));
        assert!(is_address_field(Family::Firefox, "", "urlbar-input"));
        assert!(!is_address_field(
            Family::Firefox,
            "OmniboxViewViews",
            "searchbar-input"
        ));
    }

    /// Each window is read once a summon however many searches ask; only the search that
    /// starts a read waits for it, a moment at most, and a later one not at all; the stuck
    /// browser's tabs come in a late answer once it answers; a summon's end lets go of what was
    /// read, and a quit ends every wait at once.
    #[test]
    fn tabs_are_read_once_a_summon_and_a_stuck_browser_holds_nothing_up() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let (quick_reads, stuck_reads) =
            (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let let_stuck_go = Arc::new(AtomicBool::new(false));
        // Window 1 answers at once; window 2 is a browser that has stopped answering.
        let standing_in: Reader = {
            let (quick, stuck, go) = (
                Arc::clone(&quick_reads),
                Arc::clone(&stuck_reads),
                Arc::clone(&let_stuck_go),
            );
            Arc::new(move |open: &Open, _: &Deadline| {
                if open.window == 2 {
                    stuck.fetch_add(1, Ordering::SeqCst);
                    while !go.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                } else {
                    quick.fetch_add(1, Ordering::SeqCst);
                }
                vec![tab(open.window as usize, "a tab")]
            })
        };
        let threads = crate::threads::Threads::new().expect("the threads");
        let tabs = Arc::new(OpenTabs::reading_with(
            threads.quitting(),
            standing_in,
            Arc::new(|_: &Where, _: &Deadline| Ok(())),
        ));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let open = |window: isize| Open {
            window,
            browser: "Edge".to_string(),
            family: Family::Chromium,
            program: None,
        };
        let both = [open(1), open(2)];
        let vouch: Vouch = Arc::new(|_: &str, _: &[String]| true);
        // The stand-in's tab carries its window's number as its place.
        let windows =
            |asked: &Asked| -> Vec<usize> { asked.tabs.iter().map(|tab| tab.index).collect() };

        // The keystroke that starts the reads waits for them a moment and no longer: it answers
        // while the stuck browser never does, the stuck one's tab later, and the quick one's
        // now, or later too when its read outlasts the moment on a loaded machine.
        let first = runtime
            .block_on(async { tokio::time::timeout(LATE_WAIT, tabs.of(&both, &vouch)).await })
            .expect("the first search waited on a browser that does not answer");
        assert!(first.late, "the stuck browser's read was not left to come late");
        assert!(
            windows(&first).iter().all(|window| *window == 1),
            "the first search answered for the stuck browser: {:?}",
            windows(&first)
        );
        // Both reads begun, and the quick one's tabs held, before the next keystroke.
        let deadline = Instant::now() + Duration::from_secs(20);
        while tabs.held() < 1 || stuck_reads.load(Ordering::SeqCst) < 1 {
            assert!(Instant::now() < deadline, "the reads never began");
            std::thread::sleep(Duration::from_millis(5));
        }
        // A keystroke that finds the read in flight does not wait for it at all: it runs on a
        // runtime with no timers, where starting a wait (a `tokio::time::timeout` of
        // FIRST_WAIT) is a panic, whatever the machine is doing.
        let no_timers = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime without timers");
        let second = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            no_timers.block_on(tabs.of(&both, &vouch))
        }))
        .unwrap_or_else(|_| panic!("a later search started a wait on the read in flight"));
        assert_eq!((windows(&second), second.late), (vec![1], true));
        assert_eq!(
            (
                quick_reads.load(Ordering::SeqCst),
                stuck_reads.load(Ordering::SeqCst)
            ),
            (1, 1),
            "a second search read again"
        );

        // The late answer comes once the stuck browser answers, and is kept for the summon.
        let landing = {
            let (tabs, vouch) = (Arc::clone(&tabs), Arc::clone(&vouch));
            let both = both.clone();
            runtime.spawn(async move { tabs.landed(&both, &vouch).await })
        };
        std::thread::sleep(Duration::from_millis(50));
        let_stuck_go.store(true, Ordering::SeqCst);
        let landed = runtime.block_on(landing).expect("joined");
        assert_eq!(
            landed.iter().map(|tab| tab.index).collect::<Vec<_>>(),
            [1, 2]
        );
        let third = runtime.block_on(tabs.of(&both, &vouch));
        assert_eq!((windows(&third), third.late), (vec![1, 2], false));
        assert_eq!(stuck_reads.load(Ordering::SeqCst), 1);

        tabs.forget();
        assert_eq!(tabs.held(), 0, "a summon's end kept its tabs");

        // A quit ends a late answer's wait: one that did not hear it ends at LATE_WAIT, its own
        // bound, counted from when it began, and never before on any machine.
        let_stuck_go.store(false, Ordering::SeqCst);
        let stuck = [open(2)];
        assert!(runtime.block_on(tabs.of(&stuck, &vouch)).late);
        let began = Instant::now();
        let waiting = {
            let (tabs, vouch) = (Arc::clone(&tabs), Arc::clone(&vouch));
            runtime.spawn(async move { tabs.landed(&stuck, &vouch).await })
        };
        std::thread::sleep(Duration::from_millis(50));
        threads.stop_all(Instant::now() + Duration::from_secs(2));
        assert!(runtime.block_on(waiting).expect("joined").is_empty());
        assert!(
            began.elapsed() < LATE_WAIT,
            "the quit waited {:?} on a browser",
            began.elapsed()
        );
        let_stuck_go.store(true, Ordering::SeqCst);
    }

    /// A read begun in one summon answers nobody in the next, and is never read beside: the
    /// next summon's ask starts no second read of the window while the first is in flight;
    /// once the first lands (its answer dropped) the late answer reads the window again, gives
    /// that second read's tabs, and the summon then holds them.
    #[test]
    fn a_read_begun_in_an_earlier_summon_answers_nobody_in_a_later_one() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let (reads, go) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let reader: Reader = {
            let (reads, go) = (Arc::clone(&reads), Arc::clone(&go));
            Arc::new(move |open: &Open, _: &Deadline| {
                let read = reads.fetch_add(1, Ordering::SeqCst) + 1;
                while !go.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let mut one = tab(0, &format!("read {read}"));
                one.window = open.window;
                vec![one]
            })
        };
        let threads = crate::threads::Threads::new().expect("the threads");
        let tabs = Arc::new(OpenTabs::reading_with(
            threads.quitting(),
            reader,
            Arc::new(|_: &Where, _: &Deadline| Ok(())),
        ));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let window = [Open {
            window: 7,
            browser: "Zen".to_string(),
            family: Family::Firefox,
            program: None,
        }];
        let vouch: Vouch = Arc::new(|_: &str, _: &[String]| true);

        assert!(runtime.block_on(tabs.of(&window, &vouch)).late);
        // The read runs on a thread of its own, which a loaded machine may not have started
        // within the keystroke's wait.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while reads.load(Ordering::SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline, "the read never began");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        tabs.forget();
        assert!(runtime.block_on(tabs.of(&window, &vouch)).late);
        assert_eq!(
            (reads.load(Ordering::SeqCst), tabs.in_flight()),
            (1, 1),
            "the later summon read the window beside the earlier read"
        );
        let landing = {
            let (tabs, vouch) = (Arc::clone(&tabs), Arc::clone(&vouch));
            let window = window.clone();
            runtime.spawn(async move { tabs.landed(&window, &vouch).await })
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(tabs.in_flight(), 1, "a late answer read beside the read in flight");
        std::thread::sleep(std::time::Duration::from_millis(50));
        go.store(true, Ordering::SeqCst);
        let titles =
            |tabs: Vec<Tab>| -> Vec<String> { tabs.into_iter().map(|tab| tab.title).collect() };
        assert_eq!(
            titles(runtime.block_on(landing).expect("joined")),
            ["read 2"]
        );
        let again = runtime.block_on(tabs.of(&window, &vouch));
        assert_eq!(
            (titles(again.tabs), again.late),
            (vec!["read 2".to_string()], false)
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2, "the summon read again");
    }

    /// **A read whose summon ended leaves, so the next summon's tabs come within its late
    /// wait** (L1FIX7 M11): a browser read slowly (a call every 50 ms for 7.5 s, each made
    /// only while the read's deadline allows), the summon ended a second in, and the next
    /// summon's late answer has its own read's tabs. Were the first read left to walk on, its
    /// rest and the second read (14 s) would outlast `LATE_WAIT` (13 s).
    #[test]
    fn a_read_for_a_summon_that_ended_leaves_so_the_next_summons_tabs_come() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        const WALK: Duration = Duration::from_millis(7500);
        assert!(WALK < READ_DEADLINE && Duration::from_secs(14) > LATE_WAIT);
        let reads = Arc::new(AtomicUsize::new(0));
        let reader: Reader = {
            let reads = Arc::clone(&reads);
            Arc::new(move |open: &Open, until: &Deadline| {
                let read = reads.fetch_add(1, Ordering::SeqCst) + 1;
                let began = Instant::now();
                while began.elapsed() < WALK {
                    if !until.allows() {
                        return Vec::new();
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                let mut one = tab(0, &format!("read {read}"));
                one.window = open.window;
                vec![one]
            })
        };
        let threads = crate::threads::Threads::new().expect("the threads");
        let tabs = OpenTabs::reading_with(
            threads.quitting(),
            reader,
            Arc::new(|_: &Where, _: &Deadline| Ok(())),
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let window = [Open {
            window: 7,
            browser: "Zen".to_string(),
            family: Family::Firefox,
            program: None,
        }];
        let vouch: Vouch = Arc::new(|_: &str, _: &[String]| true);
        assert!(runtime.block_on(tabs.of(&window, &vouch)).late);
        let deadline = Instant::now() + Duration::from_secs(20);
        while reads.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the read never began");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_secs(1));
        tabs.forget();
        let landed = runtime.block_on(tabs.landed(&window, &vouch));
        assert_eq!(
            landed.into_iter().map(|tab| tab.title).collect::<Vec<_>>(),
            ["read 2"],
            "the next summon's tabs did not come within its late wait"
        );
    }

    /// A switch to a tab of a browser that has stopped answering says so within its wait,
    /// holding no runtime worker, and a second switch to the same tab starts nothing more;
    /// the switch's thread, answering after that, selects nothing and brings nothing forward.
    #[test]
    fn a_switch_to_a_browser_that_does_not_answer_says_so() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let (started, go, acted, ended) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let switcher: Switcher = {
            let (started, go, acted, ended) = (
                Arc::clone(&started),
                Arc::clone(&go),
                Arc::clone(&acted),
                Arc::clone(&ended),
            );
            Arc::new(move |_: &Where, until: &Deadline| {
                started.fetch_add(1, Ordering::SeqCst);
                while !go.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                // As `activate`: the selection, then the focus, each only while allowed.
                for _ in ["selected", "focused"] {
                    if until.allows() {
                        acted.fetch_add(1, Ordering::SeqCst);
                    }
                }
                ended.store(true, Ordering::SeqCst);
                Ok(())
            })
        };
        let threads = crate::threads::Threads::new().expect("the threads");
        let tabs = OpenTabs::reading_with(
            threads.quitting(),
            Arc::new(|_: &Open, _: &Deadline| Vec::new()),
            switcher,
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let want = tab(1, "Mail").located();
        // The browser answers once both switches have said it did not, so each answer is heard
        // while it still has not, on any machine. A switch that waits on its browser (made
        // inline on the worker, say) would never answer; the browser is let go at HANG anyway,
        // so that switch fails rather than hanging the suite. HANG is no claim about a switch's
        // time: reaching it is a failure of its own.
        const HANG: Duration = Duration::from_secs(30);
        let (answered, both_answered) = std::sync::mpsc::channel::<()>();
        let hung = Arc::new(AtomicBool::new(false));
        let letting_go = {
            let (go, hung) = (Arc::clone(&go), Arc::clone(&hung));
            std::thread::spawn(move || {
                for _ in 0..2 {
                    if both_answered.recv_timeout(HANG).is_err() {
                        hung.store(true, Ordering::SeqCst);
                        break;
                    }
                }
                go.store(true, Ordering::SeqCst);
            })
        };
        for _ in 0..2 {
            let asked = Instant::now();
            let said = runtime.block_on(tabs.switch(&want));
            let browser_answered = ended.load(Ordering::SeqCst);
            assert!(!hung.load(Ordering::SeqCst), "a switch was still waiting at {HANG:?}");
            assert_eq!(said, Err("that browser is not answering".to_string()));
            assert!(
                !browser_answered,
                "the switch waited for its browser ({:?})",
                asked.elapsed()
            );
            let _ = answered.send(());
        }
        letting_go.join().expect("the browser is let go");
        assert_eq!(started.load(Ordering::SeqCst), 1, "a second switch started");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ended.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the switch's thread never ended");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            acted.load(Ordering::SeqCst),
            0,
            "a switch given up selected the tab or brought the browser forward"
        );
    }

    /// A window of the case's own: a tab control, a decoy edit field before the address
    /// field, and the address field under Chromium's class name.
    #[cfg(windows)]
    mod a_window_of_tabs {
        use super::super::{read_window, Open};
        use crate::browsers::Family;
        use windows::core::{w, PCWSTR, PWSTR};
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::LibraryLoader::{
            GetModuleHandleW, GetProcAddress, LoadLibraryW,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClassInfoW, GetMessageW,
            PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, MSG, WINDOW_EX_STYLE,
            WM_CLOSE, WM_DESTROY, WNDCLASSW, WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
            WS_POPUP, WS_VISIBLE,
        };

        const TCM_SETCURSEL: u32 = 0x1300 + 12;
        const TCM_INSERTITEMW: u32 = 0x1300 + 62;
        const TCIF_TEXT: u32 = 1;

        #[repr(C)]
        struct TabItem {
            mask: u32,
            state: u32,
            state_mask: u32,
            text: PWSTR,
            text_max: i32,
            image: i32,
            param: isize,
        }

        extern "system" fn frame(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if message == WM_DESTROY {
                // SAFETY: called on the thread whose loop it ends.
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            // SAFETY: the window procedure's own arguments, handed on.
            unsafe { DefWindowProcW(window, message, w, l) }
        }

        extern "system" fn pane(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            // SAFETY: the window procedure's own arguments, handed on.
            unsafe { DefWindowProcW(window, message, w, l) }
        }

        /// The classes, once: the frame, and `OmniboxViewViews` as a copy of the system's edit
        /// field, which UI Automation then reads as an edit field of that class.
        fn classes() {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                // SAFETY: every pointer is to a value alive for the call; the copied class
                // keeps the system edit field's own procedure and sizes.
                unsafe {
                    let controls = LoadLibraryW(w!("comctl32.dll")).expect("the common controls");
                    if let Some(init) =
                        GetProcAddress(controls, windows::core::s!("InitCommonControlsEx"))
                    {
                        let init: extern "system" fn(*const [u32; 2]) -> i32 =
                            std::mem::transmute(init);
                        init(&[8, 0x0000_0008]);
                    }
                    let module = GetModuleHandleW(None).expect("this module");
                    let mut edit = WNDCLASSW::default();
                    GetClassInfoW(None, w!("EDIT"), &mut edit).expect("the edit field's class");
                    edit.hInstance = module.into();
                    edit.lpszClassName = w!("OmniboxViewViews");
                    RegisterClassW(&edit);
                    let frame_class = WNDCLASSW {
                        lpfnWndProc: Some(frame),
                        hInstance: module.into(),
                        lpszClassName: w!("FlashrailTabsCase"),
                        ..Default::default()
                    };
                    RegisterClassW(&frame_class);
                    let pane_class = WNDCLASSW {
                        lpfnWndProc: Some(pane),
                        hInstance: module.into(),
                        lpszClassName: w!("FlashrailTabsPane"),
                        ..Default::default()
                    };
                    RegisterClassW(&pane_class);
                }
            });
        }

        /// How the case's window is laid out below its frame.
        #[derive(Clone, Copy, PartialEq)]
        enum Layout {
            /// That many tab controls side by side, then a decoy edit field and the address
            /// field beside them.
            Strips(usize),
            /// One tab control, and beside it a pane holding a second tab control (its tabs a
            /// level below the first's) and a pane holding the address field (a level below).
            Nested,
            /// One tab control, and the address field two levels below its tabs.
            TwoBelow,
            /// One tab control, and the address field three levels below its tabs.
            Deep,
        }

        /// Makes the window off screen, on a thread of its own that answers its messages, laid
        /// out as `layout` says, every tab control with three tabs, the second selected;
        /// answers its handle.
        fn shown(layout: Layout) -> (isize, std::thread::JoinHandle<()>) {
            classes();
            let (send, made) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                // SAFETY: every window is made, used and ended on this thread; each string
                // outlives the call it is passed to.
                unsafe {
                    let child = |class: PCWSTR, text: PCWSTR, parent: HWND, y: i32| {
                        CreateWindowExW(
                            WINDOW_EX_STYLE(0),
                            class,
                            text,
                            WS_CHILD | WS_VISIBLE,
                            0,
                            y,
                            400,
                            24,
                            Some(parent),
                            None,
                            None,
                            None,
                        )
                        .expect("a child window")
                    };
                    let parent = CreateWindowExW(
                        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                        w!("FlashrailTabsCase"),
                        w!("a case's tabs - Microsoft Edge"),
                        WS_POPUP | WS_VISIBLE,
                        -4000,
                        -4000,
                        420,
                        200,
                        None,
                        None,
                        None,
                        None,
                    )
                    .expect("the frame");
                    let strip = |inside: HWND, y: i32| {
                        let made = child(w!("SysTabControl32"), w!(""), inside, y);
                        for (at, name) in ["one", "two", "three"].iter().enumerate() {
                            let mut text: Vec<u16> = name.encode_utf16().chain([0]).collect();
                            let item = TabItem {
                                mask: TCIF_TEXT,
                                state: 0,
                                state_mask: 0,
                                text: PWSTR(text.as_mut_ptr()),
                                text_max: 0,
                                image: 0,
                                param: 0,
                            };
                            SendMessageW(
                                made,
                                TCM_INSERTITEMW,
                                Some(WPARAM(at)),
                                Some(LPARAM(&item as *const TabItem as isize)),
                            );
                        }
                        SendMessageW(made, TCM_SETCURSEL, Some(WPARAM(1)), None);
                        made
                    };
                    let field = |inside: HWND| {
                        child(
                            w!("OmniboxViewViews"),
                            w!("https://example.test/page"),
                            inside,
                            130,
                        );
                    };
                    let pane = |inside: HWND| child(w!("FlashrailTabsPane"), w!(""), inside, 60);
                    strip(parent, 0);
                    match layout {
                        Layout::Strips(count) => {
                            for more in 1..count {
                                strip(parent, 30 * more as i32);
                            }
                            child(w!("EDIT"), w!("a decoy field"), parent, 100);
                            field(parent);
                        }
                        Layout::Nested => {
                            child(w!("EDIT"), w!("a decoy field"), parent, 100);
                            let beside = pane(parent);
                            strip(beside, 0);
                            field(pane(beside));
                        }
                        Layout::TwoBelow => field(pane(pane(pane(parent)))),
                        Layout::Deep => field(pane(pane(pane(pane(parent))))),
                    }
                    send.send(parent.0 as isize).expect("the case waits");
                    let mut message = MSG::default();
                    while GetMessageW(&mut message, None, 0, 0).as_bool() {
                        DispatchMessageW(&message);
                    }
                }
            });
            (made.recv().expect("the window"), thread)
        }

        fn closed(window: isize, thread: std::thread::JoinHandle<()>) {
            // SAFETY: a message posted to a window this case made.
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            thread.join().expect("the window's thread ends");
        }

        fn open(window: isize) -> Open {
            Open {
                window,
                browser: "Edge".to_string(),
                family: Family::Chromium,
                program: None,
            }
        }

        /// The selected tab is given the address field's text, found by its class past a decoy
        /// edit field that comes first (for the history to vouch for); no other tab gets it,
        /// nor any tab when two are selected.
        #[test]
        fn the_address_comes_from_the_field_its_class_names() {
            let _one = one_at_a_time();
            let (window, thread) = shown(Layout::Strips(1));
            let tabs = read_window(&open(window));
            assert_eq!(said(&tabs), the_three_tabs(true));
            closed(window, thread);

            let (window, thread) = shown(Layout::Strips(2));
            let tabs = read_window(&open(window));
            assert_eq!(tabs.iter().filter(|tab| tab.active).count(), 2);
            assert!(
                tabs.iter().all(|tab| tab.address.is_none()),
                "two selected tabs were given one address"
            );
            closed(window, thread);
        }

        /// Every client waits 1 s for a connection and 2 s for a call, not UI Automation's own
        /// 2 s and 20 s.
        #[test]
        fn the_reads_client_waits_briefly() {
            // Two at once, as a read and a switch can be: the timeouts are the process's, so
            // each reads back the one value.
            let waits = crate::uia::with_com(|| {
                let (one, two) = (crate::uia::client()?, crate::uia::client()?);
                // SAFETY: reads from live clients.
                unsafe {
                    Ok([
                        (one.ConnectionTimeout()?, one.TransactionTimeout()?),
                        (two.ConnectionTimeout()?, two.TransactionTimeout()?),
                    ])
                }
            })
            .expect("two clients");
            assert_eq!(waits, [(1000, 2000), (1000, 2000)]);
        }

        /// Held by each case that reads a window of this test process's own. Those reads go
        /// through UI Automation's client-side proxies for this process's own windows, which
        /// Flashrail never reads, and beside each other they still lose their tabs at times
        /// with no window hung (2026-11-22: one in five runs gave a far-field case no tabs once
        /// the guard was taken away). The provider cases, in processes of their own, need none.
        static ONE_WINDOW_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

        fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
            ONE_WINDOW_AT_A_TIME
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        fn said(tabs: &[crate::uia::Tab]) -> Vec<(String, bool, Option<String>)> {
            tabs.iter()
                .map(|tab| (tab.title.clone(), tab.active, tab.address.clone()))
                .collect()
        }

        /// The case's three tabs, the second in front with the field's text when `addressed`.
        fn the_three_tabs(addressed: bool) -> Vec<(String, bool, Option<String>)> {
            vec![
                ("one".to_string(), false, None),
                (
                    "two".to_string(),
                    true,
                    addressed.then(|| "https://example.test/page".to_string()),
                ),
                ("three".to_string(), false, None),
            ]
        }

        /// A second strip whose tabs sit a level below the first's adds none of them, and the
        /// field found a level below the strip still gives the front tab its address.
        #[test]
        fn tabs_below_the_strip_are_not_the_strips() {
            let _one = one_at_a_time();
            let (window, thread) = shown(Layout::Nested);
            assert_eq!(said(&read_window(&open(window))), the_three_tabs(true));
            closed(window, thread);
        }

        /// A field two levels below the strip is inside the field's bound (CB1 M8: two until
        /// every Chromium browser is measured): the front tab gets its address.
        #[test]
        fn a_field_two_levels_below_the_strip_is_found() {
            let _one = one_at_a_time();
            let (window, thread) = shown(Layout::TwoBelow);
            assert_eq!(said(&read_window(&open(window))), the_three_tabs(true));
            closed(window, thread);
        }

        /// A field three levels below the strip is past the field's bound: the tabs are read
        /// and none gets an address.
        #[test]
        fn a_field_far_below_the_strip_is_not_looked_for() {
            let _one = one_at_a_time();
            let (window, thread) = shown(Layout::Deep);
            assert_eq!(said(&read_window(&open(window))), the_three_tabs(false));
            closed(window, thread);
        }

        // ---- against a server-side provider in a process of its own ----
        //
        // A stand-in built from a common control is served by UI Automation's client-side
        // proxy, so a hang in its window procedure never reaches the client's transaction
        // timeout. These read a provider in another process: a call that sleeps there is a
        // provider that stopped answering, as a stuck browser is.

        use crate::suite::uia_provider::{stood_up, Layout as Tree, Mode};

        /// The bound on a read or a switch of a window that does not answer its connection: the
        /// window's own hang, the least a read that waited for the window to answer takes on any
        /// machine. Either connection wait ends it far sooner, the client's 1 s or UI
        /// Automation's own 2 s; which one applies is `the_reads_client_waits_briefly`'s claim
        /// (the waits are the process's, so no read can choose another), and the 0.6 s between
        /// 1 s and a bound under 2 s is inside what a loaded machine adds.
        const GIVEN_UP: std::time::Duration = crate::suite::uia_provider::NEVER;

        /// The bound on a read whose calls stop answering after the connection: UI Automation's
        /// own 20 s a call. A read whose client's 2 s wait did not apply waits at least that for
        /// its first call that runs out, on any machine; one whose wait did is given up after
        /// the connection and a call's 2 s wait twice (the read tries once more), about 4.5 s,
        /// plus whatever a loaded machine adds (8.07 s once, under two loads).
        const GIVEN_UP_AFTER_CONNECTING: std::time::Duration = std::time::Duration::from_secs(20);

        fn read_timed(window: isize) -> (Vec<crate::uia::Tab>, std::time::Duration) {
            let asked = std::time::Instant::now();
            let tabs = read_window(&open(window));
            (tabs, asked.elapsed())
        }

        fn titles(tabs: &[crate::uia::Tab]) -> Vec<String> {
            tabs.iter().map(|tab| tab.title.clone()).collect()
        }

        /// A window that never answers the connection is given up, and its read returns no
        /// tabs rather than waiting on it.
        #[test]
        fn a_window_that_does_not_answer_is_given_up_quickly() {
            let provider = stood_up(Tree::Strip, Mode::NoConnection);
            let (tabs, took) = read_timed(provider.window);
            assert!(tabs.is_empty());
            assert!(took < GIVEN_UP, "the read took {took:?}");
        }

        /// A provider that answers the connection and then stops answering is given up within
        /// the read's transaction waits, its read returning no tabs: the client's transaction
        /// timeout is what ends each call.
        #[test]
        fn a_window_that_stops_answering_after_the_connection_is_given_up_quickly() {
            let provider = stood_up(Tree::Strip, Mode::StopsAfterConnect);
            let (tabs, took) = read_timed(provider.window);
            assert!(tabs.is_empty(), "{tabs:?}");
            assert!(took < GIVEN_UP_AFTER_CONNECTING, "the read took {took:?}");
        }

        /// One browser that stopped answering does not cost another its tabs: a healthy
        /// provider read while a hung one is held in a call answers its three tabs before the
        /// hung read gives up. That read cannot end until the held call and its second try have
        /// each run out their 2 s wait, so a healthy read made to wait behind it would land
        /// after it on any machine.
        #[test]
        fn a_hung_browser_does_not_slow_a_healthy_one_read_beside_it() {
            let hung = stood_up(Tree::Strip, Mode::StopsAfterConnect);
            let healthy = stood_up(Tree::Strip, Mode::Healthy);
            // Warm: the first connection to a new process costs more than a read does.
            assert_eq!(titles(&read_window(&open(healthy.window))), ["one", "two", "three"]);
            let stuck = hung.window;
            let beside = std::thread::spawn(move || read_window(&open(stuck)));
            hung.stalled();
            let (tabs, took) = read_timed(healthy.window);
            assert_eq!(titles(&tabs), ["one", "two", "three"]);
            assert!(
                !beside.is_finished(),
                "a healthy browser read beside a hung one waited for it to give up ({took:?})"
            );
            assert!(beside.join().expect("the hung read ends").is_empty());
        }

        /// A browser slow by 700 ms on each call, under load, answers its tabs late rather than
        /// none: a read's call waits 2 s.
        #[test]
        fn a_slow_browser_answers_its_tabs_late_rather_than_none() {
            let provider = stood_up(Tree::Strip, Mode::Slow);
            // The connection to a new process is paid by a first read, answered at once.
            assert_eq!(titles(&read_window(&open(provider.window))), ["one", "two", "three"]);
            provider.arm();
            let (tabs, took) = read_timed(provider.window);
            assert_eq!(titles(&tabs), ["one", "two", "three"], "after {took:?}");
            assert!(took >= crate::suite::uia_provider::SLOW, "the provider was not slow");
        }

        /// A browser slow once (a call past its 2 s wait, under load) is read again inside the
        /// same read, and its tabs come rather than none for the summon. The browser is let go
        /// at the moment the read gives up on that call and tries again, not after a time, so
        /// the first call runs out and the second try answers within its own wait.
        #[test]
        fn a_browser_slow_once_is_read_again() {
            use std::sync::atomic::{AtomicUsize, Ordering};
            let provider = stood_up(Tree::Strip, Mode::SlowOnce);
            assert_eq!(titles(&read_window(&open(provider.window))), ["one", "two", "three"]);
            provider.arm();
            let tried_again = AtomicUsize::new(0);
            let asked = std::time::Instant::now();
            let until = crate::uia::Deadline::after(super::super::READ_DEADLINE);
            let tabs = crate::uia::read_window_then(&open(provider.window), &until, &|| {
                tried_again.fetch_add(1, Ordering::SeqCst);
                provider.release();
            });
            let took = asked.elapsed();
            assert_eq!(
                tried_again.load(Ordering::SeqCst),
                1,
                "the read did not try again once its slow call ran out ({tabs:?})"
            );
            assert_eq!(titles(&tabs), ["one", "two", "three"], "after {took:?}");
        }

        /// A read whose every call answers, slowly, still ends at its deadline: twenty panes at
        /// 700 ms a call give no tabs at 8 s, not after the 28 s their calls would take.
        #[test]
        fn a_read_ends_at_its_deadline_however_its_calls_answer() {
            let provider = stood_up(Tree::ManyPanes, Mode::Slow);
            assert!(read_window(&open(provider.window)).is_empty());
            provider.arm();
            let (tabs, took) = read_timed(provider.window);
            assert!(tabs.is_empty());
            assert!(
                took < super::super::READ_DEADLINE + std::time::Duration::from_millis(1500),
                "the read walked for {took:?}"
            );
        }

        /// A timed-out walk answers no partial strip: two strips at one level, the second's
        /// children never answering, give no tabs, not the first strip's three.
        #[test]
        fn a_strip_that_stops_answering_gives_no_partial_answer() {
            let provider = stood_up(Tree::TwoStripsSecondHung, Mode::Healthy);
            let (tabs, took) = read_timed(provider.window);
            assert!(tabs.is_empty(), "a partial strip was answered: {:?}", titles(&tabs));
            assert!(took < GIVEN_UP_AFTER_CONNECTING, "the read took {took:?}");
        }

        /// A switch to a tab of a window that does not answer fails within the client's
        /// connection wait.
        #[test]
        fn a_switch_in_a_window_that_does_not_answer_fails_quickly() {
            let provider = stood_up(Tree::Strip, Mode::NoConnection);
            let asked = std::time::Instant::now();
            let switched = super::super::activate(&crate::uia::Where {
                window: provider.window,
                index: 1,
                title: "two".to_string(),
                key: String::new(),
            });
            let took = asked.elapsed();
            assert!(switched.is_err());
            assert!(took < GIVEN_UP, "the switch took {took:?}");
        }

        /// A switch whose deadline passes selects no tab and brings no window forward, whichever
        /// of its calls into the browser the deadline passes during (L1FIX7 M9): during the walk
        /// of the strip it asks the browser nothing more (no selection pattern is asked for);
        /// during the ask for the tab's selection pattern it selects nothing; during the
        /// selection it says the browser is not answering, and does not bring the window to the
        /// front. Each deadline passes the moment the provider begins to hold that call
        /// ([`crate::suite::uia_provider::Provider::deadline_ending_at_the_hold`]), so each check
        /// is reached with its deadline past on any machine. A read before arming pays the
        /// connection and shows that a read of the strip asks for no selection pattern, so each
        /// ask the counts show is the switch's own.
        /// The switch's answer, and the selection patterns it asked for beyond what its walk of
        /// the strip asks (a read asks each tab's once, for whether it is selected; the walk
        /// before arming shows how many) and the selections it made.
        fn switched_past_the_hold(mode: Mode) -> (Result<(), String>, (usize, usize)) {
            let provider = stood_up(Tree::Strip, mode);
            assert_eq!(
                titles(&read_window(&open(provider.window))),
                ["one", "two", "three"]
            );
            let (a_walk, selected) = provider.counts();
            assert_eq!((a_walk, selected), (3, 0), "a read asks each tab's selection once");
            provider.arm();
            let until = provider.deadline_ending_at_the_hold();
            let answer = super::super::activate_until(
                &crate::uia::Where {
                    window: provider.window,
                    index: 1,
                    title: "two".to_string(),
                    key: String::new(),
                },
                &until,
            );
            let (asks, selects) = provider.counts();
            (answer, (asks.saturating_sub(2 * a_walk), selects))
        }

        const LATE: &str = "that browser is not answering";

        #[test]
        fn a_switch_past_its_deadline_during_the_walk_asks_the_browser_nothing_more() {
            assert_eq!(
                switched_past_the_hold(Mode::Slow),
                (Err(LATE.to_string()), (0, 0)),
                "past its deadline during the walk, the switch asked the browser for more"
            );
        }

        /// [`a_switch_past_its_deadline_during_the_walk_asks_the_browser_nothing_more`]'s
        /// second: past its deadline during the ask for the tab's selection pattern.
        #[test]
        fn a_switch_past_its_deadline_during_the_ask_for_the_selection_selects_nothing() {
            assert_eq!(
                switched_past_the_hold(Mode::HoldsPattern),
                (Err(LATE.to_string()), (1, 0)),
                "past its deadline during the ask for the selection, the switch selected a tab"
            );
        }

        /// The third: past its deadline during the selection itself.
        #[test]
        fn a_switch_past_its_deadline_during_the_selection_brings_no_window_forward() {
            assert_eq!(
                switched_past_the_hold(Mode::HoldsSelect),
                (Err(LATE.to_string()), (1, 1)),
                "past its deadline during the selection, the switch went on to the window"
            );
        }

        /// The controls walk ends at the first call that runs out: panes whose children never
        /// answer cost one call's 2 s wait, not one per pane, and say so.
        #[test]
        fn a_controls_walk_ends_at_the_first_call_that_runs_out() {
            use crate::suite::uia_provider::HUNG_PANES;
            let provider = stood_up(Tree::HungPanes, Mode::Healthy);
            // The first connection to a new process costs more than a read: a first read,
            // which the provider answers whole, pays it.
            assert_eq!(
                crate::controls::read(provider.window).map(|found| found.len()),
                Ok(HUNG_PANES)
            );
            provider.arm();
            let asked = std::time::Instant::now();
            let read = crate::controls::read(provider.window);
            let took = asked.elapsed();
            assert_eq!(read.map(|found| found.len()), Err("that window is not answering".to_string()));
            // A call that runs out never returns before its wait, so a walk that asked every
            // pane took a wait per pane however fast the machine. One that stopped at the first
            // took one wait and whatever a loaded machine adds to it, which this leaves room for.
            let every_pane =
                std::time::Duration::from_millis(u64::from(super::super::TRANSACTION_TIMEOUT_MS))
                    * HUNG_PANES as u32;
            assert!(
                took < every_pane,
                "the walk went on past a call that ran out: {took:?}, against {every_pane:?} for a wait per pane"
            );
        }

        /// A controls read and a press end by their own deadline in a window that answers every
        /// call inside the client's wait but slowly (L1FIX7 M10): forty parents at 700 ms a call
        /// would walk 28 s, and the read and the press each say "not answering" at their
        /// deadline and one call more. Each returning is its walk ending: both run on the
        /// calling thread. The bound is the deadline and one call more, with two calls' room for
        /// a loaded machine (CHECK-DELTA-DIFF-CD m4): a walk that checked its deadline only
        /// every few parents goes past it.
        #[test]
        fn a_controls_read_ends_at_its_deadline_however_slow_each_call() {
            use crate::controls::{NOT_ANSWERING, READ_WAIT};
            let provider = stood_up(Tree::ManyPanes, Mode::Slow);
            assert!(crate::controls::read(provider.window).is_ok(), "the first read failed");
            provider.arm();
            let a_call_too_many = READ_WAIT + crate::suite::uia_provider::SLOW * 3;
            let asked = std::time::Instant::now();
            let read = crate::controls::read(provider.window).map(|found| found.len());
            let took = asked.elapsed();
            assert_eq!(read, Err(NOT_ANSWERING.to_string()), "after {took:?}");
            assert!(
                took >= READ_WAIT && took < a_call_too_many,
                "the read walked for {took:?}, against its {READ_WAIT:?} and one call more"
            );
        }

        /// The press's half of [`a_controls_read_ends_at_its_deadline_however_slow_each_call`].
        #[test]
        fn a_press_ends_at_its_deadline_however_slow_each_call() {
            use crate::controls::{NOT_ANSWERING, PRESS_WAIT};
            let provider = stood_up(Tree::ManyPanes, Mode::Slow);
            assert!(crate::controls::read(provider.window).is_ok(), "the first read failed");
            provider.arm();
            let a_call_too_many = PRESS_WAIT + crate::suite::uia_provider::SLOW * 3;
            let asked = std::time::Instant::now();
            let pressed = crate::controls::press(&crate::controls::Spot {
                window: provider.window,
                key: "a key".to_string(),
                name: "a control".to_string(),
            });
            let took = asked.elapsed();
            assert_eq!(pressed, Err(NOT_ANSWERING.to_string()), "after {took:?}");
            assert!(
                took >= PRESS_WAIT && took < a_call_too_many,
                "the press walked for {took:?}, against its {PRESS_WAIT:?} and one call more"
            );
        }

        /// A press whose wait has been given up invokes nothing; one still in time presses.
        #[test]
        fn a_press_given_up_presses_nothing() {
            use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
            let provider = stood_up(Tree::Button, Mode::Healthy);
            let title = || {
                let mut text = [0u16; 64];
                // SAFETY: a buffer of its own length, for a window the case made.
                let length = unsafe { GetWindowTextW(HWND(provider.window as *mut _), &mut text) };
                String::from_utf16_lossy(&text[..length.max(0) as usize])
            };
            let controls = crate::controls::read(provider.window).expect("the window answers");
            let button = controls
                .iter()
                .find(|control| control.name == "Press me")
                .expect("the button is read")
                .spotted();
            let past = crate::uia::Deadline::after(std::time::Duration::ZERO);
            std::thread::sleep(std::time::Duration::from_millis(5));
            assert!(crate::controls::press_until(&button, &past).is_err());
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert_ne!(title(), "pressed", "a press given up invoked the button");
            crate::controls::press(&button).expect("a press in time");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while title() != "pressed" {
                assert!(std::time::Instant::now() < deadline, "a press in time did nothing");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
}
