//! What a statement computes beside its rows: the plans of its subqueries and `WITH` queries.

use std::ops::Range;

use pscale_exec::plan::{InitValue, PhysicalPlan as P, Query, Recursion};

use super::cost::Cost;
use super::expr::Out;
use super::node::{Node, Target};
use super::ranked::is_told;
use super::tree::{Nodes, columns};
use crate::error::SqlResult;
use crate::plan::program::Part;

impl<'a> Nodes<'a> {
    /// The plans of those of the init values `of` that are told of by themselves, with their names.
    pub(super) fn listed(&self, of: Range<usize>) -> SqlResult<Vec<(String, Node)>> {
        let query = self.query;
        let mut all = Vec::new();
        for i in self.apart(of) {
            let common = || format!("CTE {}", self.common(query, i));
            all.push(match &query.init[i] {
                InitValue::Work(_) => match self.part(i) {
                    Some(p) => (format!("CTE {}", p.name), self.write(&p.write)?),
                    None => continue,
                },
                v if !is_told(v) => continue,
                InitValue::Subquery(p) => {
                    let number = self.printer(&[], true).number(i);
                    (format!("InitPlan {number}"), self.node(p)?)
                }
                InitValue::Rows(p) => (common(), self.node(p)?),
                InitValue::Expr(_)
                | InitValue::Write(..)
                | InitValue::Outer(_)
                | InitValue::Set(_)
                | InitValue::Subplan(_) => continue,
                InitValue::Recursion(r) => (common(), self.recursion(r)?),
            });
        }
        Ok(all)
    }

    /// The write whose rows are init value `index`.
    fn part(&self, index: usize) -> Option<&'a Part> {
        self.parts.iter().copied().find(|p| p.init == index)
    }

    /// What the `WITH` query is called that is init value `index`.
    fn common(&self, query: &'a Query, index: usize) -> &'a str {
        fn find(p: &P, of: usize) -> Option<&str> {
            match p {
                P::Common {
                    index,
                    called: Some(names),
                    ..
                } if *index == of => Some(&names[0]),
                p => p.children().into_iter().find_map(|p| find(p, of)),
            }
        }
        let plans = query.init.iter().flat_map(InitValue::plans);
        let parts = self.parts.iter().map(|p| &p.write.source.root);
        let mut all = plans.chain([&query.root]).chain(parts);
        all.find_map(|p| find(p, index)).unwrap_or("")
    }

    /// What it takes to make the rows of init value `index`: those of a recursion's start for what
    /// its step reads.
    fn kept(&self, index: usize) -> SqlResult<Cost> {
        if let Some(cost) = self.kept.borrow().get(&index) {
            return Ok(*cost);
        }
        // Its relations get their names where it is printed.
        let names = self.names.borrow().clone();
        let recursion = |v: &&InitValue| matches!(v, InitValue::Recursion(r) if r.work == index);
        let cost = match self.init.get(index) {
            Some(InitValue::Rows(p)) => self.node(p)?.cost,
            Some(InitValue::Recursion(r)) => self.recursion(r)?.cost,
            _ => match (self.init.iter().find(recursion), self.part(index)) {
                (Some(InitValue::Recursion(r)), _) => self.node(&r.start)?.cost,
                (_, Some(p)) => self.node(&p.write.source.root)?.cost,
                _ => Cost::default(),
            },
        };
        self.names.replace(names);
        self.kept.borrow_mut().insert(index, cost);
        Ok(cost)
    }

    fn recursion(&self, r: &'a Recursion) -> SqlResult<Node> {
        let mut n = Node::new("Recursive Union");
        let (start, step) = (self.node(&r.start)?, self.node(&r.step)?);
        n.cost = start.cost.repeated(step.cost);
        n.out.clone_from(&start.out);
        n.seen = (self.tree.ran.watch.map(|w| w.recursion(r))).unwrap_or_default();
        n.inputs = vec![start, step];
        Ok(n)
    }

    /// `p`, which reads init value `index`; `called` is its name and its alias.
    pub(super) fn reference(
        &self,
        p: &P,
        index: usize,
        called: Option<&[String; 2]>,
    ) -> SqlResult<Node> {
        let work = matches!(self.init.get(index), Some(InitValue::Work(_)));
        let work = work && self.part(index).is_none();
        let mut n = Node::new(if work { "WorkTable Scan" } else { "CTE Scan" });
        let [name, alias] = called.cloned().unwrap_or_default();
        let alias = self.name(alias);
        n.out = self.named(&columns(p)?);
        for o in &mut n.out {
            *o = Out::column(&alias, &o.plain);
        }
        n.target = Some(Target {
            key: "CTE Name",
            schema: None,
            name,
            alias,
        });
        n.cost = match self.init.get(index) {
            Some(InitValue::Work(_)) if work => self.kept(index)?.kept(10.0),
            _ => self.kept(index)?.kept(1.0),
        };
        Ok(n)
    }
}
