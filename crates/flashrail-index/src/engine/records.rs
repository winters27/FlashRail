//! The change list's format (design 4.1): its one-sector header, the framed records `REPL`,
//! `COMMIT` and `SCOPE`, the difference a `REPL` holds, and names as WTF-8.
//!
//! - **Frame**: `[length u32][CRC32 u32][kind u8][body]`, the length counting the kind and the
//!   body and the CRC covering both. A length of 0, a frame running past the file or a bad CRC
//!   ends the replay, and only records up to the last `COMMIT` count.
//! - **`REPL`** (fixed part 56 bytes with its frame, so one changed file costs 56 bytes plus the
//!   folder's name, its path and the child's entry, S20): the folder's key, its parent's key,
//!   the listing's start stamp, its own time and flags (outcome, case-sensitive, hidden, whole),
//!   the lengths of its name and path, how many children it changes and removes, how many it
//!   holds after, then the name, the path (names joined by `\`), each child added or changed
//!   and each exact name removed. A folder with no content before writes every child (`whole`).
//!   A keyed child may carry two stamps of 8 bytes, `placed` and `entered`, after its key; a
//!   stamp of 0 is not written.
//! - **`COMMIT`**: the journal id, the applied cursor and its fingerprint, the stamp counter,
//!   the flags and the pending set: 9 bytes a folder, its key and a flags byte.
//! - **`SCOPE`** ([`super::scope`]): the unit's scope. Every record follows the one it was
//!   appended under, and a list starts with one; a list with none before its last `COMMIT` is
//!   withdrawn.
//! - **Header**: one 512-byte sector with its own CRC in its last four bytes: magic, version,
//!   unit, the base `n` and list `k`, the floor stamp and the last `COMMIT` when it was written,
//!   without its pending set. Another version is withdrawn.
//!
//! A decoder refuses an entry's reserved bit, a stamp on a kind with no key, a stamp of 0 under
//! its bit, an unknown `SCOPE`, root or pending flag and a byte left over: each ends the replay
//! as a bad CRC does.
//!
//! Keys are 64-bit NTFS file references with their sequence numbers; ReFS's 128 bits widen the
//! format at card F1.5b. Names are WTF-8: UTF-16 with an unpaired surrogate kept, compared as
//! bytes, which orders them by code point.

use super::scope::StoredScope;
use crate::platform::{Cursor, Fingerprint};

// ------------------------------------------------------------------ CRC32

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
}

static CRC: [u32; 256] = crc_table();

/// CRC-32 (IEEE 802.3), as zip and `RtlComputeCrc32` compute it.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &byte in bytes {
        c = CRC[((c ^ u32::from(byte)) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

// ------------------------------------------------------------------ names

/// UTF-16 units as WTF-8: an unpaired surrogate is kept as its own three bytes.
pub fn wtf8(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    let mut at = 0;
    while at < units.len() {
        let unit = units[at];
        let point = if (0xD800..0xDC00).contains(&unit)
            && at + 1 < units.len()
            && (0xDC00..0xE000).contains(&units[at + 1])
        {
            at += 1;
            0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(units[at]) - 0xDC00)
        } else {
            u32::from(unit)
        };
        at += 1;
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

/// WTF-8 back to UTF-16 units.
pub fn units(wtf8: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(wtf8.len());
    let mut at = 0;
    while at < wtf8.len() {
        let lead = wtf8[at];
        let (point, width) = match lead {
            0..=0x7F => (u32::from(lead), 1),
            0xC0..=0xDF if at + 1 < wtf8.len() => (
                (u32::from(lead & 0x1F) << 6) | u32::from(wtf8[at + 1] & 0x3F),
                2,
            ),
            0xE0..=0xEF if at + 2 < wtf8.len() => (
                (u32::from(lead & 0x0F) << 12)
                    | (u32::from(wtf8[at + 1] & 0x3F) << 6)
                    | u32::from(wtf8[at + 2] & 0x3F),
                3,
            ),
            0xF0..=0xF7 if at + 3 < wtf8.len() => (
                (u32::from(lead & 0x07) << 18)
                    | (u32::from(wtf8[at + 1] & 0x3F) << 12)
                    | (u32::from(wtf8[at + 2] & 0x3F) << 6)
                    | u32::from(wtf8[at + 3] & 0x3F),
                4,
            ),
            _ => (0xFFFD, 1),
        };
        at += width;
        if point >= 0x10000 {
            let rest = point - 0x10000;
            out.push(0xD800 + (rest >> 10) as u16);
            out.push(0xDC00 + (rest & 0x3FF) as u16);
        } else {
            out.push(point as u16);
        }
    }
    out
}

/// The name as text, when it is valid Unicode (no unpaired surrogate): what a row shows. A
/// name that is not has no row, as today's walk skips it.
pub fn text(wtf8: &[u8]) -> Option<&str> {
    std::str::from_utf8(wtf8).ok()
}

// ------------------------------------------------------------------ entries

/// What a content entry is (design 3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    File = 0,
    Folder = 1,
    /// A name surrogate: a row that is not a folder, never entered.
    Link = 2,
    /// A recall-on-access placeholder: a row, never listed.
    Partial = 3,
    /// A file the scope's rules read (`.gitignore`, `.git`, ...): kept, never answering.
    Rule = 4,
    /// A folder on a named root's path that the filters would drop: placed, never answering.
    Chain = 5,
    /// The next name of a named root's way below a folder that lists nothing, when the open of
    /// it was busy or refused (`kib` 1): no key, never answering.
    Probe = 6,
}

impl Kind {
    pub fn from_byte(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Kind::File,
            1 => Kind::Folder,
            2 => Kind::Link,
            3 => Kind::Partial,
            4 => Kind::Rule,
            5 => Kind::Chain,
            6 => Kind::Probe,
            _ => return None,
        })
    }

    /// Whether an entry of this kind carries a folder key.
    pub fn keyed(self) -> bool {
        matches!(self, Kind::Folder | Kind::Link | Kind::Partial | Kind::Chain)
    }

    /// Whether an entry of this kind answers as a row.
    pub fn answers(self) -> bool {
        matches!(self, Kind::File | Kind::Folder | Kind::Link | Kind::Partial)
    }

    /// Whether a folder of this kind is placed and has content (design 4.2). A link and a
    /// placeholder are placed too, and hold no content but the chain entries on a named root's
    /// path below them (revision 6 3.8's sub-roots); only a folder is walked for rows.
    pub fn placed(self) -> bool {
        self.keyed()
    }
}

