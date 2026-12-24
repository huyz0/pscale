//! The functions of a row's place, and those that take a value from another row
//! (Postgres's `windowfuncs.c`).

use super::args::{Args, Told};
use super::buckets::{Buckets, refused};
use super::frame::{Ahead, Chunk};
use super::marks::{Marks, Span};
use super::taken::{Taken, bad_in, last, nth};
use crate::batch::{Bitmap, Column, Values};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::{AggFunc, Expr, WindowFunc};
use crate::memory::Reservation;
use crate::ops::Context;
use crate::ops::agg::{Framed, Reads, Takes};
use crate::scalar::eval::Env;
use crate::types::{Field, SqlType};

/// What there is to read.
pub(super) struct View<'a> {
    pub(super) columns: &'a [Column],
    /// The number of their first row.
    pub(super) base: i64,
    pub(super) args: &'a Args,
    pub(super) marks: &'a Marks,
}

impl<'a> View<'a> {
    pub(super) fn column(&self, arg: usize) -> &'a Column {
        &self.columns[self.args.place(arg).0]
    }

    /// What `told` says for `row`; none for null.
    fn told(&self, told: &Told, row: i64) -> Result<Option<i64>> {
        let arg = match told {
            Told::Once(n) => return Ok(*n),
            Told::Each(arg) => *arg,
        };
        if let Some((_, e)) = self.args.bad(arg, row, row + 1) {
            return Err(e.clone());
        }
        let (c, i) = (self.column(arg), (row - self.base) as usize);
        Ok(match &c.values {
            Values::I32(v) if c.is_valid(i) => Some(v[i].into()),
            _ => None,
        })
    }
}

/// Which row of the frame a function takes its value from.
enum Which {
    First,
    Last,
    Nth(Told),
}

enum Kind {
    RowNumber,
    Rank,
    DenseRank,
    PercentRank,
    CumeDist,
    Ntile(Told, Buckets),
    Shift {
        ahead: bool,
        value: usize,
        by: Told,
        or: Option<usize>,
    },
    InFrame(Which, usize),
    Aggregate {
        framed: Box<Framed>,
        arg: Option<usize>,
        second: Option<usize>,
        mask: Option<usize>,
    },
}

/// A function at work.
pub(super) struct Call {
    kind: Kind,
    ty: SqlType,
}

/// Results by row: of the first rows, and why there are no more.
pub(super) type Results = (Column, Option<(usize, ExecError)>);

impl Call {
    /// `func` over rows of `input`, in frames that all start with their partition if they `grow`.
    pub(super) fn new(
        func: &WindowFunc,
        args: &mut Args,
        input: &[Field],
        grow: bool,
        env: &Env<'_>,
    ) -> Result<Call> {
        let ty = func.ty(input)?;
        let kind = match func {
            WindowFunc::RowNumber => Kind::RowNumber,
            WindowFunc::Rank => Kind::Rank,
            WindowFunc::DenseRank => Kind::DenseRank,
            WindowFunc::PercentRank => Kind::PercentRank,
            WindowFunc::CumeDist => Kind::CumeDist,
            WindowFunc::Ntile(n) => Kind::Ntile(Told::of(n, args, input, env)?, Buckets::default()),
            WindowFunc::Shift {
                ahead,
                value,
                by,
                or,
            } => Kind::Shift {
                ahead: *ahead,
                value: args.add(Some(value), None, input)?,
                by: match by {
                    Some(e) => Told::of(e, args, input, env)?,
                    None => Told::Once(Some(1)),
                },
                or: match or {
                    Some(e) => Some(args.add(Some(e), None, input)?),
                    None => None,
                },
            },
            WindowFunc::First(e) => Kind::InFrame(Which::First, args.add(Some(e), None, input)?),
            WindowFunc::Last(e) => Kind::InFrame(Which::Last, args.add(Some(e), None, input)?),
            WindowFunc::Nth(e, n) => {
                let n = Told::of(n, args, input, env)?;
                Kind::InFrame(Which::Nth(n), args.add(Some(e), None, input)?)
            }
            WindowFunc::Agg(a) => {
                let filter = a.filter.as_ref();
                let counts = a.func == AggFunc::CountStar;
                let mut add = |e: Option<&Expr>| args.add(e, filter, input);
                let (arg, second) = match (&a.arg, filter) {
                    (None, None) => (None, None),
                    (None, Some(_)) => (Some(add(None)?), None),
                    (e, _) => (
                        Some(add(e.as_ref())?),
                        a.second.as_ref().map(|e| add(Some(e))).transpose()?,
                    ),
                };
                // Nulls are values for these.
                let mask = match a.func {
                    AggFunc::ArrayAgg | AggFunc::Json(_) if filter.is_some() => Some(add(None)?),
                    _ => None,
                };
                let types = arg.iter().chain(&second).map(|a| args.place(*a).1);
                let mut agg = a.clone();
                if counts && arg.is_some() {
                    // Of the rows where the filter holds.
                    agg.func = AggFunc::Count;
                }
                Kind::Aggregate {
                    framed: Box::new(Framed::new(&agg, types.collect(), ty, grow)?),
                    arg,
                    second,
                    mask,
                }
            }
        };
        Ok(Call { kind, ty })
    }

