//! Windows' settings search cache (`SettingsCache.txt`), parsed (SECTION-CS2 6.3).
//!
//! A JSON array of entries. Two shapes exist on one PC: the older cache wraps every value,
//! inside `SettingPaths` too, as `{"Type": n, "Value": v}` and ends each id with
//! `.settingcontent-ms`; the newer writes plain values and holds one stray string among the
//! entries. Both read alike here. Classic entries and the Windows Security and command hosts are
//! skipped (those rows stay built-in), as is an entry with no name or a name still an `@`
//! reference.

use serde_json::Value;

use super::Refused;

/// Fewer entries than this kept: the file is not the cache known.
pub const LEAST_ENTRIES: usize = 500;

/// The hosts whose entries stay built-in: Windows Security, and Control Panel itself.
const BUILT_IN_HOSTS: [&str; 2] = [
    "{6E6DDBCB-9C89-434B-A994-D5F22239523B}",
    "{12B1697E-D3A0-4DBC-B568-CCF64A3F934D}",
];

/// One Settings entry of the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Windows' id (`System.ParsingName`), without `.settingcontent-ms`.
    pub id: Box<str>,
    /// `System.Comment`: the name Windows shows.
    pub name: Box<str>,
    /// `System.HighKeywords`: `;`-separated.
    pub keywords: Box<str>,
    /// Page ids in `SettingPaths` order, then the top-level `System.Setting.PageID`.
    pub pages: Vec<Box<str>>,
}

/// A value with its `{"Type": n, "Value": v}` wrapper taken off.
fn plain(value: &Value) -> &Value {
    match value {
        Value::Object(map)
            if map.len() == 2 && map.contains_key("Type") && map.contains_key("Value") =>
        {
            plain(&map["Value"])
        }
        other => other,
    }
}

fn text<'a>(entry: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    entry.get(key).map(plain).and_then(Value::as_str)
}

/// Every Settings entry of the cache's bytes, with no bound on how few.
pub fn entries(bytes: &[u8]) -> Result<Vec<Entry>, Refused> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let data: Value = serde_json::from_slice(bytes)
        .map_err(|e| Refused(format!("the cache does not parse: {e}")))?;
    let Value::Array(all) = data else {
        return Err(Refused::new("the cache is not a JSON array"));
    };
    let mut out = Vec::new();
    for element in &all {
        let Value::Object(entry) = element else {
            continue;
        };
        let Some(id) = text(entry, "System.ParsingName") else {
            continue;
        };
        let id = id.strip_suffix(".settingcontent-ms").unwrap_or(id);
        let lower = id.to_ascii_lowercase();
        if lower.starts_with("classic_") || lower.starts_with("aaa_classic_") {
            continue;
        }
        if text(entry, "System.Setting.HostID").is_some_and(|host| BUILT_IN_HOSTS.contains(&host)) {
            continue;
        }
        let Some(name) =
            text(entry, "System.Comment").filter(|n| !n.is_empty() && !n.starts_with('@'))
        else {
            continue;
        };
        let mut pages: Vec<Box<str>> = Vec::new();
        if let Some(Value::Array(paths)) = entry.get("SettingPaths").map(plain) {
            for path in paths {
                if let Value::Object(path) = plain(path) {
                    if let Some(page) = text(path, "System.Setting.PageID") {
                        if !pages.iter().any(|p| &**p == page) {
                            pages.push(page.into());
                        }
                    }
                }
            }
        }
        if let Some(page) = text(entry, "System.Setting.PageID") {
            if !pages.iter().any(|p| &**p == page) {
                pages.push(page.into());
            }
        }
        out.push(Entry {
            id: id.into(),
            name: name.into(),
            keywords: text(entry, "System.HighKeywords").unwrap_or("").into(),
            pages,
        });
    }
    Ok(out)
}

