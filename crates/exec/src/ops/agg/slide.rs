//! Aggregates that go from one frame to the next: what each adds, and what it can take back.

use std::ops::Range;

use super::accum::float8_accum;
use super::pick::Kept;
use super::state::State;
use crate::batch::{Bitmap, Column, Values as Kinds};
use crate::error::{ExecError, Result};
use crate::expr::{AggFunc, BinaryOp};
use crate::memory::Reservation;
use crate::ops::Context;
use crate::ops::window::Span;
use crate::scalar::{numeric, ops};
use crate::types::Numeric;

/// Rows added between two looks at whether the query is to stop.
const LOOK: i64 = 1 << 18;

/// How many rows are shown to a state at a time.
const STEP: usize = 4096;

/// The state of the rows of one frame.
pub(super) trait Slide {
    /// That of no rows.
    fn clear(&mut self);
    /// Adds rows.
    fn add(&mut self, rows: Range<usize>) -> Result<()>;
    /// Takes back the first rows of the frame; false if it cannot, and is then of no use.
    fn take_back(&mut self, _rows: Range<usize>) -> bool {
        false
    }
    /// Keeps it for frame `k`.
    fn put(&mut self, k: usize) -> Result<()>;
}

/// The frames gone through.
pub(super) struct Slides<'a> {
    pub(super) frames: &'a [Span],
    /// The rows that the state is of.
    pub(super) at: &'a mut Span,
    pub(super) base: i64,
    /// Whether a frame starts where the one before did or in another partition: rows that were
    /// added are then not kept.
    pub(super) grows: bool,
    pub(super) cx: &'a Context<'a>,
}

impl Slides<'_> {
    /// Goes through the frames; if one fails, says which.
    pub(super) fn run(&mut self, s: &mut impl Slide) -> Option<(usize, ExecError)> {
        let mut added = 0;
        for (k, &f) in self.frames.iter().enumerate() {
            let step = self.to(f, s, &mut added).and_then(|()| s.put(k));
            if let Err(e) = step {
                return Some((k, e));
            }
        }
        None
    }

    #[inline]
    fn to(&mut self, f: Span, s: &mut impl Slide, added: &mut i64) -> Result<()> {
        let base = self.base;
        let index = move |row: i64| {
            debug_assert!(row >= base, "a row that was dropped");
            (row - base) as usize
        };
        let at = *self.at;
        let goes_on = at.from <= f.from && f.from <= at.to && at.to <= f.to;
        let mut from = at.to;
        if f.from != at.from || !goes_on {
            // Taking back is worth it if it is less than adding all again.
            let back = goes_on && !self.grows && f.from - at.from <= f.to - f.from;
            if !(back && s.take_back(index(at.from)..index(f.from))) {
                s.clear();
                from = f.from;
            }
        }
        *added += f.to - from;
        if *added > LOOK {
            *added = 0;
            self.cx.check()?;
        }
        // On an error it is of no use, and nobody asks again.
        s.add(index(from)..index(f.to))?;
        *self.at = f;
        Ok(())
    }
}

/// The values that a state is of, the state, and where each frame's goes.
pub(super) struct Of<'a, V, S, N> {
    pub(super) v: &'a [V],
    pub(super) valid: Option<&'a Bitmap>,
    /// The sum and the count.
    pub(super) now: (&'a mut S, &'a mut N),
    pub(super) to: (&'a mut [S], &'a mut [N]),
}

/// Runs `$each` for each row of `$rows` that `$valid` has.
macro_rules! valid_rows {
    ($valid:expr, $rows:expr, $r:ident => $each:expr) => {
        match $valid {
            None => {
                for $r in $rows {
                    $each
                }
            }
            Some(valid) => {
                for $r in $rows {
                    if valid.get($r) {
                        $each
                    }
                }
            }
        }
    };
}

/// `count(x)`.
pub(super) struct Counts<'a> {
    pub(super) valid: Option<&'a Bitmap>,
    pub(super) n: &'a mut i64,
    pub(super) to: &'a mut [i64],
}

impl Counts<'_> {
    fn of(&self, rows: Range<usize>) -> i64 {
        match self.valid {
            None => rows.len() as i64,
            Some(valid) => rows.map(|r| i64::from(valid.get(r))).sum(),
        }
    }
}

impl Slide for Counts<'_> {
    fn clear(&mut self) {
        *self.n = 0;
    }

    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        *self.n += self.of(rows);
        Ok(())
    }

    fn take_back(&mut self, rows: Range<usize>) -> bool {
        *self.n -= self.of(rows);
        true
    }

    fn put(&mut self, k: usize) -> Result<()> {
        self.to[k] = *self.n;
        Ok(())
    }
}

