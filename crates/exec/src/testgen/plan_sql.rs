//! A read-only plan rendered as one Postgres query, so the plan oracle and
//! the plan fuzzer run the same query on Postgres and on the executor.
//! Every node is a subquery whose columns are named `c0, c1, …` in its
//! output order; a join names its inputs' columns `l0…` and `r0…`.
//! Each input is a fenced subquery (see `sub`).

use crate::error::{ExecError, Result};
use crate::expr::Expr;
use crate::plan::{JoinKind, PhysicalPlan, SortKey};
use crate::types::{Field, Schema};

use super::sql::{agg, expr};

/// `plan` as SQL; the query's columns are `c0, c1, …`. A node outside the
/// read-only operators, or an expression that reads a parameter or an
/// init value, is refused.
pub fn plan(p: &PhysicalPlan) -> Result<String> {
    Ok(match p {
        PhysicalPlan::Values { schema, rows } => {
            let named = names(schema, "c");
            if rows.is_empty() {
                // No rows of the right types.
                let cols = cast_nulls(schema);
                format!("SELECT {cols} WHERE false")
            } else {
                let lines: Vec<String> = rows
                    .iter()
                    .map(|r| {
                        let vals: Vec<String> = r
                            .iter()
                            .zip(schema)
                            .map(|(e, f)| format!("CAST({} AS {})", expr(e, &[], &[]), f.ty))
                            .collect();
                        format!("({})", vals.join(", "))
                    })
                    .collect();
                let cols: Vec<&str> = named.iter().map(|f| f.name.as_str()).collect();
                format!(
                    "SELECT * FROM (VALUES {}) v({})",
                    lines.join(", "),
                    cols.join(", ")
                )
            }
        }
        PhysicalPlan::SeqScan {
            table,
            projection,
            filter,
        } => {
            let cols: Vec<String> = projection
                .iter()
                .enumerate()
                .map(|(k, &i)| format!("\"{}\" AS c{k}", table.columns[i].name))
                .collect();
            let mut q = format!("SELECT {} FROM {}", list_or_nothing(&cols), table.name);
            if let Some(f) = filter {
                q.push_str(&format!(" WHERE {}", qual(f, &table.columns)));
            }
            q
        }
        PhysicalPlan::Gather { input } => return plan(input),
        PhysicalPlan::Filter { input, predicate } => {
            let s = names(&input.schema()?, "c");
            format!(
                "SELECT * FROM ({}) s WHERE {}",
                sub(input)?,
                qual(predicate, &s)
            )
        }
        PhysicalPlan::Project { input, exprs } => {
            let s = names(&input.schema()?, "c");
            let cols: Vec<String> = exprs
                .iter()
                .enumerate()
                .map(|(k, (e, _))| format!("{} AS c{k}", expr(e, &s, &[])))
                .collect();
            format!("SELECT {} FROM ({}) s", list_or_nothing(&cols), sub(input)?)
        }
        PhysicalPlan::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            let s = names(&input.schema()?, "c");
            let by: Vec<_> = group_by.iter().map(|(e, _)| e.clone()).collect();
            let keys: Vec<String> = by.iter().map(|e| expr(e, &s, &[])).collect();
            let cols: Vec<String> = keys
                .iter()
                .cloned()
                .chain(aggs.iter().map(|(a, _)| agg(a, &s, &by)))
                .enumerate()
                .map(|(k, c)| format!("{c} AS c{k}"))
                .collect();
            let mut q = format!("SELECT {} FROM ({}) s", list_or_nothing(&cols), sub(input)?);
            if !keys.is_empty() {
                q.push_str(&format!(" GROUP BY {}", keys.join(", ")));
            }
            q
        }
        PhysicalPlan::Sort { input, keys } => {
            let s = names(&input.schema()?, "c");
            format!(
                "SELECT * FROM ({}) s ORDER BY {}",
                sub(input)?,
                order_by(keys, &s)
            )
        }
        PhysicalPlan::First { input, on } => {
            let s = names(&input.schema()?, "c");
            let on: Vec<String> = on.iter().map(|&i| s[i].name.clone()).collect();
            // Its order is that of the sort below it, which a subquery would lose.
            let PhysicalPlan::Sort { input, keys } = &**input else {
                return Err(ExecError::unsupported("DISTINCT ON over no sort"));
            };
            format!(
                "SELECT DISTINCT ON ({}) * FROM ({}) s ORDER BY {}",
                on.join(", "),
                sub(input)?,
                order_by(keys, &s)
            )
        }
        PhysicalPlan::Limit {
            input,
            limit,
            offset,
        } => {
            let mut q = format!("SELECT * FROM ({}) s", sub(input)?);
            if let Some(l) = limit {
                q.push_str(&format!(" LIMIT {}", expr(l, &[], &[])));
            }
            if let Some(o) = offset {
                q.push_str(&format!(" OFFSET {}", expr(o, &[], &[])));
            }
            q
        }
        PhysicalPlan::HashJoin {
            left,
            right,
            kind,
            keys,
            residual,
        } => {
            let (ls, rs) = (names(&left.schema()?, "l"), names(&right.schema()?, "r"));
            let on: Vec<String> = keys
                .iter()
                .map(|(l, r)| format!("({} = {})", expr(l, &ls, &[]), expr(r, &rs, &[])))
                .collect();
            join(left, right, *kind, on, residual.as_ref())?
        }
        PhysicalPlan::NestedLoopJoin {
            left,
            right,
            kind,
            predicate,
        } => join(left, right, *kind, vec![], predicate.as_ref())?,
        other => {
            return Err(ExecError::unsupported(format!(
                "plan_sql: {}",
                format!("{other:?}")
                    .split([' ', '{'])
                    .next()
                    .unwrap_or("node")
            )));
        }
    })
}