/// How a folder's newest listing ended (design 3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Outcome {
    Listed = 0,
    Refused = 1,
    Partial = 2,
    Busy = 3,
    Failed = 4,
    /// Written by the merge for a folder placed with no usable content (design 6.1).
    Unlisted = 5,
}

impl Outcome {
    pub fn from_byte(byte: u8) -> Self {
        match byte & 7 {
            1 => Outcome::Refused,
            2 => Outcome::Partial,
            3 => Outcome::Busy,
            4 => Outcome::Failed,
            5 => Outcome::Unlisted,
            _ => Outcome::Listed,
        }
    }
}

/// One child of a folder's content.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    /// The exact name, WTF-8.
    pub name: Vec<u8>,
    pub kind: Kind,
    pub hidden: bool,
    pub kib: u32,
    pub time: u32,
    /// A folder's key, 0 for a file or a rule.
    pub key: u64,
}

impl Entry {
    /// Its bytes in a `REPL`: kind and hidden bit, size, time, the key for a keyed kind, the
    /// name's length and the name.
    pub fn encoded_len(&self) -> usize {
        1 + 4 + 4 + if self.kind.keyed() { 8 } else { 0 } + 2 + self.name.len()
    }

    /// The entry with its record's two stamps for it, each written when it is not 0.
    fn encode(&self, placed: u64, entered: u64, out: &mut Vec<u8>) {
        debug_assert!(self.kind.keyed() || (placed, entered) == (0, 0));
        out.push(
            self.kind as u8
                | if placed != 0 { PLACED } else { 0 }
                | if entered != 0 { ENTERED } else { 0 }
                | if self.hidden { HIDDEN } else { 0 },
        );
        out.extend(self.kib.to_le_bytes());
        out.extend(self.time.to_le_bytes());
        if self.kind.keyed() {
            out.extend(self.key.to_le_bytes());
        }
        for stamp in [placed, entered] {
            if stamp != 0 {
                out.extend(stamp.to_le_bytes());
            }
        }
        out.extend((self.name.len() as u16).to_le_bytes());
        out.extend(&self.name);
    }

    /// The entry, and its record's two stamps for it, 0 for one not written.
    fn decode(at: &mut Reader<'_>) -> Option<(Self, u64, u64)> {
        let byte = at.u8()?;
        if byte & RESERVED != 0 {
            return None;
        }
        let kind = Kind::from_byte(byte & KIND)?;
        if byte & (PLACED | ENTERED) != 0 && !kind.keyed() {
            return None;
        }
        let kib = at.u32()?;
        let time = at.u32()?;
        let key = if kind.keyed() { at.u64()? } else { 0 };
        let mut stamp = |bit: u8| -> Option<u64> {
            if byte & bit == 0 {
                return Some(0);
            }
            at.u64().filter(|stamp| *stamp != 0)
        };
        let placed = stamp(PLACED)?;
        let entered = stamp(ENTERED)?;
        let len = at.u16()? as usize;
        let name = at.bytes(len)?.to_vec();
        let entry = Entry {
            name,
            kind,
            hidden: byte & HIDDEN != 0,
            kib,
            time,
            key,
        };
        Some((entry, placed, entered))
    }
}

