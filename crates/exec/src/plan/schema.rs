//! Output schemas of plan nodes, type-checking their expressions.

use super::{InitValue, JoinKind, PhysicalPlan, Query, TableRef};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::Expr;
use crate::types::{Datum, Field, Schema, SqlType, TypeKind};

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
            PhysicalPlan::Expand {
                input,
                carry,
                sets,
                ordinality,
                on,
                ..
            } => {
                let s = input.schema()?;
                let mut out = project(&s, carry)?;
                for call in sets {
                    let args = call.args.iter().map(|e| e.ty(&s));
                    let args = args.collect::<Result<Vec<_>>>()?;
                    let cols: Vec<SqlType> = call.cols.iter().map(|f| f.ty).collect();
                    if !call.func.takes(&args, &cols) {
                        return Err(mismatch(format!(
                            "{:?} of {args:?} does not give {cols:?}",
                            call.func
                        )));
                    }
                    out.extend(call.cols.iter().cloned());
                }
                out.extend(
                    ordinality
                        .iter()
                        .map(|n| Field::new(n, SqlType::INT8, true)),
                );
                if let Some(on) = on {
                    check_fits(on, &out, SqlType::BOOL)?;
                }
                Ok(out)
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
                    a.check_direct(&out[..group_by.len()], &s)?;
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
                if *kind == JoinKind::NotIn && (keys.len() != 1 || residual.is_some()) {
                    return Err(mismatch("NOT IN joins on one key alone".into()));
                }
                join_schema(l, r, *kind, residual.as_ref())
            }
            PhysicalPlan::NestedLoopJoin {
                left,
                right,
                kind,
                predicate,
            } => match kind {
                JoinKind::NotIn => Err(mismatch("NOT IN has a key to hash".into())),
                _ => join_schema(left.schema()?, right.schema()?, *kind, predicate.as_ref()),
            },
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
                        check_key(e, column(&table.columns, c)?.ty)?;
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
                    check_key(e, column(&table.columns, c)?.ty)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The expressions the node itself holds, not its inputs'.
    pub fn exprs(&self) -> Vec<&Expr> {
        match self {
            PhysicalPlan::Values { rows, .. } => rows.iter().flatten().collect(),
            PhysicalPlan::SeqScan { filter, .. } => filter.iter().collect(),
            PhysicalPlan::IndexScan { lo, hi, filter, .. } => lo
                .iter()
                .chain(hi)
                .flat_map(|b| &b.values)
                .chain(filter)
                .collect(),
            PhysicalPlan::PkGet { key, filter, .. } => key.iter().chain(filter).collect(),
            PhysicalPlan::Filter { predicate, .. } => vec![predicate],
            PhysicalPlan::Project { exprs, .. } => named_exprs(exprs),
            PhysicalPlan::Expand { sets, on, .. } => {
                sets.iter().flat_map(|s| &s.args).chain(on).collect()
            }
            PhysicalPlan::HashAggregate { group_by, aggs, .. } => {
                let mut v = named_exprs(group_by);
                for (a, _) in aggs {
                    v.extend(a.exprs().chain(&a.direct));
                }
                v
            }
            PhysicalPlan::Sort { keys, .. } => keys.iter().map(|k| &k.expr).collect(),
            PhysicalPlan::Limit { limit, offset, .. } => limit.iter().chain(offset).collect(),
            PhysicalPlan::HashJoin { keys, residual, .. } => keys
                .iter()
                .flat_map(|(l, r)| [l, r])
                .chain(residual)
                .collect(),
            PhysicalPlan::NestedLoopJoin { predicate, .. } => predicate.iter().collect(),
            PhysicalPlan::Insert { returning, .. } | PhysicalPlan::Delete { returning, .. } => {
                named_exprs(returning)
            }
            PhysicalPlan::Update {
                assignments,
                returning,
                ..
            } => {
                let mut v: Vec<&Expr> = assignments.iter().map(|(_, e)| e).collect();
                v.extend(named_exprs(returning));
                v
            }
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
            | PhysicalPlan::Expand { input, .. }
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

/// `e` can be compared with a key of type `ty`: as [`check_fits`], or an `inet` with a `cidr`,
/// whose bytes order alike.
fn check_key(e: &Expr, ty: SqlType) -> Result<()> {
    match (e.ty(&[])?.kind, ty.kind) {
        (TypeKind::Inet, TypeKind::Cidr) => Ok(()),
        _ => check_fits(e, &[], ty),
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
        JoinKind::Semi | JoinKind::Anti | JoinKind::NotIn => l,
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

fn named_exprs(v: &[(Expr, String)]) -> Vec<&Expr> {
    v.iter().map(|(e, _)| e).collect()
}
