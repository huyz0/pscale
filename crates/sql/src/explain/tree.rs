//! The executor's plan as a tree of Postgres's nodes. A filter or a projection is a part of the node
//! below it, as in Postgres.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use pscale_exec::expr::Expr as X;
use pscale_exec::ops::Seen;
use pscale_exec::plan::{InitValue, Match, PhysicalPlan as P, Query, TableRef};
use pscale_exec::scalar::Style;
use pscale_exec::types::Field;

use super::cost::{Cost, value, width};
use super::expr::{Out, Printer};
use super::node::{Node, Target};
use super::{Options, Ran, Shown};
use crate::error::{SqlError, SqlResult};
use crate::plan::from_exec;
use crate::plan::program::{Program, WriteKind};

/// What a statement's nodes are made of.
pub(super) struct Tree<'a> {
    pub shown: &'a Shown,
    pub options: &'a Options,
    pub style: &'a Style,
    pub ran: &'a Ran<'a>,
}

/// The conjuncts of `e`: those that read a row, and those that decide once whether any is read.
pub(super) fn split(e: &X) -> (Vec<X>, Vec<X>) {
    let all = match e {
        X::And(es) => es.clone(),
        e => vec![e.clone()],
    };
    all.into_iter().partition(|e| {
        let mut reads = e.is_volatile();
        e.visit(&mut |x| reads |= matches!(x, X::Column(_)));
        reads
    })
}

pub(super) fn columns(p: &P) -> SqlResult<Vec<Field>> {
    p.schema().map_err(from_exec)
}

/// How often tables, functions and lists of values are read in `p`.
fn relations(p: &P) -> usize {
    let own = match p {
        // The others are other ways to the same rows.
        P::Nearest { input, .. } | P::Matching { input, .. } => return relations(input),
        P::SeqScan { .. } | P::IndexScan { .. } | P::IndexProbe { .. } | P::PkGet { .. } => 1,
        P::Values { rows, .. } => usize::from(rows.len() > 1),
        P::Expand { .. } | P::Common { .. } => 1,
        _ => 0,
    };
    own + p.children().into_iter().map(relations).sum::<usize>()
}

/// One query's nodes.
pub(super) struct Nodes<'a> {
    pub tree: &'a Tree<'a>,
    pub query: &'a Query,
    pub init: &'a [InitValue],
    /// Whether conditions above scans name tables.
    many: bool,
    /// What was found of the rows that init values are.
    pub kept: RefCell<BTreeMap<usize, Cost>>,
    /// The search indexes that find the rows of the next table that is read whole.
    pub words: Cell<&'a [Match]>,
    /// What relations are called so far.
    pub names: RefCell<BTreeSet<String>>,
    /// What the subqueries that run for a row read of it, by their init values.
    pub slots: RefCell<BTreeMap<usize, String>>,
    /// Those that are told of already.
    pub told: RefCell<BTreeSet<usize>>,
}

