//! `bindings`: a bound key runs its action on the core's own registry.

use flashrail_core::bindings::{Binding, Source};
use flashrail_core::object::ObjectKind;
use flashrail_core::presenter::{Call, Summon};

use crate::support::core_in;

fn binding(action: &str, source: Source) -> Binding {
    Binding {
        accelerator: "Ctrl+Alt+F23".to_string(),
        action: action.to_string(),
        source,
        replace: false,
        argument: None,
    }
}

/// A key bound to an action runs it on what was copied, and its result is left on
/// the clipboard; a key bound to the panel shows the actions for it and gives the
/// person's copy back.
#[test]
fn fire() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let runtime = built.core.threads.handle();

    built.platform.copy_elsewhere(Some("hello there"));
    runtime.block_on(flashrail_core::bindings::fire(
        built.core,
        &binding("flashrail.text.upper", Source::Clipboard),
    ));
    assert_eq!(
        built.platform.clipboard().text.as_deref(),
        Some("HELLO THERE"),
        "the upper-cased copy is left where the key put it"
    );

    built.platform.copy_elsewhere(Some("look at me"));
    runtime.block_on(flashrail_core::bindings::fire(
        built.core,
        &binding(flashrail_core::bindings::PANEL, Source::Clipboard),
    ));
    let shown: Vec<Call> = built
        .shell
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::Summon(_)))
        .collect();
    match shown.as_slice() {
        [Call::Summon(Summon::ActOn(objects))] => {
            assert_eq!(objects.len(), 1);
            assert_eq!(objects[0].kind, ObjectKind::Text);
            assert_eq!(objects[0].target, "look at me");
        }
        other => panic!("the panel key showed {other:?}"),
    }
    assert_eq!(
        built.platform.clipboard().text.as_deref(),
        Some("look at me"),
        "nothing was run, so the person's copy is back"
    );
}

/// A key bound to a command the index does not hold says so.
#[test]
fn resolve() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let resolved = built.core.threads.handle().block_on(flashrail_core::bindings::resolve(
        built.core,
        &binding("flashrail.open", Source::Command { id: "app:nothing".to_string() }),
        None,
        Vec::new(),
    ));

    assert_eq!(
        resolved.err().as_deref(),
        Some("nothing in the index is called app:nothing")
    );
}

/// With no picture in the history there is no last picture.
#[test]
fn last_image() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert_eq!(
        flashrail_core::bindings::last_image(built.core).err().as_deref(),
        Some("nothing has been copied as a picture yet")
    );
}
