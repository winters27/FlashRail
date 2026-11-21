//! `shell`: running a script command and waiting for it.

use std::time::Duration;

use flashrail_core::shell::{Ended, Setup, Shell, Stop};

use crate::support::core_in;

/// A script starts through the function it is handed, inside a tree job of
/// its own, and what it printed on each stream and the code it ended with
/// come back.
#[test]
fn run() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let script = temp.path().join("go.bat");
    std::fs::write(
        &script,
        "@echo said %1\r\n@echo complained 1>&2\r\n@exit /b 3\r\n",
    )
    .expect("a script");
    let target = script.to_string_lossy().into_owned();
    let args = vec!["hello".to_string()];

    let trees = std::sync::Mutex::new(Vec::new());
    let start = |spec: &flashrail_core::helper::Spec, tree: Option<&flashrail_core::job::Job>| {
        trees.lock().unwrap().push(tree.is_some());
        built.core.spawn_helper_async(spec, tree)
    };
    let ran = built
        .core
        .threads
        .handle()
        .block_on(flashrail_core::shell::run(
            &start,
            &Setup::new(Shell::Cmd, &target)
                .with(&args)
                .within(Duration::from_secs(30)),
            &Stop::never(),
        ))
        .expect("the script ran");

    assert_eq!(ran.stdout.trim(), "said \"hello\"");
    assert_eq!(ran.stderr.trim(), "complained");
    assert_eq!(ran.code, Some(3));
    assert_eq!(ran.ended, Ended::Finished);
    assert_eq!(
        *trees.lock().unwrap(),
        vec![true],
        "one script, in a tree job of its own"
    );
}
