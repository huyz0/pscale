//! What a session holds for the client: prepared statements, and queries that are bound or running.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use pscale_exec::memory::Reservation;
use pscale_exec::types::Datum;
use pscale_sql::SqlError;
use pscale_sql::cache::Prepared;
use pscale_sql::utility::Utility;
use pscale_wire::Format;

use crate::block::Mark;
use crate::run::Rows;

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

/// Always behind an `Arc`, so its size is copied nowhere.
#[expect(clippy::large_enum_variant)]
pub(crate) enum Kind {
    /// Nothing but spaces and comments.
    Empty,
    Command(Utility, #[expect(dead_code, reason = "held")] Reservation),
    Planned(Mutex<Plan>),
}

/// A planned statement with its part of the session's memory, which a running portal keeps for as
/// long as it runs this plan.
pub(crate) struct Plan {
    pub(crate) prepared: Prepared,
    pub(crate) held: Arc<Reservation>,
}

/// A bound statement, or a simple query's statements.
pub struct Portal(pub(crate) Run);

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
    /// An `Execute` of it began.
    pub(crate) begun: bool,
    /// What returns no rows ran to its end: it does not run again.
    pub(crate) done: bool,
    /// Its part of the session's memory.
    pub(crate) _held: Reservation,
}

/// Whether `sql` is one planned statement and nothing else, seen without parsing it.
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
}
