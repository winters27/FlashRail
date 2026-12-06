//! Dictionary and postings over mapped bytes, cursors and fixed-run inverted builds (F1.3b T1).
//!
//! - [`Dict`]: opens `terms.fst` over mapped bytes with zero heap allocation and bounds every
//!   prefix walk by the header's term count, so a damaged dictionary cannot spin past it
//!   (SECTION-F13B 6.9).
//! - [`Cursor`]: 16-byte posting cursor `(pos, rem, cur)` over `post.bin`'s varint-delta lists
//!   (SECTION-F13B 6.1).
//! - [`TermRuns`]: buffers `(term, id)` pairs within `run_bytes`, spills sorted deduplicated
//!   inverted runs to delete-on-close scratch through [`Storage`], and k-way merges them into
//!   `terms.fst` and `post.bin`. Terms with more than [`GIANT_THRESHOLD`] postings stream deltas
//!   through a single scratch file so even a 20M-posting term holds <= 64 KB in memory (S-4).

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{self, Write};

use fst::{IntoStreamer, Streamer};

use crate::platform::{MapId, Storage, StoreError};

/// Single-term posting buffer limit before spilling deltas to a giant-term scratch file (64 KB).
const GIANT_THRESHOLD: usize = 16_384;

/// Maximum length of a single term in bytes (u16 length prefix in run records).
pub const MAX_TERM_LEN: usize = u16::MAX as usize;

