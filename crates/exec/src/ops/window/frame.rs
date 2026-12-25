//! The frame of each row: the rows of its partition that its functions read.

use super::marks::{Marks, Span};
use super::range::{Ask, in_range};
use crate::batch::Column;
use crate::error::{ExecError, Result, SqlState};
use crate::expr::{Bound, Exclude, Frame, FrameMode};
use crate::plan::SortKey;
use crate::scalar::eval::{Env, eval_row};
use crate::types::Datum;

/// What must have been seen before a row's functions can be computed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Ahead {
    /// So many rows after it, if its partition has them.
    pub(super) rows: i64,
    /// All its peers.
    pub(super) peers: bool,
    /// Its whole partition.
    pub(super) part: bool,
}

impl Ahead {
    /// What either needs.
    pub(super) fn and(self, other: Ahead) -> Ahead {
        Ahead {
            rows: self.rows.max(other.rows),
            peers: self.peers || other.peers,
            part: self.part || other.part,
        }
    }

    /// The first row that lacks some.
    pub(super) fn ready(self, marks: &Marks) -> i64 {
        let ended = marks.open(true);
        if self.part || marks.done {
            return ended;
        }
        let rows = marks.end.saturating_sub(self.rows).max(ended);
        match self.peers {
            true => rows.min(marks.open(false)),
            false => rows,
        }
    }
}

/// The rows a frame leaves out, all but one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ops) struct Hole {
    pub(in crate::ops) rows: Span,
    /// The one in it that the frame has; -1 for none.
    pub(in crate::ops) but: i64,
}

/// The rows given at once, what they are among, and their frames.
#[derive(Default)]
pub(super) struct Chunk {
    pub(super) from: i64,
    /// Each row's partition and group.
    pub(super) places: Vec<(i64, i64)>,
    pub(super) frames: Vec<Span>,
    /// Each frame's hole, if they have any.
    pub(super) holes: Vec<Hole>,
    /// Each row's frame, unless each has its own.
    pub(super) of: Vec<u32>,
}

impl Chunk {
    /// The frame of the chunk's row `i`.
    pub(super) fn frame(&self, i: usize) -> usize {
        self.of.get(i).map_or(i, |&f| f as usize)
    }

    /// Bytes held.
    pub(super) fn bytes(&self) -> usize {
        self.places.capacity() * 16
            + self.frames.capacity() * size_of::<Span>()
            + self.holes.capacity() * size_of::<Hole>()
            + self.of.capacity() * 4
    }

    /// Finds the places of rows `from..to`, of which the first is not before `place`.
    pub(super) fn place(&mut self, marks: &Marks, mut place: (i64, i64), from: i64, to: i64) {
        self.from = from;
        self.places.clear();
        let mut at = from;
        while at < to {
            while marks.part(place.0).to <= at {
                place.0 += 1;
                place.1 = marks.groups_of(place.0).from;
            }
            let mut end = marks.group(place.1).to;
            while end <= at {
                place.1 += 1;
                end = marks.group(place.1).to;
            }
            let end = end.min(to);
            let n = self.places.len() + (end - at) as usize;
            self.places.resize(n, place);
            at = end;
        }
    }
}

/// Finds frames.
pub(super) struct Framer {
    frame: Frame,
    /// The one key's column and order, if there is just one.
    key: Option<(usize, SortKey)>,
    /// The distances, once computed.
    offsets: [Option<Datum>; 2],
    /// Where the last frame by distance of values started and ended, in this partition.
    at: Span,
    part: i64,
}

impl Framer {
    pub(super) fn new(frame: &Frame, order: &[usize], keys: &[SortKey]) -> Framer {
        Framer {
            frame: frame.clone(),
            key: match (order, keys) {
                ([c], [k]) => Some((*c, k.clone())),
                _ => None,
            },
            offsets: [None, None],
            at: Span::default(),
            part: -1,
        }
    }

