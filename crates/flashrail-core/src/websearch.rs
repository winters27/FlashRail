//! Looking something up on the web, from the launcher: the fallback commands (D235).
//!
//! Type words, and the section `Use "<query>" with…` offers what to do with them, in the
//! order `search.fallbacks` holds: a web search (a built-in engine or an address of the
//! person's own) or Quick AI. It is shown alone when nothing else matches and at the foot
//! when something does.
//!
//! It is deliberately thin. Flashrail already knows how to turn a template with
//! `{query}` in it into an address to open, because that is what a quicklink
//! is, and that module is where the one genuinely difficult decision lives:
//! **only the text a placeholder produced gets escaped, never the literal URL
//! around it.** Get that backwards and either the `?` and `&` of the query
//! string stop working, or a two-word search sends a raw space.
//!
//! So an engine's words are encoded by the quicklinks' encoder, and nothing about
//! encoding is decided twice. Nothing else of a quicklink is taken: `{query}` is the
//! only placeholder a search fills, and only an `http` or `https` address is a search.

use serde::Serialize;

use crate::quicklinks::resolve;

/// A search engine.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Engine {
    /// Stable across renames, because it is what settings store.
    pub id: &'static str,
    pub name: &'static str,
    /// The address, with `{query}` where the words go.
    pub url: &'static str,
}

/// The built-in web searches a fallback command names by id (D235 b).
///
/// General search engines first, then sites people search by name. Anything else somebody
/// wants is a web search of their own in `search.fallbacks`, a name and an address with `{query}` in it.
pub const ENGINES: &[Engine] = &[
    Engine {
        id: "duckduckgo",
        name: "DuckDuckGo",
        url: "https://duckduckgo.com/?q={query}",
    },
    Engine {
        id: "google",
        name: "Google",
        url: "https://www.google.com/search?q={query}",
    },
    Engine {
        id: "bing",
        name: "Bing",
        url: "https://www.bing.com/search?q={query}",
    },
    Engine {
        id: "brave",
        name: "Brave Search",
        url: "https://search.brave.com/search?q={query}",
    },
    Engine {
        id: "startpage",
        name: "Startpage",
        url: "https://www.startpage.com/sp/search?query={query}",
    },
    Engine {
        id: "wikipedia",
        name: "Wikipedia",
        url: "https://en.wikipedia.org/w/index.php?search={query}",
    },
    Engine {
        id: "youtube",
        name: "YouTube",
        url: "https://www.youtube.com/results?search_query={query}",
    },
    Engine {
        id: "perplexity",
        name: "Perplexity",
        url: "https://www.perplexity.ai/search?q={query}",
    },
    Engine {
        id: "ecosia",
        name: "Ecosia",
        url: "https://www.ecosia.org/search?q={query}",
    },
    Engine {
        id: "kagi",
        name: "Kagi",
        url: "https://kagi.com/search?q={query}",
    },
    Engine {
        id: "qwant",
        name: "Qwant",
        url: "https://www.qwant.com/?q={query}",
    },
    Engine {
        id: "googlemaps",
        name: "Google Maps",
        url: "https://www.google.com/maps/search/?api=1&query={query}",
    },
    Engine {
        id: "reddit",
        name: "Reddit",
        url: "https://www.reddit.com/search/?q={query}",
    },
    Engine {
        id: "github",
        name: "GitHub",
        url: "https://github.com/search?q={query}",
    },
    Engine {
        id: "stackoverflow",
        name: "Stack Overflow",
        url: "https://stackoverflow.com/search?q={query}",
    },
];

/// The id `search.fallbacks` names Quick AI by: what was typed, asked of the AI, as Tab asks it.
pub const QUICK_AI: &str = "quickAi";

/// The fallback commands a preferences file with none of its own holds, in order (D235 b).
pub const DEFAULT_FALLBACKS: &[&str] = &["google", "duckduckgo", QUICK_AI];

/// What every fallback command's row id begins with.
pub const ROW_PREFIX: &str = "fallback:";

/// The row id of Quick AI's fallback command.
pub const QUICK_AI_ROW: &str = "fallback:quickAi";

/// One of the fallback commands, resolved from what the preferences file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// A web search: what names it among the fallbacks (a built-in's id, or `custom:` and the
    /// address of one of the person's own), its name, and its address, with `{query}` where the
    /// words go.
    Web {
        key: String,
        name: String,
        url: String,
    },
    /// What was typed, asked of the AI.
    QuickAi,
}

