//! Subqueries that run for the rows that ask: where their plans stand, and what the expressions that
//! ask are printed as.

use std::fmt::Write;

use pscale_exec::expr::{Expr as X, UnaryOp};
use pscale_exec::plan::{Gives, InitValue, PhysicalPlan as P, Subplan};
use pscale_exec::types::{Datum, SqlType};

use super::expr::{Out, Printer};
use super::node::Node;
use super::ranked::is_told;
use super::tree::Nodes;
use crate::error::SqlResult;
use crate::plan::generic::children_mut;

/// The init value of the rows that `s` tests one after another, which are kept for it alone.
fn kept_rows(s: &Subplan) -> Option<usize> {
    match (&s.plan, s.gives) {
        (P::Project { input, .. }, Gives::Any) => match **input {
            P::Common {
                index,
                called: None,
                ..
            } => Some(index),
            _ => None,
        },
        _ => None,
    }
}

/// Whether `v` reads rows that are kept for it alone, which is no subquery of its own.
fn keeps_rows(v: &InitValue) -> bool {
    matches!(v, InitValue::Subplan(s) if kept_rows(s).is_some())
}

fn holds(e: &X, slot: usize) -> bool {
    let mut found = false;
    e.visit(&mut |x| found |= matches!(x, X::InitRef { index, .. } if *index == slot));
    found
}

/// `e`, which compares init value `slot` with something, comparing column 0 with column 1; what that
/// is.
fn compared(e: &mut X, slot: usize) -> Option<X> {
    let mut with = None;
    children_mut(e, &mut |c| match c {
        X::InitRef { index, .. } if *index == slot => *c = X::Column(0),
        c if holds(c, slot) => with = compared(c, slot).or(with.take()),
        c => with = Some(std::mem::replace(c, X::Column(1))),
    });
    with
}

/// What `s` tests of each row, as [`compared`] has it, and whether a row counts when it does not
/// hold; the last of what it reads are what is compared.
fn tests(s: &Subplan) -> (bool, Vec<(X, Option<X>)>) {
    let P::Project { exprs, .. } = &s.plan else {
        return (false, Vec::new());
    };
    let (not, all) = match exprs.first().map(|e| &e.0) {
        Some(X::Unary {
            op: UnaryOp::Not,
            arg,
        }) => (true, &**arg),
        Some(e) => (false, e),
        None => return (false, Vec::new()),
    };
    let all = match all {
        X::And(es) => &es[..],
        e => std::slice::from_ref(e),
    };
    let from = s.first + s.outer.saturating_sub(all.len());
    let one = |(k, e): (usize, &X)| {
        let mut e = e.clone();
        let with = compared(&mut e, from + k);
        (e, with)
    };
    (not, all.iter().enumerate().map(one).collect())
}

impl Printer<'_> {
    /// What init value `index` is printed as.
    pub(super) fn init(&self, index: usize, out: &mut String) {
        if let Some(text) = self.slots.borrow().get(&index) {
            return out.push_str(text);
        }
        match self.init.get(index) {
            Some(InitValue::Expr(e)) => self.expr(e, out),
            _ => {
                let _ = write!(out, "(InitPlan {}).col1", self.number(index));
            }
        }
    }

    /// The number of the subquery at `index`, from 1.
    pub(super) fn number(&self, index: usize) -> usize {
        let is = |v: &&InitValue| {
            !matches!(
                v,
                InitValue::Expr(_) | InitValue::Work(_) | InitValue::Outer(_)
            ) && is_told(v)
        };
        let all = self.init.iter().take(index + 1);
        all.clone().filter(is).count() - all.filter(|v| keeps_rows(v)).count()
    }

    /// `get_rule_expr` of a `SubPlan`; what it asks is noted, for the plan that reads it.
    pub(super) fn subplan(&self, index: usize, args: &[(X, SqlType)], out: &mut String) {
        self.asks(index, args);
        let n = self.number(index);
        let _ = match self.init.get(index) {
            Some(InitValue::Set(_)) => {
                let arg = args.first().map(|a| self.show(&a.0)).unwrap_or_default();
                write!(out, "(ANY ({arg} = (hashed SubPlan {n}).col1))")
            }
            Some(InitValue::Subplan(s)) => match s.gives {
                Gives::Exists => write!(out, "EXISTS(SubPlan {n})"),
                Gives::Any => write!(out, "(ANY {})", self.test(s, args, n)),
                Gives::One | Gives::Rows => write!(out, "(SubPlan {n})"),
            },
            _ => write!(out, "?"),
        };
    }

    /// Notes what init value `index` reads of a row.
    pub(super) fn asks(&self, index: usize, args: &[(X, SqlType)]) {
        let Some(InitValue::Subplan(s)) = self.init.get(index) else {
            return;
        };
        let full = Printer {
            full: true,
            ..*self
        };
        for (i, (arg, _)) in args.iter().enumerate() {
            let text = full.show(arg);
            self.slots.borrow_mut().insert(s.first + i, text);
        }
    }

    /// What `s`, of the number `n`, tests of `args`.
    fn test(&self, s: &Subplan, args: &[(X, SqlType)], n: usize) -> String {
        let (not, all) = tests(s);
        let from = args.len().saturating_sub(all.len());
        let one = |(k, (e, _)): (usize, &(X, Option<X>))| {
            let arg = args.get(from + k).map(|a| self.show(&a.0));
            let plain = [
                arg.unwrap_or_default(),
                format!("(SubPlan {n}).col{}", k + 1),
            ];
            let sides = plain.map(|plain| Out {
                full: plain.clone(),
                plain,
                is_column: false,
            });
            Printer {
                from: &sides,
                ..*self
            }
            .show(e)
        };
        let all: Vec<String> = all.iter().enumerate().map(one).collect();
        let text = match &all[..] {
            [one] => one.clone(),
            all => format!("({})", all.join(" AND ")),
        };
        match not {
            true => format!("(NOT {text})"),
            false => text,
        }
    }
}

