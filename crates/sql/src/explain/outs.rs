//! The columns that a node gives.

use pscale_exec::expr::Expr as X;
use pscale_exec::types::Field;

use super::expr::{Out, Printer};
use super::tree::Nodes;

impl Nodes<'_> {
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
}
