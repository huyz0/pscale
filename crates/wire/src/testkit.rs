//! A test engine that answers the statements of the oracle conversations as
//! Postgres 17 answers them, so a difference in a transcript is the front
//! end's. Only with the `testkit` feature: tests, benches and the example
//! server. It knows a fixed table of statements and nothing else.

mod constant;
mod login;
mod pipeline;
mod statements;
mod table;

pub use constant::{ConstService, ConstSession, CountingRandom, now};
pub use login::{log_in, log_in_to, logged_in, logged_in_as, message, messages, startup_message};
pub use pipeline::{PipelinePortal, PipelineService, PipelineSession, PipelineStatement};
pub use statements::{STATEMENTS, Spec};
use statements::{aborted, field, is_exit, lookup, sleep_fields};
pub use table::{ROWS, TABLE_SQL, Table};

use std::collections::BTreeMap;
use std::time::Duration;

use pscale_crypto::sha256;

use crate::engine::{
    CancelFlag, Format, Params, Progress, Service, Session, StatementDesc, TxStatus,
};
use crate::error::{PgError, Severity, code};
use crate::output::Output;
use crate::rows::{Batch, Column, Values};
use crate::scram::{ITERATIONS, Verifier};
use crate::startup::{REPORTED, Startup};

/// The `server_version` the test engine reports, the oracle's.
pub const SERVER_VERSION: &str = "17.12";

/// Roles and their passwords, one database (`postgres`).
pub struct ScriptService {
    roles: BTreeMap<String, Verifier>,
}

impl ScriptService {
    /// A service with these (role, password) pairs.
    pub fn new(roles: &[(&str, &str)]) -> Self {
        let roles = roles
            .iter()
            .map(|(u, p)| {
                (
                    u.to_string(),
                    Verifier::from_password(p, &sha256(u.as_bytes())[..16], ITERATIONS),
                )
            })
            .collect();
        Self { roles }
    }
}

const KNOWN_PARAMS: [&str; 8] = [
    "application_name",
    "client_encoding",
    "datestyle",
    "timezone",
    "extra_float_digits",
    "options",
    "intervalstyle",
    "search_path",
];

impl Service for ScriptService {
    type Session = ScriptSession;

    fn verifier(&self, user: &str, _database: &str) -> Option<Verifier> {
        self.roles.get(user).cloned()
    }

    fn mock_secret(&self) -> [u8; 32] {
        [42; 32]
    }