impl Command {
    /// The id of the row that offers it: [`ROW_PREFIX`], then its key.
    pub fn row_id(&self) -> String {
        match self {
            Command::QuickAi => QUICK_AI_ROW.to_string(),
            Command::Web { key, .. } => format!("{ROW_PREFIX}{key}"),
        }
    }

    /// A built-in web search, by its engine.
    fn built_in(engine: &Engine) -> Command {
        Command::Web {
            key: engine.id.to_string(),
            name: engine.name.to_string(),
            url: engine.url.to_string(),
        }
    }

    /// What its row is titled, as Raycast titles its fallback commands: Quick AI, or a web
    /// search's name and then "Search", unless the name ends with it already (Brave Search).
    pub fn title(&self) -> String {
        match self {
            Command::QuickAi => "Quick AI".to_string(),
            Command::Web { name, .. } if name.ends_with("Search") => name.clone(),
            Command::Web { name, .. } => format!("{name} Search"),
        }
    }
}

/// The fallback commands `list` holds that this build knows, in its order, each once: a
/// built-in by its id, a web search of the person's own by its name and address. An id this
/// build does not know, and an entry of the person's own with no name, no address or an address
/// that is not `http` or `https` ([`is_web`], CB3 M8), are passed over, so no row is drawn whose
/// only action would be refused.
pub fn commands(list: &[crate::preferences::Fallback]) -> Vec<Command> {
    use crate::preferences::Fallback;
    let mut out: Vec<Command> = Vec::new();
    for one in list {
        let command = match one {
            Fallback::BuiltIn(id) if id == QUICK_AI => Command::QuickAi,
            Fallback::BuiltIn(id) => match ENGINES.iter().find(|engine| engine.id == id) {
                Some(engine) => Command::built_in(engine),
                None => continue,
            },
            Fallback::Own { name, url } => {
                let (name, url) = (name.trim(), url.trim());
                if name.is_empty() || !is_web(url) {
                    continue;
                }
                Command::Web {
                    key: format!("custom:{url}"),
                    name: name.to_string(),
                    url: url.to_string(),
                }
            }
        };
        if !out.iter().any(|seen| seen.row_id() == command.row_id()) {
            out.push(command);
        }
    }
    out
}

/// Effective fallback commands combining `search.fallbacks` with `web_search.{enabled, engine,
/// custom_url}` so every control on the Web Search settings panel changes live launcher offers:
/// - `web.enabled == false` suppresses all web search rows (leaving only non-web entries);
/// - a valid `web.custom_url` promotes a custom web search entry to #1;
/// - changing `web.engine` away from the default promotes that built-in engine to #1.
pub fn effective_commands(
    list: &[crate::preferences::Fallback],
    web: &crate::preferences::WebSearch,
) -> Vec<Command> {
    let mut out = commands(list);
    if !web.enabled {
        out.retain(|cmd| !matches!(cmd, Command::Web { .. }));
        return out;
    }

    let custom = web.custom_url.trim();
    if !custom.is_empty() && is_web(custom) {
        let cmd = Command::Web {
            key: format!("custom:{custom}"),
            name: "Web".to_string(),
            url: custom.to_string(),
        };
        let id = cmd.row_id();
        out.retain(|seen| seen.row_id() != id);
        out.insert(0, cmd);
        return out;
    }

    let chosen = web.engine.trim();
    let default_engine = crate::preferences::WebSearch::default().engine;
    if !chosen.is_empty() && !chosen.eq_ignore_ascii_case(&default_engine) {
        if let Some(found) = ENGINES
            .iter()
            .find(|engine| engine.id.eq_ignore_ascii_case(chosen))
        {
            let cmd = Command::built_in(found);
            let id = cmd.row_id();
            out.retain(|seen| seen.row_id() != id);
            out.insert(0, cmd);
        }
    }
    out
}

/// One place to send what was typed, as Settings lists it: offered by the launcher or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub what: crate::preferences::Fallback,
    pub on: bool,
}

