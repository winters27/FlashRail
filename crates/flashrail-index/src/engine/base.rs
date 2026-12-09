//! A unit's base (design 3.3): immutable files in `<unit>\base-<n>\`, built once by a crawl or a
//! rebuild and read in place.
//!
//! | File | Content | Bytes |
//! | --- | --- | --- |
//! | `header.bin` | magic, version, the unit, entries and folders, the root's key, the scope versions and the scope's digest it was built under, the rank order's 512 bucket starts, the time order's demoted boundary, each file's length and CRC32, its own CRC | 2.2 KB |
//! | `nodes.bin` | per entry in rank order: its folder's ordinal, its name's offset and length, its kind, its flags (hidden, demoted, and for a folder entry its case-sensitive bit and outcome) | 12 an entry |
//! | `facts.bin` | per entry: write time and size in KiB | 8 |
//! | `names.bin` | the names, WTF-8, in rank order | the names |
//! | `sig.bin` | per entry: characters anywhere, at word starts, adjacent pairs, 64 bits each (the scan's pre-check) | 24 |
//! | `xh.bin` | per entry: the hash `ext:` compares, 0 for none | 4 |
//! | `prank.bin` | per entry: its place in displayed-path byte order | 4 |
//! | `time.bin`, `tpos.bin` | ranks in the time order; each rank's position in it | 8 |
//! | `folders.bin` | per folder ordinal: its key and the first and one-past-last prank below it | 16 a folder |
//! | `fents.bin` | per folder ordinal: its own entry's rank (none for the root) | 4 |
//! | `fkeys.bin` | (key, ordinal) sorted by key | 12 |
//! | `kids.bin`, `kidx.bin` | per folder ordinal, its path keys in byte order: an entry's rank, or (top bit) a child folder's ordinal for its subtree; and where each folder's keys start | 4 an entry and 4 a folder, and 4 a folder |
//! | `terms.fst`, `post.bin` | FST term dictionary (`s`, `w`, `i`, `p`, `n`, `f`, `x`, `d`) and varint-delta postings | ~43 an entry |
//! | `size.bin` | non-folder answering ranks sorted by `(kib, rank)` | ~3.7 an entry |
//! | `pfx.bin` | 1- and 2-byte prefix `s` posting counts, `f` term counts, and up to 8 stored post-spread folder bit sets | ~70 KB at P0 |
//!
//! Folder ordinals run in depth-first order, so a folder's parent always has a smaller one, and
//! ordinal 0 is the unit's root.

use super::order;
use super::records::{crc32, Kind, Outcome, Reader};
use crate::platform::{MapId, MappingFaults, RangeId, Storage, StoreError};

/// The base's files, in the order the header lists them.
pub const FILES: [&str; 17] = [
    "nodes.bin",
    "facts.bin",
    "names.bin",
    "sig.bin",
    "xh.bin",
    "prank.bin",
    "time.bin",
    "tpos.bin",
    "folders.bin",
    "fents.bin",
    "fkeys.bin",
    "kids.bin",
    "kidx.bin",
    "terms.fst",
    "post.bin",
    "size.bin",
    "pfx.bin",
];

pub const NODE: usize = 12;
pub const SUB: u32 = 0x8000_0000;
pub const NO_ENTRY: u32 = u32::MAX;

pub const F_HIDDEN: u8 = 1;
pub const F_DEMOTED: u8 = 2;
pub const F_CASE: u8 = 4;

/// A one- or two-byte prefix whose `f` terms exceed this gets a stored post-spread folder bit set
/// in `pfx.bin` (SECTION-F13B 2.1).
pub const STORED_SET_CAP: u32 = 4_096;
/// At most this many stored sets live in `pfx.bin` (the prefixes with the most `f` terms first).
pub const MAX_STORED_SETS: usize = 8;

const MAGIC: &[u8; 4] = b"FRBS";
/// The header's version: the only one read (F1.3b B1).
const VERSION: u32 = 3;
const PFX_MAGIC: &[u8; 4] = b"FRPX";
const PFX_VERSION: u32 = 1;
const PFX_HEADER: usize = 20;
const PFX_ENTRY: usize = 16;

