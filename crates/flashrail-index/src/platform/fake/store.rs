//! The fake store (design 11.2): logs every write, flush, rename, delete and lock, and can
//! stop at write point k, hold a file as a scanner with or without delete sharing (refusing
//! renames over it and deletes as probed, design 12.2), run out of space, and admit a second
//! process that `LOCK` keeps out.
//!
//! A stop is one of two things, as on Windows:
//!
//! | | Data written, not flushed | Create, rename, delete, not flushed | Delete-on-close files |
//! | --- | --- | --- | --- |
//! | **Kill** (the process dies) | survives: it reached the OS cache | survive | go: the OS closes the handles |
//! | **Power loss** | lost or torn, sector by sector at absolute 512-byte boundaries | durable up to a random prefix of their order | stay, with torn content, as ordinary files: nothing closed them, and the flag went with the handle |
//!
//! A flush of any file makes every name change before it durable (NTFS's ordered log), and that
//! file's data. Files are inodes behind names, so a rename moves data that is not yet durable
//! with the name, and a mapping keeps showing the file it was made on after a rename replaced
//! its name.
//!
//! A file the index maps can be neither truncated nor created over, as Windows refuses both on
//! a user-mapped section (1224, `StoreError::Mapped`; card F1.1b's code check, M9). After a power
//! loss a delete-on-close file that survived is an ordinary file: the handle that set the flag
//! died with the machine, so only the next open's sweep removes it (M10). `scratch_left` names
//! every such file still there, so a check can hold the sweep to it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::platform::{MapId, Storage, StoreError};

/// Called at the start of every stop, before the mappings go: what a reader showed when its
/// process stopped can still be read through them (card F1.1b's code check, M8).
#[derive(Clone, Default)]
pub struct StopHook(pub Option<Rc<RefCell<dyn FnMut(&FakeStore)>>>);

impl std::fmt::Debug for StopHook {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(if self.0.is_some() { "a hook" } else { "none" })
    }
}

/// What the log records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WriteKind {
    Write,
    Flush,
    Rename,
    Delete,
    Lock,
}

/// How the process stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StopKind {
    Kill,
    PowerLoss,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Logged {
    pub kind: WriteKind,
    pub file: String,
    /// Where in the caller this write is: the toy names its write sites.
    pub site: &'static str,
}

type Inode = u64;

/// A data change not yet flushed.
#[derive(Clone, Debug)]
enum DataOp {
    Write(u64, Vec<u8>),
    SetLen(u64),
}

#[derive(Clone, Debug, Default)]
struct File {
    /// What survives a power loss.
    durable: Vec<u8>,
    /// What a reader sees now.
    current: Vec<u8>,
    /// Data changes since the last flush, oldest first.
    unflushed: Vec<DataOp>,
    delete_on_close: bool,
}

/// A name change not yet made durable by a flush: a create, a delete, or one rename, each
/// whole in the log.
#[derive(Clone, Debug)]
enum Meta {
    Bind(String, Inode),
    Unbind(String),
    Rename(String, String),
}

/// A scanner holding a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub file: String,
    pub delete_sharing: bool,
}