/// A condition, evaluated as the executor's qual is. Postgres's planner
/// splits a top-level `AND` (also one an `IN` list becomes) into quals,
/// makes those over no column gating quals tested before any row, and
/// orders the rest by cost (`order_qual_clauses`); `ExecQual` then stops
/// at the first that is not true. The executor takes the plan's order, so
/// the conjuncts over columns nest as `CASE WHEN a THEN b END`: in order,
/// stopping at the first not true, and not split. Those over no column
/// stay top-level quals, gates as in the executor.
fn qual(e: &Expr, over: &[Field]) -> String {
    let lowered = e.lower_in_lists();
    let conjuncts = match lowered {
        Expr::And(args) => args,
        e => vec![e],
    };
    // Classified as the executor sees them, folded: `x + NULL` reads no
    // column once folded, and Postgres folds it to a gate too.
    let reads = |c: &Expr| {
        let mut columns = false;
        let folded = c.fold(over).unwrap_or_else(|_| c.clone());
        folded.visit(&mut |x| columns |= matches!(x, Expr::Column(_)));
        columns
    };
    let (rows, mut gates): (Vec<Expr>, Vec<Expr>) = conjuncts.into_iter().partition(reads);
    // One inside a nested `AND` gates too, and says nothing new there.
    for c in &rows {
        if let Expr::And(args) = c {
            gates.extend(args.iter().filter(|a| !reads(a)).cloned());
        }
    }
    let mut parts: Vec<String> = gates.iter().map(|g| expr(g, over, &[])).collect();
    if let Some((last, first)) = rows.split_last() {
        let mut nested = expr(last, over, &[]);
        for c in first.iter().rev() {
            nested = format!("CASE WHEN {} THEN {nested} END", expr(c, over, &[]));
        }
        parts.push(format!("({nested})"));
    }
    parts.join(" AND ")
}

/// `p` as a subquery that Postgres's planner neither flattens into its
/// parent nor pushes a condition into (`OFFSET 0`, as
/// `subquery_is_pushdown_safe` refuses one with a limit), so each node's
/// expressions run over its own input, as in the plan, and not reordered
/// across nodes by cost.
fn sub(p: &PhysicalPlan) -> Result<String> {
    let q = plan(p)?;
    Ok(match p {
        PhysicalPlan::Limit { .. } => q,
        _ => q + " OFFSET 0",
    })
}

