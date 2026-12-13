//! What Flashrail says the first time it runs on a machine.
//!
//! ## Why the sentences are built here
//!
//! A welcome is the one screen where being wrong costs the most, because it is
//! read before the reader knows enough to doubt it. The first thing it says is
//! which key opens Flashrail, and **on the machine this was written on that key has
//! been refused at every start for weeks**: something else owns `Alt+Space`,
//! Windows says so once in a log nobody opens, and the launcher goes on
//! believing the settings file. A page that reads the setting and prints
//! "press Alt+Space" is a page whose very first sentence is false.
//!
//! So nothing here reads the configured key on its own. It is given the key
//! **and what registration answered**, which `HotkeyConflicts` already
//! records, and the three cases are three different sentences. That is the
//! same rule `keysheet` next door follows, for the same reason: a written list
//! is wrong the first time the thing it describes changes, and the person
//! reading it has no way to tell.
//!
//! ## Why it is a pure function
//!
//! Every decision here is about words, and words are the part worth pinning
//! down with a test. `greeting` takes facts and returns prose, so "a refused
//! key is never something the welcome tells you to press" is an assertion
//! rather than a hope. The window draws what comes back (its
//! `Shortcut` step, `ui/settings/onboarding.rs`) and decides nothing.

use serde::Serialize;

/// A block of prose: the line somebody reads, and the sentence under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Said {
    pub headline: String,
    pub body: String,
}

/// The whole welcome, as the window draws it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    /// How Flashrail is opened, said as it actually is rather than as configured.
    pub opening: Said,
    /// Whether the key was refused, so the page can mark the line.
    ///
    /// Carried separately from the prose because colour is the window's
    /// business and the sentence is this module's.
    pub summon_taken: bool,
    /// What the icon in the notification area is.
    pub tray: Said,
}

/// What the machine says about itself, which is all this decides from.
#[derive(Debug, Clone)]
pub struct Facts<'a> {
    /// Whether a tap of the Windows key opens Flashrail, which needs no registration and so is
    /// never refused.
    pub windows_key: bool,
    /// The first chord that opens Flashrail, as the settings file names it.
    pub summon: &'a str,
    /// Whether registering that key was refused.
    ///
    /// The whole reason this struct exists. Everything else here could be read
    /// from preferences; this one cannot, because preferences hold what was
    /// asked for and this is what was answered.
    pub summon_taken: bool,
    /// Whether the icon in the notification area is on.
    pub tray: bool,
}

/// The words of the welcome, for one particular machine on one particular day.
pub fn greeting(facts: &Facts<'_>) -> Welcome {
    let chord = facts.summon.trim();
    let taken = facts.summon_taken && !chord.is_empty();
    // With the Windows key a way in, a chord Windows refused is not the welcome's first word.
    let (opening, taken) = if facts.windows_key {
        (windows_key_opening(), false)
    } else {
        (opening(chord, taken), taken)
    };

    Welcome {
        opening,
        summon_taken: taken,
        tray: tray(facts.tray),
    }
}

/// How Flashrail is opened when the Windows key does it.
fn windows_key_opening() -> Said {
    Said {
        headline: "Tap the Windows key to open FlashRail".to_string(),
        body: "Tap it again to put it away. Win + E, Win + R and the rest still work as always."
            .to_string(),
    }
}

/// How Flashrail is opened, in whichever of the three states that is in.
///
/// The middle case is the point of the whole module. It names the key, because
/// somebody has to know which one to go and change, and it never asks anybody
/// to press it.
fn opening(chord: &str, taken: bool) -> Said {
    if chord.is_empty() {
        return Said {
            headline: "No key opens FlashRail yet".to_string(),
            body: "Choose one below and FlashRail is one press away from wherever you are."
                .to_string(),
        };
    }

    // A key Windows would not register is still the key: the keyboard hook
    // takes it ahead of whatever else wanted it. Said, because the hook cannot
    // prove it is alive and a person who presses the key and gets nothing
    // should know where to look.
    if taken {
        return Said {
            headline: format!("Press {chord} to open FlashRail"),
            body: format!(
                "Another program has {chord} too, so FlashRail takes it first, through its own \
                 keyboard hook. If the key does nothing, choose a different one below."
            ),
        };
    }

    Said {
        headline: format!("Press {chord} to open FlashRail"),
        body: "Press it again to put it away. FlashRail has no taskbar button, so it stays out of \
               the way until you ask for it."
            .to_string(),
    }
}

/// What the icon in the notification area is for.
///
/// It matters most in exactly the case that made this item worth doing: with
/// the key taken, the icon is the only way in, and somebody who does not know
/// what it is has no way into the application at all.
fn tray(shown: bool) -> Said {
    if shown {
        return Said {
            headline: "FlashRail's icon is in the notification area".to_string(),
            body: "Click it to open the launcher, or right click it for a menu.".to_string(),
        };
    }

    Said {
        headline: "FlashRail has no icon anywhere".to_string(),
        body: "The notification area icon is turned off, so a key is the only way in and \
               nothing on screen says FlashRail is running."
            .to_string(),
    }
}

