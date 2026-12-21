//! A test engine for Postgres's own tests of what the wire ports: the
//! `libpq_pipeline` program (`src/test/modules/libpq_pipeline`), run
//! unchanged against `pscale-wire` with its protocol traces compared to the
//! ones Postgres ships, and the SCRAM cases of `src/test/authentication`
//! (`scripts/pg-tests.sh`). It knows that program's
//! statements and keeps their tables in memory, with Postgres's transaction
//! rules: an error rolls back the implicit transaction of a pipeline, or
//! fails an explicit block until `ROLLBACK`.

mod encode;
mod exec;
mod sql;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_crypto::sha256;

use crate::engine::{
    CancelFlag, Field, Format, Params, Progress, Service, Session, StatementDesc, TxStatus,
};
use crate::error::PgError;
use crate::output::Output;
use crate::scram::{ITERATIONS, Verifier};
use crate::startup::{REPORTED, Startup};
use encode::{emit, param_values};
use sql::{INT4, Kind, V};

use super::SERVER_VERSION;

/// Roles, passwords and SCRAM iterations: `postgres` for `libpq_pipeline`,
/// then the roles Postgres's `src/test/authentication` tests create
/// (`001_password.pl`, `002_saslprep.pl`); `md5_role` is left out, as a role
/// with no SCRAM secret fails as an unknown one does.
const ROLES: [(&str, &str, u32); 10] = [
    ("postgres", "secret", ITERATIONS),
    ("scram_role", "pass", ITERATIONS),
    ("scram,role", "pass", ITERATIONS),
    ("scram_role_iter", "pass", 1024),
    ("saslpreptest1_role", "IX", ITERATIONS),
    ("saslpreptest4a_role", "a", ITERATIONS),
    ("saslpreptest4b_role", "\u{aa}", ITERATIONS),
    ("saslpreptest6_role", "foo\u{7}bar", ITERATIONS),
    ("saslpreptest7_role", "foo\u{627}\u{31}bar", ITERATIONS),
    ("regress_regression_group", "pass", ITERATIONS),
];

/// Each session's `pg_stat_activity` row: its state and wait event.
type Activity = Arc<Mutex<BTreeMap<u32, (&'static str, Option<&'static str>)>>>;

/// The roles of `ROLES` and any database; its sessions see each other in
/// `pg_stat_activity`.
#[derive(Default)]
pub struct PipelineService {
    activity: Activity,
}

impl Service for PipelineService {
    type Session = PipelineSession;

    fn verifier(&self, user: &str, _database: &str) -> Option<Verifier> {
        let (_, password, iterations) = ROLES.iter().find(|(name, ..)| *name == user)?;
        Some(Verifier::from_password(
            password,
            &sha256(user.as_bytes())[..16],
            *iterations,
        ))
    }

    fn mock_secret(&self) -> [u8; 32] {
        [7; 32]
    }

    async fn open(
        &self,
        startup: &Startup,
        pid: u32,
        cancel: CancelFlag,
    ) -> Result<PipelineSession, PgError> {
        let param = |n: &str, default: &str| startup.param(n).unwrap_or(default).to_owned();
        let values = vec![
            "off".into(),
            "on".into(),
            param("TimeZone", "Etc/UTC"),
            "postgres".into(),
            "on".into(),
            crate::startup::clean_ascii(param("application_name", "").as_bytes()),
            "off".into(),
            ITERATIONS.to_string(),
            "ISO, MDY".into(),
            "on".into(),
            startup.user.clone(),
            param("client_encoding", "UTF8"),
            SERVER_VERSION.into(),
            "UTF8".into(),
        ];
        let activity = Arc::clone(&self.activity);
        activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(pid, ("idle", None));
        Ok(PipelineSession {
            pid,
            activity,
            cancel,
            values,
            status: TxStatus::Idle,
            tables: BTreeMap::new(),
            snapshot: None,
            cursors: BTreeMap::new(),
        })
    }
}

#[derive(Clone, Debug)]
struct Table {
    columns: Vec<(String, u32)>,
    rows: Vec<Vec<V>>,
    unique: bool,
    serial: i64,
}

/// One session: its tables, the snapshot its transaction rolls back to,
/// and its open cursors.
pub struct PipelineSession {
    pid: u32,
    activity: Activity,
    cancel: CancelFlag,
    values: Vec<String>,
    status: TxStatus,
    tables: BTreeMap<String, Table>,
    snapshot: Option<BTreeMap<String, Table>>,
    cursors: BTreeMap<String, bool>,
}

/// A prepared statement.
pub struct PipelineStatement(Kind);

/// A bound statement, or the statements of a simple query.
pub struct PipelinePortal {
    kinds: Vec<Kind>,
    params: Vec<Option<String>>,
    simple: bool,
    at: usize,
    result: Option<Done>,
}

/// One statement's outcome, sent a batch at a time.
struct Done {
    fields: Option<Vec<Field>>,
    rows: Vec<Vec<V>>,
    sent: usize,
    tag: (&'static str, Option<u64>),
    then: Option<PgError>,
}

impl Session for PipelineSession {
    type Statement = PipelineStatement;
    type Portal = PipelinePortal;

