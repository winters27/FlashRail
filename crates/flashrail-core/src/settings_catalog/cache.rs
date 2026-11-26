//! Windows' settings search cache (`SettingsCache.txt`), parsed (SECTION-CS2 6.3).
//!
//! A JSON array of entries. Two shapes exist on one PC: the older cache wraps every value,
//! inside `SettingPaths` too, as `{"Type": n, "Value": v}` and ends each id with
//! `.settingcontent-ms`; the newer writes plain values and holds one stray string among the
//! entries. Both read alike here. Classic entries and the Windows Security and command hosts are
//! skipped (those rows stay built-in), as is an entry with no name or a name still an `@`
//! reference.
//!
//! The bytes are read straight into the few fields an entry keeps, one entry at a time, each
//! text borrowed from the bytes where it holds no escape and every other value skipped unread
//! (CHECK-DELTA-DIFF-CS2 m5): a tree of every value of a 650 KB cache is thousands of small
//! allocations, which the allocator keeps after they are freed.

use std::borrow::Cow;
use std::fmt;

use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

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

/// A value of a shape a reader does not take (a number, a list where a text belongs): read past
/// and taken as nothing, as a tree's `as_str` would answer.
macro_rules! nothing_else {
    ($nothing:expr) => {
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok($nothing)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok($nothing)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok($nothing)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok($nothing)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok($nothing)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok($nothing)
        }
    };
}

/// The keys an entry is read by; any other is skipped.
enum Key {
    Id,
    Name,
    Keywords,
    Host,
    Page,
    Paths,
    /// A wrapper's value.
    Value,
    Other,
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Key, D::Error> {
        struct Named;
        impl Visitor<'_> for Named {
            type Value = Key;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a key")
            }
            fn visit_str<E>(self, key: &str) -> Result<Key, E> {
                Ok(match key {
                    "System.ParsingName" => Key::Id,
                    "System.Comment" => Key::Name,
                    "System.HighKeywords" => Key::Keywords,
                    "System.Setting.HostID" => Key::Host,
                    "System.Setting.PageID" => Key::Page,
                    "SettingPaths" => Key::Paths,
                    "Value" => Key::Value,
                    _ => Key::Other,
                })
            }
        }
        deserializer.deserialize_str(Named)
    }
}

/// A text value, plain or in its wrapper; any other value is no text.
#[derive(Default)]
struct Text<'a>(Option<Cow<'a, str>>);

impl<'de> Deserialize<'de> for Text<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Text<'de>, D::Error> {
        struct Texts;
        impl<'de> Visitor<'de> for Texts {
            type Value = Text<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a text")
            }
            fn visit_borrowed_str<E>(self, text: &'de str) -> Result<Text<'de>, E> {
                Ok(Text(Some(Cow::Borrowed(text))))
            }
            // A text with an escape, unescaped into the reader's scratch space.
            fn visit_str<E>(self, text: &str) -> Result<Text<'de>, E> {
                Ok(Text(Some(Cow::Owned(text.to_string()))))
            }
            fn visit_string<E>(self, text: String) -> Result<Text<'de>, E> {
                Ok(Text(Some(Cow::Owned(text))))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Text<'de>, A::Error> {
                let mut held = Text(None);
                while let Some(key) = map.next_key::<Key>()? {
                    match key {
                        Key::Value => held = map.next_value()?,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(held)
            }
            nothing_else!(Text(None));
        }
        deserializer.deserialize_any(Texts)
    }
}

/// `SettingPaths`' page ids, in order: a list of paths, or the list in its wrapper.
#[derive(Default)]
struct Paths<'a>(Vec<Cow<'a, str>>);

impl<'de> Deserialize<'de> for Paths<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Paths<'de>, D::Error> {
        struct List;
        impl<'de> Visitor<'de> for List {
            type Value = Paths<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("setting paths")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Paths<'de>, A::Error> {
                let mut pages = Vec::new();
                while let Some(PathPage(Text(page))) = seq.next_element()? {
                    pages.extend(page);
                }
                Ok(Paths(pages))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Paths<'de>, A::Error> {
                let mut held = Paths::default();
                while let Some(key) = map.next_key::<Key>()? {
                    match key {
                        Key::Value => held = map.next_value()?,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(held)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Paths<'de>, E> {
                Ok(Paths::default())
            }
            fn visit_i64<E>(self, _: i64) -> Result<Paths<'de>, E> {
                Ok(Paths::default())
            }
            fn visit_u64<E>(self, _: u64) -> Result<Paths<'de>, E> {
                Ok(Paths::default())
            }
            fn visit_f64<E>(self, _: f64) -> Result<Paths<'de>, E> {
                Ok(Paths::default())
            }
            fn visit_unit<E>(self) -> Result<Paths<'de>, E> {
                Ok(Paths::default())
            }
            fn visit_str<E>(self, _: &str) -> Result<Paths<'de>, E> {
                Ok(Paths::default())
            }
        }
        deserializer.deserialize_any(List)
    }
}

/// One path's page id: the path's `System.Setting.PageID`, or that of the path in its wrapper.
struct PathPage<'a>(Text<'a>);