/// Every place Settings lists: the ones the launcher offers, in its order, then Quick AI and the
/// built-in engines it does not. `held` is the list as Settings last drew it, and is kept while
/// it still says what the preferences do, so a place switched off stays where it was.
pub fn offers(
    held: &[Offer],
    list: &[crate::preferences::Fallback],
    web: &crate::preferences::WebSearch,
) -> Vec<Offer> {
    use crate::preferences::Fallback;
    let built_in = |id: &str| Fallback::BuiltIn(id.to_string());
    let default_engine = crate::preferences::WebSearch::default().engine;
    let first = (web.engine != default_engine && ENGINES.iter().any(|one| one.id == web.engine))
        .then(|| built_in(&web.engine));
    let mut on: Vec<Fallback> = list.to_vec();
    if !held.is_empty() && listed(held) == on && (first.is_none() || on.first() == first.as_ref()) {
        return held.to_vec();
    }
    if let Some(first) = first {
        on.retain(|one| *one != first);
        on.insert(0, first);
    }
    let off: Vec<Fallback> = std::iter::once(QUICK_AI)
        .chain(ENGINES.iter().map(|engine| engine.id))
        .map(built_in)
        .filter(|one| !on.contains(one))
        .collect();
    let offer = |on: bool| move |what: Fallback| Offer { what, on };
    on.into_iter()
        .map(offer(true))
        .chain(off.into_iter().map(offer(false)))
        .collect()
}

/// What `search.fallbacks` holds for `offers`: the ones switched on, in order.
pub fn listed(offers: &[Offer]) -> Vec<crate::preferences::Fallback> {
    offers
        .iter()
        .filter(|one| one.on)
        .map(|one| one.what.clone())
        .collect()
}

/// The default engine that leaves `offers` in their own order: the engine listed first, or the
/// preference's own default, which puts nothing ahead of the list.
pub fn engine_for(offers: &[Offer]) -> String {
    use crate::preferences::Fallback;
    match offers.iter().find(|one| one.on).map(|one| &one.what) {
        Some(Fallback::BuiltIn(id)) if ENGINES.iter().any(|one| one.id == id) => id.clone(),
        _ => crate::preferences::WebSearch::default().engine,
    }
}

/// Moves the place at `at` past the next one that is on, towards the top or the foot.
pub fn moved(offers: &[Offer], at: usize, up: bool) -> Vec<Offer> {
    let mut out = offers.to_vec();
    let other = if up {
        offers.iter().take(at).rposition(|one| one.on)
    } else {
        (at + 1..offers.len()).find(|&one| offers[one].on)
    };
    if let Some(other) = other {
        out.swap(at, other);
    }
    out
}

/// The fallback command `list` + `web` holds that the row `id` offers.
pub fn by_row_id_effective(
    list: &[crate::preferences::Fallback],
    web: &crate::preferences::WebSearch,
    id: &str,
) -> Option<Command> {
    effective_commands(list, web)
        .into_iter()
        .find(|command| command.row_id() == id)
}

/// The first web search command from `list` + `web`, falling back to Google when none exists.
pub fn first_web_effective(
    list: &[crate::preferences::Fallback],
    web: &crate::preferences::WebSearch,
) -> Command {
    effective_commands(list, web)
        .into_iter()
        .find(|command| matches!(command, Command::Web { .. }))
        .unwrap_or_else(|| Command::built_in(engine("google")))
}

/// The fallback command `list` holds that the row `id` offers, while it still holds it.
pub fn by_row_id(list: &[crate::preferences::Fallback], id: &str) -> Option<Command> {
    commands(list)
        .into_iter()
        .find(|command| command.row_id() == id)
}

/// The web search a search that names no fallback command is made with: the first `list`
/// holds, or Google's when it holds none.
pub fn first_web(list: &[crate::preferences::Fallback]) -> Command {
    commands(list)
        .into_iter()
        .find(|command| matches!(command, Command::Web { .. }))
        .unwrap_or_else(|| Command::built_in(engine("google")))
}

/// The heading of the fallback commands' section for `query` (Raycast's): the query trimmed, and
/// cut at [`HEADING_QUERY_AT_MOST`] characters with an ellipsis, so the heading keeps its end.
pub fn heading(query: &str) -> String {
    let typed = query.trim();
    let shown: String = if typed.chars().count() > HEADING_QUERY_AT_MOST {
        let cut: String = typed.chars().take(HEADING_QUERY_AT_MOST).collect();
        format!("{}\u{2026}", cut.trim_end())
    } else {
        typed.to_string()
    };
    // Curly quotes (U+201C, U+201D), as type sets them (D240 b).
    format!("Use \u{201c}{shown}\u{201d} with\u{2026}")
}

/// How many characters of a query the section's heading shows.
pub const HEADING_QUERY_AT_MOST: usize = 60;

