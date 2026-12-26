//! The boundary between the front end and the SQL engine (OQ-51).
//!
//! The wire owns startup, authentication, the statement and portal maps,
//! error recovery, pipelining and `ReadyForQuery`. The engine owns parsing,
//! planning, parameter decoding, execution, results and the transaction
//! status. The gateway implements [`Service`] and [`Session`] over
//! `pscale-sql` and `pscale-exec`; tests implement them with a script.

use std::future::Future;

pub use crate::cancel::CancelFlag;
use crate::error::PgError;
use crate::output::Output;
use crate::scram::Verifier;
use crate::startup::Startup;

/// The transaction status `ReadyForQuery` reports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum TxStatus {
    /// `I`: not in a transaction block.
    Idle = b'I',
    /// `T`: in a transaction block.
    InBlock = b'T',
    /// `E`: in a failed transaction block.
    Failed = b'E',
}

/// A column's wire format.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(i16)]
pub enum Format {
    /// Text, format code 0.
    #[default]
    Text = 0,
    /// Binary, format code 1.
    Binary = 1,
}

impl Format {
    /// The format code as a `Bind` carries it; any other code is refused by the caller.
    pub fn from_code(code: i16) -> Option<Self> {
        match code {
            0 => Some(Self::Text),
            1 => Some(Self::Binary),
            _ => None,
        }
    }

    /// The format of column `i` under Postgres's rule: no codes means text,
    /// one code applies to every column, otherwise one per column.
    pub fn pick(formats: &[Format], i: usize) -> Format {
        match formats {
            [one] => *one,
            _ => formats.get(i).copied().unwrap_or_default(),
        }
    }
}

/// One result column as `RowDescription` describes it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Field {
    /// The column name.
    pub name: String,
    /// The table's OID when the column is a table column, else 0.
    pub table_oid: u32,
    /// The column's attribute number when it is a table column, else 0.
    pub column: i16,
    /// The type's OID.
    pub type_oid: u32,
    /// `pg_type.typlen`: the size, or -1 and -2 for variable length.
    pub type_size: i16,
    /// The type modifier, -1 for none.
    pub type_modifier: i32,
}

/// What `Parse` learned about a statement: its parameter types and result columns.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct StatementDesc {
    /// One type OID per parameter.
    pub params: Vec<u32>,
    /// The result columns, or `None` when the statement returns no rows.
    pub fields: Option<Vec<Field>>,
}

/// Whether a call to [`Session::next`] ended its command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Progress {
    /// More output follows: call `next` again.
    More,
    /// This `Execute`, or this simple query, is over.
    Done,
    /// It reads rows from the client, who was told with [`Output::copy_in`]: call
    /// [`Session::copy_data`] with what comes, then [`Session::copy_done`], then `next` again.
    CopyIn,
}

/// One `Bind` parameter: its format code and value, `None` for NULL.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Param<'a> {
    /// The format the client sent it in.
    pub format: Format,
    /// The bytes, or `None` for NULL.
    pub value: Option<&'a [u8]>,
}

/// The parameters of one `Bind`, validated by the wire and read without copying.
#[derive(Clone, Copy, Debug)]
pub struct Params<'a> {
    pub(crate) portal: &'a str,
    pub(crate) formats: &'a [u8],
    pub(crate) count: usize,
    pub(crate) values: &'a [u8],
}

impl<'a> Params<'a> {
    /// No parameters.
    pub const EMPTY: Params<'static> = Params {
        portal: "",
        formats: &[],
        count: 0,
        values: &[],
    };

    /// The name of the portal they are for, empty for the unnamed one: errors tell it.
    pub fn portal(&self) -> &'a str {
        self.portal
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.count
    }

    /// True when there are none.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The parameters in order.
    pub fn iter(&self) -> ParamIter<'a> {
        ParamIter {
            formats: self.formats,
            nformats: self.formats.len() / 2,
            values: self.values,
            i: 0,
            count: self.count,
        }
    }
}

