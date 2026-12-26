//! `BEGIN` and its kin, and `SET`.

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    DefElem, Node, TransactionStmt, TransactionStmtKind, VariableSetKind, VariableSetStmt, a_const,
};
use pscale_exec::scalar::{Style, interval, interval_in, ops::to_text};
use pscale_exec::types::Datum;

use super::Utility;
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

/// `BEGIN`, `COMMIT` and their kin.
pub(super) fn transaction(t: &TransactionStmt) -> SqlResult<Utility> {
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
        && let Some(t) = super::define::column_type(c.type_name.as_ref(), "")?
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

/// `SET` and `RESET`.
pub(super) fn set(s: &VariableSetStmt) -> SqlResult<Utility> {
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
            _ if s.is_local => {
                let e = "SET LOCAL TRANSACTION SNAPSHOT is not implemented";
                return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
            }
            // The grammar has no third, and gives this one a string.
            _ => match s.args.first().and_then(constant) {
                Some(SetValue::Text(id)) => Utility::SetSnapshot(id),
                _ => return Err(SqlError::unsupported("SET TRANSACTION SNAPSHOT")),
            },
        },
        Ok(K::VarReset) => Utility::Reset(name),
        Ok(K::VarResetAll) => Utility::ResetAll,
        _ => return Err(SqlError::unsupported("SET ... FROM CURRENT")),
    })
}
