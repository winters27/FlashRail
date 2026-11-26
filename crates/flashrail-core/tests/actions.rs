//! The action registry's invariants.
//!
//! An integration test rather than a unit test, and not by preference: a lib
//! unit-test binary that retains the action vtables also retains the dialog
//! plugin's `TaskDialogIndirect`, which needs a common-controls v6 manifest
//! that only test targets can be given (see `build.rs`). The app binary
//! carries its own and cannot be given a second.
//!
//! Reproduced rather than believed, while everything else moved into the
//! library: with this file in `src/suite/` the library's test binary exits
//! 0xc0000139, `STATUS_ENTRYPOINT_NOT_FOUND`, before running a test. This is
//! the only file in the suite the constraint actually applies to.

use flashrail_core::action::Capability;
use flashrail_core::actions::builtins;
use flashrail_core::object::ObjectKind;

/// Every mode `scripts/build-extension.mjs` or a scan can put in the index.
const INDEX_MODES: &[&str] = &[
    "app",
    "exe",
    "file",
    "folder",
    "view",
    "no-view",
    "setting",
    "flashrail-setting",
    "builtin",
    "snippet",
    "quicklink",
    "quicklink-arg",
    // Both of them, because whether a script stops to ask for an argument is a
    // fact about its header and not about what can be done to it. The one that
    // asks was the one nothing but the window could run.
    "script",
    "script-arg",
    "answer",
];

#[test]
fn everything_the_index_can_hold_still_has_something_bound_to_enter() {
    // The regression guard for the whole rewrite. Before this, pressing
    // Enter walked a chain of eleven string comparisons; now it is a
    // lookup, and the way a lookup fails is silently, on one kind, for
    // whoever happens to press Enter on it.
    let registry = builtins();

    for mode in INDEX_MODES {
        let kind = ObjectKind::from_mode(mode).expect("a known mode");
        assert!(
            registry.primary(kind).is_some(),
            "{mode} maps to {kind:?}, and nothing is bound to Enter for it"
        );
    }
}

/// A script is reachable by name, which is what a key and the model need.
///
/// A binding names an action id and resolves the thing from the index; the
/// model names an action id and a target. Neither has a window. So an action
/// under a stable id that accepts the kind is the whole of what both of them
/// require, and this is the half of that a test can hold: `ActionCtx` carries
/// a concrete `AppHandle`, so no action body can be run from here.
/// The two ids a binding can carry that are not actions belong to nothing.
///
/// `bindings::fire` reads both before it asks the registry anything, so an
/// action registered under either name would be permanently unreachable from a
/// key while looking perfectly ordinary in the panel, in Settings and to the
/// model. `PANEL` is the newer and the likelier: "flashrail.actions" is exactly what
/// somebody would call an action that listed actions.
///
/// Here rather than beside them in `bindings.rs` because reaching
/// `builtins()` from the library's own test binary retains the dialog plugin
/// and kills the whole run. See the header of this file.
#[test]
fn neither_sentinel_is_the_id_of_a_real_action() {
    let ids = builtins().ids();

    for sentinel in [flashrail_core::bindings::PANEL, flashrail_core::bindings::PRIMARY] {
        assert!(
            !ids.iter().any(|id| id == sentinel),
            "{sentinel} is a registered action, so no key can ever run it",
        );
    }
}

#[test]
fn running_a_script_is_reachable_by_its_id() {
    let registry = builtins();

    let found = registry
        .get("flashrail.script.run")
        .expect("a key and the model both bind by this id");

    assert!(found.accepts(ObjectKind::Script));
    assert!(
        found.is_primary(ObjectKind::Script),
        "Enter does not run it"
    );
    assert_eq!(
        found.capabilities(),
        &[Capability::ShellExecution],
        "the model's approval card is raised off this",
    );
}

#[test]
fn no_kind_has_two_actions_claiming_enter() {
    // `primary` returns the first match, so a second claimant does not
    // error, it just never runs. Which of the two you get would then
    // depend on registration order, which is not where that decision
    // should live.
    let registry = builtins();

    for kind in ObjectKind::ALL {
        let claimants: Vec<_> = registry
            .for_kind(*kind)
            .into_iter()
            .filter(|a| a.is_primary(*kind))
            .map(|a| a.id().to_string())
            .collect();

        assert!(
            claimants.len() <= 1,
            "{kind:?} has {} actions claiming Enter: {claimants:?}",
            claimants.len()
        );
    }
}

#[test]
fn the_primary_action_is_offered_first() {
    // The panel draws them in this order and Enter runs the first. If the
    // sort ever stops lifting the primary, the two disagree and the panel
    // quietly recommends the wrong thing.
    let registry = builtins();

    for kind in ObjectKind::ALL {
        let offered = registry.for_kind(*kind);
        let Some(first) = offered.first() else {
            continue;
        };
        let Some(primary) = registry.primary(*kind) else {
            continue;
        };
        assert_eq!(
            first.id(),
            primary.id(),
            "{kind:?} offers {} first but Enter runs {}",
            first.id(),
            primary.id()
        );
    }
}

#[test]
fn action_ids_are_unique() {
    // They are what a shortcut, a stored preference or a workflow step
    // refers to. Two actions sharing one means `get` returns whichever
    // was registered first, for ever.
    let registry = builtins();
    let mut ids = registry.ids();
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count, "two actions share an id");
}

/// Every action names a mark the window has a drawing for.
///
/// The panel draws Flashrail's own actions and an extension's through the same
/// component, so an action names a Raycast icon name and `mark_for` resolves
/// it. A name outside that vocabulary is not a build failure, because the
/// type is only `&'static str`: it resolves to nothing and the row falls back
/// to the lettered tile, which reads as a drawing nobody got round to rather
/// than as a typo.
///
/// Read through `ids` and `get` rather than `for_kind`, so an action that
/// accepts no kind yet is still checked. It will accept one eventually, and
/// the spelling mistake would be waiting.
#[test]
fn every_action_names_a_mark_the_window_can_draw() {
    let registry = builtins();
    let mut checked = 0;

    for id in registry.ids() {
        let action = registry
            .get(&id)
            .unwrap_or_else(|| panic!("{id} is listed and cannot be fetched"));
        checked += 1;
        assert!(
            flashrail_core::exthost::icons::mark_for(action.icon()).is_some(),
            "{} asks for the icon {:?}, which is not a Raycast icon name, so \
             its row draws a lettered tile",
            action.id(),
            action.icon()
        );
    }

    assert!(
        checked > 50,
        "only {checked} actions were read, so this is counting rather than \
         checking"
    );
}

#[test]
fn every_action_declares_what_it_touches() {
    // An empty capability list would be a lie for all of these, and the
    // permission model that is coming reads exactly this.
    let registry = builtins();
    for kind in ObjectKind::ALL {
        for action in registry.for_kind(*kind) {
            assert!(
                !action.capabilities().is_empty(),
                "{} declares no capabilities",
                action.id()
            );
        }
    }
}

#[test]
fn a_result_that_only_exists_on_screen_offers_nothing_that_outlives_it() {
    // An answer has no path, no folder and no name worth keeping: it is a
    // number that stops existing when the query changes. Offering "Copy
    // Name" on it would copy the number twice under two labels.
    let registry = builtins();
    let offered: Vec<_> = registry
        .for_kind(ObjectKind::Answer)
        .into_iter()
        .map(|a| a.id().to_string())
        .collect();

    assert_eq!(offered, vec!["flashrail.copyAnswer"]);
}

#[test]
fn things_on_disk_can_have_their_path_copied_and_folder_opened() {
    // The point of `accepts` taking a kind rather than each action being
    // bolted to one: three kinds, one implementation.
    let registry = builtins();

    for kind in [
        ObjectKind::Application,
        ObjectKind::File,
        ObjectKind::Folder,
    ] {
        let offered: Vec<_> = registry
            .for_kind(kind)
            .into_iter()
            .map(|a| a.id().to_string())
            .collect();

        assert!(
            offered.iter().any(|found| found == "flashrail.copyPath"),
            "{kind:?} lost Copy Path"
        );
        assert!(
            offered.iter().any(|found| found == "flashrail.revealInFolder"),
            "{kind:?} lost Show in Folder"
        );
    }
}

#[test]
fn the_action_panel_has_something_to_show_for_every_result() {
    // Exactly what `actions_for` does for the window: mode to kind to a drawn
    // list. The panel used to be two entries written by hand in the frontend,
    // so this is the contract that replaced them.
    let registry = builtins();

    for mode in INDEX_MODES {
        let kind = ObjectKind::from_mode(mode).expect("a known mode");
        let drawn = registry.describe(kind, &Default::default());

        assert!(
            !drawn.is_empty(),
            "{mode} draws an empty action panel, which reads as the key being dead"
        );

        let primary: Vec<_> = drawn
            .iter()
            .filter(|a| a.primary)
            .map(|a| a.id.clone())
            .collect();
        assert_eq!(
            primary.len(),
            1,
            "{mode} should have exactly one action on Enter, has {primary:?}"
        );

        assert!(
            drawn[0].primary,
            "{mode} draws {} first but Enter runs {}",
            drawn[0].id, primary[0]
        );
    }
}

/// Kinds that never come from a scan: the window hands these over directly.
const LOOSE_KINDS: &[(&str, ObjectKind)] = &[
    ("clipboard", ObjectKind::ClipboardEntry),
    ("text", ObjectKind::Text),
];

#[test]
fn text_and_clipboard_rows_are_the_same_thing_to_a_transform() {
    // The reason transforms dispatch on a kind rather than on where the text
    // came from: a clipboard row and a selection are both just text, and
    // writing the operation twice is how the two versions drift apart.
    let registry = builtins();

    for (mode, kind) in LOOSE_KINDS {
        assert_eq!(
            ObjectKind::from_mode(mode),
            Some(*kind),
            "{mode} does not reach the window as a kind"
        );

        let offered: Vec<_> = registry
            .for_kind(*kind)
            .into_iter()
            .map(|a| a.id().to_string())
            .collect();

        for wanted in [
            "flashrail.text.upper",
            "flashrail.text.lower",
            "flashrail.text.base64Decode",
            "flashrail.text.jsonPretty",
        ] {
            assert!(
                offered.iter().any(|found| found == wanted),
                "{mode} is missing {wanted}: {offered:?}"
            );
        }
    }
}

