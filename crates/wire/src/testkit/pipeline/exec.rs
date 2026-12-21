//! Running one statement of the `libpq_pipeline` engine: its effect on the
//! session's tables, cursors and transaction, and its rows, tag and notices.

use std::sync::PoisonError;
use std::time::Duration;

use crate::engine::{Session, TxStatus};
use crate::error::{ErrorObject, PgError, Severity};
use crate::output::Output;

use super::super::statements::aborted;
use super::sql::{self, Arg, INT8, Kind, V};
use super::{Done, PipelineSession, Table};

impl PipelineSession {
    /// The first statement of a transaction keeps what to roll back to.
    pub(super) fn touch(&mut self) {
        if self.snapshot.is_none() {
            self.snapshot = Some(self.tables.clone());
        }
    }

    pub(super) fn end(&mut self, commit: bool) {
        if let Some(before) = self.snapshot.take()
            && !commit
        {
            self.tables = before;
        }
        self.cursors.clear();
        self.status = TxStatus::Idle;
    }

    /// An error fails a block, or rolls back an implicit transaction.
    pub(super) fn fail(&mut self, e: PgError) -> PgError {
        Session::error_sent(self);
        e
    }

    pub(super) fn check(&mut self, kind: &Kind) -> Result<(), PgError> {
        self.touch();
        if self.status == TxStatus::Failed && !kind.is_exit() {
            return Err(aborted());
        }
        Ok(())
    }

    pub(super) fn columns(&self, table: &str) -> Option<Vec<(String, u32)>> {
        self.tables.get(table).map(|t| t.columns.clone())
    }