/// `sum` and `avg` of integers.
pub(super) struct Ints<'a, V>(pub(super) Of<'a, V, i128, i64>);

impl<V: Copy + Into<i64>> Slide for Ints<'_, V> {
    fn clear(&mut self) {
        (*self.0.now.0, *self.0.now.1) = (0, 0);
    }

    #[inline]
    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        let Of { v, valid, now, .. } = &mut self.0;
        let (mut sum, mut n) = (0i128, 0);
        valid_rows!(valid, rows, r => {
            sum += i128::from(v[r].into());
            n += 1;
        });
        *now.0 += sum;
        *now.1 += n;
        Ok(())
    }

    #[inline]
    fn take_back(&mut self, rows: Range<usize>) -> bool {
        let Of { v, valid, now, .. } = &mut self.0;
        valid_rows!(valid, rows, r => {
            *now.0 -= i128::from(v[r].into());
            *now.1 -= 1;
        });
        true
    }

    #[inline]
    fn put(&mut self, k: usize) -> Result<()> {
        (self.0.to.0[k], self.0.to.1[k]) = (*self.0.now.0, *self.0.now.1);
        Ok(())
    }
}

/// `sum` of `float8`: values are added from the first to the last, and never taken back, which
/// would round otherwise.
pub(super) struct Floats<'a>(pub(super) Of<'a, f64, f64, i64>);

impl Slide for Floats<'_> {
    fn clear(&mut self) {
        (*self.0.now.0, *self.0.now.1) = (0.0, 0);
    }

    #[inline]
    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        let Of { v, valid, now, .. } = &mut self.0;
        let (mut sum, mut n) = (*now.0, *now.1);
        valid_rows!(valid, rows, r => {
            sum = match n {
                0 => v[r],
                _ => match sum + v[r] {
                    // Too large, or of an infinite value.
                    s if s.is_infinite() => ops::float_arith(BinaryOp::Add, sum, v[r])?,
                    s => s,
                },
            };
            n += 1;
        });
        (*now.0, *now.1) = (sum, n);
        Ok(())
    }

    #[inline]
    fn put(&mut self, k: usize) -> Result<()> {
        (self.0.to.0[k], self.0.to.1[k]) = (*self.0.now.0, *self.0.now.1);
        Ok(())
    }
}

/// `avg` of `float8`: `float8_accum`'s three numbers.
pub(super) struct Means<'a> {
    pub(super) v: &'a [f64],
    pub(super) valid: Option<&'a Bitmap>,
    pub(super) now: [&'a mut f64; 3],
    pub(super) to: [&'a mut [f64]; 3],
}

impl Slide for Means<'_> {
    fn clear(&mut self) {
        self.now.iter_mut().for_each(|x| **x = 0.0);
    }

    #[inline]
    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        let [n, sx, sxx] = &mut self.now;
        let (mut a, mut b, mut c) = (**n, **sx, **sxx);
        valid_rows!(self.valid, rows, r => float8_accum(&mut a, &mut b, &mut c, self.v[r])?);
        (**n, **sx, **sxx) = (a, b, c);
        Ok(())
    }

    #[inline]
    fn put(&mut self, k: usize) -> Result<()> {
        for (to, now) in self.to.iter_mut().zip(&self.now) {
            to[k] = **now;
        }
        Ok(())
    }
}

/// `sum` and `avg` of `numeric`.
pub(super) struct Nums<'a> {
    pub(super) of: Of<'a, Numeric, Numeric, i64>,
    /// How many of the values have the sum's scale, which is that of the widest: without them it
    /// would be another.
    pub(super) widest: &'a mut usize,
}

impl Slide for Nums<'_> {
    fn clear(&mut self) {
        (*self.of.now.0, *self.of.now.1) = (Numeric::from_i64(0), 0);
        *self.widest = 0;
    }

    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        let Of { v, valid, now, .. } = &mut self.of;
        valid_rows!(valid, rows, r => {
            match v[r].scale.cmp(&now.0.scale) {
                std::cmp::Ordering::Greater => *self.widest = 1,
                std::cmp::Ordering::Equal => *self.widest += 1,
                std::cmp::Ordering::Less => {}
            }
            *now.0 = numeric::add(*now.0, v[r])?;
            *now.1 += 1;
        });
        Ok(())
    }

    fn take_back(&mut self, rows: Range<usize>) -> bool {
        let Of { v, valid, now, .. } = &mut self.of;
        // `NaN` and infinity are not taken back.
        if now.0.is_special() {
            return false;
        }
        valid_rows!(valid, rows, r => {
            *self.widest -= usize::from(v[r].scale == now.0.scale);
            if *self.widest == 0 && now.0.scale > 0 {
                return false;
            }
            match numeric::sub(*now.0, v[r]) {
                Ok(sum) => *now.0 = sum,
                Err(_) => return false,
            }
            *now.1 -= 1;
        });
        true
    }

    fn put(&mut self, k: usize) -> Result<()> {
        (self.of.to.0[k], self.of.to.1[k]) = (*self.of.now.0, *self.of.now.1);
        Ok(())
    }
}

