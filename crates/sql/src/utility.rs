//! The commands that are not planned: transactions, settings and definitions, as typed values.
//!
//! [`text_of`] finds the statements of a simple query's text and [`utility`] reads one. What a
//! command does is its runner's business; what its text alone decides (a wrong modifier, a
//! column named twice) is refused here with Postgres's error.

mod alter;
mod copy;
mod cursor;
mod default;
mod define;
mod explain;
mod foreign;
mod index;
mod sequence;
mod storage;
mod view;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    CreatedbStmt, DefElem, DiscardMode, Node, RawStmt, TransactionStmt, TransactionStmtKind,
    VariableSetKind, VariableSetStmt, a_const,
};
use pscale_exec::scalar::{Style, interval, interval_in, ops::to_text};
use pscale_exec::types::Datum;

pub use alter::add::{AddedColumn, WrittenColumn};
pub use alter::rename::{Kind, Part as Renamed, Rename};
pub use alter::retype::{Retyped, WrittenType, retyped_check, retyped_default};
pub use alter::{Action, AlterTable, Expression, Pass, Written};
pub use copy::{Columns, Copied, Copy, CopyFormat, CopyOptions, Header, Part};
pub use cursor::{Declare, Execute, Fetch, Given, Prepare, Towards};
pub use default::{check_reads, renamed};
pub use define::{
    CreateTable, KeyDef, NameCheck, NewCheck, NewSequence, NewTable, TableName, is_system_column,
    on_system_column,
};
pub use explain::{Explain, Explained};
pub use foreign::NewForeign;
pub use index::{CreateIndex, Drop, key_type};
pub use sequence::{AlterSequence, CreateSequence, OwnedBy, SequenceChange, SequenceOptions};
pub use view::{CreateView, NewView};

use crate::bind::{inner, string};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::plan::from_exec;
use crate::types::INTERVAL;

/// The isolation levels `SET TRANSACTION` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// Run as `READ COMMITTED`, as Postgres does.
    ReadUncommitted,
    /// `READ COMMITTED`.
    ReadCommitted,
    /// `REPEATABLE READ`.
    RepeatableRead,
    /// `SERIALIZABLE`.
    Serializable,
}

/// One transaction mode, in the order written: a later one of the same kind wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `ISOLATION LEVEL ...`.
    Isolation(Level),
    /// `READ ONLY` or `READ WRITE`.
    ReadOnly(bool),
    /// `[NOT] DEFERRABLE`.
    Deferrable(bool),
}

/// A value of a `SET` list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetValue {
    /// A string or a bare word.
    Text(String),
    /// A number, as written.
    Number(String),
}

impl SetValue {
    /// Its text.
    pub fn as_str(&self) -> &str {
        match self {
            SetValue::Text(s) | SetValue::Number(s) => s,
        }
    }
}

