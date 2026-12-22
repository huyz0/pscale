//! One client's session: the wire's messages as statements in transactions (`postgres.c`).

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::interrupt::Reason;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;
use pscale_sql::cache::{CacheKey, Prepared};
use pscale_sql::parse::{RawStmt, parse};
use pscale_sql::types::SqlType;
use pscale_sql::utility::{Utility, text_of, utility};
use pscale_sql::{SqlError, SqlState};
use pscale_wire::startup::Startup;
use pscale_wire::{
    CancelFlag, Format, Output, Params, PgError, Progress, Severity, StatementDesc, TxStatus,
};

use crate::block::Block;
use crate::command;
use crate::error::{Failure, Result, fail};
use crate::guc::Gucs;
use crate::options::split_options;
use crate::params;
use crate::rows::{Sender, fields};
use crate::run::{Last, Rows, Text};
use crate::service::{Open, Place, Shared};
use crate::stop::{Deadline, Stop};

/// A client's session.
pub struct Session {
    pub(crate) node: Arc<Shared>,
    pub(crate) db: Arc<Open>,
    pub(crate) gucs: Gucs,
    pub(crate) block: Block,
    pub(crate) stop: Arc<Stop>,
    /// The plan cache's key, but for the catalog's version.
    pub(crate) key: CacheKey,
    pub(crate) last: Option<Last>,
    cancel: CancelFlag,
    deadline: Option<Deadline>,
    sender: Sender,
    _place: Place,
}

/// A prepared statement.
pub struct Statement(Arc<Kind>);

/// Always behind an `Arc`, so its size is copied nowhere.
#[expect(clippy::large_enum_variant)]
enum Kind {
    /// Nothing but spaces and comments.
    Empty,
    Command(Utility),
    Planned(Mutex<Prepared>),
}

/// A bound statement, or a simple query's statements.
pub struct Portal(Run);

enum Run {
    Simple(Box<Simple>),
    Bound(Box<Bound>),
}

struct Simple {
    sql: Box<str>,
    /// What is left to run.
    rest: VecDeque<Part>,
    /// The statement being sent.
    rows: Option<Rows>,
}

/// One statement of a simple query.
struct Part {
    text: Range<usize>,
    /// The command it is, or why it is refused once its turn comes.
    command: std::result::Result<Option<Utility>, SqlError>,
}

struct Bound {
    name: Box<str>,
    statement: Arc<Kind>,
    params: Arc<[Datum]>,
    formats: Vec<Format>,
    rows: Option<Rows>,
    /// An `Execute` of it began.
    begun: bool,
    /// What returns no rows ran to its end: it does not run again.
    done: bool,
}

/// Whether `sql` is one planned statement and nothing else, seen without parsing it.
fn is_plain(sql: &str) -> bool {
    let sql = sql.trim_ascii_start();
    let word = sql
        .find(|c: char| !c.is_ascii_alphabetic())
        .map_or(sql, |end| &sql[..end]);
    let planned = ["select", "insert", "update", "delete", "with", "values"];
    planned.iter().any(|w| w.eq_ignore_ascii_case(word))
        && sql
            .find(';')
            .is_none_or(|at| sql[at + 1..].trim_ascii().is_empty())
}

