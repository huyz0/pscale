//! Nodes that read tables and functions, and joins of them.

use pscale_exec::expr::Expr as X;
use pscale_exec::ops::Seen;
use pscale_exec::plan::{JoinKind, KeyPart, PhysicalPlan as P, SetCall, SortKey, range_tests};
use pscale_exec::types::Field;

use super::cost::{Cost, set_rows};
use super::expr::{Out, Printer};
use super::node::{Keyed, Node, Target, Value};
use super::tree::{Nodes, columns, split};
use super::words;
use crate::error::SqlResult;

/// The rows of one side at most that a join looks up in the other (`few.rs` of the executor's join).
const FEW: f64 = pscale_exec::batch::BATCH_ROWS as f64;

impl<'a> Nodes<'a> {
    pub(super) fn values(&self, p: &P, rows: &[Vec<X>]) -> SqlResult<Node> {
        let mut named = self.named(&columns(p)?);
        let mut n = match rows {
            [] => {
                let mut n = Node::new("Result");
                n.set("One-Time Filter", "false".to_string());
                n
            }
            [_] => Node::new("Result"),
            _ => {
                let mut n = Node::new("Values Scan");
                let alias = self.name("*VALUES*".into());
                for (i, c) in named.iter_mut().enumerate() {
                    *c = Out::column(&alias, &format!("column{}", i + 1));
                }
                n.target = Some(Target {
                    alias,
                    ..Target::default()
                });
                n
            }
        };
        n.out = match rows {
            [row] => self.computed(&[], row.iter()),
            _ => named,
        };
        n.cost = Cost::values(rows.len());
        Ok(n)
    }

    pub(super) fn scan(&self, p: &P, seen: Seen) -> Node {
        let (scan, by_key) = match p {
            P::Keyed {
                input, pins, index, ..
            } => (&**input, Some((index, *pins))),
            p => (p, None),
        };
        let (P::SeqScan {
            table,
            projection,
            filter,
        }
        | P::IndexScan {
            table,
            projection,
            filter,
            ..
        }
        | P::IndexProbe {
            table,
            projection,
            filter,
            ..
        }
        | P::PkGet {
            table,
            projection,
            filter,
            ..
        }) = scan
        else {
            return Node::new("Result");
        };
        let mut target = self.tree.target(table);
        target.alias = self.name(target.alias);
        let named = |f: &Field| match &*f.name {
            // The row's own number, which its table does not name.
            "" => Out::column(&target.alias, "ctid"),
            name => Out::column(&target.alias, name),
        };
        let all: Vec<Out> = table.columns.iter().map(named).collect();
        let index = match scan {
            P::IndexScan {
                index,
                lo,
                hi,
                not_null,
                backward,
                ..
            } => {
                let found = range_tests((table, index), (lo.as_ref(), hi.as_ref()), *not_null);
                Some((vec![index.name.clone()], *backward, found, false))
            }
            P::IndexProbe {
                index,
                key,
                backward,
                ..
            } => {
                let test = |(c, k): (&usize, &KeyPart)| k.test(table, *c);
                let found = index.columns.iter().zip(key).map(test).collect();
                Some((vec![index.name.clone()], *backward, found, false))
            }
            P::PkGet { key, .. } => {
                let test = |(c, k): (&usize, &X)| KeyPart::One(k.clone()).test(table, *c);
                let found = table.primary_key.iter().zip(key).map(test).collect();
                let def = self.tree.shown.tables.get(&table.id);
                let name = def.map_or(&table.name, |(t, _)| &t.name);
                Some((vec![format!("{name}_pkey")], false, found, true))
            }
            _ => words::found(self.words.take(), table),
        };
        let (tests, gate) = filter.as_ref().map(split).unwrap_or_default();
        let print = self.printer(&all, false);
        let tables = &self.tree.shown.tables;
        let mut n = match index {
            Some((name, backward, found, one)) => {
                let mut n = Node::new("Index Scan");
                n.index = Some((name, backward));
                if !found.is_empty() {
                    n.set("Index Cond", print.all(&found));
                }
                n.cost = Cost::index(tables, (table, one), &found, &tests);
                n
            }
            None => {
                let mut n = Node::new("Seq Scan");
                n.cost = Cost::scan(tables, table, &tests);
                n
            }
        };
        let beside = self.beside.take().iter().map(|b| b.test(table));
        let beside: Vec<X> = beside.collect();
        if !beside.is_empty() {
            n.set("Index Cond", print.all(&beside));
        }
        if let Some((index, pins)) = by_key {
            let pins = pinned(scan, pins);
            let pin = |c: &usize| {
                pins.iter()
                    .find(|(p, _)| p == c)
                    .map(|(_, t)| print.show(t))
            };
            let columns = index.columns.iter().map(|c| (all[*c].clone(), pin(c)));
            let mut rest = pins.clone();
            rest.retain(|(c, _)| !index.columns.contains(c));
            let mut left: Vec<X> = rest.into_iter().map(|(_, t)| t).collect();
            left.extend(tests.iter().cloned());
            n.keyed = Some(Keyed {
                index: index.name.clone(),
                instead: None,
                columns: columns.collect(),
                cost: Cost::index(tables, (table, true), &[], &left),
                tests: match &left[..] {
                    [] => String::new(),
                    left => print.all(left),
                },
            });
        }
        n.target = Some(target);
        if !tests.is_empty() {
            let dropped = self.tree.options.analyze.then_some(seen.dropped);
            n.tests("Filter", print.all(&tests), dropped);
        }
        n.out = projection.iter().map(|&c| all[c].clone()).collect();
        self.gated(n, &gate, seen)
    }

