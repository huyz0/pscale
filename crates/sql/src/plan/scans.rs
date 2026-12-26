//! How a scan of a table reads it: a row by its key, the ranges of an index that its filter allows,
//! or every row, in the order that what is above it wants if an index has it.

use pscale_exec::expr::{BinaryOp, Expr as X, UnaryOp};
use pscale_exec::plan::{IndexRef, KeyBound, KeyPart, PhysicalPlan as P};

use super::order::{Known, Walk, Want};
use super::paths::{Indexes, and, conjuncts, keep, key_test};
use super::probes::any_of;

/// An index choice.
struct Choice<'i> {
    rank: (bool, usize, bool, bool, bool, bool, bool, usize),
    index: &'i IndexRef,
    /// The conjuncts giving its equalities, its low end and its high end.
    eqs: Vec<usize>,
    lo: Option<usize>,
    hi: Option<usize>,
    /// How it gives the order wanted.
    walk: Option<Walk>,
}

/// A sequential scan as a primary-key get, a key lookup or an index range if its filter allows,
/// and whether it gives its rows in the order `want`ed.
pub(super) fn scan_path(p: P, indexes: &Indexes, want: Option<&Want>) -> (P, bool) {
    let P::SeqScan {
        table,
        projection,
        filter,
    } = p
    else {
        return (p, false);
    };
    if filter.is_none() && want.is_none() {
        let filter = None;
        return (
            P::SeqScan {
                table,
                projection,
                filter,
            },
            false,
        );
    }
    let parts = filter.map(conjuncts).unwrap_or_default();
    let tests: Vec<_> = parts.iter().map(|e| key_test(e, &table.columns)).collect();
    // The conjunct fixing each column by equality.
    let eq_on = |c: usize| {
        tests
            .iter()
            .position(|t| matches!(t, Some((tc, BinaryOp::Eq, _)) if *tc == c))
    };
    let lists: Vec<Option<(usize, KeyPart)>> =
        parts.iter().map(|e| any_of(e, &table.columns)).collect();
    let list_on = |c: usize| {
        let of = |l: &Option<(usize, KeyPart)>| l.as_ref().is_some_and(|l| l.0 == c);
        lists.iter().position(of)
    };
    // The whole primary key by equality: one row by key.
    let pk: Option<Vec<usize>> = (!table.primary_key.is_empty())
        .then(|| table.primary_key.iter().map(|&c| eq_on(c)).collect())
        .flatten();
    let value = |i: usize| tests[i].map(|(_, _, v)| v.clone());
    if let Some(used) = pk {
        let key = used.iter().filter_map(|&i| value(i)).collect();
        let get = P::PkGet {
            table,
            key,
            projection,
            filter: and(keep(parts, &used)),
        };
        return (get, true);
    }
    let no_null = |c: usize| {
        let is =
            |e: &X| matches!(e, X::Unary { op: UnaryOp::IsNotNull, arg } if **arg == X::Column(c));
        parts.iter().position(is)
    };
    let tested = |c: usize| tests.iter().flatten().any(|t| t.0 == c) || no_null(c).is_some();
    let walk = |index: &IndexRef| {
        let known = Known {
            table: &table,
            one_value: &|c| eq_on(c).is_some(),
            no_null: &tested,
        };
        want.and_then(|w| w.walk(index, &known))
    };
    let few = want.is_some_and(|w| w.few);
    // An index prefix by equality, then a range: every equality counts more than any range on
    // the next column, and both ends of a range more than one.
    let by_key = &table.primary_key;
    let mut best: Option<Choice<'_>> = None;
    for index in indexes.get(&table.id).into_iter().flatten() {
        let mut eqs = Vec::new();
        // Several values for one of its columns at most, so the keys are as many as they.
        let mut listed = false;
        for &c in &index.columns {
            let list = || list_on(c).filter(|_| !std::mem::replace(&mut listed, true));
            match eq_on(c).or_else(list) {
                Some(i) => eqs.push(i),
                None => break,
            }
        }
        let next = index.columns.get(eqs.len()).filter(|_| !listed);
        let range = |ops: &[BinaryOp]| {
            next.and_then(|&c| {
                tests
                    .iter()
                    .position(|t| matches!(t, Some((tc, op, _)) if *tc == c && ops.contains(op)))
            })
        };
        let lo = range(&[BinaryOp::Gt, BinaryOp::Ge]);
        let hi = range(&[BinaryOp::Lt, BinaryOp::Le]);
        let walk = walk(index);
        // One row at most, or one for each value, comes first, then the equalities, which narrow
        // more than any range. Of as many equalities, those to one value each come first, then
        // an index that gives just the few rows wanted first, with no condition left to test. With
        // one left, all of its entries might be read for a few rows: so one that narrows them by
        // a range with two ends or a column besides the primary key's goes before one that only
        // gives the order, and that before a range with one end, which Postgres too takes to keep
        // a third of the rows. A column besides the primary key's comes first: the key's leading column is often the tenant, which keeps most rows.
        // Else the primary key's index wins a tie, as its entries are the rows. More equalities on
        // the key win over fewer elsewhere, as nothing here counts rows.
        let one = index.unique && eqs.len() == index.columns.len();
        let ends = usize::from(lo.is_some()) + usize::from(hi.is_some());
        let other = index.columns[..eqs.len()]
            .iter()
            .any(|c| !by_key.contains(c));
        let first = few && walk.is_some();
        // Its order alone makes it a choice only if every row it gives is one wanted: with
        // conditions left, all of its entries might be read for a few rows.
        let used = |i: &usize| next.is_some_and(|&c| no_null(c) == Some(*i));
        let whole = first && (0..parts.len()).all(|i| used(&i));
        let tested = |i| used(&i) || eqs.contains(&i) || lo == Some(i) || hi == Some(i);
        let sure = first && (0..parts.len()).all(tested);
        let narrow = other || ends == 2;
        let rank = (one, eqs.len(), !listed, sure, narrow, first, other, ends);
        if ((eqs.len(), ends) != (0, 0) || whole) && best.as_ref().is_none_or(|b| rank > b.rank) {
            best = Some(Choice {
                rank,
                index,
                eqs,
                lo,
                hi,
                walk,
            });
        }
    }
    let Some(Choice {
        index,
        eqs,
        lo,
        hi,
        walk: way,
        ..
    }) = best
    else {
        // Every row, by the primary key: in its order, or against it.
        let own = indexes
            .get(&table.id)
            .into_iter()
            .flatten()
            .find(|i| i.id == 0);
        let own = own.and_then(|i| Some((i.clone(), walk(i)?)));
        // The rows of a divided table lie in the order of the key only within a partition.
        if let Some((index, Walk { backward })) = own.clone()
            && (backward || table.is_divided())
        {
            let scan = P::IndexScan {
                table,
                index,
                lo: None,
                hi: None,
                not_null: false,
                backward,
                ordered: true,
                projection,
                filter: and(parts),
            };
            return (scan, true);
        }
        let scan = P::SeqScan {
            table,
            projection,
            filter: and(parts),
        };
        return (scan, own.is_some());
    };
    let (index, ordered) = (index.clone(), way.is_some());
    let backward = way.is_some_and(|w| w.backward);
    if eqs.iter().any(|&i| tests[i].is_none()) {
        let part = |&i: &usize| match (value(i), &lists[i]) {
            (Some(v), _) => Some(KeyPart::One(v)),
            (None, list) => list.as_ref().map(|l| l.1.clone()),
        };
        let probe = P::IndexProbe {
            index,
            key: eqs.iter().filter_map(part).collect(),
            backward,
            ordered,
            table,
            projection,
            filter: and(keep(parts, &eqs)),
        };
        return (probe, ordered);
    }
    let prefix: Vec<X> = eqs.iter().filter_map(|&i| value(i)).collect();
    let end = |at: Option<usize>, strict: BinaryOp| match at {
        Some(i) => {
            let mut values = prefix.clone();
            values.extend(value(i));
            Some(KeyBound {
                values,
                inclusive: tests[i].is_some_and(|(_, op, _)| op != strict),
            })
        }
        None if prefix.is_empty() => None,
        None => Some(KeyBound {
            values: prefix.clone(),
            inclusive: true,
        }),
    };
    let lo_b = end(lo, BinaryOp::Gt);
    let hi_b = end(hi, BinaryOp::Lt);
    let next = index.columns.get(eqs.len());
    let not_null = next.and_then(|&c| no_null(c));
    let used: Vec<usize> = (eqs.iter().copied().chain(lo).chain(hi).chain(not_null)).collect();
    let nullable = |c: &usize| table.columns.get(*c).is_some_and(|f| f.nullable);
    let values = want.is_some_and(|w| w.values && next == Some(&w.first()));
    let no_nulls = not_null.is_some() || values && next.is_some_and(nullable);
    let scan = P::IndexScan {
        not_null: no_nulls && lo.is_none() && hi.is_none(),
        backward,
        ordered,
        table,
        index,
        lo: lo_b,
        hi: hi_b,
        projection,
        filter: and(keep(parts, &used)),
    };
    (scan, ordered)
}
