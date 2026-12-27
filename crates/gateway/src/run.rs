//! Planning a statement on the catalog its view sees, and running it.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pscale_catalog::{Database, Dated, Snapshot};
use pscale_exec::batch::Batch;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::ops::{Helpers, Ready, Run, Settings, Watch};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::session::Session as Calls;
use pscale_exec::types::Datum;
use pscale_sql::Catalog;
use pscale_sql::cache::{Cached, PlanCache};
use pscale_sql::feedback::{Learner, RowsNow};
use pscale_sql::plan::Program;
use pscale_store::{Pin, StoreError, Txn};
use pscale_syscat::Directory;
use pscale_txn::{TxnError, View};

use crate::ahead::Ahead;
use crate::answer::{Rows, Tag};
use crate::error::{Failure, Result};
use crate::explain::Explaining;
use crate::foreign::reached;
use crate::fragments::How;
use crate::guc::{Look, follow};
use crate::locks::{self, Locked};
use crate::pace::Pace;
use crate::planning::planning;
use crate::portal::Plan;
use crate::search::Keeper;
use crate::see::Seen;
use crate::service::{Shared, Tenure};
use crate::session::Session;
use crate::source::{Reader, System};
use crate::stop::Stop;
use crate::with::{Ran, writes};
use crate::written::{Written, names};

/// The statement a plan is asked for.
#[derive(Clone, Copy)]
pub(crate) enum Text<'a> {
    /// A simple query's text.
    Simple(&'a str),
    /// A prepared one with its parameters.
    Prepared(&'a Mutex<Plan>, &'a Arc<[Datum]>),
    /// One that `EXPLAIN ANALYZE` runs, with its parameters.
    Explained(&'a Explaining, &'a Arc<[Datum]>),
}

struct Planned {
    program: Program,
    params: Arc<[Datum]>,
    /// The result columns, for a simple query.
    columns: Option<Arc<Cached>>,
    /// What the plan learns from its runs.
    learn: Option<Learner>,
    /// A prepared statement's plan, as part of the session's memory.
    held: Option<Arc<Reservation>>,
}

/// Everything a running statement needs.
pub(crate) struct Statement {
    pub(crate) node: Arc<Shared>,
    pub(crate) tenure: Arc<Tenure>,
    pub(crate) stop: Arc<Stop>,
    pub(crate) txn: Arc<Txn>,
    pub(crate) view: View,
    /// Whether all statements of its transaction have this view.
    pub(crate) one_snapshot: bool,
    /// Whether what it reads counts for others.
    pub(crate) serializable: bool,
    ahead: Option<Arc<Ahead>>,
    pub(crate) db: u64,
    pub(crate) catalog: Arc<Snapshot>,
    dated: Option<Arc<Dated>>,
    pub(crate) data: Arc<Database>,
    /// Its tables may lie in several groups.
    spread: bool,
    directory: Arc<Directory>,
    pub(crate) style: Style,
    params: Arc<[Datum]>,
    pub(crate) now: i64,
    pub(crate) calls: Arc<Calls>,
    /// `max_parallel_workers_per_gather`.
    helpers: usize,
    keeper: Option<Arc<Keeper>>,
    look: Look,
    /// [`Settings::search_wait`](crate::Settings::search_wait).
    wait: Duration,
    /// `enable_indexonlyscan`.
    covered: bool,
    /// What its queries and the rows it keeps may take together.
    pub(crate) budget: MemoryBudget,
    /// What its plan learns from this run, and the rows that tables have.
    learn: Option<(Learner, RowsNow)>,
    /// Who counts what its nodes do.
    watch: Option<Arc<Watch>>,
    /// Of one with several writes, the tables whose rows they change or delete.
    pub(crate) changes: Vec<u64>,
    /// The tables that it holds locked to write rows of them.
    pub(crate) locked: Locked,
    pub(crate) course: Course,
}

/// How far a statement that writes came.
#[derive(Default)]
pub(crate) struct Course {
    /// It wrote or locked a row, or tried to.
    wrote: AtomicBool,
    /// It came to a partition that was defined anew after it took its catalog.
    outdated: AtomicBool,
}

impl Course {
    pub(crate) fn has_written(&self) {
        self.wrote.store(true, Relaxed);
    }

    /// Its catalog is too old for a table that it holds the lock of now.
    pub(crate) fn is_outdated(&self) -> Failure {
        self.outdated.store(true, Relaxed);
        StoreError::Txn(TxnError::SerializationFailure).into()
    }