/// The bits of an entry's first byte in a `REPL`.
const KIND: u8 = 0x0F;
const PLACED: u8 = 0x10;
const ENTERED: u8 = 0x20;
const RESERVED: u8 = 0x40;
const HIDDEN: u8 = 0x80;

/// Whether two entries are the same entry with the same facts: the exact name, the kind, the
/// hidden bit, the size, the write time and the key (design 3.2: compared exactly, never
/// folded, never by a hash).
pub fn same_facts(one: &Entry, two: &Entry) -> bool {
    one.name == two.name
        && one.kind == two.kind
        && one.hidden == two.hidden
        && one.kib == two.kib
        && one.time == two.time
        && one.key == two.key
}

/// Whether a keyed child's kind going from `was` to `now` in its parent's content enters it
/// (SECTION-SCOPE 2.1): a link or a placeholder that became a folder or a chain, or a chain that
/// became a folder where the child is no named root.
pub fn entered(was: Kind, now: Kind, named: bool) -> bool {
    match (was, now) {
        (Kind::Link | Kind::Partial, Kind::Folder | Kind::Chain) => true,
        (Kind::Chain, Kind::Folder) => !named,
        _ => false,
    }
}

/// The difference of a new content from an old one, both sorted by exact name: every entry
/// added or changed, and every exact name removed (design 4.1). An entry equal in every fact
/// is no difference, so an equal listing differs by nothing (S15). Each step of the merge is
/// counted in `steps`: one a name of either side.
pub fn difference<'a>(
    old: impl Iterator<Item = &'a Entry>,
    new: &'a [Entry],
    steps: &mut u64,
) -> (Vec<Entry>, Vec<Vec<u8>>) {
    let mut changed = Vec::new();
    let mut removed = Vec::new();
    let mut old = old.peekable();
    let mut at = 0;
    loop {
        let next_new = new.get(at);
        match (old.peek(), next_new) {
            (None, None) => break,
            (Some(was), None) => {
                *steps += 1;
                removed.push(was.name.clone());
                old.next();
            }
            (None, Some(now)) => {
                *steps += 1;
                changed.push(now.clone());
                at += 1;
            }
            (Some(was), Some(now)) => {
                *steps += 1;
                match was.name.cmp(&now.name) {
                    std::cmp::Ordering::Less => {
                        removed.push(was.name.clone());
                        old.next();
                    }
                    std::cmp::Ordering::Greater => {
                        changed.push(now.clone());
                        at += 1;
                    }
                    std::cmp::Ordering::Equal => {
                        if !same_facts(was, now) {
                            changed.push(now.clone());
                        }
                        old.next();
                        at += 1;
                    }
                }
            }
        }
    }
    (changed, removed)
}

// ------------------------------------------------------------------ the folder's own part

/// What a `REPL` says of the folder itself: where it is (its parent's key and its exact name, as
/// the folder itself reports them, design 4.2), its unit-relative path, its own facts and
/// outcome, and the listing's start stamp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub key: u64,
    /// 0 for a unit's root.
    pub parent: u64,
    pub name: Vec<u8>,
    /// The unit-relative path, names joined by `\`, WTF-8; empty for the root.
    pub path: Vec<u8>,
    pub time: u32,
    pub hidden: bool,
    pub outcome: Outcome,
    pub case_sensitive: bool,
    pub stamp: u64,
}

impl Header {
    /// Whether two headers place and describe the folder the same way: its key, pointer, path,
    /// outcome and case bit. Its own time and hidden bit answer from its entry in its parent's
    /// content, so a listing that differs only there appends nothing.
    pub fn same_place(&self, other: &Header) -> bool {
        self.key == other.key
            && self.parent == other.parent
            && self.name == other.name
            && self.path == other.path
            && self.outcome == other.outcome
            && self.case_sensitive == other.case_sensitive
    }

    /// The path's names.
    pub fn names(&self) -> Vec<Vec<u8>> {
        split_path(&self.path)
    }
}

/// A path's names from its WTF-8 form (names never hold `\`).
pub fn split_path(path: &[u8]) -> Vec<Vec<u8>> {
    if path.is_empty() {
        return Vec::new();
    }
    path.split(|&byte| byte == b'\\')
        .map(<[u8]>::to_vec)
        .collect()
}

/// Names joined by `\`.
pub fn join_path(names: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for (at, name) in names.iter().enumerate() {
        if at > 0 {
            out.push(b'\\');
        }
        out.extend(name);
    }
    out
}

// ------------------------------------------------------------------ records

pub const KIND_REPL: u8 = 1;
pub const KIND_COMMIT: u8 = 2;
pub const KIND_SCOPE: u8 = 3;

