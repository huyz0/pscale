//! One client's session: the wire's messages as statements in transactions (`postgres.c`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::interrupt::Reason;
use pscale_exec::memory::{MemoryBudget, Reservation};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::session::Session as Calls;
use pscale_exec::types::Datum;
use pscale_sql::cache::{CacheKey, Prepared};
use pscale_sql::parse::{RawStmt, parse};
use pscale_sql::types::SqlType;
use pscale_sql::utility::{Utility, text_of, utility};
use pscale_sql::{SqlError, SqlState};
use pscale_wire::startup::Startup;
use pscale_wire::{
    Block as Resumed, CancelFlag, Format, Output, Params, PgError, Progress, Severity,
    StatementDesc, TxStatus,
};

use crate::block::Block;
use crate::command;
use crate::dml;
use crate::error::{Failure, Result, fail};
use crate::guc::Gucs;
use crate::host::Lent;
use crate::options::split_options;
use crate::params;
use crate::portal::{Bound, Kind, Part, Plan, Portal, Run, Simple, Statement, is_plain};
use crate::rows::{Sender, fields};
use crate::run::{Last, Text, planning};
use crate::service::{Open, Place, Shared, Tenure};
use crate::stop::{Deadline, Stop};

/// A client's session.
pub struct Session {
    pub(crate) node: Arc<Shared>,
    pub(crate) tenure: Arc<Tenure>,
    pub(crate) db: Arc<Open>,
    pub(crate) gucs: Gucs,
    pub(crate) block: Block,
    /// What its volatile functions read.
    pub(crate) calls: Arc<Calls>,
    /// The settings as its running query sees and sets them.
    pub(crate) lent: Arc<Lent>,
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
        let mut gucs = Gucs::new(&startup.user, node.max_connections());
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
            calls: node.calls(&startup.database, &lent, &stop),
            lent,
            node,
            tenure,
            db,
            gucs,
            block: Block::new(place.number()),
            _place: place,
            stop,
            last: None,
            cancel,
            deadline: None,
            sender: Sender::default(),
            list: dml::List::default(),
            dropped: false,
            memory,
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
        if !ends && !matches!(p.statement.kind(), Kind::Empty) {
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
                Kind::Empty => {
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
        let strings = self.gucs.get().bind.standard_conforming_strings;
        let all = planning(sql, || parse(sql, strings))?;
        let raw = match all.as_slice() {
            [] => {
                return Ok((Statement::new(Kind::Empty), StatementDesc::default()));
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
                params: types.to_vec(),
                fields: command::fields(&u),
            };
            let held = self.hold(512 + 4 * sql.len())?;
            return Ok((Statement::new(Kind::Command(u, held)), desc));
        }
        self.block.check_failed()?;
        self.enter()?;
        let seen = self.see().await?;
        let d = self.gucs.get();
        let types: Vec<SqlType> = types.iter().map(|t| SqlType::new(*t)).collect();
        let env = self.env();
        let p = planning(sql, || {
            Prepared::new(&*seen.catalog, &d.bind, &d.plan, sql, &types, &env)
        })?;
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
            self.block.finish(&mut self.gucs).await?;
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
        self.replan(&mut q, &seen.catalog)?;
        Ok(None)
    }
}

fn describe(p: &Prepared) -> StatementDesc {
    StatementDesc {
        params: p.params().iter().map(|t| t.oid).collect(),
        fields: (!p.columns().is_empty() || p.reads()).then(|| fields(p.columns())),
    }
}

type Answer<T> = std::result::Result<T, PgError>;

impl pscale_wire::Session for Session {
    type Statement = Statement;
    type Portal = Portal;

    fn parameter_status(&self, report: &mut dyn FnMut(&str, &str)) {
        self.gucs.report_all(report);
    }

    fn changed_parameters(&mut self, report: &mut dyn FnMut(&str, &str)) {
        self.gucs.report_changes(report);
    }

    fn tx_status(&self) -> TxStatus {
        self.block.status()
    }

    async fn query(&mut self, sql: &str) -> Answer<Portal> {
        self.calls.begin();
        Ok(Portal(Run::Simple(Box::new(Simple {
            rest: self.split(sql)?,
            sql: sql.into(),
            rows: None,
        }))))
    }

    async fn parse(&mut self, sql: &str, types: &[u32]) -> Answer<(Statement, StatementDesc)> {
        self.calls.begin();
        Ok(self.prepare(sql, types).await?)
    }

    async fn bind(
        &mut self,
        statement: &Statement,
        params: Params<'_>,
        formats: &[Format],
    ) -> Answer<Portal> {
        self.calls.begin();
        Ok(self.bind_portal(statement, params, formats).await?)
    }

    async fn next(
        &mut self,
        portal: &mut Portal,
        max: u64,
        out: &mut Output<'_>,
    ) -> Answer<Progress> {
        let r = match &mut portal.0 {
            Run::Simple(q) => self.next_simple(q, out).await,
            Run::Bound(p) => self.next_bound(p, max, out).await,
        };
        r.map_err(Failure::into)
    }

    async fn sync(&mut self) -> Answer<()> {
        Ok(self.end_batch().await?)
    }

    fn has_portal(&self, portal: &Portal) -> bool {
        match &portal.0 {
            Run::Simple(_) => true,
            Run::Bound(p) => self.block.has(p.mark),
        }
    }

    fn dropped_statements(&mut self) -> bool {
        std::mem::take(&mut self.dropped)
    }

    fn serves(&self) -> bool {
        // A transaction ends where it began.
        !self.block.is_idle() || self.tenure.store.serves()
    }

    fn export(&mut self, to: &mut Vec<u8>) -> bool {
        self.block.is_idle() && self.gucs.export(to)
    }

    fn resume(&mut self, settings: &[u8], block: Resumed) -> Answer<()> {
        let malformed = |_| PgError::fatal(*b"XX000", "malformed settings from another node");
        self.gucs.import(settings).map_err(malformed)?;
        self.block.resume(block, &self.gucs);
        Ok(())
    }

    fn error_sent(&mut self) {
        self.deadline = None;
        self.block.error(&mut self.gucs);
    }

    async fn revalidate(&mut self, statement: &Statement) -> Answer<Option<StatementDesc>> {
        self.calls.begin();
        Ok(self.recheck(statement).await?)
    }
}