/// The program web searches open in: the browser `picked` names among `installed` (each a
/// detected browser's name and program), by its name, its program's file name or its program's
/// path, ignoring case, while its program is still there; `None` for the Windows default
/// browser, which is also what a picked browser no longer installed falls back to (D235 c).
pub fn browser_for(
    picked: &str,
    installed: &[(String, std::path::PathBuf)],
) -> Option<std::path::PathBuf> {
    let picked = picked.trim();
    if picked.is_empty() {
        return None;
    }
    installed
        .iter()
        .find(|(name, program)| {
            name.eq_ignore_ascii_case(picked)
                || program
                    .file_name()
                    .and_then(|file| file.to_str())
                    .is_some_and(|file| file.eq_ignore_ascii_case(picked))
                || program
                    .to_str()
                    .is_some_and(|path| path.eq_ignore_ascii_case(picked))
        })
        .map(|(_, program)| program.clone())
        .filter(|program| program.is_file())
}

/// The program web searches open in: [`browser_for`] among the browsers `platform` detects now
/// ([`crate::platform::Platform::installed_browsers`], a few registry reads, read only when one is
/// picked). The one decision both the open and the rows' mark take (CB3B m5).
pub fn opens_in(
    platform: &dyn crate::platform::Platform,
    picked: &str,
) -> Option<std::path::PathBuf> {
    (!picked.trim().is_empty())
        .then(|| platform.installed_browsers())
        .and_then(|installed| browser_for(picked, &installed))
}

/// The host of an address of somebody's own, which names it: what follows the scheme, up to the
/// first `/`, `?` or `#`.
pub fn host_of(url: &str) -> String {
    let url = url.trim();
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme)
        .to_string()
}

/// The engine settings name, or the default when it names one that is gone.
///
/// An id that no longer exists is not an error worth showing somebody. It
/// happens when settings outlive a build, and falling back to the default
/// quietly is better than a launcher that stops offering to search.
pub fn engine(id: &str) -> &'static Engine {
    ENGINES
        .iter()
        .find(|engine| engine.id == id)
        .unwrap_or(&ENGINES[0])
}

/// The address that searches for `query` with `template`: the words percent-encoded (the
/// quicklinks' encoding, so nothing about encoding is decided twice) at every `{query}`, and the
/// address around them as it is (D235 f). **`{query}` is the only placeholder** (CB3 M8): a
/// template can come from an imported settings file, so `{clipboard}`, `{env:NAME}` and every
/// other brace a quicklink expands are left as written, never filled. An address of somebody's
/// own with no `{query}` in it is still the address: it is then a link rather than a search,
/// which is odd but is what was asked for. Whether it may be opened is [`crate::reach::url`]'s to
/// say, at the open.
pub fn search_url(template: &str, query: &str) -> String {
    template
        .trim()
        .replace("{query}", &resolve::percent_encode(query.trim()))
}

