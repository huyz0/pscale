//! Where partitions and groups of peers start among rows that come sorted.

use crate::batch::{Column, Values};
use crate::ops::hash::eq_at;

/// The starts, of the rows still kept, by the rows' numbers in the whole input. Partitions and
/// groups are numbered through it too.
#[derive(Default)]
pub(super) struct Marks {
    /// The partitions' first rows, of which the first is number `dropped.0`.
    parts: Vec<Part>,
    /// The groups', of which the first is number `dropped.1`.
    groups: Vec<i64>,
    dropped: (i64, i64),
    /// The rows seen.
    pub(super) end: i64,
    /// No more will come.
    pub(super) done: bool,
    /// Of each new row, whether it starts a partition, and a group.
    fresh: [Vec<u8>; 2],
}

/// A partition's start.
#[derive(Clone, Copy)]
struct Part {
    row: i64,
    /// The number of its first group.
    group: i64,
}

/// A partition, a group or a frame: its first row and the one after its last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ops) struct Span {
    pub(in crate::ops) from: i64,
    pub(in crate::ops) to: i64,
}

impl Marks {
    /// Bytes held.
    pub(super) fn bytes(&self) -> usize {
        let fresh: usize = self.fresh.iter().map(Vec::capacity).sum();
        self.parts.capacity() * size_of::<Part>() + self.groups.capacity() * 8 + fresh
    }

    /// Takes in the rows of `columns` from `from` on, of which the one before is kept if there was
    /// one. `partition` and `order` are the columns that tell partitions and peers apart.
    pub(super) fn add(
        &mut self,
        columns: &[Column],
        from: usize,
        to: usize,
        (partition, order): (&[usize], &[usize]),
    ) {
        let n = to - from;
        let [part, group] = &mut self.fresh;
        part.clear();
        part.resize(n, 0);
        for &c in partition {
            differs(&columns[c], from, part);
        }
        if self.end == 0 && n > 0 {
            part[0] = 1;
        }
        group.clear();
        group.extend_from_slice(part);
        for &c in order {
            differs(&columns[c], from, group);
        }
        for (i, (&p, &g)) in part.iter().zip(&*group).enumerate() {
            if g != 0 {
                let row = self.end + i as i64;
                if p != 0 {
                    let group = self.dropped.1 + self.groups.len() as i64;
                    self.parts.push(Part { row, group });
                }
                self.groups.push(row);
            }
        }
        self.end += n as i64;
    }

    /// Partition `p`, as far as it was seen.
    pub(super) fn part(&self, p: i64) -> Span {
        let i = (p - self.dropped.0) as usize;
        Span {
            from: self.parts[i].row,
            to: self.parts.get(i + 1).map_or(self.end, |p| p.row),
        }
    }

    /// The groups of partition `p`: the first, and the one after the last.
    pub(super) fn groups_of(&self, p: i64) -> Span {
        let i = (p - self.dropped.0) as usize;
        let all = self.dropped.1 + self.groups.len() as i64;
        Span {
            from: self.parts[i].group,
            to: self.parts.get(i + 1).map_or(all, |p| p.group),
        }
    }

    /// Group `g`, as far as it was seen.
    pub(super) fn group(&self, g: i64) -> Span {
        let i = (g - self.dropped.1) as usize;
        Span {
            from: self.groups[i],
            to: self.groups.get(i + 1).copied().unwrap_or(self.end),
        }
    }

    /// The first row that may have peers or, if `whole`, rows of its partition still to come.
    pub(super) fn open(&self, whole: bool) -> i64 {
        if self.done {
            return self.end;
        }
        match whole {
            true => self.parts.last().map_or(0, |p| p.row),
            false => self.groups.last().copied().unwrap_or(0),
        }
    }

    /// Forgets the partitions before `part` and the groups before `group`.
    pub(super) fn forget(&mut self, part: i64, group: i64) {
        let group = group.max(self.dropped.1);
        self.parts.drain(..(part - self.dropped.0) as usize);
        self.groups.drain(..(group - self.dropped.1) as usize);
        self.dropped = (part, group);
    }
}

/// Sets `out[i]` where row `from + i` of `c` is not equal to the row before it, as grouping has it.
/// Row 0 has none before it.
fn differs(c: &Column, from: usize, out: &mut [u8]) {
    let (from, out) = match (from, out) {
        (0, [_, rest @ ..]) => (1, rest),
        (from, out) => (from, out),
    };
    if out.is_empty() {
        return;
    }
    let rows = from - 1..from + out.len();
    macro_rules! each {
        ($v:expr) => {
            for (o, w) in out.iter_mut().zip($v[rows].windows(2)) {
                *o |= u8::from(w[0] != w[1]);
            }
        };
    }
    match &c.values {
        Values::I16(v) if c.validity.is_none() => each!(v),
        Values::I32(v) if c.validity.is_none() => each!(v),
        Values::I64(v) if c.validity.is_none() => each!(v),
        _ => {
            for (i, o) in out.iter_mut().enumerate() {
                *o |= u8::from(!eq_at(c, from + i, c, from + i - 1));
            }
        }
    }
}
