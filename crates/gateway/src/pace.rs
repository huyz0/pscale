//! Which queries hand the thread over while they run.
//!
//! A query that may take long moves the other sessions' tasks off its thread first, which wakes
//! another thread and costs more than a small query does. The plan says only which ones may; how
//! long the last run took says whether this one is likely to, so that is kept with the plan.

use std::sync::Arc;

use pscale_exec::batch::Batch;
use pscale_exec::ops::{Ready, Run};
use pscale_exec::plan::{InitValue, JoinKind, KeyPart, PhysicalPlan, Query};
use pscale_sql::plan::program::{COPIED_ROWS, MET_ROWS, WRITTEN_ROWS};
use pscale_store::blocking;

use crate::error::Result;
use crate::service::Shared;

/// Microseconds of a run that other sessions can wait for: several times what handing them over
/// costs.
const QUICK: i64 = 200;

/// Rows or keys that take no time to go through.
const FEW: usize = 64;

/// One run of a query, step by step.
pub(crate) struct Pace(Option<(Long, Arc<Shared>)>);

/// A run of a query that may take long.
struct Long {
    query: Arc<Ready>,
    /// Microseconds its steps have taken.
    spent: i64,
}

impl Long {
    /// Whether its next step is likely to be over before others miss the thread.
    fn is_short(&self) -> bool {
        self.query.is_quick() && self.spent <= QUICK
    }

    /// Notes a step of `took` microseconds, with `more` to come or none.
    fn stepped(&mut self, took: i64, more: bool) {
        self.spent += took;
        if self.spent > QUICK {
            self.query.set_quick(false);
        } else if !more {
            self.query.set_quick(true);
        }
    }
}

/// Whether `p` reads a few rows only, each by its key, whatever it does with them.
fn is_few(p: &PhysicalPlan) -> bool {
    match p {
        PhysicalPlan::Values { rows, .. } => rows.len() <= FEW,
        PhysicalPlan::PkGet { .. } => true,
        PhysicalPlan::Filter { input, .. }
        | PhysicalPlan::Project { input, .. }
        | PhysicalPlan::Window { input, .. }
        | PhysicalPlan::Sort { input, .. }
        | PhysicalPlan::LockRows { input, .. }
        | PhysicalPlan::HashAggregate { input, .. }
        | PhysicalPlan::First { input, .. }
        | PhysicalPlan::Limit { input, .. } => is_few(input),
        PhysicalPlan::Append { inputs, .. } => inputs.iter().all(is_few),
        PhysicalPlan::HashJoin {
            left, right, kind, ..
        } => match (is_few(left), is_few(right)) {
            (true, true) => true,
            (true, false) => is_looked_up(right),
            (false, true) => matches!(kind, JoinKind::Inner | JoinKind::Semi) && is_looked_up(left),
            (false, false) => false,
        },
        _ => false,
    }
}

/// Whether a join to a few rows reads one row of `p` for each of them.
fn is_looked_up(p: &PhysicalPlan) -> bool {
    match p {
        PhysicalPlan::Keyed { one, .. } => *one,
        PhysicalPlan::Filter { input, .. }
        | PhysicalPlan::Project { input, .. }
        | PhysicalPlan::Matching { input, .. } => is_looked_up(input),
        _ => false,
    }
}

/// Whether `p` reads a whole table or keeps rows.
fn may_take_long(p: &PhysicalPlan) -> bool {
    if is_few(p) {
        return false;
    }
    match p {
        PhysicalPlan::SeqScan { table, .. }
            if [COPIED_ROWS, MET_ROWS, WRITTEN_ROWS]
                .map(u64::from)
                .contains(&table.id) =>
        {
            false
        }
        // What it reads is an init value, looked at by itself.
        PhysicalPlan::Common { .. }
        | PhysicalPlan::Values { .. }
        | PhysicalPlan::PkGet { .. }
        | PhysicalPlan::IndexScan { .. } => false,
        // A list long enough takes a while.
        PhysicalPlan::IndexProbe { key, .. } => key.iter().any(|k| match k {
            KeyPart::One(_) => false,
            KeyPart::List(l) => l.len() > FEW,
            KeyPart::Array(_) => true,
        }),
        PhysicalPlan::Filter { input, .. }
        | PhysicalPlan::Project { input, .. }
        | PhysicalPlan::First { input, .. }
        | PhysicalPlan::LockRows { input, .. }
        | PhysicalPlan::Limit { input, .. } => may_take_long(input),
        PhysicalPlan::Append { inputs, .. } => inputs.iter().any(may_take_long),
        _ => true,
    }
}

impl Pace {
    pub(crate) fn new(query: &Arc<Ready>, node: &Arc<Shared>) -> Self {
        let q: &Query = query;
        let init = q.init.iter().any(|v| match v {
            // How many steps it takes is not known.
            InitValue::Recursion(_) => true,
            // It is run for each row that asks.
            InitValue::Subplan(s) => !is_few(&q.root) || may_take_long(&s.plan),
            v => v.plans().any(may_take_long),
        });
        let long = init || may_take_long(&q.root);
        Pace(long.then(|| {
            let query = Arc::clone(query);
            (Long { query, spent: 0 }, Arc::clone(node))
        }))
    }

