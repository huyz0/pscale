//! Plans run on the executor and, rendered as one query each
//! (`testgen::plan_sql`), on Postgres: answered alike, as the result
//! types and the rows in text format (in order when the plan fixes it,
//! else sorted) or `ERROR <sqlstate>`.

use std::collections::BTreeMap;

use pscale_exec::error::Result;
use pscale_exec::expr::Expr;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build, collect};
use pscale_exec::plan::PhysicalPlan;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops;
use pscale_exec::testgen::plan_sql;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field};

use super::pg;

/// FNV-1a of the SQL `plan` renders to: a fixture keeps it beside each
/// answer, so a change in rendering asks for a re-record.
pub fn digest(plan: &PhysicalPlan) -> String {
    let sql = plan_sql::plan(plan).expect("plan renders");
    let h = sql.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{h:016x}")
}

/// `types<TAB>rows joined by U+001E`, or `types<TAB>ERROR <code>`.
pub fn answer(types: &str, mut rows: Vec<String>, ordered: bool) -> String {
    if let Some(e) = rows.iter().find(|r| r.starts_with("ERROR ")) {
        return format!("{types}\t{e}");
    }
    if !ordered {
        rows.sort();
    }
    format!("{types}\t{}", rows.join("\u{1e}"))
}

/// `plan` with every expression lowered and folded as Postgres's planner
/// does (`lower_in_lists` then `fold`): a constant's error is the
/// statement's, before any row, as in `eval_const_expressions`; below a
/// filter folded to false or null nothing is folded, as Postgres plans
/// nothing there. This models Postgres, which the plans are compared
/// with, not pscale's planner.
pub fn prepare(plan: &PhysicalPlan) -> Result<PhysicalPlan> {
    let e = |x: &Expr, over: &[Field]| x.lower_in_lists().fold(over);
    let opt = |x: &Option<Expr>, over: &[Field]| x.as_ref().map(|x| e(x, over)).transpose();
    let both = |l: &PhysicalPlan, r: &PhysicalPlan| -> Result<Vec<Field>> {
        Ok([l.schema()?, r.schema()?].concat())
    };
    let b = |p: &PhysicalPlan| prepare(p).map(Box::new);
    Ok(match plan {
        PhysicalPlan::Values { schema, rows } => PhysicalPlan::Values {
            schema: schema.clone(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|x| e(x, &[])).collect())
                .collect::<Result<_>>()?,
        },
        PhysicalPlan::SeqScan {
            table,
            projection,
            filter,
        } => PhysicalPlan::SeqScan {
            table: table.clone(),
            projection: projection.clone(),
            filter: opt(filter, &table.columns)?,
        },
        PhysicalPlan::Filter { input, predicate } => {
            let predicate = e(predicate, &input.schema()?)?;
            // A conjunct folded to false or null empties the filter, and
            // Postgres then plans nothing below it
            // (`relation_excluded_by_constraints`): its constants are
            // never folded, so never raise.
            let never = |c: &Expr| matches!(c, Expr::Literal { value, .. } if matches!(value, Datum::Null | Datum::Bool(false)));
            let empty = match &predicate {
                Expr::And(args) => args.iter().any(never),
                c => never(c),
            };
            PhysicalPlan::Filter {
                input: if empty { input.clone() } else { b(input)? },
                predicate,
            }
        }
        PhysicalPlan::Project { input, exprs } => {
            let over = input.schema()?;
            PhysicalPlan::Project {
                exprs: exprs
                    .iter()
                    .map(|(x, n)| Ok((e(x, &over)?, n.clone())))
                    .collect::<Result<_>>()?,
                input: b(input)?,
            }
        }
        PhysicalPlan::HashAggregate {
            input,
            group_by,
            aggs,
        } => {
            let over = input.schema()?;
            let mut folded = Vec::new();
            for (a, n) in aggs {
                let mut a = a.clone();
                a.arg = opt(&a.arg, &over)?;
                a.filter = opt(&a.filter, &over)?;
                folded.push((a, n.clone()));
            }
            PhysicalPlan::HashAggregate {
                group_by: group_by
                    .iter()
                    .map(|(x, n)| Ok((e(x, &over)?, n.clone())))
                    .collect::<Result<_>>()?,
                aggs: folded,
                input: b(input)?,
            }
        }
        PhysicalPlan::Sort { input, keys } => {
            let over = input.schema()?;
            let mut folded = keys.clone();
            for k in &mut folded {
                k.expr = e(&k.expr, &over)?;
            }
            PhysicalPlan::Sort {
                keys: folded,
                input: b(input)?,
            }
        }
        PhysicalPlan::First { input, on } => PhysicalPlan::First {
            on: on.clone(),
            input: b(input)?,
        },
        PhysicalPlan::Limit {
            input,
            limit,
            offset,
        } => PhysicalPlan::Limit {
            limit: opt(limit, &[])?,
            offset: opt(offset, &[])?,
            input: b(input)?,
        },
        PhysicalPlan::HashJoin {
            left,
            right,
            kind,
            keys,
            residual,
        } => {
            let (ls, rs) = (left.schema()?, right.schema()?);
            PhysicalPlan::HashJoin {
                keys: keys
                    .iter()
                    .map(|(l, r)| Ok((e(l, &ls)?, e(r, &rs)?)))
                    .collect::<Result<_>>()?,
                residual: opt(residual, &both(left, right)?)?,
                kind: *kind,
                left: b(left)?,
                right: b(right)?,
            }
        }
        PhysicalPlan::NestedLoopJoin {
            left,
            right,
            kind,
            predicate,
        } => PhysicalPlan::NestedLoopJoin {
            predicate: opt(predicate, &both(left, right)?)?,
            kind: *kind,
            left: b(left)?,
            right: b(right)?,
        },
        other => other.clone(),
    })
}