    /// `pg_sleep`: active and waiting on `PgSleep` until the time passes or
    /// a cancel arrives.
    pub(super) async fn sleep(&mut self, secs: Option<String>) -> Result<(), PgError> {
        let secs: f64 = secs.and_then(|s| s.trim().parse().ok()).unwrap_or(0.0);
        self.set_activity("active", Some("PgSleep"));
        let steps = (secs * 100.0) as u64;
        let mut result = Ok(());
        for _ in 0..steps {
            if self.cancel.is_cancelled() {
                result = Err(PgError::error(
                    crate::error::code::QUERY_CANCELED,
                    "canceling statement due to user request",
                ));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.set_activity("idle", None);
        result
    }

    pub(super) fn set_activity(&self, state: &'static str, event: Option<&'static str>) {
        self.activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.pid, (state, event));
    }

    pub(super) fn run(
        &mut self,
        kind: &Kind,
        params: &[Option<String>],
        out: &mut Output<'_>,
    ) -> Result<Done, PgError> {
        let int = |i: usize| -> Option<i64> { params.get(i)?.as_deref()?.trim().parse().ok() };
        let value = |a: &Arg| match a {
            Arg::Lit(n) => Some(*n),
            Arg::Param(i) => int(*i),
        };
        let fields = kind.fields(&|t| self.columns(t));
        let mut done = Done {
            fields,
            rows: Vec::new(),
            sent: 0,
            tag: ("SELECT", None),
            then: None,
        };
        match kind {
            Kind::Begin => {
                if self.status == TxStatus::Idle {
                    self.status = TxStatus::InBlock;
                } else {
                    out.notice(&PgError::new(
                        Severity::Warning,
                        *b"25001",
                        "there is already a transaction in progress",
                    ));
                }
                done.tag = ("BEGIN", None);
            }
            Kind::Commit | Kind::Rollback => {
                let commit = matches!(kind, Kind::Commit) && self.status == TxStatus::InBlock;
                if self.status == TxStatus::Idle {
                    out.notice(&PgError::new(
                        Severity::Warning,
                        *b"25P01",
                        "there is no transaction in progress",
                    ));
                }
                let tag = if matches!(kind, Kind::Commit) && self.status != TxStatus::Failed {
                    "COMMIT"
                } else {
                    "ROLLBACK"
                };
                self.end(commit);
                done.tag = (tag, None);
            }
            Kind::Set => done.tag = ("SET", None),
            Kind::Const(n) => done.rows = vec![vec![V::I4(*n)]],
            Kind::Echo => {
                let v = int(0);
                done.rows = vec![vec![v.map_or(V::Null, |v| V::I4(v as i32))]];
            }
            Kind::DivZero => return Err(sql::division_by_zero()),
            Kind::Series(from, to) => {
                let to = value(to).unwrap_or(*from - 1);
                done.rows = (*from..=to).map(|n| vec![V::I4(n as i32)]).collect();
            }
            Kind::Repeat => done.rows = vec![vec![V::Text("xyzxz".repeat(12))]],
            Kind::Unlock => {
                out.notice(&sql::not_owned());
                done.rows = vec![vec![V::Bool(false)]];
            }
            Kind::DivSeries => {
                done.rows = [
                    "0.33333333333333333333",
                    "0.50000000000000000000",
                    "1.00000000000000000000",
                ]
                .iter()
                .map(|s| vec![V::Text((*s).into())])
                .collect();
                done.then = Some(sql::division_by_zero());
            }
            Kind::Four => {
                let v = int(0).unwrap_or(0);
                done.rows = vec![vec![
                    V::I4(v as i32),
                    V::Text("42".into()),
                    V::Text(v.to_string()),
                    V::Text("00:00:01".into()),
                ]];
            }
            Kind::Sleep => done.rows = vec![vec![V::Text(String::new())]],
            Kind::Activity(by_event) => {
                let pid = int(0).unwrap_or(-1);
                let want = params.get(1).cloned().flatten().unwrap_or_default();
                let rows = self.activity.lock().unwrap_or_else(PoisonError::into_inner);
                let n = rows
                    .iter()
                    .filter(|(p, (state, event))| {
                        i64::from(**p) == pid
                            && if *by_event {
                                *event == Some(want.as_str())
                            } else {
                                *state == want
                            }
                    })
                    .count();
                done.rows = vec![vec![V::I8(n as i64)]];
            }
            Kind::DropIfExists(t) => {
                if self.tables.remove(t).is_none() {
                    out.notice(&PgError::new(
                        Severity::Notice,
                        *b"00000",
                        format!("table \"{t}\" does not exist, skipping"),
                    ));
                }
                done.tag = ("DROP TABLE", None);
            }
            Kind::Create {
                table,
                columns,
                unique,
            } => {
                self.tables.insert(
                    table.clone(),
                    Table {
                        columns: columns.clone(),
                        rows: Vec::new(),
                        unique: *unique,
                        serial: 0,
                    },
                );
                done.tag = ("CREATE TABLE", None);
            }
            Kind::Insert {
                table,
                columns,
                values,
                ..
            } => {
                let t = self.tables.get_mut(table).ok_or_else(|| {
                    PgError::error(*b"42P01", format!("relation \"{table}\" does not exist"))
                })?;
                t.serial += 1;
                let mut row: Vec<V> = t
                    .columns
                    .iter()
                    .map(|(n, _)| {
                        if n == "id" && !columns.is_empty() {
                            V::I4(t.serial as i32)
                        } else {
                            V::Null
                        }
                    })
                    .collect();
                for (i, a) in values.iter().enumerate() {
                    let at = if columns.is_empty() {
                        i
                    } else {
                        t.columns
                            .iter()
                            .position(|(n, _)| *n == columns[i])
                            .unwrap_or(i)
                    };
                    let v = value(a);
                    row[at] = match (v, t.columns[at].1) {
                        (None, _) => V::Null,
                        (Some(v), INT8) => V::I8(v),
                        (Some(v), _) => V::I4(v as i32),
                    };
                }
                if t.unique && t.rows.iter().any(|r| r[0] == row[0]) {
                    let key = match &row[0] {
                        V::I8(n) => n.to_string(),
                        V::I4(n) => n.to_string(),
                        _ => String::new(),
                    };
                    return Err(PgError::error(
                        *b"23505",
                        format!("duplicate key value violates unique constraint \"{table}_pkey\""),
                    )
                    .with_detail(format!("Key (id)=({key}) already exists."))
                    .with_object(ErrorObject {
                        schema: Some("public".into()),
                        table: Some(table.clone().into()),
                        constraint: Some(format!("{table}_pkey").into()),
                        ..ErrorObject::default()
                    }));
                }
                if done.fields.is_some() {
                    done.rows = vec![vec![row[0].clone()]];
                }
                t.rows.push(row);
                done.tag = ("INSERT 0", Some(1));
            }
            Kind::SelectFrom(table, col) => {
                let t = self.tables.get(table).ok_or_else(|| {
                    PgError::error(*b"42P01", format!("relation \"{table}\" does not exist"))
                })?;
                let pick: Vec<usize> = (0..t.columns.len())
                    .filter(|&i| col.as_deref().is_none_or(|c| c == t.columns[i].0))
                    .collect();
                done.rows = t
                    .rows
                    .iter()
                    .map(|r| pick.iter().map(|&i| r[i].clone()).collect())
                    .collect();
            }
            Kind::Declare(name) => {
                self.cursors.insert(name.clone(), false);
                done.tag = ("DECLARE CURSOR", None);
            }
            Kind::Fetch(name) => {
                let fetched = self.cursors.get_mut(name).ok_or_else(|| {
                    PgError::error(*b"34000", format!("cursor \"{name}\" does not exist"))
                })?;
                if !*fetched {
                    done.rows = vec![vec![V::I4(1)]];
                }
                *fetched = true;
                done.tag = ("FETCH", Some(done.rows.len() as u64));
            }
            Kind::CloseCursor(name) => {
                self.cursors.remove(name).ok_or_else(|| {
                    PgError::error(*b"34000", format!("cursor \"{name}\" does not exist"))
                })?;
                done.tag = ("CLOSE CURSOR", None);
            }
        }
        if done.tag.0 == "SELECT" {
            done.tag.1 = Some(done.rows.len() as u64);
        }
        Ok(done)
    }
}