/// The base folder of `unit`'s base `n`.
pub fn folder_name(unit: u32, n: u64) -> String {
    format!("{unit}\\base-{n}")
}

pub fn file_name(unit: u32, n: u64, file: &str) -> String {
    format!("{}\\{file}", folder_name(unit, n))
}

/// What the header says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub unit: u32,
    pub entries: u32,
    pub folders: u32,
    pub root: u64,
    pub noise_version: u32,
    pub defaults_version: u32,
    /// The digest of the unit's scope at the snapshot it was built from.
    pub digest: u64,
    /// Hash of the answering roots' keys in settings order at build time (SECTION-F13B 6.4).
    pub roots_hash: u64,
    /// Hash of the compiled-in `SYSTEM` list at build time (SECTION-F13B 6.4).
    pub system_hash: u64,
    /// Exact number of dictionary terms in `terms.fst` (SECTION-F13B 6.9).
    pub terms: u64,
    /// The first rank of each of the 512 buckets, and the end.
    pub buckets: Vec<u32>,
    /// Maximum joining-mark count of any entry in each of the 512 buckets.
    pub maxmarks: Vec<u32>,
    /// The first time-order position of a demoted entry.
    pub tdemoted: u32,
    pub lengths: [u64; 17],
    pub crcs: [u32; 17],
}

impl Header {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4400);
        out.extend(MAGIC);
        out.extend(VERSION.to_le_bytes());
        out.extend(self.unit.to_le_bytes());
        out.extend(self.entries.to_le_bytes());
        out.extend(self.folders.to_le_bytes());
        out.extend(self.root.to_le_bytes());
        out.extend(self.noise_version.to_le_bytes());
        out.extend(self.defaults_version.to_le_bytes());
        out.extend(self.digest.to_le_bytes());
        out.extend(self.roots_hash.to_le_bytes());
        out.extend(self.system_hash.to_le_bytes());
        out.extend(self.terms.to_le_bytes());
        out.extend(self.tdemoted.to_le_bytes());
        for start in &self.buckets {
            out.extend(start.to_le_bytes());
        }
        for marks in &self.maxmarks {
            out.extend(marks.to_le_bytes());
        }
        for len in &self.lengths {
            out.extend(len.to_le_bytes());
        }
        for crc in &self.crcs {
            out.extend(crc.to_le_bytes());
        }
        let crc = crc32(&out);
        out.extend(crc.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 || &bytes[..4] != MAGIC {
            return None;
        }
        let (body, crc) = bytes.split_at(bytes.len() - 4);
        if crc32(body) != u32::from_le_bytes(crc.try_into().ok()?) {
            return None;
        }
        let mut at = Reader { bytes: body, at: 4 };
        if at.u32()? != VERSION {
            return None;
        }
        let unit = at.u32()?;
        let entries = at.u32()?;
        let folders = at.u32()?;
        let root = at.u64()?;
        let noise_version = at.u32()?;
        let defaults_version = at.u32()?;
        let digest = at.u64()?;
        let roots_hash = at.u64()?;
        let system_hash = at.u64()?;
        let terms = at.u64()?;
        let tdemoted = at.u32()?;
        let mut buckets = Vec::with_capacity(513);
        for _ in 0..513 {
            buckets.push(at.u32()?);
        }
        let mut maxmarks = Vec::with_capacity(512);
        for _ in 0..512 {
            maxmarks.push(at.u32()?);
        }
        let mut lengths = [0u64; 17];
        for len in &mut lengths {
            *len = at.u64()?;
        }
        let mut crcs = [0u32; 17];
        for one in &mut crcs {
            *one = at.u32()?;
        }
        if at.at != body.len() {
            return None;
        }
        Some(Header {
            unit,
            entries,
            folders,
            root,
            noise_version,
            defaults_version,
            digest,
            roots_hash,
            system_hash,
            terms,
            buckets,
            maxmarks,
            tdemoted,
            lengths,
            crcs,
        })
    }
}