#[derive(Clone, Debug)]
pub struct FakeStore {
    inodes: BTreeMap<Inode, File>,
    /// Names as a reader sees them now.
    names: BTreeMap<String, Inode>,
    /// Names as they survive a power loss.
    durable_names: BTreeMap<String, Inode>,
    /// Name changes since the last flush, in order.
    meta: Vec<Meta>,
    next_inode: Inode,
    /// The index's mappings: the inode, whether each shares delete, and the file's length when
    /// it was made. A mapping covers that length and never more, as on Windows: what the file
    /// gains later shows only through a new mapping.
    maps: BTreeMap<MapId, (Inode, bool, usize)>,
    next_map: MapId,
    pub log: Vec<Logged>,
    pub holders: Vec<Holder>,
    pub full: bool,
    /// Explicit free-space reading returned by `free_space()` when `full` is false.
    pub free_bytes: Option<u64>,
    /// Fail the `nth` (from 0) coming write (a create, a write or a growth) with `Full`, once:
    /// a write failing inside a step that makes many, where `full` fails every create and growth
    /// for whole steps. Skips `delete_on_close` temp-table writes (use `fail_table_write` for
    /// those).
    pub fail_write: Option<u32>,
    /// Fail the `nth` (from 0) coming write to a `delete_on_close` table temp file (`\t-*.tmp`,
    /// `scan-*.tmp`) with `Full`, once, to test post-`COMMIT` reload fallback.
    pub fail_table_write: Option<u32>,
    /// Fail the next flush with `Full`, once: what was written stays, not durable.
    pub fail_flush: bool,
    /// Stop at the `nth` (from 0) coming write of this kind, as this kind of stop.
    pub stop_at: Option<(WriteKind, u32, StopKind)>,
    pub stopped: bool,
    /// How the last stop happened.
    pub last_stop: Option<StopKind>,
    lock: Option<u32>,
    /// The site the next logged operation is tagged with.
    pub site: &'static str,
    /// When false, writes are durable at once and never torn (the sabotage
    /// `fake_store_tears_holds_and_fills` turns red on); likewise holds and fills.
    pub tears: bool,
    pub holds: bool,
    pub fills: bool,
    /// When false `stop_at` never fires (a harness toy's flaw reached only through a stop goes
    /// green).
    pub stops: bool,
    /// A kind of write `stop_at` never fires at (the sabotage `crash_points_reach_every_write`
    /// turns red on).
    pub skips: Option<WriteKind>,
    /// When true `stop_at` is noted and not obeyed: the log index of each write a stop would
    /// have hit, so a survey reads where the crash points land in the writes around them.
    pub survey: bool,
    pub would_stop: Vec<usize>,
    /// When false a mapped file may be truncated and created over (the sabotage
    /// `fake_store_maps_and_lengths` turns red on).
    pub refuses_mapped: bool,
    /// When false a power loss leaves the delete-on-close flag on the files it kept, so a later
    /// kill deletes them (the sabotage `fake_store_kill_and_power_loss` turns red on).
    pub power_loss_drops_flags: bool,
    /// Every file made delete-on-close, by inode: its name and the stops before it was made.
    scratch: BTreeMap<Inode, (String, u32)>,
    /// How many times the store has stopped.
    pub stops_seen: u32,
    pub before_stop: StopHook,
    rng: u64,
}

impl FakeStore {
    pub fn new(seed: u64) -> Self {
        Self {
            inodes: BTreeMap::new(),
            names: BTreeMap::new(),
            durable_names: BTreeMap::new(),
            meta: Vec::new(),
            next_inode: 0,
            maps: BTreeMap::new(),
            next_map: 0,
            log: Vec::new(),
            holders: Vec::new(),
            full: false,
            free_bytes: None,
            fail_write: None,
            fail_table_write: None,
            fail_flush: false,
            stop_at: None,
            stopped: false,
            last_stop: None,
            lock: None,
            site: "",
            tears: true,
            holds: true,
            fills: true,
            stops: true,
            skips: None,
            survey: false,
            would_stop: Vec::new(),
            refuses_mapped: true,
            power_loss_drops_flags: true,
            scratch: BTreeMap::new(),
            stops_seen: 0,
            before_stop: StopHook::default(),
            rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        }
    }

    /// Whether the index maps the file at `name`, sharing delete or not.
    fn mapped_any(&self, name: &str) -> bool {
        self.refuses_mapped
            && self
                .names
                .get(name)
                .is_some_and(|inode| self.maps.values().any(|(one, _, _)| one == inode))
    }

    /// Every file made delete-on-close before the last stop that is still there: after a kill
    /// none is (the OS closed their handles); after a power loss each stays until an open's sweep
    /// deletes it (design 6.3).
    pub fn scratch_left(&self) -> Vec<String> {
        let live: std::collections::BTreeSet<Inode> = self.names.values().copied().collect();
        self.scratch
            .iter()
            .filter(|(inode, (_, made))| live.contains(inode) && *made < self.stops_seen)
            .filter_map(|(inode, _)| {
                self.names
                    .iter()
                    .find(|(_, one)| *one == inode)
                    .map(|(name, _)| name.clone())
            })
            .collect()
    }

