//! `generate_series`.

use super::{Args, Gen};
use crate::batch::{Column, Values};
use crate::error::{ExecError, Result, SqlState};
use crate::scalar::eval::Env;
use crate::scalar::numeric;
use crate::scalar::timestamptz::{Named, add, zone_named};
use crate::scalar::tz::Zone;
use crate::types::{Datum, Interval, Numeric, TypeKind};

fn invalid(message: &str) -> ExecError {
    ExecError::new(SqlState::InvalidParameterValue, message)
}

fn zero_step() -> ExecError {
    invalid("step size cannot equal zero")
}

/// Integers a fixed step apart, or times that are.
#[derive(Debug)]
pub(crate) struct Ints {
    next: i64,
    step: i64,
    left: u128,
}

impl Ints {
    pub(super) fn new(args: Args<'_>) -> Result<Ints> {
        let int = |i: usize| match args.get(i) {
            Datum::Int4(v) => i64::from(v),
            Datum::Int8(v) => v,
            _ => 0,
        };
        let step = if args.columns.len() == 3 { int(2) } else { 1 };
        Ints::of(int(0), int(1), step)
    }

    /// `start`, and so on by `step` as far as `stop`.
    pub(super) fn of(start: i64, stop: i64, step: i64) -> Result<Ints> {
        if step == 0 {
            return Err(zero_step());
        }
        let span = i128::from(stop) - i128::from(start);
        let left = if span != 0 && (span > 0) != (step > 0) {
            0
        } else {
            (span / i128::from(step)).unsigned_abs() + 1
        };
        Ok(Ints {
            next: start,
            step,
            left,
        })
    }

    pub(super) fn fill(&mut self, out: &mut Column, room: usize) -> usize {
        let n = u128::min(self.left, room as u128) as usize;
        let (next, step) = (self.next, self.step);
        match &mut out.values {
            // Every value is in range, so wrapping arithmetic is exact.
            Values::I32(v) => {
                let (next, step) = (next as i32, step as i32);
                v.extend((0..n as i32).map(|i| next.wrapping_add(i.wrapping_mul(step))));
            }
            Values::I64(v) => {
                v.extend((0..n as i64).map(|i| next.wrapping_add(i.wrapping_mul(step))));
            }
            _ => unreachable!("a series of integers or times"),
        }
        super::items::valid(out);
        self.next = next.wrapping_add(step.wrapping_mul(n as i64));
        self.left -= n as u128;
        n
    }
}

/// Numerics a fixed step apart.
#[derive(Debug)]
pub(crate) struct Numbers {
    /// Failed if the next would have too many digits.
    next: Result<Numeric>,
    stop: Numeric,
    step: Numeric,
}

impl Numbers {
    pub(super) fn new(args: Args<'_>) -> Result<Numbers> {
        let number = |i: usize, what: &str| match args.get(i) {
            Datum::Numeric(n) if n.is_nan() => Err(invalid(&format!("{what} cannot be NaN"))),
            Datum::Numeric(n) if n.is_special() => {
                Err(invalid(&format!("{what} cannot be infinity")))
            }
            Datum::Numeric(n) => Ok(n),
            _ => Ok(Numeric::default()),
        };
        let (start, stop) = (number(0, "start value")?, number(1, "stop value")?);
        let step = match args.columns.len() {
            3 => number(2, "step size")?,
            _ => Numeric::from_i64(1),
        };
        if step.mantissa == 0 {
            return Err(zero_step());
        }
        Ok(Numbers {
            next: Ok(start),
            stop,
            step,
        })
    }

    pub(super) fn fill(
        &mut self,
        out: &mut Column,
        room: usize,
        failed: &mut Option<ExecError>,
    ) -> usize {
        let Values::Numeric(v) = &mut out.values else {
            unreachable!("a series of numerics")
        };
        let before = v.len();
        while v.len() - before < room {
            let next = match &self.next {
                Ok(n) => *n,
                Err(e) => {
                    *failed = Some(e.clone());
                    break;
                }
            };
            let order = numeric::cmp(next, self.stop);
            if order.is_ne() && order.is_gt() == (self.step.mantissa > 0) {
                break;
            }
            v.push(next);
            self.next = numeric::add(next, self.step);
        }
        let n = v.len() - before;
        super::items::valid(out);
        n
    }
}

/// Times a step apart that months, or a zone's days, may make uneven.
#[derive(Debug)]
pub(crate) struct Times {
    next: i64,
    stop: i64,
    step: Interval,
    zone: Option<Zone>,
}

/// The series of a `timestamp` or `timestamptz`, whose arguments these are.
pub(super) fn times(kind: TypeKind, args: Args<'_>, env: &Env<'_>) -> Result<Gen> {
    let time = |i: usize| match args.get(i) {
        Datum::Timestamp(t) | Datum::TimestampTz(t) => t,
        _ => 0,
    };
    let (start, stop) = (time(0), time(1));
    let step = match args.get(2) {
        Datum::Interval(v) => v,
        _ => Interval::default(),
    };
    let zone = match kind {
        TypeKind::Timestamp => None,
        _ if args.columns.len() == 4 => {
            Some(match zone_named(args.columns[3].values.bytes(args.row))? {
                Named::Zone(zone) | Named::Dynamic(zone, _) => zone,
                Named::Fixed(east) => Zone::fixed(-east)
                    .ok_or_else(|| ExecError::unsupported("this time zone abbreviation"))?,
            })
        }
        _ => Some(env.style.zone.clone()),
    };
    if step.span() == 0 {
        return Err(zero_step());
    }
    if !step.is_finite() {
        return Err(invalid("step size cannot be infinite"));
    }
    // Every day of a `timestamp` has 24 hours. The series ends within range
    // if the step past its end does.
    let even = step.months == 0 && (step.days == 0 || zone.is_none());
    let micros = i64::try_from(step.span()).ok();
    if even
        && let Some(micros) = micros
        && add(start, Interval::default(), None).is_ok_and(is_finite)
        && add(stop, step, zone.as_ref()).is_ok_and(is_finite)
    {
        return Ints::of(start, stop, micros).map(Gen::Ints);
    }
    Ok(Gen::Times(Times {
        next: start,
        stop,
        step,
        zone,
    }))
}

fn is_finite(t: i64) -> bool {
    t != i64::MIN && t != i64::MAX
}

impl Times {
    pub(super) fn fill(
        &mut self,
        out: &mut Column,
        room: usize,
        failed: &mut Option<ExecError>,
    ) -> usize {
        let Values::I64(v) = &mut out.values else {
            unreachable!("a series of times")
        };
        let before = v.len();
        let up = self.step.span() > 0;
        while v.len() - before < room {
            let past = if up {
                self.next > self.stop
            } else {
                self.next < self.stop
            };
            if past {
                break;
            }
            // Postgres computes the next before it gives this one.
            match add(self.next, self.step, self.zone.as_ref()) {
                Ok(next) => v.push(std::mem::replace(&mut self.next, next)),
                Err(e) => {
                    *failed = Some(e);
                    break;
                }
            }
        }
        let n = v.len() - before;
        super::items::valid(out);
        n
    }
}
