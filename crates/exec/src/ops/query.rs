//! Running a [`Query`]: its init values as Postgres runs initplans. An
//! expression is computed before the first row, as Postgres folds it at
//! plan time; a scalar subquery the first time a row reads it, and kept,
//! so a `CASE` arm, an `AND` decided earlier or an empty input never runs
//! it (and never raises its `21000`).

use std::cell::{OnceCell, RefCell};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::crew::{Helpers, Shared};
use super::{BoxedOp, Context, Node, TableSource, build, build_shared, check};
use crate::batch::Batch;
use crate::error::{ExecError, Result, SqlState};
use crate::interrupt::Interrupt;
use crate::memory::{MemoryBudget, Reservation};
use crate::plan::{InitValue, Query};
use crate::scalar::Style;
use crate::scalar::eval::{Env, Init, LazyValues, Patterns, eval_row};
use crate::scalar::session::Session;
use crate::types::{Datum, Schema};

/// The init values of one run, each computed once: its value or its
/// error, so a failing subquery is not run again by a later read.
struct Values {
    values: Vec<OnceCell<Result<Datum>>>,
    /// The kept values' heap bytes.
    held: RefCell<Reservation>,
    patterns: Patterns,
}

impl Values {
    fn new(q: &Query, budget: &MemoryBudget, interrupt: Option<Arc<Interrupt>>) -> Values {
        Values {
            values: q.init.iter().map(|_| OnceCell::new()).collect(),
            held: RefCell::new(budget.reservation()),
            patterns: Patterns::new(interrupt),
        }
    }
}

/// The init values with what computing them reads, for one call.
struct Lazy<'q> {
    init: &'q [InitValue],
    kept: &'q Values,
    env: Env<'q>,
    source: &'q dyn TableSource,
    interrupt: Option<&'q Interrupt>,
    budget: &'q MemoryBudget,
    shared: Option<&'q Arc<Shared>>,
}

impl Lazy<'_> {
    fn context(&self) -> Context<'_> {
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
                InitValue::Subquery(_) => {}
            }
        }
        Ok(())
    }

    fn compute(&self, index: usize) -> Result<Datum> {
        let cx = self.context();
        match &self.init[index] {
            InitValue::Expr(e) => eval_row(e, &[], &cx.env),
            InitValue::Subquery(p) => {
                let mut op = build_shared(p, &check(p)?, self.budget, self.shared)?;
                let mut b = Batch::empty();
                let mut value = None;
                while op.next(&cx, &mut b)? {
                    for i in 0..b.rows() {
                        if value.is_some() {
                            return Err(ExecError::new(
                                SqlState::CardinalityViolation,
                                "more than one row returned by a subquery used as an expression",
                            ));
                        }
                        value = b.row(i).into_iter().next();
                    }
                }
                Ok(value.unwrap_or(Datum::Null))
            }
        }
    }
}

impl LazyValues for Lazy<'_> {
    fn get(&self, index: usize) -> Result<Datum> {
        let kept = &self.kept.values[index];
        if let Some(v) = kept.get() {
            return v.clone();
        }
        let v = self.compute(index).and_then(|d| {
            self.kept.held.borrow_mut().grow(heap_bytes(&d))?;
            Ok(d)
        });
        kept.get_or_init(|| v).clone()
    }

    fn ready(&self, index: usize) -> bool {
        matches!(self.kept.values[index].get(), Some(Ok(_)))
    }
}

fn heap_bytes(d: &Datum) -> usize {
    d.bytes().map_or(0, <[u8]>::len)
}

/// A query with what checking it for the executor found, kept from its first
/// [`Run`] for the next ones: a cached plan is checked once.
#[derive(Debug)]
pub struct Ready {
    query: Query,
    checked: OnceLock<Result<Node>>,
    quick: AtomicBool,
}

impl Ready {
    /// `query`, not checked yet.
    pub fn new(query: Query) -> Ready {
        Ready {
            query,
            checked: OnceLock::new(),
            quick: AtomicBool::new(false),
        }
    }

    /// What [`Ready::set_quick`] was last told; false before that.
    pub fn is_quick(&self) -> bool {
        self.quick.load(Ordering::Relaxed)
    }

    /// Keeps for the next runs whether this one was quick, as whoever runs the query sees it.
    pub fn set_quick(&self, quick: bool) {
        if self.is_quick() != quick {
            self.quick.store(quick, Ordering::Relaxed);
        }
    }

    fn checked(&self) -> Result<&Node> {
        let checked = self.checked.get_or_init(|| {
            self.query.schema()?;
            check(&self.query.root)
        });
        checked.as_ref().map_err(Clone::clone)
    }
}

impl Deref for Ready {
    type Target = Query;

    fn deref(&self) -> &Query {
        &self.query
    }
}

/// What a [`Run`] reads besides its tables.
#[derive(Clone, Debug)]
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
    started: bool,
}

fn lazy<'q>(
    query: &'q Query,
    kept: &'q Values,
    s: &'q Settings,
    source: &'q dyn TableSource,
    shared: Option<&'q Arc<Shared>>,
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
        let helpers = settings.helpers.clone().filter(|h| h.most > 0);
        let shared = helpers.map(|h| Arc::new(Shared::new(h, &settings, &source, &query)));
        let node = query.checked()?;
        Ok(Run {
            kept: Values::new(&query, &settings.budget, settings.interrupt.clone()),
            op: build_shared(&query.root, node, &settings.budget, shared.as_ref())?,
            shared,
            query,
            settings,
            source,
            started: false,
        })
    }

    /// Says, before the first batch, that every row will be asked for ([`Operator::all`](super::Operator::all)).
    pub fn all(&mut self) {
        self.op.all();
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
        let shared = self.shared.as_ref();
        lazy(&self.query, &self.kept, &self.settings, source, shared).start()
    }

    /// Fills `out` with the next batch and returns true, or returns false
    /// at the end; a batch may have no live rows. After an error the run is
    /// only dropped.
    pub fn next(&mut self, out: &mut Batch) -> Result<bool> {
        self.start()?;
        let source = &*self.source;
        let shared = self.shared.as_ref();
        let lazy = lazy(&self.query, &self.kept, &self.settings, source, shared);
        self.op.next(&lazy.context(), out)
    }

    /// Lets go of what others may need until the next [`Run::next`], which may be long in coming.
    pub fn rest(&mut self) {
        self.op.rest();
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
    let kept = &Values::new(q, budget, None);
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
    };
    lazy.start()?;
    let mut op = build(&q.root, budget)?;
    super::collect(op.as_mut(), &lazy.context())
}