/// The fixed part of a `REPL`, frame included (S20).
pub const REPL_FIXED: usize = 56;
/// A frame: length, CRC, kind.
pub const FRAME: usize = 9;
/// The header sector.
pub const HEADER: usize = 512;

/// One `REPL`: the folder's header and its difference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repl {
    pub header: Header,
    /// The difference holds every child: the folder had no content before.
    pub whole: bool,
    pub changed: Vec<Entry>,
    pub removed: Vec<Vec<u8>>,
    /// How many children the folder holds after it.
    pub total: u32,
    /// The stamps of keyed children in `changed`: the index there, `placed` and `entered`, 0 for
    /// none, sorted by index.
    pub dates: Vec<(u32, u64, u64)>,
}

impl Repl {
    /// The record's length with its frame: 56 bytes plus the name, the path, the entries and
    /// their stamps.
    pub fn encoded_len(&self) -> usize {
        REPL_FIXED
            + self.header.name.len()
            + self.header.path.len()
            + self.changed.iter().map(Entry::encoded_len).sum::<usize>()
            + self.removed.iter().map(|name| 2 + name.len()).sum::<usize>()
            + self
                .dates
                .iter()
                .map(|(_, placed, entered)| {
                    8 * (usize::from(*placed != 0) + usize::from(*entered != 0))
                })
                .sum::<usize>()
    }

    /// The framed record.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(self.encoded_len());
        body.push(KIND_REPL);
        let header = &self.header;
        body.extend(header.key.to_le_bytes());
        body.extend(header.parent.to_le_bytes());
        body.extend(header.stamp.to_le_bytes());
        body.extend(header.time.to_le_bytes());
        body.push(
            header.outcome as u8
                | if header.case_sensitive { 0x08 } else { 0 }
                | if header.hidden { 0x10 } else { 0 }
                | if self.whole { 0x20 } else { 0 },
        );
        body.extend((header.name.len() as u16).to_le_bytes());
        body.extend((header.path.len() as u16).to_le_bytes());
        body.extend((self.changed.len() as u32).to_le_bytes());
        body.extend((self.removed.len() as u32).to_le_bytes());
        body.extend(self.total.to_le_bytes());
        // Reserved: the format's minor version.
        body.extend(0u16.to_le_bytes());
        body.extend(&header.name);
        body.extend(&header.path);
        let mut dates = self.dates.iter().peekable();
        for (at, entry) in self.changed.iter().enumerate() {
            let (placed, entered) = match dates.next_if(|(index, _, _)| *index as usize == at) {
                Some(&(_, placed, entered)) => (placed, entered),
                None => (0, 0),
            };
            entry.encode(placed, entered, &mut body);
        }
        for name in &self.removed {
            body.extend((name.len() as u16).to_le_bytes());
            body.extend(name);
        }
        frame(&body)
    }

    fn decode(body: &[u8]) -> Option<Self> {
        let mut at = Reader { bytes: body, at: 0 };
        let key = at.u64()?;
        let parent = at.u64()?;
        let stamp = at.u64()?;
        let time = at.u32()?;
        let flags = at.u8()?;
        let name_len = at.u16()? as usize;
        let path_len = at.u16()? as usize;
        let changed = at.u32()? as usize;
        let removed = at.u32()? as usize;
        let total = at.u32()?;
        let _minor = at.u16()?;
        let name = at.bytes(name_len)?.to_vec();
        let path = at.bytes(path_len)?.to_vec();
        let mut entries = Vec::with_capacity(changed.min(1 << 20));
        let mut dates = Vec::new();
        for index in 0..changed {
            let (entry, placed, entered) = Entry::decode(&mut at)?;
            entries.push(entry);
            if (placed, entered) != (0, 0) {
                dates.push((index as u32, placed, entered));
            }
        }
        let mut names = Vec::with_capacity(removed.min(1 << 20));
        for _ in 0..removed {
            let len = at.u16()? as usize;
            names.push(at.bytes(len)?.to_vec());
        }
        if at.at != body.len() {
            return None;
        }
        Some(Repl {
            header: Header {
                key,
                parent,
                name,
                path,
                time,
                hidden: flags & 0x10 != 0,
                outcome: Outcome::from_byte(flags),
                case_sensitive: flags & 0x08 != 0,
                stamp,
            },
            whole: flags & 0x20 != 0,
            changed: entries,
            removed: names,
            total,
            dates,
        })
    }
}

/// `Commit::flags`: a compare crawl has been running since USN `since`.
pub const COMMIT_CRAWL: u8 = 1;

/// A pending folder's flags byte: it owes a re-list of its subtree.
const PENDING_DEEP: u8 = 1;