    /// Computes the distances, which must be before any row is read.
    pub(super) fn open(&mut self, env: &Env<'_>) -> Result<()> {
        (self.at, self.part) = (Span::default(), -1);
        let ends = [(&self.frame.start, "starting"), (&self.frame.end, "ending")];
        for (to, (bound, name)) in self.offsets.iter_mut().zip(ends) {
            let Some(e) = bound.offset() else {
                continue;
            };
            let offset = eval_row(e, &[], env)?;
            if offset.is_null() {
                let state = SqlState::NullValueNotAllowed;
                let text = format!("frame {name} offset must not be null");
                return Err(ExecError::new(state, text));
            }
            if self.frame.mode != FrameMode::Range && !matches!(offset, Datum::Int8(0..)) {
                let state = SqlState::InvalidPrecedingOrFollowingSize;
                let text = format!("frame {name} offset must not be negative");
                return Err(ExecError::new(state, text));
            }
            *to = Some(offset);
        }
        Ok(())
    }

    /// The distance of an end that counts rows or groups.
    fn count(&self, end: usize) -> i64 {
        match self.offsets[end] {
            Some(Datum::Int8(n)) => n,
            _ => 0,
        }
    }

    /// What it needs to have seen.
    pub(super) fn ahead(&self) -> Ahead {
        let rows = self.frame.mode == FrameMode::Rows;
        let mut need = Ahead {
            peers: matches!(self.frame.exclude, Exclude::Group | Exclude::Ties),
            ..Ahead::default()
        };
        for (i, bound) in [&self.frame.start, &self.frame.end].into_iter().enumerate() {
            match bound {
                Bound::First => {}
                Bound::Last => need.part = true,
                Bound::Following(_) if rows => need.rows = need.rows.max(self.count(i)),
                Bound::Following(_) => need.part = true,
                Bound::Current | Bound::Preceding(_) => need.peers |= !rows,
            }
        }
        need
    }

    /// Whether frames start where their partition does.
    pub(super) fn grows(&self) -> bool {
        self.frame.start == Bound::First && self.frame.exclude == Exclude::Nothing
    }

    /// The first row that a frame after `last` may read: of all its rows, or if they are not read
    /// again, of those that it has more.
    pub(super) fn low(&self, last: Span, again: bool) -> i64 {
        let of = |end: usize, at: i64| match (&self.offsets[end], self.frame.mode) {
            (Some(_), FrameMode::Range) => at,
            _ => i64::MAX,
        };
        let pointers = of(0, self.at.from).min(of(1, self.at.to));
        match again {
            true => pointers.min(last.from),
            false => pointers.min(last.to),
        }
    }

    /// The first group that is needed after one at `place`.
    pub(super) fn low_group(&self, place: (i64, i64)) -> i64 {
        match self.frame.mode {
            FrameMode::Groups => place.1.saturating_sub(self.count(0).max(self.count(1))),
            _ => place.1,
        }
    }

    /// Finds the frames of the rows of `chunk`. On an error it has those of the rows before.
    pub(super) fn find(
        &mut self,
        chunk: &mut Chunk,
        marks: &Marks,
        (columns, base): (&[Column], i64),
        env: &Env<'_>,
    ) -> Result<()> {
        chunk.frames.clear();
        chunk.holes.clear();
        chunk.of.clear();
        let hollow = self.frame.exclude != Exclude::Nothing;
        let whole = (&self.frame.start, &self.frame.end) == (&Bound::First, &Bound::Last);
        let own = hollow || (self.frame.mode == FrameMode::Rows && !whole);
        let mut last = None;
        let mut part = Span::default();
        for (i, &place) in chunk.places.iter().enumerate() {
            let row = chunk.from + i as i64;
            // Peers have one frame, unless rows are counted.
            if !own && last == Some(place) {
                chunk.of.push(chunk.frames.len() as u32 - 1);
                continue;
            }
            if last.is_none_or(|l| l.0 != place.0) {
                part = marks.part(place.0);
            }
            let mut span = match self.frame.mode {
                FrameMode::Rows => self.by_rows(row, part),
                FrameMode::Groups => self.by_groups(place, part, marks),
                FrameMode::Range => self.by_range(row, place, part, marks, (columns, base), env)?,
            };
            span.to = span.to.max(span.from);
            last = Some(place);
            if !own {
                if chunk.frames.last() != Some(&span) {
                    chunk.frames.push(span);
                }
                chunk.of.push(chunk.frames.len() as u32 - 1);
                continue;
            }
            chunk.frames.push(span);
            if hollow {
                chunk.holes.push(match self.frame.exclude {
                    Exclude::Group => hole(marks.group(place.1), -1),
                    Exclude::Ties => hole(marks.group(place.1), row),
                    _ => hole(
                        Span {
                            from: row,
                            to: row + 1,
                        },
                        -1,
                    ),
                });
            }
        }
        Ok(())
    }