    /// Whether it is an aggregate.
    pub(super) fn aggregates(&self) -> bool {
        matches!(self.kind, Kind::Aggregate { .. })
    }

    /// Whether it reads the frame.
    pub(super) fn framed(&self) -> bool {
        matches!(self.kind, Kind::InFrame(..) | Kind::Aggregate { .. })
    }

    /// Whether it may read a frame's rows again for a later one.
    pub(super) fn rereads(&self) -> bool {
        match &self.kind {
            Kind::InFrame(..) => true,
            Kind::Aggregate { framed, .. } => framed.rereads(),
            _ => false,
        }
    }

    /// What it needs to have seen, beside the frame.
    pub(super) fn ahead(&self) -> Ahead {
        let whole = Ahead {
            part: true,
            ..Ahead::default()
        };
        match &self.kind {
            Kind::PercentRank | Kind::CumeDist | Kind::Ntile(..) => whole,
            Kind::Shift { by, ahead, .. } => match by {
                Told::Once(n) => {
                    let n = n.unwrap_or(0);
                    Ahead {
                        rows: if *ahead { n } else { -n }.max(0),
                        ..Ahead::default()
                    }
                }
                Told::Each(_) => whole,
            },
            _ => Ahead::default(),
        }
    }

    /// The first row that it still reads once those before `row`, whose partition starts at
    /// `part`, are given.
    pub(super) fn low(&self, row: i64, part: i64) -> i64 {
        match &self.kind {
            Kind::Shift { by, ahead, .. } => match by {
                Told::Once(n) => {
                    let n = n.unwrap_or(0);
                    row - if *ahead { -n } else { n }.max(0)
                }
                Told::Each(_) => part,
            },
            _ => i64::MAX,
        }
    }

    /// Bytes that it keeps between batches.
    pub(super) fn bytes(&self) -> usize {
        match &self.kind {
            Kind::Aggregate { framed, .. } => framed.bytes(),
            _ => 0,
        }
    }

    /// The most bytes one of its results takes, about; 0 if they are all of one small size.
    pub(super) fn widest(&self, args: &Args) -> usize {
        // A few rows cannot be too many, whatever they hold.
        const LITTLE: usize = 1 << 16;
        let of = |arg: usize, takes: Takes, mask: Option<usize>| {
            let size = args.size(arg);
            let least = |held: usize, taken: usize| if held <= LITTLE { 0 } else { taken };
            match takes {
                Takes::Little => 0,
                Takes::One => least(size.held, size.longest),
                Takes::All => least(size.held, size.held),
                Takes::Nulls => {
                    let rows = mask.map_or(size.rows, |m| args.size(m).valued);
                    let held = size.held + 16 * rows.saturating_sub(size.valued);
                    least(held, held)
                }
            }
        };
        match &self.kind {
            Kind::Shift { value, .. } | Kind::InFrame(_, value) => of(*value, Takes::One, None),
            Kind::Aggregate {
                framed,
                arg,
                second,
                mask,
            } => {
                let all = arg.iter().chain(second);
                all.map(|a| of(*a, framed.takes(), *mask)).sum()
            }
            _ => 0,
        }
    }