/// Appends `v` as unsigned LEB128 varint bytes to `out`.
#[inline]
pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// Decodes one unsigned LEB128 varint from `bytes` starting at `*pos`, advancing `*pos`.
/// Returns `None` on truncation or overflow (> 10 bytes).
#[inline]
pub fn get_varint(bytes: &[u8], pos: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    let mut shift = 0u32;
    loop {
        let &b = bytes.get(*pos)?;
        *pos += 1;
        if shift == 63 && b > 1 {
            return None;
        }
        v |= u64::from(b & 0x7F) << shift;
        if b & 0x80 == 0 {
            return Some(v);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// Errors decoding `terms.fst` or `post.bin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermsError {
    /// FST bytes are malformed or truncated.
    CorruptFst,
    /// Dictionary holds or yields more terms than the header's `max_terms` bound.
    TooManyTerms,
    /// Posting bytes are malformed, truncated, or overflow `u32`.
    CorruptPost,
}

/// A 16-byte cursor over one varint-delta posting list in `post.bin` (SECTION-F13B 6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// Byte offset of the next varint delta inside `post.bin`.
    pub pos: u64,
    /// Postings remaining to be yielded.
    pub rem: u32,
    /// Most recently yielded posting id (0 before the first `try_next`).
    pub cur: u32,
}

const _: () = assert!(std::mem::size_of::<Cursor>() == 16);

impl Cursor {
    /// Reads only the posting count at `off` in `post.bin`.
    #[inline]
    pub fn count(post: &[u8], off: u64) -> Result<u32, TermsError> {
        let mut pos = usize::try_from(off).map_err(|_| TermsError::CorruptPost)?;
        let count = get_varint(post, &mut pos).ok_or(TermsError::CorruptPost)?;
        u32::try_from(count).map_err(|_| TermsError::CorruptPost)
    }

    /// Opens a cursor positioned right after the leading posting count at `off`.
    #[inline]
    pub fn open(post: &[u8], off: u64) -> Result<Self, TermsError> {
        let mut pos = usize::try_from(off).map_err(|_| TermsError::CorruptPost)?;
        let count = get_varint(post, &mut pos).ok_or(TermsError::CorruptPost)?;
        let rem = u32::try_from(count).map_err(|_| TermsError::CorruptPost)?;
        Ok(Cursor {
            pos: pos as u64,
            rem,
            cur: 0,
        })
    }

    /// Advances to the next posting id, returning `Ok(None)` when exhausted.
    #[inline]
    pub fn try_next(&mut self, post: &[u8]) -> Result<Option<u32>, TermsError> {
        if self.rem == 0 {
            return Ok(None);
        }
        let mut pos = usize::try_from(self.pos).map_err(|_| TermsError::CorruptPost)?;
        let delta = get_varint(post, &mut pos).ok_or(TermsError::CorruptPost)?;
        let delta = u32::try_from(delta).map_err(|_| TermsError::CorruptPost)?;
        let next = self.cur.checked_add(delta).ok_or(TermsError::CorruptPost)?;
        self.pos = pos as u64;
        self.rem -= 1;
        self.cur = next;
        Ok(Some(next))
    }

    /// Advances until the current posting is `>= target` or the list ends.
    #[inline]
    pub fn advance_to(&mut self, post: &[u8], target: u32) -> Result<Option<u32>, TermsError> {
        while self.rem > 0 {
            let id = self.try_next(post)?.expect("rem > 0");
            if id >= target {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Reads all remaining postings into `out`.
    pub fn collect_into(&mut self, post: &[u8], out: &mut Vec<u32>) -> Result<(), TermsError> {
        out.reserve(self.rem as usize);
        while let Some(id) = self.try_next(post)? {
            out.push(id);
        }
        Ok(())
    }
}

/// Zero-copy FST dictionary over mapped `terms.fst` bytes, bounded by `max_terms`.
pub struct Dict<'a> {
    map: fst::Map<&'a [u8]>,
    max_terms: u64,
}

impl<'a> Dict<'a> {
    /// Opens a dictionary over `bytes`, refusing corrupt bytes or a header count above `max_terms`.
    pub fn open(bytes: &'a [u8], max_terms: u64) -> Result<Self, TermsError> {
        let map = fst::Map::new(bytes).map_err(|_| TermsError::CorruptFst)?;
        if map.len() as u64 > max_terms {
            return Err(TermsError::TooManyTerms);
        }
        Ok(Dict { map, max_terms })
    }

    /// Declared number of terms in the FST footer.
    #[inline]
    pub fn len(&self) -> u64 {
        self.map.len() as u64
    }

    /// Whether the dictionary holds zero terms.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Exact lookup of a term's byte offset in `post.bin`.
    #[inline]
    pub fn get(&self, term: &[u8]) -> Option<u64> {
        self.map.get(term)
    }

    /// Walks every term beginning with `prefix` in lexicographic byte order, stopping early when
    /// `visit` returns `Ok(false)`. Returns the count visited, or [`TermsError::TooManyTerms`] if
    /// the walk sees more than `max_terms` terms (guarding against a lied-about FST footer).
    pub fn for_each_prefix(
        &self,
        prefix: &[u8],
        mut visit: impl FnMut(&[u8], u64) -> Result<bool, TermsError>,
    ) -> Result<u64, TermsError> {
        let upper = next_prefix(prefix);
        let mut range = self.map.range();
        if !prefix.is_empty() {
            range = range.ge(prefix);
        }
        if let Some(ref end) = upper {
            range = range.lt(end.as_slice());
        }
        let mut stream = range.into_stream();
        let mut seen = 0u64;
        while let Some((key, val)) = stream.next() {
            seen += 1;
            if seen > self.max_terms {
                return Err(TermsError::TooManyTerms);
            }
            if !visit(key, val)? {
                break;
            }
        }
        Ok(seen)
    }
}

/// The smallest byte slice strictly greater than every slice starting with `prefix`, or `None`
/// when `prefix` is empty or consists solely of `0xFF` bytes.
fn next_prefix(prefix: &[u8]) -> Option<Vec<u8>> {
    let pos = prefix.iter().rposition(|&b| b != 0xFF)?;
    let mut out = prefix[..=pos].to_vec();
    out[pos] += 1;
    Some(out)
}

// ------------------------------------------------------------------ incremental CRC & buffered writer

struct Crc(u32);

impl Crc {
    fn new() -> Self {
        Crc(0xFFFF_FFFF)
    }

    fn add(&mut self, bytes: &[u8]) {
        static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let mut table = [0u32; 256];
            for (n, slot) in table.iter_mut().enumerate() {
                let mut c = n as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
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

struct Out {
    name: String,
    len: u64,
    buf: Vec<u8>,
    crc: Crc,
    cap: usize,
}

impl Out {
    fn create(io: &mut dyn Storage, name: String, cap: usize) -> Result<Self, StoreError> {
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

// ------------------------------------------------------------------ inverted term runs & merge

/// Summary of `terms.fst` and `post.bin` written by [`TermRuns::finish`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TermsBuilt {
    pub fst_len: u64,
    pub fst_crc: u32,
    pub post_len: u64,
    pub post_crc: u32,
    pub term_count: u64,
    pub runs: u32,
    pub run_bytes: u64,
}

/// Maximum number of runs merged simultaneously so private merge memory stays O(1) even at
/// 20M+ entries under Pressure (1 MB runs -> thousands of runs).
const MAX_MERGE_FANIN: usize = 64;

/// Fixed-memory inverted term run builder over [`Storage`].
pub struct TermRuns {
    run_bytes: usize,
    arena: Vec<u8>,
    entries: Vec<(u32, u16, u32)>,
    runs: Vec<String>,
    scratch: String,
    made: u32,
    stats: (u32, u64),
}

impl TermRuns {
    /// Creates a new term-run builder bounded to approximately `run_bytes` in memory per run.
    pub fn new(run_bytes: usize, scratch_prefix: String) -> Self {
        TermRuns {
            run_bytes: run_bytes.max(4096),
            arena: Vec::new(),
            entries: Vec::new(),
            runs: Vec::new(),
            scratch: scratch_prefix,
            made: 0,
            stats: (0, 0),
        }
    }

    /// Exact memory split between `arena` (term bytes) and `entries` (12 bytes each).
    fn plan(&self) -> (usize, usize) {
        let entry_budget = self.run_bytes / 2;
        let slots = (entry_budget / 12).max(64);
        let bytes = (self.run_bytes - slots * 12).max(2048);
        (bytes, slots)
    }

    /// Adds one `(term, id)` posting, spilling a sorted inverted run if the buffer is full.
    pub fn push(&mut self, io: &mut dyn Storage, term: &[u8], id: u32) -> Result<(), StoreError> {
        debug_assert!(term.len() <= MAX_TERM_LEN);
        if term.len() > MAX_TERM_LEN {
            return Ok(());
        }
        let (bytes, slots) = self.plan();
        if !self.entries.is_empty()
            && (self.entries.len() >= slots || self.arena.len() + term.len() > bytes)
        {
            self.spill(io)?;
        }
        if self.entries.len() == self.entries.capacity() {
            let want = (self.entries.capacity() * 2)
                .max(64)
                .min(slots)
                .max(self.entries.len() + 1);
            self.entries.reserve_exact(want - self.entries.len());
        }
        let need = self.arena.len() + term.len();
        if need > self.arena.capacity() {
            let want = (self.arena.capacity() * 2).max(1024).min(bytes).max(need);
            self.arena.reserve_exact(want - self.arena.len());
        }
        let off = self.arena.len() as u32;
        self.arena.extend_from_slice(term);
        self.entries.push((off, term.len() as u16, id));
        Ok(())
    }

    fn sort_buffer(&mut self) {
        let arena = &self.arena;
        self.entries.sort_unstable_by(|a, b| {
            let ta = &arena[a.0 as usize..a.0 as usize + usize::from(a.1)];
            let tb = &arena[b.0 as usize..b.0 as usize + usize::from(b.1)];
            ta.cmp(tb).then_with(|| a.2.cmp(&b.2))
        });
    }

    /// Flushes the current in-memory buffer as one sorted, deduplicated inverted run file.
    fn spill(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        if self.entries.is_empty() {
            return Ok(());
        }
        self.sort_buffer();
        let name = format!("{}-r{}.tmp", self.scratch, self.made);
        self.made += 1;
        let write_cap = self.run_bytes.clamp(4096, 256 * 1024);
        let mut out = Out::create(io, name.clone(), write_cap)?;
        let write_res = (|| -> Result<u64, StoreError> {
            let mut var = Vec::with_capacity(64);
            let mut i = 0usize;
            while i < self.entries.len() {
                let (o, l, _) = self.entries[i];
                let term = &self.arena[o as usize..o as usize + usize::from(l)];
                let mut j = i;
                let mut distinct = 0u32;
                let mut last_id = None;
                while j < self.entries.len() {
                    let (jo, jl, jid) = self.entries[j];
                    if &self.arena[jo as usize..jo as usize + usize::from(jl)] != term {
                        break;
                    }
                    if last_id != Some(jid) {
                        distinct += 1;
                        last_id = Some(jid);
                    }
                    j += 1;
                }
                out.put(io, &l.to_le_bytes())?;
                out.put(io, term)?;
                out.put(io, &distinct.to_le_bytes())?;
                let mut prev = 0u32;
                let mut wrote_any = false;
                for &(_, _, id) in &self.entries[i..j] {
                    if wrote_any && id == prev {
                        continue;
                    }
                    var.clear();
                    put_varint(&mut var, u64::from(id - prev));
                    out.put(io, &var)?;
                    prev = id;
                    wrote_any = true;
                }
                i = j;
            }
            let (written, _) = out.finish(io)?;
            Ok(written)
        })();
        let written = match write_res {
            Ok(w) => w,
            Err(err) => {
                if let Err(StoreError::Stopped) = io.close(&name) {
                    return Err(StoreError::Stopped);
                }
                return Err(err);
            }
        };
        self.stats.0 += 1;
        self.stats.1 += written;
        self.runs.push(name);
        self.arena.clear();
        self.entries.clear();
        Ok(())
    }

    /// Closes (and deletes) any scratch run files if the caller aborts before `finish`.
    pub fn abort(self, io: &mut dyn Storage) -> Result<(), StoreError> {
        let mut stopped = false;
        for name in &self.runs {
            if let Err(StoreError::Stopped) = io.close(name) {
                stopped = true;
            }
        }
        if stopped {
            return Err(StoreError::Stopped);
        }
        Ok(())
    }

    /// Finalizes into `fst_file` and `post_file`, calling `on_term(term, count, post_off)` once
    /// per unique term in lexicographic byte order.
    pub fn finish_with(
        mut self,
        io: &mut dyn Storage,
        fst_file: &str,
        post_file: &str,
        mut on_term: impl FnMut(&[u8], u32, u64) -> Result<(), StoreError>,
    ) -> Result<TermsBuilt, StoreError> {
        let write_cap = self.run_bytes.clamp(4096, 256 * 1024);
        if self.runs.is_empty() {
            return self.finish_memory(io, fst_file, post_file, write_cap, &mut on_term);
        }
        if let Err(err) = self.spill(io) {
            if let Err(StoreError::Stopped) = self.abort(io) {
                return Err(StoreError::Stopped);
            }
            return Err(err);
        }
        // Free run-building buffers before opening merge maps so peaks do not stack.
        self.arena = Vec::new();
        self.entries = Vec::new();
        self.finish_disk(io, fst_file, post_file, write_cap, &mut on_term)
    }

    /// Finalizes into `fst_file` and `post_file`.
    pub fn finish(
        self,
        io: &mut dyn Storage,
        fst_file: &str,
        post_file: &str,
    ) -> Result<TermsBuilt, StoreError> {
        self.finish_with(io, fst_file, post_file, |_, _, _| Ok(()))
    }

    fn finish_memory(
        mut self,
        io: &mut dyn Storage,
        fst_file: &str,
        post_file: &str,
        write_cap: usize,
        on_term: &mut impl FnMut(&[u8], u32, u64) -> Result<(), StoreError>,
    ) -> Result<TermsBuilt, StoreError> {
        self.sort_buffer();
        let fst_out = Out::create(io, fst_file.to_string(), write_cap)?;
        let mut post_out = Out::create(io, post_file.to_string(), write_cap)?;
        let mut post_off = 0u64;
        let mut term_count = 0u64;
        let mut var = Vec::with_capacity(64);

        // Write `terms.fst` via a separate scratch or directly: since `fst::MapBuilder` holds
        // `&mut dyn Storage`, we buffer `post_out` writes through the same `io` by opening
        // `post.bin` first and writing `terms.fst` via an intermediate or chunked `Out`.
        // To avoid two simultaneous `&mut dyn Storage` borrows, we collect `fst` output in
        // `fst_out` and flush `fst_out` / `post_out` cleanly using a thin `Vec<u8>` sink for FST
        // chunks flushed to `io` after each `insert`.
        let fst_sink = RefCell::new(FstSink::new(fst_out));
        let mut fst_b =
            fst::MapBuilder::new(SharedSink(&fst_sink)).map_err(|_| StoreError::Missing)?;

        let mut i = 0usize;
        while i < self.entries.len() {
            let (o, l, _) = self.entries[i];
            let term = &self.arena[o as usize..o as usize + usize::from(l)];
            let mut j = i;
            let mut distinct = 0u32;
            let mut last_id = None;
            while j < self.entries.len() {
                let (jo, jl, jid) = self.entries[j];
                if &self.arena[jo as usize..jo as usize + usize::from(jl)] != term {
                    break;
                }
                if last_id != Some(jid) {
                    distinct += 1;
                    last_id = Some(jid);
                }
                j += 1;
            }
            let off = post_off;
            fst_b.insert(term, off).map_err(|_| StoreError::Missing)?;
            fst_sink.borrow_mut().flush_if_full(io)?;

            var.clear();
            put_varint(&mut var, u64::from(distinct));
            post_out.put(io, &var)?;
            post_off += var.len() as u64;
            let mut prev = 0u32;
            let mut wrote_any = false;
            for &(_, _, id) in &self.entries[i..j] {
                if wrote_any && id == prev {
                    continue;
                }
                var.clear();
                put_varint(&mut var, u64::from(id - prev));
                post_out.put(io, &var)?;
                post_off += var.len() as u64;
                prev = id;
                wrote_any = true;
            }
            on_term(term, distinct, off)?;
            term_count += 1;
            i = j;
        }
        fst_b.finish().map_err(|_| StoreError::Missing)?;
        let (fst_len, fst_crc) = fst_sink.into_inner().finish(io)?;
        let (post_len, post_crc) = post_out.finish(io)?;
        Ok(TermsBuilt {
            fst_len,
            fst_crc,
            post_len,
            post_crc,
            term_count,
            runs: self.stats.0,
            run_bytes: self.stats.1,
        })
    }

    fn merge_batch_to_run(
        &mut self,
        io: &mut dyn Storage,
        batch: &[String],
        write_cap: usize,
    ) -> Result<String, StoreError> {
        let merged_name = format!("{}-m-{}.tmp", self.scratch, self.made);
        self.made += 1;
        let giant_name = format!("{}-giant.tmp", self.scratch);
        let chunk = (self.run_bytes / batch.len().max(1)).clamp(4096, 16 * 1024);
        let mut maps: Vec<MapId> = Vec::with_capacity(batch.len());
        let result = (|| -> Result<u64, StoreError> {
            for name in batch {
                maps.push(io.map(name, true)?);
            }
            let mut readers: Vec<RunCursor> = Vec::with_capacity(maps.len());
            let mut heap: BinaryHeap<Reverse<(Vec<u8>, u32, usize)>> =
                BinaryHeap::with_capacity(maps.len());
            for (idx, &map) in maps.iter().enumerate() {
                let mut cur = RunCursor {
                    map,
                    pos: 0,
                    buf: Vec::new(),
                    at: 0,
                    chunk,
                    done: false,
                    term: Vec::new(),
                    id: 0,
                    left: 0,
                    live: true,
                };
                cur.advance(io)?;
                if cur.live {
                    heap.push(Reverse((cur.term.clone(), cur.id, idx)));
                }
                readers.push(cur);
            }
            let mut out = Out::create(io, merged_name.clone(), write_cap)?;
            let mut emitter = TermEmitter::new(giant_name.clone(), write_cap);
            let mut cur_term: Vec<u8> = Vec::new();
            while let Some(Reverse((term, id, idx))) = heap.pop() {
                if term != cur_term {
                    if !cur_term.is_empty() {
                        emitter.flush_run_term(io, &mut out, &cur_term)?;
                    }
                    cur_term = term;
                }
                emitter.push_id(io, id)?;
                readers[idx].advance(io)?;
                if readers[idx].live {
                    heap.push(Reverse((readers[idx].term.clone(), readers[idx].id, idx)));
                }
            }
            if !cur_term.is_empty() {
                emitter.flush_run_term(io, &mut out, &cur_term)?;
            }
            let (written, _) = out.finish(io)?;
            Ok(written)
        })();
        for map in maps {
            io.unmap(map);
        }
        let mut stopped = false;
        for name in batch {
            if let Err(StoreError::Stopped) = io.close(name) {
                stopped = true;
            }
        }
        if let Err(StoreError::Stopped) = io.close(&giant_name) {
            stopped = true;
        }
        match result {
            Ok(written) => {
                if stopped {
                    let _ = io.close(&merged_name);
                    return Err(StoreError::Stopped);
                }
                self.stats.0 += 1;
                self.stats.1 += written;
                Ok(merged_name)
            }
            Err(err) => {
                if let Err(StoreError::Stopped) = io.close(&merged_name) {
                    return Err(StoreError::Stopped);
                }
                if stopped {
                    return Err(StoreError::Stopped);
                }
                Err(err)
            }
        }
    }

    fn finish_disk(
        mut self,
        io: &mut dyn Storage,
        fst_file: &str,
        post_file: &str,
        write_cap: usize,
        on_term: &mut impl FnMut(&[u8], u32, u64) -> Result<(), StoreError>,
    ) -> Result<TermsBuilt, StoreError> {
        // Multi-pass bounded fan-in so merge RAM stays O(1) even with thousands of 1 MB runs.
        while self.runs.len() > MAX_MERGE_FANIN {
            let batch: Vec<String> = self.runs.drain(..MAX_MERGE_FANIN).collect();
            match self.merge_batch_to_run(io, &batch, write_cap) {
                Ok(merged) => self.runs.push(merged),
                Err(err) => {
                    if let Err(StoreError::Stopped) = self.abort(io) {
                        return Err(StoreError::Stopped);
                    }
                    return Err(err);
                }
            }
        }
        let chunk = (self.run_bytes / self.runs.len().max(1)).clamp(4096, 16 * 1024);
        let mut maps: Vec<(String, MapId)> = Vec::with_capacity(self.runs.len());
        let giant_name = format!("{}-giant.tmp", self.scratch);
        let result = (|| -> Result<TermsBuilt, StoreError> {
            for name in &self.runs {
                let map = io.map(name, true)?;
                maps.push((name.clone(), map));
            }
            let mut readers: Vec<RunCursor> = Vec::with_capacity(maps.len());
            let mut heap: BinaryHeap<Reverse<(Vec<u8>, u32, usize)>> =
                BinaryHeap::with_capacity(maps.len());
            for (idx, &(_, map)) in maps.iter().enumerate() {
                let mut cur = RunCursor {
                    map,
                    pos: 0,
                    buf: Vec::new(),
                    at: 0,
                    chunk,
                    done: false,
                    term: Vec::new(),
                    id: 0,
                    left: 0,
                    live: true,
                };
                cur.advance(io)?;
                if cur.live {
                    heap.push(Reverse((cur.term.clone(), cur.id, idx)));
                }
                readers.push(cur);
            }

            let fst_out = Out::create(io, fst_file.to_string(), write_cap)?;
            let mut post_out = Out::create(io, post_file.to_string(), write_cap)?;
            let fst_sink = RefCell::new(FstSink::new(fst_out));
            let mut fst_b =
                fst::MapBuilder::new(SharedSink(&fst_sink)).map_err(|_| StoreError::Missing)?;

            let mut emitter = TermEmitter::new(giant_name.clone(), write_cap);
            let mut post_off = 0u64;
            let mut term_count = 0u64;
            let mut cur_term: Vec<u8> = Vec::new();

            while let Some(Reverse((term, id, idx))) = heap.pop() {
                if term != cur_term {
                    if !cur_term.is_empty() {
                        let (count, off) =
                            emitter.flush_term(io, &mut post_out, &mut post_off)?;
                        fst_b.insert(&cur_term, off).map_err(|_| StoreError::Missing)?;
                        fst_sink.borrow_mut().flush_if_full(io)?;
                        on_term(&cur_term, count, off)?;
                        term_count += 1;
                    }
                    cur_term = term;
                }
                emitter.push_id(io, id)?;
                readers[idx].advance(io)?;
                if readers[idx].live {
                    heap.push(Reverse((readers[idx].term.clone(), readers[idx].id, idx)));
                }
            }
            if !cur_term.is_empty() {
                let (count, off) = emitter.flush_term(io, &mut post_out, &mut post_off)?;
                fst_b.insert(&cur_term, off).map_err(|_| StoreError::Missing)?;
                fst_sink.borrow_mut().flush_if_full(io)?;
                on_term(&cur_term, count, off)?;
                term_count += 1;
            }

            fst_b.finish().map_err(|_| StoreError::Missing)?;
            let (fst_len, fst_crc) = fst_sink.into_inner().finish(io)?;
            let (post_len, post_crc) = post_out.finish(io)?;
            Ok(TermsBuilt {
                fst_len,
                fst_crc,
                post_len,
                post_crc,
                term_count,
                runs: self.stats.0,
                run_bytes: self.stats.1,
            })
        })();

        // Always unmap and close delete-on-close run files and giant-term scratch even on error.
        for (_, map) in maps {
            io.unmap(map);
        }
        let mut stopped = false;
        for name in &self.runs {
            if let Err(StoreError::Stopped) = io.close(name) {
                stopped = true;
            }
        }
        if let Err(StoreError::Stopped) = io.close(&giant_name) {
            stopped = true;
        }
        match result {
            Ok(_) if stopped => Err(StoreError::Stopped),
            other => other,
        }
    }
}

/// Sink for `fst::MapBuilder` that collects into an [`Out`] buffer flushed to `Storage` between
/// inserts (so `post_out` and `fst_out` can share one `&mut dyn Storage`).
struct FstSink {
    out: Out,
}

impl FstSink {
    fn new(out: Out) -> Self {
        FstSink { out }
    }

    fn flush_if_full(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        if self.out.buf.len() >= self.out.cap {
            self.out.spill(io)?;
        }
        Ok(())
    }

    fn finish(self, io: &mut dyn Storage) -> Result<(u64, u32), StoreError> {
        self.out.finish(io)
    }
}

struct SharedSink<'a>(&'a RefCell<FstSink>);

impl Write for SharedSink<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut sink = self.0.borrow_mut();
        sink.out.crc.add(buf);
        sink.out.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads one spilled inverted run file in bounded chunks through `Storage::view_at`.
struct RunCursor {
    map: MapId,
    pos: u64,
    buf: Vec<u8>,
    at: usize,
    chunk: usize,
    done: bool,
    term: Vec<u8>,
    id: u32,
    left: u32,
    live: bool,
}

impl RunCursor {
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

    fn read_varint(&mut self, io: &dyn Storage) -> Result<u64, StoreError> {
        let mut v = 0u64;
        let mut shift = 0u32;
        loop {
            if !self.fill(io, 1)? {
                return Err(StoreError::Missing);
            }
            let b = self.buf[self.at];
            self.at += 1;
            if shift == 63 && b > 1 {
                return Err(StoreError::Missing);
            }
            v |= u64::from(b & 0x7F) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
            shift += 7;
            if shift > 63 {
                return Err(StoreError::Missing);
            }
        }
    }

    fn advance(&mut self, io: &dyn Storage) -> Result<(), StoreError> {
        if self.left == 0 {
            if !self.fill(io, 2)? {
                self.live = false;
                return Ok(());
            }
            let len = u16::from_le_bytes([self.buf[self.at], self.buf[self.at + 1]]) as usize;
            self.at += 2;
            if !self.fill(io, len + 4)? {
                return Err(StoreError::Missing);
            }
            self.term.clear();
            self.term.extend_from_slice(&self.buf[self.at..self.at + len]);
            self.at += len;
            self.left = u32::from_le_bytes([
                self.buf[self.at],
                self.buf[self.at + 1],
                self.buf[self.at + 2],
                self.buf[self.at + 3],
            ]);
            self.at += 4;
            self.id = 0;
        }
        let delta = self.read_varint(io)?;
        let delta = u32::try_from(delta).map_err(|_| StoreError::Missing)?;
        self.id = self.id.checked_add(delta).ok_or(StoreError::Missing)?;
        self.left -= 1;
        Ok(())
    }
}

/// Accumulates sorted deduplicated posting IDs for one merged term in bounded memory.
/// Terms up to [`GIANT_THRESHOLD`] stay in memory; larger terms stream varint deltas into a
/// single reusable delete-on-close scratch file.
struct TermEmitter {
    ids: Vec<u32>,
    giant_name: String,
    giant_out: Option<Out>,
    giant_count: u32,
    giant_prev: u32,
    write_cap: usize,
    var: Vec<u8>,
}

impl TermEmitter {
    fn new(giant_name: String, write_cap: usize) -> Self {
        TermEmitter {
            ids: Vec::new(),
            giant_name,
            giant_out: None,
            giant_count: 0,
            giant_prev: 0,
            write_cap: write_cap.min(64 * 1024),
            var: Vec::with_capacity(64),
        }
    }

    fn push_id(&mut self, io: &mut dyn Storage, id: u32) -> Result<(), StoreError> {
        if let Some(ref mut out) = self.giant_out {
            if self.giant_count > 0 && id == self.giant_prev {
                return Ok(());
            }
            self.var.clear();
            put_varint(&mut self.var, u64::from(id - self.giant_prev));
            out.put(io, &self.var)?;
            self.giant_prev = id;
            self.giant_count += 1;
            return Ok(());
        }
        if self.ids.last() == Some(&id) {
            return Ok(());
        }
        if self.ids.len() >= GIANT_THRESHOLD {
            let mut out = Out::create(io, self.giant_name.clone(), self.write_cap)?;
            let mut prev = 0u32;
            for &existing in &self.ids {
                self.var.clear();
                put_varint(&mut self.var, u64::from(existing - prev));
                out.put(io, &self.var)?;
                prev = existing;
            }
            self.var.clear();
            put_varint(&mut self.var, u64::from(id - prev));
            out.put(io, &self.var)?;
            self.giant_count = self.ids.len() as u32 + 1;
            self.giant_prev = id;
            self.ids.clear();
            self.ids.shrink_to_fit();
            self.giant_out = Some(out);
            return Ok(());
        }
        self.ids.push(id);
        Ok(())
    }

    fn flush_term(
        &mut self,
        io: &mut dyn Storage,
        post_out: &mut Out,
        post_off: &mut u64,
    ) -> Result<(u32, u64), StoreError> {
        let start = *post_off;
        if let Some(out) = self.giant_out.take() {
            let count = self.giant_count;
            let (delta_len, _) = out.finish(io)?;
            self.var.clear();
            put_varint(&mut self.var, u64::from(count));
            post_out.put(io, &self.var)?;
            *post_off += self.var.len() as u64;
            let map = io.map(&self.giant_name, true)?;
            let copy_res = (|| -> Result<(), StoreError> {
                let mut pos = 0u64;
                while pos < delta_len {
                    let want = ((delta_len - pos) as usize).min(64 * 1024);
                    let chunk = io.view_at(map, pos, want)?;
                    if chunk.is_empty() {
                        return Err(StoreError::Missing);
                    }
                    post_out.put(io, &chunk)?;
                    *post_off += chunk.len() as u64;
                    pos += chunk.len() as u64;
                }
                Ok(())
            })();
            io.unmap(map);
            let close_res = io.close(&self.giant_name);
            copy_res?;
            if let Err(StoreError::Stopped) = close_res {
                return Err(StoreError::Stopped);
            }
            self.giant_count = 0;
            self.giant_prev = 0;
            return Ok((count, start));
        }

        let count = self.ids.len() as u32;
        self.var.clear();
        put_varint(&mut self.var, u64::from(count));
        post_out.put(io, &self.var)?;
        *post_off += self.var.len() as u64;
        let mut prev = 0u32;
        for &id in &self.ids {
            self.var.clear();
            put_varint(&mut self.var, u64::from(id - prev));
            post_out.put(io, &self.var)?;
            *post_off += self.var.len() as u64;
            prev = id;
        }
        self.ids.clear();
        Ok((count, start))
    }

    /// Writes one merged term in intermediate run format (`[len: u16][term][count: u32][deltas]`).
    fn flush_run_term(
        &mut self,
        io: &mut dyn Storage,
        run_out: &mut Out,
        term: &[u8],
    ) -> Result<(), StoreError> {
        let len = u16::try_from(term.len()).map_err(|_| StoreError::Missing)?;
        run_out.put(io, &len.to_le_bytes())?;
        run_out.put(io, term)?;
        if let Some(out) = self.giant_out.take() {
            let count = self.giant_count;
            let (delta_len, _) = out.finish(io)?;
            run_out.put(io, &count.to_le_bytes())?;
            let map = io.map(&self.giant_name, true)?;
            let copy_res = (|| -> Result<(), StoreError> {
                let mut pos = 0u64;
                while pos < delta_len {
                    let want = ((delta_len - pos) as usize).min(64 * 1024);
                    let chunk = io.view_at(map, pos, want)?;
                    if chunk.is_empty() {
                        return Err(StoreError::Missing);
                    }
                    run_out.put(io, &chunk)?;
                    pos += chunk.len() as u64;
                }
                Ok(())
            })();
            io.unmap(map);
            let close_res = io.close(&self.giant_name);
            copy_res?;
            if let Err(StoreError::Stopped) = close_res {
                return Err(StoreError::Stopped);
            }
            self.giant_count = 0;
            self.giant_prev = 0;
            return Ok(());
        }
        let count = self.ids.len() as u32;
        run_out.put(io, &count.to_le_bytes())?;
        let mut prev = 0u32;
        for &id in &self.ids {
            self.var.clear();
            put_varint(&mut self.var, u64::from(id - prev));
            run_out.put(io, &self.var)?;
            prev = id;
        }
        self.ids.clear();
        Ok(())
    }
}