    fn parameter_status(&self, report: &mut dyn FnMut(&str, &str)) {
        for (name, value) in REPORTED.iter().zip(&self.values) {
            report(name, value);
        }
    }

    fn tx_status(&self) -> TxStatus {
        self.status
    }

    async fn query(&mut self, text: &str) -> Result<PipelinePortal, PgError> {
        self.touch();
        let kinds = sql::split(text)
            .into_iter()
            .map(sql::classify)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| self.fail(e))?;
        Ok(PipelinePortal {
            kinds,
            params: Vec::new(),
            simple: true,
            at: 0,
            result: None,
        })
    }

    async fn parse(
        &mut self,
        text: &str,
        types: &[u32],
    ) -> Result<(PipelineStatement, StatementDesc), PgError> {
        self.touch();
        let parsed = if sql::split(text).len() > 1 {
            Err(sql::multiple())
        } else {
            sql::classify(text)
        };
        let kind = parsed
            .and_then(|k| self.check(&k).map(|()| k))
            .map_err(|e| self.fail(e))?;
        let desc = StatementDesc {
            params: kind.params(types),
            fields: kind.fields(&|t| self.columns(t)),
        };
        Ok((PipelineStatement(kind), desc))
    }

    async fn bind(
        &mut self,
        stmt: &PipelineStatement,
        params: Params<'_>,
        _f: &[Format],
    ) -> Result<PipelinePortal, PgError> {
        let kind = &stmt.0;
        let checked = self.check(kind).and_then(|()| match kind {
            // Postgres folds `0/0` when it plans the statement, at `Bind`.
            Kind::DivZero => Err(sql::division_by_zero()),
            _ => param_values(params, &kind.params(&[])),
        });
        let params = checked.map_err(|e| self.fail(e))?;
        Ok(PipelinePortal {
            kinds: vec![kind.clone()],
            params,
            simple: false,
            at: 0,
            result: None,
        })
    }

    async fn next(
        &mut self,
        p: &mut PipelinePortal,
        max_rows: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress, PgError> {
        if p.simple && p.kinds.is_empty() {
            out.empty();
            return Ok(Progress::Done);
        }
        if p.result.is_none() {
            let kind = p.kinds[p.at].clone();
            self.check(&kind).map_err(|e| self.fail(e))?;
            if let Kind::Sleep = kind {
                self.sleep(p.params.first().cloned().flatten())
                    .await
                    .map_err(|e| self.fail(e))?;
            }
            let done = self.run(&kind, &p.params, out).map_err(|e| self.fail(e))?;
            if p.simple
                && let Some(fields) = &done.fields
            {
                out.fields(fields);
            }
            p.result = Some(done);
        }
        let done = p.result.as_mut().unwrap_or_else(|| unreachable!());
        let left = done.rows.len() - done.sent;
        let take = if p.simple {
            left
        } else {
            left.min(max_rows as usize)
        };
        if let Some(fields) = &done.fields {
            emit(out, fields, &done.rows[done.sent..done.sent + take]);
        }
        done.sent += take;
        if done.sent < done.rows.len() {
            out.suspended();
            return Ok(Progress::Done);
        }
        let done = p.result.take().unwrap_or_else(|| unreachable!());
        if let Some(e) = done.then {
            return Err(self.fail(e));
        }
        // After a suspension Postgres counts the rows of the last Execute.
        let count = match done.tag {
            ("SELECT", Some(_)) => Some(take as u64),
            (_, n) => n,
        };
        out.complete(done.tag.0, count);
        p.at += 1;
        if p.simple && p.at < p.kinds.len() {
            return Ok(Progress::More);
        }
        if p.simple && self.status == TxStatus::Idle {
            self.end(true);
        }
        Ok(Progress::Done)
    }

    async fn sync(&mut self) -> Result<(), PgError> {
        if self.status == TxStatus::Idle {
            self.end(true);
        }
        Ok(())
    }

    fn error_sent(&mut self) {
        match self.status {
            TxStatus::InBlock => self.status = TxStatus::Failed,
            TxStatus::Idle => self.end(false),
            TxStatus::Failed => {}
        }
    }

    fn cursor_fields(&self, name: &str) -> Option<Option<Vec<Field>>> {
        self.cursors
            .contains_key(name)
            .then(|| Some(vec![super::statements::field("?column?", INT4, 4)]))
    }

    fn close_cursor(&mut self, name: &str) {
        self.cursors.remove(name);
    }

    async fn revalidate(
        &mut self,
        stmt: &PipelineStatement,
    ) -> Result<Option<StatementDesc>, PgError> {
        // A `FETCH` names its cursor, which describing it again must find.
        // Postgres 17.9 crashed here; 17.12 raises this (pquery.c).
        if let Kind::Fetch(name) = &stmt.0
            && !self.cursors.contains_key(name)
        {
            return Err(self.fail(PgError::error(
                *b"34000",
                format!("cursor \"{name}\" does not exist"),
            )));
        }
        Ok(None)
    }
}

impl Drop for PipelineSession {
    fn drop(&mut self) {
        self.activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.pid);
    }
}
