//! Building a base (design 3.3, 6.1): one depth-first walk of the live tree numbers every entry
//! in path byte order (`prank`, no path strings), then the rank order (demoted, length, prank)
//! and the time order (demoted, newest, prank) are integer sorts. Every sort runs in fixed runs
//! (8 MB Calm, 1 MB under Pressure, S5a): a sort that fits one run never touches the disk; one
//! that does not writes its runs to delete-on-close scratch and merges them, so the private
//! peak follows the run size, never the entry count. Every base file is written straight into
//! `base-<n>\` (design 6.1: nothing is renamed into place).
//!
//! The walk asks a [`Live`] source for each placed folder's content: the merge's tree at its
//! snapshot (current_tree, design 4.2), or a test's synthetic tree.
//!
//! A build is a [`BuildJob`], run a step at a time: the walk by so many folders a step, then the
//! rank pass, the time and folder pass, the rank joins, the keys and the header, one step each.
//! [`build`] runs one to its end.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};

use super::base::{
    self, Header, PfxView, F_CASE, F_DEMOTED, F_HIDDEN, FILES, MAX_STORED_SETS, NO_ENTRY,
    STORED_SET_CAP, SUB,
};
use super::memory::State;
use super::order;
use super::records::{text, Entry, Kind, Outcome};
use super::terms::{get_varint, TermRuns};
use crate::platform::{MapId, Storage, StoreError};

/// A placed folder's content as the build writes it: its outcome, its case-sensitive bit and its
/// entries sorted by exact name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderContent {
    pub outcome: Outcome,
    pub case_sensitive: bool,
    pub entries: Vec<Entry>,
}

/// Where the build reads the live tree.
pub trait Live {
    /// The content of the folder with `key`; `None` for a folder placed with no usable content,
    /// written with outcome `unlisted` and no children (design 6.1). `io` is the build's storage,
    /// for a source that reads through it.
    fn content(
        &mut self,
        io: &dyn Storage,
        key: u64,
    ) -> Result<Option<FolderContent>, StoreError>;

    /// Whether `parent`'s walk enters child `(name, kind)` as an ordinary folder under the scope
    /// in force (so demotion propagates from `parent` into the child; SECTION-F13B 6.2, 6.4).
    /// Standalone build tests without a scope inherit the default `Ok(true)`.
    fn enters(
        &mut self,
        _io: &dyn Storage,
        _parent: u64,
        _name: &[u8],
        _kind: Kind,
    ) -> Result<bool, StoreError> {
        Ok(true)
    }
}

/// What a build is asked to make.
#[derive(Clone, Debug)]
pub struct Plan {
    pub unit: u32,
    pub n: u64,
    pub root: u64,
    /// The keys of the answering named roots in this unit in settings order (typed roots first,
    /// then implicit; SECTION-F13B 6.4). An inner root takes over demotion only when its index is
    /// smaller than the governing outer root's, or when no root reached it.
    pub roots: Vec<u64>,
    pub demote_system: bool,
    /// Hash of the `SYSTEM` folder list recorded in the base header (defaults to
    /// [`base::system_hash`]).
    pub system_hash: u64,
    pub noise_version: u32,
    pub defaults_version: u32,
    /// The digest of the unit's scope at the snapshot.
    pub digest: u64,
    /// The run size of every sort, in bytes.
    pub run_bytes: usize,
    /// Which try at this base it is: scratch names carry it, so a try never meets a file an
    /// earlier one left.
    pub attempt: u32,
    /// The bytes written between two readings of the memory state inside a step.
    pub mem_check_bytes: u64,
}

/// The run size a build takes for its later sorts once memory is under Pressure.
pub const PRESSURE_RUN: usize = 1 << 20;

/// What a build wrote, and what it took.
#[derive(Clone, Debug, Default)]
pub struct Built {
    pub entries: u32,
    pub folders: u32,
    /// Runs written to scratch, and their bytes: none when every sort fit a run.
    pub runs: u32,
    pub run_bytes: u64,
}

// ------------------------------------------------------------------ CRC, incremental

struct Crc(u32);

impl Crc {
    fn new() -> Self {
        Crc(0xFFFF_FFFF)
    }
    fn add(&mut self, bytes: &[u8]) {
        // The same table as `records::crc32`, run over a stream.
        static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let mut table = [0u32; 256];
            for (n, slot) in table.iter_mut().enumerate() {
                let mut c = n as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
                *slot = c;
            }
            table
        });
        for &byte in bytes {
            self.0 = table[((self.0 ^ u32::from(byte)) & 0xFF) as usize] ^ (self.0 >> 8);
        }
    }
    fn done(&self) -> u32 {
        self.0 ^ 0xFFFF_FFFF
    }
}

// ------------------------------------------------------------------ files written in streams

/// A file written front to back through a buffer.
struct Out {
    name: String,
    len: u64,
    buf: Vec<u8>,
    crc: Crc,
    cap: usize,
}

impl Out {
    fn create(io: &mut dyn Storage, name: String, cap: usize) -> Result<Self, StoreError> {
        // Scratch goes with its handle (design 6.3); a base file stays.
        io.create(&name, name.ends_with(".tmp"))?;
        Ok(Out {
            name,
            len: 0,
            buf: Vec::new(),
            crc: Crc::new(),
            cap: cap.max(4096),
        })
    }

    fn put(&mut self, io: &mut dyn Storage, bytes: &[u8]) -> Result<(), StoreError> {
        self.crc.add(bytes);
        self.buf.extend_from_slice(bytes);
        if self.buf.len() >= self.cap {
            self.spill(io)?;
        }
        Ok(())
    }

    fn spill(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        if !self.buf.is_empty() {
            io.write(&self.name, self.len, &self.buf)?;
            self.len += self.buf.len() as u64;
            self.buf.clear();
        }
        Ok(())
    }

    fn finish(mut self, io: &mut dyn Storage) -> Result<(u64, u32), StoreError> {
        self.spill(io)?;
        Ok((self.len, self.crc.done()))
    }
}

// ------------------------------------------------------------------ sorts in fixed runs

/// A sorter holding less than this at its phase's end keeps it in memory rather than park it.
const PARK_MIN: usize = 256 * 1024;

/// Records sorted as bytes (their keys big-endian first), in runs of at most `run_bytes`.
/// Fixed-width records when `width` is nonzero, else each carries a 4-byte length.
struct Sorter {
    width: usize,
    run_bytes: usize,
    buf: Vec<u8>,
    /// Where each record of `buf` starts and how long it is.
    index: Vec<(u32, u32)>,
    runs: Vec<String>,
    scratch: String,
    made: u32,
    stats: (u32, u64),
}

impl Sorter {
    fn new(width: usize, run_bytes: usize, scratch: String) -> Self {
        Sorter {
            width,
            run_bytes: run_bytes.max(4096),
            buf: Vec::new(),
            index: Vec::new(),
            runs: Vec::new(),
            scratch,
            made: 0,
            stats: (0, 0),
        }
    }

    /// What one run holds at most: record bytes and index slots, together `run_bytes` allocated.
    /// Records of no fixed width get three quarters of it.
    fn plan(&self) -> (usize, usize) {
        if self.width == 0 {
            let slots = self.run_bytes / 4 / 8;
            (self.run_bytes - slots * 8, slots)
        } else {
            let slots = self.run_bytes / (self.width + 8);
            (slots * self.width, slots)
        }
    }

    fn push(&mut self, io: &mut dyn Storage, record: &[u8]) -> Result<(), StoreError> {
        debug_assert!(self.width == 0 || record.len() == self.width);
        let (bytes, slots) = self.plan();
        if !self.index.is_empty()
            && (self.index.len() >= slots || self.buf.len() + record.len() > bytes)
        {
            self.spill(io)?;
        }
        // Each buffer grows by doubling up to the plan's size exactly: a run's cost is what it
        // holds allocated, and a doubling past the plan would be up to half as much again.
        if self.index.len() == self.index.capacity() {
            let want = (self.index.capacity() * 2).max(64).min(slots).max(self.index.len() + 1);
            self.index.reserve_exact(want - self.index.len());
        }
        let need = self.buf.len() + record.len();
        if need > self.buf.capacity() {
            let want = (self.buf.capacity() * 2).max(1024).min(bytes).max(need);
            self.buf.reserve_exact(want - self.buf.len());
        }
        self.index.push((self.buf.len() as u32, record.len() as u32));
        self.buf.extend_from_slice(record);
        Ok(())
    }

    /// At the end of the phase that fills it, a sorter read only in a later phase writes what it
    /// holds as a run and frees its buffers, so the phases between hold none of it. Below
    /// [`PARK_MIN`] it keeps them: a small build stays in memory.
    fn park(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        if self.buf.capacity() + self.index.capacity() * 8 > PARK_MIN {
            self.spill(io)?;
            self.buf = Vec::new();
            self.index = Vec::new();
        }
        Ok(())
    }

    fn sort(&mut self) {
        let buf = &self.buf;
        self.index.sort_unstable_by(|a, b| {
            buf[a.0 as usize..(a.0 + a.1) as usize].cmp(&buf[b.0 as usize..(b.0 + b.1) as usize])
        });
    }

