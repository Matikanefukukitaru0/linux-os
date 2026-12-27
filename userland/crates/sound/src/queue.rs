//! Sound a program has sent and nobody has heard yet. Programs are asked for
//! more as it is played, so that a full buffer stays full. The accounting is
//! PulseAudio's, down to the odd corners, because programs rely on it.

use candor_core::pulse::Spec;
use std::collections::VecDeque;

/// How a program wants to be served. In bytes, as it says it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Attr {
    /// More than this is refused.
    pub most: u32,
    /// As much as this should always be waiting.
    pub target: u32,
    /// Do not begin before this much is there.
    pub first: u32,
    /// Do not bother asking for less.
    pub least: u32,
}

const LIMIT: u32 = 4 << 20;

impl Attr {
    /// Fill in what the program left open and correct what cannot work.
    pub fn settle(self, s: &Spec) -> Attr {
        let f = s.frame() as u32;
        let whole = |v: u32| (v / f * f).max(f);
        let most = whole(if self.most == u32::MAX { LIMIT } else { self.most.min(LIMIT) });
        let target = if self.target == u32::MAX { s.bytes_for(2000.0) as u32 } else { self.target };
        let mut target = whole(target.min(most));
        let least = if self.least == u32::MAX { (s.bytes_for(20.0) as u32).min(target / 4) } else { self.least.min(target) };
        let least = whole(least);
        if target < least + f {
            target = (least + f).min(most.max(least + f));
        }
        let top = target + f - least;
        let first = if self.first > top { top } else { self.first / f * f };
        Attr { most: most.max(target), target, first, least }
    }
}

pub struct Queue {
    /// What lies between `read` and the furthest point written to.
    data: VecDeque<u8>,
    pub read: i64,
    pub write: i64,
    silence: u8,
    pub attr: Attr,
    /// Still collecting, not playing.
    waiting: bool,
    missing: i64,
    requested: i64,
}

impl Queue {
    pub fn new(spec: &Spec, attr: Attr) -> Queue {
        Queue { data: VecDeque::new(), read: 0, write: 0, silence: spec.format.silence(), attr, waiting: true, missing: attr.target as i64, requested: 0 }
    }

    pub fn len(&self) -> usize {
        (self.write - self.read).max(0) as usize
    }

    pub fn change(&mut self, attr: Attr) {
        self.missing += attr.target as i64 - self.attr.target as i64;
        self.attr = attr;
    }

    /// False if it does not fit.
    pub fn push(&mut self, mut b: &[u8]) -> bool {
        let (before, end) = (self.write, self.write + b.len() as i64);
        if end - self.read > self.attr.most as i64 {
            return false;
        }
        // too late for the part that has been played already
        let late = (self.read - self.write).clamp(0, b.len() as i64);
        b = &b[late as usize..];
        self.write += late;
        if !b.is_empty() {
            let at = (self.write - self.read) as usize;
            if at > self.data.len() {
                self.data.resize(at, self.silence);
            }
            let over = b.len().min(self.data.len() - at);
            for (d, s) in self.data.range_mut(at..at + over).zip(b) {
                *d = *s;
            }
            self.data.extend(&b[over..]);
        }
        self.write = end;
        self.requested -= end - before;
        true
    }

    /// Where the next bytes go. The numbers of the ways are PulseAudio's.
    pub fn seek(&mut self, offset: i64, way: u8) {
        let before = self.write;
        let to = match way {
            0 => self.write.checked_add(offset),
            1 => Some(offset),
            2 => self.read.checked_add(offset),
            _ => (self.read + self.data.len() as i64).checked_add(offset),
        };
        let Some(to) = to.filter(|t| t.saturating_sub(self.read).unsigned_abs() <= self.attr.most as u64) else { return };
        self.write = to;
        if way == 0 {
            self.requested -= to - before;
        } else {
            self.missing -= to - before;
        }
    }

    /// Bytes that can be played now.
    pub fn ready(&mut self) -> usize {
        if self.waiting {
            if self.len() < self.attr.first as usize {
                return 0;
            }
            self.waiting = false;
        } else if self.attr.first > 0 && self.read >= self.write {
            self.waiting = true;
            return 0;
        }
        self.len().min(self.data.len())
    }

