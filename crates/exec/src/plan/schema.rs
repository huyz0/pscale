//! Output schemas of plan nodes, type-checking their expressions.

use super::{JoinKind, PhysicalPlan, TableRef};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::types::{Datum, Field, Schema, SqlType};

impl PhysicalPlan {
    /// The output columns, type-checking every expression on the way: the
    /// planner's lowering is wrong if this fails.
    pub fn schema(&self) -> Result<Schema> {
        match self {
            PhysicalPlan::Values { schema, rows } => {
                for row in rows {
                    if row.len() != schema.len() {
                        return Err(mismatch(format!(
                            "VALUES row has {} columns, expected {}",
                            row.len(),
                            schema.len()
                        )));
                    }
                    for (e, f) in row.iter().zip(schema) {
                        check_fits(e, &[], f.ty)?;
                    }
                }
                Ok(schema.clone())
            }
            PhysicalPlan::SeqScan {
                table,
                projection,
                filter,
            }
            | PhysicalPlan::IndexScan {
                table,
                projection,
                filter,
                ..
            }
            | PhysicalPlan::PkGet {
                table,
                projection,
                filter,
                ..
            } => {
                if let Some(f) = filter {
                    check_fits(f, &table.columns, SqlType::BOOL)?;
                }
                self.check_keys(table)?;
                project(&table.columns, projection)
            }
            PhysicalPlan::Filter { input, predicate } => {
                let s = input.schema()?;
                check_fits(predicate, &s, SqlType::BOOL)?;
                Ok(s)
            }
            PhysicalPlan::Project { input, exprs } => {
                let s = input.schema()?;
                exprs.iter().map(|(e, name)| field(e, name, &s)).collect()
            }
            PhysicalPlan::HashAggregate {
                input,
                group_by,
                aggs,
            } => {
                let s = input.schema()?;
                let mut out = group_by
                    .iter()
                    .map(|(e, name)| field(e, name, &s))
                    .collect::<Result<Schema>>()?;
                for (a, name) in aggs {
                    out.push(Field::new(name.clone(), a.ty(&s)?, a.nullable()));
                }
                Ok(out)
            }
            PhysicalPlan::Sort { input, keys } => {
                let s = input.schema()?;
                for k in keys {
                    k.expr.ty(&s)?;
                }
                Ok(s)
            }
            PhysicalPlan::Limit {
                input,
                limit,
                offset,
            } => {
                for e in limit.iter().chain(offset) {
                    check_fits(e, &[], SqlType::INT8)?;
                }
                input.schema()
            }
            PhysicalPlan::HashJoin {
                left,
                right,
                kind,
                keys,
                residual,
            } => {
                let (l, r) = (left.schema()?, right.schema()?);
                for (lk, rk) in keys {
                    let (lt, rt) = (lk.ty(&l)?, rk.ty(&r)?);
                    if !same_values(lt, rt) {
                        return Err(mismatch(format!("join keys {lt} and {rt} differ")));
                    }
                }
                join_schema(l, r, *kind, residual.as_ref())
            }
            PhysicalPlan::NestedLoopJoin {
                left,
                right,
                kind,
                predicate,
            } => join_schema(left.schema()?, right.schema()?, *kind, predicate.as_ref()),
            PhysicalPlan::Insert {
                table,
                columns,
                source,
                returning,
            } => {
                let s = source.schema()?;
                if s.len() != columns.len() {
                    return Err(mismatch(format!(
                        "INSERT has {} expressions for {} target columns",
                        s.len(),
                        columns.len()
                    )));
                }
                for (f, &c) in s.iter().zip(columns) {
                    let target = column(&table.columns, c)?;
                    if !same_values(f.ty, target.ty) {
                        return Err(mismatch(format!(
                            "column \"{}\" is of type {} but expression is of type {}",
                            target.name, target.ty, f.ty
                        )));
                    }
                }
                returning_schema(&table.columns, returning)
            }
            PhysicalPlan::Update {
                table,
                assignments,
                source,
                returning,
            } => {
                let s = source.schema()?;
                check_whole_rows(table, &s)?;
                for (c, e) in assignments {
                    check_fits(e, &s, column(&table.columns, *c)?.ty)?;
                }
                returning_schema(&table.columns, returning)
            }
            PhysicalPlan::Delete {
                table,
                source,
                returning,
            } => {
                check_whole_rows(table, &source.schema()?)?;
                returning_schema(&table.columns, returning)
            }
        }
    }