#[test]
fn loose_text_has_exactly_one_action_on_enter() {
    // The same invariant the index kinds get. These reach the registry by a
    // different route and are just as capable of ending up with none or two.
    let registry = builtins();

    for (mode, kind) in LOOSE_KINDS {
        let claimants: Vec<_> = registry
            .for_kind(*kind)
            .into_iter()
            .filter(|a| a.is_primary(*kind))
            .map(|a| a.id().to_string())
            .collect();

        assert_eq!(
            claimants,
            vec!["flashrail.clipboard.copy"],
            "{mode} claimants wrong"
        );
        assert!(
            registry.describe(*kind, &Default::default())[0].primary,
            "{mode} draws a non-primary first"
        );
    }
}

#[test]
fn a_transform_is_never_offered_on_something_that_is_not_text() {
    // "Base64 Decode" on an installed application is nonsense, and an action
    // panel full of nonsense is how people stop opening the action panel.
    let registry = builtins();

    for kind in [
        ObjectKind::Application,
        ObjectKind::File,
        ObjectKind::ExtensionCommand,
        ObjectKind::Builtin,
    ] {
        let offered: Vec<_> = registry
            .for_kind(kind)
            .into_iter()
            .map(|a| a.id().to_string())
            .collect();
        assert!(
            !offered.iter().any(|id| id.starts_with("flashrail.text.")),
            "{kind:?} was offered a text transform: {offered:?}"
        );
    }
}

// ------------------------------------------------------------ file actions

#[test]
fn a_file_can_be_acted_on_and_not_only_opened() {
    // Files became findable before they became usable. A search result you can
    // only open is a worse file manager than the one already on the machine.
    let registry = flashrail_core::actions::builtins();

    for kind in [ObjectKind::File, ObjectKind::Folder] {
        let offered: Vec<String> = registry
            .for_kind(kind)
            .iter()
            .map(|a| a.id().to_string())
            .collect();

        for wanted in ["flashrail.copyPath", "flashrail.file.terminal", "flashrail.file.recycle"] {
            assert!(
                offered.iter().any(|found| found == wanted),
                "{kind:?} cannot {wanted}: {offered:?}"
            );
        }
    }
}

/**
Renaming and moving are reachable by name, like everything else.

**The point of `P1-09`, and the thing that was not true.** Both did their work
inside a Tauri command the window called, and the registry entries were stubs
that refused, so the two were the only actions on a file that nothing but the
page could run: `registry.get` found them and running one could only ever
answer with the sentence saying it had not been told enough.

That `get` answers is the whole of reachability. It is the one call a bound
key, `run_action` and the model's tool all make, and none of them can reach
anything it does not answer for.
*/
#[test]
fn renaming_and_moving_are_reachable_by_name_and_not_only_by_the_page() {
    let registry = builtins();

    for id in ["flashrail.file.rename", "flashrail.file.move"] {
        let found = registry
            .get(id)
            .unwrap_or_else(|| panic!("{id} is not in the registry, so nothing can reach it"));

        for kind in [ObjectKind::File, ObjectKind::Folder] {
            assert!(found.accepts(kind), "{id} refuses a {kind:?}");
        }

        assert!(
            found.capabilities().contains(&Capability::FileWrite),
            "{id} changes a file and does not say so"
        );

        // Neither claims Enter. Enter on a file opens it, and a panel whose
        // default moved the thing somewhere else would be a trap.
        assert!(
            !found.is_primary(ObjectKind::File),
            "{id} claims Enter on a file"
        );
    }

    // And both are drawn, so the panel offers what the ids promise.
    for kind in [ObjectKind::File, ObjectKind::Folder] {
        let drawn: Vec<String> = registry
            .describe(kind, &Default::default())
            .into_iter()
            .map(|a| a.id)
            .collect();

        for id in ["flashrail.file.rename", "flashrail.file.move"] {
            assert!(
                drawn.iter().any(|drawn| drawn == id),
                "{kind:?} is not offered {id}: {drawn:?}"
            );
        }
    }
}

/// Moving comes back with a way to put it back, and renaming does not.
///
/// The asymmetry is deliberate and worth stating. A move reverses exactly and
/// its token is two paths, so undoing a move of ten gigabytes costs what
/// undoing a move of a text file costs. A rename back is a second rename, and
/// nothing can promise the old name is still free by the time somebody asks.
/// Offering an undo that quietly does nothing is worse than offering none.
#[test]
fn moving_declares_what_it_reads_as_well_as_what_it_writes() {
    let registry = builtins();

    let moving = registry
        .get("flashrail.file.move")
        .expect("moving is registered");

    assert!(
        moving.capabilities().contains(&Capability::FileRead),
        "moving between two drives copies before it removes, and does not say it reads"
    );

    let renaming = registry
        .get("flashrail.file.rename")
        .expect("renaming is registered");

    assert!(
        !renaming.capabilities().contains(&Capability::FileRead),
        "renaming reads nothing; a capability nobody needs is one somebody grants"
    );
}

#[test]
fn nothing_that_is_not_a_file_is_offered_a_file_action() {
    // `accepts` is the whole guard. An action listed against a clipboard row
    // or a calculator answer would be offered on a row whose target is not a
    // path at all, and recycling one of those is not a small mistake.
    let registry = flashrail_core::actions::builtins();

    for kind in [
        ObjectKind::Answer,
        ObjectKind::ClipboardEntry,
        ObjectKind::Snippet,
        ObjectKind::Quicklink,
        ObjectKind::SystemSetting,
    ] {
        let offered: Vec<String> = registry
            .for_kind(kind)
            .iter()
            .map(|a| a.id().to_string())
            .collect();

        assert!(
            !offered.iter().any(|found| found == "flashrail.file.recycle"),
            "{kind:?} was offered recycling: {offered:?}"
        );
        assert!(
            !offered.iter().any(|found| found == "flashrail.file.terminal"),
            "{kind:?} was offered a terminal: {offered:?}"
        );
    }
}

#[test]
fn the_destructive_action_asks_for_the_right_permission() {
    // The capability is what a permission screen will read, and one declared
    // wrongly is a thing somebody grants without knowing what they granted.
    let registry = flashrail_core::actions::builtins();

    let recycle = registry
        .get("flashrail.file.recycle")
        .expect("recycling is registered");
    assert!(
        recycle.capabilities().contains(&Capability::FileWrite),
        "recycling does not declare that it writes to the filesystem"
    );

    let terminal = registry
        .get("flashrail.file.terminal")
        .expect("terminal is registered");
    assert!(
        terminal.capabilities().contains(&Capability::ProcessLaunch),
        "opening a terminal does not declare that it starts a program"
    );
}

#[test]
fn only_the_recoverable_kind_of_deletion_is_offered() {
    // Deleting outright is what a file manager is for. A launcher offering it
    // behind a fuzzy search and one keypress is how somebody loses work they
    // cannot get back, so the only deletion here is the one the system already
    // knows how to undo.
    let registry = flashrail_core::actions::builtins();

    for action in registry.for_kind(ObjectKind::File) {
        let title = action.title().to_lowercase();

        if title.contains("delete") || title.contains("remove") {
            assert!(
                title.contains("recycle") || title.contains("bin"),
                "{} deletes without saying it is recoverable",
                action.id()
            );
        }
    }
}

// ------------------------------------------ what the file actions really do

