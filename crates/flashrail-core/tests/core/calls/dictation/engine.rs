//! `dictation::engine`: checking that a whisper.cpp build takes Flashrail's options.

use std::path::Path;

/// Every option Flashrail starts the server with.
fn flags() -> Vec<String> {
    flashrail_core::dictation::server::server_args(Path::new("model.bin"), 1, 1)
        .into_iter()
        .filter(|arg| arg.starts_with('-'))
        .collect()
}

/// `--help` is asked of the build through the function the check is handed,
/// both of its streams are read, and a build that no longer names one of the
/// options is refused by name.
#[test]
fn probe() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let start: flashrail_core::bounded::SharedStart = std::sync::Arc::new(move |spec: &flashrail_core::helper::Spec,
                                                                         tree: Option<&flashrail_core::job::Job>| {
        seen.lock().unwrap().push(
            spec.arguments()
                .iter()
                .map(|one| one.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
        );
        core.spawn_helper(spec, tree)
    });

    let flags = flags();
    let (first, rest) = flags.split_at(flags.len() / 2);
    let whole = temp.path().join("whisper-server.cmd");
    std::fs::write(
        &whole,
        format!(
            "@echo usage: whisper-server {}\r\n@echo {} 1>&2\r\n",
            first.join(" "),
            rest.join(" ")
        ),
    )
    .expect("a stand-in build");
    let run = |exe: &Path| {
        core.threads
            .handle()
            .block_on(flashrail_core::dictation::engine::probe(start.clone(), exe))
    };

    assert!(run(&whole).is_ok(), "a build naming every option passes");
    assert_eq!(*asked.lock().unwrap(), vec![vec!["--help".to_string()]]);

    let dropped = flags.last().expect("an option").clone();
    let older = temp.path().join("older.cmd");
    std::fs::write(
        &older,
        format!("@echo usage: whisper-server {}\r\n", flags[..flags.len() - 1].join(" ")),
    )
    .expect("a stand-in build missing an option");
    let refused = run(&older).expect_err("a build missing an option is refused");
    assert!(refused.to_string().contains(&dropped), "{refused}");
}
