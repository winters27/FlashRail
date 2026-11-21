//! `dictation::server`: the local whisper.cpp server the core keeps.

/// The server is the engine installed in the core's data folder, loading the
/// model downloaded there, started through the core. One that ends before it
/// answers is refused with what it said on its error stream, and nothing is
/// left running.
#[test]
fn ensure() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;
    let ensure = || {
        core.threads
            .handle()
            .block_on(core.whisper.ensure(core, "base.en"))
            .map(|_lease| ())
    };

    let missing = ensure().expect_err("no engine is installed");
    assert!(
        missing.to_string().contains("not installed"),
        "{missing}"
    );

    let root = flashrail_core::dictation::engine::engines_dir(core);
    let exe = root.join("1.0.0").join(flashrail_core::dictation::engine::ENTRY);
    std::fs::create_dir_all(exe.parent().unwrap()).expect("the build's folder");
    // A program that refuses the server's first option on its error stream.
    let node = flashrail_core::host::node(core).expect("Node, which the repository fetches");
    std::fs::hard_link(&node, &exe)
        .or_else(|_| std::fs::copy(&node, &exe).map(drop))
        .expect("a stand-in server");
    flashrail_core::dictation::engine::set_active_in(&root, "1.0.0").expect("the build marked active");

    let no_model = ensure().expect_err("the model is not downloaded");
    assert!(no_model.to_string().contains("base.en"), "{no_model}");

    let model = flashrail_core::dictation::assets::model_path(core, "base.en").expect("a known model");
    std::fs::create_dir_all(model.parent().unwrap()).expect("the models' folder");
    std::fs::write(&model, b"not a model").expect("a stand-in model");

    let refused = ensure().expect_err("a server that ends at once is refused");
    let said = refused.to_string();
    assert!(said.contains("exited immediately"), "{said}");
    assert!(
        said.contains("bad option: -m"),
        "the error carries what the server said: {said}"
    );
    assert!(!core.whisper.is_running(), "nothing is left running");
}