    fn random(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    /// Whether `file` is a currently bound `delete_on_close` scratch file.
    fn is_delete_on_close(&self, file: &str) -> bool {
        self.names
            .get(file)
            .and_then(|inode| self.inodes.get(inode))
            .is_some_and(|f| f.delete_on_close)
    }

    /// Approximate heap bytes owned by the fake store itself (inodes, unflushed data, log) so
    /// L1/L2 private-memory checks isolate the engine's own heap.
    pub fn heap_bytes(&self) -> usize {
        let files: usize = self
            .inodes
            .values()
            .map(|f| {
                f.durable.capacity()
                    + f.current.capacity()
                    + f.unflushed
                        .iter()
                        .map(|op| match op {
                            DataOp::Write(_, v) => v.capacity(),
                            DataOp::SetLen(_) => 0,
                        })
                        .sum::<usize>()
            })
            .sum();
        let log = self.log.capacity() * std::mem::size_of::<Logged>()
            + self.log.iter().map(|l| l.file.capacity()).sum::<usize>();
        let names: usize = self.names.keys().map(|k| k.capacity() + 64).sum::<usize>()
            + self
                .durable_names
                .keys()
                .map(|k| k.capacity() + 64)
                .sum::<usize>()
            + self
                .scratch
                .values()
                .map(|(name, _)| name.capacity() + 64)
                .sum::<usize>();
        files + log + names
    }

    /// Logs a write point, and stops there when it is the one asked for. A bound table temp file
    /// is no stop point: it goes with the process, and its failures have their own counter. A
    /// scan file is none from its create on: the search side writes it while it adopts a value,
    /// when the product's search thread answers nothing, so a stop there could only be read by
    /// a query that cannot happen.
    fn point(&mut self, kind: WriteKind, file: &str) -> Result<(), StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        let is_table_tmp =
            (self.is_delete_on_close(file) && file.contains("\\t-")) || file.starts_with("scan-");
        if is_table_tmp {
            if kind == WriteKind::Write {
                match self.fail_table_write {
                    Some(0) => {
                        self.fail_table_write = None;
                        return Err(StoreError::Full);
                    }
                    Some(nth) => self.fail_table_write = Some(nth - 1),
                    None => {}
                }
            }
            self.log.push(Logged {
                kind,
                file: file.to_string(),
                site: self.site,
            });
            return Ok(());
        }
        if kind == WriteKind::Write {
            match self.fail_write {
                Some(0) => {
                    self.fail_write = None;
                    return Err(StoreError::Full);
                }
                Some(nth) => self.fail_write = Some(nth - 1),
                None => {}
            }
        }
        self.log.push(Logged {
            kind,
            file: file.to_string(),
            site: self.site,
        });
        if let Some((at, nth, how)) = self.stop_at {
            if at == kind && self.stops && self.skips != Some(kind) {
                if nth == 0 {
                    self.stop_at = None;
                    if self.survey {
                        self.would_stop.push(self.log.len() - 1);
                        return Ok(());
                    }
                    self.stop(how);
                    return Err(StoreError::Stopped);
                }
                self.stop_at = Some((at, nth - 1, how));
            }
        }
        Ok(())
    }

    fn held(&self, file: &str) -> Option<&Holder> {
        if !self.holds {
            return None;
        }
        self.holders.iter().find(|holder| holder.file == file)
    }

    /// Whether the index maps the file at `name` without delete sharing.
    fn mapped_exclusive(&self, name: &str) -> bool {
        self.names.get(name).is_some_and(|inode| {
            self.maps
                .values()
                .any(|(one, share, _)| one == inode && !share)
        })
    }

    fn bind(&mut self, name: &str, inode: Inode) {
        self.names.insert(name.to_string(), inode);
        self.meta.push(Meta::Bind(name.to_string(), inode));
    }

    fn unbind(&mut self, name: &str) {
        self.names.remove(name);
        self.meta.push(Meta::Unbind(name.to_string()));
    }