/// What a `COMMIT` holds, and a header carries of the last one (design 4.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    /// The applied cursor, when the unit has one worth keeping.
    pub cursor: Option<Cursor>,
    /// The stamp counter: every listing took a stamp below it.
    pub stamps: u64,
    pub flags: u8,
    pub since: u64,
    /// The folders that were busy or failing, each with whether its subtree is owed too.
    pub pending: Vec<(u64, bool)>,
}

const COMMIT_BODY: usize = 1 + 8 + 8 + 1 + 8 + 16 + 4 + 4 + 8 + 1 + 8 + 4;

impl Commit {
    fn encode_body(&self, out: &mut Vec<u8>) {
        let cursor = self.cursor.unwrap_or_default();
        out.push(u8::from(self.cursor.is_some()));
        out.extend(cursor.journal.to_le_bytes());
        out.extend(cursor.usn.to_le_bytes());
        let print = cursor.fingerprint.unwrap_or_default();
        out.push(u8::from(cursor.fingerprint.is_some()));
        out.extend(print.usn.to_le_bytes());
        out.extend(print.file_ref.to_le_bytes());
        out.extend(print.reason.to_le_bytes());
        out.extend(print.time.to_le_bytes());
        out.extend(self.stamps.to_le_bytes());
        out.push(self.flags);
        out.extend(self.since.to_le_bytes());
        out.extend((self.pending.len() as u32).to_le_bytes());
        for (key, deep) in &self.pending {
            out.extend(key.to_le_bytes());
            out.push(if *deep { PENDING_DEEP } else { 0 });
        }
    }

    fn decode_body(at: &mut Reader<'_>) -> Option<Self> {
        let has = at.u8()? != 0;
        let journal = at.u64()?;
        let usn = at.u64()?;
        let has_print = at.u8()? != 0;
        let print = Fingerprint {
            usn: at.u64()?,
            file_ref: at.u128()?,
            reason: at.u32()?,
            time: at.u32()?,
        };
        let stamps = at.u64()?;
        let flags = at.u8()?;
        let since = at.u64()?;
        let count = at.u32()? as usize;
        let mut pending = Vec::with_capacity(count.min(1 << 12));
        for _ in 0..count {
            let key = at.u64()?;
            let flags = at.u8()?;
            if flags & !PENDING_DEEP != 0 {
                return None;
            }
            pending.push((key, flags & PENDING_DEEP != 0));
        }
        Some(Commit {
            cursor: has.then_some(Cursor {
                journal,
                usn,
                fingerprint: has_print.then_some(print),
            }),
            stamps,
            flags,
            since,
            pending,
        })
    }

    /// A framed `COMMIT`'s body after its kind, nothing left over.
    fn decode(body: &[u8]) -> Option<Self> {
        let mut at = Reader { bytes: body, at: 0 };
        let commit = Commit::decode_body(&mut at)?;
        (at.at == body.len()).then_some(commit)
    }

    /// The framed record.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(1 + COMMIT_BODY + 9 * self.pending.len());
        body.push(KIND_COMMIT);
        self.encode_body(&mut body);
        frame(&body)
    }
}

/// A list's header (design 4.1): its own CRC, so a torn one is seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListHeader {
    pub unit: u32,
    pub base: u64,
    pub list: u64,
    /// The stamp counter at the snapshot the base was made at (6.1).
    pub floor: u64,
    /// The last `COMMIT` when the file was written.
    pub last: Commit,
}

const MAGIC: &[u8; 4] = b"FRCL";
/// The list's version: the only one read.
const VERSION: u32 = 2;

impl ListHeader {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER);
        out.extend(MAGIC);
        out.extend(VERSION.to_le_bytes());
        out.extend(self.unit.to_le_bytes());
        out.extend(self.base.to_le_bytes());
        out.extend(self.list.to_le_bytes());
        out.extend(self.floor.to_le_bytes());
        // One sector, whatever is pending: the framed `COMMIT` holds the set.
        let last = Commit {
            pending: Vec::new(),
            ..self.last.clone()
        };
        last.encode_body(&mut out);
        out.resize(HEADER - 4, 0);
        let crc = crc32(&out);
        out.extend(crc.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < HEADER || &bytes[..4] != MAGIC {
            return None;
        }
        let crc = u32::from_le_bytes(bytes[HEADER - 4..HEADER].try_into().ok()?);
        if crc32(&bytes[..HEADER - 4]) != crc {
            return None;
        }
        let mut at = Reader {
            bytes: &bytes[..HEADER - 4],
            at: 4,
        };
        if at.u32()? != VERSION {
            return None;
        }
        Some(ListHeader {
            unit: at.u32()?,
            base: at.u64()?,
            list: at.u64()?,
            floor: at.u64()?,
            last: Commit::decode_body(&mut at)?,
        })
    }
}

/// A body framed: its length, its CRC, then it.
pub fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(crc32(body).to_le_bytes());
    out.extend(body);
    out
}

