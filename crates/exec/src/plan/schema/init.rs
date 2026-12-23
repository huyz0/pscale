//! Type-checks a query's init values and what refers to them.

use super::super::{InitValue, PhysicalPlan, Query};
use super::{mismatch, same_values};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::types::{Schema, SqlType};

impl Query {
    /// The root's output columns, after type-checking every init value: a
    /// subquery yields one column, an init expression reads no column, and
    /// an `InitRef` (in an init value's plan too) names an earlier init value
    /// of its type.
    pub fn schema(&self) -> Result<Schema> {
        let mut types = Vec::with_capacity(self.init.len());
        for v in &self.init {
            let ty = match v {
                InitValue::Expr(e) => {
                    check_init_refs(e, &types)?;
                    e.ty(&[])?
                }
                InitValue::Subquery(p) => {
                    check_plan_init_refs(p, &types)?;
                    let s = p.schema()?;
                    if s.len() != 1 {
                        return Err(ExecError::new(
                            SqlState::SyntaxError,
                            "subquery must return only one column",
                        ));
                    }
                    s[0].ty
                }
            };
            types.push(ty);
        }
        check_plan_init_refs(&self.root, &types)?;
        self.root.schema()
    }
}

fn check_init_refs(e: &Expr, types: &[SqlType]) -> Result<()> {
    let mut bad = None;
    e.visit(&mut |x| {
        if let Expr::InitRef { index, ty } = x
            && types.get(*index).is_none_or(|t| !same_values(*t, *ty))
        {
            bad.get_or_insert(*index);
        }
    });
    match bad {
        None => Ok(()),
        Some(i) => Err(mismatch(format!(
            "init value {i} is not an earlier init value of that type"
        ))),
    }
}

fn check_plan_init_refs(p: &PhysicalPlan, types: &[SqlType]) -> Result<()> {
    for e in p.exprs() {
        check_init_refs(e, types)?;
    }
    p.children()
        .into_iter()
        .try_for_each(|c| check_plan_init_refs(c, types))
}