    fn spill(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        if self.index.is_empty() {
            return Ok(());
        }
        self.sort();
        let name = format!("{}-{}.tmp", self.scratch, self.made);
        self.made += 1;
        io.create(&name, true)?;
        let mut out = Vec::with_capacity((self.buf.len() + self.index.len() * 4).min(1 << 20));
        let mut at = 0u64;
        for &(from, len) in &self.index {
            if self.width == 0 {
                out.extend(len.to_le_bytes());
            }
            out.extend_from_slice(&self.buf[from as usize..(from + len) as usize]);
            if out.len() >= 1 << 20 {
                io.write(&name, at, &out)?;
                at += out.len() as u64;
                out.clear();
            }
        }
        if !out.is_empty() {
            io.write(&name, at, &out)?;
            at += out.len() as u64;
        }
        self.stats.0 += 1;
        self.stats.1 += at;
        self.runs.push(name);
        // Kept for the next run: grown again, it would hold the old and the new at once.
        self.buf.clear();
        self.index.clear();
        Ok(())
    }

    /// The records in order. With no run on disk, straight from memory. When more than
    /// `MAX_MERGE_FANIN` runs were spilled, reduces them in bounded 64-way passes so private
    /// merge memory stays O(1) even at 20M+ entries under Pressure.
    fn finish(mut self, io: &mut dyn Storage) -> Result<Merge, StoreError> {
        const MAX_MERGE_FANIN: usize = 64;
        if self.runs.is_empty() {
            self.sort();
            return Ok(Merge::Memory {
                buf: self.buf,
                index: self.index,
                at: 0,
                stats: self.stats,
            });
        }
        self.spill(io)?;
        self.buf = Vec::new();
        self.index = Vec::new();
        let write_cap = self.run_bytes.clamp(4096, 256 * 1024);
        while self.runs.len() > MAX_MERGE_FANIN {
            let batch: Vec<String> = self.runs.drain(..MAX_MERGE_FANIN).collect();
            let chunk = (self.run_bytes / batch.len()).clamp(4096, 16 * 1024);
            let mut readers = Vec::with_capacity(batch.len());
            let mut heap = BinaryHeap::with_capacity(batch.len());
            for (at, name) in batch.iter().enumerate() {
                let map = io.map(name, true)?;
                let mut reader = RunReader {
                    name: name.clone(),
                    map,
                    pos: 0,
                    buf: Vec::new(),
                    at: 0,
                    chunk,
                    done: false,
                };
                if let Some(record) = reader.next(io, self.width)? {
                    heap.push(std::cmp::Reverse((record, at)));
                }
                readers.push(reader);
            }
            let merged_name = format!("{}-m-{}.tmp", self.scratch, self.made);
            self.made += 1;
            let mut out = Out::create(io, merged_name.clone(), write_cap)?;
            while let Some(std::cmp::Reverse((record, run))) = heap.pop() {
                if self.width == 0 {
                    out.put(io, &(record.len() as u32).to_le_bytes())?;
                }
                out.put(io, &record)?;
                if let Some(next) = readers[run].next(io, self.width)? {
                    heap.push(std::cmp::Reverse((next, run)));
                }
            }
            let (written, _) = out.finish(io)?;
            for reader in readers {
                io.unmap(reader.map);
                io.close(&reader.name)?;
            }
            self.stats.0 += 1;
            self.stats.1 += written;
            self.runs.push(merged_name);
        }
        let chunk = (self.run_bytes / self.runs.len().max(1)).clamp(4096, 16 * 1024);
        let mut runs = Vec::new();
        for name in &self.runs {
            let map = io.map(name, true)?;
            runs.push(RunReader {
                name: name.clone(),
                map,
                pos: 0,
                buf: Vec::new(),
                at: 0,
                chunk,
                done: false,
            });
        }
        let mut merge = Merge::Disk {
            width: self.width,
            runs,
            heap: BinaryHeap::new(),
            stats: self.stats,
        };
        if let Merge::Disk {
            width, runs, heap, ..
        } = &mut merge
        {
            for (at, run) in runs.iter_mut().enumerate() {
                if let Some(record) = run.next(io, *width)? {
                    heap.push(std::cmp::Reverse((record, at)));
                }
            }
        }
        Ok(merge)
    }
}

struct RunReader {
    name: String,
    map: MapId,
    pos: u64,
    buf: Vec<u8>,
    at: usize,
    chunk: usize,
    done: bool,
}

impl RunReader {
    fn fill(&mut self, io: &dyn Storage, need: usize) -> Result<bool, StoreError> {
        while self.buf.len() - self.at < need {
            if self.done {
                return Ok(false);
            }
            let more = io.view_at(self.map, self.pos, self.chunk.max(need))?;
            if more.is_empty() {
                self.done = true;
                continue;
            }
            self.pos += more.len() as u64;
            self.buf.drain(..self.at);
            self.at = 0;
            self.buf.extend_from_slice(&more);
        }
        Ok(true)
    }

    fn next(&mut self, io: &dyn Storage, width: usize) -> Result<Option<Vec<u8>>, StoreError> {
        let len = if width == 0 {
            if !self.fill(io, 4)? {
                return Ok(None);
            }
            let len =
                u32::from_le_bytes(self.buf[self.at..self.at + 4].try_into().expect("four"));
            self.at += 4;
            len as usize
        } else {
            width
        };
        if !self.fill(io, len)? {
            return Ok(None);
        }
        let out = self.buf[self.at..self.at + len].to_vec();
        self.at += len;
        Ok(Some(out))
    }
}

enum Merge {
    Memory {
        buf: Vec<u8>,
        index: Vec<(u32, u32)>,
        at: usize,
        stats: (u32, u64),
    },
    Disk {
        width: usize,
        runs: Vec<RunReader>,
        heap: BinaryHeap<std::cmp::Reverse<(Vec<u8>, usize)>>,
        stats: (u32, u64),
    },
}

impl Merge {
    fn next(&mut self, io: &dyn Storage) -> Result<Option<Vec<u8>>, StoreError> {
        match self {
            Merge::Memory { buf, index, at, .. } => {
                let Some(&(from, len)) = index.get(*at) else {
                    return Ok(None);
                };
                *at += 1;
                Ok(Some(buf[from as usize..(from + len) as usize].to_vec()))
            }
            Merge::Disk {
                width, runs, heap, ..
            } => {
                let Some(std::cmp::Reverse((record, run))) = heap.pop() else {
                    return Ok(None);
                };
                if let Some(next) = runs[run].next(io, *width)? {
                    heap.push(std::cmp::Reverse((next, run)));
                }
                Ok(Some(record))
            }
        }
    }

    fn stats(&self) -> (u32, u64) {
        match self {
            Merge::Memory { stats, .. } | Merge::Disk { stats, .. } => *stats,
        }
    }

    /// Unmaps and closes its runs: delete-on-close, they go now.
    fn close(self, io: &mut dyn Storage) -> Result<(), StoreError> {
        if let Merge::Disk { runs, .. } = self {
            for run in runs {
                io.unmap(run.map);
                io.close(&run.name)?;
            }
        }
        Ok(())
    }
}

fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

fn get32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four"))
}

fn get64(bytes: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(bytes[at..at + 8].try_into().expect("eight"))
}

// ------------------------------------------------------------------ the build

/// One folder of the walk.
struct Frame {
    ordinal: u32,
    key: u64,
    entries: Vec<Entry>,
    items: Vec<(usize, bool)>,
    at: usize,
    /// Index in `plan.roots` of the current first root governing this frame, whether this frame
    /// was actually entered from above at build time (used for `entered_roots` and nested named
    /// roots), whether this frame itself is that first root (so depth-1 children test `SYSTEM`),
    /// and whether its entries inherit demotion.
    root_idx: Option<usize>,
    entered_here: bool,
    at_root: bool,
    demoted: bool,
    sub_start: u32,
    /// Its path keys' values as the walk met them: an entry's prank (patched to its rank later)
    /// with `PLACEHOLDER`, or `SUB | ordinal`.
    kids: Vec<u32>,
    /// A child folder's content, fetched at its entry for its outcome and kept for its subtree;
    /// its entry's prank and demotion.
    pending: HashMap<usize, (Option<FolderContent>, u32, bool)>,
}

const PLACEHOLDER: u32 = 0x4000_0000;

fn frame(
    ordinal: u32,
    key: u64,
    content: Option<FolderContent>,
    root_idx: Option<usize>,
    entered_here: bool,
    at_root: bool,
    demoted: bool,
    sub_start: u32,
) -> Frame {
    let entries = content.map(|content| content.entries).unwrap_or_default();
    let keyed: Vec<(&[u8], bool)> = entries
        .iter()
        // Every keyed child has a subtree key, so its folder ordinal carries its key; a link's
        // and a placeholder's subtree is empty and numbers nothing.
        .map(|entry| (entry.name.as_slice(), entry.kind.keyed()))
        .collect();
    let items = order::items_of(&keyed);
    Frame {
        ordinal,
        key,
        entries,
        items,
        at: 0,
        root_idx,
        entered_here,
        at_root,
        demoted,
        sub_start,
        kids: Vec::new(),
        pending: HashMap::new(),
    }
}

/// The flags byte of an entry: hidden, demoted, and a folder's case bit and outcome.
fn flags_of(entry: &Entry, demoted: bool, content: Option<&Option<FolderContent>>) -> u8 {
    let mut flags = 0;
    if entry.hidden {
        flags |= F_HIDDEN;
    }
    if demoted {
        flags |= F_DEMOTED;
    }
    if let Some(content) = content {
        let (outcome, case) = match content {
            Some(content) => (content.outcome, content.case_sensitive),
            None => (Outcome::Unlisted, false),
        };
        if case {
            flags |= F_CASE;
        }
        flags |= (outcome as u8) << 3;
    }
    flags
}

/// What a build holds until it ends: the scratch files it created and the mappings it made, each
/// until it is closed or unmapped; and the bytes it wrote since its last memory reading.
#[derive(Debug, Default)]
struct Ledger {
    scratch: BTreeSet<String>,
    maps: BTreeSet<MapId>,
    written: u64,
}