/// One record read back, with where it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    Repl(Repl),
    Commit(Commit),
    Scope(StoredScope),
}

/// Every record of a list up to its last `COMMIT`, each with its offset, and where that
/// `COMMIT` ends: the records after it never count (design 4.1).
pub fn replay(bytes: &[u8]) -> (Vec<(u64, Record)>, u64) {
    let mut out = Vec::new();
    let mut at = HEADER;
    let mut committed = HEADER;
    let mut kept = 0;
    while at + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four")) as usize;
        let crc = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().expect("four"));
        if len == 0 || at + 8 + len > bytes.len() {
            break;
        }
        let body = &bytes[at + 8..at + 8 + len];
        if crc32(body) != crc {
            break;
        }
        let record = match body[0] {
            KIND_REPL => Repl::decode(&body[1..]).map(Record::Repl),
            KIND_COMMIT => Commit::decode(&body[1..]).map(Record::Commit),
            KIND_SCOPE => StoredScope::decode(&body[1..]).map(Record::Scope),
            _ => None,
        };
        let Some(record) = record else {
            break;
        };
        let is_commit = matches!(record, Record::Commit(_));
        out.push((at as u64, record));
        at += 8 + len;
        if is_commit {
            committed = at;
            kept = out.len();
        }
    }
    out.truncate(kept);
    (out, committed as u64)
}

/// At most `max` of a list's records from offset `from` on, those that start before `upto`, and
/// where the next one starts. `None` when one does not decode.
pub fn records_from(
    list: &[u8],
    from: u64,
    upto: u64,
    max: usize,
) -> Option<(Vec<(u64, Record)>, u64)> {
    let mut out = Vec::new();
    let mut at = from as usize;
    while at < upto as usize && out.len() < max {
        let len = u32::from_le_bytes(list.get(at..at + 4)?.try_into().ok()?) as usize;
        let crc = u32::from_le_bytes(list.get(at + 4..at + 8)?.try_into().ok()?);
        let body = list.get(at + 8..at.checked_add(8 + len)?)?;
        if crc32(body) != crc {
            return None;
        }
        let record = match *body.first()? {
            KIND_REPL => Record::Repl(Repl::decode(&body[1..])?),
            KIND_COMMIT => Record::Commit(Commit::decode(&body[1..])?),
            KIND_SCOPE => Record::Scope(StoredScope::decode(&body[1..])?),
            _ => return None,
        };
        out.push((at as u64, record));
        at += 8 + len;
    }
    Some((out, at as u64))
}

/// Little-endian reads that stop at the end.
pub struct Reader<'a> {
    pub bytes: &'a [u8],
    pub at: usize,
}

impl<'a> Reader<'a> {
    pub fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let out = self.bytes.get(self.at..self.at.checked_add(len)?)?;
        self.at += len;
        Some(out)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|bytes| bytes[0])
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.bytes(2)
            .map(|bytes| u16::from_le_bytes(bytes.try_into().expect("two")))
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.bytes(4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("four")))
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.bytes(8)
            .map(|bytes| u64::from_le_bytes(bytes.try_into().expect("eight")))
    }
    pub fn u128(&mut self) -> Option<u128> {
        self.bytes(16)
            .map(|bytes| u128::from_le_bytes(bytes.try_into().expect("sixteen")))
    }
}

// ------------------------------------------------------------------ a `REPL` read in place

/// The body of the `REPL` framed at `offset`, after its kind.
fn repl_body(list: &[u8], offset: u64) -> Option<&[u8]> {
    let at = offset as usize;
    let len = u32::from_le_bytes(list.get(at..at + 4)?.try_into().ok()?) as usize;
    let body = list.get(at + 8..at.checked_add(8 + len)?)?;
    (*body.first()? == KIND_REPL).then(|| &body[1..])
}

/// A folder's header where its record lies.
#[derive(Clone, Copy, Debug)]
pub struct HeadRef<'a> {
    pub key: u64,
    pub parent: u64,
    pub name: &'a [u8],
    pub path: &'a [u8],
    pub time: u32,
    pub hidden: bool,
    pub outcome: Outcome,
    pub case_sensitive: bool,
    pub stamp: u64,
}

impl HeadRef<'_> {
    pub fn owned(&self) -> Header {
        Header {
            key: self.key,
            parent: self.parent,
            name: self.name.to_vec(),
            path: self.path.to_vec(),
            time: self.time,
            hidden: self.hidden,
            outcome: self.outcome,
            case_sensitive: self.case_sensitive,
            stamp: self.stamp,
        }
    }
}

