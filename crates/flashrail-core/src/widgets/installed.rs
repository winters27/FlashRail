//! The extension widgets that are installed: one record per widget, kept in
//! `extensions/widgets.json` beside the command index rather than in it, so
//! root search, aliases and the store's command lists never see a widget.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::extension_install::{Manifest, ManifestWidget, Preference};

/// The least time between two runs of one widget, whatever it declares.
pub const LEAST_INTERVAL_SECS: u64 = 60;

/// Why a widget did not start: a required setting is empty.
pub const SETUP: &str = "Complete setup to see live data.";

/// What a card says when its run wanted a permission it may ask for only when somebody uses it.
pub const NEEDS_PERMISSION: &str = "Needs your permission";

/// One installed widget, as the row and Manage Widgets read it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetRecord {
    /// The card id, `ext:<extension>/<widget>`.
    pub id: String,
    pub extension: String,
    pub extension_title: String,
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The bundle, forward slashes, handed to Node.
    pub entrypoint: String,
    /// How often a shown card may run again, at least [`LEAST_INTERVAL_SECS`].
    pub interval_secs: u64,
    #[serde(default)]
    pub icon: Option<String>,
    /// What `getPreferenceValues()` answers before anybody sets anything.
    #[serde(default)]
    pub preferences: Value,
    /// Every setting, declared: the extension's, then the widget's over them.
    #[serde(default)]
    pub declared: Vec<Preference>,
}

impl WidgetRecord {
    /// The file of the asset `named` in this widget's extension, beside its `widgets` folder.
    pub fn asset(&self, named: &str) -> Option<String> {
        let extension = Path::new(&self.entrypoint).parent()?.parent()?;
        is_plain_relative(named).then(|| {
            let file = extension.join("assets").join(named);
            file.to_string_lossy().replace('\\', "/")
        })
    }

    /// The widget's own picture: its icon's file.
    pub fn picture(&self) -> Option<crate::exthost::view::ExtIcon> {
        use crate::exthost::view::{ExtIcon, ExtIconKind, IconMask};
        Some(ExtIcon {
            kind: ExtIconKind::Image(self.asset(self.icon.as_deref()?)?),
            tint: None,
            mask: IconMask::RoundedRectangle,
            fallback: None,
        })
    }
}

/// The widget index's path under the extensions home.
pub fn index_file(home: &Path) -> PathBuf {
    home.join("widgets.json")
}

/// Every installed widget; a missing or unreadable index is none.
pub fn load(home: &Path) -> Vec<WidgetRecord> {
    std::fs::read_to_string(index_file(home))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes the index whole.
pub fn save(home: &Path, records: &[WidgetRecord]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(records)
        .map_err(|err| format!("could not write the widget index: {err}"))?;
    std::fs::write(index_file(home), format!("{text}\n"))
        .map_err(|err| format!("could not write {}: {err}", index_file(home).display()))
}

/// `existing` with `extension`'s widgets replaced by `installing`, in name order.
pub fn replaced(
    existing: Vec<WidgetRecord>,
    extension: &str,
    installing: Vec<WidgetRecord>,
) -> Vec<WidgetRecord> {
    let mut all: Vec<WidgetRecord> = existing
        .into_iter()
        .filter(|record| record.extension != extension)
        .chain(installing)
        .collect();
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all
}

/// Takes `extension`'s widgets out of the index on disk; answers whether any were there.
pub fn forget(home: &Path, extension: &str) -> Result<bool, String> {
    let existing = load(home);
    let kept = replaced(existing.clone(), extension, Vec::new());
    if kept.len() == existing.len() {
        return Ok(false);
    }
    save(home, &kept)?;
    Ok(true)
}

/// The record for `id`, if that widget is installed.
pub fn find<'a>(records: &'a [WidgetRecord], id: &str) -> Option<&'a WidgetRecord> {
    records.iter().find(|record| record.id == id)
}

/// Raycast's `interval` (`"90s"`, `"10m"`, `"6h"`, `"1d"`) in seconds, floored at
/// [`LEAST_INTERVAL_SECS`]; absent or unreadable is the floor.
pub fn interval_secs(declared: Option<&str>) -> u64 {
    let parsed = declared.map(str::trim).and_then(|text| {
        let unit_at = text.find(|c: char| !c.is_ascii_digit())?;
        let (count, unit) = text.split_at(unit_at);
        let count: u64 = count.parse().ok()?;
        let scale = match unit {
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" => 86_400,
            _ => return None,
        };
        count.checked_mul(scale)
    });
    parsed.unwrap_or(0).max(LEAST_INTERVAL_SECS)
}