    /// Calls that give rows: those of a function in `FROM`, or beside each row of `input`.
    pub(super) fn expand(
        &self,
        p: &P,
        input: &'a P,
        carry: &[usize],
        sets: &[SetCall],
        on: Option<&X>,
        seen: Seen,
    ) -> SqlResult<Node> {
        let alone = matches!(input, P::Values { rows, .. } if rows.len() == 1) && carry.is_empty();
        let below = self.node(input)?;
        let print = self.printer(&below.out, true);
        let calls: Vec<(String, &str)> = sets.iter().map(|s| print.set(s)).collect();
        let mut given = self.named(&columns(p)?).split_off(carry.len());
        let from = given.iter().any(|o| o.full != o.plain);
        if !from {
            // In a select list, which knows them as the calls that they are.
            for (o, (call, _)) in given.iter_mut().zip(&calls) {
                *o = Out {
                    plain: call.clone(),
                    full: call.clone(),
                    is_column: false,
                };
            }
        }
        let each = sets.iter().map(set_rows).fold(1.0, f64::max);
        let mut n = Node::new(if from { "Function Scan" } else { "ProjectSet" });
        n.cost = below.cost.times(each);
        if from {
            let alias = given.first().map(|o| o.full.trim_end_matches(&o.plain));
            n.target = Some(Target {
                key: "Function Name",
                // `ROWS FROM` has none.
                name: match &calls[..] {
                    [one] => one.1.to_string(),
                    _ => String::new(),
                },
                alias: alias.unwrap_or_default().trim_end_matches('.').to_string(),
                schema: Some("pg_catalog".to_string()),
            });
            if self.tree.options.verbose {
                let calls: Vec<String> = calls.into_iter().map(|c| c.0).collect();
                n.set("Function Call", calls.join(", "));
            }
        }
        n.out = (carry.iter().filter_map(|&i| below.out.get(i).cloned()))
            .chain(given)
            .collect();
        if !(alone && from) {
            n.inputs.push(below);
        }
        Ok(match on {
            Some(on) => self.filter(n, on, seen),
            None => n,
        })
    }

