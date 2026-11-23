//! Names as NTFS holds them, and the name classes the generator draws from (design 11.3).
//!
//! A name is UTF-16 units, so it can hold an unpaired surrogate, stored as WTF-8 (design 3.2).
//! Two names are the same name in a folder that is not case-sensitive when the OS upcase
//! table maps them unit by unit to the same units ([`same_name`]), which is NTFS's rule and not
//! Unicode's: the Kelvin sign and `k` are two names (design revision 6 10.2, 25 pairs).

use crate::scope::upcase;

/// A name: UTF-16 units, any of them, an unpaired surrogate included.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(Vec<u16>);

impl std::fmt::Debug for Name {
    /// The name as text, an unpaired surrogate as `\u{d800}`, so an operation log reads.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut text = String::new();
        for unit in char::decode_utf16(self.0.iter().copied()) {
            match unit {
                Ok(c) => text.push(c),
                Err(bad) => text.push_str(&format!("\\u{{{:x}}}", bad.unpaired_surrogate())),
            }
        }
        write!(f, "{text:?}")
    }
}

impl Name {
    pub fn new(text: &str) -> Self {
        Self(text.encode_utf16().collect())
    }

    pub fn from_units(units: Vec<u16>) -> Self {
        Self(units)
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    /// The name as text, when it is valid Unicode. Today's walk leaves out (and does not
    /// enter) an entry whose name is not.
    pub fn to_str(&self) -> Option<String> {
        String::from_utf16(&self.0).ok()
    }

    /// The name for display, an unpaired surrogate as U+FFFD.
    pub fn lossy(&self) -> String {
        String::from_utf16_lossy(&self.0)
    }

    /// The name as text that keeps every name apart: an unpaired surrogate `U` as the
    /// private-use character `U+100000 + U`, which no generated name holds. For following a
    /// folder by path through a name today's walk cannot spell (the windows).
    pub fn spelled(&self) -> String {
        char::decode_utf16(self.0.iter().copied())
            .map(|unit| match unit {
                Ok(c) => c,
                Err(bad) => char::from_u32(0x10_0000 + u32::from(bad.unpaired_surrogate()))
                    .expect("a private-use character"),
            })
            .collect()
    }

    /// WTF-8: UTF-8 with an unpaired surrogate encoded as its own three bytes.
    pub fn wtf8(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.0.len());
        let mut at = 0;
        while at < self.0.len() {
            let unit = self.0[at];
            let point = if (0xD800..0xDC00).contains(&unit)
                && self
                    .0
                    .get(at + 1)
                    .is_some_and(|next| (0xDC00..0xE000).contains(next))
            {
                let low = self.0[at + 1];
                at += 2;
                0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00)
            } else {
                at += 1;
                u32::from(unit)
            };
            match point {
                0..=0x7F => out.push(point as u8),
                0x80..=0x7FF => {
                    out.push(0xC0 | (point >> 6) as u8);
                    out.push(0x80 | (point & 0x3F) as u8);
                }
                0x800..=0xFFFF => {
                    out.push(0xE0 | (point >> 12) as u8);
                    out.push(0x80 | ((point >> 6) & 0x3F) as u8);
                    out.push(0x80 | (point & 0x3F) as u8);
                }
                _ => {
                    out.push(0xF0 | (point >> 18) as u8);
                    out.push(0x80 | ((point >> 12) & 0x3F) as u8);
                    out.push(0x80 | ((point >> 6) & 0x3F) as u8);
                    out.push(0x80 | (point & 0x3F) as u8);
                }
            }
        }
        out
    }

    /// The name back from WTF-8, or `None` when the bytes are not WTF-8 (a surrogate pair
    /// written as two three-byte sequences is not: it has a four-byte form).
    pub fn from_wtf8(bytes: &[u8]) -> Option<Self> {
        let mut units = Vec::with_capacity(bytes.len());
        let mut at = 0;
        let mut last_lead = false;
        while at < bytes.len() {
            let first = bytes[at];
            let (point, width) = match first {
                0x00..=0x7F => (u32::from(first), 1),
                0xC2..=0xDF => (u32::from(first & 0x1F), 2),
                0xE0..=0xEF => (u32::from(first & 0x0F), 3),
                0xF0..=0xF4 => (u32::from(first & 0x07), 4),
                _ => return None,
            };
            if at + width > bytes.len() {
                return None;
            }
            let mut point = point;
            for &next in &bytes[at + 1..at + width] {
                if next & 0xC0 != 0x80 {
                    return None;
                }
                point = (point << 6) | u32::from(next & 0x3F);
            }
            let shortest = match width {
                1 => 0,
                2 => 0x80,
                3 => 0x800,
                _ => 0x10000,
            };
            if point < shortest || point > 0x10FFFF {
                return None;
            }
            at += width;
            if point >= 0x10000 {
                let point = point - 0x10000;
                units.push(0xD800 + (point >> 10) as u16);
                units.push(0xDC00 + (point & 0x3FF) as u16);
                last_lead = false;
            } else {
                let unit = point as u16;
                // A lead then a trail written separately is a pair in disguise.
                if last_lead && (0xDC00..0xE000).contains(&unit) {
                    return None;
                }
                last_lead = (0xD800..0xDC00).contains(&unit);
                units.push(unit);
            }
        }
        Some(Self(units))
    }

    /// Each unit through the upcase table, as NTFS compares names.
    pub fn upcased(&self) -> Vec<u16> {
        self.0
            .iter()
            .map(|&unit| match unit {
                0x61..=0x7A => unit - 0x20,
                0..=0x7F => unit,
                _ => upcase(unit),
            })
            .collect()
    }
}