impl Header {
    /// Whether `files` are the files this header tells of: each one's length, its size for so
    /// many entries and folders, and with `crcs` its CRC. The bytes whose CRCs were checked.
    fn fits(&self, files: &[&[u8]; 17], crcs: bool) -> Option<u64> {
        for (at, file) in files.iter().enumerate() {
            if file.len() as u64 != self.lengths[at] || (crcs && crc32(file) != self.crcs[at]) {
                return None;
            }
        }
        let entries = self.entries as usize;
        let folders = self.folders as usize;
        let size_ok = files[15].len() % 4 == 0 && files[15].len() / 4 <= entries;
        let sizes = [
            entries * NODE,
            entries * 8,
            files[2].len(),
            entries * 24,
            entries * 4,
            entries * 4,
            entries * 4,
            entries * 4,
            folders * 16,
            folders * 4,
            folders * 12,
            files[11].len(),
            (folders + 1) * 4,
            files[13].len(),
            files[14].len(),
            files[15].len(),
            files[16].len(),
        ];
        let right = files
            .iter()
            .zip(sizes)
            .all(|(file, size)| file.len() == size);
        if !right
            || !size_ok
            || self.buckets.len() != 513
            || self.maxmarks.len() != 512
            || folders == 0
        {
            return None;
        }
        Some(if crcs { self.lengths.iter().sum() } else { 0 })
    }
}