impl Ledger {
    /// Unmaps every mapping and closes every scratch file still noted; delete-on-close, they go.
    /// A stopped store answers nothing here, its handles went with the process, and is told on.
    fn release(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        for map in std::mem::take(&mut self.maps) {
            io.unmap(map);
        }
        let mut answer = Ok(());
        for file in std::mem::take(&mut self.scratch) {
            if io.close(&file) == Err(StoreError::Stopped) {
                answer = Err(StoreError::Stopped);
            }
        }
        answer
    }
}

/// The build's storage: every call passes through, noted in its ledger.
struct Tracked<'a> {
    inner: &'a mut dyn Storage,
    ledger: &'a mut Ledger,
}

impl Storage for Tracked<'_> {
    fn create(&mut self, file: &str, delete_on_close: bool) -> Result<(), StoreError> {
        self.inner.create(file, delete_on_close)?;
        if delete_on_close {
            self.ledger.scratch.insert(file.to_string());
        }
        Ok(())
    }
    fn write(&mut self, file: &str, offset: u64, bytes: &[u8]) -> Result<(), StoreError> {
        self.inner.write(file, offset, bytes)?;
        self.ledger.written += bytes.len() as u64;
        Ok(())
    }
    fn set_len(&mut self, file: &str, len: u64) -> Result<(), StoreError> {
        self.inner.set_len(file, len)
    }
    fn flush(&mut self, file: &str) -> Result<(), StoreError> {
        self.inner.flush(file)
    }
    fn close(&mut self, file: &str) -> Result<(), StoreError> {
        self.inner.close(file)?;
        self.ledger.scratch.remove(file);
        Ok(())
    }
    fn map(&mut self, file: &str, delete_sharing: bool) -> Result<MapId, StoreError> {
        let map = self.inner.map(file, delete_sharing)?;
        self.ledger.maps.insert(map);
        Ok(map)
    }
    fn view(&self, map: MapId) -> Result<Vec<u8>, StoreError> {
        self.inner.view(map)
    }
    fn mapped(&self, map: MapId) -> Result<&[u8], StoreError> {
        self.inner.mapped(map)
    }
    fn view_at(&self, map: MapId, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        self.inner.view_at(map, offset, len)
    }
    fn unmap(&mut self, map: MapId) {
        self.inner.unmap(map);
        self.ledger.maps.remove(&map);
    }
    fn allocated(&self, file: &str) -> Result<u64, StoreError> {
        self.inner.allocated(file)
    }
    fn replace(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        self.inner.replace(from, to)
    }
    fn replace_by_move(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        self.inner.replace_by_move(from, to)
    }
    fn delete(&mut self, file: &str) -> Result<(), StoreError> {
        self.inner.delete(file)
    }
    fn read(&self, file: &str) -> Result<Vec<u8>, StoreError> {
        self.inner.read(file)
    }
    fn exists(&self, file: &str) -> bool {
        self.inner.exists(file)
    }
    fn files(&self) -> Vec<String> {
        self.inner.files()
    }
    fn lock(&mut self, owner: u32) -> Result<(), StoreError> {
        self.inner.lock(owner)
    }
    fn free_space(&self) -> u64 {
        self.inner.free_space()
    }
}

/// How far a step of a build came.
#[derive(Debug)]
pub enum Progress {
    /// More steps are left.
    Working,
    /// Memory went Critical: the build ended and holds nothing. Its base files stay, named by
    /// nothing.
    Abandoned,
    /// Every file of `base-<n>\` is written, none flushed.
    Done(Header, Built),
}

/// One build, a step at a time. Every scratch file it creates and every mapping it makes is noted
/// as it goes; the step that ends it, by an error, by memory or done, unmaps and closes them all,
/// so a build that ended holds no disk and no mapping (design 6.3). One given up between two
/// steps, or after a panic inside one, is let go by [`BuildJob::release`].
pub struct BuildJob {
    plan: Plan,
    ledger: Ledger,
    phase: Phase,
    carry: Carry,
    made: Made,
}

enum Phase {
    Start,
    Walk(Walk),
    Ranks,
    Times,
    Sizes,
    Joins,
    Keys,
    Terms,
    Header,
    Ended,
}

/// What the walk holds between two steps.
struct Walk {
    ranks: Sorter,
    folders: Sorter,
    fkeys: Sorter,
    kidx: Sorter,
    kid_pranks: Sorter,
    fent_pranks: Sorter,
    kids_raw: Out,
    fpar_raw: Out,
    kids_total: u32,
    next_prank: u32,
    next_ordinal: u32,
    stack: Vec<Frame>,
    entered_roots: std::collections::HashSet<u64>,
}

enum Walking {
    More(Walk),
    Done,
    Abandoned,
}

/// What one phase leaves for a later one.
#[derive(Default)]
struct Carry {
    entries: u32,
    folder_count: u32,
    kids_len: u64,
    fpar_len: u64,
    not_demoted: u32,
    terms_count: u64,
    buckets: Vec<u32>,
    maxmarks: Vec<u32>,
    entered_roots: std::collections::HashSet<u64>,
    ranks: Option<Sorter>,
    folders: Option<Sorter>,
    fkeys: Option<Sorter>,
    kidx: Option<Sorter>,
    kid_pranks: Option<Sorter>,
    fent_pranks: Option<Sorter>,
    times: Option<Sorter>,
    sizes: Option<Sorter>,
    rank_of_prank: Option<Sorter>,
    kid_ranks: Option<Sorter>,
}

fn held(slot: &mut Option<Sorter>) -> Sorter {
    slot.take().expect("an earlier phase left it")
}

/// What the build made so far.
#[derive(Default)]
struct Made {
    built: Built,
    lengths: [u64; 17],
    crcs: [u32; 17],
}

/// The memory state as a step reads it.
struct Watch<'a> {
    memory: &'a mut dyn FnMut() -> State,
    every: u64,
    pressed: bool,
}

impl Watch<'_> {
    /// Reads it.
    fn now(&mut self, io: &mut Tracked<'_>) -> bool {
        io.ledger.written = 0;
        match (self.memory)() {
            State::Critical => true,
            State::Pressure => {
                self.pressed = true;
                false
            }
            State::Calm => false,
        }
    }

    /// Whether it is Critical, read once `every` bytes were written since the last reading.
    fn critical(&mut self, io: &mut Tracked<'_>) -> bool {
        io.ledger.written >= self.every && self.now(io)
    }
}

impl BuildJob {
    pub fn new(plan: Plan) -> Self {
        BuildJob {
            plan,
            ledger: Ledger::default(),
            phase: Phase::Start,
            carry: Carry::default(),
            made: Made::default(),
        }
    }

    /// The run size of the sorts it has not begun.
    pub fn run_bytes(&self) -> usize {
        self.plan.run_bytes
    }

    /// Whether the walk phase has finished so the caller may release its snapshot tables and
    /// `kept` map before the sort/term passes run (F1.7 S5a).
    pub fn past_walk(&self) -> bool {
        !matches!(self.phase, Phase::Start | Phase::Walk(_))
    }

    /// Takes one step: at most `folders` folders of the walk, or one later phase. A job that
    /// ended answers `Missing`.
    pub fn step(
        &mut self,
        io: &mut dyn Storage,
        live: &mut dyn Live,
        memory: &mut dyn FnMut() -> State,
        folders: usize,
    ) -> Result<Progress, StoreError> {
        let went = self.advance(io, live, memory, folders);
        if !matches!(went, Ok(Progress::Working)) {
            self.release(io)?;
        }
        went
    }

    /// Ends it: unmaps and closes whatever it still holds.
    pub fn release(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        self.phase = Phase::Ended;
        self.carry = Carry::default();
        self.ledger.release(io)
    }

    fn advance(
        &mut self,
        io: &mut dyn Storage,
        live: &mut dyn Live,
        memory: &mut dyn FnMut() -> State,
        folders: usize,
    ) -> Result<Progress, StoreError> {
        let mut tracked = Tracked {
            inner: io,
            ledger: &mut self.ledger,
        };
        let io = &mut tracked;
        let mut watch = Watch {
            memory,
            every: self.plan.mem_check_bytes.max(1),
            pressed: false,
        };
        let phase = std::mem::replace(&mut self.phase, Phase::Ended);
        if matches!(phase, Phase::Ended) {
            return Err(StoreError::Missing);
        }
        if watch.now(io) {
            return Ok(Progress::Abandoned);
        }
        if watch.pressed {
            self.plan.run_bytes = self.plan.run_bytes.min(PRESSURE_RUN);
        }
        let (plan, carry, made) = (&self.plan, &mut self.carry, &mut self.made);
        let (next, went) = match phase {
            Phase::Start => (Phase::Walk(start(io, plan, live)?), true),
            Phase::Walk(walk) => {
                match walk_step(io, plan, live, &mut watch, carry, made, walk, folders)? {
                    Walking::More(walk) => (Phase::Walk(walk), true),
                    Walking::Done => (Phase::Ranks, true),
                    Walking::Abandoned => (Phase::Ended, false),
                }
            }
            Phase::Ranks => (
                Phase::Times,
                rank_pass(io, plan, &mut watch, carry, made)?,
            ),
            Phase::Times => {
                time_pass(io, plan, carry, made)?;
                (Phase::Sizes, true)
            }
            Phase::Sizes => (
                Phase::Joins,
                size_pass(io, plan, &mut watch, carry, made)?,
            ),
            Phase::Joins => {
                join_pass(io, plan, carry, made)?;
                (Phase::Keys, true)
            }
            Phase::Keys => (
                Phase::Terms,
                keys_pass(io, plan, &mut watch, carry, made)?,
            ),
            Phase::Terms => (
                Phase::Header,
                terms_pass(io, plan, &mut watch, carry, made)?,
            ),
            Phase::Header | Phase::Ended => {
                let header = write_header(io, plan, carry, made)?;
                return Ok(Progress::Done(header, made.built.clone()));
            }
        };
        self.phase = next;
        if watch.pressed {
            self.plan.run_bytes = self.plan.run_bytes.min(PRESSURE_RUN);
        }
        Ok(if went {
            Progress::Working
        } else {
            Progress::Abandoned
        })
    }
}