/// Iterates [`Params`].
#[derive(Debug)]
pub struct ParamIter<'a> {
    formats: &'a [u8],
    nformats: usize,
    values: &'a [u8],
    i: usize,
    count: usize,
}

impl<'a> Iterator for ParamIter<'a> {
    type Item = Param<'a>;

    fn next(&mut self) -> Option<Param<'a>> {
        if self.i == self.count {
            return None;
        }
        let code = match self.nformats {
            0 => 0,
            1 => i16::from_be_bytes([self.formats[0], self.formats[1]]),
            _ => i16::from_be_bytes([self.formats[2 * self.i], self.formats[2 * self.i + 1]]),
        };
        // The wire validated lengths and codes before handing these over.
        let len = i32::from_be_bytes([
            self.values[0],
            self.values[1],
            self.values[2],
            self.values[3],
        ]);
        self.values = &self.values[4..];
        let value = if len < 0 {
            None
        } else {
            let (v, rest) = self.values.split_at(len as usize);
            self.values = rest;
            Some(v)
        };
        self.i += 1;
        Some(Param {
            format: Format::from_code(code).unwrap_or_default(),
            value,
        })
    }
}

/// What a node offers its connections: authentication data and sessions.
pub trait Service: Send + Sync + 'static {
    /// The per-connection engine.
    type Session: Session;

    /// The SCRAM verifier of `user` for `database`, or `None` when there is no
    /// such role, in which case the wire runs a mock exchange that fails as a
    /// wrong password does.
    fn verifier(&self, user: &str, database: &str) -> Option<Verifier>;

    /// A server secret the mock exchange derives its salt from, so an unknown
    /// user's salt is stable and indistinguishable from a real one.
    fn mock_secret(&self) -> [u8; 32];

    /// Opens a session after authentication. Refusing a startup parameter or
    /// the database returns the `FATAL` error to send. `pid` is the process
    /// id `BackendKeyData` reports, which `pg_backend_pid()` and
    /// `pg_stat_activity` show.
    fn open(
        &self,
        startup: &Startup,
        pid: u32,
        cancel: CancelFlag,
    ) -> impl Future<Output = Result<Self::Session, PgError>> + Send;

    /// Opens a session that ran at another node, like [`open`](Service::open). The client is
    /// connected already, so no limit on connections is to refuse it.
    fn reopen(
        &self,
        startup: &Startup,
        pid: u32,
        cancel: CancelFlag,
    ) -> impl Future<Output = Result<Self::Session, PgError>> + Send {
        self.open(startup, pid, cancel)
    }
}

/// The transaction block a session is in when it goes on elsewhere.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Block {
    /// None.
    None,
    /// One that has only begun: nothing was done in it.
    Begun,
    /// One whose transaction is lost, which the client has not been told: its next statement fails
    /// with `40001`, unless it is `ROLLBACK`.
    Lost,
    /// A failed one.
    Failed,
}

/// What a command did to a session's named prepared statements.
#[derive(Debug)]
pub enum Change<S> {
    /// `PREPARE` made one.
    Prepared {
        /// Its name, which no other has.
        name: String,
        /// Its text, without the `PREPARE`.
        sql: String,
        /// As [`Session::parse`] gives it.
        statement: S,
        /// As [`Session::parse`] gives it.
        desc: StatementDesc,
    },
    /// `DEALLOCATE` dropped the one of this name.
    Dropped(String),
    /// `DISCARD ALL` or `DEALLOCATE ALL` dropped every one.
    DroppedAll,
}

/// What a client's message made of a named statement.
#[derive(Clone, Copy, Debug)]
pub enum Named<'a, S> {
    /// It was prepared.
    Here(&'a S),
    /// It was prepared from this text and these types at the node that the session comes from.
    Elsewhere(&'a str, &'a [u32]),
    /// It was closed.
    Closed,
}

/// One client session's engine.
pub trait Session: Send {
    /// A prepared statement.
    type Statement: Send + Sync;
    /// A bound portal, or a running simple query.
    type Portal: Send;