/// The executor's answer, and its error message if it failed.
pub fn ours(plan: &PhysicalPlan, ordered: bool, src: &MemSource) -> (String, String) {
    let types = match plan.schema() {
        Ok(s) => s
            .iter()
            .map(|f| f.ty.to_string())
            .collect::<Vec<_>>()
            .join(","),
        Err(e) => return (format!("plan error {}", e.message), e.message),
    };
    let budget = MemoryBudget::new(1 << 30);
    let cx = Context {
        env: Env::default(),
        source: src,
        interrupt: None,
    };
    let run = prepare(plan).and_then(|p| {
        let mut op = build(&p, &budget)?;
        collect(op.as_mut(), &cx)
    });
    match run {
        Err(e) => (format!("{types}\tERROR {}", e.state.code()), e.message),
        Ok(rows) => {
            let lines = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|d| {
                            let mut s = String::new();
                            if d.is_null() {
                                s.push_str("\\N");
                            } else {
                                ops::to_text(d, Default::default(), &mut s);
                            }
                            s
                        })
                        .collect::<Vec<_>>()
                        .join("|")
                })
                .collect();
            (answer(&types, lines, ordered), String::new())
        }
    }
}

/// Postgres's answers to `plans` (`(name, plan, ordered)`), after `setup`
/// (the tables), by name.
pub fn theirs(
    conn: &str,
    setup: &str,
    plans: &[(String, &PhysicalPlan, bool)],
) -> BTreeMap<String, String> {
    let mut script = String::from(pg::RUNNER);
    script.push_str("SET extra_float_digits = 1;\n");
    // Groups by hash, as the executor does: a sorted group shows any of
    // its equal keys (`-0` or `0`), a hashed one its first.
    script.push_str("SET enable_sort = off;\n");
    script.push_str(setup);
    for (name, plan, _) in plans {
        let body = plan_sql::plan(plan).expect("plan renders");
        let n = plan.schema().expect("plan types").len();
        let cols: Vec<String> = (0..n)
            .map(|i| format!("coalesce((c{i})::text, '\\N')"))
            .collect();
        let wrapped = format!("SELECT concat_ws('|', {}) FROM ({body}) z", cols.join(", "));
        script.push_str(&format!(
            "SELECT '#{name}';\nCREATE TEMP VIEW v AS {body};\n\
             SELECT string_agg(format_type(atttypid, atttypmod), ',' ORDER BY attnum) FROM pg_attribute WHERE attrelid = 'v'::regclass AND attnum > 0;\n\
             DROP VIEW v;\nSELECT * FROM pg_temp.run({});\n",
            pg::quote(&wrapped),
        ));
    }
    let out = pg::run(conn, &script);
    let mut blocks: Vec<(String, Vec<String>)> = Vec::new();
    for line in out.lines() {
        if let Some(name) = line.strip_prefix('#') {
            blocks.push((name.to_string(), Vec::new()));
        } else if let Some((_, b)) = blocks.last_mut() {
            b.push(line.to_string());
        }
    }
    let ordered: BTreeMap<&str, bool> = plans.iter().map(|(n, _, o)| (n.as_str(), *o)).collect();
    blocks
        .into_iter()
        .map(|(name, mut lines)| {
            let types = lines.remove(0);
            let a = answer(&types, lines, ordered[name.as_str()]);
            (name, a)
        })
        .collect()
}