    /// Whether it failed for that alone and did nothing yet, so that it can begin again.
    fn may_begin_again(&self) -> bool {
        self.outdated.load(Relaxed) && !self.wrote.load(Relaxed)
    }
}

impl Statement {
    /// `query`, ready to be read from; `rows` are those a changed or written row's query reads.
    pub(crate) fn run(&self, query: &Arc<Ready>, rows: impl Into<Arc<Written>>) -> Result<Run> {
        let settings = Settings {
            params: Arc::clone(&self.params),
            style: self.style.clone(),
            now: Some(self.now),
            session: Some(Arc::clone(&self.calls)),
            budget: self.budget.clone(),
            interrupt: Some(Arc::clone(&self.stop.interrupt)),
            helpers: self.node.settings.helpers.as_ref().map(|h| Helpers {
                most: h.most.min(self.helpers),
                ..h.clone()
            }),
            watch: self.watch.clone(),
            learns: { self.learn.as_ref() }
                .filter(|_| query.counts())
                .map(|(learn, now)| learn.run(&self.params, Arc::clone(now))),
        };
        let source = Reader {
            txn: Arc::clone(&self.txn),
            stop: Arc::clone(&self.stop),
            view: self.view,
            db: self.db,
            ahead: self.ahead.clone(),
            catalog: Arc::clone(&self.catalog),
            system: Some(System {
                dated: self.dated.clone(),
                data: Arc::clone(&self.data),
                directory: Arc::clone(&self.directory),
            }),
            spread: self.spread,
            only: None,
            how: How {
                memory: self.budget.limit(),
                helpers: self.helpers,
                covered: self.covered,
                serializable: self.serializable,
            },
            budget: self.budget.clone(),
            rows: rows.into(),
            keeper: self.keeper.clone(),
            look: self.look,
            wait: self.wait,
        };
        Ok(Run::new(Arc::clone(query), settings, Arc::new(source))?)
    }
}

/// Set by the statement after, if this one's rows are still wanted.
#[derive(Default)]
pub(crate) struct Kept(Mutex<Option<Pin>>);

impl Kept {
    fn keep(&self, pin: Pin) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(pin);
    }
}

/// The newest statement whose rows may be read on.
pub(crate) struct Last {
    txn: Arc<Txn>,
    view: View,
    kept: Arc<Kept>,
}

impl Session {
    /// The session's transaction in the store.
    pub(crate) fn txn(&mut self) -> Result<Arc<Txn>> {
        self.block.txn(&self.db.data, self.gucs.get().limits)
    }

    /// Lets the rows of an earlier statement be read on after a new one begins.
    pub(crate) fn keep_last(&mut self) -> Result<()> {
        if let Some(l) = self.last.take()
            && Arc::strong_count(&l.kept) > 1
        {
            let pin = l.txn.pin(l.view)?;
            l.kept.keep(pin);
        }
        Ok(())
    }

    /// Between messages, a transaction whose statements each see a snapshot of their own holds none.
    pub(crate) fn rest(&mut self) -> Result<()> {
        if !self.block.is_failed()
            && !self.block.one_snapshot()
            && let Some(txn) = self.block.begun().cloned()
        {
            self.keep_last()?;
            txn.statement()?;
        }
        Ok(())
    }

    fn plan(&mut self, text: Text<'_>, seen: &Seen) -> Result<Planned> {
        if let Text::Simple(_) = text {
            self.key.catalog_version = seen.catalog.version();
            follow(&mut self.key, self.gucs.get());
        }
        Ok(match text {
            Text::Simple(sql) => {
                let (d, catalog) = (self.gucs.get(), &self.sized(seen));
                let (key, env) = (&self.key, self.env());
                let hit = planning(sql, || {
                    if self.block.catalog.is_private() {
                        PlanCache::new(0).plan(catalog, &d.bind, key, sql, &env)
                    } else {
                        let plans = (&self.db.plans, self.common(&seen.catalog).map(|c| &**c));
                        PlanCache::plan_shared(plans, catalog, &d.bind, key, sql, &env)
                    }
                })?;
                Planned {
                    program: hit.plan.generic.program.clone(),
                    learn: hit.learner(),
                    params: hit.params.into(),
                    columns: Some(hit.plan),
                    held: None,
                }
            }
            Text::Explained(e, params) => Planned {
                program: self.plan_explained(e, seen)?.program.clone(),
                params: Arc::clone(params),
                learn: None,
                columns: None,
                held: None,
            },
            Text::Prepared(p, params) => {
                let mut p = p.lock().unwrap_or_else(PoisonError::into_inner);
                self.replan(&mut p, seen)?;
                let (program, literals) = p.prepared.program()?;
                Planned {
                    program: program.clone(),
                    params: if literals.is_empty() {
                        Arc::clone(params)
                    } else {
                        params.iter().chain(literals).cloned().collect()
                    },
                    columns: None,
                    learn: p.prepared.learner(),
                    held: Some(Arc::clone(&p.held)),
                }
            }
        })
    }