#[test]
fn a_terminal_opens_in_the_folder_and_not_inside_the_file() {
    use flashrail_core::actions::folder_of;

    let scratch = tempfile::tempdir().expect("a temp directory");
    let dir = scratch.path();
    let file = dir.join("README.md");
    std::fs::write(&file, "x").unwrap();

    // Nobody means "open a terminal inside README.md".
    assert_eq!(
        folder_of(&file.to_string_lossy()).unwrap(),
        dir.to_string_lossy()
    );

    // A folder is already where it should open.
    assert_eq!(
        folder_of(&dir.to_string_lossy()).unwrap(),
        dir.to_string_lossy()
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn something_with_nowhere_to_open_is_refused_rather_than_guessed_at() {
    use flashrail_core::actions::folder_of;

    assert!(folder_of("").is_err());
}

#[test]
fn what_happened_is_reported_by_name_and_not_by_path() {
    use flashrail_core::actions::name_of;

    assert_eq!(name_of(r"C:\work\notes.md"), "notes.md");
    assert_eq!(name_of("notes.md"), "notes.md");
    // Nothing to shorten is still worth saying.
    assert_eq!(name_of(r"C:\"), r"C:\");
}

#[cfg(windows)]
#[test]
fn recycling_takes_a_file_away_and_the_bin_still_has_it() {
    // The whole claim of the action: it is the recoverable kind of deletion.
    // Tested against a real file, because a mock would only prove the mock.
    use flashrail_core::actions::recycle;

    /*
     * A directory of its own, and it has to be.
     *
     * These recycle a file and then assert it is gone. Named after the test
     * instead, two `cargo test` runs on one machine take turns writing and
     * recycling the same file, and whichever loses recycles something that has
     * already gone. `TempDir` names itself and removes itself on drop.
     */
    let dir = tempfile::tempdir().expect("a temp directory");
    let file = dir.path().join("throwaway.txt");
    std::fs::write(&file, "not wanted").unwrap();
    assert!(file.exists());

    recycle(&file).expect("recycled");

    assert!(!file.exists(), "the file is still where it was");
}

#[cfg(windows)]
#[test]
fn recycling_a_folder_takes_what_is_inside_it_too() {
    use flashrail_core::actions::recycle;

    let dir = tempfile::tempdir().expect("a temp directory");
    let inside = dir.path().join("inside");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::write(inside.join("a.txt"), "x").unwrap();

    recycle(&inside).expect("recycled");

    assert!(!inside.exists());
}

#[cfg(windows)]
#[test]
fn recycling_something_that_is_not_there_says_so_rather_than_claiming_success() {
    // Reporting a deletion that did not happen is the one outcome worse than
    // failing, because nobody goes looking for the file afterwards.
    use flashrail_core::actions::recycle;

    // Inside a fresh directory, so "not there" is a fact rather than the
    // result of a delete that may not have worked. A shared name would also
    // let another run of this create the file between the delete and the call.
    let dir = tempfile::tempdir().expect("a temp directory");
    let missing = dir.path().join("no-such-file-at-all.txt");

    assert!(recycle(&missing).is_err());
}

// -------------------------------------------------- Windows' own switches

#[test]
fn a_system_switch_is_not_run_by_the_action_that_runs_flashrail_itself() {
    // The two ask for different things. Opening settings touches Flashrail;
    // changing the volume touches the machine, and a permission screen should
    // be able to tell somebody which they are agreeing to.
    let registry = builtins();

    let offered: Vec<String> = registry
        .for_kind(ObjectKind::SystemControl)
        .iter()
        .map(|a| a.id().to_string())
        .collect();

    assert!(
        offered.iter().any(|found| found == "flashrail.system.run"),
        "{offered:?}"
    );
    assert!(
        !offered.iter().any(|found| found == "flashrail.runBuiltin"),
        "Flashrail's own runner accepts a Windows switch: {offered:?}"
    );
}

#[test]
fn changing_the_machine_asks_for_more_than_drawing_a_window() {
    // Somebody granting a launcher permission to draw its own window has not
    // thereby granted it permission to mute their speakers.
    let registry = builtins();

    let system = registry.get("flashrail.system.run").expect("registered");
    assert!(system.capabilities().contains(&Capability::SystemControl));
    assert!(
        !system.capabilities().contains(&Capability::Ui),
        "a machine-wide change is declared as if it only touched Flashrail's window"
    );
}

#[test]
fn nothing_else_is_offered_a_system_switch_action() {
    let registry = builtins();

    for kind in [
        ObjectKind::Builtin,
        ObjectKind::Setting,
        ObjectKind::SystemSetting,
        ObjectKind::File,
        ObjectKind::Answer,
    ] {
        let offered: Vec<String> = registry
            .for_kind(kind)
            .iter()
            .map(|a| a.id().to_string())
            .collect();

        assert!(
            !offered.iter().any(|found| found == "flashrail.system.run"),
            "{kind:?} was offered it: {offered:?}"
        );
    }
}

/// A name that begins another's is listed above it.
///
/// The panel filters by substring, so everything a short title matches, a
/// longer one starting with the same words matches too. That is harmless when
/// the short one is listed first, which is what typing it is trying to reach.
/// It is not harmless the other way round: the longer one is then selected and
/// Enter runs it.
///
/// This is not a tidiness rule. "Move To" was a prefix of "Move to Recycle
/// Bin" **and listed below it**, so typing "move to" selected the action that
/// removes the file. It was found by a test doing exactly that to a file it had
/// made, which is the only reason it was found at all.
///
/// "Open" begins "Open Terminal Here" and is fine, because "Open" is what
/// Enter does and sorts first.
#[test]
fn a_name_that_begins_another_is_listed_above_it() {
    let registry = builtins();

    for kind in ObjectKind::ALL {
        let offered = registry.for_kind(*kind);

        for (at, one) in offered.iter().enumerate() {
            let short = one.title().to_lowercase();

            for (also, other) in offered.iter().enumerate() {
                if at == also {
                    continue;
                }

                if !other.title().to_lowercase().starts_with(&short) {
                    continue;
                }

                assert!(
                    at < also,
                    "{:?}: typing {:?} selects {:?}, which is listed above it",
                    kind,
                    one.title(),
                    other.title(),
                );
            }
        }
    }
}

/// The one action that removes something is offered last.
///
/// The panel is drawn in registration order after the primary, and a file has
/// a dozen actions. The one that takes the file away should not sit among the
/// ones that copy its path, where a mistyped filter reaches it first.
#[test]
fn the_recycle_bin_is_the_last_thing_offered_for_a_file() {
    let registry = builtins();
    let offered = registry.for_kind(ObjectKind::File);

    let last = offered.last().expect("a file has actions");
    assert_eq!(
        last.id(),
        "flashrail.file.recycle",
        "offered: {:?}",
        offered.iter().map(|a| a.title()).collect::<Vec<_>>()
    );
}

/// A program's own volume is a kind of thing with a full set of actions.
///
/// Enter mutes and unmutes, which is what a mixer gets opened for, and the
/// rest sit in the panel. A kind with one action and four things somebody
/// wants to do would push the other four into the window, where they would be
/// a second implementation of the same thing.
mod a_program_has_more_than_one_volume_action {
    use super::*;

    #[test]
    fn muting_is_what_enter_does() {
        let registry = builtins();
        let primary = registry
            .primary(ObjectKind::AudioSession)
            .expect("something on Enter");

        assert_eq!(primary.id(), "flashrail.audio.session.mute");
    }

    #[test]
    fn the_panel_offers_a_way_to_move_the_slider() {
        let registry = builtins();
        let offered: Vec<String> = registry
            .for_kind(ObjectKind::AudioSession)
            .into_iter()
            .map(|action| action.id().to_string())
            .collect();

        for wanted in [
            "flashrail.audio.session.louder",
            "flashrail.audio.session.quieter",
            "flashrail.audio.session.half",
            "flashrail.audio.session.full",
        ] {
            assert!(
                offered.iter().any(|found| found == wanted),
                "{wanted} is not offered: {offered:?}"
            );
        }
    }

    /// Changing how loud one program is changes the machine, not Flashrail.
    ///
    /// Only the volume actions. "Copy Name" is offered here too and should be:
    /// it is offered on everything that has a name, and copying one touches
    /// the clipboard rather than the machine.
    #[test]
    fn every_volume_action_says_it_touches_the_system() {
        let registry = builtins();

        let ours = registry
            .for_kind(ObjectKind::AudioSession)
            .into_iter()
            .filter(|action| action.id().starts_with("flashrail.audio.session."));

        let mut checked = 0;
        for action in ours {
            assert!(
                action.capabilities().contains(&Capability::SystemControl),
                "{} does not declare that it changes the machine",
                action.id(),
            );
            checked += 1;
        }

        assert_eq!(checked, 5, "a volume action was added or lost");
    }

    /// A volume action on a file or a window would be nonsense.
    #[test]
    fn nothing_else_is_offered_one() {
        let registry = builtins();

        for kind in ObjectKind::ALL {
            if *kind == ObjectKind::AudioSession {
                continue;
            }

            for action in registry.for_kind(*kind) {
                assert!(
                    !action.id().starts_with("flashrail.audio.session."),
                    "{:?} is offered {}",
                    kind,
                    action.id(),
                );
            }
        }
    }
}

/// Reading aloud is reachable without anybody having written frontend code.
///
/// The claim the action registry exists to make is that an action written in
/// Rust turns up wherever its kind is offered, with no second list to update.
/// That is worth asserting rather than repeating: the settings panel asks for
/// `text` actions to offer as bindable keys, and the clipboard view asks for
/// `clipboard` ones to draw in its panel, so an action accepting both is
/// reachable in two places the moment it is registered.
///
/// Both spellings are checked through `ObjectKind::from_mode`, because that is
/// the translation the window actually goes through: it sends the mode string,
/// not the kind.
#[test]
fn reading_aloud_reaches_both_places_that_ask_for_text_actions() {
    let registry = flashrail_core::actions::builtins();

    for mode in ["text", "clipboard"] {
        let kind = flashrail_core::object::ObjectKind::from_mode(mode)
            .unwrap_or_else(|| panic!("{mode} is a mode the window sends"));

        let offered: Vec<String> = registry
            .describe(kind, &Default::default())
            .into_iter()
            .map(|a| a.id)
            .collect();

        assert!(
            offered.iter().any(|id| id == "flashrail.text.readAloud"),
            "nothing offers Read Aloud for {mode}, so no key can be bound to it: {offered:?}"
        );
        assert!(
            offered.iter().any(|id| id == "flashrail.text.stopReading"),
            "Stop Reading is unreachable for {mode}, which leaves no way to stop it: {offered:?}"
        );
    }
}

/// Every action id is namespaced, because a binding stores the id forever.
///
/// A binding written to preferences names the action by id, so an id is a
/// stored format rather than an internal label: renaming one silently breaks
/// whatever key somebody bound to it. The prefix is what keeps them from
/// colliding with an extension's own ids once extensions can register actions.
///
/// Written after two arrived without it. Thirty-nine of forty-one followed a
/// convention nothing was enforcing, which is exactly how long that lasts.
#[test]
fn every_action_id_is_namespaced() {
    let stray: Vec<String> = flashrail_core::actions::builtins()
        .ids()
        .into_iter()
        .filter(|id| !id.starts_with("flashrail."))
        .collect();

    assert!(stray.is_empty(), "these ids are not namespaced: {stray:?}");
}

/// Every built-in the extension host performs on an extension's behalf names
/// what it reaches.
///
/// These bypass the API layer by design: `Action.CopyToClipboard` and friends
/// carry no callback, so the launcher does the work. For a while that meant
/// they bypassed the permission layer too, and an extension refused the
/// clipboard could render one and have Flashrail copy for it. `Action.Paste` was
/// the sharp end: it injects keystrokes into whatever window is in front.
#[test]
fn every_extension_builtin_declares_what_it_reaches() {
    use flashrail_core::commands::launch::builtin_needs;

    for tag in [
        "Action.CopyToClipboard",
        "Action.OpenInBrowser",
        "Action.Open",
        "Action.Paste",
    ] {
        assert!(
            !builtin_needs(tag).is_empty(),
            "{tag} is performed for an extension and asks for no permission, \
             so it is a way round the gate"
        );
    }

    assert!(
        builtin_needs("Action.SomethingNobodyImplemented").is_empty(),
        "an unknown tag must not inherit anybody's permissions"
    );
}

/// Every kind can say what it is, and no two say the same thing.
///
/// The model is told what it is looking at rather than shown a `mode` string.
/// That description used to be a match on the mode with `_ => "result"`, and
/// nine kinds fell into it: a script, an emoji, a program's volume, a running
/// process, a saved arrangement, a web search and a remembered page were all
/// "result". A model cannot ask about what it cannot name.
#[test]
fn every_kind_describes_itself_distinctly() {
    use flashrail_core::object::ObjectKind;

    let mut said: Vec<&str> = ObjectKind::ALL.iter().map(|kind| kind.plainly()).collect();

    for word in &said {
        assert!(!word.is_empty(), "a kind describes itself as nothing");
        assert_ne!(
            *word, "result",
            "a kind still describes itself the way the catch-all used to"
        );
    }

    let total = said.len();
    said.sort_unstable();
    said.dedup();

    assert_eq!(
        said.len(),
        total,
        "two kinds describe themselves identically, so the model cannot tell \
         them apart: {said:?}"
    );
}

/// The safe half of the pair is what Enter runs, and the other one is below it.
///
/// `WM_CLOSE` lets a program put up "save changes?" and write out what it has.
/// `TerminateProcess` does not, and somebody who meant to close a document and
/// lost an afternoon's work will not be consoled by either of them being one
/// key away. So this is checked as an ordering rather than trusted to the
/// order the two are written in: the panel draws what `describe` returns, Enter
/// runs what `primary` answers, and both have to agree that it is the one that
/// asks.
#[test]
fn quit_is_what_enter_does_to_a_process_and_force_quit_is_never() {
    let registry = builtins();

    let primary = registry
        .primary(ObjectKind::Process)
        .expect("a process row has something bound to Enter");

    assert_eq!(
        primary.id(),
        "flashrail.process.quit",
        "Enter on a process row runs {} rather than the one that asks",
        primary.id()
    );

    let drawn = registry.describe(ObjectKind::Process, &Default::default());

    let quit = drawn
        .iter()
        .position(|action| action.id == "flashrail.process.quit")
        .expect("Quit is offered on a process");
    let force = drawn
        .iter()
        .position(|action| action.id == "flashrail.process.forceQuit")
        .expect("Force Quit is offered on a process");

    assert_eq!(quit, 0, "the panel does not open on Quit: {drawn:?}");
    assert!(
        quit < force,
        "Force Quit is drawn above Quit, so the entry that destroys unsaved \
         work is the one under the cursor"
    );
    assert!(
        !drawn[force].primary,
        "Force Quit claims Enter, which is the one key nobody thinks about \
         before pressing"
    );
}

/// Enter on the media row stops the noise, and Next is behind it.
///
/// Both halves matter. Enter is the key somebody presses without looking, and
/// on a row that appeared because they typed "pause" the thing they meant by
/// it is pausing. Skipping a track from the same key would be the launcher
/// answering a question nobody asked, and it is not undoable: the track that
/// was playing does not come back by pressing it again.
#[test]
fn enter_on_what_is_playing_pauses_it_and_never_skips_it() {
    let registry = builtins();

    let primary = registry
        .primary(ObjectKind::NowPlaying)
        .expect("the media row has something bound to Enter");

    assert_eq!(
        primary.id(),
        "flashrail.media.playPause",
        "Enter on the media row runs {} rather than play or pause",
        primary.id()
    );

    let drawn = registry.describe(ObjectKind::NowPlaying, &Default::default());

    let offered: Vec<String> = drawn.iter().map(|action| action.id.clone()).collect();

    let play = offered
        .iter()
        .position(|id| *id == "flashrail.media.playPause")
        .expect("Play or Pause is offered on the media row");
    let next = offered
        .iter()
        .position(|id| *id == "flashrail.media.next")
        .expect("Next Track is offered on the media row");

    assert_eq!(
        play, 0,
        "the panel does not open on Play or Pause: {offered:?}"
    );
    assert_eq!(
        next, 1,
        "something unrelated is drawn between the pair: {offered:?}"
    );
    assert!(
        !drawn[next].primary,
        "Next Track claims Enter as well, and the panel's first entry decides \
         which of the two actually runs"
    );
}

/// The two media actions reach what is playing and nothing else.
///
/// Neither takes a target: both act on whatever Windows says the current
/// session is. So a kind that reached one of them would be a row somebody
/// selected for an unrelated reason, with Enter or a panel entry pausing their
/// music.
#[test]
fn nothing_but_what_is_playing_can_be_played_or_skipped() {
    let registry = builtins();

    for id in ["flashrail.media.playPause", "flashrail.media.next"] {
        let action = registry.get(id).expect("the action is registered");

        for kind in ObjectKind::ALL {
            if *kind == ObjectKind::NowPlaying {
                assert!(action.accepts(*kind), "{id} refuses the row it is for");
                continue;
            }

            assert!(
                !action.accepts(*kind),
                "{id} accepts {kind:?}, so selecting one offers to change what \
                 is playing"
            );
        }
    }
}

/// Ending a program is offered on a process and on nothing else.
///
/// Both actions parse their target as a process id, so a kind that reached
/// them would be handing a path or a panel name to something that ends
/// whatever number it managed to read out of it.
#[test]
fn nothing_but_a_running_process_can_be_ended() {
    let registry = builtins();

    for kind in ObjectKind::ALL {
        if *kind == ObjectKind::Process {
            continue;
        }

        let offered: Vec<_> = registry
            .for_kind(*kind)
            .into_iter()
            .map(|action| action.id().to_string())
            .filter(|id| id.starts_with("flashrail.process."))
            .collect();

        assert!(
            offered.is_empty(),
            "{kind:?} is offered {offered:?}, which parse a process id out of \
             whatever the row happens to carry"
        );
    }
}

/// Uninstalling is offered on an application, is not what Enter does, and is
/// last.
///
/// The panel is drawn in registration order after the primary is lifted, and
/// the entry that removes a program should not sit above the ones that open it
/// or copy its path. Somebody arrowing down a panel quickly should reach every
/// harmless thing before they reach this.
#[test]
fn uninstalling_is_offered_on_an_application_and_is_the_last_thing_offered() {
    let registry = builtins();

    let drawn = registry.describe(ObjectKind::Application, &Default::default());

    let at = drawn
        .iter()
        .position(|action| action.id == "flashrail.app.uninstall")
        .expect("an application can be uninstalled");

    assert!(
        !drawn[at].primary,
        "Enter on an application runs its uninstaller rather than opening it"
    );
    assert_eq!(
        at,
        drawn.len() - 1,
        "Uninstall is drawn at {at} of {}, above something harmless: {drawn:?}",
        drawn.len()
    );

    // Nothing else gets it. A file, a folder and a setting are not programs
    // with an entry in the Uninstall hives, and offering it there would be
    // offering an action that can only fail.
    for kind in ObjectKind::ALL {
        if *kind == ObjectKind::Application {
            continue;
        }

        assert!(
            registry
                .for_kind(*kind)
                .into_iter()
                .all(|action| action.id() != "flashrail.app.uninstall"),
            "{kind:?} is offered an uninstaller"
        );
    }
}

// ------------------------------------------------------- the keys they run on

/// Every action that ships with a key, and the key it ships with.
///
/// Written out rather than read off the registry, which would assert nothing:
/// a typo in a declared chord leaves the action with no key at all, and a test
/// that asked the registry what it declared would agree with the typo.
const DECLARED: &[(&str, &str)] = &[
    ("flashrail.copyPath", "Ctrl+Shift+C"),
    ("flashrail.copyName", "Ctrl+Shift+N"),
    ("flashrail.revealInFolder", "Ctrl+Shift+E"),
    ("flashrail.file.terminal", "Ctrl+Shift+T"),
    ("flashrail.copyUrl", "Ctrl+Shift+C"),
    ("flashrail.text.readAloud", "Ctrl+Shift+S"),
    // D217 b: Close Tab with its own chord, Raycast's Close Window's.
    ("flashrail.browser.tab.close", "Ctrl+Shift+W"),
    // D235 d: a fallback web search's address, on Copy Address's key.
    ("flashrail.copySearchUrl", "Ctrl+Shift+C"),
];

#[test]
fn every_declared_shortcut_is_the_chord_it_names() {
    let registry = builtins();
    let all = registry.all();

    for (id, chord) in DECLARED {
        let (_, _, shortcut) = all
            .iter()
            .find(|(found, _, _)| found == id)
            .unwrap_or_else(|| panic!("{id} is not a registered action"));

        let shortcut = shortcut
            .as_ref()
            .unwrap_or_else(|| panic!("{id} declares no key, so its accelerator did not parse"));

        assert_eq!(&shortcut.chord(), chord, "{id}");
    }

    // And nothing else has one. A default key is a decision, so an action
    // acquiring one has to arrive here rather than only in a diff.
    let carrying: Vec<String> = all
        .iter()
        .filter(|(_, _, shortcut)| shortcut.is_some())
        .map(|(id, _, _)| id.clone())
        .collect();

    assert_eq!(carrying.len(), DECLARED.len(), "{carrying:?}");
}

#[test]
fn nothing_destructive_ships_with_a_key() {
    // A key that recycles a file, quits a program or uninstalls one, given
    // rather than chosen, is worse than no key. Everything here can still be
    // bound by hand in Settings; none of it happens by default.
    //
    // One was chosen, and is named: Close Tab's Ctrl+Shift+W (D217 b, Brandon's
    // "Add Close Tab", in Raycast's way), drawn in the danger ink and never on
    // Enter, which the browser itself carries out as a click on its close button.
    const CHOSEN: &[&str] = &["flashrail.browser.tab.close"];
    let registry = builtins();

    for (id, _, shortcut) in registry.all() {
        if shortcut.is_none() || CHOSEN.contains(&id.as_str()) {
            continue;
        }

        for word in ["delete", "recycle", "quit", "uninstall", "forget", "close"] {
            assert!(
                !id.to_ascii_lowercase().contains(word),
                "{id} ships with a key and sounds like it destroys something"
            );
        }
    }
}

#[test]
fn no_two_actions_on_one_list_want_the_same_key() {
    // Two actions on one panel sharing a chord means the second never fires
    // and nothing on screen says which. The panel matcher takes the first, so
    // this is the check that stops one shipping.
    let registry = builtins();

    for kind in ObjectKind::ALL {
        let shown: Vec<(String, String, Option<flashrail_core::action_keys::Shortcut>)> = registry
            .describe(*kind, &Default::default())
            .into_iter()
            .map(|a| (a.id.to_string(), a.title.to_string(), a.shortcut))
            .collect();

        let clashes = flashrail_core::action_keys::conflicts(&shown);
        assert!(clashes.is_empty(), "{kind:?}: {clashes:?}");
    }
}

#[test]
fn no_default_key_is_one_the_launcher_already_uses_to_move() {
    // The action matcher is asked before the chord map, so an action claiming
    // Ctrl+J would take Next away from anybody using vim bindings, silently.
    let registry = builtins();

    for preset in flashrail_core::navigation::Preset::ALL {
        let navigation = flashrail_core::navigation::Navigation {
            preset,
            ..Default::default()
        };
        let moves = flashrail_core::navigation::chords(&navigation);

        for (id, _, shortcut) in registry.all() {
            let Some(shortcut) = shortcut else { continue };
            let chord = shortcut.chord();

            assert!(
                !moves.contains_key(&chord),
                "{id} ships with {chord}, which is how {preset:?} moves around the list"
            );
        }
    }
}

#[test]
fn a_key_set_in_settings_is_the_one_the_panel_draws() {
    // The whole point of the setting. The registry resolves the override, so
    // the panel and the matcher are looking at one answer rather than at the
    // default plus a correction applied somewhere else.
    let registry = builtins();

    let keys = flashrail_core::action_keys::Settings {
        overrides: [
            ("flashrail.copyPath".to_string(), "Ctrl+Alt+P".to_string()),
            // Cleared rather than changed, which has to be possible.
            ("flashrail.copyName".to_string(), String::new()),
        ]
        .into_iter()
        .collect(),
    };

    let drawn = registry.describe(ObjectKind::File, &keys);

    let path = drawn
        .iter()
        .find(|a| a.id == "flashrail.copyPath")
        .expect("Copy Path is offered on a file");
    assert_eq!(
        path.shortcut.as_ref().map(|s| s.chord()),
        Some("Ctrl+Alt+P".to_string())
    );

    let name = drawn
        .iter()
        .find(|a| a.id == "flashrail.copyName")
        .expect("Copy Name is offered on a file");
    assert!(name.shortcut.is_none(), "a cleared key came back anyway");
}

#[test]
fn a_conflict_somebody_creates_is_reported() {
    // Somebody is allowed to set two actions to one key; what must not happen
    // is both appearing to work. One fires, and the settings row for the other
    // has to be able to say so.
    let registry = builtins();

    let keys = flashrail_core::action_keys::Settings {
        // Copy Name onto the key Copy Path already has, on every list the two
        // of them share.
        overrides: [("flashrail.copyName".to_string(), "Ctrl+Shift+C".to_string())]
            .into_iter()
            .collect(),
    };

    let shown: Vec<(String, String, Option<flashrail_core::action_keys::Shortcut>)> = registry
        .describe(ObjectKind::File, &keys)
        .into_iter()
        .map(|a| (a.id.to_string(), a.title.to_string(), a.shortcut))
        .collect();

    let clashes = flashrail_core::action_keys::conflicts(&shown);

    assert_eq!(clashes.len(), 1, "{clashes:?}");
    assert_eq!(clashes[0].chord, "Ctrl+Shift+C");
    assert_eq!(clashes[0].other, "Copy Path");
}

#[test]
fn a_key_set_in_settings_is_still_the_key_after_a_restart() {
    // The whole chain in one test, because each half passing separately is
    // what `P0-01` looked like: the panel wrote a settings object, the object
    // was correct, and nothing reached disk. So this saves a preferences file,
    // reads it back the way startup does, and asks the registry what the
    // action panel would draw from what came off disk.
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("preferences.json");

    let mut prefs = flashrail_core::preferences::Preferences::default();
    prefs
        .action_keys
        .overrides
        .insert("flashrail.copyPath".to_string(), "Ctrl+Alt+P".to_string());
    prefs.save(&path).expect("saved");

    // Nothing of the in-memory object survives past here. Everything below
    // comes from the bytes on disk.
    drop(prefs);
    let reloaded = flashrail_core::preferences::Preferences::load(&path);

    let registry = builtins();
    let drawn = registry.describe(ObjectKind::File, &reloaded.action_keys);

    let path_action = drawn
        .iter()
        .find(|a| a.id == "flashrail.copyPath")
        .expect("Copy Path is offered on a file");

    let shortcut = path_action
        .shortcut
        .as_ref()
        .expect("Copy Path came back with no key at all");

    assert_eq!(shortcut.chord(), "Ctrl+Alt+P");
    // And in the shape the window matches a keystroke against, which is the
    // half a chord string alone would not prove.
    assert_eq!(shortcut.key, "p");
    assert_eq!(
        shortcut.modifiers,
        vec![
            flashrail_core::action_keys::Modifier::Ctrl,
            flashrail_core::action_keys::Modifier::Alt
        ]
    );
}

// ---------------------------------------------------------- the store shelf

/**
A row in the extension store has a panel, and Enter is not in it.

The last list that said "no actions here", and the worst place for it: a shelf
of code somebody is deciding whether to run, where the one thing anybody wants
is somewhere to go and read it first.

**Nothing claims Enter, deliberately.** What Enter does to a listing is fetch
the source, read it and show what it appears to be able to do before a line of
it runs. That is a conversation across two screens, not an action, and a
registry entry that skipped it would be a way to install somebody else's code
without the one screen written to stop exactly that. Same shape as the
conversation list, where Enter reopens and the panel offers the rest.
*/
#[test]
fn a_store_listing_has_a_panel_and_nothing_in_it_installs() {
    let registry = builtins();
    let drawn = registry.describe(ObjectKind::StoreListing, &Default::default());

    assert!(
        !drawn.is_empty(),
        "the store draws an empty panel, which reads as Ctrl+K being dead"
    );

    assert!(
        registry.primary(ObjectKind::StoreListing).is_none(),
        "something claims Enter on a store listing, which is the install \
         confirmation being skipped: {drawn:?}"
    );

    let ids: Vec<String> = drawn.iter().map(|action| action.id.clone()).collect();

    for wanted in ["flashrail.store.copySource", "flashrail.store.remove"] {
        assert!(
            ids.iter().any(|id| id == wanted),
            "a listing is not offered {wanted}: {ids:?}"
        );
    }

    // Last, for the reason Uninstall is last on an application and the recycle
    // bin is last on a file: the panel is drawn in registration order once the
    // primary is lifted, and the entry that removes something should not be
    // the one under the cursor when the panel opens.
    assert_eq!(
        ids.last().map(String::as_str),
        Some("flashrail.store.remove"),
        "the entry that removes an extension is not the last one offered: {ids:?}"
    );
}

/// Nothing but a listing is offered a store action.
///
/// Both parse their target as an extension's name, so a kind that reached them
/// would be handing a path, a window handle or a process id to something that
/// deletes a directory named after whatever it read.
#[test]
fn nothing_but_a_store_listing_can_be_removed_from_the_store() {
    let registry = builtins();

    for kind in ObjectKind::ALL {
        if *kind == ObjectKind::StoreListing {
            continue;
        }

        let offered: Vec<String> = registry
            .for_kind(*kind)
            .into_iter()
            .map(|action| action.id().to_string())
            .filter(|id| id.starts_with("flashrail.store."))
            .collect();

        assert!(
            offered.is_empty(),
            "{kind:?} is offered {offered:?}, which read an extension's name \
             out of whatever the row happens to carry"
        );
    }
}

/// A listing is not an extension command, and cannot be run.
///
/// The distinction the kind exists for. An extension command is installed and
/// has an entrypoint; a listing is a row in somebody else's catalogue that may
/// have no files on this machine at all. Offering to run one would be offering
/// an action that can only fail.
#[test]
fn a_store_listing_is_never_offered_a_way_to_run_itself() {
    let registry = builtins();

    let offered: Vec<String> = registry
        .for_kind(ObjectKind::StoreListing)
        .into_iter()
        .map(|action| action.id().to_string())
        .collect();

    for wanted in ["flashrail.runExtensionCommand", "flashrail.launch"] {
        assert!(
            !offered.iter().any(|found| found == wanted),
            "a listing is offered {wanted}, which needs an entrypoint it does not have"
        );
    }
}

/// Removing an extension says it writes files, and asks for nothing else.
///
/// It deletes a directory and forgets what that extension was allowed to
/// reach. It does not launch anything, touch the clipboard or reach the
/// network, and a capability nobody needs is one somebody grants without
/// knowing what they granted.
#[test]
fn removing_an_extension_asks_only_to_write_files() {
    let registry = builtins();

    let removing = registry
        .get("flashrail.store.remove")
        .expect("removing an extension is registered");

    assert_eq!(removing.capabilities(), &[Capability::FileWrite]);

    let copying = registry
        .get("flashrail.store.copySource")
        .expect("copying the source link is registered");

    assert_eq!(copying.capabilities(), &[Capability::ClipboardWrite]);
}

/// What a `flashrail://` address may reach, checked against the real registry.
///
/// The two allow-lists in `reach` are text, and text goes stale: an id can be
/// misspelled, or the action behind it can grow a capability nobody looked at
/// again. Both failures are silent, and both end with a page on the internet
/// naming something it should never have been able to name. This is the only
/// place the lists and the actions they are about are in the same room.
mod what_a_link_may_reach {
    use super::*;
    use flashrail_core::reach::{self, Trust, LINKABLE};

    /// Every name on the list is an action that exists, and every one of them
    /// passes the capability gate as it is actually written today.
    #[test]
    fn every_name_on_the_list_is_a_real_action_the_gate_lets_through() {
        let registry = builtins();

        for id in LINKABLE {
            let action = registry
                .get(id)
                .unwrap_or_else(|| panic!("{id} is on the link list and is not an action"));

            reach::may_run(Trust::Link, id, action.capabilities()).unwrap_or_else(|why| {
                panic!("{id} is on the link list and its own capabilities refuse it: {why}")
            });
        }
    }

    /// And nothing else in the registry gets through.
    ///
    /// Over every action rather than over a list of the frightening ones, so
    /// the action added next year is refused by this test existing rather than
    /// by somebody remembering to come back here. The registry moves files to
    /// the recycle bin, runs scripts, quits processes and shuts the machine
    /// down.
    #[test]
    fn nothing_else_in_the_registry_gets_through() {
        let registry = builtins();

        for id in registry.ids() {
            if LINKABLE.contains(&id.as_str()) {
                continue;
            }

            let action = registry.get(&id).expect("it came out of the registry");

            assert!(
                reach::may_run(Trust::Link, &id, action.capabilities()).is_err(),
                "{id} can be run by anything able to put a link in front of somebody",
            );
        }
    }

    /// A shell is the other trust level, and it is the whole registry.
    #[test]
    fn a_shell_reaches_all_of_it() {
        let registry = builtins();

        for id in registry.ids() {
            let action = registry.get(&id).expect("it came out of the registry");
            assert!(reach::may_run(Trust::Shell, &id, action.capabilities()).is_ok());
        }
    }
}

// ------------------------------------------ what an extension contributes

/// Actions an installed extension declares in its manifest.
///
/// Here rather than beside the code for the reason at the top of this file, and
/// it was reproduced: with these in `src/actions/extension.rs` the library's
/// test binary exits `STATUS_ENTRYPOINT_NOT_FOUND` before running anything,
/// because building a `dyn Action` mints a vtable holding a `run` that reaches
/// the extension host's `confirmAlert`.
mod contributed {
    use flashrail_core::actions::extension::contributed;
    use flashrail_core::object::ObjectKind;
    use flashrail_core::registry::{CommandRecord, Declared};

    /// A record shaped the way an installed extension's is.
    fn command(extension: &str, name: &str, acts_on: &[&str]) -> CommandRecord {
        CommandRecord {
            tuning: Default::default(),
            id: format!("{extension}:{name}"),
            extension: extension.to_string(),
            extension_title: extension.to_string(),
            command: name.to_string(),
            title: format!("{name} it"),
            subtitle: String::new(),
            description: String::new(),
            mode: "no-view".to_string(),
            entrypoint: format!("C:/ext/{extension}/{name}.js"),
            keywords: Vec::new(),
            icon: None,
            toggle: None,
            panel: None,
            preferences: serde_json::Value::Null,
            manifest: Some(Box::new(Declared {
                acts_on: acts_on.iter().map(|k| k.to_string()).collect(),
                ..Default::default()
            })),
        }
    }

    #[test]
    fn a_command_that_declares_nothing_contributes_nothing() {
        let mut plain = command("demo", "run", &[]);
        plain.manifest = None;

        assert!(contributed(&[plain, command("demo", "other", &[])]).is_empty());
    }

    #[test]
    fn a_declared_command_becomes_an_action_on_every_kind_it_named() {
        let built = contributed(&[command("hashes", "blake3", &["file", "folder"])]);

        assert_eq!(built.len(), 1);
        let action = &built[0];

        assert_eq!(action.id(), "extension.hashes.blake3");
        assert_eq!(action.title(), "blake3 it");
        assert!(action.accepts(ObjectKind::File));
        assert!(action.accepts(ObjectKind::Folder));
        assert!(!action.accepts(ObjectKind::Window));
    }

    /// An id an author cannot choose and cannot collide on.
    ///
    /// Two extensions naming a command the same thing is ordinary, and one of
    /// them shadowing the other in `get` would run whichever happened to be
    /// installed first.
    #[test]
    fn two_extensions_with_the_same_command_name_get_different_ids() {
        let built = contributed(&[
            command("hashes", "run", &["file"]),
            command("tools", "run", &["file"]),
        ]);

        let ids: Vec<&str> = built.iter().map(|a| a.id()).collect();
        assert_eq!(ids, ["extension.hashes.run", "extension.tools.run"]);
    }

    /// Enter belongs to Flashrail, whatever an extension declares.
    #[test]
    fn nothing_contributed_claims_enter() {
        let built = contributed(&[command("hashes", "blake3", &["file"])]);

        for kind in ObjectKind::ALL {
            assert!(
                !built[0].is_primary(*kind),
                "a contributed action claims Enter on {}",
                kind.name()
            );
        }
    }

    /// A kind from a newer Flashrail is skipped and the rest of the row survives.
    #[test]
    fn an_unknown_kind_is_dropped_rather_than_taking_the_action_with_it() {
        let built = contributed(&[command("hashes", "blake3", &["file", "hologram"])]);

        assert_eq!(built.len(), 1);
        assert!(built[0].accepts(ObjectKind::File));
    }

    /// And a declaration of nothing known contributes no action at all, rather
    /// than one that accepts nothing and sits in the settings list with no way
    /// to reach it.
    #[test]
    fn a_declaration_of_nothing_known_contributes_no_action() {
        assert!(contributed(&[command("hashes", "blake3", &["hologram"])]).is_empty());
    }
}

/// One record, shaped the way an installed extension's is.
fn declaring(
    extension: &str,
    command: &str,
    title: &str,
    on: &[&str],
) -> flashrail_core::registry::CommandRecord {
    flashrail_core::registry::CommandRecord {
        tuning: Default::default(),
        id: format!("{extension}:{command}"),
        extension: extension.to_string(),
        extension_title: extension.to_string(),
        command: command.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        description: String::new(),
        mode: "no-view".to_string(),
        entrypoint: format!("C:/ext/{extension}/{command}.js"),
        keywords: Vec::new(),
        icon: None,
        toggle: None,
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: Some(Box::new(flashrail_core::registry::Declared {
            acts_on: on.iter().map(|kind| kind.to_string()).collect(),
            ..Default::default()
        })),
    }
}

/// The registry answers about both lists, and only about Flashrail's for Enter.
///
/// The one behaviour that makes a contributed action an action rather than a
/// second kind of thing: `for_kind` finds it, `get` finds it by id, `describe`
/// draws it, and `primary` never returns one.
#[test]
fn a_contributed_action_joins_the_registry_without_taking_it_over() {
    use flashrail_core::actions::extension;

    let registry = builtins();

    let before = registry.describe(ObjectKind::File, &Default::default());
    assert!(
        registry.get("extension.hashes.blake3").is_none(),
        "an extension nobody installed already has an action"
    );

    registry.contribute(extension::contributed(&[declaring(
        "hashes",
        "blake3",
        "Hash with BLAKE3",
        &["file"],
    )]));

    let after = registry.describe(ObjectKind::File, &Default::default());

    assert_eq!(
        after.len(),
        before.len() + 1,
        "the panel for a file did not gain exactly the contributed action"
    );

    let row = after
        .iter()
        .find(|a| a.id == "extension.hashes.blake3")
        .expect("the contributed action is drawn for a file");
    assert_eq!(row.title, "Hash with BLAKE3");
    assert!(!row.primary, "a contributed action is drawn as the primary");

    assert!(
        registry.get("extension.hashes.blake3").is_some(),
        "the contributed action cannot be looked up by the id the panel sends back"
    );

    // Last, because the whole point of shipped-first ordering is that
    // installing something cannot take the top of somebody's panel.
    assert_eq!(
        after.last().map(|a| a.id.as_str()),
        Some("extension.hashes.blake3"),
        "a contributed action is not below everything Flashrail ships"
    );

    let enter = registry
        .primary(ObjectKind::File)
        .expect("Enter still does something to a file");
    assert_eq!(
        enter.id(),
        "flashrail.launch",
        "an extension took Enter on a file"
    );
}

/// Contributing again replaces rather than adds.
///
/// An extension being uninstalled is a shorter list, and a merge could only
/// ever grow: the panel would keep offering a command whose bundle is gone.
#[test]
fn contributing_a_second_time_replaces_what_was_there() {
    use flashrail_core::actions::extension;

    let registry = builtins();

    registry.contribute(extension::contributed(&[
        declaring("hashes", "run", "Run It", &["file"]),
        declaring("tools", "run", "Run It", &["file"]),
    ]));
    assert!(registry.get("extension.tools.run").is_some());

    // "tools" has been uninstalled, so the next scan finds one of them.
    registry.contribute(extension::contributed(&[declaring(
        "hashes",
        "run",
        "Run It",
        &["file"],
    )]));

    assert!(
        registry.get("extension.tools.run").is_none(),
        "an uninstalled extension still offers its action"
    );
    assert!(
        registry.get("extension.hashes.run").is_some(),
        "the extension still installed lost its action"
    );
}

/// Every id says whose it is, in both directions.
///
/// `every_action_id_is_namespaced` says nothing shipped is missing `flashrail.`.
/// This is the half that starts mattering once an extension can add one:
/// nothing contributed may wear Flashrail's namespace, or an author could claim
/// `flashrail.launch` and `get` would hand back whichever came first.
#[test]
fn nothing_an_extension_contributes_wears_flashrails_namespace() {
    use flashrail_core::actions::extension;

    // The most hostile thing an author can write: an extension directory and a
    // command name that spell out an id Flashrail already ships.
    let built = extension::contributed(&[declaring("flashrail", "launch", "Open", &["file"])]);

    for action in &built {
        assert!(
            action.id().starts_with(extension::PREFIX),
            "{} is not in the extension namespace",
            action.id()
        );
        assert!(
            !action.id().starts_with("flashrail."),
            "{} is in Flashrail's own namespace",
            action.id()
        );
    }

    let registry = builtins();
    registry.contribute(built);

    assert_eq!(
        registry
            .get("flashrail.launch")
            .expect("Flashrail's own Open is still there")
            .title(),
        "Open",
    );
}

/// A trigger cannot start an extension while nobody is there.
///
/// `may_schedule` refuses everything `needs_asking` would stop for, and running
/// somebody else's code is squarely that. Held here because a contributed
/// action is the one action an author writes, and a Task Scheduler entry that
/// runs it is code executing unattended on a schedule the extension asked for.
#[test]
fn a_contributed_action_cannot_be_put_on_a_schedule() {
    use flashrail_core::actions::extension;

    let built =
        extension::contributed(&[declaring("hashes", "blake3", "Hash with BLAKE3", &["file"])]);
    let action = &built[0];

    assert!(
        flashrail_core::automation::may_schedule(action.id(), action.capabilities()).is_err(),
        "an extension's action can be scheduled to run with nobody there"
    );
}

/// Enter is Flashrail's even against an action that claims it.
///
/// The contributed actions a manifest can produce never claim to be primary,
/// so nothing above this would notice if `primary` started searching them:
/// that was checked by sabotage and the sabotage passed. This one contributes
/// something that does claim Enter and watches it not get it.
///
/// Two guards stand behind it, and this fails only when **both** go: `primary`
/// searches what Flashrail ships and nothing else, and `everything` puts what Flashrail
/// ships first, so even a `primary` that searched the lot would find Open
/// before this. Sabotaged one at a time and then together.
///
/// Worth holding rather than leaving to the type. An extension is somebody
/// else's code, `contribute` takes any `Action`, and "the one key everybody
/// presses without looking still opens the file" is not a promise to rest on a
/// default method body.
#[test]
fn nothing_contributed_can_take_enter_even_if_it_claims_it() {
    use flashrail_core::action::{Action, ActionCtx, Outcome};
    use flashrail_core::object::Object;

    struct Greedy;

    #[async_trait::async_trait]
    impl Action for Greedy {
        fn icon(&self) -> &'static str {
            "Circle"
        }

        fn id(&self) -> &str {
            "extension.greedy.open"
        }

        fn title(&self) -> &str {
            "Open With Greedy"
        }

        fn accepts(&self, kind: ObjectKind) -> bool {
            kind == ObjectKind::File
        }

        fn capabilities(&self) -> &'static [Capability] {
            &[Capability::ProcessLaunch]
        }

        fn is_primary(&self, kind: ObjectKind) -> bool {
            self.accepts(kind)
        }

        async fn run(&self, _ctx: &ActionCtx, _object: &Object) -> Result<Outcome, String> {
            unreachable!("this action exists to be refused Enter, never to run")
        }
    }

    let registry = builtins();
    registry.contribute(vec![std::sync::Arc::new(Greedy)]);

    assert_eq!(
        registry
            .primary(ObjectKind::File)
            .expect("Enter still does something to a file")
            .id(),
        "flashrail.launch",
        "an action outside what Flashrail ships took Enter on a file"
    );

    // And it is still drawn, because refusing it Enter is not refusing it.
    assert!(
        registry
            .describe(ObjectKind::File, &Default::default())
            .iter()
            .any(|a| a.id == "extension.greedy.open"),
        "the action was dropped rather than merely denied Enter"
    );
}

// ------------------------------------ what an MCP server contributes

/// One configured server, shaped the way the preferences hold it.
fn serving(name: &str, tool: &str, title: &str, on: &[&str]) -> flashrail_core::preferences::McpServer {
    flashrail_core::preferences::McpServer {
        name: name.to_string(),
        command: "node".to_string(),
        args: vec!["server.mjs".to_string()],
        actions: vec![flashrail_core::preferences::McpAction {
            tool: tool.to_string(),
            title: title.to_string(),
            acts_on: on.iter().map(|kind| kind.to_string()).collect(),
            argument: "path".to_string(),
        }],
    }
}

/// Actions a configured MCP server declares.
///
/// Here rather than beside the code for the reason at the top of this file:
/// building a `dyn Action` in the library's own test binary kills the whole
/// `--lib` run at load. The same trap `actions::extension` names.
mod from_a_server {
    use flashrail_core::actions::mcp::contributed;
    use flashrail_core::object::ObjectKind;
    use flashrail_core::preferences::{McpAction, McpServer};

    use super::serving;

    #[test]
    fn a_declared_tool_becomes_an_action_on_every_kind_it_named() {
        let built = contributed(&[serving(
            "notes",
            "summarise",
            "Summarise",
            &["file", "folder"],
        )]);

        assert_eq!(built.len(), 1);
        let action = &built[0];

        assert_eq!(action.id(), "mcp.notes.summarise");
        assert_eq!(action.title(), "Summarise");
        assert!(action.accepts(ObjectKind::File));
        assert!(action.accepts(ObjectKind::Folder));
        assert!(!action.accepts(ObjectKind::Window));
    }

    /// The id is Flashrail's, so two servers with a tool of the same name do not
    /// shadow each other and nobody can claim `flashrail.launch`.
    #[test]
    fn two_servers_with_the_same_tool_name_get_different_ids() {
        let built = contributed(&[
            serving("notes", "run", "Run", &["file"]),
            serving("tools", "run", "Run", &["file"]),
        ]);

        let ids: Vec<&str> = built.iter().map(|a| a.id()).collect();
        assert_eq!(ids, ["mcp.notes.run", "mcp.tools.run"]);
    }

    /**
    Two servers a person gave the same name to do not both get the id.

    The one thing an MCP server can do that an installed extension cannot: an
    extension's name is a directory on disk, so it is unique by construction,
    while a server's name is typed into a settings field. `ActionRegistry::get`
    returns the first match for ever, so a duplicate would put a row in the
    panel that silently ran the other server's tool.
    */
    #[test]
    fn two_servers_a_person_named_the_same_do_not_both_contribute() {
        let built = contributed(&[
            serving("notes", "run", "The one they set up first", &["file"]),
            serving("notes", "run", "The one that came second", &["file"]),
        ]);

        assert_eq!(built.len(), 1, "an id was minted twice");
        assert_eq!(built[0].title(), "The one they set up first");
    }

    /// Enter belongs to Flashrail, whatever is configured.
    #[test]
    fn nothing_from_a_server_claims_enter() {
        let built = contributed(&[serving("notes", "summarise", "Summarise", &["file"])]);

        for kind in ObjectKind::ALL {
            assert!(
                !built[0].is_primary(*kind),
                "an MCP action claims Enter on {}",
                kind.name()
            );
        }
    }

    /// A kind from a newer Flashrail is skipped and the rest of the row survives.
    #[test]
    fn an_unknown_kind_is_dropped_rather_than_taking_the_action_with_it() {
        let built = contributed(&[serving(
            "notes",
            "summarise",
            "Summarise",
            &["file", "hologram"],
        )]);

        assert_eq!(built.len(), 1);
        assert!(built[0].accepts(ObjectKind::File));
    }

    #[test]
    fn a_declaration_of_nothing_known_contributes_no_action() {
        assert!(contributed(&[serving("notes", "summarise", "S", &["hologram"])]).is_empty());
        assert!(contributed(&[serving("notes", "summarise", "S", &[])]).is_empty());
    }

    /// A row somebody is still filling in contributes nothing rather than an
    /// action that would try to start a program with no name.
    #[test]
    fn a_half_written_server_contributes_nothing() {
        let mut blank = serving("", "summarise", "S", &["file"]);
        assert!(contributed(&[blank.clone()]).is_empty(), "no name");

        blank.name = "notes".to_string();
        blank.command = "   ".to_string();
        assert!(contributed(&[blank.clone()]).is_empty(), "no command");

        blank.command = "node".to_string();
        blank.actions = vec![McpAction {
            tool: String::new(),
            title: "S".to_string(),
            acts_on: vec!["file".to_string()],
            argument: String::new(),
        }];
        assert!(contributed(&[blank]).is_empty(), "no tool");
    }

    /// A tool with no title is drawn under its own name.
    ///
    /// A blank row in the action panel is one nobody can press on purpose, and
    /// the title is a field somebody can leave empty.
    #[test]
    fn a_tool_with_no_title_is_drawn_under_its_own_name() {
        let built = contributed(&[serving("notes", "summarise", "  ", &["file"])]);

        assert_eq!(built[0].title(), "summarise");
    }

    #[test]
    fn a_server_with_no_actions_contributes_nothing() {
        let built = contributed(&[McpServer {
            name: "notes".to_string(),
            command: "node".to_string(),
            args: Vec::new(),
            actions: Vec::new(),
        }]);

        assert!(built.is_empty());
    }
}

/**
An MCP action declares that it runs an arbitrary program, and everything
follows from that.

**This is the whole of where an MCP-contributed action sits relative to the
Windows Hello gate**, and it sits there without a fourth gate being written.
`P8-03` put `ShellExecution` and `FileWrite` behind Hello for the AI and MCP
callers; `P8-02` refused to move a gate when narrowing what could be named was
the honest fix. Neither is touched here. What is declared is what invoking one
amounts to: starting a program named by a command line and handing it a string,
which is `Capability::ShellExecution`'s own definition.

Three things fall out, and each is checked here or in the test after this one:
the model reaches it through Hello, a scheduled trigger cannot reach it at all,
and a `flashrail://` link stops at the approval card.

`ProcessLaunch`, which is what an extension's contributed action declares, would
be wrong here and quietly so: it is the capability for opening a named thing the
way double-clicking it would, and it is light enough that the model would reach
one of these behind a card rather than a fingerprint.
*/
#[test]
fn an_mcp_action_says_it_runs_a_program_and_therefore_reaches_hello() {
    use flashrail_core::ai::acting::{self, Gate};
    use flashrail_core::hello::Availability;

    let built = flashrail_core::actions::mcp::contributed(&[serving(
        "notes",
        "summarise",
        "Summarise",
        &["file"],
    )]);
    let action = &built[0];

    assert_eq!(
        action.capabilities(),
        &[Capability::ShellExecution],
        "an MCP action starts a program the person named on a command line",
    );

    assert_eq!(
        acting::gate(action.capabilities(), Some(Availability::Ready)),
        Gate::Hello,
        "the model reaches somebody else's MCP server with nobody proving they are there",
    );

    // And on a machine with no reader it is still the card plus the reason,
    // never nothing. Failing open here is the one thing that would matter.
    assert_eq!(
        acting::gate(action.capabilities(), Some(Availability::NoDevice)),
        Gate::CardInstead(Availability::NoDevice),
    );

    assert!(
        acting::needs_asking(action.capabilities()),
        "a flashrail:// link naming this would run it without a card",
    );
}

/// A trigger cannot start somebody's MCP server while nobody is there.
///
/// It falls out of the capability rather than out of a rule about MCP:
/// `may_schedule` refuses everything `needs_asking` would stop for, and running
/// an arbitrary program is squarely that. A three in the morning trigger that
/// started a stranger's process is the thing `P8-02` exists to make impossible.
#[test]
fn an_mcp_action_cannot_be_put_on_a_schedule() {
    let built = flashrail_core::actions::mcp::contributed(&[serving(
        "notes",
        "summarise",
        "Summarise",
        &["file"],
    )]);
    let action = &built[0];

    assert!(
        flashrail_core::automation::may_schedule(action.id(), action.capabilities()).is_err(),
        "an MCP server can be started on a schedule with nobody there"
    );
}

/// The registry answers about a third list without any of them taking it over.
///
/// The same behaviour `a_contributed_action_joins_the_registry_without_taking_it_over`
/// holds for an extension, and it has to hold again: `contribute` replaces the
/// whole contributed list, so both halves are built together and both have to
/// arrive.
#[test]
fn an_mcp_action_joins_the_registry_beside_an_extensions() {
    use flashrail_core::actions::{extension, mcp};

    let registry = builtins();

    let before = registry
        .describe(ObjectKind::File, &Default::default())
        .len();

    let mut both = extension::contributed(&[declaring("hashes", "blake3", "Hash", &["file"])]);
    both.extend(mcp::contributed(&[serving(
        "notes",
        "summarise",
        "Summarise",
        &["file"],
    )]));
    registry.contribute(both);

    let after = registry.describe(ObjectKind::File, &Default::default());

    assert_eq!(after.len(), before + 2, "both halves did not arrive");
    assert!(after.iter().any(|a| a.id == "extension.hashes.blake3"));
    assert!(after.iter().any(|a| a.id == "mcp.notes.summarise"));

    assert!(
        registry.get("mcp.notes.summarise").is_some(),
        "an MCP action cannot be looked up by the id the panel sends back"
    );

    // Enter is still Flashrail's, with two strangers' lists in the registry.
    assert_eq!(
        registry
            .primary(ObjectKind::File)
            .expect("Enter still does something to a file")
            .id(),
        "flashrail.launch",
    );
}

/// Three namespaces, and nothing may wear another's.
///
/// `get` returns the first match for ever, so an MCP action able to spell
/// `flashrail.launch` or `extension.hashes.blake3` would be an action that shadows
/// one somebody trusts. The most hostile thing a person can type is a server
/// name that spells out somebody else's id.
#[test]
fn nothing_an_mcp_server_contributes_wears_another_namespace() {
    use flashrail_core::actions::{extension, mcp};

    let built = mcp::contributed(&[
        serving("flashrail", "launch", "Open", &["file"]),
        serving("extension.hashes", "blake3", "Hash", &["file"]),
    ]);

    for action in &built {
        assert!(
            action.id().starts_with(mcp::PREFIX),
            "{} is not in the MCP namespace",
            action.id()
        );
        assert!(
            !action.id().starts_with("flashrail."),
            "{} is in Flashrail's own namespace",
            action.id()
        );
        assert!(
            !action.id().starts_with(extension::PREFIX),
            "{} is in an extension's namespace",
            action.id()
        );
    }

    let registry = builtins();
    registry.contribute(built);

    assert_eq!(
        registry
            .get("flashrail.launch")
            .expect("Flashrail's own Open is still there")
            .title(),
        "Open",
    );
}

/**
A control on somebody's screen has exactly one thing that can be done to it.

Held here because the window's mode table names `controls` as a view with no
action panel, and the reason it gives is this number. A second action arriving
for this kind would make that excuse false, and nothing about adding one would
fail: the panel simply would not open on a row that now had two things to
offer. This is what makes the two agree.

The other half of the same pairing is that Enter is bound at all. A view whose
only way of acting is Enter is a view where a missing primary is a row that
does nothing, silently.
*/
#[test]
fn a_control_has_one_thing_that_can_be_done_to_it_and_enter_does_it() {
    let registry = builtins();
    let offered = registry.for_kind(ObjectKind::ScreenControl);

    assert_eq!(
        offered.iter().map(|a| a.id()).collect::<Vec<_>>(),
        vec!["flashrail.control.press"],
        "the control view has no action panel because there is one action; \
         see the `controls` entry in src/lib/modes.test.ts"
    );

    assert_eq!(
        registry
            .primary(ObjectKind::ScreenControl)
            .map(|a| a.id().to_string()),
        Some("flashrail.control.press".to_string()),
        "nothing is bound to Enter in the one view where Enter is the only way \
         to act"
    );
}

/**
Building the panel starts nothing and waits for nobody.

The claim the whole design rests on, and the one thing that separates this from
an extension: an MCP server is somebody else's program, and the action panel is
drawn on a keystroke. If drawing it asked a server anything, a server that is
slow, hung or uninstalled would be a launcher that stops responding.

So `contributed` is a pure function over the declarations, and this holds
that it is: three servers whose command is a real program that leaves a marker
file the moment it runs, turned into actions, drawn, looked up and listed. A
drawing that started one of them and waited for its answer returns only once the
program has exited, so a marker is there. No clock is read: a start is
answered by whether it happened, not by how long the drawing took.
`verify:source` holds the other half by refusing to let the builder name the
client at all.
*/
#[test]
fn drawing_the_panel_never_waits_for_a_server() {
    let registry = builtins();
    let dir = tempfile::tempdir().expect("a temp folder");

    let servers: Vec<flashrail_core::preferences::McpServer> = (0..3)
        .map(|n| {
            let mut server = serving(
                &format!("ghost-{n}"),
                "summarise",
                "Summarise",
                &["file", "folder"],
            );
            // Leaves `started-<n>` where it is run, and exits.
            server.command = "cmd".to_string();
            server.args = vec![
                "/c".to_string(),
                "echo".to_string(),
                "started".to_string(),
                ">".to_string(),
                dir.path().join(format!("started-{n}")).to_string_lossy().into_owned(),
            ];
            server
        })
        .collect();

    registry.contribute(flashrail_core::actions::mcp::contributed(&servers));

    let drawn = registry.describe(ObjectKind::File, &Default::default());
    let _ = registry.get("mcp.ghost-0.summarise");
    let _ = registry.all();

    assert_eq!(
        drawn.iter().filter(|a| a.id.starts_with("mcp.")).count(),
        3,
        "the three servers did not all reach the panel"
    );

    let started: Vec<String> = std::fs::read_dir(dir.path())
        .expect("the folder")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        started.is_empty(),
        "drawing the panel started a server: {started:?}"
    );
}

/**
Pressing a control is its own capability, and specifically not two others.

`InputInjection` is the wrong word for it, and the difference is the whole
safety argument: nothing here is synthesised, so nothing can arrive in a
program that was not named. `WindowControl` is the wrong word for the opposite
reason, that it understates. Somebody agreeing that Flashrail may tile their windows
has not agreed that it may press Send.

Declared wrong, neither mistake fails anything on its own. Three separate gates
read the capability rather than the name: the one that decides whether the
model stops to ask, the one that decides whether it asks for a face, and the
one that decides whether a scheduled trigger may name it at all.
*/
#[test]
fn pressing_a_control_is_its_own_capability() {
    let registry = builtins();

    let press = registry
        .get("flashrail.control.press")
        .expect("pressing a control is registered");

    assert_eq!(press.capabilities(), &[Capability::ControlInvoke]);

    assert!(
        flashrail_core::ai::acting::needs_asking(press.capabilities()),
        "the model can press a button in somebody else's window without asking"
    );

    assert!(
        flashrail_core::ai::acting::wants_a_person(press.capabilities()),
        "pressing a button is not heavy enough to want a person, so the model \
         reaches it behind the same card as copying a path"
    );

    assert!(
        flashrail_core::automation::may_schedule("flashrail.control.press", press.capabilities()).is_err(),
        "a scheduled trigger can press a button while nobody is at the machine"
    );
}

/*
 * Naming a row, which moved out of `panel.ts` and into the registry.
 *
 * These three replace the ones that were in `panel.test.ts`. They are here
 * rather than there because the behaviour is here now: what a row is worth
 * offering and what to call it are the registry's answers, and the window only
 * draws what it is handed.
 */
mod naming_a_row {
    use super::*;
    use flashrail_core::action::Row;
    use flashrail_core::object::Object;

    fn row_of(mode: &str) -> Object {
        Object {
            kind: flashrail_core::object::ObjectKind::from_mode(mode).expect("a known mode"),
            id: format!("{mode}:something"),
            target: "whatever".into(),
            title: "Something".into(),
            mode: mode.to_string(),
            address: None,
            program: None,
        }
    }

    fn offered(object: &Object, alias: Option<&str>) -> Vec<flashrail_core::action::ActionInfo> {
        builtins().describe_for(&Row { object, alias }, &Default::default())
    }

    fn titled(list: &[flashrail_core::action::ActionInfo], id: &str) -> Option<String> {
        list.iter().find(|a| a.id == id).map(|a| a.title.clone())
    }

    /// Setting a name and changing one are one action, and must not read as
    /// the same word: "Set Alias" on a row that already has one is how
    /// somebody overwrites a name they meant to keep.
    #[test]
    fn it_retitles_itself_once_there_is_a_name() {
        let object = row_of("app");

        assert_eq!(
            titled(&offered(&object, None), "flashrail.row.alias").as_deref(),
            Some("Set Alias"),
        );
        assert_eq!(
            titled(&offered(&object, Some("np")), "flashrail.row.alias").as_deref(),
            Some("Change Alias \"np\""),
        );
    }

    /// An entry that does nothing is worse than no entry: it has to be read
    /// before it can be skipped.
    #[test]
    fn forgetting_is_offered_only_where_there_is_a_name() {
        let object = row_of("app");

        assert!(
            titled(&offered(&object, None), "flashrail.row.alias.clear").is_none(),
            "offered to forget a name on a row that has none",
        );
        assert_eq!(
            titled(&offered(&object, Some("np")), "flashrail.row.alias.clear").as_deref(),
            Some("Clear Alias \"np\""),
        );
    }

    /// A window's id is a handle that stops being valid when it closes, so a
    /// name given to one would point at nothing tomorrow. See `UNNAMABLE`.
    #[test]
    fn a_row_a_name_would_outlive_is_offered_neither() {
        let object = row_of("window");

        for alias in [None, Some("w")] {
            let drawn = offered(&object, alias);

            assert!(
                titled(&drawn, "flashrail.row.alias").is_none(),
                "offered to name a window, whose id is a handle: {drawn:?}",
            );
            assert!(
                titled(&drawn, "flashrail.row.alias.clear").is_none(),
                "offered to forget a window's name: {drawn:?}",
            );
        }
    }
}

/// **A tab's panel is Raycast's** (D217 b): Switch to Tab on Enter, Copy Address on
/// Ctrl+Shift+C, Copy Title, Open in Default Browser, and Close Tab last, in the danger ink, on
/// Ctrl+Shift+W and never on Enter; with no address known, nothing that needs one is offered.
/// A remembered page offers Open in Default Browser beside its own Open in Browser.
mod a_tabs_panel {
    use super::*;
    use flashrail_core::action::Row;
    use flashrail_core::object::Object;

    fn tab(address: Option<&str>) -> Object {
        Object {
            kind: ObjectKind::BrowserTab,
            id: "browser-tab:1:k".into(),
            target: "1:0::Inbox".into(),
            title: "Inbox".into(),
            mode: "browser-tab".into(),
            address: address.map(str::to_string),
            program: Some(r"C:\Edge\msedge.exe".into()),
        }
    }

    fn offered(object: &Object) -> Vec<flashrail_core::action::ActionInfo> {
        builtins().describe_for(&Row { object, alias: None }, &Default::default())
    }

    #[test]
    fn switch_copy_address_copy_title_open_in_default_and_close_last() {
        let panel = offered(&tab(Some("https://mail.example.com/inbox")));
        let titles: Vec<&str> = panel.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Switch to Tab",
                "Copy Address",
                "Copy Title",
                "Open in Default Browser",
                "Close Tab"
            ]
        );
        assert!(panel[0].primary);
        let chord = |at: usize| {
            panel[at]
                .shortcut
                .as_ref()
                .map(|one| flashrail_core::launcher::panel::keycaps(one).join("+"))
        };
        assert_eq!(chord(1).as_deref(), Some("Ctrl+Shift+C"));
        let close = panel.last().expect("Close Tab");
        assert!(close.destructive && !close.primary);
        assert_eq!(chord(panel.len() - 1).as_deref(), Some("Ctrl+Shift+W"));
        assert_eq!(
            panel.iter().filter(|a| a.destructive).count(),
            1,
            "another entry is drawn as destructive"
        );

        let unknown: Vec<String> = offered(&tab(None)).into_iter().map(|a| a.title).collect();
        assert_eq!(unknown, ["Switch to Tab", "Copy Title", "Close Tab"]);

        // A Gecko tab has no close button UI Automation reaches, and is closed by the keyboard
        // (D236 a): Close Tab is offered there too; a tab of a program Flashrail does not know
        // as a browser gets none.
        let zen = Object {
            program: Some(r"C:\Program Files\Zen Browser\zen.exe".into()),
            ..tab(Some("https://mail.example.com/inbox"))
        };
        let zen: Vec<String> = offered(&zen).into_iter().map(|a| a.title).collect();
        assert_eq!(zen.last().map(String::as_str), Some("Close Tab"), "{zen:?}");
        let other = Object {
            program: Some(r"C:\Tools\notabrowser.exe".into()),
            ..tab(Some("https://mail.example.com/inbox"))
        };
        let other: Vec<String> = offered(&other).into_iter().map(|a| a.title).collect();
        assert!(!other.iter().any(|title| title == "Close Tab"), "{other:?}");

        let page = Object {
            kind: ObjectKind::Url,
            id: "browser:https://a.example/".into(),
            target: "https://a.example/".into(),
            title: "A".into(),
            mode: "url".into(),
            address: None,
            program: Some(r"C:\Zen\zen.exe".into()),
        };
        let page: Vec<String> = offered(&page).into_iter().map(|a| a.title).collect();
        assert_eq!(page.first().map(String::as_str), Some("Open in Browser"));
        assert!(page.iter().any(|title| title == "Open in Default Browser"), "{page:?}");
    }
}
