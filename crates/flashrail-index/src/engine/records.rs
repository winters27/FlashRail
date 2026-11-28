//! The change list's format (design 4.1): its one-sector header, the framed records `REPL` and
//! `COMMIT`, the difference a `REPL` holds, and names as WTF-8.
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
//! - **`COMMIT`**: the journal id, the applied cursor and its fingerprint, the stamp counter,
//!   the flags and the pending set (empty until card F1.2b).
//! - **Header**: one 512-byte sector with its own CRC in its last four bytes: magic, unit, the
//!   base `n` and list `k`, the floor stamp and the last `COMMIT` when it was written.
//!
//! Keys are 64-bit NTFS file references with their sequence numbers; ReFS's 128 bits widen the
//! format at card F1.5b. Names are WTF-8: UTF-16 with an unpaired surrogate kept, compared as
//! bytes, which orders them by code point.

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

    fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.kind as u8 | if self.hidden { 0x80 } else { 0 });
        out.extend(self.kib.to_le_bytes());
        out.extend(self.time.to_le_bytes());
        if self.kind.keyed() {
            out.extend(self.key.to_le_bytes());
        }
        out.extend((self.name.len() as u16).to_le_bytes());
        out.extend(&self.name);
    }

    fn decode(at: &mut Reader<'_>) -> Option<Self> {
        let byte = at.u8()?;
        let kind = Kind::from_byte(byte & 0x7F)?;
        let kib = at.u32()?;
        let time = at.u32()?;
        let key = if kind.keyed() { at.u64()? } else { 0 };
        let len = at.u16()? as usize;
        let name = at.bytes(len)?.to_vec();
        Some(Entry {
            name,
            kind,
            hidden: byte & 0x80 != 0,
            kib,
            time,
            key,
        })
    }
}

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
}

impl Repl {
    /// The record's length with its frame: 56 bytes plus the name, the path and the entries.
    pub fn encoded_len(&self) -> usize {
        REPL_FIXED
            + self.header.name.len()
            + self.header.path.len()
            + self.changed.iter().map(Entry::encoded_len).sum::<usize>()
            + self.removed.iter().map(|name| 2 + name.len()).sum::<usize>()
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
        for entry in &self.changed {
            entry.encode(&mut body);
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
        for _ in 0..changed {
            entries.push(Entry::decode(&mut at)?);
        }
        let mut names = Vec::with_capacity(removed.min(1 << 20));
        for _ in 0..removed {
            let len = at.u16()? as usize;
            names.push(at.bytes(len)?.to_vec());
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
        })
    }
}

/// What a `COMMIT` holds, and a header carries of the last one (design 4.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    /// The applied cursor, when the unit has one worth keeping.
    pub cursor: Option<Cursor>,
    /// The stamp counter: every listing took a stamp below it.
    pub stamps: u64,
    /// The flags (a compare crawl running since USN `since`, card F1.2b).
    pub flags: u8,
    pub since: u64,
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
        // The pending set: empty until card F1.2b.
        out.extend(0u32.to_le_bytes());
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
        let pending = at.u32()? as usize;
        for _ in 0..pending {
            at.u64()?;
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
        })
    }

    /// The framed record.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(1 + COMMIT_BODY);
        body.push(KIND_COMMIT);
        self.encode_body(&mut body);
        frame(&body)
    }
}

/// A list's header (design 4.1): its own CRC, so a torn one is seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

impl ListHeader {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER);
        out.extend(MAGIC);
        out.extend(1u32.to_le_bytes());
        out.extend(self.unit.to_le_bytes());
        out.extend(self.base.to_le_bytes());
        out.extend(self.list.to_le_bytes());
        out.extend(self.floor.to_le_bytes());
        self.last.encode_body(&mut out);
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
            at: 8,
        };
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
            KIND_COMMIT => Commit::decode_body(&mut Reader {
                bytes: &body[1..],
                at: 0,
            })
            .map(Record::Commit),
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