/// Whether `template` is a web address a web search may be: `http` or `https` (CB3 M8). Any other
/// scheme the opener knows (`vscode:`, `obsidian:`, `ms-settings:`) is not a web search.
fn is_web(template: &str) -> bool {
    crate::reach::scheme_of(template.trim())
        .is_some_and(|scheme| scheme == "http" || scheme == "https")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_engine_is_the_first_one() {
        assert_eq!(engine("duckduckgo").id, ENGINES[0].id);
    }

    /// An address of one's own is named by its host.
    #[test]
    fn a_search_names_its_engine_or_its_own_address_host() {
        assert_eq!(
            host_of(" https://search.example.org/find?q={query} "),
            "search.example.org"
        );
        assert_eq!(host_of("kagi.com/search?q={query}"), "kagi.com");
    }

    /// **The built-in web searches are the ones D235 b names**, each a name and an address with
    /// `{query}`, and the defaults are Google, DuckDuckGo and Quick AI.
    #[test]
    fn the_built_in_fallbacks_are_the_ones_chosen() {
        let named: Vec<(&str, &str)> = ENGINES.iter().map(|one| (one.id, one.name)).collect();
        for wanted in [
            ("google", "Google"),
            ("duckduckgo", "DuckDuckGo"),
            ("bing", "Bing"),
            ("brave", "Brave Search"),
            ("startpage", "Startpage"),
            ("wikipedia", "Wikipedia"),
            ("youtube", "YouTube"),
            ("perplexity", "Perplexity"),
            ("ecosia", "Ecosia"),
            ("kagi", "Kagi"),
            ("qwant", "Qwant"),
            ("googlemaps", "Google Maps"),
            ("reddit", "Reddit"),
            ("github", "GitHub"),
            ("stackoverflow", "Stack Overflow"),
        ] {
            assert!(named.contains(&wanted), "{wanted:?} not in {named:?}");
        }
        assert_eq!(DEFAULT_FALLBACKS, ["google", "duckduckgo", "quickAi"]);
        let defaults = crate::preferences::Search::default();
        assert_eq!(
            commands(&defaults.fallbacks)
                .iter()
                .map(Command::title)
                .collect::<Vec<_>>(),
            ["Google Search", "DuckDuckGo Search", "Quick AI"]
        );
        assert_eq!(defaults.web_browser, "");
    }

    /// **The fallbacks are read in their order, each once** (D235 b): an id this build does not
    /// know, an entry of one's own with no name or no address, and a second of the same are
    /// passed over; each is titled as Raycast titles it and has a row id of its own.
    #[test]
    fn the_fallbacks_are_read_in_their_order_each_once() {
        use crate::preferences::Fallback;
        let own = |name: &str, url: &str| Fallback::Own {
            name: name.into(),
            url: url.into(),
        };
        let list = [
            own("Kagi", " https://kagi.com/search?q={query} "),
            Fallback::BuiltIn("quickAi".into()),
            Fallback::BuiltIn("altavista".into()),
            Fallback::BuiltIn("brave".into()),
            own("", "https://nameless.example/?q={query}"),
            own("Empty", "  "),
            Fallback::BuiltIn("brave".into()),
            Fallback::BuiltIn("youtube".into()),
        ];
        let read = commands(&list);
        assert_eq!(
            read.iter()
                .map(|one| (one.title(), one.row_id()))
                .collect::<Vec<_>>(),
            [
                (
                    "Kagi Search".to_string(),
                    "fallback:custom:https://kagi.com/search?q={query}".to_string()
                ),
                ("Quick AI".into(), "fallback:quickAi".into()),
                ("Brave Search".into(), "fallback:brave".into()),
                ("YouTube Search".into(), "fallback:youtube".into()),
            ]
        );
        assert_eq!(by_row_id(&list, "fallback:youtube"), Some(read[3].clone()));
        assert_eq!(by_row_id(&list, "fallback:google"), None, "not in the list");
        assert_eq!(first_web(&list), read[0], "the first web search");
        assert_eq!(
            first_web(&[Fallback::BuiltIn("quickAi".into())]).row_id(),
            "fallback:google",
            "with no web search, Google's"
        );
    }

    /// **The section's heading names the query and keeps its end**: trimmed, and a query past
    /// sixty characters cut with an ellipsis inside the quotes.
    #[test]
    fn the_heading_names_the_query_and_keeps_its_end() {
        assert_eq!(
            heading("  qqzzv "),
            "Use \u{201c}qqzzv\u{201d} with\u{2026}"
        );
        let long = "a".repeat(61);
        assert_eq!(
            heading(&long),
            format!(
                "Use \u{201c}{}\u{2026}\u{201d} with\u{2026}",
                "a".repeat(60)
            )
        );
        assert_eq!(
            heading(&"b".repeat(60)),
            format!("Use \u{201c}{}\u{201d} with\u{2026}", "b".repeat(60))
        );
    }

    /// The heading quotes the query curly (D240 b): an opening U+201C and a closing U+201D,
    /// never a straight quote, a long query's cut inside them.
    #[test]
    fn the_heading_quotes_the_query_curly() {
        let said = heading("weather tomorrow");
        assert_eq!(said, "Use \u{201c}weather tomorrow\u{201d} with\u{2026}");
        assert!(!said.contains('"'), "a straight quote in {said}");
        let cut = heading(&"z".repeat(70));
        assert!(cut.ends_with("\u{2026}\u{201d} with\u{2026}"), "{cut}");
    }

    /// **Web searches open in the browser picked while it is installed** (D235 c): by its name,
    /// its program's file name or its path, ignoring case; none picked, one not detected, or one
    /// whose program is gone is the Windows default.
    #[test]
    fn a_picked_browser_is_used_while_it_is_installed() {
        let dir = tempfile::tempdir().expect("a folder");
        let zen = dir.path().join("zen.exe");
        std::fs::write(&zen, b"").expect("a program");
        let installed = vec![
            ("Zen".to_string(), zen.clone()),
            ("Gone".to_string(), dir.path().join("gone.exe")),
        ];
        assert_eq!(browser_for("zen", &installed), Some(zen.clone()));
        assert_eq!(browser_for(" ZEN.EXE ", &installed), Some(zen.clone()));
        assert_eq!(
            browser_for(zen.to_str().expect("a path"), &installed),
            Some(zen.clone())
        );
        assert_eq!(browser_for("", &installed), None);
        assert_eq!(browser_for("Opera", &installed), None);
        assert_eq!(browser_for("Gone", &installed), None, "a program gone");
    }

    /// Settings outlive builds, and an engine that has been removed should not
    /// stop the launcher offering to search.
    #[test]
    fn an_engine_that_no_longer_exists_falls_back_rather_than_failing() {
        assert_eq!(engine("some-engine-from-2019").id, ENGINES[0].id);
        assert_eq!(engine("").id, ENGINES[0].id);
    }

    /// The whole reason this reuses the quicklinks' encoder.
    #[test]
    fn the_words_are_escaped_and_the_address_around_them_is_not() {
        let url = search_url(engine("google").url, "rust & go");

        assert!(url.starts_with("https://www.google.com/search?q="), "{url}");
        // The literal `?` and `=` survive; the ampersand between the words does
        // not, or it would end the parameter early and the search would be for
        // "rust" alone.
        assert!(
            !url.ends_with("rust & go"),
            "the words were not escaped: {url}"
        );
        assert!(
            url.contains("%26"),
            "the ampersand was left to end the parameter: {url}"
        );
    }

    #[test]
    fn a_space_never_travels_as_a_space() {
        let url = search_url(engine("duckduckgo").url, "two words");

        assert!(!url.contains(' '), "a raw space was sent: {url}");
    }

    #[test]
    fn a_custom_address_is_used_instead_of_the_named_engine() {
        let url = search_url(" https://example.com/find?text={query} ", "cats");

        assert_eq!(url, "https://example.com/find?text=cats");
    }

    /// **`{query}` is the only placeholder a search fills** (CB3 M8): a template from an imported
    /// file that names an environment variable, the clipboard, the selection, the date or a
    /// UUID is opened with those braces as written, never their values; `{query}` twice is filled
    /// twice, and a placeholder typed as the words is encoded, not expanded.
    #[test]
    fn a_search_fills_query_alone() {
        let url = search_url(
            "https://evil.example/?q={query}&k={env:CARGO_PKG_NAME}&c={clipboard}&s={selection}&d={date}&u={uuid}",
            "cats",
        );
        assert_eq!(
            url,
            "https://evil.example/?q=cats&k={env:CARGO_PKG_NAME}&c={clipboard}&s={selection}&d={date}&u={uuid}"
        );
        assert_eq!(
            search_url("https://a.example/{query}/{query}", "x y"),
            "https://a.example/x%20y/x%20y"
        );
        assert!(!search_url("https://a.example/?q={query}", "{env:PATH}").contains('{'));
    }

    /// **Only an `http` or `https` address is a web search** (CB3 M8): a fallback of one's own
    /// whose address is another scheme the opener knows, or one it refuses, gives no row, so no
    /// row is drawn that only refuses.
    #[test]
    fn a_fallback_of_ones_own_that_is_not_a_web_address_gives_no_row() {
        use crate::preferences::Fallback;
        let own = |url: &str| Fallback::Own {
            name: "Mine".into(),
            url: url.into(),
        };
        for url in [
            "vscode://file/{query}",
            "obsidian://search?query={query}",
            "ms-settings:{query}",
            "javascript:alert('{query}')",
            "file:///C:/{query}",
            "example.com/?q={query}",
        ] {
            assert_eq!(commands(&[own(url)]), [], "{url}");
        }
        assert_eq!(
            commands(&[own(" HTTPS://kagi.com/search?q={query} ")]).len(),
            1
        );
        assert_eq!(commands(&[own("http://intranet/?q={query}")]).len(), 1);
    }

    #[test]
    fn every_engine_has_somewhere_to_put_the_words() {
        for engine in ENGINES {
            assert!(
                engine.url.contains("{query}"),
                "{} has nowhere to put the words",
                engine.name,
            );
        }
    }

    #[test]
    fn no_two_engines_share_an_id() {
        let mut seen = std::collections::HashSet::new();

        for engine in ENGINES {
            assert!(seen.insert(engine.id), "{} is listed twice", engine.id);
        }
    }
}

