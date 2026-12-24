//! Aggregates over the frames of a window. Frames that go on from the one before add only their
//! new rows, and where a sum can take values back, frames that move on do too; the least and the
//! greatest of moving frames are kept in a queue. What is left is computed for each frame anew.
//! Postgres's `eval_windowaggregates`.

use std::collections::VecDeque;

use super::gather::gathers;
use super::slide::{Bools, Counts, Floats, Grouped, Ints, Means, Nums, Of, Slides};
use super::state::{State, mismatch};
use crate::batch::{Column, Values};
use crate::error::{ExecError, Result};
use crate::expr::{AggExpr, AggFunc};
use crate::memory::Reservation;
use crate::ops::Context;
use crate::ops::window::{Hole, Span};
use crate::types::SqlType;

/// What an aggregate reads: columns whose first row is number `base`.
pub(in crate::ops) struct Reads<'a> {
    /// Its argument; none for `count(*)`. Null where its `FILTER` leaves a row out.
    pub(in crate::ops) arg: Option<&'a Column>,
    pub(in crate::ops) second: Option<&'a Column>,
    /// Null where the `FILTER` leaves a row out, for one that takes nulls.
    pub(in crate::ops) mask: Option<&'a Column>,
    pub(in crate::ops) base: i64,
}

/// Results by frame: of the first ones, and why there are no more.
pub(in crate::ops) type Results = (Column, Option<(usize, ExecError)>);

/// How the frames' results are found.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// Going on from the frame before.
    Slide,
    /// By a queue of the rows that may be the greatest yet.
    Queue,
    /// From a copy of the frames' rows.
    Copy,
}

/// An aggregate over frames.
pub(in crate::ops) struct Framed {
    pub(super) agg: AggExpr,
    /// Its arguments' types.
    pub(super) types: Vec<SqlType>,
    pub(super) ty: SqlType,
    /// Every frame starts where its partition does.
    grows: bool,
    /// Of the rows `at`.
    state: State,
    pub(super) at: Span,
    /// Of the numbers in `state`, how many have the greatest scale.
    widest: usize,
    /// How many values there are in the frame, and how many of them are true.
    trues: (i64, i64),
    pub(super) queue: VecDeque<i64>,
    pub(super) ids: Vec<u32>,
    pub(super) gid: Vec<u32>,
    /// The rows of the frame `at` that have a value to be gathered, behind `passed` others.
    pub(super) counted: Vec<i64>,
    pub(super) passed: usize,
    /// The last result that was gathered, of the rows from one to another.
    pub(super) last: Option<(Option<(i64, i64)>, Column)>,
}

/// How much of its argument a result may take.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::ops) enum Takes {
    /// Less than a value that may be long.
    Little,
    /// About its longest value.
    One,
    /// All of it but the nulls.
    All,
    /// All of it, and nulls are values too.
    Nulls,
}

impl Framed {
    /// The aggregate of values of `types`, whose result is a `ty`.
    pub(in crate::ops) fn new(
        agg: &AggExpr,
        types: Vec<SqlType>,
        ty: SqlType,
        grows: bool,
    ) -> Result<Framed> {
        let mut state = State::new(agg.func, types.first().copied())?;
        state.resize(1);
        Ok(Framed {
            agg: agg.clone(),
            types,
            ty,
            grows,
            state,
            at: Span::default(),
            widest: 0,
            trues: (0, 0),
            queue: VecDeque::new(),
            ids: Vec::new(),
            gid: Vec::new(),
            counted: Vec::new(),
            passed: 0,
            last: None,
        })
    }

    fn way(&self, hollow: bool) -> Way {
        let kind = self.types.first().map(|t| t.kind);
        match self.agg.func {
            _ if hollow || gathers(&self.agg, kind) => Way::Copy,
            AggFunc::Min | AggFunc::Max if !self.grows => Way::Queue,
            _ => Way::Slide,
        }
    }

    /// Whether it reads rows that it has read again.
    pub(in crate::ops) fn rereads(&self) -> bool {
        !self.grows || self.way(false) != Way::Slide
    }

    /// What one of its results may take.
    pub(in crate::ops) fn takes(&self) -> Takes {
        let wide = |t: &SqlType| matches!(Values::with_capacity(*t, 0), Ok(Values::Bytes { .. }));
        match self.types.first() {
            t if gathers(&self.agg, t.map(|t| t.kind)) => match self.agg.func {
                AggFunc::StringAgg => Takes::All,
                _ => Takes::Nulls,
            },
            Some(t) if self.agg.func != AggFunc::Count && wide(t) => Takes::One,
            _ => Takes::Little,
        }
    }

    /// Bytes that it keeps between batches.
    pub(in crate::ops) fn bytes(&self) -> usize {
        let last = self.last.as_ref().map_or(0, |(_, c)| c.heap_bytes());
        let ids = self.ids.capacity() + self.gid.capacity();
        let rows = self.queue.capacity() + self.counted.capacity();
        self.state.bytes() + rows * 8 + ids * 4 + last
    }

