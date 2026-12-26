//! `FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR SHARE` and `FOR KEY SHARE`: `transformLockingClause`.

use std::sync::Arc;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{LockClauseStrength, LockWaitPolicy, LockingClause, Node};
use pscale_exec::plan::{IfHeld, Strength};

use super::{Binder, inner};
use crate::catalog::TableDef;
use crate::error::{SqlError, SqlResult, SqlState};
use crate::ir::{ColId, Expr, JoinKind, Mark, Rel};
use crate::plan::push;

/// What a `FROM` has, as its locks see it: a range-table entry.
#[derive(Debug)]
pub(crate) struct Entry {
    /// The name that `OF` finds it by.
    pub name: Option<String>,
    pub kind: Kind,
}

/// What an [`Entry`] is.
#[derive(Debug)]
pub(crate) enum Kind {
    Table(Arc<TableDef>, Vec<ColId>),
    /// The columns it gives, and what it has itself.
    Subquery(Vec<ColId>, Box<Level>),
    Join,
    Function,
    With,
    Sequence(String),
    /// A system table, whose rows are made as they are read, or a view of such.
    System,
}

/// A query level, as the locks of the queries around it see it.
#[derive(Debug, Default)]
pub(crate) struct Level {
    pub from: Vec<Entry>,
    /// What it has that no row of a table can be told from (`CheckSelectLocking`).
    pub refuses: Option<&'static str>,
    /// Whether it is locked by itself: it has a `LIMIT`, an order, locks of its own or the like, and is
    /// not one with the query around it (`is_simple_subquery`).
    pub apart: bool,
    /// Whether it, or a query that has it in `FROM`, locks rows.
    pub locked: bool,
}

impl Level {
    /// This, of the query of a view. Its locks are asked for when the view has become its query
    /// (`markQueryForLocking`), which finds nothing to lock in a set operation, and refuses what has no
    /// rows of a table only where there is something to lock.
    pub(super) fn of_view(mut self) -> Self {
        for e in &mut self.from {
            if let Kind::Subquery(_, level) = &mut e.kind {
                **level = std::mem::take(&mut **level).of_view();
            }
        }
        let locks = |e: &Entry| !matches!(e.kind, Kind::Join | Kind::Function | Kind::With);
        if !self.from.iter().any(locks) && self.refuses.take().is_some() {
            // It is a query of its own all the same, for an outer join around it.
            self.apart = true;
        }
        self
    }
}

/// An item of `FROM` whose rows are locked (`RowMarkClause`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Locked {
    /// Its number among the items and joins, a join after its sides.
    pub at: usize,
    pub strength: Strength,
    pub held: IfHeld,
}

/// The locks of one query level: those of a subquery are found by its columns.
struct Of {
    subquery: Option<Vec<ColId>>,
    /// The strongest that the query around it asks for.
    strength: Strength,
    marks: Vec<Mark>,
}

/// `LCS_asString`.
pub(super) fn lock_name(strength: i32) -> &'static str {
    use LockClauseStrength as S;
    match S::try_from(strength) {
        Ok(S::LcsForkeyshare) => "FOR KEY SHARE",
        Ok(S::LcsForshare) => "FOR SHARE",
        Ok(S::LcsFornokeyupdate) => "FOR NO KEY UPDATE",
        _ => "FOR UPDATE",
    }
}

fn how(l: &LockingClause) -> (Strength, IfHeld) {
    use LockClauseStrength as S;
    let strength = match S::try_from(l.strength) {
        Ok(S::LcsForkeyshare) => Strength::KeyShare,
        Ok(S::LcsForshare) => Strength::Share,
        Ok(S::LcsFornokeyupdate) => Strength::NoKeyUpdate,
        _ => Strength::Update,
    };
    let held = match LockWaitPolicy::try_from(l.wait_policy) {
        Ok(LockWaitPolicy::LockWaitSkip) => IfHeld::Skip,
        Ok(LockWaitPolicy::LockWaitError) => IfHeld::Fail,
        _ => IfHeld::Wait,
    };
    (strength, held)
}

fn refused(message: String) -> SqlError {
    SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, message)
}

/// What asks for `strength`.
pub(crate) fn words(strength: Strength) -> &'static str {
    match strength {
        Strength::KeyShare => "FOR KEY SHARE",
        Strength::Share => "FOR SHARE",
        Strength::NoKeyUpdate => "FOR NO KEY UPDATE",
        Strength::Update => "FOR UPDATE",
    }
}

/// `make_outerjoininfo`'s refusal.
pub(crate) fn nullable(strength: Strength) -> SqlError {
    let what = words(strength);
    refused(format!(
        "{what} cannot be applied to the nullable side of an outer join"
    ))
}