impl Session {
    pub(crate) fn new(
        place: Place,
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
        let stop = Arc::<Stop>::default();
        let asked = Arc::clone(&stop);
        cancel.on_cancel(move || asked.ask(Reason::Cancel));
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
            node,
            _place: place,
            db,
            gucs,
            block: Block::new(),
            stop,
            last: None,
            cancel,
            deadline: None,
            sender: Sender::default(),
        })
    }

    /// `start_xact_command`: a statement, or a message that belongs to one, begins.
    fn enter(&mut self) {
        let node = &self.node;
        self.block.enter(&self.gucs, || node.now());
        if self.deadline.is_none()
            && let Some(t) = self.gucs.get().statement_timeout
        {
            self.deadline = Some(node.deadlines.arm(t, &self.stop));
        }
        self.listen();
    }

    /// Forgets a stop asked of an earlier statement, unless it is this one's cancel.
    fn listen(&self) {
        self.stop.interrupt.clear();
        if self.cancel.is_cancelled() {
            self.stop.ask(Reason::Cancel);
        }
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
        Ok(parse(sql, strings)?.iter().map(part).collect())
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
            self.enter();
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
        if rows.send(u64::MAX, &[], &mut self.sender, out)? {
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
        let ends = matches!(&*p.statement, Kind::Command(u) if u.ends_failed_block());
        if !ends && !matches!(*p.statement, Kind::Empty) {
            self.block.check_failed()?;
        }
        if out.rows() == 0 {
            self.enter();
        }
        if let Some(r) = &p.rows
            && !p.done
            && !self.block.has(r.mark)
        {
            let e = format!("portal \"{}\" does not exist", p.name);
            return fail(b"34000", e);
        }
        if !std::mem::replace(&mut p.begun, true) {
            self.block.pipe();
        }
        if p.rows.is_none() {
            if p.done {
                let e = format!("portal \"{}\" cannot be run", p.name);
                return fail(b"55000", e);
            }
            let rows = match &*p.statement {
                Kind::Empty => {
                    out.empty();
                    return Ok(Progress::Done);
                }
                Kind::Command(u) => {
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
        let before = out.rows();
        if rows.send(max, &p.formats, &mut self.sender, out)? {
            if out.rows() - before == max {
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
        let all = parse(sql, strings)?;
        let raw = match all.as_slice() {
            [] => return Ok((Statement(Arc::new(Kind::Empty)), StatementDesc::default())),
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
            return Ok((Statement(Arc::new(Kind::Command(u))), desc));
        }
        self.block.check_failed()?;
        self.enter();
        let seen = self.see().await?;
        let d = self.gucs.get();
        let types: Vec<SqlType> = types.iter().map(|t| SqlType::new(*t)).collect();
        let p = Prepared::new(&*seen.catalog, &d.bind, &d.plan, sql, &types)?;
        let desc = describe(&p);
        Ok((Statement(Arc::new(Kind::Planned(Mutex::new(p)))), desc))
    }

    async fn bind_portal(
        &mut self,
        st: &Statement,
        given: Params<'_>,
        formats: &[Format],
    ) -> Result<Portal> {
        let ends = matches!(&*st.0, Kind::Command(u) if u.ends_failed_block());
        if !ends && !matches!(*st.0, Kind::Empty) {
            self.block.check_failed()?;
        }
        self.enter();
        let mut bound = Bound {
            name: given.portal().into(),
            statement: Arc::clone(&st.0),
            params: Arc::default(),
            formats: formats.to_vec(),
            rows: None,
            begun: false,
            done: false,
        };
        if let Kind::Planned(q) = &*st.0 {
            let reads = {
                let q = q.lock().unwrap_or_else(PoisonError::into_inner);
                let env = Env {
                    date_style: self.gucs.get().date_style,
                    now: Some(self.block.now()),
                    ..Env::default()
                };
                bound.params = params::decode(given, q.params(), &env)?.into();
                q.reads()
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
        let Kind::Planned(q) = &*st.0 else {
            return Ok(None);
        };
        self.enter();
        let seen = self.see().await?;
        let mut q = q.lock().unwrap_or_else(PoisonError::into_inner);
        q.query(&*seen.catalog, &self.gucs.get().bind)?;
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
        // A simple query ends what an extended batch left open.
        self.last = None;
        Ok(Portal(Run::Simple(Box::new(Simple {
            rest: self.split(sql)?,
            sql: sql.into(),
            rows: None,
        }))))
    }

    async fn parse(&mut self, sql: &str, types: &[u32]) -> Answer<(Statement, StatementDesc)> {
        Ok(self.prepare(sql, types).await?)
    }

    async fn bind(
        &mut self,
        statement: &Statement,
        params: Params<'_>,
        formats: &[Format],
    ) -> Answer<Portal> {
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

    fn error_sent(&mut self) {
        self.deadline = None;
        self.block.error(&mut self.gucs);
    }

    async fn revalidate(&mut self, statement: &Statement) -> Answer<Option<StatementDesc>> {
        Ok(self.recheck(statement).await?)
    }
}