    /// The results for `frames`, each without what is in its hole.
    pub(in crate::ops) fn run(
        &mut self,
        reads: &Reads<'_>,
        frames: &[Span],
        holes: &[Hole],
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Results> {
        let (mut column, error) = match self.way(!holes.is_empty()) {
            Way::Slide => self.slide(reads, frames, cx, work)?,
            Way::Queue => (self.extremes(reads, frames, cx, work)?, None),
            Way::Copy if holes.is_empty() => self.gathered(reads, frames, cx, work)?,
            Way::Copy => self.copied(reads, frames, holes, cx, work)?,
        };
        column.ty = self.ty;
        Ok((column, error))
    }

    fn slide(
        &mut self,
        reads: &Reads<'_>,
        frames: &[Span],
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Results> {
        let mut out = State::new(self.agg.func, self.types.first().copied())?;
        out.reserve(frames.len(), 0, 0, &mut |n| work.grow(n))?;
        out.resize(frames.len());
        let base = reads.base;
        let at = &mut self.at;
        let mut slides = Slides {
            frames,
            at,
            base,
            grows: self.grows,
            cx,
        };
        let error = match (&mut self.state, &mut out, reads.arg) {
            (State::Count { .. }, State::Count { n, .. }, None) => {
                for (n, f) in n.iter_mut().zip(frames) {
                    *n = f.to - f.from;
                }
                None
            }
            (State::Count { n, .. }, State::Count { n: to, .. }, Some(c)) => {
                let valid = c.validity.as_ref();
                slides.run(&mut Counts {
                    valid,
                    n: &mut n[0],
                    to,
                })
            }
            (State::Int { sum, n, .. }, State::Int { sum: s, n: m, .. }, Some(c)) => {
                let (valid, now, to) = (
                    c.validity.as_ref(),
                    (&mut sum[0], &mut n[0]),
                    (&mut s[..], &mut m[..]),
                );
                match &c.values {
                    Values::I16(v) => slides.run(&mut Ints(Of { v, valid, now, to })),
                    Values::I32(v) => slides.run(&mut Ints(Of { v, valid, now, to })),
                    Values::I64(v) => slides.run(&mut Ints(Of { v, valid, now, to })),
                    _ => return Err(mismatch(c)),
                }
            }
            (State::FloatSum { sum, n }, State::FloatSum { sum: s, n: m }, Some(c)) => {
                let (valid, now, to) = (
                    c.validity.as_ref(),
                    (&mut sum[0], &mut n[0]),
                    (&mut s[..], &mut m[..]),
                );
                let Values::F64(v) = &c.values else {
                    return Err(mismatch(c));
                };
                slides.run(&mut Floats(Of { v, valid, now, to }))
            }
            (
                State::FloatAvg { n, sx, sxx },
                State::FloatAvg {
                    n: m,
                    sx: x,
                    sxx: q,
                },
                Some(Column {
                    values: Values::F64(v),
                    validity,
                    ..
                }),
            ) => slides.run(&mut Means {
                v,
                valid: validity.as_ref(),
                now: [&mut n[0], &mut sx[0], &mut sxx[0]],
                to: [m, x, q],
            }),
            (State::Num { sum, n, .. }, State::Num { sum: s, n: m, .. }, Some(c)) => {
                let (valid, now, to) = (
                    c.validity.as_ref(),
                    (&mut sum[0], &mut n[0]),
                    (&mut s[..], &mut m[..]),
                );
                let Values::Numeric(v) = &c.values else {
                    return Err(mismatch(c));
                };
                slides.run(&mut Nums {
                    of: Of { v, valid, now, to },
                    widest: &mut self.widest,
                })
            }
            (State::Bool { and, .. }, State::Bool { v: to, .. }, Some(c)) => {
                let Values::Bool(v) = &c.values else {
                    return Err(mismatch(c));
                };
                slides.run(&mut Bools {
                    v,
                    valid: c.validity.as_ref(),
                    now: &mut self.trues,
                    and: *and,
                    to,
                })
            }
            (state, to, arg) => slides.run(&mut Grouped {
                state,
                to,
                arg,
                second: reads.second,
                ids: &mut self.ids,
                gid: &mut self.gid,
                work: &mut *work,
                n: &mut self.trues.0,
            }),
        };
        let n = error.as_ref().map_or(frames.len(), |(k, _)| *k);
        // What `finish` copies of the strings.
        work.grow(out.strings(0, n))?;
        match out.finish(0, n, self.ty) {
            Ok(column) => Ok((column, error)),
            Err(all) => {
                let first = (0..n).find_map(|k| Some((k, out.finish(k, k + 1, self.ty).err()?)));
                let (k, e) = first.unwrap_or((0, all));
                Ok((out.finish(0, k, self.ty)?, Some((k, e))))
            }
        }
    }
}