    /// The next batch of `run`; false at its end.
    pub(crate) fn step(&mut self, run: &mut Run, batch: &mut Batch) -> Result<bool> {
        let Some((long, node)) = &mut self.0 else {
            return Ok(run.next(batch)?);
        };
        let start = node.now();
        let more = if long.is_short() {
            run.next(batch)?
        } else {
            blocking(|| run.next(batch))?
        };
        long.stepped(node.now() - start, more);
        Ok(more)
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::expr::Expr;
    use pscale_exec::plan::{IndexRef, TableRef};
    use pscale_exec::types::Datum;

    use super::*;

    #[test]
    fn a_run_is_short_if_all_of_the_last_one_was() {
        let query = Arc::new(Ready::new(Query {
            root: PhysicalPlan::Values {
                rows: Vec::new(),
                schema: Default::default(),
            },
            init: Vec::new(),
        }));
        let run = |steps: &[(i64, bool)]| {
            let query = Arc::clone(&query);
            let mut long = Long { query, spent: 0 };
            let step = |&(took, more)| {
                let short = long.is_short();
                long.stepped(took, more);
                short
            };
            steps.iter().map(step).collect::<Vec<_>>()
        };
        let small = [(150, true), (50, false)];
        assert_eq!(run(&small), [false, false], "nothing is known of it");
        assert_eq!(run(&small), [true, true]);
        assert_eq!(run(&[(10, true)]), [true], "left before its end");
        let grown = [(150, true), (51, true), (1, false)];
        assert_eq!(run(&grown), [true, true, false]);
        assert_eq!(run(&small), [false, false], "the last one was long");
        assert_eq!(run(&[(201, true), (1, false)]), [true, false]);
        assert_eq!(run(&[(1, false)]), [false]);
        assert_eq!(run(&[(1, false)]), [true]);
    }

    fn table() -> TableRef {
        TableRef {
            alias: None,
            id: 1,
            name: String::new(),
            columns: Vec::new(),
            primary_key: Vec::new(),
            short: None,
            scan: 0,
            heap: 0,
        }
    }

    fn index(columns: Vec<usize>, unique: bool) -> IndexRef {
        IndexRef {
            id: 0,
            name: String::new(),
            columns,
            unique,
        }
    }

    fn int4(v: i32) -> Expr {
        Expr::lit(Datum::Int4(v))
    }

    #[test]
    fn many_keys_may_take_long_and_a_few_do_not() {
        let probe = |part: KeyPart| PhysicalPlan::IndexProbe {
            table: table(),
            index: index(vec![0, 1], true),
            key: vec![KeyPart::One(int4(1)), part],
            backward: false,
            ordered: false,
            projection: Vec::new(),
            filter: None,
        };
        let list = |n| probe(KeyPart::List((0..n).map(int4).collect()));
        assert!(!may_take_long(&list(64)));
        assert!(may_take_long(&list(65)));
        // How many an array holds is known when it runs.
        assert!(may_take_long(&probe(KeyPart::Array(int4(0)))));
    }

    #[test]
    fn a_join_of_rows_found_by_unique_keys_does_not_take_long() {
        let one = || PhysicalPlan::PkGet {
            table: table(),
            key: Vec::new(),
            projection: Vec::new(),
            filter: None,
        };
        let all = || PhysicalPlan::SeqScan {
            table: table(),
            projection: Vec::new(),
            filter: None,
        };
        let keyed = |one| PhysicalPlan::Project {
            input: Box::new(PhysicalPlan::Keyed {
                input: Box::new(all()),
                index: index(vec![0], true),
                pins: 0,
                one,
                only: false,
            }),
            exprs: Vec::new(),
        };
        let join = |left, right, kind| PhysicalPlan::HashJoin {
            left: Box::new(left),
            right: Box::new(right),
            kind,
            keys: vec![(Expr::col(0), Expr::col(0))],
            residual: None,
        };
        let sorted = |p| PhysicalPlan::Sort {
            input: Box::new(p),
            keys: Vec::new(),
        };
        let by_key = || keyed(true);
        let short = |p: PhysicalPlan| !may_take_long(&sorted(p));
        assert!(short(one()));
        assert!(!short(all()));
        assert!(short(join(one(), one(), JoinKind::Anti)));
        assert!(short(join(one(), by_key(), JoinKind::Left)));
        assert!(short(join(by_key(), one(), JoinKind::Inner)));
        let two = join(one(), by_key(), JoinKind::Left);
        assert!(short(join(by_key(), two, JoinKind::Semi)));
        // The left side is read whole, or more than a row of it for each key.
        assert!(!short(join(by_key(), one(), JoinKind::Left)));
        assert!(!short(join(one(), keyed(false), JoinKind::Inner)));
        assert!(!short(join(one(), all(), JoinKind::Inner)));
        assert!(!short(join(by_key(), by_key(), JoinKind::Inner)));
    }
}
