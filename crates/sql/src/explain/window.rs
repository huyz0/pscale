//! Window functions, as `WindowAgg`.

use pscale_exec::expr::{Expr as X, WindowFunc};
use pscale_exec::plan::{PhysicalPlan as P, SortKey};

use super::expr::{Out, Printer};
use super::node::Node;
use super::tree::Nodes;
use crate::error::SqlResult;

impl Printer<'_> {
    /// `get_windowfunc_expr`, which does not know the window by the time of a plan.
    fn window(&self, f: &WindowFunc) -> String {
        let name = match f {
            WindowFunc::Agg(a) => return self.aggregate(a, self) + " OVER (?)",
            WindowFunc::RowNumber => "row_number",
            WindowFunc::Rank => "rank",
            WindowFunc::DenseRank => "dense_rank",
            WindowFunc::PercentRank => "percent_rank",
            WindowFunc::CumeDist => "cume_dist",
            WindowFunc::Ntile(_) => "ntile",
            WindowFunc::Shift { ahead: true, .. } => "lead",
            WindowFunc::Shift { .. } => "lag",
            WindowFunc::First(_) => "first_value",
            WindowFunc::Last(_) => "last_value",
            WindowFunc::Nth(..) => "nth_value",
        };
        let args: Vec<String> = f.exprs().into_iter().map(|e| self.show(e)).collect();
        format!("{name}({}) OVER (?)", args.join(", "))
    }
}

impl<'a> Nodes<'a> {
    /// `calls` beside each row of `input`, ordered by `keys` columns in partitions.
    pub(super) fn window(
        &self,
        input: &'a P,
        (partition, order): (&[usize], &[SortKey]),
        calls: &[(WindowFunc, String)],
    ) -> SqlResult<Node> {
        let input = self.node(input)?;
        let mut n = Node::new("WindowAgg");
        let over = self.printer(&input.out, true);
        let made = calls.iter().map(|(f, _)| Out {
            plain: Printer {
                full: false,
                ..over
            }
            .window(f),
            full: Printer { full: true, ..over }.window(f),
            is_column: false,
        });
        let beside: Vec<X> = (0..input.out.len()).map(X::Column).collect();
        let beside = self.computed_above(&input.out, beside.iter());
        n.out = beside.into_iter().chain(made).collect();
        n.cost = (input.cost).windowed(partition.len() + order.len(), calls.len());
        n.inputs.push(input);
        Ok(n)
    }
}