    /// Computes it for the rows of `chunk`.
    pub(super) fn run(
        &mut self,
        chunk: &Chunk,
        view: &View<'_>,
        cx: &Context<'_>,
        work: &mut Reservation,
    ) -> Result<Results> {
        let ty = self.ty;
        let n = chunk.places.len();
        let rows = || (chunk.from..).zip(&chunk.places);
        let marks = view.marks;
        let ints = |v: Vec<i64>| Ok((whole(ty, Values::I64(v)), None));
        let floats = |v: Vec<f64>| Ok((whole(ty, Values::F64(v)), None));
        let mut parts = Parts::default();
        match &mut self.kind {
            Kind::RowNumber => ints(
                rows()
                    .map(|(row, p)| row - parts.of(marks, p.0).0.from + 1)
                    .collect(),
            ),
            Kind::Rank => ints(
                rows()
                    .map(|(_, p)| marks.group(p.1).from - parts.of(marks, p.0).0.from + 1)
                    .collect(),
            ),
            Kind::DenseRank => ints(
                rows()
                    .map(|(_, p)| p.1 - parts.of(marks, p.0).1 + 1)
                    .collect(),
            ),
            Kind::PercentRank => floats(
                rows()
                    .map(|(_, p)| {
                        let part = parts.of(marks, p.0).0;
                        let before = marks.group(p.1).from - part.from;
                        match part.to - part.from - 1 {
                            0 => 0.0,
                            others => before as f64 / others as f64,
                        }
                    })
                    .collect(),
            ),
            Kind::CumeDist => floats(
                rows()
                    .map(|(_, p)| {
                        let part = parts.of(marks, p.0).0;
                        let upto = marks.group(p.1).to - part.from;
                        upto as f64 / (part.to - part.from) as f64
                    })
                    .collect(),
            ),
            Kind::Ntile(told, buckets) => {
                let mut out = Vec::with_capacity(n);
                let mut bits = Bitmap::all_set(0);
                let mut error = None;
                for (row, p) in rows() {
                    let part = parts.of(marks, p.0).0;
                    match buckets.next(p.0, part, || view.told(told, row)) {
                        Ok(b) => {
                            bits.push(b.is_some());
                            out.push(b.unwrap_or(0) as i32);
                        }
                        Err(e) => {
                            error = Some((out.len(), e));
                            break;
                        }
                    }
                }
                let mut c = whole(ty, Values::I32(out));
                c.validity = (!bits.all()).then_some(bits);
                Ok((c, error))
            }
            Kind::Shift {
                ahead,
                value,
                by,
                or,
            } => {
                let mut taken = Taken::new(view, *value, *or, n);
                for (row, p) in rows() {
                    let by = match view.told(by, row) {
                        Ok(by) => by.map(|by| if *ahead { by } else { -by }),
                        Err(e) => return taken.failed(ty, e),
                    };
                    let part = parts.of(marks, p.0).0;
                    let from = by.map(|by| row + by);
                    let step = match from {
                        None => taken.null(),
                        Some(from) if (part.from..part.to).contains(&from) => taken.row(from),
                        Some(_) => taken.other(row),
                    };
                    if let Err(e) = step {
                        return taken.failed(ty, e);
                    }
                }
                taken.done(ty)
            }
            Kind::InFrame(which, value) => {
                let mut taken = Taken::new(view, *value, None, n);
                for (i, (row, _)) in rows().enumerate() {
                    let k = chunk.frame(i);
                    let (f, hole) = (chunk.frames[k], chunk.holes.get(k));
                    let from = match which {
                        Which::First => nth(f, hole, 0),
                        Which::Last => last(f, hole),
                        Which::Nth(told) => match view.told(told, row) {
                            Ok(None) => None,
                            Ok(Some(k @ 1..)) => nth(f, hole, k - 1),
                            Ok(Some(_)) => {
                                let state = SqlState::InvalidArgumentForNthValue;
                                return taken.failed(ty, refused(state, "nth_value"));
                            }
                            Err(e) => return taken.failed(ty, e),
                        },
                    };
                    let step = match from {
                        Some(from) => taken.row(from),
                        None => taken.null(),
                    };
                    if let Err(e) = step {
                        return taken.failed(ty, e);
                    }
                }
                taken.done(ty)
            }
            Kind::Aggregate {
                framed,
                arg,
                second,
                mask,
            } => {
                // The first frame with a row that has no value fails.
                let all = [*arg, *second, *mask].into_iter().flatten();
                let mut frames = &chunk.frames[..];
                let mut bad = None;
                for a in all.filter(|a| !view.args.good(*a)) {
                    let found = frames.iter().enumerate().find_map(|(k, f)| {
                        let e = bad_in(view.args, a, *f, chunk.holes.get(k))?;
                        Some((k, e.clone()))
                    });
                    if let Some((k, e)) = found {
                        frames = &frames[..k];
                        bad = Some((k, e));
                    }
                }
                let reads = Reads {
                    arg: arg.map(|a| view.column(a)),
                    second: second.map(|a| view.column(a)),
                    mask: mask.map(|a| view.column(a)),
                    base: view.base,
                };
                let holes = &chunk.holes[..frames.len().min(chunk.holes.len())];
                let (c, error) = framed.run(&reads, frames, holes, cx, work)?;
                let error = error.or(bad);
                if chunk.of.is_empty() {
                    return Ok((c, error));
                }
                let good = c.len() as u32;
                let rows = chunk.of.partition_point(|&k| k < good);
                let error = error.map(|(_, e)| (rows, e));
                if good as usize == rows && error.is_none() {
                    return Ok((c, None));
                }
                work.grow(c.gather_bytes(&chunk.of[..rows]))?;
                Ok((c.gather(&chunk.of[..rows]), error))
            }
        }
    }
}

/// The partition asked for last.
#[derive(Default)]
struct Parts(Option<(i64, Span, i64)>);

impl Parts {
    /// Partition `p` and the number of its first group.
    #[inline]
    fn of(&mut self, marks: &Marks, p: i64) -> (Span, i64) {
        match self.0 {
            Some((at, span, group)) if at == p => (span, group),
            _ => {
                let (span, group) = (marks.part(p), marks.groups_of(p).from);
                self.0 = Some((p, span, group));
                (span, group)
            }
        }
    }
}

fn whole(ty: SqlType, values: Values) -> Column {
    Column {
        ty,
        values,
        validity: None,
        charge: None,
    }
}