    /// Makes sure that `p` is planned for the catalog that is `seen`, and tables of about its sizes. A new plan that the session has no memory for
    /// leaves the statement as it was.
    pub(crate) fn replan(&self, p: &mut Plan, seen: &Seen) -> Result<()> {
        let (d, catalog) = (self.gucs.get(), &self.sized(seen));
        let bind = &d.bind;
        if p.prepared.stands(catalog, bind) {
            return Ok(());
        }
        let old = &p.prepared;
        match planning(old.text(), || old.replanned(catalog, bind, &self.env()))? {
            Some(prepared) => {
                // Shared at once: the old one leads to it.
                self.share(&prepared, &seen.catalog);
                match self.hold(prepared.bytes()).map(Arc::new) {
                    Ok(held) => *p = Plan { prepared, held },
                    // One that its runs asked for need not be.
                    Err(_) if old.is_valid(catalog, bind) => p.prepared.keep(catalog),
                    Err(e) => return Err(e),
                }
            }
            None => p.prepared.keep(catalog),
        }
        Ok(())
    }

    pub(crate) fn statement(&self, seen: &mut Seen, params: Arc<[Datum]>) -> Statement {
        Statement {
            node: Arc::clone(&self.node),
            tenure: Arc::clone(&self.tenure),
            stop: Arc::clone(&self.stop),
            txn: Arc::clone(&seen.txn),
            view: seen.view,
            one_snapshot: self.block.one_snapshot(),
            serializable: self.block.is_serializable(),
            ahead: seen.ahead.take().map(Arc::new),
            db: self.db.data.id(),
            catalog: Arc::clone(&seen.catalog),
            dated: self.block.catalog.dated(),
            data: Arc::clone(&self.db.data),
            spread: self.db.data.is_spread(),
            directory: self.gucs.directory(),
            style: self.gucs.get().style.clone(),
            params,
            now: self.block.now(),
            calls: Arc::clone(&self.calls),
            helpers: self.gucs.get().helpers,
            keeper: self.db.keeper.clone(),
            look: self.gucs.get().look,
            wait: self.node.settings.search_wait,
            covered: self.gucs.get().covered,
            budget: self.queries.clone(),
            learn: None,
            watch: None,
            changes: Vec::new(),
            locked: Locked::default(),
            course: Course::default(),
        }
    }

