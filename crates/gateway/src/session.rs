//! One client's session: the wire's messages as statements in transactions (`postgres.c`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pscale_exec::interrupt::Reason;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::session::Session as Calls;
use pscale_exec::types::Datum;
use pscale_sql::cache::{CacheKey, PlanCache, Prepared};
use pscale_sql::parse::{RawStmt, parse};
use pscale_sql::types::{SqlType, names_objects};
use pscale_sql::utility::{Utility, text_of, utility};
use pscale_sql::{Catalog, SqlError, SqlState};
use pscale_wire::startup::Startup;
use pscale_wire::{CancelFlag, Format, Output, Params, PgError, Progress, Severity, StatementDesc};

use crate::block::Block;
use crate::command;
use crate::dml;
use crate::error::{Result, fail};
use crate::guc::{Gucs, follow};
use crate::host::Lent;
use crate::options::split_options;
use crate::params;
use crate::planning::planning;
use crate::portal::{Bound, Kind, Part, Plan, Portal, Run, Simple, Statement, is_plain};
use crate::rows::{Sender, fields};
use crate::run::{Last, Text};
use crate::service::{Open, Place, Shared, Tenure};
use crate::stop::{Deadline, Stop};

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
    /// `DISCARD ALL` or `DEALLOCATE ALL` ran.
    pub(crate) dropped: bool,
    /// What prepared statements, savepoints and settings of the client's own making may take.
    pub(crate) memory: MemoryBudget,
    /// What reading a literal or a parameter may take, as much as a query.
    reading: MemoryBudget,
    _place: Place,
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
        let memory = MemoryBudget::new(node.settings.session_memory);
        let reading = MemoryBudget::new(node.settings.query_memory);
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
            dropped: false,
            memory,
            reading,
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

    fn notify(&self, notices: &[PgError], out: &mut Output<'_>) {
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
        if held.grow(n).is_err() {
            let e = PgError::error(*b"53200", "out of memory").with_detail(format!(
                "The session's {} bytes for statements, portals and savepoints are used up.",
                self.memory.limit()
            ));
            return Err(e.into());
        }
        Ok(held)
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
            let command = part.command?;
            if !command.as_ref().is_some_and(Utility::ends_failed_block) {
                self.block.check_failed()?;
            }
            self.enter()?;
            if !q.rest.is_empty() || part.text.start > 0 {
                self.block.share();
            }
            let rows = match &command {
                Some(u) => {
                    let mut notices = Vec::new();
                    let rows = self.command(u, &mut notices).await;
                    self.notify(&notices, out);
                    let rows = rows?;
                    if let Some(f) = command::fields(u) {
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
        let more = rows.send(u64::MAX, &[], &mut self.sender, out)?;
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

    async fn next_bound(
        &mut self,
        p: &mut Bound,
        max: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress> {
        let ends = matches!(p.statement.kind(), Kind::Command(u, _) if u.ends_failed_block())
            && !self.block.has_lost(p.mark);
        if !ends && !matches!(p.statement.kind(), Kind::Empty(_)) {
            self.block.check_failed()?;
        }
        if out.rows() == 0 {
            self.calls.begin();
        }
        self.enter()?;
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
                Kind::Command(u, _) => {
                    let mut notices = Vec::new();
                    let rows = self.command(u, &mut notices).await;
                    self.notify(&notices, out);
                    rows?
                }
                Kind::Planned(q) => self.start(Text::Prepared(q, &p.params)).await?,
            };
            p.rows = Some(rows);
        } else if self.block.outdated {
            // It goes on after a definition: what it calls finds sequences as they are now.
            self.see().await?;
        }
        let Some(rows) = &mut p.rows else {
            return Ok(Progress::Done);
        };
        self.lend();
        let more = rows.send(max, &p.formats, &mut self.sender, out)?;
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

    async fn prepare(&mut self, sql: &str, types: &[u32]) -> Result<(Statement, StatementDesc)> {
        let types: Vec<SqlType> = types.iter().map(|t| SqlType::new(*t)).collect();
        if let Some(st) = self.prepare_again(sql, &types).await? {
            return Ok(st);
        }
        let strings = self.gucs.get().bind.standard_conforming_strings;
        let all = planning(sql, || parse(sql, strings))?;
        let raw = match all.as_slice() {
            [] => {
                let held = self.hold(512 + sql.len())?;
                return Ok((Statement::new(Kind::Empty(held)), StatementDesc::default()));
            }
            [one] => one,
            _ => {
                let e = "cannot insert multiple commands into a prepared statement";
                return Err(SqlError::new(SqlState::SYNTAX_ERROR, e).into());
            }
        };
        if let Some(u) = utility(raw, sql)? {
            if !u.ends_failed_block() {
                self.block.check_failed()?;
            }
            let desc = StatementDesc {
                params: types.iter().map(|t| t.oid).collect(),
                fields: command::fields(&u),
            };
            let held = self.hold(512 + 4 * sql.len())?;
            return Ok((Statement::new(Kind::Command(u, held)), desc));
        }
        self.block.check_failed()?;
        self.enter()?;
        let seen = self.see().await?;
        let version = seen.catalog.version();
        let shared = !self.block.catalog.is_private();
        if shared && version != self.key.catalog_version {
            // This session's first statement, or the first after a change of the catalog.
            self.key.catalog_version = version;
            let found = self.plans().prepared(&self.key, sql, &types);
            if let Some(found) = found {
                let p = found.prepare(&self.env())?;
                return self.planned(p);
            }
        }
        let d = self.gucs.get();
        let env = self.env();
        let p = planning(sql, || {
            Prepared::new(&self.sized(&seen), &d.bind, &d.plan, sql, &types, &env)
        })?;
        if shared {
            follow(&mut self.key, d);
            self.key.catalog_version = version;
            self.plans().keep_prepared(&self.key, &p);
        }
        self.planned(p)
    }

    fn plans(&self) -> MutexGuard<'_, PlanCache> {
        self.db.plans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives a statement that was planned again to the sessions that prepare it later.
    pub(crate) fn share(&self, p: &Prepared) {
        if !self.block.catalog.is_private() {
            let mut key = self.key.clone();
            follow(&mut key, self.gucs.get());
            key.catalog_version = p.version();
            self.plans().keep_prepared(&key, p);
        }
    }

    /// The statement `sql` if a session has prepared it before and nothing it depends on has
    /// changed.
    async fn prepare_again(
        &mut self,
        sql: &str,
        types: &[SqlType],
    ) -> Result<Option<(Statement, StatementDesc)>> {
        if self.block.catalog.is_private() {
            return Ok(None);
        }
        follow(&mut self.key, self.gucs.get());
        // The version that this session's last statement saw: likely the one there still is.
        let Some(found) = self.plans().prepared(&self.key, sql, types) else {
            return Ok(None);
        };
        self.block.check_failed()?;
        self.enter()?;
        let seen = self.see().await?;
        if seen.catalog.version() != self.key.catalog_version {
            return Ok(None);
        }
        let p = found.prepare(&self.env())?;
        self.planned(p).map(Some)
    }

    fn planned(&self, p: Prepared) -> Result<(Statement, StatementDesc)> {
        let desc = describe(&p);
        let plan = Plan {
            held: Arc::new(self.hold(p.bytes())?),
            prepared: p,
        };
        Ok((Statement::new(Kind::Planned(Mutex::new(plan))), desc))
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
            done: false,
        };
        if let Kind::Planned(q) = st.kind() {
            let named = {
                let q = q.lock().unwrap_or_else(PoisonError::into_inner);
                q.prepared.params().iter().any(|t| names_objects(t.oid))
            };
            // Names are looked up in the catalog of now, not in the last statement's.
            if named {
                self.see().await?;
            }
            let reads = {
                let q = q.lock().unwrap_or_else(PoisonError::into_inner);
                let env = self.env();
                bound.params = params::decode(given, q.prepared.params(), &env)?.into();
                q.prepared.reads()
            };
            // A query sees what is there now, a write what is there when it runs (`PortalStart`).
            if reads {
                let rows = self.start(Text::Prepared(q, &bound.params)).await?;
                bound.rows = Some(rows);
            }
        }
        Ok(Portal(Run::Bound(Box::new(bound))))
    }

    async fn end_batch(&mut self) -> Result<()> {
        self.deadline = None;
        if self.block.ends_itself() {
            self.block.finish(&self.db.data, &mut self.gucs).await?;
            return Ok(());
        }
        self.rest()
    }

    async fn recheck(&mut self, st: &Statement) -> Result<Option<StatementDesc>> {
        let Kind::Planned(q) = st.kind() else {
            return Ok(None);
        };
        self.enter()?;
        let seen = self.see().await?;
        let mut q = q.lock().unwrap_or_else(PoisonError::into_inner);
        self.replan(&mut q, &seen)?;
        Ok(None)
    }
}

fn describe(p: &Prepared) -> StatementDesc {
    StatementDesc {
        params: p.params().iter().map(|t| t.oid).collect(),
        fields: (!p.columns().is_empty() || p.reads()).then(|| fields(p.columns())),
    }
}