/// The record for one widget of `manifest`, its bundle at `entrypoint`.
pub fn record_for(manifest: &Manifest, widget: &ManifestWidget, entrypoint: &Path) -> WidgetRecord {
    let extension_title = manifest
        .title
        .clone()
        .unwrap_or_else(|| manifest.name.clone());
    let declared = declared_preferences(manifest, widget);
    let defaults: serde_json::Map<String, Value> = declared
        .iter()
        .filter_map(|one| one.default.clone().map(|value| (one.name.clone(), value)))
        .collect();
    WidgetRecord {
        id: format!("ext:{}/{}", manifest.name, widget.name),
        extension: manifest.name.clone(),
        extension_title,
        name: widget.name.clone(),
        title: widget.title.clone().unwrap_or_else(|| widget.name.clone()),
        description: widget.description.clone().unwrap_or_default(),
        entrypoint: entrypoint.to_string_lossy().replace('\\', "/"),
        interval_secs: interval_secs(widget.interval.as_deref()),
        icon: widget
            .icon
            .clone()
            .or_else(|| manifest.icon.clone())
            .filter(|named| is_plain_relative(named)),
        preferences: Value::Object(defaults),
        declared,
    }
}

/// The extension's settings, then the widget's own over them by name.
pub fn declared_preferences(manifest: &Manifest, widget: &ManifestWidget) -> Vec<Preference> {
    let mut collected: Vec<Preference> = Vec::new();
    for preference in manifest.preferences.iter().chain(&widget.preferences) {
        match collected.iter_mut().find(|held| held.name == preference.name) {
            Some(held) => *held = preference.clone(),
            None => collected.push(preference.clone()),
        }
    }
    collected
}

fn is_plain_relative(named: &str) -> bool {
    let trimmed = named.trim();
    !trimmed.is_empty()
        && Path::new(trimmed)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        serde_json::from_value(serde_json::json!({
            "name": "pokedex",
            "title": "Pokédex",
            "icon": "icon.png",
            "preferences": [
                {"name": "language", "type": "dropdown", "default": "9", "title": "Language", "required": false},
                {"name": "shiny", "type": "checkbox", "default": false, "title": "Shiny", "required": false}
            ],
            "widgets": [
                {"name": "pokemon-of-the-day", "title": "Pokémon of the Day", "interval": "6h"},
                {"name": "whos-that-pokemon", "title": "Who's That Pokémon?",
                 "preferences": [{"name": "shiny", "type": "checkbox", "default": true, "title": "Shiny", "required": false}]}
            ]
        }))
        .expect("a manifest")
    }

    #[test]
    fn a_manifests_widgets_become_records_with_their_settings_and_interval() {
        let manifest = manifest();
        let day = record_for(
            &manifest,
            &manifest.widgets[0],
            Path::new("C:\\x\\pokedex\\widgets\\pokemon-of-the-day.js"),
        );
        assert_eq!(day.id, "ext:pokedex/pokemon-of-the-day");
        assert_eq!(day.title, "Pokémon of the Day");
        assert_eq!(day.interval_secs, 6 * 3600);
        assert_eq!(day.entrypoint, "C:/x/pokedex/widgets/pokemon-of-the-day.js");
        assert_eq!(day.icon.as_deref(), Some("icon.png"));
        assert_eq!(day.preferences["language"], "9");

        let who = record_for(&manifest, &manifest.widgets[1], Path::new("w.js"));
        assert_eq!(who.interval_secs, LEAST_INTERVAL_SECS, "no interval is the floor");
        assert_eq!(who.preferences["shiny"], true, "the widget's own setting wins");
        assert_eq!(who.declared.len(), 2);
    }

    #[test]
    fn an_interval_reads_raycasts_units_and_never_runs_faster_than_a_minute() {
        assert_eq!(interval_secs(Some("90s")), 90);
        assert_eq!(interval_secs(Some("10s")), LEAST_INTERVAL_SECS);
        assert_eq!(interval_secs(Some("10m")), 600);
        assert_eq!(interval_secs(Some("1d")), 86_400);
        assert_eq!(interval_secs(Some("soon")), LEAST_INTERVAL_SECS);
        assert_eq!(interval_secs(None), LEAST_INTERVAL_SECS);
    }

    #[test]
    fn reinstalling_replaces_only_that_extensions_widgets() {
        let manifest = manifest();
        let one = record_for(&manifest, &manifest.widgets[0], Path::new("a.js"));
        let mut other = one.clone();
        other.extension = "github".into();
        other.id = "ext:github/my-pull-requests".into();
        let merged = replaced(vec![one.clone(), other.clone()], "pokedex", Vec::new());
        assert_eq!(merged, vec![other.clone()]);
        let merged = replaced(merged, "pokedex", vec![one.clone()]);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn a_widgets_picture_is_its_icon_in_its_extensions_assets() {
        use crate::exthost::view::ExtIconKind;
        let record = WidgetRecord {
            entrypoint: "C:/ext/pokedex/widgets/random.js".into(),
            icon: Some("icon.png".into()),
            ..Default::default()
        };
        let picture = record.picture().expect("it names one");
        assert_eq!(
            picture.kind,
            ExtIconKind::Image("C:/ext/pokedex/assets/icon.png".into())
        );
        assert_eq!(record.asset("../../secret.png"), None);
        assert_eq!(WidgetRecord::default().picture(), None);
    }

    #[test]
    fn an_icon_that_climbs_out_of_assets_is_dropped() {
        let mut manifest = manifest();
        manifest.icon = Some("../../secret.png".into());
        let record = record_for(&manifest, &manifest.widgets[0], Path::new("a.js"));
        assert_eq!(record.icon, None);
    }
}
