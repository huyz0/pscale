//! Output schemas of plan nodes, type-checking their expressions.

use super::joined::{self, Joined};
use super::{JoinKind, PhysicalPlan, TableRef};
use crate::error::{ExecError, Result, SqlState};
use crate::expr::{Expr, FrameMode};
use crate::types::{Datum, Field, Schema, SqlType, TypeKind};

mod init;
mod keys;
mod parts;

use keys::{check_beside, check_key, check_part};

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
            | PhysicalPlan::IndexProbe {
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
            PhysicalPlan::Gather { input } => input.schema(),
            PhysicalPlan::Keyed { input, pins, .. } => parts::keyed(input, *pins),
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
            PhysicalPlan::Lateral {
                input,
                args,
                outer,
                schema,
                ..
            } => {
                let mut out = input.schema()?;
                for (e, ty) in args {
                    check_fits(e, &out, *ty)?;
                }
                schema.iter().cloned().for_each(|mut f| {
                    f.nullable |= outer;
                    out.push(f);
                });
                Ok(out)
            }
            // Its inputs are looked at once, by `ops::check`: a set operation of thousands of
            // members would have them typed anew for each node above them.
            PhysicalPlan::Append { schema, .. } | PhysicalPlan::Common { schema, .. } => {
                Ok(schema.clone())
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
            PhysicalPlan::Window {
                input,
                partition,
                order,
                frame,
                calls,
            } => {
                let s = input.schema()?;
                project(&s, partition)?;
                let columns = order.iter().all(|k| matches!(k.expr, Expr::Column(_)));
                if !columns {
                    return Err(mismatch("a window ordered by no column".to_owned()));
                }
                for k in order {
                    k.expr.ty(&s)?;
                }
                for e in frame.exprs() {
                    match (frame.mode, order.as_slice()) {
                        (FrameMode::Range, [_]) => drop(e.ty(&[])?),
                        (FrameMode::Range, _) => {
                            return Err(mismatch("a distance needs one key".to_owned()));
                        }
                        _ => check_fits(e, &[], SqlType::INT8)?,
                    }
                }
                let mut out = s.clone();
                for (f, name) in calls {
                    out.push(Field::new(name.clone(), f.ty(&s)?, f.nullable()));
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
            PhysicalPlan::First { input, on } => {
                let s = input.schema()?;
                on.iter().try_for_each(|&i| column(&s, i).map(|_| ()))?;
                Ok(s)
            }
            PhysicalPlan::Nearest {
                input,
                query,
                beside,
                below,
                ..
            } => {
                query.ty(&[])?;
                check_beside(input, beside)?;
                if let Some(below) = below {
                    check_fits(below, &[], SqlType::FLOAT8)?;
                }
                input.schema()
            }
            PhysicalPlan::Ranking { query, .. } => {
                check_fits(query, &[], SqlType::TEXT)?;
                Ok(vec![Field::new("by", SqlType::BYTEA, true)])
            }
            PhysicalPlan::Matching { input, any, .. } => {
                for q in any.iter().flat_map(|m| &m.queries) {
                    check_fits(q, &[], SqlType::of(TypeKind::Tsquery))?;
                }
                any.iter()
                    .try_for_each(|m| check_beside(input, &m.beside))?;
                input.schema()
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
            PhysicalPlan::LockRows {
                input,
                locks,
                again,
            } => {
                let s = input.schema()?;
                for l in locks {
                    project(&s, &l.key)?;
                    let leaf = again.leaves.get(l.leaf);
                    if leaf.is_none_or(|f| f.stored.len() != f.columns.len()) {
                        return Err(mismatch("a lock of no table's row".to_owned()));
                    }
                }
                for f in &again.leaves {
                    project(&s, &f.columns)?;
                    project(&s, f.found.as_slice())?;
                }
                let types = |s: &Schema| s.iter().map(|f| f.ty).collect::<Vec<_>>();
                if types(&again.plan.schema()?) != types(&s) {
                    return Err(mismatch("another row than the one locked".to_owned()));
                }
                Ok(s)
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
                check,
                conflict,
            } => {
                check_tests(check.as_ref(), &table.columns)?;
                if let Some(u) = conflict.as_ref().and_then(|c| c.update.as_ref()) {
                    u.schema()?;
                }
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
                check,
                joined,
                merge: _,
            } => {
                let s = source.schema()?;
                let columns = check_whole_rows(table, joined, &s)?;
                check_tests(check.as_ref(), &columns)?;
                for (c, e) in assignments {
                    check_fits(e, &s, column(&table.columns, *c)?.ty)?;
                }
                returning_schema(&columns, returning)
            }
            PhysicalPlan::Delete {
                table,
                source,
                returning,
                joined,
            } => {
                let columns = check_whole_rows(table, joined, &source.schema()?)?;
                returning_schema(&columns, returning)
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
            PhysicalPlan::IndexProbe { index, key, .. } => {
                if key.is_empty() || key.len() > index.columns.len() {
                    return Err(mismatch(format!(
                        "a key of {} parts for {} columns",
                        key.len(),
                        index.columns.len()
                    )));
                }
                for (part, &c) in key.iter().zip(&index.columns) {
                    let ty = column(&table.columns, c)?.ty;
                    check_part(part, ty)?;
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
}

/// A write's `check` gives a number over the table's columns.
fn check_tests(check: Option<&Expr>, columns: &[Field]) -> Result<()> {
    check.map_or(Ok(()), |e| check_fits(e, columns, SqlType::INT4))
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
    let side = |s: &Schema, nulls: bool| {
        let each = s.iter().cloned().map(move |mut f| {
            f.nullable |= nulls;
            f
        });
        each.collect::<Vec<_>>()
    };
    let mut both = side(&l, kind == JoinKind::Full);
    both.extend(side(&r, matches!(kind, JoinKind::Left | JoinKind::Full)));
    if let Some(c) = cond {
        check_fits(c, &both, SqlType::BOOL)?;
    }
    Ok(match kind {
        JoinKind::Inner | JoinKind::Left | JoinKind::Full => both,
        JoinKind::Semi | JoinKind::Anti | JoinKind::NotIn => l,
    })
}

/// The columns that a write to `table` has at hand, which `s`, its source, must yield.
fn check_whole_rows(
    table: &TableRef,
    joined: &Option<Box<Joined>>,
    s: &[Field],
) -> Result<Vec<Field>> {
    let all = [&table.columns[..], joined::columns(joined)].concat();
    let same = |s: &[Field]| {
        s.len() == all.len() && s.iter().zip(&all).all(|(a, b)| same_values(a.ty, b.ty))
    };
    let again = match joined.as_ref().and_then(|j| j.recheck.as_ref()) {
        Some(p) => same(&p.schema()?),
        None => true,
    };
    if same(s) && again {
        Ok(all)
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