    /// Plans `text` and begins to run it: a write runs to its end.
    pub(crate) async fn start(&mut self, text: Text<'_>) -> Result<Rows> {
        let (mut seen, mut locked) = match self.lock_and_see(text).await? {
            Some(both) => both,
            None => (self.see().await?, Locked::default()),
        };
        let mut planned = self.plan(text, &seen)?;
        self.lock_for(text, &mut seen, &mut planned, &mut locked)
            .await?;
        // It is made where it stays: it is large, and every statement would pay for each move.
        let mut st = self.statement(&mut seen, Arc::clone(&planned.params));
        self.fit(&mut st, text, &planned, &mut locked);
        let mut ran = loop {
            if matches!(planned.program, Program::Read(_)) {
                break Ran::default();
            }
            // In its own room: a write's is eight times a read's, and every statement would carry it.
            let wrote = writes(&st, &planned.program, &seen.catalog, &mut self.list);
            let wrote = Box::pin(wrote).await;
            self.list.finish();
            match wrote {
                Ok(ran) => break ran,
                Err(e) if st.course.may_begin_again() => {
                    self.take_back();
                    let again = self.see().await?;
                    // All statements of this transaction see that catalog.
                    if again.catalog.version() == seen.catalog.version() {
                        return Err(e);
                    }
                    planned = self.plan(text, &again)?;
                    seen = again;
                    locked = std::mem::take(&mut st.locked);
                    self.lock_for(text, &mut seen, &mut planned, &mut locked)
                        .await?;
                    st = self.statement(&mut seen, Arc::clone(&planned.params));
                    self.fit(&mut st, text, &planned, &mut locked);
                }
                Err(e) => return Err(e),
            }
        };
        let main = match &planned.program {
            Program::With(w) => &w.main,
            main => main,
        };
        self.db.advice.ran(&planned.program, &ran);
        let kept = Arc::<Kept>::default();
        let mut after = std::mem::take(&mut ran.after);
        if let (Program::Write(w), false) = (main, after.is_empty()) {
            if w.returning.is_some() {
                kept.keep(seen.txn.pin(seen.view)?);
            }
            self.take_back();
            Box::pin(self.fire_all(std::mem::take(&mut after))).await?;
            self.lend();
        }
        let (query, tag) = match main {
            Program::Write(w) => {
                let count = w.returning.is_none().then_some(ran.count);
                (w.returning.clone(), Tag::Wrote(names(&w.kind).1, count))
            }
            Program::Read(q) => (Some(Arc::clone(q)), Tag::Sent),
            Program::With(_) => unreachable!("a statement has one WITH"),
        };
        let mut run = None;
        if let Some(q) = &query {
            let rows = ran.rows.unwrap_or_else(|| Written::new(&st));
            let run = run.insert(st.run(q, rows)?);
            if let Some(values) = &mut ran.values {
                run.swap_values(values);
            }
        }
        if let Some(run) = &mut run {
            run.start()?;
        }
        let last = Last {
            txn: seen.txn,
            view: seen.view,
            kept: Arc::clone(&kept),
        };
        let mut rows = Rows {
            fetches: run.is_some(),
            run: run.zip(query.map(|q| Pace::new(&q, &self.node))),
            batch: Batch::empty(),
            at: 0,
            rest: Default::default(),
            whole: !matches!(planned.program, Program::Read(_)),
            tag,
            sent: 0,
            style: st.style.clone(),
            budget: st.budget.clone(),
            columns: planned.columns,
            copy: None,
            fetching: None,
            _held: planned.held,
            kept: Some(kept),
        };
        if !after.is_empty() {
            // The rows that the query reads and locks are those from before a foreign key changes any.
            rows.run_out()?;
        }
        self.take_back();
        self.last = Some(last);
        if !after.is_empty() {
            Box::pin(self.fire_all(after)).await?;
        }
        Ok(rows)
    }

    /// Tells `st` what `planned` and its locks say of it, and lends it what the session keeps.
    fn fit(&mut self, st: &mut Statement, text: Text<'_>, planned: &Planned, locked: &mut Locked) {
        if let Some(learn) = &planned.learn
            && self.gucs.get().plan.feedback
        {
            let db = Arc::clone(&self.db);
            st.learn = Some((learn.clone(), Arc::new(move |t| db.sizes.last(t))));
        }
        if let Text::Explained(e, _) = text {
            st.watch = Some(Arc::clone(&e.watch));
        }
        if let Program::With(w) = &planned.program {
            st.changes = reached(&st.catalog, w.changes());
        }
        st.locked = std::mem::take(locked);
        self.lend();
    }

    /// Locks the tables that `planned` is known to write, or to lock rows of, and sees and plans it anew
    /// after that. Only the table lock keeps an index from being added that a write would not know of: the
    /// catalog that counts is the one seen after it is held. Then the row that it begins with is asked
    /// for, if that is in another group.
    async fn lock_for(
        &mut self,
        text: Text<'_>,
        seen: &mut Seen,
        planned: &mut Planned,
        locked: &mut Locked,
    ) -> Result<()> {
        while let Some((ids, mode, what)) =
            locked.next(&planned.program, &planned.params, &seen.catalog)
        {
            self.check_writable(what)?;
            let any = self.lock_tables(seen, &ids, mode).await?;
            for id in &ids {
                locked.add(locks::at(&seen.catalog, *id), mode);
            }
            if any {
                let again = self.see().await?;
                if again.catalog.version() != seen.catalog.version() {
                    *planned = self.plan(text, &again)?;
                }
                *seen = again;
            }
        }
        if self.db.data.is_spread() && seen.ahead.is_none() {
            seen.ahead = self
                .read_ahead(seen, &planned.program, &planned.params)
                .await?;
        }
        Ok(())
    }
}