/// Whether two names are one name in a folder that is not case-sensitive: the same units
/// after the OS upcase table, unit by unit.
pub fn same_name(one: &Name, two: &Name) -> bool {
    one.0.len() == two.0.len() && one.upcased() == two.upcased()
}

/// Equality by Rust's per-character lowercase, which is not NTFS's rule; the sabotage
/// `names_round_trip` must catch.
pub fn lowercase_same(one: &str, two: &str) -> bool {
    let lower = |text: &str| -> Vec<char> {
        text.chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect()
    };
    lower(one) == lower(two)
}

/// The 25 pairs of revision 6 10.2, created as `a.txt` and `b.txt` in a fresh NTFS folder:
/// the two names, and whether NTFS took them as one name (refused the second create).
pub const NTFS_PAIRS: [(&str, &str, bool); 25] = [
    ("k", "\u{212A}", false),
    ("K", "\u{212A}", false),
    ("\u{00E5}", "\u{212B}", false),
    ("\u{00C5}", "\u{212B}", false),
    ("\u{03C3}", "\u{03C2}", false),
    ("\u{03C2}", "\u{03A3}", false),
    ("\u{03C3}", "\u{03A3}", true),
    ("s", "\u{017F}", false),
    ("\u{0131}", "I", false),
    ("e\u{0301}", "\u{00E9}", false),
    ("i", "I", true),
    ("\u{01C6}", "\u{01C4}", true),
    ("\u{03C9}", "\u{03A9}", true),
    ("\u{FF41}", "\u{FF21}", true),
    ("\u{24D0}", "\u{24B6}", true),
    ("\u{0250}", "\u{2C6F}", true),
    ("\u{0561}", "\u{0531}", true),
    ("abc", "ABC", true),
    ("i", "\u{0130}", false),
    ("\u{01C5}", "\u{01C4}", false),
    ("\u{00DF}", "\u{1E9E}", false),
    ("\u{03C9}", "\u{2126}", false),
    ("\u{A7B5}", "\u{A7B4}", false),
    ("\u{10428}", "\u{10400}", false),
    ("\u{10D0}", "\u{1C90}", false),
];