/// Hash of a unit's answering roots' `(key, entered)` in settings order (SECTION-F13B 1, 6.4).
/// Including each root's `entered` bit ensures an exclusion added or removed between nested roots
/// flips `roots_hash` (ending strict order and marking a rebuild) while leaf exclusions leave it
/// unchanged.
pub fn roots_hash(roots: impl IntoIterator<Item = (u64, bool)>) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut count = 0u64;
    for (key, entered) in roots {
        count += 1;
        for b in key.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= u64::from(entered);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    for b in count.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Hash of the compiled-in `SYSTEM` folder list (SECTION-F13B 1, 6.4).
pub fn system_hash() -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let list = flashrail_match::scope::SYSTEM;
    for b in (list.len() as u64).to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    for name in list {
        for b in (name.len() as u64).to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        for &b in name.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Number of joining marks (`-`, `.`, `'`, U+2019) in a name.
pub fn joining_marks(name: &str) -> u32 {
    name.chars()
        .filter(|c| matches!(c, '-' | '.' | '\'' | '\u{2019}'))
        .count() as u32
}

/// The pre-check columns of a name (P2 `flashrail_match::derive::signature`): three 64-bit masks.
pub fn signature(name: &str) -> (u64, u64, u64) {
    flashrail_match::derive::signature(name)
}

/// The frozen P0 synthetic file size in KiB (`ex.rs` `kib_of`, checksum `b541527989fe52f8`,
/// SECTION-F13B 8.2 / M15).
pub fn kib_of(name: &str, mtime: u32) -> u32 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for part in [name.as_bytes(), &mtime.to_le_bytes()] {
        for &b in part {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h ^= h >> 29;
    let pick = (h % 10_000) as u32;
    let in_band = (h >> 20) as u32;
    let (lo, hi) = match pick {
        0..=3_499 => (0, 4),
        3_500..=6_999 => (4, 64),
        7_000..=8_999 => (64, 1_024),
        9_000..=9_799 => (1_024, 10_240),
        9_800..=9_979 => (10_240, 102_400),
        9_980..=9_998 => (102_400, 1_048_576),
        _ => (1_048_576, 8_388_608),
    };
    lo + in_band % (hi - lo)
}

/// One entry of `pfx.bin` for a one- or two-byte prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PfxEntry {
    pub s_postings: u64,
    pub f_terms: u32,
    pub set_idx: Option<u8>,
}

/// Zero-copy view over `pfx.bin`: sorted 1- and 2-byte prefix counts and up to 8 stored
/// post-spread folder bit sets (SECTION-F13B 2.1).
#[derive(Clone, Copy, Debug)]
pub struct PfxView<'a> {
    bytes: &'a [u8],
    prefix_count: usize,
    set_count: usize,
    bit_bytes: usize,
}

impl<'a> PfxView<'a> {
    pub fn open(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < PFX_HEADER || &bytes[..4] != PFX_MAGIC {
            return None;
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        if version != PFX_VERSION {
            return None;
        }
        let prefix_count = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
        let set_count = u32::from_le_bytes(bytes[12..16].try_into().ok()?) as usize;
        let bit_bytes = u32::from_le_bytes(bytes[16..20].try_into().ok()?) as usize;
        if set_count > MAX_STORED_SETS {
            return None;
        }
        let table_bytes = prefix_count.checked_mul(PFX_ENTRY)?;
        let set_stride = 4usize.checked_add(bit_bytes)?;
        let sets_bytes = set_count.checked_mul(set_stride)?;
        let expected = PFX_HEADER.checked_add(table_bytes)?.checked_add(sets_bytes)?;
        if bytes.len() != expected {
            return None;
        }
        Some(PfxView {
            bytes,
            prefix_count,
            set_count,
            bit_bytes,
        })
    }

    pub fn prefix_count(&self) -> usize {
        self.prefix_count
    }

    pub fn set_count(&self) -> usize {
        self.set_count
    }

    pub fn bit_bytes(&self) -> usize {
        self.bit_bytes
    }

    /// Looks up a 1- or 2-byte prefix in the sorted table.
    pub fn get(&self, prefix: &[u8]) -> Option<PfxEntry> {
        let key: [u8; 3] = match prefix {
            [b0] => [1, *b0, 0],
            [b0, b1] => [2, *b0, *b1],
            _ => return None,
        };
        let (mut lo, mut hi) = (0usize, self.prefix_count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let off = PFX_HEADER + mid * PFX_ENTRY;
            let cur = [self.bytes[off], self.bytes[off + 1], self.bytes[off + 2]];
            match cur.cmp(&key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let set_raw = self.bytes[off + 3];
                    let set_idx = (set_raw != 0xFF && usize::from(set_raw) < self.set_count)
                        .then_some(set_raw);
                    let f_terms = u32::from_le_bytes(
                        self.bytes[off + 4..off + 8].try_into().expect("four"),
                    );
                    let s_postings = u64::from_le_bytes(
                        self.bytes[off + 8..off + 16].try_into().expect("eight"),
                    );
                    return Some(PfxEntry {
                        s_postings,
                        f_terms,
                        set_idx,
                    });
                }
            }
        }
        None
    }

    /// Returns the `(prefix_bytes, bits)` of stored set `idx`.
    pub fn stored_set(&self, idx: usize) -> Option<(&'a [u8], &'a [u8])> {
        if idx >= self.set_count {
            return None;
        }
        let sets_start = PFX_HEADER + self.prefix_count * PFX_ENTRY;
        let off = sets_start + idx * (4 + self.bit_bytes);
        let len = usize::from(self.bytes[off]);
        if !(1..=2).contains(&len) {
            return None;
        }
        let pfx = &self.bytes[off + 1..off + 1 + len];
        let bits = &self.bytes[off + 4..off + 4 + self.bit_bytes];
        Some((pfx, bits))
    }

    /// Returns the stored post-spread bit set for a 1- or 2-byte prefix, if one is stored.
    pub fn stored_set_for(&self, prefix: &[u8]) -> Option<&'a [u8]> {
        let entry = self.get(prefix)?;
        let idx = usize::from(entry.set_idx?);
        self.stored_set(idx).map(|(_, bits)| bits)
    }

    /// Encodes `pfx.bin` from sorted `(key, s_postings, f_terms, set_idx)` rows and stored sets.
    pub fn encode(
        folders: u32,
        entries: &[([u8; 3], u64, u32, u8)],
        sets: &[([u8; 3], Vec<u8>)],
    ) -> Vec<u8> {
        let bit_bytes = (folders as usize).div_ceil(64).max(1) * 8;
        let total = PFX_HEADER + entries.len() * PFX_ENTRY + sets.len() * (4 + bit_bytes);
        let mut out = Vec::with_capacity(total);
        out.extend(PFX_MAGIC);
        out.extend(PFX_VERSION.to_le_bytes());
        out.extend((entries.len() as u32).to_le_bytes());
        out.extend((sets.len() as u32).to_le_bytes());
        out.extend((bit_bytes as u32).to_le_bytes());
        for &(key, s_postings, f_terms, set_idx) in entries {
            out.push(key[0]);
            out.push(key[1]);
            out.push(key[2]);
            out.push(set_idx);
            out.extend(f_terms.to_le_bytes());
            out.extend(s_postings.to_le_bytes());
        }
        for (key, bits) in sets {
            debug_assert_eq!(bits.len(), bit_bytes);
            out.push(key[0]);
            out.push(key[1]);
            out.push(key[2]);
            out.push(0);
            out.extend_from_slice(bits);
        }
        out
    }
}

