//! Type-checks a query's init values and what refers to them.

use super::super::{InitValue, PhysicalPlan, Query};
use super::{mismatch, same_values};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::types::{Field, Schema, SqlType};

/// What an init value gives those after it.
enum Given {
    Value(SqlType),
    Rows(Schema),
}

impl Query {
    /// The root's output columns, after type-checking every init value: a
    /// subquery yields one column, an init expression reads no column, and
    /// an `InitRef` or `Common` (in an init value's plan too) names an earlier
    /// init value of its type.
    pub fn schema(&self) -> Result<Schema> {
        let mut given = Vec::with_capacity(self.init.len());
        for v in &self.init {
            for p in v.plans() {
                check_plan_inits(p, &given)?;
            }
            given.push(match v {
                InitValue::Expr(e) => {
                    check_init_refs(e, &given)?;
                    Given::Value(e.ty(&[])?)
                }
                InitValue::Subquery(p) => {
                    let s = p.schema()?;
                    if s.len() != 1 {
                        return Err(ExecError::new(
                            SqlState::SyntaxError,
                            "subquery must return only one column",
                        ));
                    }
                    Given::Value(s[0].ty)
                }
                InitValue::Rows(p) => Given::Rows(p.schema()?),
                InitValue::Work(s) => Given::Rows(s.clone()),
                InitValue::Recursion(r) => {
                    let s = r.start.schema()?;
                    let work = self.init.get(r.work).filter(|_| r.work < given.len());
                    let fits = matches!(work, Some(InitValue::Work(w)) if alike(w, &s));
                    if !fits || !alike(&r.step.schema()?, &s) {
                        return Err(mismatch("the parts of a recursion differ".into()));
                    }
                    Given::Rows(s)
                }
            });
        }
        check_plan_inits(&self.root, &given)?;
        self.root.schema()
    }
}

fn alike(a: &[Field], b: &[Field]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.ty.same_kind(b.ty))
}

fn check_init_refs(e: &Expr, given: &[Given]) -> Result<()> {
    let mut bad = None;
    e.visit(&mut |x| {
        if let Expr::InitRef { index, ty } = x
            && !matches!(given.get(*index), Some(Given::Value(t)) if same_values(*t, *ty))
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

fn check_plan_inits(p: &PhysicalPlan, given: &[Given]) -> Result<()> {
    if let PhysicalPlan::Common { index, schema, .. } = p
        && !matches!(given.get(*index), Some(Given::Rows(s)) if alike(s, schema))
    {
        return Err(mismatch(format!(
            "init value {index} is not one with these rows"
        )));
    }
    for e in p.exprs() {
        check_init_refs(e, given)?;
    }
    p.children()
        .into_iter()
        .try_for_each(|c| check_plan_inits(c, given))
}