    pub fn pop(&mut self, n: usize) -> impl Iterator<Item = u8> + '_ {
        let n = n.min(self.data.len());
        self.read += n as i64;
        self.missing += n as i64;
        self.data.drain(..n)
    }

    /// How many bytes to ask for, if it is time to.
    pub fn ask(&mut self) -> Option<u32> {
        if self.missing <= 0 || (self.missing < self.attr.least as i64 && !self.waiting) {
            return None;
        }
        let n = std::mem::take(&mut self.missing);
        self.requested += n;
        Some(n.min(u32::MAX as i64) as u32)
    }

    /// Forget what has not been played.
    pub fn flush(&mut self) {
        self.missing += self.write - self.read;
        self.write = self.read;
        self.data = VecDeque::new();
        self.collect();
    }

    /// Begin only when enough is there again.
    pub fn collect(&mut self) {
        self.waiting = self.attr.first > 0;
    }

    /// Begin now, with whatever is there.
    pub fn begin(&mut self) {
        self.waiting = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use candor_core::pulse::{End, Format};

    const CD: Spec = Spec { format: Format::S16(End::Little), channels: 2, rate: 44_100 };
    const ANY: Attr = Attr { most: u32::MAX, target: u32::MAX, first: u32::MAX, least: u32::MAX };

    #[test]
    fn wishes_are_made_workable() {
        let a = ANY.settle(&CD);
        assert_eq!((a.most, a.target, a.least), (LIMIT, 352_800, 3528));
        assert_eq!(a.first, 352_800 + 4 - 3528);
        // nonsense from all sides must still leave something that plays
        for v in [0, 1, 3, 4, 7, 100, 5000, LIMIT, u32::MAX - 1] {
            for w in [0, 5, 4096, u32::MAX] {
                for a in [Attr { most: v, ..ANY }, Attr { target: v, least: w, ..ANY }, Attr { most: w, target: v, least: v, first: w }] {
                    let s = a.settle(&CD);
                    assert!(s.target <= s.most && s.least < s.target && s.first <= s.target, "{a:?} {s:?}");
                    assert!([s.target, s.least, s.first].iter().all(|v| v % 4 == 0), "{a:?} {s:?}");
                    assert_eq!(s.settle(&CD), s);
                }
            }
        }
    }

    #[test]
    fn a_full_buffer_stays_full() {
        let a = Attr { most: 1000, target: 400, first: 300, least: 100 };
        let mut q = Queue::new(&CD, a);
        assert_eq!(q.ask(), Some(400));
        assert!(q.push(&[1; 200]));
        assert_eq!(q.ready(), 0, "not enough to begin");
        assert!(q.push(&[2; 200]));
        assert_eq!(q.ready(), 400);
        assert_eq!(q.pop(60).count(), 60);
        assert_eq!(q.ask(), None, "too little to ask for");
        assert_eq!(q.pop(60).count(), 60);
        assert_eq!(q.ask(), Some(120));
        assert_eq!(q.ask(), None);
        // running dry: collect again before going on
        assert_eq!(q.pop(1000).count(), 280);
        assert_eq!(q.ready(), 0);
        assert!(q.push(&[3; 200]));
        assert_eq!(q.ready(), 0);
        q.begin();
        assert_eq!(q.ready(), 200);
        assert!(!q.push(&[0; 900]), "more than was agreed");
    }

    #[test]
    fn writing_elsewhere() {
        let a = Attr { most: 1000, target: 400, first: 0, least: 4 };
        let mut q = Queue::new(&CD, a);
        q.push(&[1, 2, 3, 4, 5, 6, 7, 8]);
        q.seek(2, 1);
        q.push(&[9, 9]);
        assert_eq!((q.len(), q.write), (4, 4));
        q.seek(4, 0);
        assert_eq!(q.ready(), 8);
        assert_eq!(q.pop(4).collect::<Vec<_>>(), [1, 2, 9, 9]);
        // half of this comes too late
        q.seek(2, 1);
        q.push(&[7, 7, 7, 7]);
        assert_eq!(q.pop(4).collect::<Vec<_>>(), [7, 7, 7, 8]);
        // a gap is silence
        q.seek(3, 2);
        q.push(&[5]);
        assert_eq!(q.pop(4).collect::<Vec<_>>(), [0, 0, 0, 5]);
        // far away is ignored
        let w = q.write;
        q.seek(i64::MAX, 0);
        q.seek(i64::MIN, 1);
        assert_eq!(q.write, w);
        q.flush();
        assert_eq!(q.len(), 0);
    }
}
