//! The AI chip at the end of the search row: who would answer a question typed there, or that
//! nobody is set up to, as v0.4.8's `SearchRow` drew it.
//!
//! Drawn once the brain has said who would answer (`ai_ready`), read as the launcher is made
//! and again whenever the preferences change; an answer that failed draws no chip.

/// Who would answer, as the brain's `ai_ready` says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asker {
    /// Asking would work.
    pub ready: bool,
    /// The provider's id: which mark the chip wears.
    pub id: String,
    pub name: String,
    /// The model, already shortened by the brain.
    pub model: String,
    /// `local`, `cli` or `key`.
    pub kind: String,
    /// Why not, when not.
    pub why_not: String,
}

impl From<&crate::commands::ai::Ready> for Asker {
    fn from(ready: &crate::commands::ai::Ready) -> Asker {
        Asker {
            ready: ready.ready,
            id: ready.id.clone(),
            name: ready.name.clone(),
            model: ready.model.clone(),
            kind: ready.kind.clone(),
            why_not: ready.why_not.clone(),
        }
    }
}

/// The words the chip says while nothing is set up to answer.
pub const UNSET: &str = "Set up AI Chat";

/// The settings section a press on the chip opens.
pub const SETTINGS_SECTION: &str = "ai";

/// How wide who answers may run, in widths of the face's `0`, before it ellipsises.
pub const WHO_CH: f32 = 22.0;

/// What the chip draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Face {
    /// Nothing set up: the words that ask for it, in the accent on the accent's fill.
    Unset,
    /// The answering service's mark and who answers, then the Tab key once there is something
    /// typed to ask about.
    Ready {
        mark: String,
        who: String,
        tab: bool,
    },
}

/// What the chip draws for `asker` with `query` in the field.
pub fn face(asker: &Asker, query: &str) -> Face {
    if !asker.ready {
        return Face::Unset;
    }
    // The mark already says the service; the model is the half that changes.
    let who = if asker.model.is_empty() {
        asker.name.clone()
    } else {
        asker.model.clone()
    };
    Face::Ready {
        mark: asker.id.clone(),
        who,
        tab: !query.trim().is_empty(),
    }
}

/// Spectral's Quick AI control (SECTION-CE 4.7): a mark, a short label and the Tab key, always
/// offered, since Tab on an empty field opens Quick AI too. Who answers and on which model move
/// to its tooltip and accessible name ([`tooltip`], [`label`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    /// "Set up AI" while nobody is set up, else "Quick AI".
    pub label: &'static str,
    /// The provider's mark, once somebody is set up; before, the sparkle.
    pub mark: Option<String>,
    pub tab: bool,
}

/// The words Spectral's control says while nobody is set up, and once somebody is.
pub const SET_UP: &str = "Set up AI";
pub const QUICK_AI: &str = "Quick AI";

/// Whether the native launcher can actually open AI Chat (`flashrail:ask`), matching
/// the exact gate used in `elsewhere::fallbacks` so the top-right Tab chip never
/// promises a dead-end view (R2-M2).
pub fn available() -> bool {
    crate::launcher::rows::view_of_id("flashrail:ask").is_none()
}

/// Spectral's control for `asker`.
pub fn control(asker: &Asker) -> Control {
    Control {
        label: if asker.ready { QUICK_AI } else { SET_UP },
        mark: asker.ready.then(|| asker.id.clone()),
        tab: true,
    }
}

/// Spectral's control offered only when AI Chat is drawn natively (`available()`).
pub fn offered(asker: &Asker) -> Option<Control> {
    available().then(|| control(asker))
}

/// What a screen reader names the chip, a button that opens the AI settings: what it asks for
/// while nothing is set up, else who answers.
pub fn label(face: &Face) -> String {
    match face {
        Face::Unset => UNSET.to_string(),
        Face::Ready { who, .. } => format!("AI settings, {who} answers"),
    }
}

/// What the status line says when Tab asks a question and nobody is set up to answer, or
/// `None` when somebody is: said where the search still is, so nothing has to be undone to get
/// back to what was typed.
pub fn not_ready(asker: &Asker) -> Option<String> {
    (!asker.ready).then(|| {
        if asker.why_not.contains("Settings") {
            asker.why_not.clone()
        } else {
            format!("{} Set one up in Settings.", asker.why_not)
        }
    })
}

/// What a rest on the chip shows.
pub fn tooltip(asker: &Asker) -> String {
    crate::launcher::hint::asking_is(asker.ready, &asker.kind, &asker.name, &asker.why_not)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn openai(model: &str) -> Asker {
        Asker {
            ready: true,
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            model: model.to_string(),
            kind: "key".to_string(),
            why_not: String::new(),
        }
    }

    /// Ready: the mark and the model, else the name; Tab only once something but spaces is
    /// typed. Not ready: the words asking for a setup, whatever is typed.
    #[test]
    fn the_chip_says_who_answers_and_offers_tab_once_something_is_typed() {
        assert_eq!(
            face(&openai("gpt-5"), ""),
            Face::Ready {
                mark: "openai".into(),
                who: "gpt-5".into(),
                tab: false
            }
        );
        assert_eq!(
            face(&openai(""), "  "),
            Face::Ready {
                mark: "openai".into(),
                who: "OpenAI".into(),
                tab: false
            }
        );
        assert!(matches!(
            face(&openai("x"), " hi "),
            Face::Ready { tab: true, .. }
        ));
        let unset = Asker {
            why_not: "Nothing is set up to answer yet.".into(),
            ..Asker::default()
        };
        assert_eq!(face(&unset, "hi"), Face::Unset);
        assert_eq!(
            not_ready(&unset).as_deref(),
            Some("Nothing is set up to answer yet. Set one up in Settings.")
        );
        assert_eq!(label(&face(&unset, "hi")), "Set up AI Chat");
        assert_eq!(
            label(&face(&openai("gpt-5"), "")),
            "AI settings, gpt-5 answers"
        );
        assert_eq!(not_ready(&openai("x")), None);
        assert_eq!(tooltip(&unset), "Nothing is set up to answer yet.");
        assert_eq!(tooltip(&openai("x")), "OpenAI answers when you press Tab");
    }

    /// Spectral's control says "Set up AI" with the sparkle until somebody is set up, then
    /// "Quick AI" with their mark; the Tab key is offered either way, typed or not; who answers
    /// stays in the accessible name and the tooltip.
    #[test]
    fn the_control_says_set_up_ai_or_quick_ai_and_always_offers_tab() {
        let unset = Asker::default();
        assert_eq!(
            control(&unset),
            Control {
                label: "Set up AI",
                mark: None,
                tab: true
            }
        );
        assert_eq!(
            control(&openai("gpt-5")),
            Control {
                label: "Quick AI",
                mark: Some("openai".into()),
                tab: true
            }
        );
        assert_eq!(
            label(&face(&openai("gpt-5"), "")),
            "AI settings, gpt-5 answers"
        );
        assert_eq!(
            crate::launcher::keys::tab_does(""),
            crate::launcher::keys::TabDoes::QuickAi,
            "the Tab key is offered on an empty field, so Tab there must do something"
        );
        assert!(
            available()
                && offered(&unset) == Some(control(&unset))
                && offered(&openai("gpt-5")) == Some(control(&openai("gpt-5"))),
            "offered() exposes Quick AI now that flashrail:ask is drawn natively"
        );
    }
}
