//! The storage rules (design 6.1, 6.3): the data folder's `LOCK`, each unit's `CURRENT` (the
//! only commit point), its replacement by a handle rename with POSIX semantics, and every delete
//! with its retries.
//!
//! - **`LOCK`** is taken first at every open, before anything is read or written: a second
//!   process gets 33, opens nothing and reports the index busy (6.3, M7).
//! - **`CURRENT`** names a unit's base `n` and list `k`, framed with its CRC. It is written as
//!   `CURRENT.tmp`, flushed, renamed over `CURRENT` by handle (`FileRenameInfoEx` with
//!   `REPLACE_IF_EXISTS | POSIX_SEMANTICS`, which passes a holder that shares delete), and
//!   flushed again so the rename is durable before anything else is written. A refusal (a
//!   holder without delete sharing, 32) keeps the new pair to retry at each following batch; it
//!   is never abandoned (M8).
//! - **Deletes**: at open every file of a unit folder that `CURRENT` does not name goes; a
//!   replaced pair goes once the search side has unmapped it; a refused delete (32) is retried
//!   at each batch and each rebuild start until it goes (6.3).

use std::collections::BTreeSet;

use super::records::{crc32, frame, Reader};
use crate::platform::{Storage, StoreError};

pub const LOCK: &str = "LOCK";

/// A unit's folder.
pub fn unit_folder(unit: u32) -> String {
    format!("{unit}")
}

pub fn current_name(unit: u32) -> String {
    format!("{unit}\\CURRENT")
}

pub fn current_tmp(unit: u32) -> String {
    format!("{unit}\\CURRENT.tmp")
}

pub fn list_name(unit: u32, n: u64, k: u64) -> String {
    format!("{unit}\\changes-{n}-{k}.log")
}

/// The unit a file of the data folder belongs to, from its folder.
pub fn unit_of(file: &str) -> Option<u32> {
    file.split_once('\\')?.0.parse().ok()
}

/// What `CURRENT` names, and when the unit was first seen absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Current {
    pub unit: u32,
    pub base: u64,
    pub list: u64,
    /// Milliseconds since the epoch, 0 while it is present.
    pub absent_since: u64,
}

impl Current {
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(28);
        body.extend(self.unit.to_le_bytes());
        body.extend(self.base.to_le_bytes());
        body.extend(self.list.to_le_bytes());
        body.extend(self.absent_since.to_le_bytes());
        frame(&body)
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut at = Reader { bytes, at: 0 };
        let len = at.u32()? as usize;
        let crc = at.u32()?;
        let body = at.bytes(len)?;
        if crc32(body) != crc {
            return None;
        }
        let mut body = Reader { bytes: body, at: 0 };
        Some(Current {
            unit: body.u32()?,
            base: body.u64()?,
            list: body.u64()?,
            absent_since: body.u64()?,
        })
    }

    /// Every file this pair names in its unit folder.
    pub fn names(&self) -> Vec<String> {
        let mut out = super::build::files_of(self.unit, self.base);
        out.push(list_name(self.unit, self.base, self.list));
        out.push(current_name(self.unit));
        out
    }
}

/// Reads a unit's `CURRENT`: `None` when it is missing or torn.
pub fn read_current(io: &dyn Storage, unit: u32) -> Option<Current> {
    let bytes = io.read(&current_name(unit)).ok()?;
    Current::decode(&bytes).filter(|current| current.unit == unit)
}

/// How `CURRENT` is replaced: by handle, or (the sabotage `handle_rename_passes_a_sharing_holder`
/// turns red on) by `MoveFileExW` alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Replace {
    #[default]
    Handle,
    Move,
}

/// Writes `CURRENT.tmp`, flushes it, renames it over `CURRENT` and flushes that (design 6.1,
/// step 2). `Err(Sharing)` is a holder without delete sharing: the caller keeps its pair and
/// retries at the next batch.
pub fn install(
    io: &mut dyn Storage,
    current: Current,
    replace: Replace,
) -> Result<(), StoreError> {
    let tmp = current_tmp(current.unit);
    let name = current_name(current.unit);
    io.create(&tmp, false)?;
    io.write(&tmp, 0, &current.encode())?;
    io.flush(&tmp)?;
    if !io.exists(&name) {
        // A unit's first `CURRENT`: nothing to replace, and nothing holds it.
        io.replace(&tmp, &name)?;
    } else {
        match replace {
            Replace::Handle => io.replace(&tmp, &name)?,
            Replace::Move => io.replace_by_move(&tmp, &name)?,
        }
    }
    io.flush(&name)
}

/// Files waiting to be deleted: each tried again until it goes.
#[derive(Clone, Debug, Default)]
pub struct Deletes {
    pub waiting: BTreeSet<String>,
}

impl Deletes {
    pub fn add(&mut self, file: String) {
        self.waiting.insert(file);
    }

    /// These files are about to be made: their old ones wait no more.
    pub fn forgive(&mut self, files: &[String]) {
        for file in files {
            self.waiting.remove(file);
        }
    }

    /// Tries every waiting delete. A refusal keeps it; a stop ends the try.
    pub fn retry(&mut self, io: &mut dyn Storage) -> Result<(), StoreError> {
        let waiting: Vec<String> = self.waiting.iter().cloned().collect();
        for file in waiting {
            match io.delete(&file) {
                Ok(()) | Err(StoreError::Missing) => {
                    self.waiting.remove(&file);
                }
                Err(StoreError::Stopped) => return Err(StoreError::Stopped),
                Err(_) => {}
            }
        }
        Ok(())
    }
}

/// Every file of the data folder at open that no `CURRENT` names: `*.tmp`, other bases and
/// lists, a half-written `base-<n+1>\`, scratch a power loss left, anything outside a unit
/// folder but `LOCK` (design 6.1, at open).
pub fn unnamed(io: &dyn Storage, currents: &[Current]) -> Vec<String> {
    let named: BTreeSet<String> = currents.iter().flat_map(Current::names).collect();
    io.files()
        .into_iter()
        .filter(|file| file != LOCK && !named.contains(file))
        .collect()
}
