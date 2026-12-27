//! The columns of a scanned table that the plan holds to one value each: what tells the partition of a
//! [divided](TableRef::is_divided) one.

use super::{IndexRef, KeyBound, KeyPart, PhysicalPlan, Query, TableRef};
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::types::Datum;

/// Such a column and its value, or null.
pub type Pin = (usize, Datum);

/// Why a column has one value.
enum Why<'e> {
    /// It equals this.
    Is(&'e Expr),
    /// It lies between these, which may be the same.
    Between(&'e Expr, &'e Expr),
    IsNull,
}

/// What a scan says of its columns, none of it computed: a subquery that does something runs only if a value
/// that matters comes of it.
#[derive(Default)]
pub(crate) struct Pins<'e>(Vec<(usize, Why<'e>)>);

impl<'e> Pins<'e> {
    /// Adds what holds where `filter` is true.
    pub(crate) fn of_filter(&mut self, filter: &'e Expr) {
        match filter {
            Expr::And(all) => all.iter().for_each(|e| self.of_filter(e)),
            Expr::Binary {
                op: BinaryOp::Eq,
                left,
                right,
            } => {
                if let (Expr::Column(c), e) | (e, Expr::Column(c)) = (&**left, &**right) {
                    self.0.push((*c, Why::Is(e)));
                }
            }
            Expr::Unary {
                op: UnaryOp::IsNull,
                arg,
            } => {
                if let Expr::Column(c) = **arg {
                    self.0.push((c, Why::IsNull));
                }
            }
            _ => {}
        }
    }

    /// Adds what holds in a range of `index`.
    pub(crate) fn of_range(
        &mut self,
        index: &IndexRef,
        (lo, hi): (Option<&'e KeyBound>, Option<&'e KeyBound>),
    ) {
        let (Some(lo), Some(hi)) = (lo, hi) else {
            return;
        };
        for (c, (l, h)) in index.columns.iter().zip(lo.values.iter().zip(&hi.values)) {
            if l != h {
                // Those behind it are held only if these turn out to be the same.
                self.0.push((*c, Why::Between(l, h)));
                return;
            }
            self.0.push((*c, Why::Is(l)));
        }
    }

    /// Adds what holds of what a look for keys of `index` finds.
    pub(crate) fn of_keys(&mut self, index: &IndexRef, key: &'e [KeyPart]) {
        for (c, part) in index.columns.iter().zip(key) {
            if let KeyPart::One(e) = part {
                self.0.push((*c, Why::Is(e)));
            }
        }
    }

    /// All of them.
    fn all(&self, value: &impl Fn(&Expr) -> Option<Datum>) -> Vec<Pin> {
        let mut columns: Vec<usize> = self.0.iter().map(|(c, _)| *c).collect();
        columns.sort_unstable();
        columns.dedup();
        let of = |c| Some((c, self.get(c, value)?));
        columns.into_iter().filter_map(of).collect()
    }

    /// The one value of each of `columns`, if they have one each. Nothing is computed if one says nothing.
    pub(crate) fn of(
        &self,
        columns: &[usize],
        value: &impl Fn(&Expr) -> Option<Datum>,
    ) -> Option<Vec<Datum>> {
        let is_there = |c: &usize| self.0.iter().any(|(of, _)| of == c);
        let all = columns.iter().all(is_there);
        all.then(|| columns.iter().map(|c| self.get(*c, value)).collect())?
    }

    /// The one value of `column`, or null, if it has one. `value` knows what an expression that reads no row
    /// gives, if that can be said.
    fn get(&self, column: usize, value: &impl Fn(&Expr) -> Option<Datum>) -> Option<Datum> {
        // Nothing equals null, so that is no value of the column.
        let some = |e: &Expr| value(e).filter(|v| !v.is_null());
        let of = self.0.iter().filter(|(c, _)| *c == column);
        of.map(|(_, why)| why).find_map(|why| match why {
            Why::Is(e) => some(e),
            Why::Between(l, h) => some(l).filter(|v| some(h).as_ref() == Some(v)),
            Why::IsNull => Some(Datum::Null),
        })
    }
}

impl PhysicalPlan {
    /// The table that this scans, if it is a scan, and what it holds to one value.
    fn pins(&self) -> Option<(&TableRef, Pins<'_>)> {
        let mut out = Pins::default();
        let (table, filter) = match self {
            PhysicalPlan::SeqScan { table, filter, .. } => (table, filter),
            PhysicalPlan::IndexScan {
                table,
                index,
                lo,
                hi,
                filter,
                ..
            } => {
                out.of_range(index, (lo.as_ref(), hi.as_ref()));
                (table, filter)
            }
            PhysicalPlan::IndexProbe {
                table,
                index,
                key,
                filter,
                ..
            } => {
                out.of_keys(index, key);
                (table, filter)
            }
            PhysicalPlan::PkGet {
                table, key, filter, ..
            } => {
                let all = table.primary_key.iter().zip(key);
                out.0.extend(all.map(|(c, e)| (*c, Why::Is(e))));
                (table, filter)
            }
            _ => return None,
        };
        if let Some(f) = filter {
            out.of_filter(f);
        }
        Some((table, out))
    }
}

/// The one value that each of `columns` has in all rows of `scan`, if they have one each. `value` knows what
/// an expression that reads no row gives, if that can be said.
pub fn held(
    scan: &PhysicalPlan,
    columns: &[usize],
    value: impl Fn(&Expr) -> Option<Datum>,
) -> Option<Vec<Datum>> {
    let (_, pins) = scan.pins()?;
    pins.of(columns, &value)
}

/// Whether they have, whatever it is.
pub fn is_held(scan: &PhysicalPlan, columns: &[usize]) -> bool {
    let some = |e: &Expr| {
        let mut of_row = e.is_volatile();
        e.visit(&mut |e| of_row |= matches!(e, Expr::Column(_) | Expr::Subplan { .. }));
        // Another for each expression, as two may be the ends of a range.
        (!of_row).then(|| match e {
            Expr::Literal { value, .. } => value.clone(),
            e => Datum::Text(format!("{e:?}").into()),
        })
    };
    held(scan, columns, some).is_some()
}

impl Query {
    /// What the scan of table `id` holds to one value, by constants and by parameters, which `param` knows
    /// by their numbers from 1. None if there is no such scan, or more than one.
    pub fn pins(&self, id: u64, param: impl Fn(usize) -> Option<Datum>) -> Option<Vec<Pin>> {
        let value = |e: &Expr| match e {
            Expr::Literal { value, .. } => Some(value.clone()),
            Expr::Param { index, .. } => param(*index as usize),
            _ => None,
        };
        let mut found = None;
        let init = self.init.iter().flat_map(super::InitValue::plans);
        let mut left: Vec<&PhysicalPlan> = init.chain([&self.root]).collect();
        while let Some(plan) = left.pop() {
            if let Some((_, pins)) = plan.pins().filter(|(t, _)| t.id == id)
                && found.replace(pins.all(&value)).is_some()
            {
                return None;
            }
            left.extend(plan.children());
        }
        found
    }
}
