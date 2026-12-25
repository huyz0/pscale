//! What can be told of an expression without computing it.

use pscale_exec::arrays::ArrayFunc;
use pscale_exec::expr::Func;

use super::{ColId, Expr};

impl Expr {
    /// The column ids this expression reads, subqueries' outer references included.
    pub fn columns(&self, out: &mut Vec<ColId>) {
        self.visit(&mut |e| match e {
            Expr::Col { id, .. } => out.push(*id),
            Expr::Subquery {
                rel,
                correlated: true,
                ..
            } => rel.free_columns(out),
            _ => {}
        });
    }

    /// Whether it calls a function that may give another value on every call.
    pub fn is_volatile(&self) -> bool {
        let mut volatile = false;
        self.visit(&mut |e| {
            volatile |= matches!(e, Expr::Func { oid, .. }
                if Func::by_oid(*oid).is_some_and(Func::is_volatile)
                    || ArrayFunc::by_oid(*oid).is_some_and(ArrayFunc::is_volatile));
        });
        volatile
    }

    /// Whether it or a subquery in it calls such a function.
    pub fn draws(&self) -> bool {
        let mut draws = self.is_volatile();
        self.visit(&mut |e| {
            draws = draws || matches!(e, Expr::Subquery { rel, .. } if rel.draws());
        });
        draws
    }

    /// Whether it calls a function that does something ([`Func::acts`]).
    pub fn acts(&self) -> bool {
        let mut acts = false;
        self.visit(&mut |e| {
            acts |=
                matches!(e, Expr::Func { oid, .. } if Func::by_oid(*oid).is_some_and(Func::acts));
        });
        acts
    }

    /// Whether it holds a call that gives rows.
    pub fn gives_rows(&self) -> bool {
        let mut gives = false;
        self.visit(&mut |e| gives = gives || matches!(e, Expr::Set { .. }));
        gives
    }

    /// Whether it holds a window function call.
    pub(crate) fn has_window(&self) -> bool {
        let mut has = false;
        self.visit(&mut |e| has = has || matches!(e, Expr::Window { .. }));
        has
    }

    /// `true` when the expression reads no column and holds no aggregate or subquery.
    pub fn is_constant(&self) -> bool {
        let mut c = true;
        self.visit(&mut |e| {
            if matches!(
                e,
                Expr::Col { .. }
                    | Expr::Agg { .. }
                    | Expr::Window { .. }
                    | Expr::Set { .. }
                    | Expr::Subquery { .. }
                    | Expr::Subplan { .. }
            ) {
                c = false;
            }
        });
        c
    }
}
