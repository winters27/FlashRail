//! `quicklinks`: a saved link opened on the core's platform.

pub mod commands {
    use flashrail_core::platform::PlatformCall;
    use flashrail_core::quicklinks::store::{self, Quicklink};

    use crate::support::core_in;

    fn link(id: &str, address: &str, open_with: &str) -> Quicklink {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "link": address, "openWith": open_with,
        }))
        .expect("a quicklink")
    }

    /// The words fill the hole, the platform opens it (with the named program when there is one),
    /// and the use is counted in the core's file.
    #[test]
    fn open_quicklink() {
        let temp = crate::support::data_dir();
        let built = core_in(temp.path());
        let core = built.core;
        let file = store::path(&store::data_dir(core));
        store::save(
            &file,
            &[
                link("docs", "https://docs.example.org/?q={query}", ""),
                link("editor", "https://editor.example.org/", "notepad"),
            ],
        )
        .expect("the links are saved");

        assert_eq!(
            flashrail_core::quicklinks::commands::open_quicklink(core, "docs".into(), "flashrail".into()),
            Ok("https://docs.example.org/?q=flashrail".to_string())
        );
        assert_eq!(
            flashrail_core::quicklinks::commands::open_quicklink(core, "editor".into(), String::new()),
            Ok("https://editor.example.org/".to_string())
        );
        assert_eq!(
            built.platform.calls(),
            vec![
                PlatformCall::Open {
                    target: "https://docs.example.org/?q=flashrail".into(),
                    with: None
                },
                PlatformCall::Open {
                    target: "https://editor.example.org/".into(),
                    with: Some("notepad".into())
                },
            ]
        );
        assert_eq!(store::load(&file)[0].uses, 1, "the use is counted");
        assert_eq!(
            flashrail_core::quicklinks::commands::open_quicklink(core, "gone".into(), String::new()),
            Err("That quicklink no longer exists".to_string())
        );
    }

    use flashrail_core::core::Core;
    use flashrail_core::presenter::{Call, DialogAnswer, DialogRequest, Filter};
    use flashrail_core::quicklinks::commands as quicklinks;

    fn saved(core: &'static Core, links: &[Quicklink]) {
        store::save(&store::path(&store::data_dir(core)), links).expect("the links are saved");
    }

    fn ids(links: &[Quicklink]) -> Vec<String> {
        links.iter().map(|it| it.id.clone()).collect()
    }

    /// The ids the search index holds as quicklinks.
    fn indexed(core: &'static Core) -> Vec<String> {
        core.registry.index().quicklinks.iter().map(|it| it.id.clone()).collect()
    }

    /// Every scan's count from now on, so a case can wait for the scan a save ends with.
    fn scanned(core: &'static Core) -> (flashrail_core::bus::Subscription, std::sync::mpsc::Receiver<usize>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let subscription = core.bus.subscribe::<flashrail_core::RegistryUpdated>(move |total| {
            let _ = tx.lock().unwrap().send(*total);
        });
        (subscription, rx)
    }

    /// What is saved, as it was saved.
    #[test]
    fn list_quicklinks() {
        let temp = crate::support::data_dir();
        let core = core_in(temp.path()).core;
        saved(core, &[link("a", "https://a.example.org/", ""), link("b", "https://b.example.org/", "")]);

        assert_eq!(ids(&quicklinks::list_quicklinks(core)), vec!["a", "b"]);
    }

    /// A new one gets an id and goes first; an edit keeps the history the form never sees; each save rescans.
    #[test]
    fn save_quicklink() {
        let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
        let temp = crate::support::data_dir();
        let core = core_in(temp.path()).core;
        let mut old = link("a", "https://a.example.org/", "");
        old.uses = 7;
        saved(core, &[old]);
        let (_scanning, scans) = scanned(core);

        let after = quicklinks::save_quicklink(core, link("", "https://new.example.org/", "")).expect("saved");
        assert_eq!(after.len(), 2);
        assert!(!after[0].id.is_empty(), "the new one has an id");
        assert_eq!(after[0].link, "https://new.example.org/");

        let edited = quicklinks::save_quicklink(core, link("a", "https://a.example.org/edited", "")).expect("saved");
        let a = edited.iter().find(|it| it.id == "a").expect("still there");
        assert_eq!((a.link.as_str(), a.uses), ("https://a.example.org/edited", 7));
        assert_eq!(store::load(&store::path(&store::data_dir(core))), edited, "and on disk");

        for _ in 0..2 {
            scans.recv_timeout(std::time::Duration::from_secs(120)).expect("each save rescans");
        }
    }

    /// One goes, and what is left comes back and is on disk.
    #[test]
    fn delete_quicklink() {
        let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
        let temp = crate::support::data_dir();
        let core = core_in(temp.path()).core;
        saved(core, &[link("a", "https://a.example.org/", ""), link("b", "https://b.example.org/", "")]);
        let (_scanning, scans) = scanned(core);

        let left = quicklinks::delete_quicklink(core, "a".into()).expect("deleted");

        assert_eq!(ids(&left), vec!["b"]);
        assert_eq!(ids(&store::load(&store::path(&store::data_dir(core)))), vec!["b"]);
        scans.recv_timeout(std::time::Duration::from_secs(120)).expect("the delete rescans");
    }

    /// Only a scheme an allowance would open is offered; the web and the refused are not.
    #[test]
    fn quicklink_scheme_to_allow() {
        assert_eq!(quicklinks::quicklink_scheme_to_allow("notion://page/1".into()), Some("notion".to_string()));
        assert_eq!(quicklinks::quicklink_scheme_to_allow("https://example.org/".into()), None);
        assert_eq!(quicklinks::quicklink_scheme_to_allow("javascript:alert(1)".into()), None);
    }

    /// Nothing to export is said without a dialog; otherwise the file lands where the picker answered.
    #[test]
    fn export_quicklinks() {
        let temp = crate::support::data_dir();
        let built = core_in(temp.path());
        let core = built.core;

        let runtime = core.threads.handle();
        assert_eq!(
            runtime.block_on(quicklinks::export_quicklinks(core)),
            Err("There are no quicklinks to export.".to_string())
        );
        assert!(built.shell.calls().is_empty(), "no dialog");

        saved(core, &[link("docs", "https://docs.example.org/", "")]);
        let out = temp.path().join("links.json");
        built.shell.answer(DialogAnswer::Paths(vec![out.clone()]));
        assert_eq!(
            runtime.block_on(quicklinks::export_quicklinks(core)),
            Ok(Some(out.to_string_lossy().into_owned()))
        );
        assert!(std::fs::read_to_string(&out).expect("written").contains("https://docs.example.org/"));
        assert_eq!(
            built.shell.calls(),
            vec![
                // The launcher put away first, then the picker, unowned (SECTION-CS3 6).
                Call::Dismiss(flashrail_core::presenter::Dismiss::Restore),
                Call::Dialog(DialogRequest::SaveFile {
                    title: "Export quicklinks".into(),
                    file_name: Some("quicklinks.json".into()),
                    filters: vec![Filter {
                        name: "Quicklinks".into(),
                        extensions: vec!["json".into()]
                    }],
                })
            ]
        );
    }

    /// A picked file is folded into what is here and reaches the index; a cancelled picker changes nothing.
    #[test]
    fn import_quicklinks() {
        let temp = crate::support::data_dir();
        let built = core_in(temp.path());
        let core = built.core;
        saved(core, &[link("docs", "https://docs.example.org/", "")]);
        let file = temp.path().join("incoming.json");
        std::fs::write(&file, r#"[{ "name": "Maps", "link": "https://maps.example.org/?q={query}" }]"#)
            .expect("the file to import");

        assert!(
            matches!(core.threads.handle().block_on(quicklinks::import_quicklinks(core)), Ok(None)),
            "the picker was cancelled"
        );

        built.shell.answer(DialogAnswer::Paths(vec![file]));
        let summary = core
            .threads
            .handle()
            .block_on(quicklinks::import_quicklinks(core))
            .expect("imported")
            .expect("a summary");
        assert_eq!(summary.added, 1);
        assert_eq!(store::load(&store::path(&store::data_dir(core))).len(), 2);
        assert_eq!(indexed(core).len(), 2, "the index has both");
    }
}
