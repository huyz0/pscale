//! Subqueries that read the row around them (Postgres's `SubPlan`): run once for each row that asks,
//! with the operators, and the hash tables of what is the same in each run, kept from one to the
//! next.

use std::borrow::Cow;

use super::common::{reads, reads_init};
use super::members::Members;
use super::memo::Memo;
use super::query::Lazy;
use super::{BoxedOp, Building, Node, check};
use crate::batch::{Batch, Column, Sel, push_default};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::{Val, room::Room};
use crate::plan::{Gives, InitValue, PhysicalPlan, Subplan};
use crate::types::{Datum, SqlType};

/// What is kept of such a subquery from run to run.
pub(super) enum Kept {
    Each(Box<Runner>),
    /// The values of one that reads no row, to look others up in.
    Members(Box<Members>),
}

impl Kept {
    /// Forgets what depends on values that changed.
    pub(super) fn forget(this: &mut Option<Kept>) {
        match this {
            Some(Kept::Each(r)) => {
                r.answers.iter_mut().for_each(Memo::empty);
                r.runs = 0;
            }
            other => *other = None,
        }
    }

    pub(super) fn rest(&mut self) {
        if let Kept::Each(r) = self
            && let Some(op) = &mut r.op
        {
            op.rest();
        }
    }
}

/// The init values `of`, and those before `index` that read them.
fn changing(init: &[InitValue], index: usize, of: Vec<usize>) -> Vec<usize> {
    let mut all = of;
    let from = all.first().copied().unwrap_or(index);
    for (i, v) in init.iter().enumerate().take(index).skip(from) {
        let of_expr = matches!(v, InitValue::Expr(e) if reads_init(e, &all));
        if of_expr || v.plans().any(|p| reads(p, &all)) {
            all.push(i);
        }
    }
    all
}

/// Whether a run of `init`, all that is of one subquery, may give another value for the same row.
fn is_volatile(init: &[InitValue]) -> bool {
    fn draws(p: &PhysicalPlan) -> bool {
        p.exprs().into_iter().any(|e| e.is_volatile()) || p.children().into_iter().any(draws)
    }
    init.iter().any(|v| match v {
        InitValue::Expr(e) => e.is_volatile(),
        v => v.plans().any(draws),
    })
}

/// A subquery that runs for each row.
pub(super) struct Runner {
    /// What is computed anew for each run.
    anew: Vec<usize>,
    /// What may change from run to run: that, and what an enclosing subquery's runs and a
    /// recursion's steps change.
    changing: Vec<usize>,
    node: Node,
    op: Option<BoxedOp>,
    batch: Batch,
    /// The answers so far, unless they are seldom asked for again.
    answers: Option<Memo>,
    /// How often it ran, and whether its known values could not be had.
    runs: u32,
    unknown: bool,
}

impl Runner {
    fn new(lazy: &Lazy<'_>, index: usize, s: &Subplan) -> Result<Runner> {
        let own = (s.first..s.first + s.outer).collect();
        // A recursion's step may be around it, too.
        let set = |i: &usize| matches!(lazy.init[*i], InitValue::Outer(_) | InitValue::Work(_));
        let around = (0..index).filter(set).collect();
        let one = !matches!(s.gives, Gives::Rows);
        let answers = one && !is_volatile(&lazy.init[s.first..=index]);
        Ok(Runner {
            anew: changing(lazy.init, index, own).split_off(s.outer),
            changing: changing(lazy.init, index, around),
            node: check(&s.plan)?,
            op: None,
            batch: Batch::empty(),
            answers: answers.then(|| Memo::new(lazy.budget)),
            runs: 0,
            unknown: false,
        })
    }

    /// Begins a run, for which the values of the row around it are set.
    fn begin(&mut self, lazy: &Lazy<'_>, s: &Subplan) -> Result<()> {
        self.anew.iter().for_each(|&i| lazy.kept.forget(i));
        if self.op.as_mut().is_some_and(|op| op.again()) {
            return Ok(());
        }
        let with = Building {
            budget: lazy.budget,
            shared: lazy.shared,
            watch: lazy.watch,
            step: &self.changing,
        };
        self.op = Some(with.whole(&s.plan, &self.node)?);
        Ok(())
    }

