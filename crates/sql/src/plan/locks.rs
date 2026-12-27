//! `FOR UPDATE` and the like: what a row that is locked is joined from, and how one that changed
//! before it was locked is looked at again.

use std::collections::BTreeSet;

use pscale_exec::plan::{self, LookAgain, PhysicalPlan as P, RowLock};

use super::build::{Builder, Built, table_ref};
use super::inits::Init;
use super::joined;
use super::lateral::{self, AskedAgain, yes};
use super::prune;
use super::push;
use super::semi;
use super::subquery::{Inits, hoist_rel, hoist_with};
use crate::bind::locks::nullable as refuse_nullable;
use crate::bind::one_row;
use crate::error::{SqlError, SqlResult};
use crate::ir::{ColId, Common, Expr, JoinKind, Leaf, Mark, Rel};
use crate::types::{self, SqlType};

/// Whether `rel` has the scan of one of `marks`.
fn has(rel: &Rel, marks: &[Mark]) -> bool {
    let mut found = false;
    rel.walk(&mut |r| {
        found |= matches!(r, Rel::Scan { cols, .. } if marks.iter().any(|m| m.cols == *cols));
    });
    found
}

/// The columns of `rel` that go on above it, each as itself.
fn as_they_are(cols: &[(ColId, SqlType)]) -> Vec<(ColId, Expr)> {
    let one = |&(id, ty): &(ColId, SqlType)| (id, Expr::Col { id, ty });
    cols.iter().map(one).collect()
}

/// Whether `rel` has a `LockRows`.
fn locks(rel: &Rel) -> bool {
    let mut found = false;
    rel.walk(&mut |r| found |= matches!(r, Rel::LockRows { .. }));
    found
}

/// Makes what locks rows in `rel`, which is not hoisted yet, and reads nothing of the query around it an
/// init of rows, all of `rel` if that can be: a row of that query which is looked at again is then
/// compared with the same rows, not with those that can be locked by then.
pub(super) fn once(rel: &mut Rel, init: &mut Inits) {
    if !locks(rel) {
        return;
    }
    while matches!(rel, Rel::With { .. }) {
        hoist_with(rel, init);
    }
    let mut free = Vec::new();
    rel.free_columns(&mut free);
    if !free.is_empty() {
        for r in rel.inputs_mut() {
            let was = r.output();
            once(r, init);
            if r.output() != was {
                name_as(r, &was);
            }
        }
        return;
    }
    let mut rows = std::mem::replace(rel, one_row());
    let out = rows.output();
    hoist_rel(&mut rows, init);
    let id = init.rows(rows);
    *rel = common(id, &out, init);
}

/// Gives the columns of `rel` the numbers that what reads it knows them by.
fn name_as(rel: &mut Rel, was: &[(ColId, SqlType)]) {
    let now = rel.output();
    let as_was = was.iter().zip(now);
    let exprs = as_was.map(|(&(id, ty), (from, _))| (id, Expr::Col { id: from, ty }));
    *rel = Rel::Project {
        exprs: exprs.collect(),
        input: Box::new(std::mem::replace(rel, one_row())),
    };
}

/// What reads the rows, whose columns are `of`, that the init `id` keeps.
fn common(id: u32, of: &[(ColId, SqlType)], init: &mut Inits) -> Rel {
    Rel::Common(Common {
        id,
        cols: of.iter().map(|(_, ty)| (init.new_col(), *ty)).collect(),
        from: of.iter().map(|(id, _)| *id).collect(),
        rows: 0.0,
        most: 0.0,
    })
}

/// In `rel`, whose rows are locked and which is hoisted: what a semi join looks in is asked again for a row
/// that changed, while the join goes on. A subquery that runs for each row cannot give its rows to both, so
/// they are kept.
pub(super) fn share(rel: &mut Rel, init: &mut Inits) {
    if let Rel::Join {
        kind: JoinKind::Semi | JoinKind::Anti,
        right,
        ..
    } = rel
    {
        let mut has_own = false;
        right.walk(&mut |r| has_own |= matches!(r, Rel::Lateral { .. }));
        if has_own {
            let rows = std::mem::replace(&mut **right, one_row());
            let out = rows.output();
            let id = init.push(Init::Rows(rows)) as u32;
            **right = common(id, &out, init);
            name_as(right, &out);
        }
    }
    rel.inputs_mut().for_each(|r| share(r, init));
}

/// [`take_apart_all`] for `source`, what a statement reads its rows from, and every init, with the outer
/// joins made inner that can be.
pub(super) fn take_apart_every(source: &mut Rel, inits: &mut Inits) -> SqlResult<()> {
    reduce(source);
    take_apart_all(source, inits)?;
    for i in 0..inits.all.len() {
        let mut init = std::mem::replace(&mut inits.all[i], Init::Work(Vec::new()));
        for rel in init.rels_mut() {
            reduce(rel);
            take_apart_all(rel, inits)?;
        }
        inits.all[i] = init;
    }
    Ok(())
}

