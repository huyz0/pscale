//! The rows with some words, by search indexes.

use pscale_exec::expr::Expr as X;
use pscale_exec::func::Func;
use pscale_exec::ops::{Seen, reads};
use pscale_exec::plan::{Match, PhysicalPlan as P, TableRef};
use pscale_exec::types::{Datum, SqlType, TypeKind};

use super::node::{Keyed, Node};
use super::reads::depth;
use super::tree::Nodes;
use crate::error::SqlResult;
use crate::plan::matching::FINDS;
use crate::search::TO_TSVECTOR;

/// Of a scan that reads what the indexes of `any` find: their names, that it goes forwards, what they are asked for,
/// and that this may be several rows. None if `any` is empty.
pub(super) fn found(any: &[Match], table: &TableRef) -> Option<(Vec<String>, bool, Vec<X>, bool)> {
    let mut names: Vec<String> = Vec::new();
    for Match { index, .. } in any {
        if !names.contains(&index.name) {
            names.push(index.name.clone());
        }
    }
    let mut tests: Vec<Vec<X>> = any.iter().map(|m| tests(m, table)).collect();
    let tests = match tests.len() {
        0 => return None,
        1 => tests.remove(0),
        _ => {
            let one = |mut all: Vec<X>| match all.len() {
                1 => all.remove(0),
                _ => X::And(all),
            };
            vec![X::Or(tests.into_iter().map(one).collect())]
        }
    };
    Some((names, false, tests, false))
}

/// What the index of `m` is asked for.
fn tests(m: &Match, table: &TableRef) -> Vec<X> {
    let column = m.index.column;
    let words = m.index.config.and_then(|config| {
        let config = X::Literal {
            value: Datum::Word(TypeKind::Regconfig, config.into()),
            ty: SqlType::of(TypeKind::Regconfig),
        };
        let [text, jsonb, json] = TO_TSVECTOR;
        let (func, of) = match table.columns.get(column)?.ty.kind {
            TypeKind::Jsonb => (jsonb, X::Column(column)),
            TypeKind::Json => (json, X::Column(column)),
            TypeKind::Text => (text, X::Column(column)),
            _ => {
                let arg = Box::new(X::Column(column));
                let to = SqlType::TEXT;
                (text, X::Cast { arg, to })
            }
        };
        Some(X::Func {
            func: Func::by_oid(func)?,
            args: vec![config, of],
        })
    });
    let words = words.unwrap_or(X::Column(column));
    let test = |q: &X| {
        Some(X::Func {
            func: Func::by_oid(FINDS)?,
            args: vec![words.clone(), q.clone()],
        })
    };
    let beside = m.beside.iter().map(|b| b.test(table));
    m.queries.iter().filter_map(test).chain(beside).collect()
}

/// Whether an index is asked that has all that `p` reads of the rows, so that none is looked up.
fn is_alone(any: &[Match], p: &P) -> bool {
    let (Some(table), Some(reads), [one]) = (scanned(p), reads(p), any) else {
        return false;
    };
    let has = |c| one.index.included.contains(&c) || table.primary_key.contains(&c);
    reads
        .iter()
        .enumerate()
        .all(|(c, is_read)| !is_read || has(c))
}

fn scanned(p: &P) -> Option<&TableRef> {
    match p {
        P::SeqScan { table, .. } => Some(table),
        _ => p.children().first().and_then(|p| scanned(p)),
    }
}

impl<'a> Nodes<'a> {
    /// The way that `p`, a [`P::Matching`], takes to its rows: of a run the one that it took, else the search
    /// indexes unless another index costs less.
    pub(super) fn matching(&self, p: &'a P, seen: Seen) -> SqlResult<Node> {
        let P::Matching {
            input,
            path,
            exact,
            bounded,
            any,
        } = p
        else {
            return Ok(Node::new("Result"));
        };
        let other: &P = path.as_ref().unwrap_or(input);
        // Not looked at, rows that are found by the words alone are taken to be found exactly.
        let ran = |p: &'a P| {
            let watch = self.tree.ran.watch.filter(|_| seen.loops > 0);
            watch.is_none_or(|w| w.seen(p).loops > 0)
        };
        let has_run = self.tree.ran.watch.is_some() && seen.loops > 0;
        let by_words = || {
            self.words.set(any);
            let mut n = self.node(exact.as_deref().filter(|p| ran(p)).unwrap_or(input))?;
            if seen.alone || !has_run && exact.as_ref().is_some_and(|p| is_alone(any, p)) {
                let mut scan = &mut n;
                while scan.target.is_none() && !scan.inputs.is_empty() {
                    scan = &mut scan.inputs[0];
                }
                scan.kind = "Index Only Scan";
                scan.title = scan.kind;
            }
            Ok(n)
        };
        if has_run {
            return match seen {
                Seen { by_words: true, .. } => by_words(),
                // By a join's keys it reads as without any of these indexes.
                Seen { by_key: true, .. } => self.node(input),
                _ => self.node(other),
            };
        }
        let names = self.names.borrow().clone();
        let mut found = by_words()?;
        // A join above may find the rows by its keys instead.
        let after = self.names.replace(names.clone());
        let mut scan = self.node(input)?;
        self.names.replace(after);
        for _ in 0..depth(&scan) {
            scan = scan.inputs.swap_remove(0);
        }
        let leaf = (0..depth(&found)).fold(&mut found, |n, _| &mut n.inputs[0]);
        leaf.keyed = scan.keyed.take().map(|by| Keyed {
            instead: Some(Box::new(scan)),
            ..by
        });
        if !bounded {
            return Ok(found);
        }
        // The relation has one name, whichever way is taken.
        let after = self.names.replace(names);
        let few = self.node(other)?;
        if few.cost.total <= found.cost.total {
            return Ok(few);
        }
        self.names.replace(after);
        Ok(found)
    }
}
