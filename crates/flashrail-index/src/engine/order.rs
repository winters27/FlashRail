//! The displayed path's byte order from the tree alone, with no path string (design 3.3,
//! F1-D66): in a folder each child contributes its own entry keyed by its name, and a placed
//! folder (kind folder or chain) its subtree, keyed by its name plus `\`. Sorting those keys as
//! bytes and walking depth first numbers every entry in path byte order: `\` is 0x5C, above
//! space and `-`, so `A b` and `A-wt` sort between `A` and `A\x` (`prank`).
//!
//! The rank order is (demoted, name length in characters, prank) and the time order
//! (demoted, newest first, prank): 64- and 128-bit integer keys, made without a path.

use std::cmp::Ordering;

/// Compares two path keys: a name, and a name plus `\` when `sub`. Never allocates.
pub fn key_cmp(one: &[u8], one_sub: bool, two: &[u8], two_sub: bool) -> Ordering {
    let common = one.len().min(two.len());
    match one[..common].cmp(&two[..common]) {
        Ordering::Equal => {}
        other => return other,
    }
    // One is a prefix of the other (or both are equal names).
    let next = |name: &[u8], sub: bool| -> Option<u8> {
        if name.len() > common {
            Some(name[common])
        } else if sub {
            Some(b'\\')
        } else {
            None
        }
    };
    match (next(one, one_sub), next(two, two_sub)) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => match a.cmp(&b) {
            Ordering::Equal => {
                // Both continue past `common`: compare the remainders with the `\` appended.
                let rest = |name: &[u8], sub: bool| -> Vec<u8> {
                    let mut key = name[common.min(name.len())..].to_vec();
                    if sub {
                        key.push(b'\\');
                    }
                    key
                };
                rest(one, one_sub).cmp(&rest(two, two_sub))
            }
            other => other,
        },
    }
}

/// The rank order's bucket of an entry: demoted ones after every other, then by the name's
/// length in characters (at most 255, as NTFS's 255 units allow).
pub fn bucket(demoted: bool, chars: usize) -> usize {
    usize::from(demoted) * 256 + chars.min(255)
}

/// An entry's place in the rank order: its bucket, then its prank.
pub fn rank_key(demoted: bool, chars: usize, prank: u32) -> u64 {
    ((bucket(demoted, chars) as u64) << 32) | u64::from(prank)
}

/// An entry's place in the time order: not demoted first, newest first, then its prank.
pub fn time_key(demoted: bool, time: u32, prank: u32) -> u128 {
    (u128::from(demoted) << 96) | (u128::from(u32::MAX - time) << 32) | u128::from(prank)
}

/// The characters of a WTF-8 name, as `str::chars().count()` counts the text a row shows.
pub fn chars(name: &[u8]) -> usize {
    name.iter().filter(|&&byte| byte & 0xC0 != 0x80).count()
}

/// The order of a folder's path keys: each child's own entry, and each placed folder's subtree
/// after its name, sorted as bytes. `children` are (name, has a subtree); the answer is
/// (child index, subtree) in key order.
pub fn items_of(children: &[(&[u8], bool)]) -> Vec<(usize, bool)> {
    let mut items: Vec<(usize, bool)> = Vec::with_capacity(children.len() * 2);
    for (at, (_, sub)) in children.iter().enumerate() {
        items.push((at, false));
        if *sub {
            items.push((at, true));
        }
    }
    items.sort_by(|a, b| key_cmp(children[a.0].0, a.1, children[b.0].0, b.1));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, sub: bool) -> Vec<u8> {
        let mut key = name.as_bytes().to_vec();
        if sub {
            key.push(b'\\');
        }
        key
    }

    #[test]
    fn key_cmp_is_the_bytes_of_the_keys() {
        let names = ["A", "A b", "A-wt", "A\u{e9}", "Ab", "B", "", "a", "A\\"];
        for one in names {
            for two in names {
                for one_sub in [false, true] {
                    for two_sub in [false, true] {
                        assert_eq!(
                            key_cmp(one.as_bytes(), one_sub, two.as_bytes(), two_sub),
                            key(one, one_sub).cmp(&key(two, two_sub)),
                            "{one:?} {one_sub} against {two:?} {two_sub}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_folder_sorts_its_subtree_after_its_spaced_siblings() {
        let children: Vec<(&[u8], bool)> = vec![(b"A", true), (b"A b", false), (b"A-wt", true)];
        let items = items_of(&children);
        assert_eq!(
            items,
            vec![(0, false), (1, false), (2, false), (2, true), (0, true)]
        );
    }
}
