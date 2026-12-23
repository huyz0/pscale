//! Aggregate calls.

use super::{Expr, SortKey};
use crate::types::{Oid, SqlType};

/// An aggregate call.
#[derive(Clone, Debug, PartialEq)]
pub struct AggCall {
    /// The `pg_proc` OID; `count(*)` is `count()`.
    pub oid: Oid,
    /// The name, as the call wrote it.
    pub name: &'static str,
    /// Its argument, if any.
    pub arg: Option<Expr>,
    /// Its second argument, if it has two.
    pub second: Option<Expr>,
    /// `DISTINCT`.
    pub distinct: bool,
    /// `ORDER BY`: the order in which it takes its values.
    pub order: Vec<SortKey>,
    /// `FILTER (WHERE ...)`.
    pub filter: Option<Expr>,
    /// The direct arguments of one `WITHIN GROUP`. Once grouping is done they read the
    /// grouped columns, not the input's.
    pub direct: Vec<Expr>,
    /// The result type.
    pub ty: SqlType,
}

impl AggCall {
    /// Whether an argument or the filter calls a volatile function: two such calls are never one.
    pub fn is_volatile(&self) -> bool {
        self.exprs().chain(&self.direct).any(Expr::is_volatile)
    }

    /// The expressions it holds that read the input.
    pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
        let args = self.arg.iter().chain(&self.second);
        args.chain(self.order.iter().map(|k| &k.expr))
            .chain(&self.filter)
    }

    /// The same, to change.
    pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
        let args = self.arg.iter_mut().chain(&mut self.second);
        args.chain(self.order.iter_mut().map(|k| &mut k.expr))
            .chain(&mut self.filter)
    }
}