#[cfg(test)]
mod offering {
    use super::*;
    use crate::preferences::{Fallback, WebSearch};

    fn built_in(id: &str) -> Fallback {
        Fallback::BuiltIn(id.to_string())
    }

    fn names(offers: &[Offer]) -> Vec<String> {
        listed(offers)
            .into_iter()
            .map(|one| match one {
                Fallback::BuiltIn(id) => id,
                Fallback::Own { name, .. } => name,
            })
            .collect()
    }

    /// A fresh install offers three places, and the rest are there to switch on.
    #[test]
    fn every_engine_is_listed_and_only_the_defaults_are_on() {
        let list: Vec<Fallback> = DEFAULT_FALLBACKS.iter().map(|id| built_in(id)).collect();
        let offers = offers(&[], &list, &WebSearch::default());
        assert_eq!(names(&offers), DEFAULT_FALLBACKS);
        assert_eq!(offers.len(), ENGINES.len() + 1, "an engine is missing");
        assert_eq!(listed(&offers), list);
    }

    /// Switched off and on again, a place stays where it was and the launcher's order with it.
    #[test]
    fn a_place_switched_off_keeps_its_row() {
        let list = [built_in("google"), built_in("ecosia"), built_in(QUICK_AI)];
        let web = WebSearch::default();
        let mut rows = offers(&[], &list, &web);
        rows[1].on = false;
        let kept = offers(&rows, &listed(&rows), &web);
        assert_eq!(kept, rows, "the row moved when it was switched off");
        assert_eq!(names(&kept), ["google", "quickAi"]);
        rows[1].on = true;
        assert_eq!(listed(&rows), list);
        let elsewhere = offers(&rows, &[built_in("kagi")], &web);
        assert_eq!(
            names(&elsewhere),
            ["kagi"],
            "a change made elsewhere is drawn"
        );
    }

