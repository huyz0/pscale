//! Running a [`Query`]: its init values as Postgres runs initplans. An
//! expression is computed before the first row, as Postgres folds it at
//! plan time; a scalar subquery the first time a row reads it, and kept,
//! so a `CASE` arm, an `AND` decided earlier or an empty input never runs
//! it (and never raises its `21000`).

use std::cell::RefCell;
use std::sync::Arc;

use super::common::{self, Rows};
use super::crew::{Helpers, Shared};
use super::each::{Kept, more_than_one};
use super::ready::{Checked, Ready};
use super::tally::Tally;
use super::{
    BoxedOp, Context, Eyes, Learns, Operator, TableSource, Watch, build, build_shared, check,
};
use crate::batch::{Batch, Sel};
use crate::error::{ExecError, Result, SqlState};
use crate::eval::Val;
use crate::interrupt::Interrupt;
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{InitValue, Query};
use crate::scalar::Style;
use crate::scalar::eval::{Env, Init, LazyValues, Patterns, eval_row};
use crate::scalar::session::Session;
use crate::types::{Datum, Schema, SqlType};

/// The init values of one run, each computed once: its value or its
/// error, so a failing subquery is not run again by a later read.
pub(super) struct Values {
    values: Vec<RefCell<Option<Result<Datum>>>>,
    /// What is kept of subqueries that run for each row, if any does.
    pub(super) runs: Vec<RefCell<Option<Kept>>>,
    /// Those that are rows, if any is.
    pub(super) rows: Vec<RefCell<Rows>>,
    /// The kept values' heap bytes.
    held: RefCell<Reservation>,
    patterns: Patterns,
}

impl Values {
    /// None yet; `readers` as [`common::readers`] counts them.
    fn new(
        q: &Query,
        readers: &[usize],
        budget: &MemoryBudget,
        interrupt: Option<Arc<Interrupt>>,
    ) -> Values {
        let rows = |n: &usize| RefCell::new(Rows::new(*n, budget));
        let each = |v: &InitValue| matches!(v, InitValue::Subplan(_) | InitValue::Set(_));
        let runs = if q.init.iter().any(each) {
            q.init.len()
        } else {
            0
        };
        Values {
            runs: (0..runs).map(|_| RefCell::default()).collect(),
            values: q.init.iter().map(|_| RefCell::default()).collect(),
            rows: readers.iter().map(rows).collect(),
            held: RefCell::new(budget.reservation()),
            patterns: Patterns::new(interrupt),
        }
    }

    /// Has init value `index` computed anew by its next reader.
    pub(super) fn forget(&self, index: usize) {
        if let Some(Ok(d)) = self.values[index].take() {
            let mut held = self.held.borrow_mut();
            let less = held.bytes().saturating_sub(heap_bytes(&d));
            // It never grows.
            let _ = held.resize(less);
        }
        if let Some(rows) = self.rows.get(index) {
            rows.borrow_mut().forget();
        }
        if let Some(kept) = self.runs.get(index) {
            Kept::forget(&mut kept.borrow_mut());
        }
    }

    /// Sets the init values from `first` on, which are of the row around a subquery.
    pub(super) fn set(&self, first: usize, to: impl Iterator<Item = Datum>) {
        for (v, d) in self.values[first..].iter().zip(to) {
            v.replace(Some(Ok(d)));
        }
    }
}

/// The init values with what computing them reads, for one call.
pub(super) struct Lazy<'q> {
    pub(super) init: &'q [InitValue],
    pub(super) kept: &'q Values,
    env: Env<'q>,
    source: &'q dyn TableSource,
    interrupt: Option<&'q Interrupt>,
    pub(super) budget: &'q MemoryBudget,
    pub(super) shared: Option<&'q Arc<Shared>>,
    pub(super) watch: Option<&'q Watch>,
    tally: Option<&'q Tally>,
}