    /// What a run gives that is one value.
    fn one(&mut self, lazy: &Lazy<'_>, s: &Subplan) -> Result<Datum> {
        self.begin(lazy, s)?;
        let Some(op) = &mut self.op else {
            return Ok(Datum::Null);
        };
        let cx = lazy.context();
        let mut value = match s.gives {
            Gives::One | Gives::Rows => None,
            Gives::Exists | Gives::Any => Some(Datum::Bool(false)),
        };
        while op.next(&cx, &mut self.batch)? {
            let live = self.batch.live();
            match s.gives {
                Gives::Exists if self.batch.rows() > 0 => return Ok(Datum::Bool(true)),
                Gives::Exists => {}
                Gives::Any => {
                    let mut holds = false;
                    live.for_each(|i| match self.batch.columns[0].datum(i) {
                        Datum::Bool(b) => holds |= b,
                        _ => value = Some(Datum::Null),
                    });
                    if holds {
                        return Ok(Datum::Bool(true));
                    }
                }
                Gives::One | Gives::Rows => {
                    if self.batch.rows() + usize::from(value.is_some()) > 1 {
                        return Err(more_than_one());
                    }
                    live.for_each(|i| value = Some(self.batch.columns[0].datum(i)));
                }
            }
        }
        Ok(value.unwrap_or(Datum::Null))
    }