    fn apply_meta(names: &mut BTreeMap<String, Inode>, meta: &Meta) {
        match meta {
            Meta::Bind(name, inode) => {
                names.insert(name.clone(), *inode);
            }
            Meta::Unbind(name) => {
                names.remove(name);
            }
            Meta::Rename(from, to) => {
                if let Some(inode) = names.remove(from) {
                    names.insert(to.clone(), inode);
                }
            }
        }
    }

    /// The process stops, as `how`. The lock is free after either; a power loss also ends every
    /// scanner's hold, since the machine restarted.
    pub fn stop(&mut self, how: StopKind) {
        if let Some(hook) = self.before_stop.0.clone() {
            (hook.borrow_mut())(self);
        }
        self.stopped = true;
        self.stops_seen += 1;
        self.last_stop = Some(how);
        self.maps.clear();
        self.lock = None;
        match how {
            StopKind::Kill => {
                for file in self.inodes.values_mut() {
                    file.durable = file.current.clone();
                    file.unflushed.clear();
                }
                let closing: Vec<String> = self
                    .names
                    .iter()
                    .filter(|(_, inode)| self.inodes[inode].delete_on_close)
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in closing {
                    self.names.remove(&name);
                }
                self.durable_names = self.names.clone();
                self.meta.clear();
            }
            StopKind::PowerLoss => {
                let pending = std::mem::take(&mut self.meta);
                let kept = (self.random() % (pending.len() as u64 + 1)) as usize;
                let mut names = self.durable_names.clone();
                for meta in &pending[..kept] {
                    Self::apply_meta(&mut names, meta);
                }
                let inodes: Vec<Inode> = self.inodes.keys().copied().collect();
                for inode in inodes {
                    let mut file = self.inodes.remove(&inode).expect("listed");
                    let mut bytes = file.durable.clone();
                    for op in std::mem::take(&mut file.unflushed) {
                        match op {
                            DataOp::SetLen(len) => {
                                if self.random() % 2 == 0 {
                                    bytes.resize(len as usize, 0);
                                }
                            }
                            DataOp::Write(offset, data) => self.tear(&mut bytes, offset, &data),
                        }
                    }
                    file.durable = bytes.clone();
                    file.current = bytes;
                    // The handle that made it delete-on-close died with the machine.
                    if self.power_loss_drops_flags {
                        file.delete_on_close = false;
                    }
                    self.inodes.insert(inode, file);
                }
                self.durable_names = names.clone();
                self.names = names;
                self.holders.clear();
            }
        }
        let live: std::collections::BTreeSet<Inode> = self.names.values().copied().collect();
        self.inodes.retain(|inode, _| live.contains(inode));
    }

    /// One unflushed write as a power loss leaves it: by sectors of the file (absolute 512-byte
    /// boundaries), lost whole, kept whole, a prefix of them, or each on its own.
    fn tear(&mut self, into: &mut Vec<u8>, offset: u64, data: &[u8]) {
        let end = offset + data.len() as u64;
        let first = offset / 512;
        let last = end.div_ceil(512);
        let shape = self.random() % 4;
        let prefix = first + self.random() % (last - first + 1);
        for sector in first..last {
            let keep = match shape {
                0 => false,
                1 => true,
                2 => sector < prefix,
                _ => self.random() % 2 == 0,
            };
            if !keep {
                continue;
            }
            let from = (sector * 512).max(offset);
            let to = ((sector + 1) * 512).min(end);
            write_at(
                into,
                from,
                &data[(from - offset) as usize..(to - offset) as usize],
            );
        }
    }

    /// Opened again after a stop.
    pub fn reopen(&mut self) {
        self.stopped = false;
    }

    /// What a file holds as a reader maps it, for tests.
    pub fn bytes(&self, file: &str) -> Option<&[u8]> {
        self.names
            .get(file)
            .map(|inode| self.inodes[inode].current.as_slice())
    }

    pub fn hold(&mut self, file: &str, delete_sharing: bool) {
        self.holders.push(Holder {
            file: file.to_string(),
            delete_sharing,
        });
    }

    pub fn release(&mut self) {
        self.holders.clear();
    }

    /// How many mappings the index holds.
    pub fn maps_held(&self) -> usize {
        self.maps.len()
    }
}

