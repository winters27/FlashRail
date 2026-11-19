//! `snippets::commands`: an export asks the presenter where to write, and writes there.

use sill_core::presenter::{Call, DialogAnswer, DialogRequest, Filter};
use sill_core::snippets::store::Snippet;

use crate::support::core_in;

/// The picker is asked with the export's name and kind, and the file lands where it answered.
#[test]
fn export() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let snippet: Snippet = serde_json::from_value(serde_json::json!({
        "id": "sig",
        "name": "Signature",
        "keyword": ";sig",
        "content": "Best wishes, Sill",
    }))
    .expect("a snippet");
    sill_core::snippets::store::save(&temp.path().join("snippets.json"), &[snippet])
        .expect("the snippets are saved");

    let out = temp.path().join("chosen.json");
    built.shell.answer(DialogAnswer::Paths(vec![out.clone()]));
    assert_eq!(
        sill_core::snippets::commands::export(built.core),
        Ok(Some(out.to_string_lossy().into_owned()))
    );
    assert!(
        std::fs::read_to_string(&out)
            .expect("the export is written")
            .contains("Best wishes, Sill"),
        "the export holds the snippet"
    );

    assert_eq!(
        sill_core::snippets::commands::export(built.core),
        Ok(None),
        "a cancelled picker writes nothing and is no failure"
    );
    let asked = DialogRequest::SaveFile {
        title: "Export snippets".into(),
        file_name: Some("snippets.json".into()),
        filters: vec![Filter {
            name: "Snippets".into(),
            extensions: vec!["json".into()],
        }],
    };
    assert_eq!(
        built.shell.calls(),
        vec![Call::Dialog(asked.clone()), Call::Dialog(asked)]
    );
}
