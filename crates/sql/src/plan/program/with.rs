//! A statement whose `WITH` writes, as the programs that it runs as.

use std::collections::BTreeSet;
use std::sync::Arc;

use pscale_exec::expr::Expr as X;
use pscale_exec::ops::Ready;
use pscale_exec::plan::{InitValue, PhysicalPlan as P, Query};

use super::{Part, Program, Views, With};
use crate::error::{SqlError, SqlResult};
use crate::plan::every;

/// Splits `query`, some of whose init values are writes.
pub(super) fn split(query: &Arc<Ready>, views: &Views) -> SqlResult<Program> {
    let (mut init, mut writes) = (Vec::new(), Vec::new());
    for (i, v) in query.init.iter().enumerate() {
        init.push(match v {
            InitValue::Write(p, _) => {
                writes.push((i, &**p));
                InitValue::Work(p.schema().map_err(crate::plan::lower::from_exec)?)
            }
            v => v.clone(),
        });
    }
    let program = |root: &P, write: Option<usize>| {
        let (init, root) = (init.clone(), root.clone());
        Program::one(
            &Arc::new(Ready::lending(Query { init, root })),
            true,
            views.of(write),
        )
    };
    let main = program(&query.root, None)?;
    let read = read_by(query, &query.root);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for (init, root) in in_order(query, &writes, &read) {
        let Program::Write(write) = program(root, Some(init))? else {
            return Err(SqlError::internal("a write that is none"));
        };
        let InitValue::Write(_, name) = &query.init[init] else {
            return Err(SqlError::internal("a write that is none"));
        };
        let name = Arc::clone(name);
        // A reader's rows are given while it runs, when all is written: it would lock none that
        // these write, where Postgres locks them first.
        if matches!(main, Program::Read(_))
            && !read.contains(&init)
            && locks_late(query, &read, root, write.table.id)
        {
            return Err(SqlError::unsupported(
                "locking rows of a table that a data-modifying statement in WITH writes",
            ));
        }
        match read.contains(&init) || matches!(main, Program::Read(_)) {
            true => before.push(Part { init, name, write }),
            false => after.push(Part { init, name, write }),
        }
    }
    Ok(Program::With(Arc::new(With {
        before,
        main,
        after,
    })))
}

/// `writes` in the order to run them in: those that the statement reads as they are written, then the
/// others from the last to the first, each behind those that it reads itself (`es_auxmodifytables`).
fn in_order<'a>(
    query: &'a Query,
    writes: &[(usize, &'a P)],
    read: &BTreeSet<usize>,
) -> Vec<(usize, &'a P)> {
    let is_read = |(i, _): &&(usize, &P)| read.contains(i);
    let mut all: Vec<_> = writes.iter().filter(is_read).copied().collect();
    let mut placed: BTreeSet<usize> = all.iter().map(|(i, _)| *i).collect();
    for (i, root) in writes.iter().rev() {
        if placed.contains(i) {
            continue;
        }
        let mut needs = read_by(query, root);
        needs.insert(*i);
        for n in needs {
            if let Ok(at) = writes.binary_search_by_key(&n, |(i, _)| *i)
                && placed.insert(n)
            {
                all.push(writes[at]);
            }
        }
    }
    all
}

/// Whether `query`, which reads the init values `read`, locks rows of `table` only when `write` has run. What
/// this reads itself is computed before, if it reads all of it.
fn locks_late(query: &Query, read: &BTreeSet<usize>, write: &P, table: u64) -> bool {
    if locks(&query.root, table) {
        return true;
    }
    let before = read_by(query, write);
    let plans = |i: usize| query.init[i].plans();
    let stops = has(write, &|p| matches!(p, P::Limit { .. }));
    // Of the writes, those that are read run first.
    let others = read
        .iter()
        .filter(|i| !matches!(query.init[**i], InitValue::Write(..)));
    { others }.any(|i| {
        let readers = before.range(i + 1..);
        let whole = !stops
            && !readers
                .flat_map(|r| plans(*r))
                .any(|p| has(p, &|p| matches!(p, P::Limit { .. })));
        plans(*i).any(|p| locks(p, table)) && !(before.contains(i) && whole)
    })
}

fn locks(p: &P, table: u64) -> bool {
    has(
        p,
        &|p| matches!(p, P::LockRows { locks, .. } if locks.iter().any(|l| l.table.id == table)),
    )
}

fn has(p: &P, what: &impl Fn(&P) -> bool) -> bool {
    what(p) || p.children().into_iter().any(|c| has(c, what))
}

/// The init values that `root`, a part of `query`, reads, and those that they read.
fn read_by(query: &Query, root: &P) -> BTreeSet<usize> {
    let mut read = BTreeSet::new();
    let mut add = |e: &mut X| all(e, &mut read);
    every::each_expr(&mut root.clone(), &mut add);
    // Each reads only those before it.
    for (i, v) in query.init.iter().enumerate().rev() {
        if !read.contains(&i) {
            continue;
        }
        if let InitValue::Subplan(s) = v {
            read.extend(s.known.map(|k| k.set));
        }
        let mut add = |e: &mut X| all(e, &mut read);
        let mut v = v.clone();
        if let InitValue::Expr(e) = &mut v {
            add(e);
        }
        v.plans_mut().for_each(|p| every::each_expr(p, &mut add));
    }
    read
}

/// Adds the init values that `e` reads.
fn all(e: &X, out: &mut BTreeSet<usize>) {
    e.visit(&mut |e| {
        if let X::InitRef { index, .. } | X::Subplan { index, .. } = e {
            out.insert(*index);
        }
    });
}