fn write_at(into: &mut Vec<u8>, offset: u64, bytes: &[u8]) {
    let end = offset as usize + bytes.len();
    if into.len() < end {
        into.resize(end, 0);
    }
    into[offset as usize..end].copy_from_slice(bytes);
}

impl Storage for FakeStore {
    fn create(&mut self, file: &str, delete_on_close: bool) -> Result<(), StoreError> {
        if self.full && self.fills {
            return Err(StoreError::Full);
        }
        if self.mapped_any(file) {
            return Err(StoreError::Mapped);
        }
        if self.mapped_exclusive(file) {
            return Err(StoreError::Sharing);
        }
        self.point(WriteKind::Write, file)?;
        self.next_inode += 1;
        let inode = self.next_inode;
        self.inodes.insert(
            inode,
            File {
                delete_on_close,
                ..File::default()
            },
        );
        if delete_on_close {
            self.scratch
                .insert(inode, (file.to_string(), self.stops_seen));
        }
        self.bind(file, inode);
        Ok(())
    }

    fn write(&mut self, file: &str, offset: u64, bytes: &[u8]) -> Result<(), StoreError> {
        let Some(&inode) = self.names.get(file) else {
            return Err(StoreError::Missing);
        };
        // Overwriting inside already-allocated clusters succeeds on a full NTFS volume; only
        // growing the file fails with `Full`.
        let grows =
            offset.saturating_add(bytes.len() as u64) > self.inodes[&inode].current.len() as u64;
        if grows && self.full && self.fills {
            return Err(StoreError::Full);
        }
        self.point(WriteKind::Write, file)?;
        let tears = self.tears;
        let entry = self.inodes.get_mut(&inode).expect("named");
        write_at(&mut entry.current, offset, bytes);
        if tears {
            entry.unflushed.push(DataOp::Write(offset, bytes.to_vec()));
        } else {
            write_at(&mut entry.durable, offset, bytes);
        }
        Ok(())
    }

    fn set_len(&mut self, file: &str, len: u64) -> Result<(), StoreError> {
        let Some(&inode) = self.names.get(file) else {
            return Err(StoreError::Missing);
        };
        let grows = len > self.inodes[&inode].current.len() as u64;
        if grows && self.full && self.fills {
            return Err(StoreError::Full);
        }
        if len < self.inodes[&inode].current.len() as u64 && self.mapped_any(file) {
            return Err(StoreError::Mapped);
        }
        self.point(WriteKind::Write, file)?;
        let tears = self.tears;
        let entry = self.inodes.get_mut(&inode).expect("named");
        entry.current.resize(len as usize, 0);
        if tears {
            entry.unflushed.push(DataOp::SetLen(len));
        } else {
            entry.durable.resize(len as usize, 0);
        }
        Ok(())
    }

    fn flush(&mut self, file: &str) -> Result<(), StoreError> {
        let Some(&inode) = self.names.get(file) else {
            return Err(StoreError::Missing);
        };
        if std::mem::take(&mut self.fail_flush) {
            return Err(StoreError::Full);
        }
        self.point(WriteKind::Flush, file)?;
        let entry = self.inodes.get_mut(&inode).expect("named");
        entry.durable = entry.current.clone();
        entry.unflushed.clear();
        // The log is forced: every name change before this flush is durable.
        for meta in std::mem::take(&mut self.meta) {
            Self::apply_meta(&mut self.durable_names, &meta);
        }
        // A file no name, durable name or mapping reaches is gone for good.
        let live: std::collections::BTreeSet<Inode> = self
            .names
            .values()
            .chain(self.durable_names.values())
            .copied()
            .chain(self.maps.values().map(|(inode, _, _)| *inode))
            .collect();
        self.inodes.retain(|inode, _| live.contains(inode));
        Ok(())
    }

    fn close(&mut self, file: &str) -> Result<(), StoreError> {
        let Some(&inode) = self.names.get(file) else {
            return Err(StoreError::Missing);
        };
        if self.inodes[&inode].delete_on_close {
            self.point(WriteKind::Delete, file)?;
            self.unbind(file);
        }
        Ok(())
    }