    /// Reports the run-time parameters `ParameterStatus` carries, in order.
    fn parameter_status(&self, report: &mut dyn FnMut(&str, &str));

    /// Reports the reported parameters that changed since they were last told, just before
    /// `ReadyForQuery`, as `ReportChangedGUCOptions` does.
    fn changed_parameters(&mut self, report: &mut dyn FnMut(&str, &str)) {
        let _ = report;
    }

    /// The transaction status for `ReadyForQuery`.
    fn tx_status(&self) -> TxStatus;

    /// It was told that it is ready, and its portals have ended if they had to: it may let go of what it kept
    /// for the next step of a query.
    fn waits(&mut self) {}

    /// Starts a simple query: one or more statements, run by [`Session::next`].
    fn query(&mut self, sql: &str) -> impl Future<Output = Result<Self::Portal, PgError>> + Send;

    /// Prepares a statement with the parameter types the client declared (0 = unspecified).
    fn parse(
        &mut self,
        sql: &str,
        param_types: &[u32],
    ) -> impl Future<Output = Result<(Self::Statement, StatementDesc), PgError>> + Send;

    /// Binds parameters to a statement, with the result formats the client asked for.
    fn bind(
        &mut self,
        statement: &Self::Statement,
        params: Params<'_>,
        result_formats: &[Format],
    ) -> impl Future<Output = Result<Self::Portal, PgError>> + Send;

    /// Runs a portal a step further. One that fails stays, and refuses to run again.
    /// It writes to `out`: at most one batch of
    /// rows (at most `max_rows` of them) per call, so the wire can send it
    /// before the next. A simple query writes each statement's fields, rows
    /// and tag in turn and is done after the last; an `Execute` is done after
    /// its tag, `PortalSuspended` or `EmptyQueryResponse`.
    fn next(
        &mut self,
        portal: &mut Self::Portal,
        max_rows: u64,
        out: &mut Output<'_>,
    ) -> impl Future<Output = Result<Progress, PgError>> + Send;

    /// Takes the next bytes of the rows that `portal` reads from the client, cut anywhere. Only
    /// notices are written to `out`.
    fn copy_data(
        &mut self,
        portal: &mut Self::Portal,
        data: &[u8],
        out: &mut Output<'_>,
    ) -> impl Future<Output = Result<(), PgError>> + Send {
        let _ = (portal, data, out);
        async { Ok(()) }
    }

    /// There are no more rows for `portal` to read.
    fn copy_done(
        &mut self,
        portal: &mut Self::Portal,
        out: &mut Output<'_>,
    ) -> impl Future<Output = Result<(), PgError>> + Send {
        let _ = (portal, out);
        async { Ok(()) }
    }

    /// `e`, for which `portal` reads no more rows and has failed, with where it was.
    fn copy_failed(&self, portal: &mut Self::Portal, e: PgError) -> PgError {
        let _ = portal;
        e
    }

    /// Whether `portal` is still there: one ends with the transaction or the subtransaction it was
    /// made in. The wire asks before each message that names it.
    fn has_portal(&self, portal: &Self::Portal) -> bool {
        let _ = portal;
        true
    }

    /// What the commands that just ran did to the named prepared statements, one after the other;
    /// asked after each statement until there is no more.
    fn changed_statement(&mut self) -> Option<Change<Self::Statement>> {
        None
    }

    /// A client's message, or a move from another node, changed what statement `name` is, so that
    /// `EXECUTE` finds it.
    fn note_statement(&mut self, name: &str, now: Named<'_, Self::Statement>) {
        let _ = (name, now);
    }

    /// `Sync`: ends the implicit transaction of an extended-query batch.
    fn sync(&mut self) -> impl Future<Output = Result<(), PgError>> + Send;

    /// Whether the session can go on here. False only while its data is served elsewhere, or by
    /// nobody, and it has no transaction or one in which nothing was done: a block's
    /// [`modes`](Session::modes) are all there is of it.
    fn serves(&self) -> bool {
        true
    }