/// `bool_and` and `bool_or`.
pub(super) struct Bools<'a> {
    pub(super) v: &'a [u8],
    pub(super) valid: Option<&'a Bitmap>,
    /// How many values there are, and how many of them are true.
    pub(super) now: &'a mut (i64, i64),
    pub(super) and: bool,
    /// [`State::Bool`]'s.
    pub(super) to: &'a mut [u8],
}

impl Slide for Bools<'_> {
    fn clear(&mut self) {
        *self.now = (0, 0);
    }

    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        valid_rows!(self.valid, rows, r => {
            self.now.0 += 1;
            self.now.1 += i64::from(self.v[r] != 0);
        });
        Ok(())
    }

    fn take_back(&mut self, rows: Range<usize>) -> bool {
        valid_rows!(self.valid, rows, r => {
            self.now.0 -= 1;
            self.now.1 -= i64::from(self.v[r] != 0);
        });
        true
    }

    fn put(&mut self, k: usize) -> Result<()> {
        let (n, trues) = *self.now;
        self.to[k] = match self.and {
            _ if n == 0 => 0,
            true => 1 + u8::from(trues == n),
            false => 1 + u8::from(trues > 0),
        };
        Ok(())
    }
}

/// Any other: a state of one group, copied for each frame.
pub(super) struct Grouped<'a, 'b> {
    pub(super) state: &'a mut State,
    pub(super) to: &'a mut State,
    pub(super) arg: Option<&'a Column>,
    pub(super) second: Option<&'a Column>,
    pub(super) ids: &'a mut Vec<u32>,
    /// Zeros: every row's group.
    pub(super) gid: &'a mut Vec<u32>,
    pub(super) work: &'b mut Reservation,
    /// How many values a sum of `money` is of.
    pub(super) n: &'a mut i64,
}

/// The rows of `rows` that have a value in `c`.
fn valued(c: Option<&Column>, rows: Range<usize>) -> impl Iterator<Item = usize> {
    let valid = c.and_then(|c| c.validity.as_ref());
    rows.filter(move |&r| valid.is_none_or(|v| v.get(r)))
}

impl Slide for Grouped<'_, '_> {
    fn clear(&mut self) {
        self.state.restart();
        *self.n = 0;
    }

    fn take_back(&mut self, rows: Range<usize>) -> bool {
        let Some(c) = self.arg else {
            return false;
        };
        let mut rows = valued(self.arg, rows);
        match (&mut *self.state, &c.values) {
            (State::Spread(s), _) => s.take_back(c, rows),
            (State::Spans { v, .. }, Kinds::Interval(x)) => rows.all(|r| v[0].take_back(x[r])),
            (State::Pick(p), Kinds::I64(x)) if p.func == AggFunc::Sum => {
                let Kept::Ints(sum) = &mut p.vals else {
                    return false;
                };
                rows.all(|r| {
                    *self.n -= 1;
                    p.set[0] = *self.n > 0;
                    sum[0].checked_sub(x[r]).map(|s| sum[0] = s).is_some()
                })
            }
            _ => false,
        }
    }

    fn add(&mut self, rows: Range<usize>) -> Result<()> {
        if matches!(&*self.state, State::Pick(p) if p.func == AggFunc::Sum) {
            *self.n += valued(self.arg, rows.clone()).count() as i64;
        }
        if self.gid.len() < rows.end {
            let room = rows.end.next_power_of_two() - self.gid.len();
            self.work.grow(4 * room)?;
            self.gid.resize(rows.end.next_power_of_two(), 0);
        }
        for from in rows.clone().step_by(STEP) {
            self.ids.clear();
            let to = rows.end.min(from + STEP);
            self.ids.extend(from as u32..to as u32);
            if let Some(Kinds::Bytes { offsets, .. }) = self.arg.map(|c| &c.values) {
                // A greatest string so far is kept in twice its bytes at most.
                let longest = offsets[from..=to].windows(2).map(|w| w[1] - w[0]).max();
                self.work.grow(2 * longest.unwrap_or(0) as usize)?;
            }
            self.state
                .update(self.arg, self.second, self.ids, self.gid)?;
        }
        Ok(())
    }

    fn put(&mut self, k: usize) -> Result<()> {
        self.work.grow(self.state.heap_of_one())?;
        self.to.put(k, self.state);
        Ok(())
    }
}