/// Whether a refused summon key should also open the settings window.
///
/// It should, normally: with the key taken there is no launcher to read a
/// message in, so `P1-11` opens the window that holds the row instead.
///
/// It should **not** on a first run, because the welcome is about to appear
/// saying the same thing with more room and the fix on it. Two windows opening
/// at once on somebody's first contact with the application, one of them a
/// settings pane they have never seen, is worse than either on its own.
pub fn also_open_settings(taken: bool, first_run: bool) -> bool {
    taken && !first_run
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts<'static> {
        Facts {
            windows_key: false,
            summon: "Alt+Space",
            summon_taken: false,
            tray: true,
        }
    }

    /// With the Windows key a way in, the welcome leads with it and asks for no key, even with
    /// every chord refused or none set.
    #[test]
    fn the_windows_key_is_the_welcomes_first_word() {
        for (summon, taken) in [("Alt+Space", false), ("Alt+Space", true), ("", false)] {
            let welcome = greeting(&Facts {
                windows_key: true,
                summon,
                summon_taken: taken,
                ..facts()
            });
            assert_eq!(
                welcome.opening.headline,
                "Tap the Windows key to open FlashRail"
            );
            assert!(
                !welcome.summon_taken,
                "{summon:?}: a refused chord marked the line"
            );
        }
    }

    /// Every sentence the welcome puts on screen, as one piece of text.
    ///
    /// The assertions below are about what a reader is told, and a reader does
    /// not know which field a sentence came out of.
    fn everything_said(welcome: &Welcome) -> String {
        format!(
            "{} {} {} {}",
            welcome.opening.headline,
            welcome.opening.body,
            welcome.tray.headline,
            welcome.tray.body
        )
    }

    /// **The one that matters.**
    ///
    /// `Alt+Space` was refused on this machine at every start for weeks, and
    /// the welcome used to say so and send the reader to choose another key.
    /// The keyboard hook now takes a refused key ahead of whoever held it, so
    /// the key is still the key; what the welcome owes the reader is where to
    /// look if it does nothing, because a hook cannot prove it is alive.
    #[test]
    fn a_refused_key_is_still_the_key_and_the_welcome_says_where_to_look() {
        let refused = greeting(&Facts {
            summon_taken: true,
            ..facts()
        });
        let said = everything_said(&refused);

        assert!(
            said.contains("Press Alt+Space"),
            "the key still opens FlashRail: {:?}",
            refused.opening
        );
        assert!(said.contains("keyboard hook"), "and the reader is told how");
        assert!(
            said.contains("does nothing"),
            "and where to look if it does not"
        );

        let works = greeting(&facts());
        assert!(
            !everything_said(&works).contains("keyboard hook"),
            "a key Windows registered is not explained away"
        );
    }

    /// The key is still named, because somebody has to know which one to change.
    #[test]
    fn a_refused_key_is_named_rather_than_hidden() {
        let refused = greeting(&Facts {
            summon_taken: true,
            ..facts()
        });

        assert!(refused.opening.headline.contains("Alt+Space"));
        assert!(refused.summon_taken);
    }

    /// An empty key is not a refused one, and the two do not read the same.
    ///
    /// "Alt+Space belongs to another application" with no key set would name a
    /// combination nobody chose, and `HotkeyConflicts` cannot hold an empty
    /// accelerator because registering one is never attempted.
    #[test]
    fn no_key_at_all_reads_differently_from_a_refused_one() {
        let none = greeting(&Facts {
            summon: "   ",
            summon_taken: true,
            ..facts()
        });

        assert_eq!(none.opening.headline, "No key opens FlashRail yet");
        assert!(!none.summon_taken, "an empty key cannot have been taken");
    }

    /// The tray is explained, and what it says depends on whether it is there.
    #[test]
    fn the_tray_is_described_as_it_actually_is() {
        let shown = greeting(&facts());
        assert!(shown.tray.headline.contains("notification area"));

        let hidden = greeting(&Facts {
            tray: false,
            ..facts()
        });
        assert_ne!(hidden.tray, shown.tray);
        assert!(hidden.tray.headline.contains("no icon"));
    }

    /// The settings window is not opened over the top of the welcome.
    #[test]
    fn a_first_run_lets_the_welcome_say_it_rather_than_opening_settings() {
        assert!(also_open_settings(true, false));
        assert!(!also_open_settings(true, true));

        // And a key that registered opens nothing either way.
        assert!(!also_open_settings(false, false));
        assert!(!also_open_settings(false, true));
    }
}
