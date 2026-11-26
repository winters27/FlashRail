//! `SystemSettings.dll`'s page addresses, paired with their pages by the code that references
//! both (SECTION-CS2 N4, 6.3), read as plain bytes: the file is never mapped as an image and never
//! loaded.
//!
//! In `.rdata`, every UTF-16LE run of four or more printable ASCII characters ended by a UTF-16
//! NUL that is an `ms-settings:` address or a `SettingsPage` id, keyed by its RVA. In `.text`,
//! every `48 8D` or `4C 8D` whose ModRM is `[rip+disp32]` (mod 00, rm 101) and whose target RVA
//! (the next instruction's RVA plus the signed disp32) is one of those strings. Each address
//! reference takes the nearest page reference at most two references and 64 bytes before it.
//!
//! Every offset and length is tested against the buffer before use, with checked arithmetic:
//! a file that is not what this expects answers [`Refused`], never a panic. The machine must be
//! x64 (`0x8664`): an ARM64 Windows' copy is ARM64 code, and the `lea` rule is x64's.
//! `scripts/windows-settings.py` pairs the same way at build time; the two are held equal on the
//! committed fixture image (R9) and on this PC's file (R5).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::Refused;

/// The fewest pages a real `SystemSettings.dll` pairs: under it the file is not the one known.
pub const LEAST_PAGES: usize = 120;