    pub(super) fn join(
        &self,
        (left, right): (&'a P, &'a P),
        kind: JoinKind,
        keys: &[(X, X)],
        test: Option<&X>,
        seen: Seen,
    ) -> SqlResult<Node> {
        let verbose = self.tree.options.verbose;
        let (mut outer, mut inner) = (self.node(left)?, self.node(right)?);
        let (l, r) = (
            self.printer(&outer.out, true),
            self.printer(&inner.out, true),
        );
        let conditions: Vec<(String, String)> =
            keys.iter().map(|(a, b)| (l.show(a), r.show(b))).collect();
        let sides: Vec<(&X, &X)> = keys.iter().map(|(a, b)| (a, b)).collect();
        let turned: Vec<(&X, &X)> = keys.iter().map(|(a, b)| (b, a)).collect();
        let (rows, kept_rows) = (outer.cost.rows, inner.cost.rows);
        let ran = self.tree.ran.watch.is_some();
        // The join asks one side for the other's keys once it has seen that these are few.
        let mut found = [
            found_by(&outer, &sides, &r, (verbose, ran))
                .filter(|_| kind == JoinKind::Inner || kind == JoinKind::Semi),
            found_by(&inner, &turned, &l, (verbose, ran))
                .filter(|_| !matches!(kind, JoinKind::NotIn | JoinKind::Full)),
        ];
        if ran {
            for (found, asks) in found.iter_mut().zip(seen.asks) {
                found.take_if(|_| !asks);
            }
        } else if found[1].is_some() && rows <= FEW {
            found[0] = None;
        } else {
            found[1] = None;
            found[0].take_if(|_| kept_rows > FEW);
        }
        let hashed = !keys.is_empty();
        let mut n = Node::new(if hashed { "Hash Join" } else { "Nested Loop" });
        n.join = Some(match kind {
            JoinKind::Inner => "Inner",
            JoinKind::Left => "Left",
            JoinKind::Full => "Full",
            JoinKind::Semi => "Semi",
            JoinKind::Anti | JoinKind::NotIn => "Anti",
        });
        let both: Vec<Out> = outer.out.iter().chain(&inner.out).cloned().collect();
        let print = self.printer(&both, true);
        if hashed {
            let all: Vec<String> = conditions
                .iter()
                .map(|(a, b)| format!("({a} = {b})"))
                .collect();
            n.set(
                "Hash Cond",
                match &all[..] {
                    [one] => one.clone(),
                    all => format!("({})", all.join(" AND ")),
                },
            );
        }
        if kind == JoinKind::NotIn {
            // `NOT IN`: a null among the inner rows leaves none.
            n.set("Null Aware", Value::Is(true));
        }
        let once = matches!(kind, JoinKind::Inner | JoinKind::Semi);
        let (mut tests, mut gate) = test.map(split).unwrap_or_default();
        if !once {
            tests.append(&mut gate);
        }
        if !tests.is_empty() {
            let dropped = self.tree.options.analyze.then_some(seen.dropped);
            n.tests("Join Filter", print.all(&tests), dropped);
        }
        let keep = match (kind, hashed) {
            _ if kind.narrows() => 0.5 / kept_rows.max(1.0),
            (_, true) => 1.0 / rows.max(kept_rows).max(1.0),
            _ => 0.5f64.powi(tests.len() as i32),
        };
        let joined = (outer.cost.rows * inner.cost.rows * keep).max(match kind {
            JoinKind::Left => rows,
            JoinKind::Full => rows.max(kept_rows),
            _ => 1.0,
        });
        for (n, found, asked) in [
            (&mut outer, found[0].take(), kept_rows),
            (&mut inner, found[1].take(), rows),
        ] {
            let n = (0..depth(n)).fold(n, |n, _| &mut n.inputs[0]);
            // One that is not asked here may be asked by a join above.
            if let Some(found) = found
                && let Some(by) = n.keyed.take()
            {
                if let Some(scan) = by.instead {
                    *n = *scan;
                }
                n.kind = "Index Scan";
                n.title = n.kind;
                n.index = Some((vec![by.index], false));
                n.props.retain(|p| p.0 != "Index Cond");
                n.props.insert(0, ("Index Cond", Value::One(found)));
                if !by.tests.is_empty() {
                    let has = n.props.iter_mut().find(|p| p.0 == "Filter");
                    let tests = Value::One(by.tests);
                    match has {
                        Some(p) => p.1 = tests,
                        None => {
                            n.props.insert(1, ("Filter", tests));
                            let dropped = Value::Count(n.seen.dropped);
                            let analyze = self.tree.options.analyze;
                            let dropped = analyze.then_some(("Rows Removed by Filter", dropped));
                            n.props.extend(dropped);
                        }
                    }
                }
                n.cost = by.cost.asked(asked, n.cost);
            }
        }
        n.cost = outer
            .cost
            .joined(inner.cost, keys.len(), tests.len(), joined);
        n.out = if kind.narrows() {
            outer.out.clone()
        } else {
            both.clone()
        };
        // The inner rows are kept: in a hash table, or as they are.
        let mut kept = Node::new(if hashed { "Hash" } else { "Materialize" });
        (kept.cost, kept.seen) = (inner.cost, inner.seen);
        kept.out.clone_from(&inner.out);
        kept.inputs.push(inner);
        n.inputs = vec![outer, kept];
        Ok(self.gated(n, &gate, seen))
    }

