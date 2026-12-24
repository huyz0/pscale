//! `sum` and `avg` of `interval` (`interval_avg_accum`): infinities are
//! counted apart, so a sum past the range is refused, not taken for one.

use super::state::mismatch;
use crate::batch::{Column, Values};
use crate::error::Result;
use crate::scalar::interval;
use crate::types::Interval;

/// One group's intervals.
#[derive(Clone, Copy, Default)]
pub(super) struct Span {
    /// The sum of the finite ones, and their count.
    sum: Interval,
    n: i64,
    /// How many infinities of each sign there were.
    plus: i64,
    minus: i64,
}

/// Adds each value of `c` on `rows` to its group.
pub(super) fn update(
    groups: &mut [Span],
    c: &Column,
    rows: impl Iterator<Item = usize>,
    gid: &[u32],
) -> Result<()> {
    let Values::Interval(v) = &c.values else {
        return Err(mismatch(c));
    };
    for r in rows {
        let g = &mut groups[gid[r] as usize];
        match v[r] {
            Interval::INFINITY => g.plus += 1,
            Interval::NEG_INFINITY => g.minus += 1,
            x => {
                g.sum = interval::add(g.sum, x)?;
                g.n += 1;
            }
        }
    }
    Ok(())
}

impl Span {
    /// Takes back a value that was added; false if it cannot (`do_interval_discard`).
    pub(super) fn take_back(&mut self, x: Interval) -> bool {
        match x {
            Interval::INFINITY => self.plus -= 1,
            Interval::NEG_INFINITY => self.minus -= 1,
            x => {
                let Ok(sum) = interval::sub(self.sum, x) else {
                    return false;
                };
                self.sum = sum;
                self.n -= 1;
            }
        }
        true
    }

    /// The sum, or the average; none over no rows.
    fn result(self, avg: bool) -> Result<Option<Interval>> {
        match (self.plus > 0, self.minus > 0) {
            (true, true) => Err(interval::out_of_range()),
            (true, false) => Ok(Some(Interval::INFINITY)),
            (false, true) => Ok(Some(Interval::NEG_INFINITY)),
            _ if self.n == 0 => Ok(None),
            _ if avg => interval::div(self.sum, self.n as f64).map(Some),
            _ => Ok(Some(self.sum)),
        }
    }
}

/// The results of `groups`; `flag` says of each whether it has one.
pub(super) fn finish(
    groups: &[Span],
    avg: bool,
    mut flag: impl FnMut(bool),
) -> Result<Vec<Interval>> {
    let one = |g: &Span| {
        let v = g.result(avg)?;
        flag(v.is_some());
        Ok(v.unwrap_or_default())
    };
    groups.iter().map(one).collect()
}
