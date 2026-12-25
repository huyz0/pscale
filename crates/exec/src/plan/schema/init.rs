//! Type-checks a query's init values and what refers to them.

use super::super::{Gives, InitValue, PhysicalPlan, Query};
use super::{mismatch, same_values};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::types::{Field, Schema, SqlType};

/// What an init value gives those after it.
enum Given {
    Value(SqlType),
    Rows(Schema),
    /// A subquery: what it reads of a row, and its columns.
    Subplan(Vec<SqlType>, Schema),
}

impl Query {
    /// The root's output columns, after type-checking every init value: a
    /// subquery yields one column, an init expression reads no column, and
    /// an `InitRef` or `Common` (in an init value's plan too) names an earlier
    /// init value of its type.
    pub fn schema(&self) -> Result<Schema> {
        // What stands for the rows of a step, or of a table that is looked at again, is computed by
        // nobody, so it may come later.
        let works = self.init.iter().map(|v| match v {
            InitValue::Work(s) => Some(Given::Rows(s.clone())),
            _ => None,
        });
        let mut given: Vec<_> = works.collect();
        for (i, v) in self.init.iter().enumerate() {
            for p in v.plans() {
                check_plan_inits(p, &given)?;
            }
            given[i] = Some(match v {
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
                InitValue::Rows(p) | InitValue::Write(p, _) => Given::Rows(p.schema()?),
                InitValue::Outer(ty) => Given::Value(*ty),
                InitValue::Set(p) => {
                    let s = p.schema()?;
                    let of = s.iter().map(|f| f.ty).collect();
                    Given::Subplan(of, vec![Field::new("", SqlType::BOOL, true)])
                }
                InitValue::Subplan(s) => {
                    let outer = self.init[..i].iter().skip(s.first).take(s.outer);
                    let outer: Vec<SqlType> = outer
                        .filter_map(|v| match v {
                            InitValue::Outer(ty) => Some(*ty),
                            _ => None,
                        })
                        .collect();
                    let columns = s.plan.schema()?;
                    let fits = match s.gives {
                        Gives::One => columns.len() == 1,
                        Gives::Any => columns.len() == 1 && columns[0].ty.same_kind(SqlType::BOOL),
                        Gives::Exists | Gives::Rows => true,
                    };
                    let known = s.known.is_none_or(|k| {
                        let of = outer.last().copied().into_iter();
                        let column = [Field::new("", SqlType::BOOL, true)];
                        s.gives == Gives::Exists && gives(given.get(k.set), of, &column)
                    });
                    if outer.len() != s.outer || !fits || !known {
                        return Err(mismatch("a subquery's parts do not fit".into()));
                    }
                    let columns = match s.gives {
                        Gives::One | Gives::Rows => columns,
                        _ => vec![Field::new("", SqlType::BOOL, true)],
                    };
                    Given::Subplan(outer, columns)
                }
                InitValue::Work(s) => Given::Rows(s.clone()),
                InitValue::Recursion(r) => {
                    let s = r.start.schema()?;
                    let work = self.init.get(r.work).filter(|_| r.work < i);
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

/// Whether `given` is a subquery that reads `args` and has these columns.
fn gives(
    given: Option<&Option<Given>>,
    args: impl Iterator<Item = SqlType>,
    columns: &[Field],
) -> bool {
    let Some(Some(Given::Subplan(outer, of))) = given else {
        return false;
    };
    let same = |a: SqlType, b: &SqlType| a.same_kind(*b);
    let args: Vec<SqlType> = args.collect();
    let all = args.len() == outer.len() && args.iter().zip(outer).all(|(a, b)| same(*a, b));
    all && alike(of, columns)
}

fn check_init_refs(e: &Expr, given: &[Option<Given>]) -> Result<()> {
    let mut bad = None;
    e.visit(&mut |x| {
        if let Expr::InitRef { index, ty } = x
            && !matches!(given.get(*index), Some(Some(Given::Value(t))) if same_values(*t, *ty))
        {
            bad.get_or_insert(*index);
        }
        if let Expr::Subplan { index, args, ty } = x {
            let args = args.iter().map(|a| a.1);
            if !gives(given.get(*index), args, &[Field::new("", *ty, true)]) {
                bad.get_or_insert(*index);
            }
        }
    });
    match bad {
        None => Ok(()),
        Some(i) => Err(mismatch(format!(
            "init value {i} is not an earlier init value of that type"
        ))),
    }
}

fn check_plan_inits(p: &PhysicalPlan, given: &[Option<Given>]) -> Result<()> {
    if let PhysicalPlan::Common { index, schema, .. } = p
        && !matches!(given.get(*index), Some(Some(Given::Rows(s))) if alike(s, schema))
    {
        return Err(mismatch(format!(
            "init value {index} is not one with these rows"
        )));
    }
    if let PhysicalPlan::Lateral {
        index,
        args,
        schema,
        ..
    } = p
        && !gives(given.get(*index), args.iter().map(|a| a.1), schema)
    {
        return Err(mismatch(format!(
            "init value {index} is not a subquery with these rows"
        )));
    }
    for e in p.exprs() {
        check_init_refs(e, given)?;
    }
    p.children()
        .into_iter()
        .try_for_each(|c| check_plan_inits(c, given))
}