/// The hash `ext:` compares: after the last dot, not a leading one, ASCII case folded; 0 for
/// none.
pub fn ext_hash(name: &str) -> u32 {
    match name.rfind('.') {
        Some(dot) if dot != 0 && dot + 1 < name.len() => {
            let mut hash = 0x811C_9DC5u32;
            for byte in name[dot + 1..].to_ascii_lowercase().bytes() {
                hash ^= u32::from(byte);
                hash = hash.wrapping_mul(0x0100_0193);
            }
            hash | 1
        }
        _ => 0,
    }
}

/// One entry as `nodes.bin` and `facts.bin` hold it.
#[derive(Clone, Copy, Debug)]
pub struct EntryRef<'a> {
    pub folder: u32,
    pub name: &'a [u8],
    pub kind: Kind,
    pub flags: u8,
    pub time: u32,
    pub kib: u32,
}

impl EntryRef<'_> {
    pub fn hidden(&self) -> bool {
        self.flags & F_HIDDEN != 0
    }
    pub fn demoted(&self) -> bool {
        self.flags & F_DEMOTED != 0
    }
}

/// A mapped file: its mapping, and the range its in-page errors are told by (design 9), when the
/// platform keeps one.
pub type Mapping = (MapId, Option<RangeId>);

/// Clears each mapping's range and unmaps it.
pub fn unmap(
    maps: &[Mapping],
    io: &mut dyn Storage,
    mut faults: Option<&mut dyn MappingFaults>,
) {
    for (map, range) in maps {
        if let (Some(range), Some(faults)) = (range, faults.as_deref_mut()) {
            faults.clear(*range);
        }
        io.unmap(*map);
    }
}

/// Where a base's files are.
#[derive(Debug)]
enum Files {
    /// In memory: a unit's base of its root alone, and one read whole.
    Held(Vec<Vec<u8>>),
    /// Mapped, but the empty ones: a file of length 0 is not mapped.
    Mapped([Option<Mapping>; 17]),
}

/// A base: its header, and its files, read through a [`BaseView`]. Immutable once built, so the
/// writer and the search side share one.
#[derive(Debug)]
pub struct Base {
    pub n: u64,
    pub header: Header,
    files: Files,
    /// The bytes whose CRCs were checked when it was read: all its files' at a new base's first
    /// open, none at the open of a base `CURRENT` names.
    pub checked: u64,
}

/// A base's files, read where they are. It borrows the store, so nothing is written while it
/// lives, and its reads do not fail.
#[derive(Clone, Copy, Debug)]
pub struct BaseView<'a> {
    pub header: &'a Header,
    files: [&'a [u8]; 17],
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().expect("four"))
}

impl Base {
    /// The base of a unit that has none yet: its root alone, no entries.
    pub fn empty(unit: u32, root: u64) -> Self {
        let built = super::build::empty(unit, root, 0);
        Base::from_files(0, &built.header.encode(), built.files, true).expect("an empty base reads")
    }

    /// A base from its header's bytes and its files: the header's CRC and every file's length
    /// checked, and with `crcs` every file's CRC too, which a new base gets once, at its first
    /// open after its build (design 3.3). A base `CURRENT` names was checked so before it was
    /// named.
    pub fn from_files(n: u64, header: &[u8], files: Vec<Vec<u8>>, crcs: bool) -> Option<Self> {
        let header = Header::decode(header)?;
        if files.len() != FILES.len() {
            return None;
        }
        let held: [&[u8]; 17] = std::array::from_fn(|at| files[at].as_slice());
        let checked = header.fits(&held, crcs)?;
        Some(Base {
            n,
            header,
            files: Files::Held(files),
            checked,
        })
    }