    fn check_keys(&self, table: &TableRef) -> Result<()> {
        match self {
            PhysicalPlan::IndexScan { index, lo, hi, .. } => {
                for b in lo.iter().chain(hi) {
                    if b.values.len() > index.columns.len() {
                        return Err(mismatch(format!(
                            "index bound has {} values for {} columns",
                            b.values.len(),
                            index.columns.len()
                        )));
                    }
                    for (e, &c) in b.values.iter().zip(&index.columns) {
                        check_fits(e, &[], column(&table.columns, c)?.ty)?;
                    }
                }
                Ok(())
            }
            PhysicalPlan::PkGet { key, .. } => {
                if key.len() != table.primary_key.len() {
                    return Err(mismatch(format!(
                        "primary key of \"{}\" has {} columns, got {}",
                        table.name,
                        table.primary_key.len(),
                        key.len()
                    )));
                }
                for (e, &c) in key.iter().zip(&table.primary_key) {
                    check_fits(e, &[], column(&table.columns, c)?.ty)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The node's inputs, left to right.
    pub fn children(&self) -> Vec<&PhysicalPlan> {
        match self {
            PhysicalPlan::Values { .. }
            | PhysicalPlan::SeqScan { .. }
            | PhysicalPlan::IndexScan { .. }
            | PhysicalPlan::PkGet { .. } => vec![],
            PhysicalPlan::Filter { input, .. }
            | PhysicalPlan::Project { input, .. }
            | PhysicalPlan::HashAggregate { input, .. }
            | PhysicalPlan::Sort { input, .. }
            | PhysicalPlan::Limit { input, .. } => vec![input],
            PhysicalPlan::HashJoin { left, right, .. }
            | PhysicalPlan::NestedLoopJoin { left, right, .. } => vec![left, right],
            PhysicalPlan::Insert { source, .. }
            | PhysicalPlan::Update { source, .. }
            | PhysicalPlan::Delete { source, .. } => vec![source],
        }
    }
}

fn mismatch(message: String) -> ExecError {
    ExecError::new(SqlState::DatatypeMismatch, message)
}

fn column(columns: &[Field], i: usize) -> Result<&Field> {
    columns.get(i).ok_or_else(|| {
        ExecError::new(
            SqlState::UndefinedColumn,
            format!("column {i} is past the table's {} columns", columns.len()),
        )
    })
}

fn project(columns: &[Field], projection: &[usize]) -> Result<Schema> {
    projection
        .iter()
        .map(|&i| column(columns, i).cloned())
        .collect()
}

fn field(e: &Expr, name: &str, input: &[Field]) -> Result<Field> {
    Ok(Field::new(name, e.ty(input)?, e.nullable(input)))
}

/// `e` has type `ty`'s kind (any string kind for a string), or is a null literal.
fn check_fits(e: &Expr, input: &[Field], ty: SqlType) -> Result<()> {
    let t = e.ty(input)?;
    let null_lit = matches!(
        e,
        Expr::Literal {
            value: Datum::Null,
            ..
        }
    );
    if same_values(t, ty) || null_lit {
        Ok(())
    } else {
        Err(mismatch(format!(
            "expression of type {t} where {ty} is expected"
        )))
    }
}

/// Two types whose values can be stored or compared as each other: the same
/// kind, or two string kinds.
fn same_values(a: SqlType, b: SqlType) -> bool {
    a.same_kind(b) || (a.kind.is_string() && b.kind.is_string())
}

fn join_schema(l: Schema, r: Schema, kind: JoinKind, cond: Option<&Expr>) -> Result<Schema> {
    let mut both = l.clone();
    both.extend(r.iter().cloned().map(|mut f| {
        if kind == JoinKind::Left {
            f.nullable = true;
        }
        f
    }));
    if let Some(c) = cond {
        check_fits(c, &both, SqlType::BOOL)?;
    }
    Ok(match kind {
        JoinKind::Inner | JoinKind::Left => both,
        JoinKind::Semi | JoinKind::Anti => l,
    })
}

fn check_whole_rows(table: &TableRef, s: &[Field]) -> Result<()> {
    let same = s.len() == table.columns.len()
        && s.iter()
            .zip(&table.columns)
            .all(|(a, b)| same_values(a.ty, b.ty));
    if same {
        Ok(())
    } else {
        Err(mismatch(format!(
            "the source of a write to \"{}\" must yield its whole rows",
            table.name
        )))
    }
}

fn returning_schema(columns: &[Field], returning: &[(Expr, String)]) -> Result<Schema> {
    returning
        .iter()
        .map(|(e, name)| field(e, name, columns))
        .collect()
}