/// The header of the `REPL` framed at `offset`, in place.
pub fn repl_head_at(list: &[u8], offset: u64) -> Option<HeadRef<'_>> {
    let mut at = Reader {
        bytes: repl_body(list, offset)?,
        at: 0,
    };
    let key = at.u64()?;
    let parent = at.u64()?;
    let stamp = at.u64()?;
    let time = at.u32()?;
    let flags = at.u8()?;
    let name_len = at.u16()? as usize;
    let path_len = at.u16()? as usize;
    at.bytes(4 + 4 + 4 + 2)?;
    Some(HeadRef {
        key,
        parent,
        name: at.bytes(name_len)?,
        path: at.bytes(path_len)?,
        time,
        hidden: flags & 0x10 != 0,
        outcome: Outcome::from_byte(flags),
        case_sensitive: flags & 0x08 != 0,
        stamp,
    })
}

/// The folder's own part of the `REPL` framed at `offset`, whether it is whole, and how many
/// children the folder holds after it; its children are not decoded.
pub fn repl_header_at(list: &[u8], offset: u64) -> Option<(Header, bool, u32)> {
    let mut at = Reader {
        bytes: repl_body(list, offset)?,
        at: 0,
    };
    let key = at.u64()?;
    let parent = at.u64()?;
    let stamp = at.u64()?;
    let time = at.u32()?;
    let flags = at.u8()?;
    let name_len = at.u16()? as usize;
    let path_len = at.u16()? as usize;
    at.bytes(8)?;
    let total = at.u32()?;
    at.bytes(2)?;
    let header = Header {
        key,
        parent,
        name: at.bytes(name_len)?.to_vec(),
        path: at.bytes(path_len)?.to_vec(),
        time,
        hidden: flags & 0x10 != 0,
        outcome: Outcome::from_byte(flags),
        case_sensitive: flags & 0x08 != 0,
        stamp,
    };
    Some((header, flags & 0x20 != 0, total))
}

/// The entry at `entry` bytes into the `REPL` framed at `offset`, and its two stamps.
pub fn repl_entry_at(list: &[u8], offset: u64, entry: u32) -> Option<(Entry, u64, u64)> {
    let mut at = Reader {
        bytes: list.get(offset as usize + entry as usize..)?,
        at: 0,
    };
    Entry::decode(&mut at)
}

/// An entry where its bytes lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryIn<'a> {
    pub name: &'a [u8],
    pub kind: Kind,
    pub hidden: bool,
    pub kib: u32,
    pub time: u32,
    pub key: u64,
}

/// The entry at `entry` bytes into the `REPL` framed at `offset`, in place.
pub fn repl_entry_in(list: &[u8], offset: u64, entry: u32) -> Option<EntryIn<'_>> {
    let mut at = Reader {
        bytes: list.get(offset as usize + entry as usize..)?,
        at: 0,
    };
    let byte = at.u8()?;
    let kind = Kind::from_byte(byte & KIND)?;
    let kib = at.u32()?;
    let time = at.u32()?;
    let key = if kind.keyed() { at.u64()? } else { 0 };
    at.bytes(8 * (byte & (PLACED | ENTERED)).count_ones() as usize)?;
    let len = at.u16()? as usize;
    Some(EntryIn {
        name: at.bytes(len)?,
        kind,
        hidden: byte & HIDDEN != 0,
        kib,
        time,
        key,
    })
}

/// That entry's exact name, in place.
pub fn repl_entry_name_at(list: &[u8], offset: u64, entry: u32) -> Option<&[u8]> {
    let bytes = list.get(offset as usize + entry as usize..)?;
    let byte = *bytes.first()?;
    let kind = Kind::from_byte(byte & KIND)?;
    let stamps = (byte & (PLACED | ENTERED)).count_ones() as usize;
    let at = 1 + 4 + 4 + if kind.keyed() { 8 } else { 0 } + 8 * stamps;
    let len = u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize;
    bytes.get(at + 2..at + 2 + len)
}

/// The removed name at `entry` bytes into the `REPL` framed at `offset`, in place.
pub fn repl_removed_name_at(list: &[u8], offset: u64, entry: u32) -> Option<&[u8]> {
    let bytes = list.get(offset as usize + entry as usize..)?;
    let len = u16::from_le_bytes(bytes.get(0..2)?.try_into().ok()?) as usize;
    bytes.get(2..2 + len)
}

/// Where each changed entry and each removed name of the `REPL` framed at `offset` starts, in
/// bytes into its frame, and the frame's length.
pub fn repl_item_offsets(list: &[u8], offset: u64) -> Option<(Vec<u32>, Vec<u32>, u32)> {
    let body = repl_body(list, offset)?;
    let mut at = Reader { bytes: body, at: 0 };
    at.bytes(8 + 8 + 8 + 4 + 1)?;
    let name_len = at.u16()? as usize;
    let path_len = at.u16()? as usize;
    let changed = at.u32()?;
    let removed = at.u32()?;
    at.bytes(4 + 2)?;
    at.bytes(name_len)?;
    at.bytes(path_len)?;
    let mut entries = Vec::new();
    for _ in 0..changed {
        entries.push((FRAME + at.at) as u32);
        Entry::decode(&mut at)?;
    }
    let mut names = Vec::new();
    for _ in 0..removed {
        names.push((FRAME + at.at) as u32);
        let len = at.u16()? as usize;
        at.bytes(len)?;
    }
    Some((entries, names, (FRAME + body.len()) as u32))
}

