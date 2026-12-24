//! Aggregate transition states, one value per group in a plain vector,
//! updated a batch at a time, and their final functions, as Postgres 17
//! defines each aggregate (`pg_aggregate`): `int4_sum`, `int8_avg_accum`
//! (an `int128` sum), `float8pl`, `float8_accum` (Youngs-Cramer, with its
//! overflow check), `numeric_avg_accum`, `int4larger` and the like (a tie
//! keeps the newer value), `booland_statefunc`.

use super::accum::float8_accum;
use super::pick::Pick;
use super::spans::{self, Span};
use super::spread::Spread;
use super::vectors::Sums;
use crate::batch::{Bitmap, Column, Values};
use crate::error::{ExecError, Result};
use crate::expr::AggFunc;
use crate::expr::BinaryOp;
use crate::scalar::{numeric, ops};
use crate::types::{Numeric, SqlType, TypeKind};

/// What an integer accumulator gives at the end.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum IntOut {
    /// `sum` of `smallint` or `integer`: `bigint`.
    Int8,
    /// `sum` of `bigint`: `numeric`.
    Numeric,
    /// `avg` of an integer: `numeric`, sum over count.
    Avg,
}

/// One aggregate's state for every group.
pub(super) enum State {
    /// `count(*)` (`star`) or `count(x)`.
    Count { star: bool, n: Vec<i64> },
    /// Integer `sum` and `avg`.
    Int {
        out: IntOut,
        sum: Vec<i128>,
        n: Vec<i64>,
    },
    /// `sum(float8)`: `float8pl` from the first value.
    FloatSum { sum: Vec<f64>, n: Vec<i64> },
    /// `sum(float4)`: `float4pl`, each step rounded to `real`.
    Float4Sum { sum: Vec<f32>, n: Vec<i64> },
    /// `avg(float8)` and `avg(float4)`: `float8_accum`'s `N`, `Sx`, `Sxx`.
    FloatAvg {
        n: Vec<f64>,
        sx: Vec<f64>,
        sxx: Vec<f64>,
    },
    /// `numeric` `sum` (`avg` false) and `avg`.
    Num {
        avg: bool,
        sum: Vec<Numeric>,
        n: Vec<i64>,
    },
    /// `sum` and `avg` (`avg` true) of `interval`.
    Spans { avg: bool, v: Vec<Span> },
    /// `sum` and `avg` of `vector`.
    Vectors(Sums),
    /// `min`, `max` and `any_value`.
    Pick(Pick),
    /// `bool_and` (`and` true) and `bool_or`: 0 no value, 1 false, 2 true.
    Bool { and: bool, v: Vec<u8> },
    /// `bit_and`, `bit_or` and `bit_xor` of integers; `None` is no value.
    Bits(AggFunc, Vec<Option<i64>>),
    /// Variances and regressions.
    Spread(Spread),
    /// Nothing: every value is gathered.
    None,
}