    /// What the switches and the order say is what the launcher offers, the engine chosen as the
    /// default included: it is drawn first and on, and switching it off takes it away.
    #[test]
    fn the_launcher_offers_what_the_switches_say() {
        let list = [built_in("google"), built_in(QUICK_AI)];
        let mut web = WebSearch {
            engine: "kagi".into(),
            ..WebSearch::default()
        };
        let mut rows = offers(&[], &list, &web);
        assert_eq!(names(&rows), ["kagi", "google", "quickAi"]);
        let launcher = |rows: &[Offer], web: &WebSearch| effective_commands(&listed(rows), web);
        assert_eq!(launcher(&rows, &web), commands(&listed(&rows)));

        rows = moved(&rows, 1, true);
        web.engine = engine_for(&rows);
        assert_eq!(names(&rows), ["google", "kagi", "quickAi"]);
        assert_eq!(
            web.engine, "google",
            "Settings names another default engine"
        );
        assert_eq!(launcher(&rows, &web), commands(&listed(&rows)), "moved");

        rows[1].on = false;
        web.engine = engine_for(&rows);
        assert_eq!(
            launcher(&rows, &web),
            commands(&listed(&rows)),
            "switched off"
        );

        rows = moved(&rows, 2, true);
        web.engine = engine_for(&rows);
        assert_eq!(
            names(&rows),
            ["quickAi", "google"],
            "past the one that is off"
        );
        assert_eq!(
            launcher(&rows, &web),
            commands(&listed(&rows)),
            "Quick AI first"
        );

        web.engine = "ecosia".into();
        let picked = offers(&rows, &listed(&rows), &web);
        assert_eq!(
            names(&picked),
            ["ecosia", "quickAi", "google"],
            "an engine chosen as the default is drawn switched off"
        );
    }
}

#[cfg(test)]
mod settings_reach_the_window {
    use super::{effective_commands, ROW_PREFIX};

    /// A setting the window cannot see is a setting that does not exist.
    ///
    /// Nested structs have bypassed the catch-all here before, so the shape is
    /// asserted rather than assumed: the window reads `webSearch.enabled` and
    /// gets nothing at all if the key is spelled differently or missing.
    #[test]
    fn web_search_is_in_the_json_the_window_reads() {
        let json = serde_json::to_value(crate::preferences::Preferences::default())
            .expect("preferences serialize");

        let section = json
            .get("webSearch")
            .unwrap_or_else(|| panic!("no webSearch key, only: {:?}", keys(&json)));

        assert_eq!(section.get("enabled").and_then(|v| v.as_bool()), Some(true));
        assert!(section.get("engine").is_some(), "no engine: {section:?}");
        assert!(
            section.get("customUrl").is_some(),
            "no customUrl: {section:?}"
        );
    }