/// A command the planner does not take.
#[derive(Clone, Debug, PartialEq)]
pub enum Utility {
    /// `BEGIN` or `START TRANSACTION`; `start` is the latter, which only its tag tells apart.
    Begin {
        /// Written `START TRANSACTION`.
        start: bool,
        /// The modes.
        modes: Vec<Mode>,
    },
    /// `COMMIT` or `END`.
    Commit {
        /// `AND CHAIN`.
        chain: bool,
    },
    /// `ROLLBACK` or `ABORT`.
    Rollback {
        /// `AND CHAIN`.
        chain: bool,
    },
    /// `SAVEPOINT name`.
    Savepoint(String),
    /// `RELEASE [SAVEPOINT] name`.
    Release(String),
    /// `ROLLBACK TO [SAVEPOINT] name`.
    RollbackTo(String),
    /// `SET [LOCAL] TRANSACTION modes`.
    SetTransaction(Vec<Mode>),
    /// `SET SESSION CHARACTERISTICS AS TRANSACTION modes`.
    SetCharacteristics(Vec<Mode>),
    /// `SET [LOCAL] name = values`.
    Set {
        /// The setting, as written.
        name: String,
        /// Its values; empty for `DEFAULT`.
        values: Vec<SetValue>,
        /// `LOCAL`.
        local: bool,
    },
    /// `RESET name`.
    Reset(String),
    /// `RESET ALL`.
    ResetAll,
    /// `SET CONSTRAINTS`: those named, or all, and whether they are deferred.
    SetConstraints(Vec<TableName>, bool),
    /// `SHOW name`; `SHOW ALL` has the name `all`.
    Show(String),
    /// `DISCARD ALL`.
    DiscardAll,
    /// `DEALLOCATE ALL`.
    DeallocateAll,
    /// `DISCARD PLANS`, `SEQUENCES` or `TEMP`, by its tag.
    Discard(&'static str),
    /// `CREATE TABLE`.
    CreateTable(Box<CreateTable>),
    /// `ALTER TABLE`.
    AlterTable(Box<AlterTable>),
    /// `ALTER ... RENAME`.
    Rename(Box<Rename>),
    /// `CREATE INDEX`.
    CreateIndex(Box<CreateIndex>),
    /// `DROP TABLE`.
    DropTable(Drop),
    /// `DROP INDEX`.
    DropIndex(Drop),
    /// `CREATE VIEW`.
    CreateView(Box<CreateView>),
    /// `DROP VIEW`.
    DropView(Drop),
    /// `CREATE SEQUENCE`.
    CreateSequence(Box<CreateSequence>),
    /// `ALTER SEQUENCE` with options.
    AlterSequence(Box<AlterSequence>),
    /// `DROP SEQUENCE`.
    DropSequence(Drop),
    /// `COPY`.
    Copy(Box<Copy>),
    /// `DECLARE`.
    Declare(Box<Declare>),
    /// `FETCH` or `MOVE`.
    Fetch(Fetch),
    /// `CLOSE` of a cursor, or of all.
    Close(Option<String>),
    /// `PREPARE`.
    Prepare(Box<Prepare>),
    /// `EXECUTE`.
    Execute(Box<Execute>),
    /// `EXPLAIN`.
    Explain(Box<Explain>),
    /// `DEALLOCATE` of one statement.
    Deallocate(String),
    /// `CREATE EXTENSION` of `vector` or `pg_textsearch`, which every database has already.
    CreateExtension,
    /// `CREATE DATABASE name [WITH anchor = group, spread = true]`.
    CreateDatabase {
        /// Its name.
        name: String,
        /// The group its data is to lie in; none if that is left to the server.
        anchor: Option<u64>,
        /// Whether its tables may lie in other groups than that.
        spread: bool,
    },
}

impl Utility {
    /// The command tag Postgres answers when it succeeds; a failed `COMMIT` answers `ROLLBACK`.
    pub fn tag(&self) -> &'static str {
        match self {
            Utility::Begin { start: false, .. } => "BEGIN",
            Utility::Begin { start: true, .. } => "START TRANSACTION",
            Utility::Commit { .. } => "COMMIT",
            Utility::Rollback { .. } | Utility::RollbackTo(_) => "ROLLBACK",
            Utility::Savepoint(_) => "SAVEPOINT",
            Utility::Release(_) => "RELEASE",
            Utility::SetTransaction(_) | Utility::SetCharacteristics(_) | Utility::Set { .. } => {
                "SET"
            }
            Utility::SetConstraints(..) => "SET CONSTRAINTS",
            Utility::Reset(_) | Utility::ResetAll => "RESET",
            Utility::Show(_) => "SHOW",
            Utility::DiscardAll => "DISCARD ALL",
            Utility::DeallocateAll => "DEALLOCATE ALL",
            Utility::Discard(tag) => tag,
            Utility::CreateTable(_) => "CREATE TABLE",
            Utility::AlterTable(a) => a.of.tag(),
            Utility::Rename(r) => r.of.tag(),
            Utility::CreateIndex(_) => "CREATE INDEX",
            Utility::DropTable(_) => "DROP TABLE",
            Utility::DropIndex(_) => "DROP INDEX",
            Utility::CreateView(_) => "CREATE VIEW",
            Utility::DropView(_) => "DROP VIEW",
            Utility::CreateSequence(_) => "CREATE SEQUENCE",
            Utility::AlterSequence(_) => "ALTER SEQUENCE",
            Utility::DropSequence(_) => "DROP SEQUENCE",
            Utility::Copy(_) => "COPY",
            Utility::Declare(_) => "DECLARE CURSOR",
            Utility::Fetch(f) if f.moves => "MOVE",
            Utility::Fetch(_) => "FETCH",
            Utility::Close(Some(_)) => "CLOSE CURSOR",
            Utility::Close(None) => "CLOSE CURSOR ALL",
            Utility::Prepare(_) => "PREPARE",
            // It answers as what it runs.
            Utility::Execute(_) => "EXECUTE",
            Utility::Explain(_) => "EXPLAIN",
            Utility::Deallocate(_) => "DEALLOCATE",
            Utility::CreateExtension => "CREATE EXTENSION",
            Utility::CreateDatabase { .. } => "CREATE DATABASE",
        }
    }