impl<'de> Deserialize<'de> for PathPage<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<PathPage<'de>, D::Error> {
        struct One;
        impl<'de> Visitor<'de> for One {
            type Value = PathPage<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a setting path")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<PathPage<'de>, A::Error> {
                let mut page = Text(None);
                while let Some(key) = map.next_key::<Key>()? {
                    match key {
                        Key::Page => page = map.next_value()?,
                        Key::Value => page = map.next_value::<PathPage>()?.0,
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(PathPage(page))
            }
            fn visit_str<E>(self, _: &str) -> Result<PathPage<'de>, E> {
                Ok(PathPage(Text(None)))
            }
            nothing_else!(PathPage(Text(None)));
        }
        deserializer.deserialize_any(One)
    }
}

/// One element of the cache as read: an entry's fields, or nothing for a stray value.
#[derive(Default)]
struct Raw<'a> {
    id: Text<'a>,
    name: Text<'a>,
    keywords: Text<'a>,
    host: Text<'a>,
    page: Text<'a>,
    paths: Paths<'a>,
}

impl<'de> Deserialize<'de> for Raw<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Raw<'de>, D::Error> {
        struct Element;
        impl<'de> Visitor<'de> for Element {
            type Value = Raw<'de>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a cache entry")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Raw<'de>, A::Error> {
                let mut raw = Raw::default();
                while let Some(key) = map.next_key::<Key>()? {
                    match key {
                        Key::Id => raw.id = map.next_value()?,
                        Key::Name => raw.name = map.next_value()?,
                        Key::Keywords => raw.keywords = map.next_value()?,
                        Key::Host => raw.host = map.next_value()?,
                        Key::Page => raw.page = map.next_value()?,
                        Key::Paths => raw.paths = map.next_value()?,
                        Key::Value | Key::Other => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(raw)
            }
            // The newer cache's one stray string among its entries.
            fn visit_str<E>(self, _: &str) -> Result<Raw<'de>, E> {
                Ok(Raw::default())
            }
            nothing_else!(Raw::default());
        }
        deserializer.deserialize_any(Element)
    }
}

impl Raw<'_> {
    /// The entry this element is, when it is a Settings entry the live read takes.
    fn entry(self) -> Option<Entry> {
        let id = self.id.0?;
        let id = id.strip_suffix(".settingcontent-ms").unwrap_or(&id);
        let lower = id.to_ascii_lowercase();
        if lower.starts_with("classic_") || lower.starts_with("aaa_classic_") {
            return None;
        }
        if self
            .host
            .0
            .as_deref()
            .is_some_and(|host| BUILT_IN_HOSTS.contains(&host))
        {
            return None;
        }
        let name = self
            .name
            .0
            .filter(|n| !n.is_empty() && !n.starts_with('@'))?;
        let mut pages: Vec<Box<str>> = Vec::new();
        for page in self.paths.0.into_iter().chain(self.page.0) {
            if !pages.iter().any(|p| **p == *page) {
                pages.push(page.into());
            }
        }
        Some(Entry {
            id: id.into(),
            name: name.into(),
            keywords: self.keywords.0.unwrap_or_default().into(),
            pages,
        })
    }
}

/// The cache's entries, each made an [`Entry`] as it is read.
struct All(Vec<Entry>);

impl<'de> Deserialize<'de> for All {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<All, D::Error> {
        struct Array;
        impl<'de> Visitor<'de> for Array {
            type Value = All;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON array of entries")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<All, A::Error> {
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(raw) = seq.next_element::<Raw>()? {
                    out.extend(raw.entry());
                }
                Ok(All(out))
            }
        }
        deserializer.deserialize_seq(Array)
    }
}

/// Every Settings entry of the cache's bytes, with no bound on how few.
pub fn entries(bytes: &[u8]) -> Result<Vec<Entry>, Refused> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let All(out) = serde_json::from_slice(bytes)
        .map_err(|e| Refused(format!("the cache does not parse: {e}")))?;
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
 {"System.ParsingName":{"Type":12,"Value":"AAA_BatterySaver_UsagePage_AppsBreakdown.settingcontent-ms"},"System.Setting.FontFamily":{"Type":12,"Value":"Segoe Fluent Icons"},"System.Setting.Glyph":{"Type":12,"Value":""},"SettingPaths":[{"System.Setting.PageID":{"Type":12,"Value":"SettingsPagePowerAndBattery"},"System.Setting.GroupID":{"Type":12,"Value":"BatterySaver_UsagePage_AppsBreakdown"}}],"System.Comment":{"Type":12,"Value":"Customize app background activity"},"System.HighKeywords":{"Type":12,"Value":"batteries;save battery;app battery;app power"}},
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

    /// m5: a value of a shape the reader does not take is read past as the tree's `as_str`
    /// would answer it: a number where a name belongs is no name, values of every kind in the
    /// fields not kept are skipped, a wrapped `SettingPaths` list and an escaped text read whole.
    #[test]
    fn values_of_other_shapes_are_read_past() {
        let odd = r#"[
 {"System.ParsingName":"AAA_Number","System.Comment":7},
 {"System.ParsingName":"AAA_Kept","System.Setting.Glyph":"","X":[1,{"a":null},true,2.5],"Y":{"Type":1,"Value":[3]},"SettingPaths":{"Type":13,"Value":[{"System.Setting.PageID":{"Type":12,"Value":"PageA"}},"stray",{"Other":1}]},"System.Comment":"Tab\tname","System.HighKeywords":null},
 7,
 null
]"#;
        let read = entries(odd.as_bytes()).expect("the cache");
        assert_eq!(
            read,
            [Entry {
                id: "AAA_Kept".into(),
                name: "Tab\tname".into(),
                keywords: "".into(),
                pages: vec!["PageA".into()],
            }]
        );
        assert!(entries(b"{}").is_err(), "an object passed as the cache");
    }
}