impl Tree<'_> {
    pub(super) fn root(&self) -> SqlResult<Node> {
        let (query, write) = match &self.shown.program {
            Program::Read(q) => (q, None),
            Program::Write(w) => (&w.source, Some(w)),
        };
        let mut all = relations(&query.root);
        let plans = query.init.iter().flat_map(InitValue::plans);
        all += plans.map(relations).sum::<usize>();
        // The rows of an `INSERT` come from another relation than its table.
        let inserts = write.is_some_and(|w| w.kind == WriteKind::Insert);
        let nodes = Nodes {
            tree: self,
            query,
            init: &query.init,
            many: all + usize::from(inserts) > 1,
            kept: RefCell::default(),
            words: Cell::default(),
            names: RefCell::default(),
            slots: RefCell::default(),
            told: RefCell::default(),
        };
        if let Some(w) = write.filter(|_| inserts) {
            nodes.name(w.table.name.clone());
        }
        let mut root = nodes.node(&query.root)?;
        if let Some(w) = write {
            root = self.write(&w.kind, &w.table, root);
            if let Some(c) = &w.conflict {
                nodes.conflict(&w.table, c, &mut root);
            }
            if let Some(P::Project { exprs, .. }) = w.returning.as_ref().map(|r| &r.root) {
                let alias = root.target.as_ref().map_or("", |t| &t.alias);
                let row = w.table.columns.iter().map(|c| Out::column(alias, &c.name));
                let row: Vec<Out> = row.collect();
                root.out = nodes.computed(&row, exprs.iter().map(|(e, _)| e));
                root.after = nodes.asked(exprs.iter().map(|(e, _)| e))?;
            }
        }
        let mut before = nodes.listed(0..query.init.len())?;
        before.append(&mut root.before);
        root.before = before;
        if !nodes.many {
            root.plain();
        }
        Ok(root)
    }

    fn write(&self, kind: &WriteKind, table: &TableRef, input: Node) -> Node {
        let mut n = Node::new("ModifyTable");
        n.title = match kind {
            WriteKind::Insert => "Insert",
            WriteKind::Update(_) => "Update",
            WriteKind::Delete => "Delete",
        };
        n.of = vec![("Operation", n.title)];
        let mut target = self.target(table);
        if *kind == WriteKind::Insert {
            target.alias.clone_from(&target.name);
        }
        n.target = Some(target);
        n.cost = Cost {
            rows: 0.0,
            width: 0.0,
            ..input.cost
        };
        n.seen = Seen {
            loops: 1,
            rows: self.ran.returned,
            dropped: 0,
            // Its first row leaves once all are written.
            first: self.ran.running,
            total: self.ran.running,
            ..Seen::default()
        };
        n.inputs.push(input);
        n
    }

    pub(super) fn target(&self, table: &TableRef) -> Target {
        let def = self.shown.tables.get(&table.id);
        Target {
            key: "Relation Name",
            schema: def.map(|(t, _)| t.schema.clone()),
            name: table.name.clone(),
            alias: table.alias.as_ref().unwrap_or(&table.name).clone(),
        }
    }

    pub(super) fn seen(&self, p: &P) -> Seen {
        self.ran.watch.map(|w| w.seen(p)).unwrap_or_default()
    }
}

impl<'a> Nodes<'a> {
    /// `set_rtable_names`: `alias`, or that with a number if another relation is called so.
    pub(super) fn name(&self, alias: String) -> String {
        let mut names = self.names.borrow_mut();
        let numbered = (1..).map(|i| format!("{alias}_{i}"));
        let mut all = std::iter::once(alias.clone()).chain(numbered);
        let free = all.find(|n| !names.contains(n)).unwrap_or(alias);
        names.insert(free.clone());
        free
    }

    /// Prints conditions and values over `from`, of a scan if not `above`.
    pub(super) fn printer<'b>(&'b self, from: &'b [Out], above: bool) -> Printer<'b> {
        Printer {
            from,
            init: self.init,
            slots: &self.slots,
            params: &self.tree.ran.params,
            style: self.tree.style,
            full: self.tree.options.verbose || (above && self.many),
            own: !above,
        }
    }

    /// `tests` of the rows of `n`, which it makes itself or reads from its input.
    pub(super) fn filter(&self, n: Node, predicate: &X, seen: Seen) -> Node {
        let (tests, gate) = split(predicate);
        let mut n = n;
        if !tests.is_empty() {
            // Below a limit its rows are others.
            if n.has("Filter") || matches!(n.kind, "Limit" | "Sort" | "WindowAgg") {
                let mut over = Node::new("Subquery Scan");
                over.out.clone_from(&n.out);
                over.cost = n.cost;
                over.inputs.push(n);
                n = over;
            }
            let scans = matches!(n.kind, "CTE Scan" | "WorkTable Scan");
            let print = Printer {
                full: self.tree.options.verbose || (self.many && !scans),
                ..self.printer(&n.out, false)
            };
            let text = print.all(&tests);
            n.tests(
                "Filter",
                text,
                self.tree.options.analyze.then_some(seen.dropped),
            );
            n.cost = n.cost.filtered(tests.len());
        }
        self.gated(n, &gate, seen)
    }