    /// Whether it may run in a transaction that has failed: only its end, or a return to a
    /// savepoint (`IsTransactionExitStmt`).
    pub fn ends_failed_block(&self) -> bool {
        matches!(
            self,
            Utility::Commit { .. } | Utility::Rollback { .. } | Utility::RollbackTo(_)
        )
    }
}

/// The text of a statement within `sql`, as the grammar bounded it.
pub fn text_of<'a>(sql: &'a str, raw: &RawStmt) -> &'a str {
    let start = usize::try_from(raw.stmt_location).unwrap_or(0);
    let end = match usize::try_from(raw.stmt_len) {
        Ok(n) if n > 0 => start + n,
        _ => sql.len(),
    };
    sql.get(start..end).unwrap_or(sql)
}

/// The command `raw` is, or `None` if the binder takes it or refuses it. `sql` is the text it
/// was parsed from, for the positions in errors.
pub fn utility(raw: &RawStmt, sql: &str) -> SqlResult<Option<Utility>> {
    let Some(node) = raw.stmt.as_deref().and_then(inner) else {
        return Ok(None);
    };
    Ok(Some(match node {
        N::TransactionStmt(t) => transaction(t)?,
        N::VariableSetStmt(s) => set(s)?,
        N::ConstraintsSetStmt(s) => {
            let named = s.constraints.iter().filter_map(|c| match inner(c) {
                Some(N::RangeVar(r)) => Some(define::table_name(sql, Some(r))),
                _ => None,
            });
            Utility::SetConstraints(named.collect::<SqlResult<_>>()?, s.deferred)
        }
        N::VariableShowStmt(s) => Utility::Show(s.name.clone()),
        N::DiscardStmt(d) => match DiscardMode::try_from(d.target) {
            Ok(DiscardMode::DiscardPlans) => Utility::Discard("DISCARD PLANS"),
            Ok(DiscardMode::DiscardSequences) => Utility::Discard("DISCARD SEQUENCES"),
            Ok(DiscardMode::DiscardTemp) => Utility::Discard("DISCARD TEMP"),
            _ => Utility::DiscardAll,
        },
        N::DeallocateStmt(d) if d.isall => Utility::DeallocateAll,
        N::DeallocateStmt(d) => Utility::Deallocate(d.name.clone()),
        N::DeclareCursorStmt(d) => {
            Utility::Declare(Box::new(cursor::declare(sql, text_of(sql, raw), d)?))
        }
        N::FetchStmt(f) => Utility::Fetch(cursor::fetch(f)?),
        N::ClosePortalStmt(c) => {
            Utility::Close((!c.portalname.is_empty()).then(|| c.portalname.clone()))
        }
        N::PrepareStmt(p) => {
            Utility::Prepare(Box::new(cursor::prepare(sql, text_of(sql, raw), p)?))
        }
        N::ExecuteStmt(e) => {
            Utility::Execute(Box::new(cursor::execute(sql, text_of(sql, raw), e)?))
        }
        N::ExplainStmt(e) => {
            Utility::Explain(Box::new(explain::explain(sql, text_of(sql, raw), e)?))
        }
        N::CreateStmt(c) => Utility::CreateTable(Box::new(define::create_table(c, sql)?)),
        N::AlterTableStmt(a) => Utility::AlterTable(Box::new(alter::alter(a, sql)?)),
        N::RenameStmt(r) => Utility::Rename(Box::new(alter::rename::rename(r, sql)?)),
        N::IndexStmt(i) => Utility::CreateIndex(Box::new(index::create_index(sql, i)?)),
        N::DropStmt(d) => index::drop(d)?,
        N::CreateSeqStmt(c) => Utility::CreateSequence(Box::new(sequence::create(c, sql)?)),
        N::AlterSeqStmt(a) => Utility::AlterSequence(Box::new(sequence::alter(a, sql)?)),
        N::ViewStmt(v) => Utility::CreateView(Box::new(view::create(sql, text_of(sql, raw), v)?)),
        N::CopyStmt(c) => Utility::Copy(Box::new(copy::copy(sql, text_of(sql, raw), c)?)),
        N::CreatedbStmt(c) => create_database(c)?,
        N::CreateExtensionStmt(c) if matches!(&*c.extname, "vector" | "pg_textsearch") => {
            Utility::CreateExtension
        }
        N::CreateExtensionStmt(c) => {
            let message = format!("extension \"{}\" is not available", c.extname);
            return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, message));
        }
        _ => return Ok(None),
    }))
}