    async fn open(
        &self,
        startup: &Startup,
        _pid: u32,
        cancel: CancelFlag,
    ) -> Result<ScriptSession, PgError> {
        for (name, _) in &startup.params {
            if !KNOWN_PARAMS.contains(&name.to_ascii_lowercase().as_str()) {
                return Err(PgError::fatal(
                    *b"42704",
                    format!("unrecognized configuration parameter \"{name}\""),
                ));
            }
        }
        if startup.database != "postgres" {
            return Err(PgError::fatal(
                *b"3D000",
                format!("database \"{}\" does not exist", startup.database),
            ));
        }
        let param = |n: &str, default: &str| startup.param(n).unwrap_or(default).to_owned();
        let values = vec![
            "off".into(),
            "on".into(),
            param("TimeZone", "Etc/UTC"),
            "postgres".into(),
            "on".into(),
            // The engine's GUC hook cleans it, as Postgres's does.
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
        Ok(ScriptSession {
            values,
            status: TxStatus::Idle,
            cancel,
        })
    }
}

/// One session of the test engine.
pub struct ScriptSession {
    values: Vec<String>,
    status: TxStatus,
    cancel: CancelFlag,
}

/// A prepared statement of the test engine.
pub struct ScriptStatement(&'static Spec);

/// A portal: one bound statement, or the statements of a simple query.
pub struct ScriptPortal {
    specs: Vec<&'static Spec>,
    simple: bool,
    at: usize,
    row: usize,
    value: Option<i32>,
}

impl ScriptSession {
    fn fail(&mut self, e: PgError) -> PgError {
        if self.status == TxStatus::InBlock {
            self.status = TxStatus::Failed;
        }
        e
    }

    async fn run(
        &mut self,
        spec: &'static Spec,
        p: &mut ScriptPortal,
        max: u64,
        out: &mut Output<'_>,
    ) -> Result<bool, PgError> {
        if self.status == TxStatus::Failed && !is_exit(spec) {
            return Err(aborted());
        }
        let warn = || {
            PgError::new(
                Severity::Warning,
                *b"25P01",
                "there is no transaction in progress",
            )
        };
        match spec {
            Spec::Rows {
                fields,
                columns,
                rows,
            } => {
                if p.simple && p.row == 0 {
                    out.fields(fields);
                }
                let left = (*rows - p.row) as u64;
                let take = left.min(max) as usize;
                let sel: Vec<u32> = (p.row as u32..(p.row + take) as u32).collect();
                out.batch(&Batch {
                    columns,
                    rows: *rows,
                    selection: Some(&sel),
                });
                p.row += take;
                if !p.simple && left >= max {
                    out.suspended();
                } else {
                    out.complete("SELECT", Some(take as u64));
                }
            }
            Spec::Echo => {
                let v = [p.value.unwrap_or(0)];
                let valid = [u8::from(p.value.is_some())];
                let cols = [Column {
                    values: Values::Int32(&v),
                    validity: Some(&valid),
                }];
                let take = if p.row == 0 && max > 0 { 1 } else { 0 };
                let sel = [0u32];
                out.batch(&Batch {
                    columns: &cols,
                    rows: 1,
                    selection: Some(&sel[..take]),
                });
                p.row += take;
                out.complete("SELECT", Some(take as u64));
            }
            Spec::Fail(e) => return Err(self.fail(e.clone())),
            Spec::Begin => {
                if self.status != TxStatus::Idle {
                    out.notice(&PgError::new(
                        Severity::Warning,
                        *b"25001",
                        "there is already a transaction in progress",
                    ));
                }
                self.status = TxStatus::InBlock;
                out.complete("BEGIN", None);
            }
            Spec::Commit | Spec::Rollback => {
                let tag = match (spec, self.status) {
                    (_, TxStatus::Idle) => {
                        out.notice(&warn());
                        if matches!(spec, Spec::Commit) {
                            "COMMIT"
                        } else {
                            "ROLLBACK"
                        }
                    }
                    (Spec::Commit, TxStatus::InBlock) => "COMMIT",
                    _ => "ROLLBACK",
                };
                self.status = TxStatus::Idle;
                out.complete(tag, None);
            }
            Spec::Sleep(secs) => {
                if p.simple {
                    out.fields(&sleep_fields());
                }
                for _ in 0..secs * 100 {
                    if self.cancel.is_cancelled() {
                        return Err(self.fail(PgError::error(
                            code::QUERY_CANCELED,
                            "canceling statement due to user request",
                        )));
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let offsets = [0u32, 0];
                let cols = [Column {
                    values: Values::Text {
                        offsets: &offsets,
                        data: &[],
                    },
                    validity: None,
                }];
                out.batch(&Batch {
                    columns: &cols,
                    rows: 1,
                    selection: None,
                });
                out.complete("SELECT", Some(1));
            }
            Spec::Empty => out.empty(),
        }
        Ok(true)
    }
}

impl Session for ScriptSession {
    type Statement = ScriptStatement;
    type Portal = ScriptPortal;

    fn parameter_status(&self, report: &mut dyn FnMut(&str, &str)) {
        for (name, value) in REPORTED.iter().zip(&self.values) {
            report(name, value);
        }
    }

    fn tx_status(&self) -> TxStatus {
        self.status
    }

    async fn query(&mut self, sql: &str) -> Result<ScriptPortal, PgError> {
        let mut specs = Vec::new();
        for part in sql.split(';') {
            let part = part.trim();
            if !part.is_empty() {
                specs.push(lookup(part, sql)?);
            }
        }
        Ok(ScriptPortal {
            specs,
            simple: true,
            at: 0,
            row: 0,
            value: None,
        })
    }

    async fn parse(
        &mut self,
        sql: &str,
        _param_types: &[u32],
    ) -> Result<(ScriptStatement, StatementDesc), PgError> {
        let spec = lookup(sql.trim().trim_end_matches(';').trim_end(), sql)?;
        if self.status == TxStatus::Failed && !is_exit(spec) {
            return Err(aborted());
        }
        let desc = match spec {
            Spec::Rows { fields, .. } => StatementDesc {
                params: vec![],
                fields: Some(fields.clone()),
            },
            Spec::Echo => StatementDesc {
                params: vec![23],
                fields: Some(vec![field("v", 23, 4)]),
            },
            Spec::Sleep(_) => StatementDesc {
                params: vec![],
                fields: Some(sleep_fields()),
            },
            Spec::Fail(_) => StatementDesc {
                params: vec![],
                fields: Some(vec![field("?column?", 23, 4)]),
            },
            _ => StatementDesc::default(),
        };
        Ok((ScriptStatement(spec), desc))
    }

    async fn bind(
        &mut self,
        stmt: &ScriptStatement,
        params: Params<'_>,
        _formats: &[Format],
    ) -> Result<ScriptPortal, PgError> {
        if self.status == TxStatus::Failed && !is_exit(stmt.0) {
            return Err(aborted());
        }
        // Postgres plans at Bind, and folding `1/0` fails there.
        if let Spec::Fail(e) = stmt.0 {
            return Err(self.fail(e.clone()));
        }
        let mut value = None;
        if let Some(p) = params.iter().next() {
            value = match (p.value, p.format) {
                (None, _) => None,
                (Some(b), Format::Binary) => {
                    Some(i32::from_be_bytes(b.try_into().map_err(|_| {
                        PgError::error(
                            *b"22P03",
                            "incorrect binary data format in bind parameter 1",
                        )
                    })?))
                }
                (Some(b), Format::Text) => {
                    let s = String::from_utf8_lossy(b);
                    Some(s.trim().parse().map_err(|_| {
                        PgError::error(
                            *b"22P02",
                            format!("invalid input syntax for type integer: \"{s}\""),
                        )
                        .with_context("unnamed portal parameter $1 = '...'")
                    })?)
                }
            };
        }
        Ok(ScriptPortal {
            specs: vec![stmt.0],
            simple: false,
            at: 0,
            row: 0,
            value,
        })
    }

    async fn next(
        &mut self,
        p: &mut ScriptPortal,
        max_rows: u64,
        out: &mut Output<'_>,
    ) -> Result<Progress, PgError> {
        if p.simple {
            if p.specs.is_empty() {
                out.empty();
                return Ok(Progress::Done);
            }
            let spec = p.specs[p.at];
            p.row = 0;
            let implicit = self.status == TxStatus::Idle && p.specs.len() > 1;
            let r = self.run(spec, p, u64::MAX, out).await;
            if r.is_err() && implicit && self.status == TxStatus::InBlock {
                self.status = TxStatus::Failed;
            }
            r?;
            p.at += 1;
            return Ok(if p.at == p.specs.len() {
                Progress::Done
            } else {
                Progress::More
            });
        }
        let spec = p.specs[0];
        self.run(spec, p, max_rows, out).await?;
        Ok(Progress::Done)
    }

    async fn sync(&mut self) -> Result<(), PgError> {
        Ok(())
    }

    fn error_sent(&mut self) {
        if self.status == TxStatus::InBlock {
            self.status = TxStatus::Failed;
        }
    }
}
