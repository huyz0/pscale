//! One client's session: the wire's messages as statements in transactions (`postgres.c`).

use std::collections::VecDeque;
use std::sync::{Arc, PoisonError};

use pscale_catalog::Building;
use pscale_exec::interrupt::Reason;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::session::Session as Calls;
use pscale_exec::types::Datum;
use pscale_sql::cache::CacheKey;
use pscale_sql::parse::{RawStmt, parse};
use pscale_sql::types::names_objects;
use pscale_sql::utility::{Utility, plain_execute, text_of, utility};
use pscale_wire::startup::Startup;
use pscale_wire::{CancelFlag, Format, Output, Params, PgError, Progress, Severity};

use crate::block::Block;
use crate::copy::Started;
use crate::cursor::Cursors;
use crate::dml;
use crate::error::{Result, fail};
use crate::guc::Gucs;
use crate::host::Lent;
use crate::named::Statements;
use crate::options::split_options;
use crate::params;
use crate::planning::planning;
use crate::portal::{Bound, Kind, Part, Plan, Portal, Run, Simple, Statement, is_plain};
use crate::rows::Sender;
use crate::run::{Last, Text};
use crate::service::{Open, Place, Shared, Tenure};
use crate::stop::{Deadline, Stop};

mod prepare;
mod wire;

/// A client's session.
pub struct Session {
    pub(crate) node: Arc<Shared>,
    pub(crate) tenure: Arc<Tenure>,
    pub(crate) db: Arc<Open>,
    pub(crate) gucs: Gucs,
    pub(crate) block: Block,
    /// What its volatile functions read.
    pub(crate) calls: Arc<Calls>,
    pub(crate) stop: Arc<Stop>,
    /// The plan cache's key, but for the catalog's version.
    pub(crate) key: CacheKey,
    pub(crate) last: Option<Last>,
    cancel: CancelFlag,
    deadline: Option<Deadline>,
    sender: Sender,
    /// Room for what its writes ask of the store.
    pub(crate) list: dml::List,
    pub(crate) statements: Statements,
    pub(crate) cursors: Cursors,
    /// What prepared statements, savepoints and settings of the client's own making may take.
    pub(crate) memory: MemoryBudget,
    /// What the rows may take that its cursors keep, and those of a `FETCH` that go out by and by.
    pub(crate) kept: MemoryBudget,
    /// What reading a literal or a parameter may take, as much as a query.
    reading: MemoryBudget,
    /// What its queries may take, that of its statement and those of open cursors and portals
    /// together.
    pub(crate) queries: MemoryBudget,
    _place: Place,
}

/// Adds `n` bytes to what the session keeps.
pub(crate) fn grow(held: &mut Reservation, n: usize) -> Result<()> {
    if held.grow(n).is_err() {
        let e = "The session's memory for statements, portals, cursors and savepoints is used up.";
        return Err(PgError::error(*b"53200", "out of memory")
            .with_detail(e)
            .into());
    }
    Ok(())
}

impl Session {
    pub(crate) fn new(
        place: Place,
        tenure: Arc<Tenure>,
        db: Arc<Open>,
        startup: &Startup,
        cancel: CancelFlag,
    ) -> Result<Self> {
        let node = place.node();
        let mut gucs = Gucs::new(&startup.database, &startup.user, node.max_connections());
        for (name, value) in &startup.params {
            if name == "options" {
                for (name, value) in split_options(value)? {
                    gucs.set_at_startup(&name, &value)?;
                }
            } else {
                gucs.set_at_startup(name, value)?;
            }
        }
        // Not of the pool: a session must be able to say COMMIT though queries use all of that.
        let memory = MemoryBudget::new(node.settings.session_memory);
        let kept = db.own.memory.budget(node.settings.session_memory);
        let reading = db.own.memory.budget(node.settings.query_memory);
        let queries = db.own.memory.budget(node.settings.query_memory);
        let stop = Arc::<Stop>::default();
        let asked = Arc::clone(&stop);
        cancel.on_cancel(move || asked.ask(Reason::Cancel));
        let lent = Arc::<Lent>::default();
        let d = gucs.get();
        Ok(Session {
            key: CacheKey {
                database: db.data.id(),
                catalog_version: 0,
                search_path: d.bind.search_path.clone(),
                role: 0,
                row_security: true,
                standard_conforming_strings: d.bind.standard_conforming_strings,
                plan: d.plan.clone(),
            },
            calls: node.calls(&startup.database, &db, &lent, &stop),
            node,
            tenure,
            gucs,
            block: Block::new(place.number(), db.keeper.clone(), Arc::clone(&lent)),
            db,
            _place: place,
            stop,
            last: None,
            cancel,
            deadline: None,
            sender: Sender::default(),
            list: dml::List::default(),
            statements: Statements::default(),
            cursors: Cursors::default(),
            memory,
            kept,
            reading,
            queries,
        })
    }