/// Decodes every changed entry in the `REPL` framed at `offset` in one linear pass without
/// allocating `Vec<u8>` names, paired with each entry's frame-relative offset (`item`).
pub fn repl_changed_entries(list: &[u8], offset: u64) -> Option<Vec<(u32, EntryIn<'_>)>> {
    let body = repl_body(list, offset)?;
    let mut at = Reader { bytes: body, at: 0 };
    at.bytes(8 + 8 + 8 + 4 + 1)?;
    let name_len = at.u16()? as usize;
    let path_len = at.u16()? as usize;
    let changed = at.u32()? as usize;
    let _removed = at.u32()?;
    at.bytes(4 + 2)?;
    at.bytes(name_len)?;
    at.bytes(path_len)?;
    let mut out = Vec::with_capacity(changed.min(body.len().saturating_sub(at.at) / 11));
    for _ in 0..changed {
        let item = (FRAME + at.at) as u32;
        let byte = at.u8()?;
        let kind = Kind::from_byte(byte & KIND)?;
        let kib = at.u32()?;
        let time = at.u32()?;
        let key = if kind.keyed() { at.u64()? } else { 0 };
        at.bytes(8 * (byte & (PLACED | ENTERED)).count_ones() as usize)?;
        let len = at.u16()? as usize;
        let name = at.bytes(len)?;
        out.push((
            item,
            EntryIn {
                name,
                kind,
                hidden: byte & HIDDEN != 0,
                kib,
                time,
                key,
            },
        ));
    }
    Some(out)
}

/// Decodes every changed entry in the `REPL` framed at `offset` as owned [`Entry`] values in one
/// linear pass.
pub fn repl_changed_owned(list: &[u8], offset: u64) -> Option<Vec<Entry>> {
    let body = repl_body(list, offset)?;
    let mut at = Reader { bytes: body, at: 0 };
    at.bytes(8 + 8 + 8 + 4 + 1)?;
    let name_len = at.u16()? as usize;
    let path_len = at.u16()? as usize;
    let changed = at.u32()? as usize;
    let _removed = at.u32()?;
    at.bytes(4 + 2)?;
    at.bytes(name_len)?;
    at.bytes(path_len)?;
    let mut out = Vec::with_capacity(changed.min(body.len().saturating_sub(at.at) / 11));
    for _ in 0..changed {
        let (entry, _, _) = Entry::decode(&mut at)?;
        out.push(entry);
    }
    Some(out)
}

/// Finds a single changed entry by exact `want` name in the `REPL` framed at `offset` without
/// allocating for non-matching entries. Returns `None` on decode/bounds error (so `guarded()`
/// catches corruption, F1.7 M2), `Some(None)` if absent, or `Some(Some(entry))` if found.
pub fn repl_changed_find(list: &[u8], offset: u64, want: &[u8]) -> Option<Option<Entry>> {
    let body = repl_body(list, offset)?;
    let mut at = Reader { bytes: body, at: 0 };
    at.bytes(8 + 8 + 8 + 4 + 1)?;
    let name_len = at.u16()? as usize;
    let path_len = at.u16()? as usize;
    let changed = at.u32()? as usize;
    let _removed = at.u32()?;
    at.bytes(4 + 2)?;
    at.bytes(name_len)?;
    at.bytes(path_len)?;
    for _ in 0..changed {
        let byte = at.u8()?;
        let kind = Kind::from_byte(byte & KIND)?;
        let kib = at.u32()?;
        let time = at.u32()?;
        let key = if kind.keyed() { at.u64()? } else { 0 };
        at.bytes(8 * (byte & (PLACED | ENTERED)).count_ones() as usize)?;
        let len = at.u16()? as usize;
        let name = at.bytes(len)?;
        if name == want {
            return Some(Some(Entry {
                name: name.to_vec(),
                kind,
                hidden: byte & HIDDEN != 0,
                kib,
                time,
                key,
            }));
        }
    }
    Some(None)
}

/// Returns the `changed` entry count stored in the header of the `REPL` framed at `offset`.
pub fn repl_changed_count(list: &[u8], offset: u64) -> Option<usize> {
    let body = repl_body(list, offset)?;
    let mut at = Reader { bytes: body, at: 0 };
    at.bytes(8 + 8 + 8 + 4 + 1)?;
    let _name_len = at.u16()?;
    let _path_len = at.u16()?;
    Some(at.u32()? as usize)
}
