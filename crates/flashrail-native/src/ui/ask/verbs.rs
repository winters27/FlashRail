//! What each AI tool did, in words, as Sill's `verbs.ts` says it.
//!
//! The tools' names are written for a model and read like an API, so each has two tenses (what
//! it is doing while the step runs, what it did once it is over) and the Phosphor mark drawn
//! beside it. A subject that is a phrase somebody typed is quoted.

/// One tool's words and mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verb {
    pub doing: &'static str,
    pub done: &'static str,
    /// A Phosphor mark name, drawn by `render_phosphor_mark`.
    pub mark: &'static str,
    pub quotes: bool,
}

const fn verb(doing: &'static str, done: &'static str, mark: &'static str, quotes: bool) -> Verb {
    Verb {
        doing,
        done,
        mark,
        quotes,
    }
}

/// Every tool in `flashrail_core::ai::tools::CATALOGUE`, in words.
pub const VERBS: &[(&str, Verb)] = &[
    (
        "search_flashrail",
        verb("Searching this machine for", "Searched this machine for", "magnifying-glass", true),
    ),
    (
        "find_files",
        verb("Looking for files called", "Looked for files called", "magnifying-glass", true),
    ),
    (
        "search_web",
        verb("Searching the web for", "Searched the web for", "magnifying-glass", true),
    ),
    ("read_webpage", verb("Reading", "Read", "globe", false)),
    ("read_file", verb("Reading", "Read", "file", false)),
    ("list_directory", verb("Looking inside", "Looked inside", "folder", false)),
    (
        "read_clipboard",
        verb("Reading what you copied", "Read what you copied", "clipboard", true),
    ),
    (
        "list_windows",
        verb("Looking at what is open", "Looked at what is open", "app-window", false),
    ),
    (
        "system_state",
        verb(
            "Checking how this machine is set",
            "Checked how this machine is set",
            "desktop",
            false,
        ),
    ),
    (
        "list_processes",
        verb(
            "Checking running processes",
            "Checked running processes",
            "cpu",
            false,
        ),
    ),
    (
        "read_selection",
        verb("Reading what was selected", "Read what was selected", "eye", false),
    ),
    (
        "read_screen",
        verb("Reading what is on screen", "Read what is on screen", "eye", false),
    ),
    (
        "what_can_be_done",
        verb(
            "Working out what can be done to",
            "Worked out what can be done to",
            "check",
            false,
        ),
    ),
    ("run_action", verb("Acting on", "Acted on", "check", false)),
];

/// `tool`'s words; one this table does not know reads as its own name rather than nothing.
pub fn verb_for(tool: &str) -> Verb {
    VERBS
        .iter()
        .find(|(name, _)| *name == tool)
        .map(|(_, verb)| *verb)
        .unwrap_or(Verb {
            doing: "",
            done: "",
            mark: "check",
            quotes: false,
        })
}

/// One step as a sentence: present tense while it runs, past once it is over.
pub fn describe(tool: &str, subject: &str, running: bool) -> String {
    let verb = verb_for(tool);
    let said = match (running, verb.doing.is_empty()) {
        (_, true) => tool,
        (true, false) => verb.doing,
        (false, false) => verb.done,
    };
    let subject = subject.trim();
    if subject.is_empty() {
        said.to_string()
    } else if verb.quotes {
        format!("{said} \u{201c}{subject}\u{201d}")
    } else {
        format!("{said} {subject}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_the_model_is_offered_reads_as_words() {
        for tool in flashrail_core::ai::tools::CATALOGUE {
            assert!(
                VERBS.iter().any(|(name, _)| *name == tool.name),
                "{} has no words, so the chat would print its name",
                tool.name
            );
        }
        for (name, _) in VERBS {
            assert!(
                flashrail_core::ai::tools::CATALOGUE.iter().any(|tool| tool.name == *name),
                "{name} is not a tool any more"
            );
        }
    }

    #[test]
    fn a_step_says_what_it_did_in_the_right_tense() {
        assert_eq!(describe("list_windows", "", true), "Looking at what is open");
        assert_eq!(describe("list_windows", "", false), "Looked at what is open");
        assert_eq!(
            describe("read_clipboard", "invoice", true),
            "Reading what you copied \u{201c}invoice\u{201d}"
        );
        assert_eq!(describe("read_file", "C:\\a.txt", false), "Read C:\\a.txt");
        assert_eq!(
            describe("read_webpage", "https://example.com", true),
            "Reading https://example.com"
        );
        assert_eq!(
            describe("list_processes", "", false),
            "Checked running processes"
        );
        assert_eq!(
            describe("list_processes", "chrome", true),
            "Checking running processes chrome"
        );
        assert_eq!(describe("brand_new_tool", "x", false), "brand_new_tool x");
    }
}