    /// Opens `base-<n>\` of `unit` where it is mapped, the same checks made as
    /// [`Base::from_files`] makes; `None` when it is not sound, with nothing of it left mapped.
    pub fn open_mapped(
        io: &mut dyn Storage,
        faults: Option<&mut dyn MappingFaults>,
        unit: u32,
        n: u64,
        crcs: bool,
    ) -> Result<Option<Self>, StoreError> {
        let header = match io.read(&file_name(unit, n, "header.bin")) {
            Ok(bytes) => Header::decode(&bytes),
            Err(StoreError::Stopped) => return Err(StoreError::Stopped),
            Err(_) => None,
        };
        let Some(header) = header else {
            return Ok(None);
        };
        let mut maps: [Option<Mapping>; 17] = [None; 17];
        let mut mapped = Ok(true);
        for (at, name) in FILES.iter().enumerate() {
            let file = file_name(unit, n, name);
            if header.lengths[at] == 0 {
                match io.read(&file) {
                    Ok(bytes) if bytes.is_empty() => continue,
                    Err(StoreError::Stopped) => mapped = Err(StoreError::Stopped),
                    _ => mapped = Ok(false),
                }
                break;
            }
            match io.map(&file, true) {
                Ok(map) => maps[at] = Some((map, None)),
                Err(StoreError::Stopped) => {
                    mapped = Err(StoreError::Stopped);
                    break;
                }
                Err(_) => {
                    mapped = Ok(false);
                    break;
                }
            }
        }
        let mut base = Base {
            n,
            header,
            files: Files::Mapped(maps),
            checked: 0,
        };
        // Each file's place, for its range.
        let sound = match mapped {
            Ok(true) => base.view(&*io).map(|view| {
                let checked = base.header.fits(&view.files, crcs)?;
                let places = view.files.map(|file| (file.as_ptr() as usize, file.len()));
                Some((checked, places))
            }),
            Ok(false) => Ok(None),
            Err(error) => Err(error),
        };
        match sound {
            Ok(Some((checked, places))) => {
                base.checked = checked;
                if let (Files::Mapped(maps), Some(faults)) = (&mut base.files, faults) {
                    for (map, (start, len)) in maps.iter_mut().zip(places) {
                        if let Some((_, range)) = map {
                            *range = faults.register(start, len);
                        }
                    }
                }
                Ok(Some(base))
            }
            Ok(None) => {
                unmap(&base.maps(), io, None);
                Ok(None)
            }
            Err(error) => {
                unmap(&base.maps(), io, None);
                Err(error)
            }
        }
    }

    pub fn entries(&self) -> u32 {
        self.header.entries
    }

    pub fn folders(&self) -> u32 {
        self.header.folders
    }

    /// Every byte the base's files hold.
    pub fn bytes(&self) -> u64 {
        self.header.lengths.iter().sum()
    }

    /// Its files, read where they are. A stopped store and a mapping that is gone answer no view.
    pub fn view<'a>(&'a self, io: &'a dyn Storage) -> Result<BaseView<'a>, StoreError> {
        let mut files: [&'a [u8]; 17] = [&[]; 17];
        match &self.files {
            Files::Held(held) => {
                for (slot, file) in files.iter_mut().zip(held) {
                    *slot = file;
                }
            }
            Files::Mapped(maps) => {
                for (slot, map) in files.iter_mut().zip(maps) {
                    if let Some((map, _)) = map {
                        *slot = io.mapped(*map)?;
                    }
                }
            }
        }
        Ok(BaseView {
            header: &self.header,
            files,
        })
    }

    /// Its mappings, none for one in memory.
    pub fn maps(&self) -> Vec<Mapping> {
        match &self.files {
            Files::Held(_) => Vec::new(),
            Files::Mapped(maps) => maps.iter().flatten().copied().collect(),
        }
    }
}

impl<'a> BaseView<'a> {
    pub fn entries(&self) -> u32 {
        self.header.entries
    }

    pub fn folders(&self) -> u32 {
        self.header.folders
    }

    fn file(&self, at: usize) -> &'a [u8] {
        self.files[at]
    }

