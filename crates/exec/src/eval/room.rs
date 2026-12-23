//! Room for a computed string column in the query's memory budget. A
//! column's text is seldom longer than what it is computed from, but
//! `char(n)` pads a byte to `n`: a large column is reserved before it is
//! built, and holds its reservation until it is dropped.

use super::{Val, eval};
use crate::batch::{Batch, Charge, Sel};
use crate::error::Result;
use crate::expr::Expr;
use crate::memory::{MemoryBudget, Reservation};
use crate::scalar::eval::Env;
use crate::types::Datum;

/// A column's bytes that are not counted, so that ordinary batches need no
/// reservation: 128 bytes a row.
pub(crate) const FREE: usize = 256 << 10;

/// The memory of values kept while others are computed, or a function of
/// them runs.
pub(crate) struct Held<'a> {
    room: Room<'a>,
    bytes: usize,
}

impl<'a> Held<'a> {
    pub(crate) fn new(budget: Option<&'a MemoryBudget>) -> Held<'a> {
        Held {
            room: Room::new(budget),
            bytes: 0,
        }
    }

    /// Counts `d` too, or fails with `53200`.
    #[inline]
    pub(crate) fn keep(&mut self, d: &Datum) -> Result<()> {
        let Some(b) = d.bytes() else {
            return Ok(());
        };
        self.bytes += b.len();
        self.room.fit(self.bytes)
    }
}

/// The reservation of one column while it is built.
#[derive(Debug)]
pub(crate) struct Room<'a> {
    budget: Option<&'a MemoryBudget>,
    held: Option<Reservation>,
}

impl<'a> Room<'a> {
    /// Room in `budget`; without one nothing is counted.
    pub(crate) fn new(budget: Option<&'a MemoryBudget>) -> Room<'a> {
        Room { budget, held: None }
    }

    /// The same for something that has `held` already.
    pub(crate) fn of(budget: Option<&'a MemoryBudget>, held: Option<Reservation>) -> Room<'a> {
        Room { budget, held }
    }

    /// Makes room for a buffer that has grown to `bytes`, or fails with
    /// `53200`: in powers of two, as such a buffer grows.
    #[inline]
    pub(crate) fn grow(&mut self, bytes: usize) -> Result<()> {
        if bytes <= FREE {
            return Ok(());
        }
        match &self.held {
            Some(held) if bytes <= held.bytes() => Ok(()),
            _ => self.fit(bytes.checked_next_power_of_two().unwrap_or(bytes)),
        }
    }

    /// Makes room for `bytes` in all, or fails with `53200`.
    pub(crate) fn fit(&mut self, bytes: usize) -> Result<()> {
        let (Some(budget), true) = (self.budget, bytes > FREE) else {
            return Ok(());
        };
        let held = self.held.get_or_insert_with(|| budget.reservation());
        if bytes > held.bytes() {
            held.resize(bytes)?;
        }
        Ok(())
    }

    /// The reservation of `bytes` more, for something else in the same
    /// budget.
    pub(crate) fn beside(&self, bytes: usize) -> Result<Option<Reservation>> {
        let mut other = Room::new(self.budget);
        other.fit(bytes)?;
        Ok(other.held)
    }

    /// The budget, if there is one.
    pub(crate) fn budget(&self) -> Option<&'a MemoryBudget> {
        self.budget
    }

    /// The reservation, for a buffer that is kept.
    pub(crate) fn held(self) -> Option<Reservation> {
        self.held
    }

    /// The reservation, for the finished column to hold.
    pub(crate) fn charge(self) -> Option<Charge> {
        self.held.map(Charge::new)
    }
}

/// One argument's value, counted in `held` if it is a constant.
pub(super) fn operand<'b>(
    e: &Expr,
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'_>,
    held: &mut Held<'_>,
) -> Result<Val<'b>> {
    let v = eval(e, batch, sel, env)?;
    if let Val::Const(d, _) = &v {
        held.keep(d)?;
    }
    Ok(v)
}

/// The values of a call's arguments, and the memory the constants among them
/// hold; a column holds its own.
pub(super) fn operands<'b, 'e>(
    args: &[Expr],
    batch: &'b Batch,
    sel: Sel<'_>,
    env: &Env<'e>,
) -> Result<(Vec<Val<'b>>, Held<'e>)> {
    let mut held = Held::new(env.budget);
    let mut vals = Vec::with_capacity(args.len());
    for a in args {
        vals.push(operand(a, batch, sel, env, &mut held)?);
    }
    Ok((vals, held))
}
