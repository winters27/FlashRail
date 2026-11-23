//! The fake store (design 11.2): logs every write, flush, rename, delete and lock, and can
//! stop at write point k (every unflushed write lost or torn at a 512-byte boundary, an
//! unflushed rename undone, delete-on-close files gone, then reopen), hold a file as a scanner
//! with or without delete sharing (refusing renames over it and deletes as probed, design
//! 12.2), run out of space, and admit a second process that `LOCK` keeps out.

use std::collections::BTreeMap;

use crate::platform::{Storage, StoreError};

/// What the log records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WriteKind {
    Write,
    Flush,
    Rename,
    Delete,
    Lock,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Logged {
    pub kind: WriteKind,
    pub file: String,
    /// Where in the caller this write is: the toy names its write sites.
    pub site: &'static str,
}

#[derive(Clone, Debug, Default)]
struct File {
    /// What survives a stop.
    durable: Vec<u8>,
    /// What a reader sees now.
    current: Vec<u8>,
    /// Unflushed writes, oldest first: offset and bytes.
    unflushed: Vec<(u64, Vec<u8>)>,
    delete_on_close: bool,
}

/// A scanner holding a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub file: String,
    pub delete_sharing: bool,
}

/// What the switch of a pending rename restores at a stop.
#[derive(Clone, Debug)]
struct Unflushed {
    to: String,
    before: Option<File>,
    from: String,
    moved: File,
}

#[derive(Clone, Debug)]
pub struct FakeStore {
    files: BTreeMap<String, File>,
    pub log: Vec<Logged>,
    pub holders: Vec<Holder>,
    pub full: bool,
    /// Stop at the `nth` (from 0) coming write of this kind.
    pub stop_at: Option<(WriteKind, u32)>,
    pub stopped: bool,
    renames: Vec<Unflushed>,
    lock: Option<u32>,
    /// The site the next logged operation is tagged with.
    pub site: &'static str,
    /// When false, writes are atomic and never torn (the sabotage
    /// `fake_store_tears_holds_and_fills` turns red on); likewise holds and fills.
    pub tears: bool,
    pub holds: bool,
    pub fills: bool,
    rng: u64,
}

impl FakeStore {
    pub fn new(seed: u64) -> Self {
        Self {
            files: BTreeMap::new(),
            log: Vec::new(),
            holders: Vec::new(),
            full: false,
            stop_at: None,
            stopped: false,
            renames: Vec::new(),
            lock: None,
            site: "",
            tears: true,
            holds: true,
            fills: true,
            rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
        }
    }

    fn random(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    /// Logs a write point, and stops there when it is the one asked for.
    fn point(&mut self, kind: WriteKind, file: &str) -> Result<(), StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        self.log.push(Logged {
            kind,
            file: file.to_string(),
            site: self.site,
        });
        if let Some((at, nth)) = self.stop_at {
            if at == kind {
                if nth == 0 {
                    self.stop_at = None;
                    self.stop();
                    return Err(StoreError::Stopped);
                }
                self.stop_at = Some((at, nth - 1));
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

    /// The process stops: unflushed writes are lost or torn at a 512-byte boundary, an
    /// unflushed rename is undone, delete-on-close files go, the lock is free.
    pub fn stop(&mut self) {
        self.stopped = true;
        for unflushed in std::mem::take(&mut self.renames).into_iter().rev() {
            self.files.remove(&unflushed.to);
            if let Some(before) = unflushed.before {
                self.files.insert(unflushed.to.clone(), before);
            }
            self.files.insert(unflushed.from.clone(), unflushed.moved);
        }
        let names: Vec<String> = self.files.keys().cloned().collect();
        for name in names {
            let mut file = self.files.remove(&name).expect("listed");
            if file.delete_on_close {
                continue;
            }
            let mut durable = file.durable.clone();
            for (offset, bytes) in std::mem::take(&mut file.unflushed) {
                // Lost whole, written whole, or torn after some 512-byte sectors.
                let sectors = bytes.len().div_ceil(512) as u64;
                let kept = if self.tears {
                    (self.random() % (sectors + 1)) as usize * 512
                } else {
                    0
                };
                let kept = kept.min(bytes.len());
                if kept > 0 {
                    write_at(&mut durable, offset, &bytes[..kept]);
                }
            }
            file.current = durable.clone();
            file.durable = durable;
            self.files.insert(name, file);
        }
        self.lock = None;
        self.holders.clear();
    }

    /// Opened again after a stop.
    pub fn reopen(&mut self) {
        self.stopped = false;
    }

    /// What a file holds as a reader maps it, for tests.
    pub fn bytes(&self, file: &str) -> Option<&[u8]> {
        self.files.get(file).map(|file| file.current.as_slice())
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
        self.point(WriteKind::Write, file)?;
        self.files.insert(
            file.to_string(),
            File {
                delete_on_close,
                ..File::default()
            },
        );
        Ok(())
    }

    fn write(&mut self, file: &str, offset: u64, bytes: &[u8]) -> Result<(), StoreError> {
        if !self.files.contains_key(file) {
            return Err(StoreError::Missing);
        }
        if self.full && self.fills {
            return Err(StoreError::Full);
        }
        self.point(WriteKind::Write, file)?;
        let entry = self.files.get_mut(file).expect("checked");
        write_at(&mut entry.current, offset, bytes);
        if self.tears {
            entry.unflushed.push((offset, bytes.to_vec()));
        } else {
            write_at(&mut entry.durable, offset, bytes);
        }
        Ok(())
    }

    fn flush(&mut self, file: &str) -> Result<(), StoreError> {
        if !self.files.contains_key(file) {
            return Err(StoreError::Missing);
        }
        self.point(WriteKind::Flush, file)?;
        let entry = self.files.get_mut(file).expect("checked");
        entry.durable = entry.current.clone();
        entry.unflushed.clear();
        self.renames.retain(|unflushed| unflushed.to != file);
        Ok(())
    }

    fn replace(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        if !self.files.contains_key(from) {
            return Err(StoreError::Missing);
        }
        if self.held(to).is_some_and(|holder| !holder.delete_sharing) {
            return Err(StoreError::Sharing);
        }
        self.point(WriteKind::Rename, to)?;
        let moved = self.files.remove(from).expect("checked");
        let before = self.files.remove(to);
        self.renames.push(Unflushed {
            to: to.to_string(),
            before,
            from: from.to_string(),
            moved: moved.clone(),
        });
        self.files.insert(to.to_string(), moved);
        Ok(())
    }

    fn replace_by_move(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        if self.held(to).is_some() {
            return Err(StoreError::Refused);
        }
        self.replace(from, to)
    }

    fn delete(&mut self, file: &str) -> Result<(), StoreError> {
        if !self.files.contains_key(file) {
            return Err(StoreError::Missing);
        }
        if self.held(file).is_some_and(|holder| !holder.delete_sharing) {
            return Err(StoreError::Sharing);
        }
        self.point(WriteKind::Delete, file)?;
        self.files.remove(file);
        self.renames.retain(|unflushed| unflushed.to != file);
        Ok(())
    }

    fn read(&self, file: &str) -> Result<Vec<u8>, StoreError> {
        if self.stopped {
            return Err(StoreError::Stopped);
        }
        self.files
            .get(file)
            .map(|file| file.current.clone())
            .ok_or(StoreError::Missing)
    }

    fn exists(&self, file: &str) -> bool {
        self.files.contains_key(file)
    }

    fn files(&self) -> Vec<String> {
        self.files.keys().cloned().collect()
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
            1 << 40
        }
    }
}