    /// `n`, read only if all of `gate` hold; `seen` is what the two of them did.
    pub(super) fn gated(&self, n: Node, gate: &[X], seen: Seen) -> Node {
        if gate.is_empty() {
            return n;
        }
        let mut n = n;
        n.seen = if seen.shut { Seen::default() } else { seen };
        let mut over = Node::new("Result");
        over.set("One-Time Filter", self.printer(&[], true).all(gate));
        over.out.clone_from(&n.out);
        (over.cost, over.seen) = (n.cost, n.seen);
        over.inputs.push(n);
        over
    }

    pub(super) fn node(&self, p: &'a P) -> SqlResult<Node> {
        let seen = self.tree.seen(p);
        let mut n = match p {
            P::Filter { input, predicate } => {
                let n = self.node(input)?;
                self.filter(n, predicate, seen)
            }
            P::Project { input, exprs } => {
                let mut n = self.node(input)?;
                let made = exprs.iter().filter(|(e, _)| !matches!(e, X::Column(_)));
                n.cost = n.cost.projected(made.count());
                n.out = self.computed(&n.out, exprs.iter().map(|(e, _)| e));
                n
            }
            P::Values { rows, .. } => self.values(p, rows)?,
            P::SeqScan { .. }
            | P::IndexScan { .. }
            | P::IndexProbe { .. }
            | P::PkGet { .. }
            | P::Keyed { .. } => self.scan(p, seen),
            P::Expand {
                input,
                carry,
                sets,
                on,
                ..
            } => self.expand(p, input, carry, sets, on.as_ref(), seen)?,
            P::Common { index, called, .. } => self.reference(p, *index, called.as_deref())?,
            P::HashAggregate {
                input,
                group_by,
                aggs,
            } => {
                let input = self.node(input)?;
                let grouped = !group_by.is_empty();
                let mut n = Node::new("Aggregate");
                if grouped {
                    n.title = "HashAggregate";
                }
                n.of = vec![
                    ("Strategy", if grouped { "Hashed" } else { "Plain" }),
                    ("Partial Mode", "Simple"),
                ];
                let over = self.printer(&input.out, true);
                let keys: Vec<Out> = self.computed_above(&input.out, group_by.iter().map(|k| &k.0));
                if grouped {
                    let keys: Vec<String> = group_by.iter().map(|(e, _)| over.show(e)).collect();
                    n.set("Group Key", keys);
                }
                let (plain, full) = (
                    Printer {
                        full: false,
                        ..over
                    },
                    Printer { full: true, ..over },
                );
                let made = aggs.iter().map(|(a, _)| {
                    let direct = |full| Printer {
                        full,
                        ..self.printer(&keys, true)
                    };
                    Out {
                        plain: plain.aggregate(a, &direct(false)),
                        full: full.aggregate(a, &direct(true)),
                        is_column: false,
                    }
                });
                n.out = keys.iter().cloned().chain(made).collect();
                n.cost = input.cost.grouped(group_by.len(), aggs.len());
                n.inputs.push(input);
                n
            }
            P::Window {
                input,
                partition,
                order,
                calls,
                ..
            } => self.window(input, (partition, order), calls)?,
            P::Sort { input, keys } => {
                let input = self.node(input)?;
                let mut n = Node::new("Sort");
                let over = self.printer(&input.out, true);
                let keys: Vec<String> = keys.iter().map(|k| over.sort_key(k)).collect();
                n.set("Sort Key", keys);
                n.out.clone_from(&input.out);
                n.cost = input.cost.sorted();
                n.inputs.push(input);
                n
            }
            P::Limit {
                input,
                limit,
                offset,
            } => {
                let input = self.node(input)?;
                let mut n = Node::new("Limit");
                n.out.clone_from(&input.out);
                n.cost = (input.cost).limited(value(limit.as_ref()), value(offset.as_ref()));
                n.inputs.push(input);
                n
            }
            P::Nearest { input, index, .. } => match &**input {
                P::Sort { input, keys } => self.nearest(input, keys, &index.name)?,
                input => self.node(input)?,
            },
            P::Matching { .. } => self.matching(p, seen)?,
            P::Append { inputs, .. } => {
                let mut n = Node::new("Append");
                for input in inputs {
                    n.inputs.push(self.node(input)?);
                }
                n.cost = Cost::one_after_another(n.inputs.iter().map(|i| i.cost));
                // The columns have the names that they have in the first.
                if let Some(first) = n.inputs.first() {
                    n.out.clone_from(&first.out);
                }
                n
            }
            P::HashJoin {
                left,
                right,
                kind,
                keys,
                residual,
            } => self.join((left, right), *kind, keys, residual.as_ref(), seen)?,
            P::NestedLoopJoin {
                left,
                right,
                kind,
                predicate,
            } => self.join((left, right), *kind, &[], predicate.as_ref(), seen)?,
            P::Insert { .. } | P::Update { .. } | P::Delete { .. } => Node::new("Result"),
            P::Lateral {
                input,
                index,
                args,
                outer,
                ..
            } => {
                let left = self.node(input)?;
                self.printer(&left.out, true).asks(*index, args);
                self.told.borrow_mut().insert(*index);
                let InitValue::Subplan(s) = &self.init[*index] else {
                    return Err(SqlError::internal("a join with no subquery"));
                };
                let right = self.subquery(*index, s)?;
                let mut n = Node::new("Nested Loop");
                n.join = Some(if *outer { "Left" } else { "Inner" });
                n.out = left.out.iter().chain(&right.out).cloned().collect();
                n.cost = left.cost.for_each(right.cost);
                n.inputs = vec![left, right];
                n
            }
            _ => return Err(SqlError::unsupported("EXPLAIN of this plan")),
        };
        let mut asked = self.asked(match p {
            P::Keyed { input, .. } => input.exprs(),
            p => p.exprs(),
        })?;
        for (_, s) in &asked {
            n.cost.total += n.cost.rows * s.cost.total;
        }
        n.after.append(&mut asked);
        n.seen = seen;
        n.cost.width = width(&columns(p)?);
        Ok(n)
    }

