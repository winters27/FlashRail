//! The folders whose listing was busy or failed, by unit.
//!
//! - Each is tried again at most three times on wakes that happen anyway, then once a summon
//!   (design 5.1): not before 1 s, 4 s and 16 s after its failures, where the design asks for 1 s
//!   each. A new record on it starts the three again.
//! - One a crawl or a deep re-list met owes its subtree (`deep`), until it resolves; that and its
//!   key are what a `COMMIT` keeps of it.
//! - A refused folder is not tried: it is listed at each start and when a record names it.
//! - More than `limit` of them make the set overflow, told once until it is empty again: the
//!   caller crawls the unit now.

use std::collections::{BTreeMap, BTreeSet};

pub const BACKOFF_MS: [u64; 3] = [1_000, 4_000, 16_000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingEntry {
    pub deep: bool,
    pub attempts: u8,
    /// When it is due, `None` for at the next summon.
    pub next_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct PendingSet {
    entries: BTreeMap<u64, PendingEntry>,
    refused: BTreeSet<u64>,
    limit: usize,
    overflowed: bool,
    /// Whether what a `COMMIT` keeps of it changed since [`PendingSet::committed`].
    dirty: bool,
}

impl PendingSet {
    pub fn new(limit: usize) -> Self {
        PendingSet {
            entries: BTreeMap::new(),
            refused: BTreeSet::new(),
            limit,
            overflowed: false,
            dirty: false,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: u64) -> Option<PendingEntry> {
        self.entries.get(&key).copied()
    }

    pub fn refused(&self) -> Vec<u64> {
        self.refused.iter().copied().collect()
    }

    pub fn has_deep(&self) -> bool {
        self.entries.values().any(|entry| entry.deep)
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// A `COMMIT` that holds it is durable.
    pub fn committed(&mut self) {
        self.dirty = false;
    }

    /// Its listing was busy or failed. `true` when this makes the set overflow.
    pub fn mark_busy(&mut self, key: u64, deep: bool, now_ms: u64) -> bool {
        let before = self.entries.get(&key).map(|entry| entry.deep);
        let entry = self.entries.entry(key).or_insert(PendingEntry {
            deep,
            attempts: 0,
            next_ms: None,
        });
        entry.deep |= deep;
        entry.next_ms = BACKOFF_MS
            .get(usize::from(entry.attempts))
            .map(|delay| now_ms.saturating_add(*delay));
        entry.attempts = entry.attempts.saturating_add(1);
        if before != Some(entry.deep) {
            self.dirty = true;
        }
        self.refused.remove(&key);
        let overflows = self.entries.len() > self.limit && !self.overflowed;
        self.overflowed |= overflows;
        overflows
    }

    /// A new record names it: it is due now, its three tries before it again.
    pub fn changed(&mut self, key: u64, deep: bool, now_ms: u64) {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.attempts = 0;
            entry.next_ms = Some(now_ms);
            if deep && !entry.deep {
                entry.deep = true;
                self.dirty = true;
            }
        }
    }

    /// Its listing was refused.
    pub fn mark_refused(&mut self, key: u64) {
        self.drop_key(key);
        self.refused.insert(key);
    }

    /// It listed, or it is gone.
    pub fn resolve(&mut self, key: u64) {
        self.drop_key(key);
        self.refused.remove(&key);
    }

    /// Drops the keys `keep` does not: a publish neither knows nor reaches them.
    pub fn prune(&mut self, keep: impl Fn(u64) -> bool) {
        let gone: Vec<u64> = self
            .entries
            .keys()
            .copied()
            .filter(|key| !keep(*key))
            .collect();
        for key in gone {
            self.drop_key(key);
        }
        self.refused.retain(|key| keep(*key));
    }

    fn drop_key(&mut self, key: u64) {
        if self.entries.remove(&key).is_some() {
            self.dirty = true;
        }
        if self.entries.is_empty() {
            self.overflowed = false;
        }
    }

    /// A summon: every one is due, those past their three tries too.
    pub fn summoned(&mut self, now_ms: u64) {
        for entry in self.entries.values_mut() {
            entry.next_ms = Some(now_ms);
        }
    }

    /// Those due at `now_ms`, each with whether its subtree is owed.
    pub fn due(&self, now_ms: u64) -> Vec<(u64, bool)> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.next_ms.is_some_and(|at| at <= now_ms))
            .map(|(key, entry)| (*key, entry.deep))
            .collect()
    }

    /// When the next is due, if any is before a summon.
    pub fn next_ms(&self) -> Option<u64> {
        self.entries
            .values()
            .filter_map(|entry| entry.next_ms)
            .min()
    }

    /// What a `COMMIT` keeps of it.
    pub fn encode_keys(&self) -> Vec<(u64, bool)> {
        self.entries
            .iter()
            .map(|(key, entry)| (*key, entry.deep))
            .collect()
    }

    /// What a `COMMIT` kept, due now.
    pub fn restore_keys(&mut self, keys: &[(u64, bool)], now_ms: u64) {
        for (key, deep) in keys {
            let entry = PendingEntry {
                deep: *deep,
                attempts: 0,
                next_ms: Some(now_ms),
            };
            self.entries.insert(*key, entry);
        }
    }
}
