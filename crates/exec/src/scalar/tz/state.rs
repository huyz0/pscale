//! One zone's history: when its offset from UTC changed, and to what
//! (`struct state` of Postgres's `localtime.c`, ported with the lookups).

use std::borrow::Cow;

/// Seconds in 400 years, after which the Gregorian calendar repeats.
const REPEAT: i64 = 146_097 * 86_400;

/// The bits of a time within one step of [`State::index`]: 194 days.
const STEP: u32 = 24;
/// The most steps an index has, back from the last transition: 2,000 years.
const MOST_STEPS: i64 = 4096;

/// A local time type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Kind {
    /// Seconds east of UTC.
    pub offset: i32,
    pub dst: bool,
    /// Where its abbreviation starts in `State::chars`.
    pub name: u8,
}

/// A zone's transitions and types.
#[derive(Debug, Default)]
pub(super) struct State {
    /// The name as `SHOW TimeZone` gives it.
    pub name: Cow<'static, str>,
    /// When each type starts, in seconds since 1970, ascending.
    pub ats: Vec<i64>,
    pub types: Vec<u8>,
    pub kinds: Cow<'static, [Kind]>,
    /// The abbreviations, each ended by a zero byte.
    pub chars: Cow<'static, [u8]>,
    /// Whether times before the first transition, or after the last,
    /// repeat those 400 years away.
    pub goback: bool,
    pub goahead: bool,
    /// The type before the first transition.
    pub first: u8,
    /// How many transitions are before each step of time from `base` on,
    /// so that a lookup need not search for its place.
    pub index: Vec<u16>,
    /// The step `index` starts at.
    pub base: i64,
}

/// What `pg_next_dst_boundary` finds from a time on: the type in force,
/// and the next change with the type after it.
struct Next {
    before: Kind,
    then: Option<(i64, Kind)>,
}

impl State {
    fn kind(&self, i: usize) -> Kind {
        self.kinds[usize::from(self.types[i])]
    }

    /// `kind`'s abbreviation.
    pub fn abbreviation(&self, kind: Kind) -> &str {
        let from = &self.chars[usize::from(kind.name)..];
        let end = from.iter().position(|&c| c == 0).unwrap_or(from.len());
        std::str::from_utf8(&from[..end]).unwrap_or("")
    }

    /// `t` moved by whole 400 years into the table, where it is outside it
    /// and the table repeats; and by how many seconds.
    fn wrap(&self, t: i64) -> (i64, i64) {
        let (Some(&first), Some(&last)) = (self.ats.first(), self.ats.last()) else {
            return (t, 0);
        };
        let moved = if self.goback && t < first {
            ((first - t - 1) / REPEAT + 1) * REPEAT
        } else if self.goahead && t > last {
            -((t - last - 1) / REPEAT + 1) * REPEAT
        } else {
            0
        };
        (t + moved, moved)
    }

    /// How many transitions are at `t` or before.
    #[inline]
    pub fn before(&self, t: i64) -> usize {
        let Ok(step) = usize::try_from((t >> STEP) - self.base) else {
            return self.ats.partition_point(|&a| a <= t);
        };
        let Some(&from) = self.index.get(step) else {
            return self.ats.len();
        };
        let mut i = usize::from(from);
        while self.ats.get(i).is_some_and(|&a| a <= t) {
            i += 1;
        }
        i
    }

    /// Fills `index` from `ats`.
    pub fn steps(&mut self) {
        let Some(&last) = self.ats.last() else {
            return;
        };
        if !self.ats.is_sorted() {
            // Rules that overlap, over which only a search is defined.
            self.base = i64::MAX / 2;
            return;
        }
        let last = last >> STEP;
        self.base = (self.ats[0] >> STEP).max(last - MOST_STEPS + 1);
        let before = |step: i64| self.ats.partition_point(|&a| a < step << STEP) as u16;
        self.index = (self.base..=last).map(before).collect();
    }

    /// `localsub`: the type in force at `t`, seconds since 1970.
    #[inline]
    pub fn at(&self, t: i64) -> Kind {
        let (t, _) = self.wrap(t);
        match self.before(t) {
            0 => self.kinds[usize::from(self.first)],
            i => self.kind(i - 1),
        }
    }

    /// The first standard type, or the first of all.
    fn standard(&self) -> Kind {
        let kind = self.kinds.iter().find(|k| !k.dst);
        *kind.unwrap_or(&self.kinds[0])
    }

    /// `pg_next_dst_boundary`.
    fn next(&self, t: i64) -> Next {
        let (t, moved) = self.wrap(t);
        let i = self.before(t);
        let before = match i {
            0 => self.standard(),
            i => self.kind(i - 1),
        };
        let then = self.ats.get(i).map(|&a| (a - moved, self.kind(i)));
        Next { before, then }
    }

    /// `DetermineTimeZoneOffset`: the type in force when clocks showed
    /// `local`, seconds since 1970 as if they ran on UTC. A time they
    /// skipped is read by the type before the change, one they showed
    /// twice by the type after it.
    pub fn of_local(&self, local: i64) -> Kind {
        // No two changes are within two days, and no offset is over one.
        let Next { before, then } = self.next(local - 86_400);
        let Some((boundary, after)) = then else {
            return before;
        };
        let was = local - i64::from(before.offset);
        let is = local - i64::from(after.offset);
        if was < boundary && is < boundary {
            before
        } else if was > boundary && is >= boundary || was <= is {
            after
        } else {
            before
        }
    }

    /// `pg_interpret_timezone_abbrev`: the type `name` (upper case) stood
    /// for at `t`: the latest before it, or else the first after.
    pub fn named(&self, name: &[u8], t: i64) -> Option<Kind> {
        let mut at = 0;
        let found = self.chars.split(|&c| c == 0).find_map(|c| {
            let here = at;
            at += c.len() + 1;
            (c == name).then_some(here)
        })?;
        let cutoff = self.before(t);
        let is = |i: &usize| usize::from(self.kind(*i).name) == found;
        let i = (0..cutoff).rev().find(is);
        let i = i.or_else(|| (cutoff..self.ats.len()).find(is))?;
        Some(self.kind(i))
    }

    /// Whether the types at `a` and `b` of the table are the same.
    fn same(&self, a: usize, b: usize) -> bool {
        let (a, b) = (self.kind(a), self.kind(b));
        let name = |k| self.abbreviation(k);
        a.offset == b.offset && a.dst == b.dst && name(a) == name(b)
    }

    /// `tzloadbody`'s end: whether the table repeats, and the type before
    /// it; and the index of the transitions.
    pub fn settle(&mut self) {
        self.steps();
        let n = self.ats.len();
        let apart = |a: usize, b: usize| self.ats[a] - self.ats[b] == REPEAT;
        self.goback = (1..n).any(|i| apart(i, 0) && self.same(i, 0));
        self.goahead = (1..n).any(|i| apart(n - 1, i - 1) && self.same(n - 1, i - 1));
        self.first = 0;
        // Type 0 where no transition gives it; else the standard type
        // before a first daylight one; else the first standard type.
        if self.types.contains(&0) {
            let below = match self.types.first() {
                Some(&t) if self.kinds[usize::from(t)].dst => {
                    (0..usize::from(t)).rev().find(|&i| !self.kinds[i].dst)
                }
                _ => None,
            };
            let first = below.or_else(|| self.kinds.iter().position(|k| !k.dst));
            self.first = first.unwrap_or(0) as u8;
        }
    }
}
