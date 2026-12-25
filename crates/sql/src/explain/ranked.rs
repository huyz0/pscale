//! `<@>`, and what texts are ranked by.

use pscale_exec::expr::Expr as X;
use pscale_exec::plan::{InitValue, PhysicalPlan as P};

use super::expr::Printer;
use super::node::Node;
use super::tree::Nodes;
use crate::bind::ranked::WORDS;
use crate::error::SqlResult;

/// The plan of `v`, if that is what texts are ranked by: for the statement, or for each row's own words.
fn ranking(v: &InitValue) -> Option<&P> {
    let p = match v {
        InitValue::Subquery(p) => p,
        InitValue::Subplan(s) => &s.plan,
        _ => return None,
    };
    matches!(p, P::Ranking { .. }).then_some(p)
}

/// Whether `v` is shown beside the plan that reads it. An index knows what texts are ranked by, so that is
/// no step.
pub(super) fn is_told(v: &InitValue) -> bool {
    !matches!(ranking(v), Some(P::Ranking { by, .. }) if by.index.is_some())
}

impl Printer<'_> {
    /// `bm25_score` of `args` as the operator that the statement has.
    pub(super) fn score(&self, args: &[X], out: &mut String) {
        let index = match args.get(1) {
            Some(X::InitRef { index, .. }) => Some(*index),
            Some(X::Subplan { index, args, .. }) => {
                self.asks(*index, args);
                Some(*index)
            }
            _ => None,
        };
        let query = match index.and_then(|i| ranking(self.init.get(i)?)) {
            Some(P::Ranking { query, .. }) => Some(query),
            _ => None,
        };
        let query = match query {
            Some(X::Func { func, args }) if func.oid() == WORDS => args.first(),
            query => query,
        };
        out.push('(');
        args.iter().take(1).for_each(|text| self.expr(text, out));
        out.push_str(" <@> ");
        query.into_iter().for_each(|q| self.expr(q, out));
        out.push(')');
    }
}

impl<'a> Nodes<'a> {
    /// What the texts that `input` reads are ranked by: a value made of all of them.
    pub(super) fn ranking(&self, input: &'a P) -> SqlResult<Node> {
        let input = self.node(input)?;
        let mut n = Node::new("Aggregate");
        n.of = vec![("Strategy", "Plain"), ("Partial Mode", "Simple")];
        n.cost = input.cost.grouped(0, 1);
        n.inputs.push(input);
        Ok(n)
    }
}
