//! `quicklinks`: a saved link opened on the core's platform.

pub mod commands {
    use sill_core::platform::PlatformCall;
    use sill_core::quicklinks::store::{self, Quicklink};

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
            sill_core::quicklinks::commands::open_quicklink(core, "docs".into(), "sill".into()),
            Ok("https://docs.example.org/?q=sill".to_string())
        );
        assert_eq!(
            sill_core::quicklinks::commands::open_quicklink(core, "editor".into(), String::new()),
            Ok("https://editor.example.org/".to_string())
        );
        assert_eq!(
            built.platform.calls(),
            vec![
                PlatformCall::Open {
                    target: "https://docs.example.org/?q=sill".into(),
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
            sill_core::quicklinks::commands::open_quicklink(core, "gone".into(), String::new()),
            Err("That quicklink no longer exists".to_string())
        );
    }
}