    /// The scan under `rows` as one by the search index `name`, which gives them in the order of
    /// `keys`. The sort of what it finds is not told, and what its conditions drop not counted.
    pub(super) fn nearest(&self, rows: &'a P, keys: &[SortKey], name: &str) -> SqlResult<Node> {
        let mut n = self.node(rows)?;
        let print = self.printer(&n.out, false);
        let keys: Vec<String> = keys.iter().map(|k| print.sort_key(k)).collect();
        let mut scan = &mut n;
        while scan.target.is_none() && !scan.inputs.is_empty() {
            scan = &mut scan.inputs[0];
        }
        scan.kind = "Index Scan";
        scan.title = scan.kind;
        scan.index = Some((vec![name.to_string()], false));
        scan.props.retain(|p| p.0 != "Rows Removed by Filter");
        scan.props.insert(0, ("Order By", keys.join(", ").into()));
        Ok(n)
    }
}

/// How many nodes below `n` is the one that finds rows by key when `n` is asked for some, as the
/// operators pass that down: a join asks its outer side.
pub(super) fn depth(n: &Node) -> usize {
    // The others are what a filter over no column, or over another, makes.
    match n.inputs.first() {
        Some(i) if n.join.is_some() || matches!(n.kind, "Result" | "Subquery Scan") => 1 + depth(i),
        _ => 0,
    }
}

/// By which of a join's keys, each `n`'s side first, an index finds the rows of `n`; of a run, if
/// it did so.
fn found_by(
    n: &Node,
    keys: &[(&X, &X)],
    other: &Printer<'_>,
    (verbose, ran): (bool, bool),
) -> Option<String> {
    let scan = (0..depth(n)).fold(n, |n, _| &n.inputs[0]);
    if ran && !scan.seen.by_key {
        return None;
    }
    let asked = |c: &Out| {
        let at = scan.out.iter().position(|o| o.full == c.full);
        !ran || at.is_some_and(|at| at >= 64 || scan.seen.keys >> at & 1 == 1)
    };
    let mut any = false;
    let of = |(c, pin): &(Out, Option<String>)| {
        if pin.is_some() {
            return pin.clone();
        }
        let is = |(own, _): &&(&X, &X)| matches!(own, X::Column(i) if n.out.get(*i).is_some_and(|o| o.full == c.full));
        let (_, key) = keys.iter().find(is).filter(|_| asked(c))?;
        any = true;
        let full = Printer {
            full: true,
            ..*other
        };
        Some(format!(
            "({} = {})",
            if verbose { &c.full } else { &c.plain },
            full.show(key)
        ))
    };
    let all: Vec<String> = scan.keyed.as_ref()?.columns.iter().map_while(of).collect();
    match &all[..] {
        _ if !any => None,
        [one] => Some(one.clone()),
        all => Some(format!("({})", all.join(" AND "))),
    }
}

/// The first `pins` columns of the index that `scan` reads a range of, each with the test of its value.
fn pinned(scan: &P, pins: usize) -> Vec<(usize, X)> {
    match scan {
        P::IndexScan {
            table, index, lo, ..
        } => {
            let values = lo.iter().flat_map(|b| &b.values);
            let test = |(c, v): (&usize, &X)| (*c, KeyPart::One(v.clone()).test(table, *c));
            let all = index.columns.iter().zip(values).map(test);
            all.take(pins).collect()
        }
        _ => Vec::new(),
    }
}