fn transaction(t: &TransactionStmt) -> SqlResult<Utility> {
    use TransactionStmtKind as K;
    let name = || t.savepoint_name.clone();
    Ok(match K::try_from(t.kind) {
        Ok(k @ (K::TransStmtBegin | K::TransStmtStart)) => Utility::Begin {
            start: k == K::TransStmtStart,
            modes: modes(&t.options)?,
        },
        Ok(K::TransStmtCommit) => Utility::Commit { chain: t.chain },
        Ok(K::TransStmtRollback) => Utility::Rollback { chain: t.chain },
        Ok(K::TransStmtSavepoint) => Utility::Savepoint(name()),
        Ok(K::TransStmtRelease) => Utility::Release(name()),
        Ok(K::TransStmtRollbackTo) => Utility::RollbackTo(name()),
        _ => return Err(SqlError::unsupported("two-phase commit")),
    })
}

/// A constant's value in a `SET` list or an option.
fn constant(n: &Node) -> Option<SetValue> {
    let N::AConst(c) = inner(n)? else {
        return string(n).map(|s| SetValue::Text(s.to_string()));
    };
    Some(match c.val.as_ref()? {
        a_const::Val::Ival(i) => SetValue::Number(i.ival.to_string()),
        a_const::Val::Fval(f) => SetValue::Number(f.fval.clone()),
        a_const::Val::Sval(s) => SetValue::Text(s.sval.clone()),
        a_const::Val::Boolval(b) => SetValue::Text(b.boolval.to_string()),
        a_const::Val::Bsval(_) => return None,
    })
}

/// A value of a `SET`: a constant, or an interval for a time zone, which is kept as the text
/// `INTERVAL '...'`.
fn set_value(n: &Node) -> SqlResult<SetValue> {
    if let Some(N::TypeCast(c)) = inner(n)
        && let Some(SetValue::Text(text)) = c.arg.as_deref().and_then(constant)
        && let Some(t) = define::column_type(c.type_name.as_ref(), "")?
        && t.oid == INTERVAL
    {
        let v = interval_in(text.as_bytes(), t.typmod, <&Style>::default());
        let v = v.and_then(|v| interval::round(v, t.typmod));
        let mut out = String::from("INTERVAL '");
        to_text(
            &Datum::Interval(v.map_err(from_exec)?),
            <&Style>::default(),
            &mut out,
        );
        out.push('\'');
        return Ok(SetValue::Text(out));
    }
    constant(n).ok_or_else(|| SqlError::unsupported("this SET value"))
}

/// `defGetBoolean` of a value.
fn boolean(n: &Node) -> Option<bool> {
    match inner(n) {
        Some(N::Integer(i)) => {
            return [false, true].into_iter().find(|b| i32::from(*b) == i.ival);
        }
        Some(N::Boolean(b)) => return Some(b.boolval),
        _ => {}
    }
    match &*string(n)?.to_ascii_lowercase() {
        "true" | "on" => Some(true),
        "false" | "off" => Some(false),
        _ => None,
    }
}