    #[inline]
    fn by_rows(&self, row: i64, part: Span) -> Span {
        let start = match self.frame.start {
            Bound::First => part.from,
            Bound::Preceding(_) => row.saturating_sub(self.count(0)),
            Bound::Following(_) => row.saturating_add(self.count(0)),
            Bound::Current | Bound::Last => row,
        };
        let end = match self.frame.end {
            Bound::Last => part.to,
            Bound::Preceding(_) => row.saturating_sub(self.count(1)).saturating_add(1),
            Bound::Following(_) => row.saturating_add(self.count(1)).saturating_add(1),
            Bound::Current | Bound::First => row + 1,
        };
        Span {
            from: start.clamp(part.from, part.to),
            to: end.clamp(part.from, part.to),
        }
    }

    fn by_groups(&self, place: (i64, i64), part: Span, marks: &Marks) -> Span {
        let groups = marks.groups_of(place.0);
        // Where group `g` starts, which may be past either end of the partition.
        let starts = |g: i64| match g {
            _ if g <= groups.from => part.from,
            _ if g >= groups.to => part.to,
            _ => marks.group(g).from,
        };
        let (g, before, after) = (place.1, self.count(0), self.count(1));
        Span {
            from: match self.frame.start {
                Bound::First => part.from,
                Bound::Preceding(_) => starts(g.saturating_sub(before)),
                Bound::Following(_) => starts(g.saturating_add(before)),
                Bound::Current | Bound::Last => starts(g),
            },
            to: match self.frame.end {
                Bound::Last => part.to,
                Bound::Preceding(_) => starts(g.saturating_sub(after).saturating_add(1)),
                Bound::Following(_) => starts(g.saturating_add(after).saturating_add(1)),
                Bound::Current | Bound::First => starts(g + 1),
            },
        }
    }

    fn by_range(
        &mut self,
        row: i64,
        place: (i64, i64),
        part: Span,
        marks: &Marks,
        rows: (&[Column], i64),
        env: &Env<'_>,
    ) -> Result<Span> {
        if self.part != place.0 {
            self.part = place.0;
            self.at = Span {
                from: part.from,
                to: part.from,
            };
        }
        let peers = marks.group(place.1);
        Ok(Span {
            from: match self.frame.start {
                Bound::First => part.from,
                Bound::Current | Bound::Last => peers.from,
                Bound::Preceding(_) | Bound::Following(_) => {
                    self.at.from = self.reach(0, self.at.from, row, part, rows, env)?;
                    self.at.from
                }
            },
            to: match self.frame.end {
                Bound::Last => part.to,
                Bound::Current | Bound::First => peers.to,
                Bound::Preceding(_) | Bound::Following(_) => {
                    self.at.to = self.reach(1, self.at.to, row, part, rows, env)?;
                    self.at.to
                }
            },
        })
    }

    /// The first row from `at` on that is in the frame of `row` (`end` 0), or that is past it
    /// (`end` 1): `update_frameheadpos` and `update_frametailpos`.
    fn reach(
        &self,
        end: usize,
        mut at: i64,
        row: i64,
        part: Span,
        (columns, base): (&[Column], i64),
        env: &Env<'_>,
    ) -> Result<i64> {
        let (Some((column, key)), Some(offset)) = (&self.key, &self.offsets[end]) else {
            return Err(ExecError::unsupported("a distance without one key"));
        };
        let column = &columns[*column];
        let bound = [&self.frame.start, &self.frame.end][end];
        let tail = end == 1;
        let ask = Ask {
            offset,
            // From the last value to the first, what comes before is more.
            sub: matches!(bound, Bound::Preceding(_)) != key.descending,
            less: tail != key.descending,
        };
        let current = (row - base) as usize;
        let null = !column.is_valid(current);
        while at < part.to {
            let i = (at - base) as usize;
            let here = !column.is_valid(i);
            let stop = match (here || null, tail) {
                (true, false) if key.nulls_first => !here || null,
                (true, false) => here || !null,
                (true, true) if key.nulls_first => !here,
                (true, true) => !null,
                (false, _) => in_range(column, i, current, ask, env)? != tail,
            };
            if stop {
                break;
            }
            at += 1;
        }
        Ok(at)
    }
}

fn hole(rows: Span, but: i64) -> Hole {
    Hole { rows, but }
}