/// A join on the rendered key equalities `on` and `extra`, which reads
/// the left columns then the right ones.
fn join(
    left: &PhysicalPlan,
    right: &PhysicalPlan,
    kind: JoinKind,
    mut on: Vec<String>,
    extra: Option<&Expr>,
) -> Result<String> {
    let (ls, rs) = (left.schema()?, right.schema()?);
    let both: Schema = names(&ls, "l").into_iter().chain(names(&rs, "r")).collect();
    // Hash keys read both sides.
    let mut correlated = !on.is_empty();
    on.extend(extra.map(|e| qual(e, &both)));
    // An uncorrelated `EXISTS` is planned by Postgres as an init plan run
    // before the left side is read; reading a left column makes it the
    // semi or anti join the plan has (`convert_EXISTS_sublink_to_join`).
    if let Some(e) = extra {
        e.visit(&mut |x| correlated |= matches!(x, Expr::Column(i) if *i < ls.len()));
    }
    if !correlated && kind.narrows() && !ls.is_empty() {
        on.push("(l0 IS NOT DISTINCT FROM l0)".to_string());
    }
    let cond = if on.is_empty() {
        "true".to_string()
    } else {
        on.join(" AND ")
    };
    let side = |p: &PhysicalPlan, s: &Schema, prefix: &str| -> Result<String> {
        let cols: Vec<String> = (0..s.len())
            .map(|i| format!("c{i} AS {prefix}{i}"))
            .collect();
        Ok(format!(
            "(SELECT {} FROM ({}) x)",
            list_or_nothing(&cols),
            sub(p)?
        ))
    };
    let (l, r) = (side(left, &ls, "l")?, side(right, &rs, "r")?);
    let out = match kind {
        JoinKind::Inner | JoinKind::Left | JoinKind::Full => &both[..],
        JoinKind::Semi | JoinKind::Anti | JoinKind::NotIn => &both[..ls.len()],
    };
    let cols: Vec<String> = out
        .iter()
        .enumerate()
        .map(|(k, f)| format!("{} AS c{k}", f.name))
        .collect();
    let select = format!("SELECT {}", list_or_nothing(&cols));
    Ok(match kind {
        JoinKind::Inner => format!("{select} FROM {l} l JOIN {r} r ON {cond}"),
        JoinKind::Left => format!("{select} FROM {l} l LEFT JOIN {r} r ON {cond}"),
        JoinKind::Full => format!("{select} FROM {l} l FULL JOIN {r} r ON {cond}"),
        JoinKind::Semi => {
            format!("{select} FROM {l} l WHERE EXISTS (SELECT 1 FROM {r} r WHERE {cond})")
        }
        JoinKind::Anti => {
            format!("{select} FROM {l} l WHERE NOT EXISTS (SELECT 1 FROM {r} r WHERE {cond})")
        }
        // No row of the right may make the keys' equality true or null.
        JoinKind::NotIn => format!(
            "{select} FROM {l} l WHERE NOT EXISTS (SELECT 1 FROM {r} r WHERE ({cond}) IS NOT FALSE)"
        ),
    })
}

fn order_by(keys: &[SortKey], s: &[Field]) -> String {
    keys.iter()
        .map(|k| {
            format!(
                "{} {} NULLS {}",
                expr(&k.expr, s, &[]),
                if k.descending { "DESC" } else { "ASC" },
                if k.nulls_first { "FIRST" } else { "LAST" }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `schema` with its columns renamed `<prefix>0, <prefix>1, …`.
fn names(schema: &[Field], prefix: &str) -> Schema {
    schema
        .iter()
        .enumerate()
        .map(|(i, f)| Field::new(format!("{prefix}{i}"), f.ty, f.nullable))
        .collect()
}

/// A select list, or a constant when it is empty (Postgres allows an empty
/// one, but a subquery's `*` over it is clearer with none).
fn list_or_nothing(cols: &[String]) -> String {
    cols.join(", ")
}

fn cast_nulls(schema: &[Field]) -> String {
    schema
        .iter()
        .enumerate()
        .map(|(i, f)| format!("NULL::{} AS c{i}", f.ty))
        .collect::<Vec<_>>()
        .join(", ")
}