/// Notes the locks that `l` asks for of what `level` reads: all of it, if `named` names nothing.
fn note(
    l: &LockingClause,
    named: &[Node],
    level: &Level,
    (all, at): (&mut Vec<Of>, usize),
    sql: &str,
) -> SqlResult<()> {
    let what = lock_name(l.strength);
    if let Some(with) = level.refuses {
        return Err(refused(format!("{what} is not allowed with {with}")));
    }
    if named.is_empty() {
        for e in &level.from {
            note_one(l, e, (all, at), sql)?;
        }
        return Ok(());
    }
    for n in named {
        let Some(N::RangeVar(r)) = inner(n) else {
            continue;
        };
        if !r.catalogname.is_empty() || !r.schemaname.is_empty() {
            let message = format!("{what} must specify unqualified relation names");
            return Err(SqlError::at(
                SqlState::SYNTAX_ERROR,
                message,
                sql,
                r.location,
            ));
        }
        let is_named = |e: &&Entry| e.name.as_deref() == Some(r.relname.as_str());
        let Some(e) = level.from.iter().find(is_named) else {
            let name = &r.relname;
            let message = format!("relation \"{name}\" in {what} clause not found in FROM clause");
            return Err(SqlError::at(
                SqlState::UNDEFINED_TABLE,
                message,
                sql,
                r.location,
            ));
        };
        let to = match e.kind {
            Kind::Table(..) | Kind::Subquery(..) | Kind::Sequence(_) | Kind::System => None,
            Kind::Join => Some("a join"),
            Kind::Function => Some("a function"),
            Kind::With => Some("a WITH query"),
        };
        if let Some(to) = to {
            let message = format!("{what} cannot be applied to {to}");
            let code = SqlState::FEATURE_NOT_SUPPORTED;
            return Err(SqlError::at(code, message, sql, r.location));
        }
        note_one(l, e, (all, at), sql)?;
    }
    Ok(())
}

/// The same of one entry: only tables and what subqueries read of them have rows to lock.
fn note_one(
    l: &LockingClause,
    e: &Entry,
    (all, at): (&mut Vec<Of>, usize),
    sql: &str,
) -> SqlResult<()> {
    match &e.kind {
        Kind::Table(table, _) if table.is_materialized() => Err(SqlError::new(
            SqlState::WRONG_OBJECT_TYPE,
            format!("cannot lock rows in materialized view \"{}\"", table.name),
        )),
        Kind::Table(table, cols) => {
            let (strength, held) = how(l);
            let mark = Mark {
                table: Arc::clone(table),
                cols: cols.clone(),
                strength,
                held,
            };
            add(&mut all[at].marks, mark);
            Ok(())
        }
        Kind::Subquery(cols, level) => {
            let mut to = at;
            if level.apart {
                let is_it = |o: &Of| o.subquery.as_ref() == Some(cols);
                to = all.iter().position(is_it).unwrap_or(all.len());
                if to == all.len() {
                    if cols.is_empty() {
                        let what = "a lock of a subquery without columns";
                        return Err(SqlError::unsupported(what));
                    }
                    all.push(Of {
                        subquery: Some(cols.clone()),
                        strength: Strength::KeyShare,
                        marks: Vec::new(),
                    });
                }
                all[to].strength = all[to].strength.max(how(l).0);
            }
            note(l, &[], level, (all, to), sql)
        }
        Kind::Sequence(name) => Err(SqlError::new(
            SqlState::WRONG_OBJECT_TYPE,
            format!("cannot lock rows in sequence \"{name}\""),
        )),
        Kind::System => Err(SqlError::unsupported("locking rows of a system table")),
        Kind::Join | Kind::Function | Kind::With => Ok(()),
    }
}

/// `applyLockingClause`: of two locks of a table the stronger one, and the one that waits less.
fn add(marks: &mut Vec<Mark>, mark: Mark) {
    match marks.iter_mut().find(|m| m.cols == mark.cols) {
        Some(m) => {
            m.strength = m.strength.max(mark.strength);
            m.held = m.held.max(mark.held);
        }
        None => marks.push(mark),
    }
}

fn gives(rel: &Rel, ids: &[ColId]) -> bool {
    rel.output().iter().map(|(id, _)| id).eq(ids)
}

/// Whether what gives the columns `ids` is on the side of an outer join in `rel` that may have no row;
/// `None` if it is not in it.
fn is_nullable(rel: &Rel, ids: &[ColId]) -> Option<bool> {
    if gives(rel, ids) {
        return Some(false);
    }
    if let Rel::Join {
        kind, left, right, ..
    } = rel
    {
        let sides = [
            (left, matches!(kind, JoinKind::Right | JoinKind::Full)),
            (right, matches!(kind, JoinKind::Left | JoinKind::Full)),
        ];
        let mut each = sides.into_iter();
        return each.find_map(|(r, nullable)| Some(is_nullable(r, ids)? || nullable));
    }
    let mut inputs = rel.inputs();
    inputs.find_map(|r| is_nullable(r, ids))
}

