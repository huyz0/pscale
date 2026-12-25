//! `in_range`: whether a value is within a distance of another, for frames that count in the
//! key's values (Postgres's `in_range` support functions).

use std::cmp::Ordering;

use crate::batch::{Column, Values};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::{datetime, interval, numeric, ops, timestamptz};
use crate::types::{Datum, Interval, Numeric, TimeTz, TypeKind, float8_cmp};

/// What is asked: is `val <= base ± offset` (`less`) or `val >= base ± offset`?
#[derive(Clone, Copy)]
pub(super) struct Ask<'a> {
    pub(super) offset: &'a Datum,
    /// The offset is taken away.
    pub(super) sub: bool,
    pub(super) less: bool,
}

impl Ask<'_> {
    fn of(&self, o: Ordering) -> bool {
        if self.less { o.is_le() } else { o.is_ge() }
    }

    /// The answer where the bound is past what its type holds.
    fn beyond(&self) -> bool {
        self.less != self.sub
    }
}

fn invalid() -> ExecError {
    ExecError::new(
        SqlState::InvalidPrecedingOrFollowingSize,
        "invalid preceding or following size in window function",
    )
}

/// The answer for rows `val` and `base` of `key`, neither null.
pub(super) fn in_range(
    key: &Column,
    val: usize,
    base: usize,
    ask: Ask<'_>,
    env: &Env<'_>,
) -> Result<bool> {
    let ints = |v: i64, b: i64| {
        let by = ops::int_value(ask.offset).ok_or_else(unfit)?;
        if by < 0 {
            return Err(invalid());
        }
        let by = i128::from(if ask.sub { -by } else { by });
        Ok(ask.of(i128::from(v).cmp(&(i128::from(b) + by))))
    };
    match (&key.values, ask.offset, key.ty.kind) {
        (Values::I32(v), Datum::Interval(by), _) => {
            let of = |days| datetime::date_to_timestamp(days);
            stamps(of(v[val])?, of(v[base])?, *by, ask, env, false)
        }
        (Values::I64(v), Datum::Interval(by), TypeKind::Time) => {
            if by.micros < 0 {
                return Err(invalid());
            }
            Ok(match clock(v[base], by.micros, ask.sub) {
                Some(sum) => ask.of(v[val].cmp(&sum)),
                None => ask.beyond(),
            })
        }
        (Values::I64(v), Datum::Interval(by), kind) => {
            let zoned = kind == TypeKind::TimestampTz;
            stamps(v[val], v[base], *by, ask, env, zoned)
        }
        (Values::U128(v), Datum::Interval(by), TypeKind::TimeTz) => {
            if by.micros < 0 {
                return Err(invalid());
            }
            let base = TimeTz::from_key(v[base]);
            Ok(match clock(base.micros, by.micros, ask.sub) {
                Some(micros) => ask.of(v[val].cmp(&TimeTz { micros, ..base }.key())),
                None => ask.beyond(),
            })
        }
        (Values::Interval(v), Datum::Interval(by), _) => {
            if by.span() < 0 {
                return Err(invalid());
            }
            let b = v[base];
            if *by == Interval::INFINITY && !b.is_finite() && (b.span() > 0) == ask.sub {
                return Ok(true);
            }
            let sum = match ask.sub {
                true => interval::sub(b, *by)?,
                false => interval::add(b, *by)?,
            };
            Ok(ask.of(v[val].span().cmp(&sum.span())))
        }
        (Values::I16(v), ..) => ints(v[val].into(), v[base].into()),
        (Values::I32(v), ..) => ints(v[val].into(), v[base].into()),
        (Values::I64(v), ..) => ints(v[val], v[base]),
        (Values::F32(v), Datum::Float8(by), _) => floats(v[val].into(), v[base].into(), *by, ask),
        (Values::F64(v), Datum::Float8(by), _) => floats(v[val], v[base], *by, ask),
        (Values::Numeric(v), Datum::Numeric(by), _) => numerics(v[val], v[base], *by, ask),
        _ => Err(unfit()),
    }
}

fn unfit() -> ExecError {
    ExecError::unsupported("a frame's distance between values of this type")
}

/// A time of day moved by `by`, past midnight too; none past what a number holds.
fn clock(base: i64, by: i64, sub: bool) -> Option<i64> {
    base.checked_add(if sub { -by } else { by })
}

fn stamps(
    val: i64,
    base: i64,
    by: Interval,
    ask: Ask<'_>,
    env: &Env<'_>,
    zoned: bool,
) -> Result<bool> {
    if by.span() < 0 {
        return Err(invalid());
    }
    // What `base ± by` has no answer for is all in the frame.
    let end = if ask.sub { i64::MAX } else { i64::MIN };
    if by == Interval::INFINITY && base == end {
        return Ok(true);
    }
    let zone = zoned.then_some(&env.style.zone);
    let sum = match ask.sub {
        true => timestamptz::sub(base, by, zone)?,
        false => timestamptz::add(base, by, zone)?,
    };
    Ok(ask.of(val.cmp(&sum)))
}

fn floats(val: f64, base: f64, by: f64, ask: Ask<'_>) -> Result<bool> {
    if by.is_nan() || by < 0.0 {
        return Err(invalid());
    }
    if val.is_nan() || base.is_nan() {
        // The distance changes nothing.
        return Ok(ask.of(float8_cmp(val, base)));
    }
    if by.is_infinite() && base.is_infinite() && (base > 0.0) == ask.sub {
        return Ok(true);
    }
    let sum = if ask.sub { base - by } else { base + by };
    Ok(ask.of(float8_cmp(val, sum)))
}

fn numerics(val: Numeric, base: Numeric, by: Numeric, ask: Ask<'_>) -> Result<bool> {
    if by.is_nan() || by.mantissa < 0 {
        return Err(invalid());
    }
    if val.is_nan() || base.is_nan() {
        return Ok(ask.of(numeric::cmp(val, base)));
    }
    if by.is_special() && base.is_special() && (base.mantissa > 0) == ask.sub {
        return Ok(true);
    }
    let sum = match ask.sub {
        true => numeric::sub(base, by)?,
        false => numeric::add(base, by)?,
    };
    Ok(ask.of(numeric::cmp(val, sum)))
}