/// An option's value if it can be a group's number.
fn group_number(d: &DefElem) -> Option<u64> {
    match d.arg.as_deref().and_then(inner)? {
        N::Integer(i) => u64::try_from(i.ival).ok().filter(|n| *n > 0),
        _ => None,
    }
}

/// `CREATE DATABASE` and its options.
fn create_database(c: &CreatedbStmt) -> SqlResult<Utility> {
    let twice = || {
        let e = "conflicting or redundant options";
        Err(SqlError::new(SqlState::SYNTAX_ERROR, e))
    };
    let bad = |e: &str| SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e);
    let (mut anchor, mut spread) = (None, None);
    for n in &c.options {
        let Some(N::DefElem(d)) = inner(n) else {
            return Err(SqlError::unsupported("this CREATE DATABASE option"));
        };
        match &*d.defname {
            "anchor" if anchor.is_some() => return twice(),
            "spread" if spread.is_some() => return twice(),
            "anchor" => {
                let e = "anchor must be the number of a group";
                anchor = Some(group_number(d).ok_or_else(|| bad(e))?);
            }
            "spread" => {
                let e = "spread requires a Boolean value";
                // None is `DEFAULT`.
                let on = d.arg.as_deref().map_or(Some(false), boolean);
                spread = Some(on.ok_or_else(|| bad(e))?);
            }
            _ => return Err(SqlError::unsupported("CREATE DATABASE with options")),
        }
    }
    Ok(Utility::CreateDatabase {
        name: c.dbname.clone(),
        anchor,
        spread: spread.unwrap_or(false),
    })
}

/// The modes of a `BEGIN` or a `SET TRANSACTION`, which the grammar gives as options.
fn modes(options: &[Node]) -> SqlResult<Vec<Mode>> {
    let one = |d: &DefElem| {
        let v = d.arg.as_deref().and_then(constant);
        let v = v.as_ref().map_or("", SetValue::as_str);
        Some(match d.defname.as_str() {
            "transaction_isolation" => Mode::Isolation(match v {
                "read uncommitted" => Level::ReadUncommitted,
                "read committed" => Level::ReadCommitted,
                "repeatable read" => Level::RepeatableRead,
                "serializable" => Level::Serializable,
                _ => return None,
            }),
            "transaction_read_only" => Mode::ReadOnly(v != "0"),
            "transaction_deferrable" => Mode::Deferrable(v != "0"),
            _ => return None,
        })
    };
    options
        .iter()
        .map(|n| match inner(n) {
            Some(N::DefElem(d)) => one(d),
            _ => None,
        })
        .map(|m| m.ok_or_else(|| SqlError::unsupported("this transaction mode")))
        .collect()
}

fn set(s: &VariableSetStmt) -> SqlResult<Utility> {
    use VariableSetKind as K;
    let name = s.name.clone();
    Ok(match K::try_from(s.kind) {
        Ok(K::VarSetValue) => Utility::Set {
            values: s.args.iter().map(set_value).collect::<SqlResult<_>>()?,
            name,
            local: s.is_local,
        },
        Ok(K::VarSetDefault) => Utility::Set {
            name,
            values: Vec::new(),
            local: s.is_local,
        },
        Ok(K::VarSetMulti) => match name.as_str() {
            "TRANSACTION" => Utility::SetTransaction(modes(&s.args)?),
            "SESSION CHARACTERISTICS" => Utility::SetCharacteristics(modes(&s.args)?),
            _ => return Err(SqlError::unsupported("SET TRANSACTION SNAPSHOT")),
        },
        Ok(K::VarReset) => Utility::Reset(name),
        Ok(K::VarResetAll) => Utility::ResetAll,
        _ => return Err(SqlError::unsupported("SET ... FROM CURRENT")),
    })
}

/// `42601` as Postgres raises it past the grammar.
fn syntax(message: impl Into<String>, sql: &str, location: i32) -> SqlError {
    SqlError::at(SqlState::SYNTAX_ERROR, message, sql, location)
}

#[cfg(test)]
mod tests;