    /// What `exprs` compute of the columns that a node has, which it gives instead of them.
    pub(super) fn computed<'e>(
        &self,
        from: &[Out],
        exprs: impl Iterator<Item = &'e X>,
    ) -> Vec<Out> {
        self.outs(self.printer(from, false), exprs)
    }

    /// What `exprs` compute of the columns of a node's input.
    pub(super) fn computed_above<'e>(
        &self,
        from: &[Out],
        exprs: impl Iterator<Item = &'e X>,
    ) -> Vec<Out> {
        self.outs(self.printer(from, true), exprs)
    }

    fn outs<'e>(&self, print: Printer<'_>, exprs: impl Iterator<Item = &'e X>) -> Vec<Out> {
        let one = |e: &X| match e {
            X::Column(i) if print.own || print.from.get(*i).is_some_and(|o| o.is_column) => {
                print.from.get(*i).cloned()
            }
            _ => None,
        };
        let new = |e: &X| Out {
            plain: Printer {
                full: false,
                ..print
            }
            .show(e),
            full: Printer {
                full: true,
                ..print
            }
            .show(e),
            is_column: false,
        };
        exprs.map(|e| one(e).unwrap_or_else(|| new(e))).collect()
    }

    /// The names that the statement knows `fields` by.
    pub(super) fn named(&self, fields: &[Field]) -> Vec<Out> {
        let one = |f: &Field| {
            let id = f.name.strip_prefix('c').and_then(|id| id.parse().ok());
            let (rel, name) = id
                .and_then(|id| self.tree.shown.names.find(id))
                .unwrap_or(("", &f.name));
            Out::column(rel, name)
        };
        fields.iter().map(one).collect()
    }

    fn values(&self, p: &P, rows: &[Vec<X>]) -> SqlResult<Node> {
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
}
