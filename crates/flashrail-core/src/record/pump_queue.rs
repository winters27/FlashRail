//! Bounded non-blocking PCM byte queue for `--audio-pump` named-pipe writers.
//! Overflow converts the oldest uncommitted real chunk into a zero run of identical byte length
//! so frame timing remains strictly unbroken without unbounded RAM growth.

use std::collections::VecDeque;

const ZEROS_LEN: usize = 65_536;

fn zeros() -> &'static [u8] {
    &[0u8; ZEROS_LEN]
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Real(Vec<u8>),
    Zeros(u64),
}

impl Item {
    fn len(&self) -> u64 {
        match self {
            Item::Real(bytes) => bytes.len() as u64,
            Item::Zeros(n) => *n,
        }
    }
}

pub(crate) enum Head<'a> {
    Real(&'a [u8]),
    Zeros(usize),
}

impl Head<'_> {
    pub(crate) fn bytes(&self) -> &[u8] {
        match self {
            Head::Real(b) => b,
            Head::Zeros(n) => &zeros()[..*n],
        }
    }
}

pub(crate) struct Queue {
    cap: usize,
    real: usize,
    items: VecDeque<Item>,
    head_off: u64,
    in_flight: bool,
}

impl Queue {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap,
            real: 0,
            items: VecDeque::new(),
            head_off: 0,
            in_flight: false,
        }
    }

    pub(crate) fn push_zeros(&mut self, n: u64) {
        if n == 0 {
            return;
        }
        if let Some(Item::Zeros(last)) = self.items.back_mut() {
            *last += n;
        } else {
            self.items.push_back(Item::Zeros(n));
        }
    }

    pub(crate) fn push_real(&mut self, bytes: Vec<u8>) -> u64 {
        if bytes.is_empty() {
            return 0;
        }
        self.real += bytes.len();
        self.items.push_back(Item::Real(bytes));
        self.trim_overflow()
    }

    fn trim_overflow(&mut self) -> u64 {
        let mut zeroed = 0u64;
        while self.real > self.cap {
            let start_idx = usize::from(self.in_flight || self.head_off > 0);
            let mut found = None;
            for idx in start_idx..self.items.len() {
                if matches!(self.items.get(idx), Some(Item::Real(_))) {
                    found = Some(idx);
                    break;
                }
            }
            let Some(i) = found else {
                break;
            };
            let len = match &self.items[i] {
                Item::Real(b) => b.len(),
                Item::Zeros(_) => unreachable!(),
            };
            self.real -= len;
            zeroed += len as u64;
            self.items[i] = Item::Zeros(len as u64);

            if let Some(Item::Zeros(next)) = self.items.get(i + 1) {
                let next = *next;
                self.items.remove(i + 1);
                if let Item::Zeros(run) = &mut self.items[i] {
                    *run += next;
                }
            }
            if i > 0 {
                if let (Item::Zeros(here), Some(Item::Zeros(_))) =
                    (&self.items[i], self.items.get(i - 1))
                {
                    let here = *here;
                    self.items.remove(i);
                    if let Item::Zeros(run) = &mut self.items[i - 1] {
                        *run += here;
                    }
                }
            }
        }
        zeroed
    }

    pub(crate) fn head(&self, max: usize) -> Option<Head<'_>> {
        let off = self.head_off as usize;
        match self.items.front()? {
            Item::Real(bytes) => Some(Head::Real(&bytes[off..bytes.len().min(off + max)])),
            Item::Zeros(n) => Some(Head::Zeros(
                ((*n - self.head_off) as usize).min(max).min(zeros().len()),
            )),
        }
    }

    pub(crate) fn set_in_flight(&mut self, on: bool) {
        self.in_flight = on;
    }

    pub(crate) fn consume(&mut self, n: u64) {
        let Some(head) = self.items.front() else {
            return;
        };
        self.head_off += n;
        if self.head_off >= head.len() {
            if let Some(Item::Real(bytes)) = self.items.pop_front() {
                self.real -= bytes.len();
            }
            self.head_off = 0;
        }
    }

    pub(crate) fn drained(&self) -> bool {
        self.items.is_empty() && !self.in_flight
    }

    #[cfg(test)]
    pub(crate) fn queued(&self) -> u64 {
        self.items.iter().map(Item::len).sum::<u64>() - self.head_off
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[cfg(test)]
    fn real_bytes(&self) -> usize {
        self.real
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(tag: u8, frames: usize) -> Vec<u8> {
        vec![tag; frames * 8]
    }

    #[test]
    fn overflow_turns_the_oldest_chunk_into_zeros_of_the_same_length() {
        let mut q = Queue::new(3 * 80);
        for tag in 1..=3 {
            assert_eq!(q.push_real(chunk(tag, 10)), 0);
        }
        assert_eq!(q.push_real(chunk(4, 10)), 80);
        assert_eq!(q.items[0], Item::Zeros(80));
        assert_eq!(q.queued(), 320);
        assert_eq!(q.real_bytes(), 240);
        q.push_real(chunk(5, 10));
        assert_eq!(q.items[0], Item::Zeros(160));
        assert_eq!(q.items.len(), 4);
        assert_eq!(q.queued(), 400);
    }

    #[test]
    fn a_chunk_being_written_is_never_converted() {
        let mut q = Queue::new(2 * 80);
        q.push_real(chunk(1, 10));
        q.push_real(chunk(2, 10));
        q.set_in_flight(true);
        assert_eq!(q.push_real(chunk(3, 10)), 80);
        assert!(matches!(q.items[0], Item::Real(ref b) if b[0] == 1));
        assert_eq!(q.items[1], Item::Zeros(80));
        q.set_in_flight(false);
        q.consume(40);
        assert_eq!(q.push_real(chunk(4, 10)), 80);
        assert!(matches!(q.items[0], Item::Real(_)));
        assert_eq!(q.queued(), 40 + 80 + 80 + 80);
    }

    #[test]
    fn zeros_are_written_from_the_one_zero_buffer() {
        let mut q = Queue::new(1 << 20);
        q.push_zeros(200_000);
        q.push_zeros(8);
        assert_eq!(q.items.len(), 1);
        let mut out = 0u64;
        while let Some(head) = q.head(1 << 20) {
            let n = head.bytes().len() as u64;
            assert!(n <= zeros().len() as u64 && head.bytes().iter().all(|&b| b == 0));
            q.consume(n);
            out += n;
        }
        assert_eq!(out, 200_008);
        assert!(q.is_empty());
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % below
        }
    }

    #[test]
    fn random_short_writes_under_overflow_keep_every_chunk_whole_and_in_order() {
        let mut rng = Lcg(0x5eed);
        for _run in 0..2000 {
            let mut q = Queue::new(8 * 16);
            let mut lens = Vec::new();
            let mut out = Vec::new();
            let mut tag = 0u8;
            for _ in 0..40 {
                if rng.next(3) > 0 {
                    tag = tag.wrapping_add(1).max(1);
                    let frames = 1 + rng.next(6) as usize;
                    lens.push((tag, frames * 8));
                    q.push_real(chunk(tag, frames));
                }
                if rng.next(2) == 0 {
                    if let Some(head) = q.head(1 + rng.next(29) as usize) {
                        let bytes = head.bytes().to_vec();
                        out.extend_from_slice(&bytes);
                        q.consume(bytes.len() as u64);
                    }
                }
            }
            while let Some(head) = q.head(1 + rng.next(29) as usize) {
                let bytes = head.bytes().to_vec();
                out.extend_from_slice(&bytes);
                q.consume(bytes.len() as u64);
            }
            let mut at = 0;
            for (tag, len) in lens {
                let piece = &out[at..at + len];
                assert!(
                    piece.iter().all(|&b| b == tag) || piece.iter().all(|&b| b == 0),
                    "chunk {tag} broken"
                );
                at += len;
            }
            assert_eq!(at, out.len());
            assert_eq!(out.len() % 8, 0);
        }
    }
}