impl State {
    /// The state for `func` over an argument of type `arg`.
    pub(super) fn new(func: AggFunc, arg: Option<SqlType>) -> Result<State> {
        use TypeKind as T;
        let kind = arg.map(|t| t.kind);
        Ok(match (func, kind) {
            (AggFunc::CountStar, _) => State::Count {
                star: true,
                n: Vec::new(),
            },
            (AggFunc::Count, _) => State::Count {
                star: false,
                n: Vec::new(),
            },
            (AggFunc::Sum | AggFunc::Avg, Some(T::Int2 | T::Int4 | T::Int8)) => State::Int {
                out: match (func, kind) {
                    (AggFunc::Avg, _) => IntOut::Avg,
                    (_, Some(T::Int8)) => IntOut::Numeric,
                    _ => IntOut::Int8,
                },
                sum: Vec::new(),
                n: Vec::new(),
            },
            (AggFunc::Sum, Some(T::Float4)) => State::Float4Sum {
                sum: Vec::new(),
                n: Vec::new(),
            },
            (AggFunc::Sum, Some(T::Float8)) => State::FloatSum {
                sum: Vec::new(),
                n: Vec::new(),
            },
            (AggFunc::Avg, Some(T::Float4 | T::Float8)) => State::FloatAvg {
                n: Vec::new(),
                sx: Vec::new(),
                sxx: Vec::new(),
            },
            (AggFunc::Sum | AggFunc::Avg, Some(T::Numeric)) => State::Num {
                avg: func == AggFunc::Avg,
                sum: Vec::new(),
                n: Vec::new(),
            },
            (AggFunc::Sum | AggFunc::Avg, Some(T::Interval)) => State::Spans {
                avg: func == AggFunc::Avg,
                v: Vec::new(),
            },
            (AggFunc::Sum | AggFunc::Avg, Some(T::Vector)) => {
                State::Vectors(Sums::new(func == AggFunc::Avg))
            }
            (AggFunc::Sum, Some(k @ T::Money))
            | (AggFunc::Min | AggFunc::Max | AggFunc::AnyValue, Some(k)) => {
                State::Pick(Pick::new(func, k).ok_or_else(|| unsupported(func, arg))?)
            }
            (AggFunc::BoolAnd | AggFunc::BoolOr, Some(T::Bool)) => State::Bool {
                and: func == AggFunc::BoolAnd,
                v: Vec::new(),
            },
            (
                AggFunc::BitAnd | AggFunc::BitOr | AggFunc::BitXor,
                Some(T::Int2 | T::Int4 | T::Int8),
            ) => State::Bits(func, Vec::new()),
            (
                AggFunc::ArrayAgg | AggFunc::StringAgg | AggFunc::Json(_) | AggFunc::Ordered(_),
                Some(_),
            ) => State::None,
            (AggFunc::BitAnd | AggFunc::BitOr | AggFunc::BitXor, Some(k)) => {
                State::Pick(Pick::new(func, k).ok_or_else(|| unsupported(func, arg))?)
            }
            (_, Some(k)) => {
                State::Spread(Spread::new(func, k).ok_or_else(|| unsupported(func, arg))?)
            }
            (_, None) => return Err(unsupported(func, arg)),
        })
    }

    /// Room for `groups` groups, new ones empty.
    pub(super) fn resize(&mut self, groups: usize) {
        match self {
            State::Count { n, .. } => n.resize(groups, 0),
            State::Int { sum, n, .. } => {
                sum.resize(groups, 0);
                n.resize(groups, 0);
            }
            State::Float4Sum { sum, n } => {
                sum.resize(groups, 0.0);
                n.resize(groups, 0);
            }
            State::FloatSum { sum, n } => {
                sum.resize(groups, 0.0);
                n.resize(groups, 0);
            }
            State::FloatAvg { n, sx, sxx } => {
                n.resize(groups, 0.0);
                sx.resize(groups, 0.0);
                sxx.resize(groups, 0.0);
            }
            State::Num { sum, n, .. } => {
                sum.resize(groups, Numeric::from_i64(0));
                n.resize(groups, 0);
            }
            State::Spans { v, .. } => v.resize(groups, Span::default()),
            State::Vectors(v) => v.resize(groups),
            State::Pick(p) => p.resize(groups),
            State::Bits(_, v) => v.resize(groups, None),
            State::Spread(s) => s.resize(groups),
            State::Bool { v, .. } => v.resize(groups, 0),
            State::None => {}
        }
    }

    /// Bytes held, strings included.
    pub(super) fn bytes(&self) -> usize {
        match self {
            State::Count { n, .. } => n.capacity() * 8,
            State::Int { sum, n, .. } => sum.capacity() * 16 + n.capacity() * 8,
            State::Float4Sum { sum, n } => sum.capacity() * 4 + n.capacity() * 8,
            State::FloatSum { sum, n } => (sum.capacity() + n.capacity()) * 8,
            State::FloatAvg { n, sx, sxx } => (n.capacity() + sx.capacity() + sxx.capacity()) * 8,
            State::Num { sum, n, .. } => {
                sum.capacity() * std::mem::size_of::<Numeric>() + n.capacity() * 8
            }
            State::Spans { v, .. } => v.capacity() * size_of::<Span>(),
            State::Vectors(v) => v.bytes(),
            State::Pick(p) => p.bytes(),
            State::Bits(_, v) => v.capacity() * size_of::<Option<i64>>(),
            State::Spread(s) => s.bytes(),
            State::Bool { v, .. } => v.capacity(),
            State::None => 0,
        }
    }

