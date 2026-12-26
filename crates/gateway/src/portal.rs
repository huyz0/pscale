//! What a session holds for the client: prepared statements, and queries that are bound or running.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::memory::Reservation;
use pscale_exec::types::Datum;
use pscale_sql::SqlError;
use pscale_sql::cache::Prepared;
use pscale_sql::types::SqlType;
use pscale_sql::utility::{CreateAs, Declare, Explain, Utility};
use pscale_wire::Format;

use crate::answer::Rows;
use crate::block::Mark;
use crate::copy::CopyIn;

/// A prepared statement. Its portals hold it too.
#[derive(Clone)]
pub struct Statement(Arc<Kind>);

impl Statement {
    pub(crate) fn new(kind: Kind) -> Self {
        Statement(Arc::new(kind))
    }

    pub(crate) fn kind(&self) -> &Kind {
        &self.0
    }
}

/// What a statement is.
pub(crate) enum Kind {
    /// Nothing but spaces and comments.
    Empty(#[expect(dead_code, reason = "held")] Reservation),
    Command(Utility, #[expect(dead_code, reason = "held")] Reservation),
    Planned(Mutex<Plan>),
    /// A cursor's declaration, and its query, prepared: only so may that have parameters.
    Declared(Box<Declare>, Statement),
    /// An `EXPLAIN`, and what it explains, prepared likewise.
    Explained(Box<Explain>, Statement),
    /// A `CREATE TABLE AS`, and its query, likewise.
    Filled(Box<CreateAs>, Statement),
}

impl Kind {
    /// The plan of what it runs, whose parameters are its own.
    pub(crate) fn plan(&self) -> Option<&Mutex<Plan>> {
        match self {
            Kind::Planned(plan) => Some(plan),
            Kind::Declared(_, query) | Kind::Explained(_, query) | Kind::Filled(_, query) => {
                query.kind().plan()
            }
            _ => None,
        }
    }
}

/// A planned statement with its part of the session's memory, which a running portal keeps for as
/// long as it runs this plan.
pub(crate) struct Plan {
    pub(crate) prepared: Prepared,
    pub(crate) held: Arc<Reservation>,
}

impl Plan {
    /// The types of its parameters.
    pub(crate) fn types(plan: &Mutex<Plan>) -> Vec<SqlType> {
        let plan = plan.lock().unwrap_or_else(PoisonError::into_inner);
        plan.prepared.params().to_vec()
    }
}

/// A bound statement, or a simple query's statements.
pub struct Portal(pub(crate) Run);

impl Portal {
    /// What reads rows from the client, and where those it ends with go.
    pub(crate) fn copy(&mut self) -> (&mut Option<Box<CopyIn>>, &mut Option<Rows>) {
        match &mut self.0 {
            Run::Simple(q) => (&mut q.copy, &mut q.rows),
            Run::Bound(p) => (&mut p.copy, &mut p.rows),
        }
    }

    /// What reads rows from the client.
    pub(crate) fn reads(&self) -> Option<&CopyIn> {
        match &self.0 {
            Run::Simple(q) => q.copy.as_deref(),
            Run::Bound(p) => p.copy.as_deref(),
        }
    }

    pub(crate) fn fail(&mut self) {
        if let Run::Bound(p) = &mut self.0 {
            p.fail();
        }
    }
}

pub(crate) enum Run {
    Simple(Box<Simple>),
    Bound(Box<Bound>),
}

pub(crate) struct Simple {
    pub(crate) sql: Box<str>,
    /// What is left to run.
    pub(crate) rest: VecDeque<Part>,
    /// The statement being sent.
    pub(crate) rows: Option<Rows>,
    /// The one that reads rows from the client.
    pub(crate) copy: Option<Box<CopyIn>>,
}

/// One statement of a simple query.
pub(crate) struct Part {
    pub(crate) text: Range<usize>,
    /// The command it is, or why it is refused once its turn comes.
    pub(crate) command: std::result::Result<Option<Utility>, SqlError>,
}

pub(crate) struct Bound {
    pub(crate) name: Box<str>,
    pub(crate) statement: Statement,
    /// When it was bound.
    pub(crate) mark: Mark,
    pub(crate) params: Arc<[Datum]>,
    pub(crate) formats: Vec<Format>,
    pub(crate) rows: Option<Rows>,
    /// It reads rows from the client.
    pub(crate) copy: Option<Box<CopyIn>>,
    /// What returns no rows ran to its end, or it failed: it does not run again.
    pub(crate) done: bool,
    /// Its part of the session's memory.
    pub(crate) _held: Reservation,
}

impl Bound {
    /// Lets go of what it runs, so that it cannot go on (`MarkPortalFailed`).
    pub(crate) fn fail(&mut self) {
        (self.rows, self.copy, self.done) = (None, None, true);
    }
}

/// Whether `sql` is one planned statement and nothing else, seen without parsing it. A `SELECT` with the
/// word `INTO` may be one that makes a table.
pub(crate) fn is_plain(sql: &str) -> bool {
    let sql = sql.trim_ascii_start();
    let word = sql
        .find(|c: char| !c.is_ascii_alphabetic())
        .map_or(sql, |end| &sql[..end]);
    let planned = ["select", "insert", "update", "delete", "with", "values"];
    planned.iter().any(|w| w.eq_ignore_ascii_case(word))
        && sql
            .find(';')
            .is_none_or(|at| sql[at + 1..].trim_ascii().is_empty())
        && (!["select", "with"]
            .iter()
            .any(|w| w.eq_ignore_ascii_case(word))
            || !has_into(sql))
}

fn has_into(sql: &str) -> bool {
    let mut four = sql.as_bytes().windows(4);
    four.any(|w| w[0] | 0x20 == b'i' && w.eq_ignore_ascii_case(b"into"))
}