    fn replace(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        let Some(&inode) = self.names.get(from) else {
            return Err(StoreError::Missing);
        };
        if self.held(to).is_some_and(|holder| !holder.delete_sharing) || self.mapped_exclusive(to) {
            return Err(StoreError::Sharing);
        }
        self.point(WriteKind::Rename, to)?;
        self.names.remove(from);
        self.names.insert(to.to_string(), inode);
        self.meta
            .push(Meta::Rename(from.to_string(), to.to_string()));
        Ok(())
    }

    fn replace_by_move(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        let mapped = self
            .names
            .get(to)
            .is_some_and(|inode| self.maps.values().any(|(one, _, _)| one == inode));
        if self.held(to).is_some() || mapped {
            return Err(StoreError::Refused);
        }
        self.replace(from, to)
    }

    fn delete(&mut self, file: &str) -> Result<(), StoreError> {
        if !self.names.contains_key(file) {
            return Err(StoreError::Missing);
        }
        if self.held(file).is_some_and(|holder| !holder.delete_sharing)
            || self.mapped_exclusive(file)
        {
            return Err(StoreError::Sharing);
        }
        self.point(WriteKind::Delete, file)?;
        self.unbind(file);
        Ok(())
    }

    fn map(&mut self, file: &str, delete_sharing: bool) -> Result<MapId, StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        let Some(&inode) = self.names.get(file) else {
            return Err(StoreError::Missing);
        };
        // Windows refuses to map a file of length 0 (1006, `ERROR_FILE_INVALID`).
        let len = self.inodes[&inode].current.len();
        if len == 0 {
            return Err(StoreError::Empty);
        }
        self.next_map += 1;
        self.maps
            .insert(self.next_map, (inode, delete_sharing, len));
        Ok(self.next_map)
    }

    fn view(&self, map: MapId) -> Result<Vec<u8>, StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        let (inode, _, mapped) = self.maps.get(&map).ok_or(StoreError::Missing)?;
        self.inodes
            .get(inode)
            .map(|file| file.current[..(*mapped).min(file.current.len())].to_vec())
            .ok_or(StoreError::Missing)
    }

    fn mapped(&self, map: MapId) -> Result<&[u8], StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        let (inode, _, mapped) = self.maps.get(&map).ok_or(StoreError::Missing)?;
        self.inodes
            .get(inode)
            .map(|file| &file.current[..(*mapped).min(file.current.len())])
            .ok_or(StoreError::Missing)
    }

    fn view_at(&self, map: MapId, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        // Past the mapping's own length nothing shows: `len` is how much the caller asks for.
        let (inode, _, mapped) = self.maps.get(&map).ok_or(StoreError::Missing)?;
        let file = &self.inodes.get(inode).ok_or(StoreError::Missing)?.current;
        let bytes = &file[..(*mapped).min(file.len())];
        let from = (offset as usize).min(bytes.len());
        let to = from.saturating_add(len).min(bytes.len());
        Ok(bytes[from..to].to_vec())
    }

    fn unmap(&mut self, map: MapId) {
        self.maps.remove(&map);
    }

    fn allocated(&self, file: &str) -> Result<u64, StoreError> {
        let inode = self.names.get(file).ok_or(StoreError::Missing)?;
        Ok((self.inodes[inode].current.len() as u64).div_ceil(4096) * 4096)
    }

    fn read(&self, file: &str) -> Result<Vec<u8>, StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        self.bytes(file)
            .map(<[u8]>::to_vec)
            .ok_or(StoreError::Missing)
    }

    fn exists(&self, file: &str) -> bool {
        self.names.contains_key(file)
    }

    fn files(&self) -> Vec<String> {
        self.names.keys().cloned().collect()
    }

    fn lock(&mut self, owner: u32) -> Result<(), StoreError> {
        match self.lock {
            Some(held) if held != owner => Err(StoreError::Locked),
            _ => {
                self.point(WriteKind::Lock, "LOCK")?;
                self.lock = Some(owner);
                Ok(())
            }
        }
    }

    fn free_space(&self) -> u64 {
        if self.full && self.fills {
            0
        } else {
            self.free_bytes.unwrap_or(1 << 40)
        }
    }
}