    /// Folds row `r` of `arg` (none for `count(*)`), and of `second` for
    /// functions of two, into group `gid[r]` for each of `rows`. Null
    /// arguments are skipped, as for a strict transition function.
    pub(super) fn update(
        &mut self,
        arg: Option<&Column>,
        second: Option<&Column>,
        rows: &[u32],
        gid: &[u32],
    ) -> Result<()> {
        if self.update_single(arg, rows)? {
            return Ok(());
        }
        let Some(c) = arg else {
            if let State::Count { n, .. } = self {
                for &r in rows {
                    n[gid[r as usize] as usize] += 1;
                }
            }
            return Ok(());
        };
        let live = rows.iter().map(|&r| r as usize).filter(|&r| c.is_valid(r));
        match self {
            State::Count { star, n } => {
                for r in rows.iter().map(|&r| r as usize) {
                    if *star || c.is_valid(r) {
                        n[gid[r] as usize] += 1;
                    }
                }
            }
            State::Int { sum, n, .. } => {
                macro_rules! acc {
                    ($v:expr) => {
                        for r in live {
                            let g = gid[r] as usize;
                            sum[g] += i128::from($v[r]);
                            n[g] += 1;
                        }
                    };
                }
                match &c.values {
                    Values::I16(v) => acc!(v),
                    Values::I32(v) => acc!(v),
                    Values::I64(v) => acc!(v),
                    _ => return Err(mismatch(c)),
                }
            }
            State::FloatSum { sum, n } => {
                let Values::F64(v) = &c.values else {
                    return Err(mismatch(c));
                };
                for r in live {
                    let g = gid[r] as usize;
                    sum[g] = if n[g] == 0 {
                        v[r]
                    } else {
                        ops::float_arith(BinaryOp::Add, sum[g], v[r])?
                    };
                    n[g] += 1;
                }
            }
            State::Float4Sum { sum, n } => {
                let Values::F32(v) = &c.values else {
                    return Err(mismatch(c));
                };
                for r in live {
                    let g = gid[r] as usize;
                    sum[g] = if n[g] == 0 {
                        v[r]
                    } else {
                        ops::float4_arith(BinaryOp::Add, sum[g], v[r])?
                    };
                    n[g] += 1;
                }
            }
            State::FloatAvg { n, sx, sxx } => {
                macro_rules! acc {
                    ($v:expr) => {
                        for r in live {
                            let g = gid[r] as usize;
                            float8_accum(&mut n[g], &mut sx[g], &mut sxx[g], $v[r].into())?;
                        }
                    };
                }
                match &c.values {
                    Values::F32(v) => acc!(v),
                    Values::F64(v) => acc!(v),
                    _ => return Err(mismatch(c)),
                }
            }
            State::Num { sum, n, .. } => {
                let Values::Numeric(v) = &c.values else {
                    return Err(mismatch(c));
                };
                for r in live {
                    let g = gid[r] as usize;
                    sum[g] = numeric::add(sum[g], v[r])?;
                    n[g] += 1;
                }
            }
            State::Spans { v, .. } => spans::update(v, c, live, gid)?,
            State::Vectors(v) => v.update(c, live, gid)?,
            State::Pick(p) => p.update(c, live, gid)?,
            State::Bits(AggFunc::BitAnd, g) => bits(g, c, live, gid, |a, b| a & b)?,
            State::Bits(AggFunc::BitOr, g) => bits(g, c, live, gid, |a, b| a | b)?,
            State::Bits(_, g) => bits(g, c, live, gid, |a, b| a ^ b)?,
            State::Spread(s) => {
                let both = |r: &usize| second.is_none_or(|c| c.is_valid(*r));
                s.update(c, second, live.filter(both), gid)?;
            }
            State::None => return Err(mismatch(c)),
            State::Bool { and, v } => {
                let Values::Bool(b) = &c.values else {
                    return Err(mismatch(c));
                };
                for r in live {
                    let g = gid[r] as usize;
                    let x = b[r] != 0;
                    let prev = v[g];
                    let now = match prev {
                        0 => x,
                        p if *and => p == 2 && x,
                        p => p == 2 || x,
                    };
                    v[g] = if now { 2 } else { 1 };
                }
            }
        }
        Ok(())
    }