/// The classes of names the generator draws (design 11.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NameClass {
    /// Letters, digits, `-`, `_`, `.`, `~` and spaces.
    Plain,
    /// A name with bytes below and above `\` beside its prefix: `Octo`, `Octo-wt`, `Octo x`.
    AroundBackslash,
    /// Two spellings of one name in a folder that is not case-sensitive, or both in one
    /// that is.
    CasePair,
    /// One of the upcase-table pairs of the NTFS line: Kelvin, Ohm, dotted I, sharp s,
    /// Deseret.
    UpcasePair,
    /// An unpaired surrogate.
    Surrogate,
    /// 255 UTF-16 units.
    Long,
    /// An 8.3 alias in a watch record (`PROGRA~1`).
    ShortAlias,
}

impl NameClass {
    pub const ALL: [NameClass; 7] = [
        NameClass::Plain,
        NameClass::AroundBackslash,
        NameClass::CasePair,
        NameClass::UpcasePair,
        NameClass::Surrogate,
        NameClass::Long,
        NameClass::ShortAlias,
    ];
}

/// The pairs `UpcasePair` names are made from: each is two names to NTFS.
pub const UPCASE_PAIRS: [(&str, &str); 5] = [
    ("k", "\u{212A}"),
    ("\u{03C9}", "\u{2126}"),
    ("i", "\u{0130}"),
    ("\u{00DF}", "\u{1E9E}"),
    ("\u{10428}", "\u{10400}"),
];

/// The characters of a plain name: bytes below and above `\` (0x5C) among them.
pub const PLAIN: &[char] = &[
    ' ', '-', '.', '0', '1', '7', 'a', 'b', 'c', 'd', 'e', 'f', 'k', 'm', 'o', 'r', 's', 't', 'x',
    'A', 'B', 'K', 'O', 'R', 'S', '_', '~',
];

#[cfg(test)]
mod tests {
    use super::*;

    /// WTF-8 round trips every name the generator makes, an unpaired surrogate and a
    /// 255-unit name among them; and the model's name equality is NTFS's on all 25 pairs.
    #[test]
    fn names_round_trip() {
        let mut names = vec![
            Name::new("plain.txt"),
            Name::new("Octo-wt"),
            Name::new("\u{212A}elvin"),
            Name::new("\u{10428}deseret"),
            Name::from_units(vec![0x61, 0xD800, 0x62]),
            Name::from_units(vec![0xDC00]),
            Name::from_units(vec![0xD800, 0xD800, 0xDC00]),
            Name::from_units(vec![0xDBFF]),
            Name::new(&"x".repeat(255)),
            Name::from_units(std::iter::repeat_n(0x212A, 255).collect()),
        ];
        names.push(Name::from_units(
            std::iter::repeat_n(0xD83D, 127)
                .chain(std::iter::repeat_n(0xDE00, 128))
                .collect(),
        ));
        for name in &names {
            let bytes = name.wtf8();
            assert_eq!(Name::from_wtf8(&bytes).as_ref(), Some(name), "{name:?}");
            assert_eq!(
                name.to_str().is_some(),
                std::str::from_utf8(&bytes).is_ok(),
                "{name:?}"
            );
        }
        assert_eq!(names[8].units().len(), 255);
        // A pair written as two three-byte surrogates is not WTF-8.
        assert_eq!(Name::from_wtf8(&[0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]), None);

        let mut wrong = Vec::new();
        for (one, two, ntfs_same) in NTFS_PAIRS {
            if same_name(&Name::new(one), &Name::new(two)) != ntfs_same {
                wrong.push((one, two));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} of 25 pairs wrong: {wrong:?}",
            wrong.len()
        );
    }

    /// Rust's per-character lowercase is wrong on 11 of the 25, which is why the model never
    /// uses it.
    #[test]
    fn lowercase_equality_is_not_ntfs() {
        let wrong = NTFS_PAIRS
            .iter()
            .filter(|(one, two, ntfs_same)| lowercase_same(one, two) != *ntfs_same)
            .count();
        assert_eq!(wrong, 11);
    }
}
