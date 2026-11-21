//! `commands::extensions`: what the window asks of a running extension command, and its grants.

use flashrail_core::action::{ActionCtx, Capability};
use flashrail_core::commands::extensions;
use flashrail_core::exthost::UiEvent;
use flashrail_core::presenter::{Call, DialogAnswer, DialogRequest};

use crate::support::{core_in, Built, EndsHost};

/// A core whose preferences name no hotkey, so starting it arms nothing.
fn quiet_core(temp: &crate::support::DataDir) -> Built {
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "hotkey": { "summon": "", "switcher": "", "capture": "", "captureScreen": "" } }"#,
    )
    .expect("the preferences are written");
    core_in(temp.path())
}

/// Opens a host fixture as `extension`'s command; the session, and a guard that ends the host.
fn open(built: &Built, file: &str, extension: &str) -> (String, EndsHost) {
    let core = built.core;
    let opened = crate::support::within(
        core,
        "the command to open",
        flashrail_core::actions::open_extension_command(
            &ActionCtx::new(core),
            &crate::support::fixture_command(file, extension),
            extension,
            None,
        ),
    )
    .expect("the command opens");
    let ends = EndsHost(core);
    (opened.session.expect("a running command"), ends)
}

/// A handler in a running command is fired and does what it was drawn to do; no host, no session.
#[test]
fn activate_handler() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = quiet_core(&temp);
    let core = built.core;

    assert_eq!(
        core.threads.handle().block_on(extensions::activate_handler(
            core,
            "nobody".into(),
            "h1".into(),
            None
        )),
        Err("no such session: nobody".to_string())
    );

    assert!(core.start(), "the core starts, and with it the window's events");
    let (_s, events) = crate::support::extension_ui(core);
    let (session, _ends) = open(&built, "list-command.js", "fruit");
    let handler = crate::support::next_ui(&events, "the list's first render", |event| match event {
        UiEvent::Render { session: s, ops } if *s == session => {
            let ops = ops.to_string();
            let at = ops.find("\"$handler\":\"")? + "\"$handler\":\"".len();
            ops[at..].split('"').next().map(str::to_string)
        }
        _ => None,
    });

    crate::support::within(
        core,
        "the handler",
        extensions::activate_handler(core, session.clone(), handler, None),
    )
    .expect("the handler ran");
    crate::support::next_ui(&events, "the toast the action shows", |event| match event {
        UiEvent::ShowToast { session: s, title, .. } if *s == session => {
            (title == "Picked Apple").then_some(())
        }
        _ => None,
    });
}

/// A picture beside the extension's code comes back as a data address; a name out of `assets` does not.
#[test]
fn extension_asset() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = quiet_core(&temp);
    let core = built.core;
    let assets = flashrail_core::store::extensions_home(temp.path()).join("pictures").join("assets");
    std::fs::create_dir_all(&assets).expect("the assets folder");
    let png = flashrail_core::capture::Shot {
        pixels: [0, 0, 0, 255].repeat(4),
        width: 2,
        height: 2,
    }
    .to_png()
    .expect("a PNG");
    std::fs::write(assets.join("dot.png"), &png).expect("a picture");

    assert_eq!(
        core.threads.handle().block_on(extensions::extension_asset(
            core,
            "nobody".into(),
            "dot.png".into()
        )),
        Err("no such session: nobody".to_string())
    );

    let (session, _ends) = open(&built, "list-command.js", "pictures");
    let found = crate::support::within(
        core,
        "the picture",
        extensions::extension_asset(core, session.clone(), "dot.png".into()),
    )
    .expect("read")
    .expect("a picture");
    assert!(found.starts_with("data:image/png;base64,"), "{found}");
    assert_eq!(
        crate::support::within(
            core,
            "a climb",
            extensions::extension_asset(core, session, "../../preferences.json".into()),
        ),
        Ok(None)
    );
}

/// Unloading a running command ends it; with no host there is nothing to unload and none is started.
#[test]
fn unload_extension() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = quiet_core(&temp);
    let core = built.core;

    assert_eq!(
        core.threads
            .handle()
            .block_on(extensions::unload_extension(core, "nobody".into())),
        Ok(false)
    );
    assert!(
        core.threads
            .handle()
            .block_on(flashrail_core::host::running_host(&core.host))
            .is_none(),
        "unloading started the extension host"
    );

    let (session, _ends) = open(&built, "list-command.js", "fruit");
    assert_eq!(
        crate::support::within(core, "the unload", extensions::unload_extension(core, session.clone())),
        Ok(true)
    );
    // The host no longer knows the session as anybody's.
    assert_eq!(
        crate::support::within(
            core,
            "the session's owner",
            extensions::extension_asset(core, session.clone(), "dot.png".into()),
        ),
        Err(format!("no such session: {session}"))
    );
}