    /// Writes the settings to `to` if they changed since the last call; true if it did. In a block
    /// they are those that its rollback would leave. Asked before each `ReadyForQuery` of a movable
    /// session.
    fn export(&mut self, to: &mut Vec<u8>) -> bool {
        let _ = to;
        false
    }

    /// The open block's modes, as [`resume`](Session::resume) reads them. Asked before each
    /// `ReadyForQuery` in a block of a movable session.
    fn modes(&self) -> u8 {
        0
    }

    /// Goes on as a session that began elsewhere: with the settings it exported last, and in the
    /// block that `block` says, of `modes`. If that is lost the client may know other settings.
    fn resume(&mut self, settings: &[u8], block: Block, modes: u8) -> Result<(), PgError> {
        let _ = (settings, block, modes);
        Ok(())
    }

    /// The client was just sent an `ERROR`, raised by this session or by the
    /// wire itself (an unknown statement or portal, a parameter count, a bad
    /// format code). End the transaction as Postgres's
    /// `AbortCurrentTransaction` does: a block fails until `ROLLBACK`, an
    /// implicit transaction rolls back. Called after the session's own
    /// errors too, so it must be idempotent.
    fn error_sent(&mut self);

    /// `Describe` of a prepared statement checks it again first, as Postgres
    /// revalidates its plan cache: a new description when what it reads has
    /// changed, `None` when the one from `Parse` stands, or the error that
    /// planning it now raises (a dropped cursor, a dropped table).
    fn revalidate(
        &mut self,
        statement: &Self::Statement,
    ) -> impl Future<Output = Result<Option<StatementDesc>, PgError>> + Send {
        let _ = statement;
        async { Ok(None) }
    }

    /// SQL cursors (`DECLARE`) share the protocol's portal names, as Postgres
    /// keeps one portal table. `Describe` of a portal name the wire does not
    /// hold asks here: the cursor's columns (`Some(None)` when it returns no
    /// rows), or `None` when there is no such cursor.
    fn cursor_fields(&self, name: &str) -> Option<Option<Vec<Field>>> {
        let _ = name;
        None
    }

    /// `Close` of a portal name the wire does not hold closes the cursor of
    /// that name, if there is one.
    fn close_cursor(&mut self, name: &str) {
        let _ = name;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_follow_postgres_rule() {
        assert_eq!(Format::pick(&[], 3), Format::Text);
        assert_eq!(Format::pick(&[Format::Binary], 3), Format::Binary);
        assert_eq!(
            Format::pick(&[Format::Text, Format::Binary], 1),
            Format::Binary
        );
        assert_eq!(
            Format::pick(&[Format::Text, Format::Binary], 5),
            Format::Text
        );
        assert_eq!(Format::from_code(1), Some(Format::Binary));
        assert_eq!(Format::from_code(2), None);
    }

    #[test]
    fn params_iterate_formats_and_nulls() {
        let values = [0, 0, 0, 1, b'7', 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0];
        let one = Params {
            portal: "",
            formats: &[0, 1],
            count: 3,
            values: &values,
        };
        let got: Vec<_> = one.iter().collect();
        assert_eq!(got.len(), 3);
        assert_eq!(one.len(), 3);
        assert!(!one.is_empty() && Params::EMPTY.is_empty());
        assert!(got.iter().all(|p| p.format == Format::Binary));
        assert_eq!(got[0].value, Some(&b"7"[..]));
        assert_eq!(got[1].value, None);
        assert_eq!(got[2].value, Some(&b""[..]));
        let per = Params {
            portal: "",
            formats: &[0, 0, 0, 1, 0, 0],
            count: 3,
            values: &values,
        };
        let f: Vec<_> = per.iter().map(|p| p.format).collect();
        assert_eq!(f, [Format::Text, Format::Binary, Format::Text]);
        let none = Params {
            portal: "",
            formats: &[],
            count: 1,
            values: &values[..5],
        };
        assert_eq!(none.iter().next().unwrap().format, Format::Text);
    }
}