impl<'a> Nodes<'a> {
    /// The plans of the subqueries that `exprs` ask, with their names, but those that another node has.
    pub(super) fn asked<'e>(
        &self,
        exprs: impl IntoIterator<Item = &'e X>,
    ) -> SqlResult<Vec<(String, Node)>> {
        let mut found = Vec::new();
        for e in exprs {
            e.visit(&mut |x| {
                if let X::Subplan { index, .. } = x
                    && is_told(&self.init[*index])
                    && self.told.borrow_mut().insert(*index)
                {
                    found.push(*index);
                }
            });
        }
        let number = |i| self.printer(&[], true).number(i);
        let each = found.into_iter().map(|i| {
            let n = match &self.init[i] {
                InitValue::Set(p) => self.node(p)?,
                InitValue::Subplan(s) => self.subquery(i, s)?,
                _ => Node::new("Result"),
            };
            Ok((format!("SubPlan {}", number(i)), n))
        });
        each.collect()
    }

    /// The plan of `s`, init value `index`.
    pub(super) fn subquery(&self, index: usize, s: &'a Subplan) -> SqlResult<Node> {
        let mut before = self.listed(s.first..index)?;
        let mut n = match (kept_rows(s), &s.plan) {
            (Some(rows), _) => {
                let mut n = Node::new("Materialize");
                n.seen = self.tree.seen(&s.plan);
                let of = self.init[rows].plans().next();
                let input = of.map(|p| self.node(p)).transpose()?.unwrap_or_default();
                n.cost = input.cost;
                n.out.clone_from(&input.out);
                n.inputs.push(input);
                n
            }
            // One row is all it is asked for.
            (_, P::Limit { input, limit, .. }) if s.gives == Gives::Exists && is_one(limit) => {
                self.node(input)?
            }
            // What it gives is what is compared.
            (_, P::Project { input, .. }) if s.gives == Gives::Any => {
                let mut n = self.node(input)?;
                let (_, all) = tests(s);
                n.out = self.computed(&n.out, all.iter().filter_map(|t| t.1.as_ref()));
                n
            }
            (_, p) => self.node(p)?,
        };
        before.append(&mut n.before);
        n.before = before;
        Ok(n)
    }

    /// Which of the init values `of` are told of by themselves, above the plan that has them: not
    /// those of a subquery that has a place of its own.
    pub(super) fn apart(&self, of: std::ops::Range<usize>) -> Vec<usize> {
        let mut own: Vec<usize> = of.clone().collect();
        for i in of {
            if let InitValue::Subplan(s) = &self.init[i] {
                let first = kept_rows(s).unwrap_or(s.first);
                own.retain(|&x| x != first && !(s.first..=i).contains(&x));
            }
        }
        own
    }
}

fn is_one(limit: &Option<X>) -> bool {
    let value = |e: &X| matches!(e, X::Literal { value, .. } if *value == Datum::Int8(1));
    limit.as_ref().is_some_and(value)
}