impl Lazy<'_> {
    /// Who looks at a plan that runs once.
    pub(super) fn eyes(&self) -> Eyes<'_> {
        Eyes {
            watch: self.watch,
            tally: self.tally,
        }
    }

    /// Who looks at one that runs any number of times.
    pub(super) fn watched(&self) -> Eyes<'_> {
        Eyes {
            watch: self.watch,
            tally: None,
        }
    }

    pub(super) fn context(&self) -> Context<'_> {
        Context {
            env: Env {
                init: Init::Lazy(self),
                ..self.env
            },
            source: self.source,
            interrupt: self.interrupt,
        }
    }

    /// Computes the expressions Postgres computes while it plans, before the
    /// first row.
    fn start(&self) -> Result<()> {
        for (i, v) in self.init.iter().enumerate() {
            match v {
                InitValue::Expr(e) if e.is_stable() => e.check_constants(self.env.params)?,
                InitValue::Expr(_) => {
                    self.get(i)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn compute(&self, index: usize) -> Result<Datum> {
        let cx = self.context();
        match &self.init[index] {
            InitValue::Expr(e) => eval_row(e, &[], &cx.env),
            InitValue::Subquery(p) => {
                let mut op = build_shared(p, &check(p)?, self.budget, (self.shared, self.eyes()))?;
                let mut b = Batch::empty();
                let mut value = None;
                while op.next(&cx, &mut b)? {
                    for i in 0..b.rows() {
                        if value.is_some() {
                            return Err(more_than_one());
                        }
                        value = b.row(i).into_iter().next();
                    }
                }
                Ok(value.unwrap_or(Datum::Null))
            }
            _ => {
                let what = format!("init value {index} is not one value");
                Err(ExecError::new(SqlState::InternalError, what))
            }
        }
    }
}

impl LazyValues for Lazy<'_> {
    fn get(&self, index: usize) -> Result<Datum> {
        let kept = &self.kept.values[index];
        if let Some(v) = &*kept.borrow() {
            return v.clone();
        }
        let v = self.compute(index).and_then(|d| {
            self.kept.held.borrow_mut().grow(heap_bytes(&d))?;
            Ok(d)
        });
        kept.replace(Some(v.clone()));
        v
    }

    fn ready(&self, index: usize) -> bool {
        matches!(&*self.kept.values[index].borrow(), Some(Ok(_)))
    }

    fn rows(&self, index: usize, at: usize, out: &mut Batch) -> Result<bool> {
        self.read_rows(index, at, out)
    }

    fn subplan(
        &self,
        index: usize,
        args: &[Val<'_>],
        ty: SqlType,
        of: (usize, Sel<'_>),
    ) -> Result<Val<'static>> {
        self.run_subplan(index, args, ty, of)
    }

    fn open(&self, index: usize, args: &[Val<'_>], i: usize) -> Result<()> {
        self.open_rows(index, args, i)
    }

    fn pull(&self, index: usize, out: &mut Batch) -> Result<bool> {
        self.next_rows(index, out)
    }

    fn put(&self, index: usize, rows: Batch) -> Result<()> {
        self.kept.rows[index].borrow_mut().put(rows);
        Ok(())
    }
}

fn heap_bytes(d: &Datum) -> usize {
    d.bytes().map_or(0, <[u8]>::len)
}

/// What a [`Run`] reads besides its tables.
#[derive(Clone)]
pub struct Settings {
    /// `$1` is `params[0]`.
    pub params: Arc<[Datum]>,
    /// The session's settings for reading and writing values as text.
    pub style: Style,
    /// The transaction's start ([`Env::now`]).
    pub now: Option<i64>,
    /// What volatile functions read ([`Env::session`]).
    pub session: Option<Arc<Session>>,
    /// What its operators may keep in memory.
    pub budget: MemoryBudget,
    /// The session's request to stop.
    pub interrupt: Option<Arc<Interrupt>>,
    /// The threads that may help it when cores are idle.
    pub helpers: Option<Helpers>,
    /// Who counts what its nodes do. No helper takes part then.
    pub watch: Option<Arc<Watch>>,
    /// Who is told how many rows its pieces gave ([`Ready::counting`]).
    pub learns: Option<Arc<dyn Learns>>,
}

/// A query being read a batch at a time. It owns everything it needs, so
/// a session keeps it between messages (a portal) and moves it between
/// threads.
pub struct Run {
    query: Arc<Ready>,
    settings: Settings,
    source: Arc<dyn TableSource + Send + Sync>,
    kept: Values,
    op: BoxedOp,
    shared: Option<Arc<Shared>>,
    tally: Option<Box<Tally>>,
    started: bool,
}

fn lazy<'q>(
    query: &'q Query,
    kept: &'q Values,
    s: &'q Settings,
    source: &'q dyn TableSource,
    (shared, tally): (Option<&'q Arc<Shared>>, Option<&'q Tally>),
) -> Lazy<'q> {
    Lazy {
        init: &query.init,
        kept,
        env: Env {
            params: &s.params,
            init: Init::default(),
            style: &s.style,
            now: s.now,
            session: s.session.as_deref(),
            budget: Some(&s.budget),
            patterns: Some(&kept.patterns),
        },
        source,
        interrupt: s.interrupt.as_deref(),
        budget: &s.budget,
        shared,
        watch: s.watch.as_deref(),
        tally,
    }
}

impl Run {
    /// Checks `query` and builds its operators; no row is read before the
    /// first [`Run::next`].
    pub fn new(
        query: Arc<Ready>,
        settings: Settings,
        source: Arc<dyn TableSource + Send + Sync>,
    ) -> Result<Run> {
        let helpers = settings
            .helpers
            .clone()
            .filter(|h| h.most > 0 && settings.watch.is_none());
        let shared = helpers.map(|h| Arc::new(Shared::new(h, &settings, &source, &query)));
        let Checked {
            root,
            readers,
            pieces,
        } = query.checked()?;
        let counts = settings.learns.is_some() && !pieces.is_empty();
        let tally = counts.then(|| Box::new(Tally::new(pieces, query.pieces().len())));
        let eyes = Eyes {
            watch: settings.watch.as_deref(),
            tally: tally.as_deref(),
        };
        let with = (shared.as_ref(), eyes);
        Ok(Run {
            kept: Values::new(
                &query,
                readers,
                &settings.budget,
                settings.interrupt.clone(),
            ),
            op: build_shared(&query.root, root, &settings.budget, with)?,
            shared,
            tally,
            query,
            settings,
            source,
            started: false,
        })
    }

    /// Says, before the first batch, that every row will be asked for ([`Operator::all`]).
    pub fn all(&mut self) {
        self.op.all();
    }

    /// Trades the init values computed so far with those of `other`, whose query has the same:
    /// those of a statement that runs as several queries are computed once for all.
    pub fn swap_values(&mut self, other: &mut Run) {
        std::mem::swap(&mut self.kept, &mut other.kept);
    }

    /// Adds `rows` to those of the init value `index`, an [`InitValue::Work`] in the place of an
    /// [`InitValue::Write`]; without any it has to be told so too. The query is one that [lends](Ready::lending) its init values.
    pub fn give_rows(&mut self, index: usize, rows: &Batch) -> Result<()> {
        self.kept.rows[index].borrow_mut().add(rows)
    }

    /// The output columns.
    pub fn schema(&self) -> &Schema {
        self.op.schema()
    }

    /// Computes the init values that are expressions, whose errors Postgres
    /// raises while it plans. The first [`Run::next`] does it otherwise.
    pub fn start(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.started, true) {
            return Ok(());
        }
        let source = &*self.source;
        let shared = (self.shared.as_ref(), self.tally.as_deref());
        lazy(&self.query, &self.kept, &self.settings, source, shared).start()
    }

    /// Fills `out` with the next batch and returns true, or returns false
    /// at the end; a batch may have no live rows. After an error the run is
    /// only dropped.
    pub fn next(&mut self, out: &mut Batch) -> Result<bool> {
        self.start()?;
        let source = &*self.source;
        let shared = (self.shared.as_ref(), self.tally.as_deref());
        let lazy = lazy(&self.query, &self.kept, &self.settings, source, shared);
        let more = self.op.next(&lazy.context(), out)?;
        if !more
            && let Some(tally) = self.tally.take()
            && let Some(learns) = &self.settings.learns
        {
            learns.ended(&tally.gave());
        }
        Ok(more)
    }

    /// Lets go of what others may need until the next [`Run::next`], which may be long in coming.
    pub fn rest(&mut self) {
        self.op.rest();
        for rows in &self.kept.rows {
            rows.borrow_mut().rest();
        }
        for kept in &self.kept.runs {
            if let Some(kept) = &mut *kept.borrow_mut() {
                kept.rest();
            }
        }
    }
}

/// Runs `q` and returns its rows; `env` gives the parameters, date style
/// and clock (its init values are `q`'s).
pub fn run_query(
    q: &Query,
    budget: &MemoryBudget,
    env: Env<'_>,
    source: &dyn TableSource,
) -> Result<Vec<Vec<Datum>>> {
    q.schema()?;
    let kept = &Values::new(q, &common::readers(q), budget, None);
    let lazy = Lazy {
        init: &q.init,
        kept,
        env: Env {
            patterns: Some(&kept.patterns),
            ..env
        },
        source,
        interrupt: None,
        budget,
        shared: None,
        watch: None,
        tally: None,
    };
    lazy.start()?;
    let mut op = build(&q.root, budget)?;
    super::collect(op.as_mut(), &lazy.context())
}

/// Runs `op` to the end and returns every live row, for tests and the
/// oracle.
pub fn collect(op: &mut dyn Operator, cx: &Context<'_>) -> Result<Vec<Vec<Datum>>> {
    let mut rows = Vec::new();
    let mut b = Batch::empty();
    while op.next(cx, &mut b)? {
        for i in 0..b.rows() {
            rows.push(b.row(i));
        }
    }
    Ok(rows)
}