/// The cache's Settings entries; `Refused` when fewer than [`LEAST_ENTRIES`] are kept.
pub fn parse_cache(bytes: &[u8]) -> Result<Vec<Entry>, Refused> {
    let kept = entries(bytes)?;
    if kept.len() < LEAST_ENTRIES {
        return Err(Refused(format!(
            "only {} entries in the cache, fewer than {LEAST_ENTRIES}",
            kept.len()
        )));
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R1: both cache shapes parse alike. The wrapped fixture's first entry is one of the older
    /// cache's own, copied verbatim; the plain one holds a stray string; a Classic entry and an
    /// `@` name are skipped.
    #[test]
    fn both_cache_shapes_parse_alike() {
        let wrapped = r#"[
 {"System.ParsingName":{"Type":12,"Value":"AAA_BatterySaver_UsagePage_AppsBreakdown.settingcontent-ms"},"System.Setting.FontFamily":{"Type":12,"Value":"Segoe Fluent Icons"},"System.Setting.Glyph":{"Type":12,"Value":""},"SettingPaths":[{"System.Setting.PageID":{"Type":12,"Value":"SettingsPagePowerAndBattery"},"System.Setting.GroupID":{"Type":12,"Value":"BatterySaver_UsagePage_AppsBreakdown"}}],"System.Comment":{"Type":12,"Value":"Customize app background activity"},"System.HighKeywords":{"Type":12,"Value":"batteries;save battery;app battery;app power"}},
 {"System.ParsingName":{"Type":12,"Value":"AAA_Display.settingcontent-ms"},"SettingPaths":[{"System.Setting.PageID":{"Type":12,"Value":"SettingsPagePCSystemDisplay"}}],"System.Setting.PageID":{"Type":12,"Value":"SettingsPageTop"},"System.Comment":{"Type":12,"Value":"Display"}},
 {"System.ParsingName":{"Type":12,"Value":"AAA_Night.settingcontent-ms"},"SettingPaths":[{"System.Setting.PageID":{"Type":12,"Value":"SettingsPagePCSystemDisplay"}}],"System.Comment":{"Type":12,"Value":"Night light"},"System.HighKeywords":{"Type":12,"Value":"blue light"}},
 {"System.ParsingName":{"Type":12,"Value":"Classic_{X}.settingcontent-ms"},"System.Comment":{"Type":12,"Value":"Old"}},
 {"System.ParsingName":{"Type":12,"Value":"AAA_Unnamed.settingcontent-ms"},"System.Comment":{"Type":12,"Value":"@shell32.dll,-1"}}
]"#;
        let flat = r#"[
 "{5E413C81-F6EF-0BC7-9615-AEEC6C8D81BA}",
 {"System.ParsingName":"AAA_BatterySaver_UsagePage_AppsBreakdown","SettingPaths":[{"System.Setting.PageID":"SettingsPagePowerAndBattery","System.Setting.GroupID":"BatterySaver_UsagePage_AppsBreakdown"}],"System.Comment":"Customize app background activity","System.HighKeywords":"batteries;save battery;app battery;app power"},
 {"System.ParsingName":"AAA_Display","SettingPaths":[{"System.Setting.PageID":"SettingsPagePCSystemDisplay"}],"System.Setting.PageID":"SettingsPageTop","System.Comment":"Display"},
 {"System.ParsingName":"AAA_Night","SettingPaths":[{"System.Setting.PageID":"SettingsPagePCSystemDisplay"}],"System.Comment":"Night light","System.HighKeywords":"blue light"},
 {"System.ParsingName":"aaa_classic_{Y}","System.Comment":"Old"},
 {"System.ParsingName":"Defender_Threat","System.Setting.HostID":"{6E6DDBCB-9C89-434B-A994-D5F22239523B}","System.Comment":"Virus & threat protection"}
]"#;
        let a = entries(wrapped.as_bytes()).expect("the wrapped cache");
        let b = entries(flat.as_bytes()).expect("the plain cache");
        assert_eq!(a, b);
        assert_eq!(a.len(), 3, "{a:?}");
        assert_eq!(&*a[0].id, "AAA_BatterySaver_UsagePage_AppsBreakdown");
        assert_eq!(
            a[1].pages.iter().map(|p| &**p).collect::<Vec<_>>(),
            ["SettingsPagePCSystemDisplay", "SettingsPageTop"],
            "SettingPaths first, then the top-level page"
        );
        assert!(
            parse_cache(flat.as_bytes()).is_err(),
            "three entries passed as a cache"
        );
    }
}