fn reduce(rel: &mut Rel) {
    if locks(rel) {
        *rel = push(std::mem::replace(rel, one_row()));
    }
}

/// Tells of every `LockRows` in `rel` what its rows are joined from.
pub(super) fn take_apart_all(rel: &mut Rel, inits: &mut Inits) -> SqlResult<()> {
    for r in rel.inputs_mut() {
        take_apart_all(r, inits)?;
    }
    let Rel::LockRows {
        input,
        marks,
        leaves,
        again,
    } = rel
    else {
        return Ok(());
    };
    let out = input.output();
    let mut read: BTreeSet<ColId> = out.iter().map(|(id, _)| *id).collect();
    read.extend(marks.iter().flat_map(Mark::key));
    prune::subquery(input, &mut read);
    let mut apart = Apart {
        marks,
        read,
        inits,
        leaves: Vec::new(),
        cols: Vec::new(),
    };
    let of_one = apart.of(input, false)?;
    *leaves = apart.leaves;
    *again = Some(Box::new(of_one));
    // The columns that only the locks read end here.
    if input.output().len() > out.len() {
        let locked = std::mem::replace(rel, one_row());
        *rel = Rel::Project {
            input: Box::new(locked),
            exprs: as_they_are(&out),
        };
    }
    Ok(())
}

/// How a row is joined to what is computed for it; `outer` keeps one with nothing.
fn joined_as(outer: bool) -> JoinKind {
    match outer {
        true => JoinKind::Left,
        false => JoinKind::Inner,
    }
}

struct Apart<'a> {
    marks: &'a [Mark],
    /// The columns that something reads.
    read: BTreeSet<ColId>,
    inits: &'a mut Inits,
    leaves: Vec<Leaf>,
    /// The columns of `leaves`.
    cols: Vec<(ColId, SqlType)>,
}

impl Apart<'_> {
    fn new_col(&mut self) -> ColId {
        self.inits.new_col()
    }

    /// Notes that a row has `cols` of one table or the like, and gives what stands for it. `found` is
    /// one that is never null.
    fn leaf(&mut self, cols: Vec<(ColId, SqlType)>, found: Option<ColId>) -> Rel {
        let is_read = |(id, _): &(ColId, SqlType)| self.read.contains(id) || found == Some(*id);
        let cols: Vec<_> = cols.into_iter().filter(is_read).collect();
        let from: Vec<ColId> = cols.iter().map(|_| self.new_col()).collect();
        let work = from.iter().zip(&cols).map(|(id, (_, ty))| (*id, *ty));
        self.inits.all.push(Init::Work(work.collect()));
        let id = (self.inits.all.len() - 1) as u32;
        self.leaves.push(Leaf {
            work: id,
            cols: cols.iter().map(|(id, _)| *id).collect(),
            found,
        });
        self.cols.extend(&cols);
        Rel::Common(Common {
            id,
            cols,
            from,
            rows: 1.0,
            most: 1.0,
        })
    }

    /// `rel` over one row of each table. `rel` itself gives what is read of them from then on;
    /// `nullable` is whether an outer join above it may find no row of it.
    fn of(&mut self, rel: &mut Rel, nullable: bool) -> SqlResult<Rel> {
        if let Rel::Scan { cols, .. } = rel
            && nullable
            && let Some(m) = self.marks.iter().find(|m| m.cols == *cols)
        {
            return Err(refuse_nullable(m.strength));
        }
        if matches!(rel, Rel::Scan { .. }) || !has(rel, self.marks) {
            let mut cols = rel.output();
            let found = nullable.then(|| self.new_col());
            if let Some(found) = found {
                let mut exprs = as_they_are(&cols);
                exprs.push((found, yes()));
                cols.push((found, SqlType::new(types::BOOL)));
                *rel = Rel::Project {
                    input: Box::new(std::mem::replace(rel, one_row())),
                    exprs,
                };
            }
            return Ok(self.leaf(cols, found));
        }
        Ok(match rel {
            // One row is in order.
            Rel::Sort { input, .. } => self.of(input, nullable)?,
            Rel::Filter { input, pred } => Rel::Filter {
                input: Box::new(self.of(input, nullable)?),
                pred: pred.clone(),
            },
            Rel::Project { input, exprs } => {
                let from = self.cols.len();
                let input = Box::new(self.of(input, nullable)?);
                let more = as_they_are(&self.cols[from..]);
                let is_new = |(id, _): &(ColId, Expr)| exprs.iter().all(|(e, _)| e != id);
                let more: Vec<_> = more.into_iter().filter(is_new).collect();
                exprs.extend(more);
                Rel::Project {
                    input,
                    exprs: exprs.clone(),
                }
            }
            Rel::Join {
                kind: kind @ (JoinKind::Semi | JoinKind::Anti),
                left,
                right,
                on,
            } => Rel::Join {
                kind: *kind,
                left: Box::new(self.of(left, nullable)?),
                right: right.clone(),
                on: on.clone(),
            },
            Rel::Join {
                kind,
                left,
                right,
                on,
            } => {
                let lost = [JoinKind::Right, JoinKind::Left]
                    .map(|k| nullable || *kind == k || *kind == JoinKind::Full);
                Rel::Join {
                    kind: *kind,
                    left: Box::new(self.of(left, lost[0])?),
                    right: Box::new(self.of(right, lost[1])?),
                    on: on.clone(),
                }
            }
            // A function's row stays what it was, as any other table's that is not locked.
            Rel::Expand {
                input,
                sets,
                ordinality,
                outer,
                on,
            } => {
                let left = Box::new(self.of(input, nullable)?);
                let found = outer.then(|| *ordinality.get_or_insert_with(|| self.new_col()));
                let mut cols: Vec<_> = sets.iter().flat_map(|s| s.cols.iter().copied()).collect();
                cols.extend(ordinality.map(|id| (id, SqlType::new(types::INT8))));
                Rel::Join {
                    kind: joined_as(*outer),
                    left,
                    right: Box::new(self.leaf(cols, found)),
                    on: on.clone(),
                }
            }
            // So does that of a subquery which runs for each, if it still fits.
            Rel::Lateral {
                input,
                index,
                args,
                outer,
                cols,
                from,
                ..
            } => {
                let found = outer.then(|| self.new_col());
                let asked = lateral::asked_again((*index, args), (cols, from), found, self.inits);
                let AskedAgain { on, mut made } = asked;
                let mut read = Vec::new();
                let computed = made.iter().map(|(_, e)| e);
                on.iter().chain(computed).for_each(|e| e.columns(&mut read));
                self.read.extend(read);
                let is_kept = |(id, _): &(ColId, SqlType)| made.iter().all(|(m, _)| m != id);
                let kept = cols.iter().copied().filter(is_kept).collect();
                let joined = Rel::Join {
                    kind: joined_as(*outer),
                    left: Box::new(self.of(input, nullable)?),
                    right: Box::new(self.leaf(kept, found)),
                    on: semi::and(on),
                };
                if made.is_empty() {
                    return Ok(joined);
                }
                if let Some(found) = found {
                    let null = |(id, e)| (id, lateral::if_found(found, e));
                    made = made.into_iter().map(null).collect();
                }
                let mut exprs = as_they_are(&joined.output());
                exprs.extend(made);
                Rel::Project {
                    input: Box::new(joined),
                    exprs,
                }
            }
            _ => return Err(SqlError::internal("a lock of what is no table's row")),
        })
    }
}