/// Builds base `plan.n` of `plan.unit` from `live`, writing every file of `base-<n>\`. Nothing is
/// flushed: the caller flushes each of [`FILES`] and `header.bin` before naming the base. A build
/// that returned, failed or panicked holds no disk and no mapping (design 6.3).
pub fn build(
    io: &mut dyn Storage,
    plan: &Plan,
    live: &mut dyn Live,
) -> Result<(Header, Built), StoreError> {
    struct Whole<'a> {
        io: &'a mut dyn Storage,
        job: BuildJob,
    }
    impl Drop for Whole<'_> {
        fn drop(&mut self) {
            // After a panic alone is anything still held; nobody is left to answer.
            let _ = self.job.release(&mut *self.io);
        }
    }
    let mut whole = Whole {
        io,
        job: BuildJob::new(plan.clone()),
    };
    loop {
        let Whole { io, job } = &mut whole;
        match job.step(&mut **io, live, &mut || State::Calm, usize::MAX)? {
            Progress::Working => {}
            Progress::Done(header, built) => return Ok((header, built)),
            Progress::Abandoned => unreachable!("memory is Calm throughout"),
        }
    }
}

fn scratch_name(plan: &Plan, name: &str) -> String {
    format!(
        "{}\\build-{}-{}-{name}",
        plan.unit, plan.n, plan.attempt
    )
}

/// What a stream holds before it writes.
fn buffer(plan: &Plan) -> usize {
    (plan.run_bytes / 4).clamp(4096, 256 * 1024)
}

