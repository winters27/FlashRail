//! The last complete card of each extension widget, kept on disk so the row shows it from the
//! first summon after a restart: the ops that rebuild the card's tree, and when the run that drew
//! it finished. One file per card under `<data>/widgets/`; uninstalling an extension removes its
//! files.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A kept card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    /// Milliseconds since the Unix epoch when the run that drew it finished.
    pub checked_at_ms: u64,
    /// The ops that rebuild its tree ([`crate::exthost::view::ViewTree::to_ops`]).
    pub ops: Value,
}

/// The folder kept cards live in.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("widgets")
}

/// The file the card `id` (`ext:<extension>/<widget>`) is kept in, or `None` for an id that is
/// not an extension card's.
pub fn file(data_dir: &Path, id: &str) -> Option<PathBuf> {
    let (extension, widget) = crate::widgets::row::extension_of(id)?;
    let safe = |name: &str| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            && !name.starts_with('.')
    };
    (safe(extension) && safe(widget))
        .then(|| folder(data_dir).join(format!("{extension}__{widget}.json")))
}

/// Keeps `saved` as the card `id`.
pub fn save(data_dir: &Path, id: &str, saved: &Saved) -> Result<(), String> {
    let path = file(data_dir, id).ok_or_else(|| format!("{id} is not a widget card"))?;
    std::fs::create_dir_all(folder(data_dir))
        .map_err(|err| format!("could not make the widgets folder: {err}"))?;
    let text = serde_json::to_string(saved).map_err(|err| err.to_string())?;
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, text).map_err(|err| format!("could not keep {id}: {err}"))?;
    std::fs::rename(&partial, &path).map_err(|err| format!("could not keep {id}: {err}"))
}

/// The kept card `id`, if there is a readable one.
pub fn load(data_dir: &Path, id: &str) -> Option<Saved> {
    let text = std::fs::read_to_string(file(data_dir, id)?).ok()?;
    serde_json::from_str(&text).ok()
}

/// Removes every kept card of `extension`.
pub fn forget(data_dir: &Path, extension: &str) {
    let prefix = format!("{extension}__");
    let Ok(entries) = std::fs::read_dir(folder(data_dir)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exthost::view::ViewTree;
    use serde_json::json;

    #[test]
    fn a_card_kept_and_read_back_rebuilds_the_same_card() {
        let dir = tempfile::tempdir().unwrap();
        let mut tree = ViewTree::new();
        tree.apply_value(&json!([
            { "op": "create", "id": 1, "$t": "Widget.Stats", "props": { "isLoading": false } },
            { "op": "create", "id": 2, "$t": "Widget.Stats.Item", "props": { "title": "Stars", "value": "12" } },
            { "op": "create", "id": 3, "$t": "Widget.Stats.Item", "props": { "title": "Forks", "value": "3" } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 },
            { "op": "append", "parent": 1, "child": 3 }
        ]))
        .unwrap();
        let saved = Saved {
            checked_at_ms: 1_765_000_000_000,
            ops: tree.to_ops(),
        };
        save(dir.path(), "ext:github/repo-stats", &saved).unwrap();
        let back = load(dir.path(), "ext:github/repo-stats").expect("kept");
        assert_eq!(back, saved);
        let mut rebuilt = ViewTree::new();
        rebuilt.apply_value(&back.ops).unwrap();
        let card = crate::widgets::card::of_tree(&rebuilt, "Repo", false).unwrap();
        let crate::widgets::card::Template::Stats(stats) = card.template else {
            panic!("not stats");
        };
        assert_eq!(
            stats.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
            vec!["Stars", "Forks"],
            "children keep their order"
        );
    }

    #[test]
    fn forgetting_an_extension_removes_only_its_cards() {
        let dir = tempfile::tempdir().unwrap();
        let saved = Saved {
            checked_at_ms: 1,
            ops: json!([]),
        };
        save(dir.path(), "ext:pokedex/random", &saved).unwrap();
        save(dir.path(), "ext:pokedex-plus/random", &saved).unwrap();
        forget(dir.path(), "pokedex");
        assert!(load(dir.path(), "ext:pokedex/random").is_none());
        assert!(load(dir.path(), "ext:pokedex-plus/random").is_some());
        assert!(file(dir.path(), "ext:../x").is_none(), "no way out of the folder");
    }
}