/// What the pairing found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageTable {
    /// Each page's aliases (the address without `ms-settings:`), in the order the code names them.
    pub pages: BTreeMap<Box<str>, Vec<Box<str>>>,
    /// Every `ms-settings:` address the file holds, paired or not (CHECK-DELTA-CS2-R6 M1).
    pub strings: BTreeSet<Box<str>>,
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, Refused> {
    let end = at
        .checked_add(2)
        .ok_or_else(|| Refused::new("an offset overflows"))?;
    let bytes = data
        .get(at..end)
        .ok_or_else(|| Refused::new("a read passes the end of the file"))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, Refused> {
    let end = at
        .checked_add(4)
        .ok_or_else(|| Refused::new("an offset overflows"))?;
    let bytes = data
        .get(at..end)
        .ok_or_else(|| Refused::new("a read passes the end of the file"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// A section: its RVA and its raw bytes.
struct Section<'a> {
    rva: u32,
    bytes: &'a [u8],
}

fn sections(data: &[u8]) -> Result<(Section<'_>, Section<'_>), Refused> {
    if data.get(..2) != Some(b"MZ") {
        return Err(Refused::new("not an MZ image"));
    }
    let pe = u32_at(data, 0x3C)? as usize;
    if data.get(pe..pe.checked_add(4).unwrap_or(usize::MAX)) != Some(b"PE\0\0") {
        return Err(Refused::new("no PE header inside the file"));
    }
    let machine = u16_at(data, pe + 4)?;
    if machine != 0x8664 {
        return Err(Refused(format!("the machine {machine:#x} is not x64")));
    }
    let count = u16_at(data, pe + 6)? as usize;
    let optional = u16_at(data, pe + 20)? as usize;
    let table = pe
        .checked_add(24)
        .and_then(|at| at.checked_add(optional))
        .ok_or_else(|| Refused::new("the section table's offset overflows"))?;
    let (mut text, mut rdata) = (None, None);
    for k in 0..count {
        let at = table
            .checked_add(40 * k)
            .ok_or_else(|| Refused::new("a section's offset overflows"))?;
        let name = data
            .get(at..at.checked_add(8).unwrap_or(usize::MAX))
            .ok_or_else(|| Refused::new("the section table passes the end of the file"))?;
        let rva = u32_at(data, at + 12)?;
        let size = u32_at(data, at + 16)? as usize;
        let raw = u32_at(data, at + 20)? as usize;
        let end = raw
            .checked_add(size)
            .ok_or_else(|| Refused::new("a section's range overflows"))?;
        let bytes = data
            .get(raw..end)
            .ok_or_else(|| Refused::new("a section's raw range passes the end of the file"))?;
        let section = Section { rva, bytes };
        match name {
            b".text\0\0\0" => text = Some(section),
            b".rdata\0\0" => rdata = Some(section),
            _ => {}
        }
    }
    Ok((
        text.ok_or_else(|| Refused::new("no .text section"))?,
        rdata.ok_or_else(|| Refused::new("no .rdata section"))?,
    ))
}

fn is_address(text: &str) -> bool {
    text.strip_prefix("ms-settings:").is_some_and(|rest| {
        rest.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

fn is_page(text: &str) -> bool {
    text.strip_prefix("SettingsPage")
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// The address and page strings of `.rdata`, by RVA.
fn strings(rdata: &Section<'_>) -> HashMap<u32, Box<str>> {
    let mut out = HashMap::new();
    let bytes = rdata.bytes;
    let mut at = 0usize;
    while at + 1 < bytes.len() {
        // A run of printable ASCII characters as UTF-16LE, from an even offset.
        let start = at;
        let mut text = String::new();
        while at + 1 < bytes.len() && bytes[at + 1] == 0 && (0x20..=0x7e).contains(&bytes[at]) {
            text.push(bytes[at] as char);
            at += 2;
        }
        let ended = at + 1 < bytes.len() && bytes[at] == 0 && bytes[at + 1] == 0;
        if text.len() >= 4 && ended && (is_address(&text) || is_page(&text)) {
            if let Some(rva) = u32::try_from(start)
                .ok()
                .and_then(|s| rdata.rva.checked_add(s))
            {
                out.insert(rva, text.into_boxed_str());
            }
        }
        if at == start {
            at += 2;
        }
    }
    out
}

/// [`pair_pages_least`] with [`LEAST_PAGES`].
pub fn pair_pages(data: &[u8]) -> Result<PageTable, Refused> {
    pair_pages_least(data, LEAST_PAGES)
}

/// The page table of the image `data`; `Refused` when fewer than `least` pages pair.
pub fn pair_pages_least(data: &[u8], least: usize) -> Result<PageTable, Refused> {
    let (text, rdata) = sections(data)?;
    let found = strings(&rdata);
    let code = text.bytes;
    let mut refs: Vec<(u32, &str)> = Vec::new();
    let mut at = 0usize;
    while at + 7 <= code.len() {
        let (rex, op, modrm) = (code[at], code[at + 1], code[at + 2]);
        if (rex == 0x48 || rex == 0x4c) && op == 0x8d && modrm & 0xC7 == 0x05 {
            let disp = i32::from_le_bytes([code[at + 3], code[at + 4], code[at + 5], code[at + 6]]);
            let next = u32::try_from(at + 7)
                .ok()
                .and_then(|n| text.rva.checked_add(n));
            let target = next.and_then(|n| n.checked_add_signed(disp));
            if let Some(name) = target.and_then(|t| found.get(&t)) {
                if let Some(rva) = u32::try_from(at).ok().and_then(|a| text.rva.checked_add(a)) {
                    refs.push((rva, name));
                }
            }
        }
        at += 1;
    }
    let mut table = PageTable::default();
    for name in found.values() {
        if is_address(name) {
            table.strings.insert(name.clone());
        }
    }
    for (n, &(rva, name)) in refs.iter().enumerate() {
        let Some(alias) = name.strip_prefix("ms-settings:") else {
            continue;
        };
        for back in 1..=2 {
            let Some(&(before, page)) = n.checked_sub(back).and_then(|k| refs.get(k)) else {
                break;
            };
            if rva - before > 64 {
                break;
            }
            if page.starts_with("SettingsPage") {
                let held = table.pages.entry(page.into()).or_default();
                if !held.iter().any(|one| &**one == alias) {
                    held.push(alias.into());
                }
                break;
            }
        }
    }
    if table.pages.len() < least {
        return Err(Refused(format!(
            "only {} pages paired, fewer than {least}",
            table.pages.len()
        )));
    }
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hand-built x64 image: `.text` holding `code` and `.rdata` holding `strings`, each string
    /// UTF-16LE and NUL-ended, `lea` references written by `refs` (an index into `strings`, its
    /// REX byte, and NOPs before it).
    fn image(strings: &[&str], refs: &[(usize, u8, usize)]) -> Vec<u8> {
        let (text_rva, text_raw, rdata_rva, rdata_raw, size) =
            (0x1000u32, 0x200usize, 0x2000u32, 0x400usize, 0x200usize);
        let mut rdata = Vec::new();
        let mut at = Vec::new();
        for one in strings {
            at.push(rdata_rva + rdata.len() as u32);
            for unit in one.encode_utf16() {
                rdata.extend_from_slice(&unit.to_le_bytes());
            }
            rdata.extend_from_slice(&[0, 0]);
        }
        let mut code = Vec::new();
        for &(which, rex, nops) in refs {
            code.extend(std::iter::repeat(0x90u8).take(nops));
            let next = text_rva + code.len() as u32 + 7;
            code.extend_from_slice(&[rex, 0x8d, 0x05]);
            code.extend_from_slice(&((at[which] as i64 - next as i64) as i32).to_le_bytes());
        }
        let mut data = vec![0u8; rdata_raw + size];
        data[..2].copy_from_slice(b"MZ");
        data[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        data[0x80..0x84].copy_from_slice(b"PE\0\0");
        data[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        data[0x86..0x88].copy_from_slice(&2u16.to_le_bytes());
        data[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes());
        let table = 0x80 + 24 + 0xF0;
        for (k, (name, rva, raw)) in [
            (b".text\0\0\0", text_rva, text_raw),
            (b".rdata\0\0", rdata_rva, rdata_raw),
        ]
        .into_iter()
        .enumerate()
        {
            let row = table + 40 * k;
            data[row..row + 8].copy_from_slice(name);
            data[row + 8..row + 12].copy_from_slice(&(size as u32).to_le_bytes());
            data[row + 12..row + 16].copy_from_slice(&rva.to_le_bytes());
            data[row + 16..row + 20].copy_from_slice(&(size as u32).to_le_bytes());
            data[row + 20..row + 24].copy_from_slice(&(raw as u32).to_le_bytes());
        }
        data[text_raw..text_raw + code.len()].copy_from_slice(&code);
        data[rdata_raw..rdata_raw + rdata.len()].copy_from_slice(&rdata);
        data
    }

    fn aliases(table: &PageTable, page: &str) -> Option<Vec<String>> {
        table
            .pages
            .get(page)
            .map(|all| all.iter().map(|a| a.to_string()).collect())
    }

    /// R4: an address takes the nearest page reference within two references and 64 bytes:
    /// page A then address 1, paired; page B 80 bytes before address 2, not; three references
    /// between page C and address 3, not.
    #[test]
    fn the_pairing_takes_the_nearest_page_within_its_window() {
        let strings = [
            "SettingsPageA",
            "ms-settings:one",
            "SettingsPageB",
            "ms-settings:two",
            "SettingsPageC",
            "ms-settings:c-first",
            "ms-settings:c-second",
            "ms-settings:c-third",
            "ms-settings:three",
        ];
        let refs = [
            (0, 0x48, 0),
            (1, 0x48, 0),
            (2, 0x48, 16),
            (3, 0x48, 73),
            (4, 0x48, 16),
            (5, 0x48, 0),
            (6, 0x48, 0),
            (7, 0x4c, 0),
            (8, 0x48, 0),
        ];
        let table = pair_pages_least(&image(&strings, &refs), 0).expect("pairs");
        assert_eq!(
            aliases(&table, "SettingsPageA"),
            Some(vec!["one".to_string()])
        );
        assert_eq!(
            aliases(&table, "SettingsPageB"),
            None,
            "paired 80 bytes away"
        );
        let c = aliases(&table, "SettingsPageC").expect("page C");
        assert!(
            !c.contains(&"three".to_string()),
            "paired across three references: {c:?}"
        );
        assert_eq!(
            table.strings.len(),
            6,
            "every address, paired or not: {:?}",
            table.strings
        );
    }

    /// R3: a file that is not what the pairing expects is refused, never a panic.
    #[test]
    fn a_bad_pe_never_panics_and_falls_back() {
        let good = image(
            &["SettingsPageA", "ms-settings:one"],
            &[(0, 0x48, 0), (1, 0x48, 0)],
        );
        assert!(pair_pages_least(&good, 0).is_ok());
        let mut cases: Vec<(&str, Vec<u8>)> = Vec::new();
        cases.push(("truncated before e_lfanew", good[..0x30].to_vec()));
        let mut past = good.clone();
        past[0x3C..0x40].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        cases.push(("e_lfanew past the end", past));
        let mut raw = good.clone();
        let table = 0x80 + 24 + 0xF0;
        raw[table + 40 + 20..table + 40 + 24].copy_from_slice(&0x7FFF_0000u32.to_le_bytes());
        cases.push(("a section past the end", raw));
        let mut arm = good.clone();
        arm[0x84..0x86].copy_from_slice(&0xAA64u16.to_le_bytes());
        cases.push(("ARM64", arm));
        let mut outside = good.clone();
        outside[0x200 + 3..0x200 + 7].copy_from_slice(&0x7FFF_FFFFi32.to_le_bytes());
        cases.push(("a disp32 outside the image", outside));
        let mut no_text = good.clone();
        no_text[table..table + 8].copy_from_slice(b".code\0\0\0");
        cases.push(("no .text", no_text));
        for (what, data) in cases {
            let answer = std::panic::catch_unwind(|| pair_pages_least(&data, 1));
            match answer {
                Ok(Err(_)) => {}
                Ok(Ok(table)) => panic!("{what}: paired {:?}", table.pages),
                Err(_) => panic!("{what}: panicked"),
            }
        }
    }

    /// R9: the committed pairing fixture, which `scripts/windows-settings.py` writes from its
    /// declared table, pairs here to the table `flashrail.json` declares, on every clone.
    #[test]
    fn the_pairing_fixture_pairs_as_declared() {
        let root = concat!(
            env!("FLASHRAIL_WORKSPACE_ROOT"),
            "/resources/windows-settings"
        );
        let data = std::fs::read(format!("{root}/pairing-fixture.bin")).expect("the fixture");
        let decisions: serde_json::Value = serde_json::from_slice(
            &std::fs::read(format!("{root}/flashrail.json")).expect("flashrail.json"),
        )
        .expect("flashrail.json parses");
        let declared = &decisions["pairingFixture"];
        let table = pair_pages_least(&data, 0).expect("the fixture pairs");
        let addresses: Vec<&str> = table.strings.iter().map(|s| &**s).collect();
        assert_eq!(
            serde_json::json!(addresses),
            declared["addresses"],
            "the fixture's addresses"
        );
        let pages: BTreeMap<&str, Vec<&str>> = table
            .pages
            .iter()
            .map(|(page, all)| (&**page, all.iter().map(|a| &**a).collect()))
            .collect();
        assert_eq!(
            serde_json::json!(pages),
            declared["pages"],
            "the fixture's pages"
        );
    }
}