/// What each extension cost to open, and what its running commands hold.
#[test]
fn extension_resources() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = quiet_core(&temp);
    let core = built.core;

    assert_eq!(
        core.threads
            .handle()
            .block_on(extensions::extension_resources(core))
            .map(|costs| costs.len()),
        Ok(0)
    );

    let (session, _ends) = open(&built, "list-command.js", "fruit");
    // What the window reports once the first screen is drawn.
    core.timings.opening_showed("fruit");
    let costs = crate::support::within(core, "the readings", extensions::extension_resources(core))
        .expect("read");
    let fruit = costs
        .iter()
        .find(|one| one.extension == "fruit")
        .expect("the opened extension is listed");
    assert_eq!(fruit.cold_opens + fruit.warm_opens, 1, "one opening");
    assert_eq!(
        fruit.running.iter().map(|one| one.session.as_str()).collect::<Vec<_>>(),
        vec![session.as_str()]
    );
}

/// The picker opens for a running command and answers what was chosen; for anything else, nothing opens.
#[test]
fn pick_files() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = quiet_core(&temp);
    let core = built.core;

    assert_eq!(
        core.threads
            .handle()
            .block_on(extensions::pick_files(core, "nobody".into(), false, false)),
        Err("that picker does not belong to a running extension".to_string())
    );
    assert!(!built.shell.calls().iter().any(|call| matches!(call, Call::Dialog(_))));

    let (session, _ends) = open(&built, "list-command.js", "fruit");
    let chosen = temp.path().join("chosen.txt");
    built.shell.answer(DialogAnswer::Paths(vec![chosen.clone()]));
    assert_eq!(
        crate::support::within(core, "the picker", extensions::pick_files(core, session, false, true)),
        Ok(vec![chosen.to_string_lossy().into_owned()])
    );
    assert!(built.shell.calls().contains(&Call::Dialog(DialogRequest::PickFiles {
        title: "Choose a file".into(),
        filters: Vec::new(),
        multiple: true,
    })));
}

/// Every extension's grants in plain words; a revoked one is gone from the list and the file.
#[test]
fn extension_grants() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    core.grants
        .grant(core, "raycast/clipboard", &[Capability::ClipboardRead, Capability::ClipboardWrite]);

    let listed = extensions::extension_grants(core);
    let clipboard = listed
        .iter()
        .find(|one| one.extension == "raycast/clipboard")
        .expect("the extension is listed");
    assert_eq!(
        clipboard
            .permissions
            .iter()
            .map(|one| (one.capability.clone(), one.plainly))
            .collect::<Vec<_>>(),
        vec![
            (Capability::ClipboardRead, "read your clipboard, including its history"),
            (Capability::ClipboardWrite, "change what is on your clipboard"),
        ]
    );

    extensions::revoke_extension_grant(core, "raycast/clipboard".into(), Capability::ClipboardRead);
    assert_eq!(core.grants.held("raycast/clipboard"), vec![Capability::ClipboardWrite]);
    assert_eq!(
        flashrail_core::exthost::grants::Grants::open(temp.path()).held("raycast/clipboard"),
        vec![Capability::ClipboardWrite],
        "the revocation is written down"
    );
}

#[test]
fn revoke_extension_grant() {
    extension_grants();
}

/// A form field remembered for one command is read back for that command and no other.
#[test]
fn remember_extension_field() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    extensions::remember_extension_field(
        core,
        "notes".into(),
        "new".into(),
        "title".into(),
        serde_json::json!("Shopping"),
    );
    let fields = extensions::extension_stored_fields(core, "notes".into(), "new".into());
    assert_eq!(fields.get("title"), Some(&serde_json::json!("Shopping")));
    assert!(extensions::extension_stored_fields(core, "notes".into(), "other".into()).is_empty());
}

#[test]
fn extension_stored_fields() {
    remember_extension_field();
}

/// A folder that is not an extension is refused before anything is built.
#[test]
fn install_extension() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let folder = temp.path().join("not-an-extension");
    std::fs::create_dir_all(&folder).expect("a folder");

    let refused = core.threads.handle().block_on(extensions::install_extension(
        core,
        folder.to_string_lossy().into_owned(),
    ));
    let without_a_manifest = format!(
        "No package.json in {}, so this is not an extension.",
        folder.display()
    );
    assert!(
        refused.as_ref().err() == Some(&without_a_manifest)
            || refused.as_ref().err().map(String::as_str) == Some(flashrail_core::extension_install::NO_ESBUILD),
        "{:?}",
        refused.err()
    );
    assert!(!flashrail_core::store::extensions_home(temp.path()).join("not-an-extension").exists());
}