    /// The results for groups `from..to`, as a column of type `ty`.
    pub(super) fn finish(&self, from: usize, to: usize, ty: SqlType) -> Result<Column> {
        let k = to - from;
        let mut valid = Bitmap::all_set(0);
        let mut nulls = false;
        let mut flag = |ok: bool| {
            nulls |= !ok;
            valid.push(ok);
        };
        let values = match self {
            State::Count { n, .. } => {
                (from..to).for_each(|_| flag(true));
                Values::I64(n[from..to].to_vec())
            }
            State::Int { out, sum, n } => {
                (from..to).for_each(|g| flag(n[g] > 0));
                match out {
                    IntOut::Int8 => Values::I64(sum[from..to].iter().map(|&s| s as i64).collect()),
                    IntOut::Numeric => Values::Numeric(
                        sum[from..to]
                            .iter()
                            .map(|&s| Numeric {
                                mantissa: s,
                                scale: 0,
                            })
                            .collect(),
                    ),
                    IntOut::Avg => {
                        let mut v = Vec::with_capacity(k);
                        for g in from..to {
                            v.push(if n[g] == 0 {
                                Numeric::from_i64(0)
                            } else {
                                let s = Numeric {
                                    mantissa: sum[g],
                                    scale: 0,
                                };
                                numeric::div(s, Numeric::from_i64(n[g]))?
                            });
                        }
                        Values::Numeric(v)
                    }
                }
            }
            State::Float4Sum { sum, n } => {
                (from..to).for_each(|g| flag(n[g] > 0));
                Values::F32(sum[from..to].to_vec())
            }
            State::FloatSum { sum, n } => {
                (from..to).for_each(|g| flag(n[g] > 0));
                Values::F64(sum[from..to].to_vec())
            }
            State::FloatAvg { n, sx, .. } => {
                (from..to).for_each(|g| flag(n[g] > 0.0));
                Values::F64(
                    (from..to)
                        .map(|g| if n[g] > 0.0 { sx[g] / n[g] } else { 0.0 })
                        .collect(),
                )
            }
            State::Num { avg, sum, n } => {
                let mut v = Vec::with_capacity(k);
                for g in from..to {
                    flag(n[g] > 0);
                    v.push(if *avg && n[g] > 0 {
                        numeric::div(sum[g], Numeric::from_i64(n[g]))?
                    } else {
                        sum[g]
                    });
                }
                Values::Numeric(v)
            }
            State::Spans { avg, v } => {
                Values::Interval(spans::finish(&v[from..to], *avg, &mut flag)?)
            }
            State::Vectors(v) => v.finish(from, to, &mut flag)?,
            State::Pick(p) => p.finish(from, to, ty, &mut flag)?,
            State::Bits(_, v) => {
                let v = &v[from..to];
                v.iter().for_each(|x| flag(x.is_some()));
                super::pick::integers(v.iter().map(|x| x.unwrap_or(0)), ty)
            }
            State::Spread(s) => s.finish(from, to, &mut flag)?,
            State::None => return Err(ExecError::unsupported("values that were not gathered")),
            State::Bool { v, .. } => {
                (from..to).for_each(|g| flag(v[g] != 0));
                Values::Bool(v[from..to].iter().map(|&x| u8::from(x == 2)).collect())
            }
        };
        Ok(Column {
            ty,
            values,
            validity: nulls.then_some(valid),
            charge: None,
        })
    }
}

fn unsupported(func: AggFunc, arg: Option<SqlType>) -> ExecError {
    ExecError::unsupported(match arg {
        Some(t) => format!("aggregate {func:?}({t})"),
        None => format!("aggregate {func:?}"),
    })
}

pub(super) fn mismatch(c: &Column) -> ExecError {
    ExecError::unsupported(format!("aggregate over a {} column", c.ty))
}

/// Combines each value of `c` on `rows` into its group's.
fn bits(
    groups: &mut [Option<i64>],
    c: &Column,
    rows: impl Iterator<Item = usize>,
    gid: &[u32],
    op: impl Fn(i64, i64) -> i64,
) -> Result<()> {
    macro_rules! all {
        ($v:expr) => {
            for r in rows {
                let (g, x) = (&mut groups[gid[r] as usize], i64::from($v[r]));
                *g = Some(g.map_or(x, |y| op(y, x)));
            }
        };
    }
    match &c.values {
        Values::I16(v) => all!(v),
        Values::I32(v) => all!(v),
        Values::I64(v) => all!(v),
        _ => return Err(mismatch(c)),
    }
    Ok(())
}
