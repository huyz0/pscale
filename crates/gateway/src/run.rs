//! Planning a statement on the catalog its view sees, and running it.

use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_catalog::{Snapshot, Table};
use pscale_exec::batch::Batch;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::ops::{Helpers, Ready, Run, Settings};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::session::Session as Calls;
use pscale_exec::types::Datum;
use pscale_sql::cache::{CacheKey, Cached, PlanCache};
use pscale_sql::plan::Program;
use pscale_sql::plan::program::{Write, WriteKind};
use pscale_sql::{Catalog, SqlError};
use pscale_store::{Pin, Txn, blocking};
use pscale_txn::{LockMode, View};
use pscale_wire::{Format, Output};

use crate::ahead::{self, Ahead};
use crate::dml;
use crate::error::{Failure, Result, fail};
use crate::guc::Derived;
use crate::pace::Pace;
use crate::portal::Plan;
use crate::rows::{Sender, fields};
use crate::search::Keeper;
use crate::see::Seen;
use crate::service::{Shared, Tenure};
use crate::session::Session;
use crate::source::Reader;
use crate::stop::Stop;
use crate::written::Written;

/// The statement a plan is asked for.
#[derive(Clone, Copy)]
pub(crate) enum Text<'a> {
    /// A simple query's text.
    Simple(&'a str),
    /// A prepared one with its parameters.
    Prepared(&'a Mutex<Plan>, &'a Arc<[Datum]>),
}

struct Planned {
    program: Program,
    params: Arc<[Datum]>,
    /// The result columns, for a simple query.
    columns: Option<Arc<Cached>>,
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
    ahead: Option<Arc<Ahead>>,
    pub(crate) db: u64,
    /// Where its tables are, if they may lie in several groups.
    places: Option<Arc<Snapshot>>,
    pub(crate) style: Style,
    params: Arc<[Datum]>,
    now: i64,
    calls: Arc<Calls>,
    /// `max_parallel_workers_per_gather`.
    helpers: usize,
    keeper: Option<Arc<Keeper>>,
    /// `hnsw.ef_search`.
    depth: usize,
    /// `enable_indexonlyscan`.
    covered: bool,
    /// What its queries and the rows it keeps may take together.
    pub(crate) budget: MemoryBudget,
}

impl Statement {
    /// `query`, ready to be read from; `rows` are those a changed or written row's query reads.
    pub(crate) fn run(&self, query: &Arc<Ready>, rows: Written) -> Result<Run> {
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
        };
        let source = Reader {
            txn: Arc::clone(&self.txn),
            stop: Arc::clone(&self.stop),
            view: self.view,
            db: self.db,
            ahead: self.ahead.clone(),
            places: self.places.clone(),
            budget: self.budget.clone(),
            rows: Arc::new(rows),
            keeper: self.keeper.clone(),
            depth: self.depth,
            covered: self.covered,
        };
        Ok(Run::new(Arc::clone(query), settings, Arc::new(source))?)
    }
}

/// Parses or plans `text`; one so long that it takes a while moves the other sessions' tasks off
/// the thread first.
pub(crate) fn planning<T>(text: &str, f: impl FnOnce() -> T) -> T {
    if text.len() > 16 << 10 {
        blocking(f)
    } else {
        f()
    }
}

/// Makes `key`, but for its catalog version, what `settings` say.
pub(crate) fn follow(key: &mut CacheKey, settings: &Derived) {
    if key.search_path != settings.bind.search_path {
        key.search_path.clone_from(&settings.bind.search_path);
    }
    key.standard_conforming_strings = settings.bind.standard_conforming_strings;
    if key.plan != settings.plan {
        key.plan = settings.plan.clone();
    }
}

