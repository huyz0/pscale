//! The columns of a scanned table that the plan holds to one value each: what tells the partition of a
//! [divided](TableRef::is_divided) one.

use super::{IndexRef, KeyBound, KeyPart, PhysicalPlan, Query, TableRef};
use crate::expr::{BinaryOp, Expr, UnaryOp};
use crate::types::Datum;

/// Such a column and its value, or null.
pub type Pin = (usize, Datum);

impl Expr {
    /// Adds the columns that this holds to one value where it is true. `value` knows what an expression
    /// that reads no row gives, if that can be said.
    pub(crate) fn pins(&self, value: &impl Fn(&Expr) -> Option<Datum>, out: &mut Vec<Pin>) {
        match self {
            Expr::And(all) => all.iter().for_each(|e| e.pins(value, out)),
            Expr::Binary {
                op: BinaryOp::Eq,
                left,
                right,
            } => {
                let of = match (&**left, &**right) {
                    (Expr::Column(c), e) | (e, Expr::Column(c)) => value(e).map(|v| (*c, v)),
                    _ => None,
                };
                // Nothing equals null, so that is no value of the column.
                out.extend(of.filter(|(_, v)| !v.is_null()));
            }
            Expr::Unary {
                op: UnaryOp::IsNull,
                arg,
            } => {
                if let Expr::Column(c) = **arg {
                    out.push((c, Datum::Null));
                }
            }
            _ => {}
        }
    }
}

/// Adds those that a range of `index` holds to one value.
pub(crate) fn of_range(
    index: &IndexRef,
    (lo, hi): (Option<&KeyBound>, Option<&KeyBound>),
    value: &impl Fn(&Expr) -> Option<Datum>,
    out: &mut Vec<Pin>,
) {
    let (Some(lo), Some(hi)) = (lo, hi) else {
        return;
    };
    for (c, (l, h)) in index.columns.iter().zip(lo.values.iter().zip(&hi.values)) {
        let one = value(l).filter(|v| !v.is_null() && (l == h || value(h).as_ref() == Some(v)));
        let Some(one) = one else {
            return;
        };
        out.push((*c, one));
    }
}

/// Adds those that a look for keys of `index` holds to one value.
pub(crate) fn of_keys(
    index: &IndexRef,
    key: &[KeyPart],
    value: &impl Fn(&Expr) -> Option<Datum>,
    out: &mut Vec<Pin>,
) {
    for (c, part) in index.columns.iter().zip(key) {
        if let KeyPart::One(e) = part {
            out.extend(value(e).filter(|v| !v.is_null()).map(|v| (*c, v)));
        }
    }
}

impl PhysicalPlan {
    /// The table that this scans, if it is a scan, and what it holds to one value.
    fn pins(&self, value: &impl Fn(&Expr) -> Option<Datum>) -> Option<(&TableRef, Vec<Pin>)> {
        let mut out = Vec::new();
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
                of_range(index, (lo.as_ref(), hi.as_ref()), value, &mut out);
                (table, filter)
            }
            PhysicalPlan::IndexProbe {
                table,
                index,
                key,
                filter,
                ..
            } => {
                of_keys(index, key, value, &mut out);
                (table, filter)
            }
            PhysicalPlan::PkGet {
                table, key, filter, ..
            } => {
                let all = table.primary_key.iter().zip(key);
                out.extend(all.filter_map(|(c, e)| Some((*c, value(e)?))));
                (table, filter)
            }
            _ => return None,
        };
        if let Some(f) = filter {
            f.pins(value, &mut out);
        }
        Some((table, out))
    }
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
            if let Some((_, pins)) = plan.pins(&value).filter(|(t, _)| t.id == id)
                && found.replace(pins).is_some()
            {
                return None;
            }
            left.extend(plan.children());
        }
        found
    }
}