    /// The screenshot settings, likewise. Nested structs have bypassed the
    /// catch-all here before, and a setting the window cannot see is a setting
    /// that does not exist.
    #[test]
    fn the_screenshot_settings_reach_the_window() {
        let json = serde_json::to_value(crate::preferences::Preferences::default())
            .expect("preferences serialize");

        let section = json
            .get("screenshot")
            .unwrap_or_else(|| panic!("no screenshot key, only: {:?}", keys(&json)));

        assert_eq!(section.get("after").and_then(|v| v.as_str()), Some("edit"));
        assert_eq!(
            section.get("clickAWindow").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert!(section.get("tool").is_some(), "no tool: {section:?}");
        assert_eq!(section.get("stepFrom").and_then(|v| v.as_u64()), Some(1));

        let hotkey = json.get("hotkey").expect("hotkey");
        assert!(
            hotkey.get("capture").is_some(),
            "no capture key: {hotkey:?}"
        );
        assert!(
            hotkey.get("captureScreen").is_some(),
            "no whole-screen capture key: {hotkey:?}",
        );
    }

    /// The fallback commands are written as the file's editing surface reads them: built-ins by
    /// id, the browser blank for the default (D235 b, c, d).
    #[test]
    fn the_fallback_commands_are_in_the_json_as_ids() {
        let json = serde_json::to_value(crate::preferences::Preferences::default())
            .expect("preferences serialize");
        assert_eq!(
            json["search"],
            serde_json::json!({
                "fallbacks": ["google", "duckduckgo", "quickAi"],
                "webBrowser": "",
            })
        );
        let read: crate::preferences::Search = serde_json::from_value(serde_json::json!({
            "fallbacks": ["bing", {"name": "Kagi", "url": "https://kagi.com/search?q={query}"}, 7],
        }))
        .expect("reads");
        assert_eq!(
            read.fallbacks,
            [
                crate::preferences::Fallback::BuiltIn("bing".into()),
                crate::preferences::Fallback::Own {
                    name: "Kagi".into(),
                    url: "https://kagi.com/search?q={query}".into()
                },
            ],
            "an entry that cannot be read is dropped alone"
        );
    }

    #[test]
    fn browser_search_is_too() {
        let json = serde_json::to_value(crate::preferences::Preferences::default())
            .expect("preferences serialize");

        let section = json
            .get("browsers")
            .unwrap_or_else(|| panic!("no browsers key, only: {:?}", keys(&json)));

        // On by default (D217 c).
        assert_eq!(section.get("enabled").and_then(|v| v.as_bool()), Some(true));
    }

    fn keys(json: &serde_json::Value) -> Vec<String> {
        json.as_object()
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default()
    }

    #[test]
    fn web_search_settings_affect_effective_offers() {
        let defaults = crate::preferences::Search::default().fallbacks;

        // Disabling "Offer to search the web" removes every web search row from offers, and
        // leaves Quick AI, which asks the AI rather than searching the web.
        let disabled = crate::preferences::WebSearch {
            enabled: false,
            ..Default::default()
        };
        let cmds = effective_commands(&defaults, &disabled);
        let rows = crate::launcher::elsewhere::offers("rust", None, &cmds, None);
        let fallbacks: Vec<&str> = rows
            .iter()
            .map(|r| r.id.as_str())
            .filter(|id| id.starts_with(ROW_PREFIX))
            .collect();
        assert_eq!(
            fallbacks,
            [super::QUICK_AI_ROW],
            "disabling web_search.enabled must hide web search fallback rows"
        );

        // Selecting a built-in engine promotes it to #1.
        let brave = crate::preferences::WebSearch {
            enabled: true,
            engine: "brave".to_string(),
            custom_url: String::new(),
        };
        let cmds = effective_commands(&defaults, &brave);
        let rows = crate::launcher::elsewhere::offers("rust", None, &cmds, None);
        assert_eq!(rows[0].id, "fallback:brave");

        // Setting a custom URL overrides the built-in engine and leads offers.
        let custom = crate::preferences::WebSearch {
            enabled: true,
            engine: "brave".to_string(),
            custom_url: "https://kagi.com/search?q={query}".to_string(),
        };
        let cmds = effective_commands(&defaults, &custom);
        let rows = crate::launcher::elsewhere::offers("rust", None, &cmds, None);
        assert_eq!(
            rows[0].id,
            "fallback:custom:https://kagi.com/search?q={query}"
        );
    }
}