/// What a statement answers when its rows are sent.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Tag {
    /// `SELECT` and how many rows this `Execute` sent.
    Sent,
    /// A write and how many rows it wrote, or none if it returns them: then those sent count.
    Wrote(&'static str, Option<u64>),
    /// A command, which counts nothing.
    Plain(&'static str),
}

/// A statement's rows on their way to the client.
pub(crate) struct Rows {
    run: Option<(Run, Pace)>,
    fetches: bool,
    batch: Batch,
    at: usize,
    pub(crate) tag: Tag,
    /// Rows sent by this `Execute`.
    sent: u64,
    style: Style,
    /// What its query takes counts here.
    budget: MemoryBudget,
    columns: Option<Arc<Cached>>,
    /// The plan it runs, even when the statement has another by now.
    _held: Option<Arc<Reservation>>,
    /// Keeps what the statement sees once another begins, until its last row is read.
    kept: Option<Arc<Kept>>,
}

/// Set by the statement after, if this one's rows are still wanted.
#[derive(Default)]
pub(crate) struct Kept(Mutex<Option<Pin>>);

/// The newest statement whose rows may be read on.
pub(crate) struct Last {
    txn: Arc<Txn>,
    view: View,
    kept: Arc<Kept>,
}

impl Rows {
    /// Rows in memory, which `tag` follows.
    pub(crate) fn kept(batch: Batch, tag: Tag) -> Self {
        Rows {
            run: None,
            fetches: batch.rows() > 0,
            batch,
            at: 0,
            tag,
            sent: 0,
            style: Style::default(),
            // Its rows are there already.
            budget: MemoryBudget::new(usize::MAX),
            columns: None,
            _held: None,
            kept: None,
        }
    }

    /// Whether it answers with rows, so that an `Execute` past their end only sends none.
    pub(crate) fn has_rows(&self) -> bool {
        self.fetches
    }

    /// `RowDescription`, for a simple query.
    pub(crate) fn describe(&self, out: &mut Output<'_>) {
        if let Some(c) = &self.columns
            && (!c.columns.is_empty() || matches!(self.tag, Tag::Sent))
        {
            out.fields(&fields(&c.columns));
        }
    }

    /// Sends the next rows, at most a batch and at most `max`; false once none are left.
    pub(crate) fn send(
        &mut self,
        max: u64,
        formats: &[Format],
        sender: &mut Sender,
        out: &mut Output<'_>,
    ) -> Result<bool> {
        while self.at == self.batch.rows() {
            let Some((run, pace)) = &mut self.run else {
                return Ok(false);
            };
            self.at = 0;
            if !pace.step(run, &mut self.batch)? {
                self.run = None;
                self.kept = None;
                self.batch = Batch::empty();
                return Ok(false);
            }
        }
        let left = self.batch.rows() - self.at;
        let n = usize::try_from(max).map_or(left, |max| max.min(left));
        let rows = (self.at, n);
        sender.send(&self.batch, rows, &self.style, formats, &self.budget, out)?;
        self.at += n;
        self.sent += n as u64;
        Ok(true)
    }

    /// `CommandComplete`.
    pub(crate) fn complete(&mut self, out: &mut Output<'_>) {
        let sent = std::mem::take(&mut self.sent);
        match self.tag {
            Tag::Sent => out.complete("SELECT", Some(sent)),
            Tag::Wrote(tag, n) => out.complete(tag, Some(n.unwrap_or(sent))),
            Tag::Plain(tag) => out.complete(tag, None),
        }
    }

    /// `PortalSuspended`.
    pub(crate) fn suspend(&mut self, out: &mut Output<'_>) {
        if let Some((run, _)) = &mut self.run {
            run.rest();
        }
        self.sent = 0;
        out.suspended();
    }
}

/// The name of a write in its errors, and its tag.
fn names(kind: &WriteKind) -> (&'static str, &'static str) {
    match kind {
        WriteKind::Insert => ("INSERT", "INSERT 0"),
        WriteKind::Update(_) => ("UPDATE", "UPDATE"),
        WriteKind::Delete => ("DELETE", "DELETE"),
    }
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
            *l.kept.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(pin);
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
                        PlanCache::plan_shared(&self.db.plans, catalog, &d.bind, key, sql, &env)
                    }
                })?;
                Planned {
                    program: hit.plan.generic.program.clone(),
                    params: hit.params.into(),
                    columns: Some(hit.plan),
                    held: None,
                }
            }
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
                let held = Arc::new(self.hold(prepared.bytes())?);
                self.share(&prepared);
                *p = Plan { prepared, held };
            }
            None => p.prepared.keep(catalog),
        }
        Ok(())
    }

    fn statement(&self, seen: &mut Seen, params: Arc<[Datum]>) -> Statement {
        Statement {
            node: Arc::clone(&self.node),
            tenure: Arc::clone(&self.tenure),
            stop: Arc::clone(&self.stop),
            txn: Arc::clone(&seen.txn),
            view: seen.view,
            ahead: seen.ahead.take().map(Arc::new),
            db: self.db.data.id(),
            places: { self.db.data.is_spread() }.then(|| Arc::clone(&seen.catalog)),
            style: self.gucs.get().style.clone(),
            params,
            now: self.block.now(),
            calls: Arc::clone(&self.calls),
            helpers: self.gucs.get().helpers,
            keeper: self.db.keeper.clone(),
            depth: self.gucs.get().depth,
            covered: self.gucs.get().covered,
            budget: MemoryBudget::new(self.node.settings.query_memory),
        }
    }

    /// Plans `text` and begins to run it: a write runs to its end.
    pub(crate) async fn start(&mut self, text: Text<'_>) -> Result<Rows> {
        let (mut seen, mut locked) = match self.lock_and_see(text).await? {
            Some((seen, id)) => (seen, Some(id)),
            None => (self.see().await?, None),
        };
        let mut planned = self.plan(text, &seen)?;
        // Only the table lock keeps an index from being added that this write would not know of:
        // the catalog that counts is the one seen after it is held.
        while let Program::Write(w) = &planned.program
            && locked != Some(w.table.id)
        {
            let (what, _) = names(&w.kind);
            self.check_writable(what)?;
            let id = w.table.id;
            let table = table_of(&seen.catalog, id)?;
            let table = (id as u32, table.group);
            let lock = self.db.data.lock_table(&seen.txn, table, LockMode::Share);
            self.stop.unless(pin!(lock)).await?;
            locked = Some(id);
            let again = self.see().await?;
            if again.catalog.version() != seen.catalog.version() {
                planned = self.plan(text, &again)?;
            }
            seen = again;
        }
        if self.db.data.is_spread() && seen.ahead.is_none() {
            seen.ahead = self.read_ahead(&seen, &planned).await?;
        }
        let st = self.statement(&mut seen, planned.params);
        self.lend();
        let (query, tag, rows) = match &planned.program {
            Program::Read(q) => (Some(Arc::clone(q)), Tag::Sent, None),
            Program::Write(w) => {
                // In its own room: a write's is eight times a read's, and every statement would carry it.
                let wrote = Box::pin(write(&st, w, &seen.catalog, &mut self.list)).await;
                self.list.finish();
                let (count, written) = wrote?;
                let count = w.returning.is_none().then_some(count);
                let tag = Tag::Wrote(names(&w.kind).1, count);
                (w.returning.clone(), tag, written)
            }
        };
        let mut run = match (&query, rows) {
            (Some(q), Some((rows, mut source))) => {
                let mut run = st.run(q, rows)?;
                run.swap_values(&mut source);
                Some(run)
            }
            (Some(q), None) => Some(st.run(q, Written::new(&st))?),
            (None, _) => None,
        };
        if let Some(run) = &mut run {
            run.start()?;
        }
        self.take_back();
        let kept = Arc::<Kept>::default();
        self.last = Some(Last {
            txn: seen.txn,
            view: seen.view,
            kept: Arc::clone(&kept),
        });
        Ok(Rows {
            fetches: run.is_some(),
            run: run.zip(query.map(|q| Pace::new(&q, &self.node))),
            batch: Batch::empty(),
            at: 0,
            tag,
            sent: 0,
            style: st.style.clone(),
            budget: st.budget.clone(),
            columns: planned.columns,
            _held: planned.held,
            kept: Some(kept),
        })
    }

    /// The one row that `planned` begins with, if it lies in another group than the transaction.
    async fn read_ahead(&self, seen: &Seen, planned: &Planned) -> Result<Option<Ahead>> {
        let param = |n: usize| planned.params.get(n.checked_sub(1)?).cloned();
        let root = ahead::root(&planned.program);
        let Some((table, key)) = ahead::key_of(self.db.data.id(), root, param) else {
            return Ok(None);
        };
        let group = seen.catalog.by_id(table as u32).map(|t| t.group);
        let Some(group) = group.filter(|g| *g != self.db.data.home()) else {
            return Ok(None);
        };
        let read = Box::pin(async {
            let at = seen.txn.at(group).await?;
            let row = at.read(seen.view, &key, |v| v.map(<[u8]>::to_vec)).await;
            row.map_err(Failure::from)
        });
        let row = self.stop.unless(pin!(read)).await?;
        Ok(Some(Ahead { key, row }))
    }

    /// `PreventCommandIfReadOnly`.
    pub(crate) fn check_writable(&self, what: &str) -> Result<()> {
        if !self.block.modes().read_only {
            return Ok(());
        }
        fail(
            b"25006",
            format!("cannot execute {what} in a read-only transaction"),
        )
    }
}

async fn write(
    st: &Statement,
    w: &Write,
    catalog: &Snapshot,
    list: &mut dml::List,
) -> Result<(u64, Option<(Written, Run)>)> {
    dml::write(st, w, table_of(catalog, w.table.id)?, list).await
}

/// The table `id` of a write.
fn table_of(catalog: &Snapshot, id: u64) -> Result<&Table> {
    let table = u32::try_from(id).ok().and_then(|id| catalog.by_id(id));
    let e = "a write to a table not in the catalog";
    Ok(table.ok_or_else(|| SqlError::internal(e))?)
}