/// What gives the columns `ids` in `rel`.
fn find<'a>(rel: &'a mut Rel, ids: &[ColId]) -> Option<&'a mut Rel> {
    if gives(rel, ids) {
        return Some(rel);
    }
    rel.inputs_mut().find_map(|r| find(r, ids))
}

/// Locks `marks` in the subquery `rel`: below its `LIMIT` and above its order.
fn lock_within(rel: &mut Rel, marks: Vec<Mark>) {
    match rel {
        Rel::Limit { input, .. } | Rel::With { input, .. } => lock_within(input, marks),
        Rel::Project { input, .. }
            if matches!(
                **input,
                Rel::Limit { .. } | Rel::LockRows { .. } | Rel::Sort { .. }
            ) =>
        {
            lock_within(input, marks);
        }
        Rel::LockRows { marks: own, .. } => marks.into_iter().for_each(|m| add(own, m)),
        rel => {
            let input = std::mem::replace(rel, super::one_row());
            *rel = lock(input, marks);
        }
    }
}

/// `rel` with `marks` locked.
pub(super) fn lock(rel: Rel, marks: Vec<Mark>) -> Rel {
    match marks.is_empty() {
        true => rel,
        false => Rel::LockRows {
            input: Box::new(rel),
            marks,
            leaves: Vec::new(),
            again: None,
        },
    }
}

impl Binder<'_> {
    /// Adds what `FROM` has next, for [`Binder::locking_clause`].
    pub(super) fn entry(&mut self, name: Option<&str>, kind: Kind) {
        let name = name.map(str::to_owned);
        self.scope().level.from.push(Entry { name, kind });
    }

    /// The items of this level that `list` locks, for who writes it back.
    pub(super) fn locked(&mut self, list: &[Node]) -> Vec<Locked> {
        let from = &self.scope().level.from;
        let mut out: Vec<Locked> = Vec::new();
        for n in list {
            let Some(N::LockingClause(l)) = inner(n) else {
                continue;
            };
            let named = l.locked_rels.iter().filter_map(|n| match inner(n) {
                Some(N::RangeVar(r)) => {
                    let is_it = |e: &Entry| e.name.as_ref() == Some(&r.relname);
                    from.iter().position(is_it)
                }
                _ => None,
            });
            let all: Vec<usize> = match l.locked_rels.is_empty() {
                true => (0..from.len()).collect(),
                false => named.collect(),
            };
            let (strength, held) = how(l);
            for at in all {
                match out.iter_mut().find(|o| o.at == at) {
                    Some(o) => {
                        o.strength = o.strength.max(strength);
                        o.held = o.held.max(held);
                    }
                    None if matches!(from[at].kind, Kind::Table(..) | Kind::Subquery(..)) => {
                        out.push(Locked { at, strength, held });
                    }
                    None => {}
                }
            }
        }
        out
    }

    /// The locks that `list` asks for of this level's tables. Those of a subquery in `from` that is
    /// locked by itself are put in it. `pred` is the `WHERE`.
    pub(super) fn locking_clause(
        &mut self,
        list: &[Node],
        from: Option<&mut Rel>,
        pred: Option<&Expr>,
    ) -> SqlResult<Vec<Mark>> {
        let mut all = vec![Of {
            subquery: None,
            strength: Strength::KeyShare,
            marks: Vec::new(),
        }];
        for n in list {
            if let Some(N::LockingClause(l)) = inner(n) {
                let sql = self.sql;
                note(l, &l.locked_rels, &self.scope().level, (&mut all, 0), sql)?;
            }
        }
        let Some(from) = from else {
            return Ok(Vec::new());
        };
        // As the planner finds it (`make_outerjoininfo`), once it has made joins inner that the `WHERE`
        // lets it.
        let mut reduced = None;
        for of in &all {
            // The tables of a level are looked at where the plan is taken apart.
            let Some(ids) = &of.subquery else {
                continue;
            };
            if is_nullable(from, ids) != Some(true) {
                continue;
            }
            let from = reduced.get_or_insert_with(|| {
                let input = Box::new(from.clone());
                push(match pred.cloned() {
                    Some(pred) => Rel::Filter { input, pred },
                    None => *input,
                })
            });
            if is_nullable(from, ids) == Some(true) {
                return Err(nullable(of.strength));
            }
        }
        let mut own = Vec::new();
        for of in all {
            match of.subquery {
                None => own = of.marks,
                Some(ids) => {
                    let of_it = find(from, &ids);
                    let of_it = of_it.ok_or_else(|| SqlError::internal("a subquery is gone"))?;
                    lock_within(of_it, of.marks);
                }
            }
        }
        Ok(own)
    }
}