    /// Fast 4-byte lookup of an entry's parent folder ordinal from `nodes.bin` alone (no touch of
    /// `facts.bin` or `names.bin`).
    #[inline]
    pub fn entry_folder(&self, rank: u32) -> u32 {
        let nodes = self.file(0);
        let at = rank as usize * NODE;
        u32::from_le_bytes(nodes[at..at + 4].try_into().expect("four"))
    }

    pub fn entry(&self, rank: u32) -> EntryRef<'a> {
        let nodes = self.file(0);
        let at = rank as usize * NODE;
        let node = &nodes[at..at + NODE];
        let off = u32::from_le_bytes(node[4..8].try_into().expect("four")) as usize;
        let len = u16::from_le_bytes(node[8..10].try_into().expect("two")) as usize;
        let facts = self.file(1);
        let fact = rank as usize * 8;
        EntryRef {
            folder: u32::from_le_bytes(node[0..4].try_into().expect("four")),
            name: &self.file(2)[off..off + len],
            kind: Kind::from_byte(node[10]).unwrap_or(Kind::File),
            flags: node[11],
            time: u32::from_le_bytes(facts[fact..fact + 4].try_into().expect("four")),
            kib: u32::from_le_bytes(facts[fact + 4..fact + 8].try_into().expect("four")),
        }
    }

    /// Lightweight view reading only `nodes.bin` and `names.bin` (skipping `facts.bin`) for fast
    /// name-only filtered scans (F1.7).
    #[inline]
    pub fn entry_node(&self, rank: u32) -> (u32, &'a [u8], Kind, u8) {
        let nodes = self.file(0);
        let at = rank as usize * NODE;
        let node = &nodes[at..at + NODE];
        let off = u32::from_le_bytes(node[4..8].try_into().expect("four")) as usize;
        let len = u16::from_le_bytes(node[8..10].try_into().expect("two")) as usize;
        (
            u32::from_le_bytes(node[0..4].try_into().expect("four")),
            &self.file(2)[off..off + len],
            Kind::from_byte(node[10]).unwrap_or(Kind::File),
            node[11],
        )
    }

    /// A folder entry's outcome, from its flags.
    pub fn outcome_of(flags: u8) -> Outcome {
        Outcome::from_byte(flags >> 3)
    }

    pub fn sig(&self, rank: u32) -> (u64, u64, u64) {
        let sig = self.file(3);
        let at = rank as usize * 24;
        let word = |from: usize| {
            u64::from_le_bytes(sig[at + from..at + from + 8].try_into().expect("eight"))
        };
        (word(0), word(8), word(16))
    }

    pub fn xh(&self, rank: u32) -> u32 {
        u32_at(self.file(4), rank as usize)
    }

    pub fn prank(&self, rank: u32) -> u32 {
        u32_at(self.file(5), rank as usize)
    }

    /// The rank at time-order position `at`.
    pub fn time_rank(&self, at: u32) -> u32 {
        u32_at(self.file(6), at as usize)
    }

    pub fn tpos(&self, rank: u32) -> u32 {
        u32_at(self.file(7), rank as usize)
    }

    pub fn folder_key(&self, ordinal: u32) -> u64 {
        let at = ordinal as usize * 16;
        u64::from_le_bytes(self.file(8)[at..at + 8].try_into().expect("eight"))
    }

    /// The first and one-past-last prank below a folder.
    pub fn sub(&self, ordinal: u32) -> (u32, u32) {
        let at = ordinal as usize * 16;
        let bytes = self.file(8);
        (
            u32::from_le_bytes(bytes[at + 8..at + 12].try_into().expect("four")),
            u32::from_le_bytes(bytes[at + 12..at + 16].try_into().expect("four")),
        )
    }

    /// A folder's own entry, none for the root.
    pub fn folder_entry(&self, ordinal: u32) -> Option<u32> {
        let rank = u32_at(self.file(9), ordinal as usize);
        (rank != NO_ENTRY).then_some(rank)
    }

    /// The ordinal of the folder with `key`.
    pub fn ordinal(&self, key: u64) -> Option<u32> {
        let fkeys = self.file(10);
        let count = fkeys.len() / 12;
        let key_at = |at: usize| u64::from_le_bytes(fkeys[at * 12..at * 12 + 8].try_into().expect("eight"));
        let (mut lo, mut hi) = (0, count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if key_at(mid) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        (lo < count && key_at(lo) == key).then(|| {
            u32::from_le_bytes(fkeys[lo * 12 + 8..lo * 12 + 12].try_into().expect("four"))
        })
    }

    /// A folder's path keys in byte order: an entry's rank, or `SUB | ordinal` for a child
    /// folder's subtree.
    pub fn items(&self, ordinal: u32) -> &[u8] {
        let kidx = self.file(12);
        let from = u32_at(kidx, ordinal as usize) as usize;
        let to = u32_at(kidx, ordinal as usize + 1) as usize;
        &self.file(11)[from * 4..to * 4]
    }

    /// The `at`th path key of a folder's items.
    pub fn item(items: &[u8], at: usize) -> u32 {
        u32_at(items, at)
    }

    /// An item's key: its name, and whether it is a subtree.
    pub fn item_key(&self, item: u32) -> (&[u8], bool) {
        if item & SUB != 0 {
            let rank = self
                .folder_entry(item & !SUB)
                .expect("a child folder has an entry");
            (self.entry(rank).name, true)
        } else {
            (self.entry(item).name, false)
        }
    }

    /// A folder's children in exact-name byte order: the entry items alone.
    pub fn children(&self, ordinal: u32) -> impl Iterator<Item = u32> + '_ {
        let items = self.items(ordinal);
        (0..items.len() / 4)
            .map(move |at| Self::item(items, at))
            .filter(|item| item & SUB == 0)
    }

    /// How many children a folder holds.
    pub fn child_count(&self, ordinal: u32) -> usize {
        self.children(ordinal).count()
    }

    /// The child of a folder with exactly `name`, by one binary search of its path keys.
    pub fn child(&self, ordinal: u32, name: &[u8]) -> Option<u32> {
        let items = self.items(ordinal);
        let count = items.len() / 4;
        let (mut lo, mut hi) = (0, count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (key, sub) = self.item_key(Self::item(items, mid));
            if order::key_cmp(key, sub, name, false) == std::cmp::Ordering::Less {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        (lo < count)
            .then(|| Self::item(items, lo))
            .filter(|item| item & SUB == 0 && self.entry(*item).name == name)
    }

    /// A folder's parent's ordinal and its own name, from its entry.
    pub fn folder_parent(&self, ordinal: u32) -> Option<(u32, &[u8])> {
        let rank = self.folder_entry(ordinal)?;
        let entry = self.entry(rank);
        Some((entry.folder, entry.name))
    }

    /// A folder's listing outcome and case-sensitive bit (the root: listed).
    pub fn folder_facts(&self, ordinal: u32) -> (Outcome, bool) {
        match self.folder_entry(ordinal) {
            Some(rank) => {
                let flags = self.entry(rank).flags;
                (Self::outcome_of(flags), flags & F_CASE != 0)
            }
            None => (Outcome::Listed, false),
        }
    }

    /// The first rank of bucket `at` (0 to 512).
    pub fn bucket_start(&self, at: usize) -> u32 {
        self.header.buckets[at]
    }

    /// Maximum joining-mark count of any entry in bucket `at` (0 to 511).
    pub fn maxmarks(&self, at: usize) -> u32 {
        self.header.maxmarks[at]
    }

    /// Raw bytes of `terms.fst`.
    pub fn terms_bytes(&self) -> &'a [u8] {
        self.file(13)
    }

    /// Raw bytes of `post.bin`.
    pub fn post_bytes(&self) -> &'a [u8] {
        self.file(14)
    }

    /// Number of entries in `size.bin` (non-folder answering entries sorted by `(kib, rank)`).
    pub fn size_count(&self) -> u32 {
        (self.file(15).len() / 4) as u32
    }

    /// Rank at size-order position `at`.
    pub fn size_rank(&self, at: u32) -> u32 {
        u32_at(self.file(15), at as usize)
    }

    /// Raw bytes of `pfx.bin`.
    pub fn pfx_bytes(&self) -> &'a [u8] {
        self.file(16)
    }

    /// Decoded zero-copy view of `pfx.bin`.
    pub fn pfx(&self) -> Option<PfxView<'a>> {
        PfxView::open(self.file(16))
    }
}