fn start(
    io: &mut Tracked<'_>,
    plan: &Plan,
    live: &mut dyn Live,
) -> Result<Walk, StoreError> {
    let scratch = |name: &str| scratch_name(plan, name);
    let run = plan.run_bytes;
    let cap = buffer(plan);

    // The walk: rank records with their names, each folder's subtree block, where each folder's
    // keys start, and the pranks the keys and the folders' own entries hold. Split `run` across
    // the six concurrent walk sorters so combined private heap stays well inside S5a (<= 64 MB
    // Calm, <= 24 MB Pressure) even at 1.5M+ entries.
    let rank_run = (run / 4).max(4096).min(run);
    let fixed_run = (run / 16).max(4096).min(run);
    let ranks = Sorter::new(0, rank_run, scratch("rank"));
    let folders = Sorter::new(4 + 8 + 4 + 4, fixed_run, scratch("folders"));
    let fkeys = Sorter::new(8 + 4, fixed_run, scratch("fkeys"));
    let kidx = Sorter::new(4 + 4 + 4, fixed_run, scratch("kidx"));
    let kid_pranks = Sorter::new(4 + 4, fixed_run, scratch("kidpranks"));
    let fent_pranks = Sorter::new(4 + 4, fixed_run, scratch("fentpranks"));
    let kids_raw = Out::create(io, scratch("kids.tmp"), cap)?;
    let fpar_raw = Out::create(io, scratch("fpar.tmp"), cap)?;
    let root_content = live.content(io, plan.root)?;
    let root_idx = plan.roots.iter().position(|&k| k == plan.root);
    let stack = vec![frame(
        0,
        plan.root,
        root_content,
        root_idx,
        root_idx.is_some(),
        root_idx.is_some(),
        false,
        0,
    )];
    Ok(Walk {
        ranks,
        folders,
        fkeys,
        kidx,
        kid_pranks,
        fent_pranks,
        kids_raw,
        fpar_raw,
        kids_total: 0,
        next_prank: 0,
        next_ordinal: 1,
        stack,
        entered_roots: std::collections::HashSet::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_step(
    io: &mut Tracked<'_>,
    plan: &Plan,
    live: &mut dyn Live,
    watch: &mut Watch<'_>,
    carry: &mut Carry,
    made: &mut Made,
    walk: Walk,
    budget: usize,
) -> Result<Walking, StoreError> {
    let Walk {
        mut ranks,
        mut folders,
        mut fkeys,
        mut kidx,
        mut kid_pranks,
        mut fent_pranks,
        mut kids_raw,
        mut fpar_raw,
        mut kids_total,
        mut next_prank,
        mut next_ordinal,
        mut stack,
        mut entered_roots,
    } = walk;
    let mut closed = 0;
    let mut record = Vec::with_capacity(64);
    loop {
        if watch.critical(io) {
            return Ok(Walking::Abandoned);
        }
        if closed >= budget.max(1) {
            return Ok(Walking::More(Walk {
                ranks,
                folders,
                fkeys,
                kidx,
                kid_pranks,
                fent_pranks,
                kids_raw,
                fpar_raw,
                kids_total,
                next_prank,
                next_ordinal,
                stack,
                entered_roots,
            }));
        }
        let Some(top) = stack.last_mut() else {
            break;
        };
        if top.at >= top.items.len() {
            let done = stack.pop().expect("a frame");
            let mut rec = Vec::with_capacity(20);
            rec.extend(be32(done.ordinal));
            rec.extend(done.key.to_be_bytes());
            rec.extend(be32(done.sub_start));
            rec.extend(be32(next_prank));
            folders.push(io, &rec)?;
            let mut rec = Vec::with_capacity(12);
            rec.extend(done.key.to_be_bytes());
            rec.extend(be32(done.ordinal));
            fkeys.push(io, &rec)?;
            let mut rec = Vec::with_capacity(12);
            rec.extend(be32(done.ordinal));
            rec.extend(be32(kids_total));
            rec.extend(be32(done.kids.len() as u32));
            kidx.push(io, &rec)?;
            for value in &done.kids {
                if value & PLACEHOLDER != 0 {
                    let mut rec = Vec::with_capacity(8);
                    rec.extend(be32(value & !PLACEHOLDER));
                    rec.extend(be32(kids_total));
                    kid_pranks.push(io, &rec)?;
                }
                kids_raw.put(io, &value.to_le_bytes())?;
                kids_total += 1;
            }
            closed += 1;
            continue;
        }
        let (index, sub) = top.items[top.at];
        top.at += 1;
        if !sub {
            let entry = &top.entries[index];
            let prank = next_prank;
            next_prank += 1;
            let name_text = text(&entry.name);
            let system = top.at_root
                && plan.demote_system
                && name_text.is_some_and(|name| flashrail_match::scope::SYSTEM.contains(&name));
            let demoted = top.demoted || system;
            let content = if entry.kind.placed() {
                Some(live.content(io, entry.key)?)
            } else if entry.kind.keyed() {
                Some(Some(FolderContent {
                    outcome: Outcome::Listed,
                    case_sensitive: false,
                    entries: Vec::new(),
                }))
            } else {
                None
            };
            let flags = flags_of(entry, demoted, content.as_ref());
            if let Some(content) = content {
                top.pending.insert(index, (content, prank, demoted));
            }
            record.clear();
            let chars = order::chars(&entry.name);
            record.extend(order::rank_key(demoted, chars, prank).to_be_bytes());
            record.extend(prank.to_le_bytes());
            record.extend(top.ordinal.to_le_bytes());
            record.push(entry.kind as u8);
            record.push(flags);
            record.extend(entry.time.to_le_bytes());
            record.extend(entry.kib.to_le_bytes());
            record.extend((entry.name.len() as u16).to_le_bytes());
            record.extend(&entry.name);
            ranks.push(io, &record)?;
            top.kids.push(prank | PLACEHOLDER);
        } else {
            let ordinal = next_ordinal;
            next_ordinal += 1;
            top.kids.push(SUB | ordinal);
            fpar_raw.put(io, &top.ordinal.to_le_bytes())?;
            let entry = &top.entries[index];
            let key = entry.key;
            let kind = entry.kind;
            let (content, entry_prank, demoted) = top
                .pending
                .remove(&index)
                .unwrap_or((None, u32::MAX, false));
            let mut rec = Vec::with_capacity(8);
            rec.extend(be32(entry_prank));
            rec.extend(be32(ordinal));
            fent_pranks.push(io, &rec)?;
            let step_entered = top.entered_here
                && kind == Kind::Folder
                && live.enters(io, top.key, &entry.name, kind)?;
            let parent_root = if step_entered { top.root_idx } else { None };
            let own_root = plan.roots.iter().position(|&k| k == key);
            if step_entered && own_root.is_some() {
                entered_roots.insert(key);
            }
            let (child_root, child_entered, child_at_root, child_demoted) =
                match (own_root, parent_root) {
                    (Some(own), None) => (Some(own), true, true, false),
                    (Some(own), Some(par)) if own < par => (Some(own), true, true, false),
                    (_, Some(par)) => (Some(par), true, false, demoted),
                    // A non-root folder not entered at build time (e.g. `Kind::Chain`
                    // `$Recycle.Bin`) keeps its outer root's `demoted` so if it becomes
                    // `Kind::Folder` later without changing `roots_hash` or `scope.digest`, its
                    // base children already carry the right `F_DEMOTED` bit (Seed 54).
                    (None, None) => (top.root_idx, false, false, demoted),
                };
            let child = frame(
                ordinal,
                key,
                content,
                child_root,
                child_entered,
                child_at_root,
                child_demoted,
                next_prank,
            );
            stack.push(child);
        }
    }
    carry.entries = next_prank;
    carry.folder_count = next_ordinal;
    carry.kids_len = kids_raw.finish(io)?.0;
    carry.fpar_len = fpar_raw.finish(io)?.0;
    carry.entered_roots = entered_roots;
    for sorter in [
        &mut folders,
        &mut fkeys,
        &mut kidx,
        &mut kid_pranks,
        &mut fent_pranks,
    ] {
        sorter.park(io)?;
    }
    made.built.entries = carry.entries;
    made.built.folders = carry.folder_count;
    carry.ranks = Some(ranks);
    carry.folders = Some(folders);
    carry.fkeys = Some(fkeys);
    carry.kidx = Some(kidx);
    carry.kid_pranks = Some(kid_pranks);
    carry.fent_pranks = Some(fent_pranks);
    Ok(Walking::Done)
}

/// The rank order: every rank-ordered file in one pass. `false` when memory went Critical.
fn rank_pass(
    io: &mut Tracked<'_>,
    plan: &Plan,
    watch: &mut Watch<'_>,
    carry: &mut Carry,
    made: &mut Made,
) -> Result<bool, StoreError> {
    let file = |name: &str| base::file_name(plan.unit, plan.n, name);
    let scratch = |name: &str| scratch_name(plan, name);
    let run = plan.run_bytes;
    let cap = buffer(plan);
    let Made {
        built,
        lengths,
        crcs,
    } = made;
    let mut note = |stats: (u32, u64)| {
        built.runs += stats.0;
        built.run_bytes += stats.1;
    };
    let mut put = |at: usize, result: (u64, u32)| {
        lengths[at] = result.0;
        crcs[at] = result.1;
    };
    let ranks = held(&mut carry.ranks);
    let mut nodes = Out::create(io, file(FILES[0]), cap)?;
    let mut facts = Out::create(io, file(FILES[1]), cap)?;
    let mut names = Out::create(io, file(FILES[2]), cap)?;
    let mut sig = Out::create(io, file(FILES[3]), cap)?;
    let mut xh = Out::create(io, file(FILES[4]), cap)?;
    let mut pranks = Out::create(io, file(FILES[5]), cap)?;
    let pass_run = (run / 3).max(4096).min(run);
    let mut times = Sorter::new(16 + 4, pass_run, scratch("time"));
    let mut sizes = Sorter::new(4 + 4, pass_run, scratch("sizes"));
    let mut rank_of_prank = Sorter::new(4 + 4, pass_run, scratch("rankofprank"));
    let mut buckets = vec![0u32; 513];
    let mut maxmarks = vec![0u32; 512];
    let mut not_demoted = 0u32;
    let mut name_off = 0u32;
    let mut merge = ranks.finish(io)?;
    let mut rank = 0u32;
    while let Some(rec) = merge.next(io)? {
        if watch.critical(io) {
            return Ok(false);
        }
        let key = get64(&rec, 0);
        let bucket = (key >> 32) as usize;
        let prank = u32::from_le_bytes(rec[8..12].try_into().expect("four"));
        let parent = u32::from_le_bytes(rec[12..16].try_into().expect("four"));
        let kind = rec[16];
        let flags = rec[17];
        let time = u32::from_le_bytes(rec[18..22].try_into().expect("four"));
        let kib = u32::from_le_bytes(rec[22..26].try_into().expect("four"));
        let len = u16::from_le_bytes(rec[26..28].try_into().expect("two"));
        let name = &rec[28..28 + len as usize];
        buckets[bucket + 1] += 1;
        let demoted = flags & F_DEMOTED != 0;
        if !demoted {
            not_demoted += 1;
        }
        let mut node = [0u8; base::NODE];
        node[0..4].copy_from_slice(&parent.to_le_bytes());
        node[4..8].copy_from_slice(&name_off.to_le_bytes());
        node[8..10].copy_from_slice(&len.to_le_bytes());
        node[10] = kind;
        node[11] = flags;
        nodes.put(io, &node)?;
        let mut fact = [0u8; 8];
        fact[0..4].copy_from_slice(&time.to_le_bytes());
        fact[4..8].copy_from_slice(&kib.to_le_bytes());
        facts.put(io, &fact)?;
        names.put(io, name)?;
        name_off += u32::from(len);
        let shown = String::from_utf8_lossy(name);
        maxmarks[bucket] = maxmarks[bucket].max(base::joining_marks(&shown));
        let (all, words, near) = base::signature(&shown);
        let mut sig_bytes = [0u8; 24];
        sig_bytes[0..8].copy_from_slice(&all.to_le_bytes());
        sig_bytes[8..16].copy_from_slice(&words.to_le_bytes());
        sig_bytes[16..24].copy_from_slice(&near.to_le_bytes());
        sig.put(io, &sig_bytes)?;
        xh.put(io, &base::ext_hash(&shown).to_le_bytes())?;
        pranks.put(io, &prank.to_le_bytes())?;
        let mut rec = Vec::with_capacity(20);
        rec.extend(order::time_key(demoted, time, prank).to_be_bytes());
        rec.extend(be32(rank));
        times.push(io, &rec)?;
        if let Some(k) = Kind::from_byte(kind) {
            if k.answers() && !matches!(k, Kind::Folder | Kind::Partial) {
                let file_kib = if k == Kind::File { kib } else { 0 };
                let mut rec = [0u8; 8];
                rec[0..4].copy_from_slice(&be32(file_kib));
                rec[4..8].copy_from_slice(&be32(rank));
                sizes.push(io, &rec)?;
            }
        }
        let mut rec = Vec::with_capacity(8);
        rec.extend(be32(prank));
        rec.extend(be32(rank));
        rank_of_prank.push(io, &rec)?;
        rank += 1;
    }
    note(merge.stats());
    merge.close(io)?;
    sizes.park(io)?;
    rank_of_prank.park(io)?;
    for at in 0..512 {
        buckets[at + 1] += buckets[at];
    }
    put(0, nodes.finish(io)?);
    put(1, facts.finish(io)?);
    put(2, names.finish(io)?);
    put(3, sig.finish(io)?);
    put(4, xh.finish(io)?);
    put(5, pranks.finish(io)?);
    carry.times = Some(times);
    carry.sizes = Some(sizes);
    carry.rank_of_prank = Some(rank_of_prank);
    carry.buckets = buckets;
    carry.maxmarks = maxmarks;
    carry.not_demoted = not_demoted;
    Ok(true)
}

/// The time order, and each rank's place in it; then the folders.
fn time_pass(
    io: &mut Tracked<'_>,
    plan: &Plan,
    carry: &mut Carry,
    made: &mut Made,
) -> Result<(), StoreError> {
    let file = |name: &str| base::file_name(plan.unit, plan.n, name);
    let scratch = |name: &str| scratch_name(plan, name);
    let run = plan.run_bytes;
    let cap = buffer(plan);
    let Made {
        built,
        lengths,
        crcs,
    } = made;
    let mut note = |stats: (u32, u64)| {
        built.runs += stats.0;
        built.run_bytes += stats.1;
    };
    let mut put = |at: usize, result: (u64, u32)| {
        lengths[at] = result.0;
        crcs[at] = result.1;
    };
    let times = held(&mut carry.times);
    let folders = held(&mut carry.folders);
    let fkeys = held(&mut carry.fkeys);
    let mut time_file = Out::create(io, file(FILES[6]), cap)?;
    let mut tpos_sort = Sorter::new(8, run, scratch("tpos"));
    let mut merge = times.finish(io)?;
    let mut position = 0u32;
    while let Some(rec) = merge.next(io)? {
        let rank = get32(&rec, 16);
        time_file.put(io, &rank.to_le_bytes())?;
        let mut rec = Vec::with_capacity(8);
        rec.extend(be32(rank));
        rec.extend(be32(position));
        tpos_sort.push(io, &rec)?;
        position += 1;
    }
    note(merge.stats());
    merge.close(io)?;
    put(6, time_file.finish(io)?);
    let mut tpos = Out::create(io, file(FILES[7]), cap)?;
    let mut merge = tpos_sort.finish(io)?;
    while let Some(rec) = merge.next(io)? {
        tpos.put(io, &get32(&rec, 4).to_le_bytes())?;
    }
    note(merge.stats());
    merge.close(io)?;
    put(7, tpos.finish(io)?);

    // Folders: their keys and blocks, and the key index.
    let mut folders_file = Out::create(io, file(FILES[8]), cap)?;
    let mut merge = folders.finish(io)?;
    while let Some(rec) = merge.next(io)? {
        folders_file.put(io, &get64(&rec, 4).to_le_bytes())?;
        folders_file.put(io, &get32(&rec, 12).to_le_bytes())?;
        folders_file.put(io, &get32(&rec, 16).to_le_bytes())?;
    }
    note(merge.stats());
    merge.close(io)?;
    put(8, folders_file.finish(io)?);
    let mut fkeys_file = Out::create(io, file(FILES[10]), cap)?;
    let mut merge = fkeys.finish(io)?;
    while let Some(rec) = merge.next(io)? {
        fkeys_file.put(io, &get64(&rec, 0).to_le_bytes())?;
        fkeys_file.put(io, &get32(&rec, 8).to_le_bytes())?;
    }
    note(merge.stats());
    merge.close(io)?;
    put(10, fkeys_file.finish(io)?);
    Ok(())
}

/// The size order (`size.bin`, file 15): non-folder answering ranks sorted by `(kib, rank)`.
/// `false` when memory went Critical.
fn size_pass(
    io: &mut Tracked<'_>,
    plan: &Plan,
    watch: &mut Watch<'_>,
    carry: &mut Carry,
    made: &mut Made,
) -> Result<bool, StoreError> {
    let file = |name: &str| base::file_name(plan.unit, plan.n, name);
    let cap = buffer(plan);
    let sizes = held(&mut carry.sizes);
    let mut size_file = Out::create(io, file(FILES[15]), cap)?;
    let mut merge = sizes.finish(io)?;
    while let Some(rec) = merge.next(io)? {
        if watch.critical(io) {
            return Ok(false);
        }
        size_file.put(io, &get32(&rec, 4).to_le_bytes())?;
    }
    let stats = merge.stats();
    made.built.runs += stats.0;
    made.built.run_bytes += stats.1;
    merge.close(io)?;
    let (len, crc) = size_file.finish(io)?;
    made.lengths[15] = len;
    made.crcs[15] = crc;
    Ok(true)
}

/// Each prank's rank, joined to the keys that hold it and the folders whose own entry it is (all
/// three in prank order), then put back in key order and folder order.
fn join_pass(
    io: &mut Tracked<'_>,
    plan: &Plan,
    carry: &mut Carry,
    made: &mut Made,
) -> Result<(), StoreError> {
    let file = |name: &str| base::file_name(plan.unit, plan.n, name);
    let scratch = |name: &str| scratch_name(plan, name);
    let run = plan.run_bytes;
    let cap = buffer(plan);
    let Made {
        built,
        lengths,
        crcs,
    } = made;
    let mut note = |stats: (u32, u64)| {
        built.runs += stats.0;
        built.run_bytes += stats.1;
    };
    let mut put = |at: usize, result: (u64, u32)| {
        lengths[at] = result.0;
        crcs[at] = result.1;
    };
    let folder_count = carry.folder_count;
    let rank_of_prank = held(&mut carry.rank_of_prank);
    let kid_pranks = held(&mut carry.kid_pranks);
    let fent_pranks = held(&mut carry.fent_pranks);
    let join_run = (run / 2).max(4096).min(run);
    let mut kid_ranks = Sorter::new(8, join_run, scratch("kidranks"));
    let mut fent_ranks = Sorter::new(8, join_run, scratch("fentranks"));
    {
        let mut ranks_of = rank_of_prank.finish(io)?;
        let mut kids_of = kid_pranks.finish(io)?;
        let mut fents_of = fent_pranks.finish(io)?;
        let mut next_kid = kids_of.next(io)?;
        let mut next_fent = fents_of.next(io)?;
        while let Some(rec) = ranks_of.next(io)? {
            let prank = get32(&rec, 0);
            let rank = get32(&rec, 4);
            while let Some(kid) = next_kid.as_ref().filter(|kid| get32(kid, 0) == prank) {
                let mut rec = Vec::with_capacity(8);
                rec.extend(be32(get32(kid, 4)));
                rec.extend(be32(rank));
                kid_ranks.push(io, &rec)?;
                next_kid = kids_of.next(io)?;
            }
            while let Some(fent) = next_fent.as_ref().filter(|fent| get32(fent, 0) == prank) {
                let mut rec = Vec::with_capacity(8);
                rec.extend(be32(get32(fent, 4)));
                rec.extend(be32(rank));
                fent_ranks.push(io, &rec)?;
                next_fent = fents_of.next(io)?;
            }
        }
        note(ranks_of.stats());
        note(kids_of.stats());
        note(fents_of.stats());
        ranks_of.close(io)?;
        kids_of.close(io)?;
        fents_of.close(io)?;
    }
    kid_ranks.park(io)?;
    let mut fents = Out::create(io, file(FILES[9]), cap)?;
    let mut merge = fent_ranks.finish(io)?;
    let mut ordinal = 0u32;
    while let Some(rec) = merge.next(io)? {
        let at = get32(&rec, 0);
        while ordinal < at {
            fents.put(io, &NO_ENTRY.to_le_bytes())?;
            ordinal += 1;
        }
        fents.put(io, &get32(&rec, 4).to_le_bytes())?;
        ordinal += 1;
    }
    while ordinal < folder_count {
        fents.put(io, &NO_ENTRY.to_le_bytes())?;
        ordinal += 1;
    }
    note(merge.stats());
    merge.close(io)?;
    put(9, fents.finish(io)?);
    carry.kid_ranks = Some(kid_ranks);
    Ok(())
}

/// The keys: the walk's values in the order folders closed, each entry's prank put back as its
/// rank, then written again in folder order. `false` when memory went Critical.
fn keys_pass(
    io: &mut Tracked<'_>,
    plan: &Plan,
    watch: &mut Watch<'_>,
    carry: &mut Carry,
    made: &mut Made,
) -> Result<bool, StoreError> {
    let file = |name: &str| base::file_name(plan.unit, plan.n, name);
    let scratch = |name: &str| scratch_name(plan, name);
    let cap = buffer(plan);
    let Made {
        built,
        lengths,
        crcs,
    } = made;
    let mut note = |stats: (u32, u64)| {
        built.runs += stats.0;
        built.run_bytes += stats.1;
    };
    let mut put = |at: usize, result: (u64, u32)| {
        lengths[at] = result.0;
        crcs[at] = result.1;
    };
    let kids_len = carry.kids_len;
    let kid_ranks = held(&mut carry.kid_ranks);
    let kidx = held(&mut carry.kidx);
    let kids_name = scratch("kids.tmp");
    let patched_name = scratch("patched.tmp");
    // A file of length 0 cannot be mapped: a tree with no entries left has no keys to read.
    let raw = if kids_len > 0 {
        Some(io.map(&kids_name, true)?)
    } else {
        None
    };
    let mut kids = Out::create(io, patched_name.clone(), cap)?;
    let mut merge = kid_ranks.finish(io)?;
    let mut next_fix = merge.next(io)?;
    let mut position = 0u64;
    let chunk = 64 * 1024;
    while position < kids_len {
        if watch.critical(io) {
            return Ok(false);
        }
        let bytes = io.view_at(raw.expect("keys are mapped"), position, chunk)?;
        if bytes.is_empty() {
            break;
        }
        for (at, value) in bytes.chunks_exact(4).enumerate() {
            let value = u32::from_le_bytes(value.try_into().expect("four"));
            let here = (position / 4) as u32 + at as u32;
            let out = if value & PLACEHOLDER != 0 && value & SUB == 0 {
                let fix = next_fix
                    .take()
                    .filter(|fix| get32(fix, 0) == here)
                    .expect("every entry's key has its rank");
                next_fix = merge.next(io)?;
                get32(&fix, 4)
            } else {
                value
            };
            kids.put(io, &out.to_le_bytes())?;
        }
        position += bytes.len() as u64;
    }
    note(merge.stats());
    merge.close(io)?;
    if let Some(raw) = raw {
        io.unmap(raw);
    }
    io.close(&kids_name)?;
    let (patched_len, _) = kids.finish(io)?;
    let patched = if patched_len > 0 {
        Some(io.map(&patched_name, true)?)
    } else {
        None
    };
    let mut kids_file = Out::create(io, file(FILES[11]), cap)?;
    let mut kidx_file = Out::create(io, file(FILES[12]), cap)?;
    let mut merge = kidx.finish(io)?;
    let mut written = 0u32;
    while let Some(rec) = merge.next(io)? {
        let start = get32(&rec, 4);
        let count = get32(&rec, 8);
        kidx_file.put(io, &written.to_le_bytes())?;
        let bytes = match patched {
            Some(patched) => io.view_at(patched, u64::from(start) * 4, count as usize * 4)?,
            None => Vec::new(),
        };
        kids_file.put(io, &bytes)?;
        written += count;
    }
    kidx_file.put(io, &written.to_le_bytes())?;
    note(merge.stats());
    merge.close(io)?;
    if let Some(patched) = patched {
        io.unmap(patched);
    }
    io.close(&patched_name)?;
    put(11, kids_file.finish(io)?);
    put(12, kidx_file.finish(io)?);
    Ok(true)
}

/// Sequential chunked reader over a mapped file using `Storage::view_at` (never `mapped`).
struct SeqReader {
    map: MapId,
    pos: u64,
    end: u64,
    buf: Vec<u8>,
    at: usize,
    chunk: usize,
}

impl SeqReader {
    fn new(map: MapId, start: u64, end: u64, chunk: usize) -> Self {
        SeqReader {
            map,
            pos: start,
            end,
            buf: Vec::new(),
            at: 0,
            chunk: chunk.max(4096),
        }
    }

    fn remaining(&self) -> u64 {
        (self.end - self.pos) + (self.buf.len() - self.at) as u64
    }

    fn fill(&mut self, io: &dyn Storage, need: usize) -> Result<bool, StoreError> {
        while self.buf.len() - self.at < need {
            if self.pos >= self.end {
                return Ok(false);
            }
            let want = (self.end - self.pos).min(self.chunk.max(need) as u64) as usize;
            let more = io.view_at(self.map, self.pos, want)?;
            if more.is_empty() {
                self.pos = self.end;
                continue;
            }
            self.pos += more.len() as u64;
            if self.at > 0 {
                self.buf.drain(..self.at);
                self.at = 0;
            }
            self.buf.extend_from_slice(&more);
        }
        Ok(true)
    }

    fn take(&mut self, io: &dyn Storage, len: usize) -> Result<&[u8], StoreError> {
        if len == 0 {
            return Ok(&[]);
        }
        if !self.fill(io, len)? {
            return Err(StoreError::Missing);
        }
        let from = self.at;
        self.at += len;
        Ok(&self.buf[from..from + len])
    }

    fn read_varint(&mut self, io: &dyn Storage) -> Result<u64, StoreError> {
        if self.buf.len() - self.at >= 10 {
            return get_varint(&self.buf, &mut self.at).ok_or(StoreError::Missing);
        }
        let mut val = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let b = self.take(io, 1)?[0];
            val |= u64::from(b & 0x7F) << shift;
            if b & 0x80 == 0 {
                return Ok(val);
            }
            shift += 7;
        }
        Err(StoreError::Missing)
    }
}

/// The inverted term dictionary (`terms.fst`, `post.bin`) and prefix/stored-set table (`pfx.bin`):
/// runs after `Keys` when earlier scratch is gone, so peak scratch does not stack (SECTION-F13B
/// 2.1, 6.1, 8.2). `false` when memory went Critical.
fn terms_pass(
    io: &mut Tracked<'_>,
    plan: &Plan,
    watch: &mut Watch<'_>,
    carry: &mut Carry,
    made: &mut Made,
) -> Result<bool, StoreError> {
    let file = |name: &str| base::file_name(plan.unit, plan.n, name);
    let scratch = |name: &str| scratch_name(plan, name);
    let cap = buffer(plan);
    let fpar_name = scratch("fpar.tmp");
    let entries = carry.entries;
    let folder_count = carry.folder_count;

    // 1. Collect `(rank, folder_ordinal)` for non-empty non-root folders so the rank scan below
    //    emits `f` terms in one sequential pass with zero random reads.
    let fent_run = (plan.run_bytes / 4).max(4096).min(plan.run_bytes);
    let mut fent_by_rank = Sorter::new(8, fent_run, scratch("fentbyrank"));
    if folder_count > 1 && entries > 0 {
        let fents_map = io.map(&file(FILES[9]), true)?;
        let folders_map = io.map(&file(FILES[8]), true)?;
        let mut fents_rd = SeqReader::new(fents_map, 0, made.lengths[9], 64 * 1024);
        let mut folders_rd = SeqReader::new(folders_map, 0, made.lengths[8], 64 * 1024);
        // Skip ordinal 0 (the root has no `f` terms).
        let _ = fents_rd.take(io, 4)?;
        let _ = folders_rd.take(io, 16)?;
        for ord in 1..folder_count {
            if watch.critical(io) {
                io.unmap(fents_map);
                io.unmap(folders_map);
                return Ok(false);
            }
            let rank = u32::from_le_bytes(fents_rd.take(io, 4)?.try_into().expect("four"));
            let fbytes = folders_rd.take(io, 16)?;
            let sub_start = u32::from_le_bytes(fbytes[8..12].try_into().expect("four"));
            let sub_end = u32::from_le_bytes(fbytes[12..16].try_into().expect("four"));
            if rank != NO_ENTRY && sub_start < sub_end {
                let mut rec = [0u8; 8];
                rec[0..4].copy_from_slice(&be32(rank));
                rec[4..8].copy_from_slice(&be32(ord));
                fent_by_rank.push(io, &rec)?;
            }
        }
        io.unmap(fents_map);
        io.unmap(folders_map);
    }

    // 2. Single sequential scan over `nodes.bin`, `names.bin` and `tpos.bin` in rank order,
    //    feeding `TermRuns` (`s`, `w`, `i`, `p`, `n`, `f`, `x`, `d`).
    let term_run = (plan.run_bytes / 2).max(4096).min(plan.run_bytes);
    let mut runs = TermRuns::new(term_run, scratch("terms"));
    if entries > 0 {
        let nodes_map = io.map(&file(FILES[0]), true)?;
        let names_map = if made.lengths[2] > 0 {
            Some(io.map(&file(FILES[2]), true)?)
        } else {
            None
        };
        let tpos_map = io.map(&file(FILES[7]), true)?;
        let mut nodes_rd = SeqReader::new(nodes_map, 0, made.lengths[0], 64 * 1024);
        let mut names_rd = names_map.map(|m| SeqReader::new(m, 0, made.lengths[2], 64 * 1024));
        let mut tpos_rd = SeqReader::new(tpos_map, 0, made.lengths[7], 64 * 1024);
        let mut fents = fent_by_rank.finish(io)?;
        let mut next_fent = fents.next(io)?;
        let mut name_buf = Vec::with_capacity(256);
        let mut term_buf = Vec::with_capacity(256);
        let mut critical = false;

        for rank in 0..entries {
            if watch.critical(io) {
                critical = true;
                break;
            }
            let node = nodes_rd.take(io, base::NODE)?;
            let name_len = u16::from_le_bytes(node[8..10].try_into().expect("two")) as usize;
            let kind = Kind::from_byte(node[10]).unwrap_or(Kind::File);
            let tpos = u32::from_le_bytes(tpos_rd.take(io, 4)?.try_into().expect("four"));
            name_buf.clear();
            if name_len > 0 {
                let rd = names_rd.as_mut().expect("names mapped");
                name_buf.extend_from_slice(rd.take(io, name_len)?);
            }
            let folder_ord = if let Some(rec) = next_fent.as_ref() {
                if get32(rec, 0) == rank {
                    let ord = get32(rec, 4);
                    next_fent = fents.next(io)?;
                    Some(ord)
                } else {
                    None
                }
            } else {
                None
            };
            let Some(shown) = text(&name_buf) else {
                continue;
            };
            if kind.answers() {
                let mut push_err: Option<StoreError> = None;
                flashrail_match::derive::terms(shown, |tag, t| {
                    if push_err.is_some() {
                        return;
                    }
                    term_buf.clear();
                    term_buf.push(tag);
                    term_buf.extend_from_slice(t.as_bytes());
                    if let Err(err) = runs.push(io, &term_buf, rank) {
                        push_err = Some(err);
                        return;
                    }
                    if tag == b's' {
                        if let Some(ord) = folder_ord {
                            term_buf[0] = b'f';
                            if let Err(err) = runs.push(io, &term_buf, ord) {
                                push_err = Some(err);
                            }
                        }
                    }
                });
                if let Some(err) = push_err {
                    io.unmap(nodes_map);
                    if let Some(m) = names_map {
                        io.unmap(m);
                    }
                    io.unmap(tpos_map);
                    let _ = fents.close(io);
                    let _ = runs.abort(io);
                    return Err(err);
                }
                if matches!(kind, Kind::Folder | Kind::Partial) {
                    runs.push(io, b"d", tpos)?;
                } else if let Some(dot) = shown.rfind('.') {
                    if dot != 0 && dot + 1 < shown.len() {
                        term_buf.clear();
                        term_buf.push(b'x');
                        term_buf.extend(shown[dot + 1..].bytes().map(|b| b.to_ascii_lowercase()));
                        runs.push(io, &term_buf, tpos)?;
                    }
                }
            } else if let Some(ord) = folder_ord {
                let mut push_err: Option<StoreError> = None;
                flashrail_match::derive::terms(shown, |tag, t| {
                    if push_err.is_some() || tag != b's' {
                        return;
                    }
                    term_buf.clear();
                    term_buf.push(b'f');
                    term_buf.extend_from_slice(t.as_bytes());
                    if let Err(err) = runs.push(io, &term_buf, ord) {
                        push_err = Some(err);
                    }
                });
                if let Some(err) = push_err {
                    io.unmap(nodes_map);
                    if let Some(m) = names_map {
                        io.unmap(m);
                    }
                    io.unmap(tpos_map);
                    let _ = fents.close(io);
                    let _ = runs.abort(io);
                    return Err(err);
                }
            }
        }
        let fstats = fents.stats();
        made.built.runs += fstats.0;
        made.built.run_bytes += fstats.1;
        fents.close(io)?;
        io.unmap(nodes_map);
        if let Some(m) = names_map {
            io.unmap(m);
        }
        io.unmap(tpos_map);
        if critical {
            runs.abort(io)?;
            return Ok(false);
        }
    }

    // 3. Finalize `terms.fst` and `post.bin`, recording 1- and 2-byte `s`/`f` prefix counts and
    //    contiguous `post.bin` byte spans of any `f` prefix whose term count exceeds
    //    `STORED_SET_CAP`.
    let mut pfx_map: BTreeMap<[u8; 3], (u64, u32)> = BTreeMap::new();
    let mut cur1: Option<([u8; 3], u32, u64)> = None;
    let mut cur2: Option<([u8; 3], u32, u64)> = None;
    let mut candidates: Vec<(u32, [u8; 3], u64, u64)> = Vec::new();
    let close_span = |slot: &mut Option<([u8; 3], u32, u64)>,
                      end_off: u64,
                      out: &mut Vec<(u32, [u8; 3], u64, u64)>| {
        if let Some((key, count, start_off)) = slot.take() {
            if count > STORED_SET_CAP {
                out.push((count, key, start_off, end_off));
            }
        }
    };
    let built_terms = runs.finish_with(
        io,
        &file(FILES[13]),
        &file(FILES[14]),
        |term, count, post_off| {
            let tag = term.first().copied().unwrap_or(0);
            if tag == b's' {
                if term.len() >= 2 {
                    pfx_map.entry([1, term[1], 0]).or_default().0 += u64::from(count);
                }
                if term.len() >= 3 {
                    pfx_map.entry([2, term[1], term[2]]).or_default().0 += u64::from(count);
                }
            }
            if tag == b'f' {
                let p1 = (term.len() >= 2).then(|| [1, term[1], 0]);
                let p2 = (term.len() >= 3).then(|| [2, term[1], term[2]]);
                if let Some(k1) = p1 {
                    pfx_map.entry(k1).or_default().1 += 1;
                    match &mut cur1 {
                        Some((held, cnt, _)) if *held == k1 => *cnt += 1,
                        _ => {
                            close_span(&mut cur1, post_off, &mut candidates);
                            cur1 = Some((k1, 1, post_off));
                        }
                    }
                } else {
                    close_span(&mut cur1, post_off, &mut candidates);
                }
                if let Some(k2) = p2 {
                    pfx_map.entry(k2).or_default().1 += 1;
                    match &mut cur2 {
                        Some((held, cnt, _)) if *held == k2 => *cnt += 1,
                        _ => {
                            close_span(&mut cur2, post_off, &mut candidates);
                            cur2 = Some((k2, 1, post_off));
                        }
                    }
                } else {
                    close_span(&mut cur2, post_off, &mut candidates);
                }
            } else {
                close_span(&mut cur1, post_off, &mut candidates);
                close_span(&mut cur2, post_off, &mut candidates);
            }
            Ok(())
        },
    )?;
    close_span(&mut cur1, built_terms.post_len, &mut candidates);
    close_span(&mut cur2, built_terms.post_len, &mut candidates);

    made.built.runs += built_terms.runs;
    made.built.run_bytes += built_terms.run_bytes;
    made.lengths[13] = built_terms.fst_len;
    made.crcs[13] = built_terms.fst_crc;
    made.lengths[14] = built_terms.post_len;
    made.crcs[14] = built_terms.post_crc;
    carry.terms_count = built_terms.term_count;

    if watch.critical(io) {
        return Ok(false);
    }

    // 4. Build up to `MAX_STORED_SETS` exact post-spread folder bit sets (most `f` terms first)
    //    directly from the contiguous `post.bin` ranges and `fpar.tmp` via bounded `view_at`.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates.truncate(MAX_STORED_SETS);
    let bit_bytes = (folder_count as usize).div_ceil(64).max(1) * 8;
    let mut sets: Vec<([u8; 3], Vec<u8>)> = Vec::with_capacity(candidates.len());
    if !candidates.is_empty() && built_terms.post_len > 0 {
        let post_map = io.map(&file(FILES[14]), true)?;
        for &(_, key, start_off, end_off) in &candidates {
            let mut bits = vec![0u8; bit_bytes];
            let mut rd = SeqReader::new(post_map, start_off, end_off, 64 * 1024);
            while rd.remaining() > 0 {
                let count = rd.read_varint(io)?;
                let mut prev = 0u32;
                for i in 0..count {
                    let delta = rd.read_varint(io)? as u32;
                    let ord = if i == 0 { delta } else { prev + delta };
                    prev = ord;
                    let idx = ord as usize;
                    if idx < folder_count as usize {
                        bits[idx / 8] |= 1 << (idx % 8);
                    }
                }
            }
            sets.push((key, bits));
        }
        io.unmap(post_map);
        // Reverse-ordinal spread (SECTION-F13B 2.1): parent < child, so high-to-low spreads one
        // level without cascading, reaching two tail levels (own folder + parent folder).
        if carry.fpar_len > 0 && folder_count > 1 {
            let fpar_map = io.map(&fpar_name, true)?;
            let mut hi = (folder_count - 1) as usize;
            while hi >= 1 {
                let lo = hi.saturating_sub(16_383).max(1);
                let byte_off = ((lo - 1) * 4) as u64;
                let byte_len = (hi - lo + 1) * 4;
                let chunk = io.view_at(fpar_map, byte_off, byte_len)?;
                for ord in (lo..=hi).rev() {
                    let off = (ord - lo) * 4;
                    let par = u32::from_le_bytes(chunk[off..off + 4].try_into().expect("four"))
                        as usize;
                    for (_, bits) in &mut sets {
                        if (bits[par / 8] >> (par % 8)) & 1 != 0 {
                            bits[ord / 8] |= 1 << (ord % 8);
                        }
                    }
                }
                if lo == 1 {
                    break;
                }
                hi = lo - 1;
            }
            io.unmap(fpar_map);
        }
    }
    io.close(&fpar_name)?;

    let mut set_of: HashMap<[u8; 3], u8> = HashMap::with_capacity(sets.len());
    for (idx, (key, _)) in sets.iter().enumerate() {
        set_of.insert(*key, idx as u8);
    }
    let pfx_entries: Vec<([u8; 3], u64, u32, u8)> = pfx_map
        .into_iter()
        .map(|(key, (s_postings, f_terms))| {
            let set_idx = set_of.get(&key).copied().unwrap_or(0xFF);
            (key, s_postings, f_terms, set_idx)
        })
        .collect();
    let encoded_pfx = PfxView::encode(folder_count, &pfx_entries, &sets);
    let mut pfx_out = Out::create(io, file(FILES[16]), cap)?;
    pfx_out.put(io, &encoded_pfx)?;
    let (pfx_len, pfx_crc) = pfx_out.finish(io)?;
    made.lengths[16] = pfx_len;
    made.crcs[16] = pfx_crc;
    Ok(true)
}

fn write_header(
    io: &mut Tracked<'_>,
    plan: &Plan,
    carry: &mut Carry,
    made: &Made,
) -> Result<Header, StoreError> {
    let header = Header {
        unit: plan.unit,
        entries: carry.entries,
        folders: carry.folder_count,
        root: plan.root,
        noise_version: plan.noise_version,
        defaults_version: plan.defaults_version,
        digest: plan.digest,
        roots_hash: base::roots_hash(
            plan.roots
                .iter()
                .map(|&k| (k, carry.entered_roots.contains(&k))),
        ),
        system_hash: plan.system_hash,
        terms: carry.terms_count,
        buckets: std::mem::take(&mut carry.buckets),
        maxmarks: std::mem::take(&mut carry.maxmarks),
        tdemoted: carry.not_demoted,
        lengths: made.lengths,
        crcs: made.crcs,
    };
    let encoded = header.encode();
    let header_name = base::file_name(plan.unit, plan.n, "header.bin");
    io.create(&header_name, false)?;
    io.write(&header_name, 0, &encoded)?;
    Ok(header)
}

/// The files of a unit's first base: its root alone, no entries.
pub struct EmptyBase {
    pub header: Header,
    pub files: Vec<Vec<u8>>,
}

pub fn empty(unit: u32, root: u64, digest: u64) -> EmptyBase {
    let mut files: Vec<Vec<u8>> = vec![Vec::new(); FILES.len()];
    let mut folder = root.to_le_bytes().to_vec();
    folder.extend(0u32.to_le_bytes());
    folder.extend(0u32.to_le_bytes());
    files[8] = folder;
    files[9] = NO_ENTRY.to_le_bytes().to_vec();
    let mut fkey = root.to_le_bytes().to_vec();
    fkey.extend(0u32.to_le_bytes());
    files[10] = fkey;
    let mut kidx = 0u32.to_le_bytes().to_vec();
    kidx.extend(0u32.to_le_bytes());
    files[12] = kidx;
    files[13] = fst::MapBuilder::memory()
        .into_inner()
        .expect("an empty fst");
    files[16] = PfxView::encode(1, &[], &[]);
    let mut lengths = [0u64; 17];
    let mut crcs = [0u32; 17];
    for (at, file) in files.iter().enumerate() {
        lengths[at] = file.len() as u64;
        crcs[at] = super::records::crc32(file);
    }
    EmptyBase {
        header: Header {
            unit,
            entries: 0,
            folders: 1,
            root,
            noise_version: 0,
            defaults_version: 0,
            digest,
            roots_hash: base::roots_hash([]),
            system_hash: base::system_hash(),
            terms: 0,
            buckets: vec![0; 513],
            maxmarks: vec![0; 512],
            tdemoted: 0,
            lengths,
            crcs,
        },
        files,
    }
}

/// Writes a unit's first base (its root alone) into `base-<n>\`, unflushed.
pub fn write_empty(
    io: &mut dyn Storage,
    unit: u32,
    n: u64,
    root: u64,
    digest: u64,
) -> Result<(), StoreError> {
    let made = empty(unit, root, digest);
    for (at, name) in FILES.iter().enumerate() {
        let path = base::file_name(unit, n, name);
        io.create(&path, false)?;
        if !made.files[at].is_empty() {
            io.write(&path, 0, &made.files[at])?;
        }
    }
    let path = base::file_name(unit, n, "header.bin");
    io.create(&path, false)?;
    io.write(&path, 0, &made.header.encode())
}

/// Flushes every file of `base-<n>\`.
pub fn flush(io: &mut dyn Storage, unit: u32, n: u64) -> Result<(), StoreError> {
    for name in FILES.iter().chain(["header.bin"].iter()) {
        io.flush(&base::file_name(unit, n, name))?;
    }
    Ok(())
}

/// Every file name of `base-<n>\`.
pub fn files_of(unit: u32, n: u64) -> Vec<String> {
    FILES
        .iter()
        .chain(["header.bin"].iter())
        .map(|name| base::file_name(unit, n, name))
        .collect()
}

/// Reads `base-<n>\` back (design 3.3): `None` when a file is missing, its header is torn, a
/// length does not match, or, with `crcs`, a CRC does not.
pub fn read(io: &dyn Storage, unit: u32, n: u64, crcs: bool) -> Option<base::Base> {
    let header = io.read(&base::file_name(unit, n, "header.bin")).ok()?;
    let mut files = Vec::with_capacity(FILES.len());
    for name in FILES {
        files.push(io.read(&base::file_name(unit, n, name)).ok()?);
    }
    base::Base::from_files(n, &header, files, crcs)
}