    /// `start_xact_command`: a statement, or a message that belongs to one, begins.
    fn enter(&mut self) -> Result<()> {
        let node = &self.node;
        self.block.enter(&self.gucs, self.calls.statement());
        // What was asked of an earlier statement or message is forgotten, but the time of a batch
        // runs on between its messages.
        self.stop.interrupt.clear();
        match (&self.deadline, self.gucs.get().statement_timeout) {
            (Some(d), _) if d.is_over() => return Err(Reason::Timeout.error().into()),
            (None, Some(t)) => self.deadline = Some(node.deadlines.arm(t, &self.stop)),
            _ => {}
        }
        if self.cancel.is_cancelled() {
            self.stop.ask(Reason::Cancel);
        }
        Ok(())
    }

    pub(crate) fn notify(&self, notices: &[PgError], out: &mut Output<'_>) {
        let d = self.gucs.get();
        for n in notices {
            let shown = if n.severity == Severity::Notice {
                d.notices
            } else {
                d.warnings
            };
            if shown {
                out.notice(n);
            }
        }
    }

    /// Reserves `n` bytes of what the session may keep.
    pub(crate) fn hold(&self, n: usize) -> Result<Reservation> {
        let mut held = self.memory.reservation();
        grow(&mut held, n)?;
        Ok(held)
    }

