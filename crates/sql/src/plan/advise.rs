//! What an index could do for a scan: which conditions of its filter would find the rows, by the
//! rules that choose an index for a scan ([`super::scans`]).

use pscale_exec::expr::{BinaryOp, Expr as X};
use pscale_exec::plan::SortKey;
use pscale_exec::scalar::session::{Passing, Served};
use pscale_exec::types::{Datum, Field};

use super::order::FEW;
use super::paths::{and, key_test};
use super::probes::any_of;
use crate::utility::key_type;

/// An index of more columns held equal finds hardly fewer rows, and is larger.
const EQUAL: usize = 4;

/// What a condition says of one column.
#[derive(Clone, Copy, PartialEq)]
enum Says {
    /// It has this value.
    Is,
    /// It has one of several.
    Among,
    /// It is above or below one.
    Bounds,
}

fn says(e: &X, cols: &[Field]) -> Option<(usize, Says)> {
    let (column, says) = match key_test(e, cols) {
        Some((c, BinaryOp::Eq, _)) => (c, Says::Is),
        Some((c, ..)) => (c, Says::Bounds),
        None => (any_of(e, cols)?.0, Says::Among),
    };
    let ty = cols.get(column)?.ty.kind.oid();
    key_type(ty).ok().map(|()| (column, says))
}

/// The conditions of a filter, in order.
fn parts(e: &X) -> &[X] {
    match e {
        X::And(v) => v,
        e => std::slice::from_ref(e),
    }
}

/// The column whose order an index gives after those of `equal`, if that is the order of `keys`: by one
/// column, or by one and then the primary key's, as its entries are; and whether by those too.
fn order(scan: &Passing<'_>, equal: &[usize]) -> Option<(usize, bool)> {
    // More rows are sorted, whatever index there is.
    if scan.first > FEW as u64 {
        return None;
    }
    let mut keys: Vec<(usize, &SortKey)> = Vec::new();
    for k in scan.order {
        match k.expr {
            X::Column(c) if equal.contains(&c) => {}
            X::Column(c) => keys.push((c, k)),
            _ => return None,
        }
    }
    let (columns, keys): (Vec<_>, Vec<_>) = keys.into_iter().unzip();
    let first = *columns.first()?;
    let mut entry = scan.table.primary_key.iter();
    let mut entry = entry
        .by_ref()
        .filter(|c| !equal.contains(c) && **c != first);
    let as_entry = columns[1..].iter().all(|c| entry.next() == Some(c));
    let one_way = keys.iter().all(|k| k.descending == keys[0].descending);
    // Nulls are last in an entry's order.
    let nullable = scan.table.columns.get(first)?.nullable;
    let nulls = !nullable || keys[0].nulls_first == keys[0].descending;
    (as_entry && one_way && nulls).then_some((first, columns.len() > 1))
}

/// What the best index for it could do for `scan`, whose filter tests the rows that pass what it holds
/// already. None if it would find no fewer rows than those.
pub fn advise(scan: &Passing<'_>) -> Option<Served> {
    let cols = &scan.table.columns[..];
    let filter = scan.filter.map_or(&[][..], parts);
    let held: Vec<_> = scan.held.iter().filter_map(|e| says(e, cols)).collect();
    let tests: Vec<_> = filter.iter().map(|e| says(e, cols)).collect();
    let all = || held.iter().chain(tests.iter().flatten());
    let mut equal: Vec<usize> = Vec::new();
    let mut add = |c: usize| {
        if equal.len() < EQUAL && !equal.contains(&c) {
            equal.push(c);
        }
    };
    let is_key = |c: &&usize| {
        cols.get(**c)
            .is_some_and(|f| key_type(f.ty.kind.oid()).is_ok())
    };
    // The join gives each a value, so they come before what the filter has.
    let keys: Vec<usize> = scan.keys.iter().filter(is_key).copied().collect();
    keys.iter().for_each(|c| add(*c));
    all().filter(|s| s.1 == Says::Is).for_each(|s| add(s.0));
    // Several values for one column at most, and then no range.
    let is_one = |c: usize| all().any(|s| *s == (c, Says::Is));
    let among = all().find(|s| s.1 == Says::Among && !is_one(s.0));
    let among = among.filter(|_| keys.is_empty());
    among.into_iter().for_each(|s| add(s.0));
    let bounds = |c: usize| all().filter(|s| **s == (c, Says::Bounds)).count();
    let range = match among.is_some() || !keys.is_empty() {
        true => None,
        // The one with two ends rather than one.
        false => { all().map(|s| s.0) }
            .filter(|c| bounds(*c) > 0 && !equal.contains(c))
            .reduce(|a, b| if bounds(b) > bounds(a) { b } else { a }),
    };
    let order = order(scan, &equal).filter(|_| among.is_none() && keys.is_empty());
    // For its order alone an index is taken only if it leaves nothing to test.
    let finds = !equal.is_empty() || range.is_some();
    let order = order.filter(|(c, _)| match finds {
        true => range.is_none_or(|r| r == *c),
        false => filter.is_empty() && scan.held.is_empty(),
    });
    let range = range.or(order.map(|o| o.0));
    let served = |s: &Option<(usize, Says)>| match *s {
        Some((c, Says::Bounds)) => range == Some(c),
        Some((c, Says::Is)) => equal.contains(&c),
        Some((c, Says::Among)) => among.is_some_and(|a| a.0 == c) && equal.contains(&c),
        None => false,
    };
    let stands: Vec<X> = { filter.iter().zip(&tests) }
        .filter(|(_, s)| served(s))
        .map(|(e, _)| e.clone())
        .collect();
    if stands.is_empty() && keys.is_empty() && order.is_none() {
        return None;
    }
    let test = match stands.len() == filter.len() {
        true => None,
        // With none it finds every row, and stops when there are enough.
        false => and(stands).or(Some(X::lit(Datum::Bool(true)))),
    };
    equal.sort_unstable();
    Some(Served {
        equal,
        range,
        test,
        ordered: order.is_some(),
        exact: order.is_some_and(|o| o.1),
    })
}
