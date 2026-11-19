//! The supervisor's forward queue: bounded at 64, each entry kept
//! until the app acknowledges it, written once per app, replayed at most once more after a crash.

use std::collections::VecDeque;

use crate::frames::Origin;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub origin: Origin,
    pub payload: String,
    /// Already handed to a second app after a respawn or relaunch.
    pub replayed: bool,
    /// The generation it was last written to; 0 for none.
    pub written_to: u32,
}

#[derive(Debug)]
pub struct Queue {
    entries: VecDeque<Entry>,
    next_id: u64,
    cap: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Push {
    Queued(u64),
    /// The newest is dropped and logged; the window still answers 1.
    Full,
}

impl Queue {
    pub fn new(cap: usize) -> Queue {
        Queue {
            entries: VecDeque::new(),
            next_id: 1,
            cap,
        }
    }

    pub fn push(&mut self, origin: Origin, payload: String) -> Push {
        if self.entries.len() >= self.cap {
            return Push::Full;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push_back(Entry {
            id,
            origin,
            payload,
            replayed: false,
            written_to: 0,
        });
        Push::Queued(id)
    }

    /// The app handled `id`. False when no such entry is waiting.
    pub fn ack(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        before != self.entries.len()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether any entry waiting hands the foreground on to the app.
    pub fn hands_the_foreground(&self) -> bool {
        self.entries
            .iter()
            .any(|e| crate::claim::hands_the_foreground(&e.payload))
    }

    /// The oldest entry not yet written to generation `gen`, marked as written to it.
    pub fn take_unwritten(&mut self, gen: u32) -> Option<Entry> {
        let e = self.entries.iter_mut().find(|e| e.written_to != gen)?;
        e.written_to = gen;
        Some(e.clone())
    }

    /// A write of `id` failed: it goes to the next app.
    pub fn unwrite(&mut self, id: u64) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.written_to = 0;
        }
    }

    /// Before a respawn or a relaunch: every entry already replayed once is dropped (returned, for
    /// the log); the rest are marked replayed, so nothing is replayed more than once.
    pub fn prepare_replay(&mut self) -> Vec<Entry> {
        let (dropped, kept): (Vec<Entry>, Vec<Entry>) =
            self.entries.drain(..).partition(|e| e.replayed);
        self.entries = kept
            .into_iter()
            .map(|mut e| {
                // Only an entry some app was given counts as delivered once; one queued while no
                // app ran (the job wait) is still on its first delivery.
                e.replayed = e.written_to != 0;
                e
            })
            .collect();
        dropped
    }

    /// Every entry, removed: on `ending`, an external kill or a stop they are dropped and logged.
    pub fn drain_all(&mut self) -> Vec<Entry> {
        self.entries.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sixty_fifth_forward_is_dropped() {
        let mut q = Queue::new(64);
        for i in 0..64 {
            assert_eq!(q.push(Origin::Peer, format!("{i}")), Push::Queued(i + 1));
        }
        assert_eq!(q.push(Origin::Peer, "65".into()), Push::Full);
        assert_eq!(q.len(), 64);
        assert!(q.ack(1));
        assert!(!q.ack(1));
        assert_eq!(q.push(Origin::Peer, "again".into()), Push::Queued(65));
    }

    #[test]
    fn each_entry_is_written_once_per_generation() {
        let mut q = Queue::new(8);
        q.push(Origin::Start, "a".into());
        q.push(Origin::Peer, "b".into());
        assert_eq!(q.take_unwritten(1).unwrap().payload, "a");
        assert_eq!(q.take_unwritten(1).unwrap().payload, "b");
        assert!(q.take_unwritten(1).is_none());
        q.unwrite(2);
        assert_eq!(q.take_unwritten(1).unwrap().id, 2);
        assert_eq!(
            q.take_unwritten(2).unwrap().id,
            1,
            "the next app gets everything again"
        );
    }

    #[test]
    fn a_forward_is_replayed_at_most_once() {
        let mut q = Queue::new(8);
        q.push(Origin::Peer, "poison".into());
        assert!(q.take_unwritten(1).is_some());
        assert!(q.prepare_replay().is_empty());
        assert_eq!(q.len(), 1);
        let dropped = q.prepare_replay();
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].payload, "poison");
        assert!(q.is_empty());
    }

    #[test]
    fn drain_all_empties() {
        let mut q = Queue::new(8);
        q.push(Origin::Peer, "a".into());
        assert_eq!(q.drain_all().len(), 1);
        assert!(q.is_empty());
    }
}