    /// [`Runner::one`] for row `i` of `args`, or what it gave for the same values before.
    fn answer(
        &mut self,
        lazy: &Lazy<'_>,
        s: &Subplan,
        (args, i): (&[Cow<'_, Column>], usize),
    ) -> Result<Datum> {
        self.answers.take_if(|m| m.is_vain());
        let key = match &mut self.answers {
            Some(m) => match m.find(args, i) {
                Ok(known) => return Ok(known),
                Err(key) => Some(key),
            },
            None => None,
        };
        self.runs = self.runs.saturating_add(1);
        lazy.kept.set(s.first, args.iter().map(|a| a.datum(i)));
        let d = self.one(lazy, s)?;
        if let (Some(m), Some(key)) = (&mut self.answers, key) {
            m.keep(key, &d);
        }
        Ok(d)
    }

    /// The answers for all of `sel` by the values that tell them, if it ran often enough for these
    /// to be worth it.
    fn known(
        &mut self,
        lazy: &Lazy<'_>,
        s: &Subplan,
        args: &[Cow<'_, Column>],
        (n, sel): (usize, Sel<'_>),
    ) -> Option<Column> {
        let known = s.known.filter(|k| !self.unknown && self.runs >= k.after)?;
        let found = lazy.members(known.set, args.last()?, (n, sel));
        // There may be no room for them, or a row of no concern fails: it runs on.
        self.unknown = found.is_err();
        let mut found = found.ok()?;
        found.validity = None;
        Some(found)
    }
}

/// `21000`.
pub(super) fn more_than_one() -> ExecError {
    ExecError::new(
        SqlState::CardinalityViolation,
        "more than one row returned by a subquery used as an expression",
    )
}

impl Lazy<'_> {
    /// [`LazyValues::subplan`](crate::scalar::eval::LazyValues::subplan).
    pub(super) fn run_subplan(
        &self,
        index: usize,
        args: &[Val<'_>],
        ty: SqlType,
        (n, sel): (usize, Sel<'_>),
    ) -> Result<Val<'static>> {
        let fixed = args.iter().all(|a| matches!(a, Val::Const(..)));
        // One value for all rows is computed once.
        let mut first = None;
        sel.for_each(|i| first = first.or(Some(i as u32)));
        let Some(first) = first else {
            return Ok(Val::Const(Datum::Null, ty));
        };
        let one = [if fixed { 0 } else { first }];
        let (n, sel) = if fixed {
            (1, Sel::Some(&one))
        } else {
            (n, sel)
        };
        let columns = args.iter().map(|a| match a {
            Val::Col(c) => Ok(Cow::Borrowed(&**c)),
            Val::Const(d, ty) => {
                let budget = Some(self.budget);
                crate::eval::broadcast(d, *ty, n, sel, budget).map(Cow::Owned)
            }
        });
        let columns = columns.collect::<Result<Vec<_>>>()?;
        let made = match &self.init[index] {
            InitValue::Set(_) => match &columns[..] {
                [asked] => self.members(index, asked, (n, sel)),
                _ => Err(wrong(index)),
            },
            InitValue::Subplan(s) => self.with(
                index,
                || Runner::new(self, index, s).map(|r| Kept::Each(Box::new(r))),
                |kept| match kept {
                    Kept::Each(r) => self.each(r, s, &columns, ty, n, sel),
                    Kept::Members(_) => Err(wrong(index)),
                },
            ),
            _ => Err(wrong(index)),
        }?;
        Ok(match fixed {
            true => Val::Const(made.datum(0), ty),
            false => Val::Col(Cow::Owned(made)),
        })
    }

    /// Whether each of `sel` of the `n` rows of `asked` is among the values that init value `index`
    /// is.
    fn members(&self, index: usize, asked: &Column, (n, sel): (usize, Sel<'_>)) -> Result<Column> {
        let InitValue::Set(p) = &self.init[index] else {
            return Err(wrong(index));
        };
        self.with(
            index,
            || Members::new(self, p).map(|m| Kept::Members(Box::new(m))),
            |kept| match kept {
                Kept::Members(m) => m.hold(asked, n, sel),
                Kept::Each(_) => Err(wrong(index)),
            },
        )
    }

    /// Calls `f` with what is kept of init value `index`, first made by `new`.
    fn with<T>(
        &self,
        index: usize,
        new: impl FnOnce() -> Result<Kept>,
        f: impl FnOnce(&mut Kept) -> Result<T>,
    ) -> Result<T> {
        let cell = self.kept.runs.get(index).ok_or_else(|| wrong(index))?;
        // Taken out: it may ask for others, whose runs forget others again.
        let taken = cell.take();
        let mut kept = taken.map_or_else(new, Ok)?;
        let made = f(&mut kept);
        cell.replace(Some(kept));
        made
    }

    fn each(
        &self,
        r: &mut Runner,
        s: &Subplan,
        args: &[Cow<'_, Column>],
        ty: SqlType,
        n: usize,
        sel: Sel<'_>,
    ) -> Result<Column> {
        let mut out = Column::with_capacity(ty, n)?;
        let mut room = Room::new(Some(self.budget));
        let mut rows = Vec::with_capacity(sel.len());
        sel.for_each(|i| rows.push(i as u32));
        for i in rows {
            if let Some(all) = r.known(self, s, args, (n, sel)) {
                return Ok(all);
            }
            let i = i as usize;
            pad(&mut out, i)?;
            let d = r.answer(self, s, (args, i))?;
            if let Some(b) = d.bytes() {
                room.grow(out.heap_bytes() + b.len())?;
            }
            out.push(&d)?;
        }
        pad(&mut out, n)?;
        out.charge = room.charge();
        Ok(out)
    }

    /// Begins the rows that init value `index` gives for row `i` of `args`.
    pub(super) fn open_rows(&self, index: usize, args: &[Val<'_>], i: usize) -> Result<()> {
        let InitValue::Subplan(s) = &self.init[index] else {
            return Err(wrong(index));
        };
        let value = |a: &Val<'_>| match a {
            Val::Col(c) => c.datum(i),
            Val::Const(d, _) => d.clone(),
        };
        self.kept.set(s.first, args.iter().map(value));
        self.with(
            index,
            || Runner::new(self, index, s).map(|r| Kept::Each(Box::new(r))),
            |kept| match kept {
                Kept::Each(r) => r.begin(self, s),
                Kept::Members(_) => Err(wrong(index)),
            },
        )
    }

    /// The next of them.
    pub(super) fn next_rows(&self, index: usize, out: &mut Batch) -> Result<bool> {
        let none = || Err(wrong(index));
        self.with(index, none, |kept| match kept {
            Kept::Each(r) => match &mut r.op {
                Some(op) => op.next(&self.context(), out),
                None => Err(wrong(index)),
            },
            Kept::Members(_) => Err(wrong(index)),
        })
    }
}

/// Appends rows that nobody reads until there are `n`.
fn pad(c: &mut Column, n: usize) -> Result<()> {
    while c.len() < n {
        push_default(&mut c.values)?;
        if let Some(v) = &mut c.validity {
            v.push(true);
        }
    }
    Ok(())
}

fn wrong(index: usize) -> ExecError {
    let what = format!("init value {index} is not a subquery that runs so");
    ExecError::new(SqlState::InternalError, what)
}