impl Builder<'_> {
    /// `input` with `marks` locked.
    pub(super) fn lock_rows(
        &mut self,
        (input, again): (&Rel, Option<&Rel>),
        marks: &[Mark],
        leaves: &[Leaf],
    ) -> SqlResult<Built> {
        let Built { plan, layout } = self.rel(input)?;
        let again = again.ok_or_else(|| SqlError::internal("a lock that is not taken apart"))?;
        let again = joined::rows(self.rel(again)?, &layout)?;
        let lacks = || SqlError::internal("a lock lacks a column");
        let at = |id: &ColId| layout.iter().position(|c| c == id).ok_or_else(lacks);
        let all = |ids: &[ColId]| ids.iter().map(at).collect::<SqlResult<Vec<_>>>();
        let locks = marks.iter().map(|m| {
            let key = m.key();
            let is_it = |l: &Leaf| key.iter().all(|k| l.cols.contains(k));
            Ok(RowLock {
                table: table_ref(&m.table)?,
                key: all(&key)?,
                strength: m.strength,
                held: m.held,
                leaf: leaves.iter().position(is_it).ok_or_else(|| {
                    let what =
                        "locking rows of a table in a subquery that reads the tables beside it";
                    SqlError::unsupported(what)
                })?,
            })
        });
        let locks = locks.collect::<SqlResult<_>>()?;
        let leaves = leaves.iter().map(|l| {
            let of = marks.iter().find(|m| l.cols.contains(&m.key()[0]));
            let stored = of.map(|m| {
                let at = |id: &ColId| m.cols.iter().position(|c| c == id).ok_or_else(lacks);
                l.cols.iter().map(at).collect::<SqlResult<_>>()
            });
            Ok(plan::Leaf {
                work: l.work as usize,
                columns: all(&l.cols)?,
                stored: stored.transpose()?.unwrap_or_default(),
                found: l.found.as_ref().map(at).transpose()?,
            })
        });
        let again = LookAgain {
            leaves: leaves.collect::<SqlResult<_>>()?,
            plan: again,
        };
        Ok(Built {
            plan: P::LockRows {
                input: Box::new(plan),
                locks,
                again: Box::new(again),
            },
            layout,
        })
    }
}