    /// What building an index may use.
    pub(crate) fn building(&self) -> Building<'_> {
        Building {
            memory: &self.queries,
            style: &self.gucs.get().style,
        }
    }

    /// What reading a literal or a parameter depends on.
    pub(crate) fn env(&self) -> Env<'_> {
        Env {
            style: &self.gucs.get().style,
            now: Some(self.block.now()),
            budget: Some(&self.reading),
            session: Some(&self.calls),
            ..Env::default()
        }
    }

    /// Splits a simple query into its statements.
    fn split(&self, sql: &str) -> Result<VecDeque<Part>> {
        if !self.block.is_failed() && is_plain(sql) {
            return Ok(VecDeque::from([Part {
                text: 0..sql.len(),
                command: Ok(None),
            }]));
        }
        let strings = self.gucs.get().bind.standard_conforming_strings;
        if let Some(e) = plain_execute(sql, strings) {
            return Ok(VecDeque::from([Part {
                text: 0..sql.len(),
                command: Ok(Some(Utility::Execute(Box::new(e)))),
            }]));
        }
        let part = |raw: &RawStmt| {
            let text = text_of(sql, raw);
            let at = text.as_ptr() as usize - sql.as_ptr() as usize;
            Part {
                text: at..at + text.len(),
                command: utility(raw, sql),
            }
        };
        Ok(planning(sql, || parse(sql, strings))?
            .iter()
            .map(part)
            .collect())
    }

    /// Runs a simple query one batch further.
    async fn next_simple(&mut self, q: &mut Simple, out: &mut Output<'_>) -> Result<Progress> {
        if q.rows.is_none() {
            let Some(part) = q.rest.pop_front() else {
                // Only a query with no statement at all comes here.
                out.empty();
                return Ok(Progress::Done);
            };
            let text = &q.sql[part.text.clone()];
            let command = part.command;
            if !matches!(&command, Ok(Some(u)) if u.ends_failed_block()) {
                self.block.check_failed()?;
            }
            let command = command?;
            self.enter()?;
            if !q.rest.is_empty() || part.text.start > 0 {
                self.block.share();
            }
            let rows = match &command {
                Some(Utility::Copy(c)) => match self.copy(c, out).await? {
                    Started::Out(rows) => *rows,
                    Started::In(copy) => {
                        q.copy = Some(copy);
                        return Ok(Progress::CopyIn);
                    }
                },
                Some(u) => {
                    let mut notices = Vec::new();
                    let rows = self.command(u, &mut notices).await;
                    self.notify(&notices, out);
                    let rows = rows?;
                    if rows.is_binary() {
                        out.binary();
                    }
                    if let Some(f) = self.fields(u) {
                        out.fields(&f);
                    }
                    rows
                }
                None => {
                    let before = &q.sql[..part.text.start];
                    let rows = self.start(Text::Simple(text)).await;
                    rows.map_err(|e| e.shifted(before))?
                }
            };
            rows.describe(out);
            q.rows = Some(rows);
        }
        let Some(rows) = &mut q.rows else {
            return Ok(Progress::Done);
        };
        self.lend();
        let formats: &[Format] = match rows.is_binary() {
            true => {
                out.binary();
                &[Format::Binary]
            }
            false => &[],
        };
        let to = (&mut self.sender, &mut self.cursors);
        let more = rows.send(u64::MAX, formats, to, out)?;
        self.take_back();
        if more {
            return Ok(Progress::More);
        }
        // Its transaction ends before the client is told that it is done.
        let last = q.rest.is_empty();
        if last {
            self.end_batch().await?;
        }
        self.deadline = None;
        rows.complete(out);
        q.rows = None;
        Ok(if last { Progress::Done } else { Progress::More })
    }

    /// Refuses `p` in a failed block, or as it begins with the time of its batch used up: both leave
    /// it as it is.
    fn may_run(&mut self, p: &Bound, begins: bool) -> Result<()> {
        let ends = matches!(p.statement.kind(), Kind::Command(u, _) if u.ends_failed_block())
            && !self.block.has_lost(p.mark);
        if !ends && !matches!(p.statement.kind(), Kind::Empty(_)) {
            self.block.check_failed()?;
        }
        match begins {
            true => {
                self.calls.begin();
                self.enter()
            }
            false => Ok(()),
        }
    }

    async fn next_bound(
        &mut self,
        p: &mut Bound,
        max: u64,
        begins: bool,
        out: &mut Output<'_>,
    ) -> Result<Progress> {
        if !begins {
            self.enter()?;
        }
        if p.rows.is_none() {
            if p.done {
                let e = format!("portal \"{}\" cannot be run", p.name);
                return fail(b"55000", e);
            }
            let rows = match p.statement.kind() {
                Kind::Empty(_) => {
                    out.empty();
                    return Ok(Progress::Done);
                }
                Kind::Command(Utility::Copy(c), _) => match self.copy(c, out).await? {
                    Started::Out(rows) => *rows,
                    Started::In(copy) => {
                        p.copy = Some(copy);
                        return Ok(Progress::CopyIn);
                    }
                },
                Kind::Command(u, _) => {
                    let mut notices = Vec::new();
                    let rows = self.command(u, &mut notices).await;
                    self.notify(&notices, out);
                    rows?
                }
                Kind::Planned(q) => self.start(Text::Prepared(q, &p.params)).await?,
                Kind::Declared(d, query) => {
                    let plan = query.kind().plan();
                    let given = plan.map(|plan| Text::Prepared(plan, &p.params));
                    Box::pin(self.declare(d, given)).await?
                }
                Kind::Filled(c, query) => {
                    let types = query.kind().plan().map(Plan::types).unwrap_or_default();
                    let mut notices = Vec::new();
                    let given = (&types[..], &p.params[..]);
                    let rows = Box::pin(self.create_as(c, given, &mut notices)).await;
                    self.notify(&notices, out);
                    rows?
                }
                Kind::Explained(e, query) => {
                    let given = query.kind().plan().map(|plan| (plan, &p.params));
                    Box::pin(self.explain(e, given)).await?
                }
            };
            p.rows = Some(rows);
        } else if self.block.outdated {
            // It goes on after a definition: what it calls finds sequences as they are now.
            self.see().await?;
        }
        let Some(rows) = &mut p.rows else {
            return Ok(Progress::Done);
        };
        let max = if rows.can_stop() { max } else { u64::MAX };
        self.lend();
        if max < u64::MAX {
            rows.run_out()?;
        }
        let to = (&mut self.sender, &mut self.cursors);
        let more = rows.send(max, &p.formats, to, out)?;
        self.take_back();
        if more {
            if out.rows() == max {
                rows.suspend(out);
                self.deadline = None;
                return Ok(Progress::Done);
            }
            return Ok(Progress::More);
        }
        rows.complete(out);
        self.deadline = None;
        if !rows.has_rows() {
            p.done = true;
            p.rows = None;
        }
        Ok(Progress::Done)
    }

    async fn bind_portal(
        &mut self,
        st: &Statement,
        given: Params<'_>,
        formats: &[Format],
    ) -> Result<Portal> {
        let ends = matches!(st.kind(), Kind::Command(u, _) if u.ends_failed_block());
        if !ends {
            self.block.check_failed()?;
        }
        self.enter()?;
        let sent: usize = given.iter().map(|p| p.value.map_or(0, <[u8]>::len)).sum();
        let each = given.len() * size_of::<Datum>() + size_of_val(formats);
        let mut bound = Bound {
            _held: self.hold(size_of::<Bound>() + sent + each)?,
            name: given.portal().into(),
            statement: st.clone(),
            mark: self.block.mark(),
            params: Arc::default(),
            formats: formats.to_vec(),
            rows: None,
            copy: None,
            done: false,
        };
        if let Some(q) = st.kind().plan() {
            let named = {
                let q = q.lock().unwrap_or_else(PoisonError::into_inner);
                q.prepared.params().iter().any(|t| names_objects(t.oid))
            };
            // Names are looked up in the catalog of now, not in the last statement's.
            if named {
                self.see().await?;
            }
            let writes = {
                let q = q.lock().unwrap_or_else(PoisonError::into_inner);
                let env = self.env();
                bound.params = params::decode(given, q.prepared.params(), &env)?.into();
                q.prepared.writes() || !matches!(st.kind(), Kind::Planned(_))
            };
            // A query sees what is there now, a write what is there when it runs (`PortalStart`).
            if !writes {
                let rows = self.start(Text::Prepared(q, &bound.params)).await?;
                bound.rows = Some(rows);
            }
        }
        Ok(Portal(Run::Bound(Box::new(bound))))
    }

    async fn end_batch(&mut self) -> Result<()> {
        self.deadline = None;
        if self.block.ends_itself() {
            self.settle().await?;
            return self.finish().await;
        }
        self.rest()
    }
}
