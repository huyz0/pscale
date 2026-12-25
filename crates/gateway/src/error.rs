//! Every crate's errors as the one a client is sent.

use pscale_catalog::Violation;
use pscale_exec::ExecError;
use pscale_sql::SqlError;
use pscale_sql::plan::from_exec;
use pscale_store::{Store, StoreError};
use pscale_txn::TxnError;
use pscale_wire::{ErrorObject, PgError};

/// Why a statement failed, in one word on the way up.
#[derive(Debug)]
pub(crate) struct Failure(pub(crate) Box<PgError>);

pub(crate) type Result<T> = std::result::Result<T, Failure>;

/// An error with a message alone.
pub(crate) fn fail<T>(code: &[u8; 5], message: impl Into<String>) -> Result<T> {
    Err(PgError::error(*code, message.into()).into())
}

impl Failure {
    /// Whether a row broke a constraint, and not the store or the session.
    pub(crate) fn is_of_a_row(&self) -> bool {
        self.0.code.starts_with(b"23")
    }

    /// The same, its position counted from the start of a text that `before` precedes.
    pub(crate) fn shifted(mut self, before: &str) -> Self {
        if let Some(p) = &mut self.0.position {
            *p += u32::try_from(before.chars().count()).unwrap_or(0);
        }
        self
    }

    /// The same, its position counted from `before` characters earlier on.
    pub(crate) fn moved(mut self, before: u32) -> Self {
        if let Some(p) = &mut self.0.position {
            *p += before;
        }
        self
    }

    /// The same, where `context` says, which is behind what it says itself of where it is.
    pub(crate) fn within(self, context: String) -> Self {
        let context = match &self.0.context {
            Some(inner) => format!("{inner}\n{context}"),
            None => context,
        };
        self.0.with_context(context).into()
    }

    /// The same with a hint.
    pub(crate) fn with_hint(mut self, hint: &'static str) -> Self {
        self.0.hint = Some(hint.into());
        self
    }
}

impl From<Failure> for PgError {
    fn from(e: Failure) -> Self {
        *e.0
    }
}

impl From<PgError> for Failure {
    fn from(e: PgError) -> Self {
        Failure(Box::new(e))
    }
}

impl From<SqlError> for Failure {
    fn from(e: SqlError) -> Self {
        let mut out = PgError::error(e.code.0, e.message);
        out.detail = e.detail.map(Into::into);
        out.hint = e.hint.map(Into::into);
        out.position = e.position;
        out.context = e.context.map(Into::into);
        out.into()
    }
}

impl From<ExecError> for Failure {
    fn from(e: ExecError) -> Self {
        use pscale_exec::SqlState::Source;
        // What the store said in the middle of a scan ends what it ends elsewhere. A lock's failure has
        // words of its own.
        for same in [
            StoreError::Txn(TxnError::SerializationFailure),
            StoreError::NotServing,
        ] {
            if e.state == Source(same.sqlstate()) && e.message == same.to_string() {
                return same.into();
            }
        }
        from_exec(e).into()
    }
}

impl From<Violation> for Failure {
    fn from(v: Violation) -> Self {
        let e: Failure = v.error.into();
        let object = ErrorObject {
            schema: Some(v.schema.into()),
            table: Some(v.table.into()),
            column: v.column.map(Into::into),
            datatype: None,
            constraint: v.constraint.map(Into::into),
        };
        e.0.with_object(object).into()
    }
}

impl From<pscale_catalog::Error> for Failure {
    fn from(e: pscale_catalog::Error) -> Self {
        match e {
            pscale_catalog::Error::Sql(e) => e.into(),
            pscale_catalog::Error::Violation(v) => (*v).into(),
            pscale_catalog::Error::Store(e) => e.into(),
        }
    }
}

impl From<StoreError> for Failure {
    fn from(e: StoreError) -> Self {
        let mut code = [0; 5];
        code.copy_from_slice(e.sqlstate().as_bytes());
        match e {
            // `ReportSerializationFailure`: SSI; a changed row is `concurrent_update`'s.
            StoreError::Txn(TxnError::SerializationFailure) => Failure::from(PgError::error(
                code,
                "could not serialize access due to read/write dependencies among transactions",
            ))
            .with_hint("The transaction might succeed if retried."),
            // Nobody can use this session's store again: it stopped, or another node leads and what
            // the session knows may be old.
            StoreError::Stopped | StoreError::NotServing => {
                PgError::fatal(code, e.to_string()).into()
            }
            StoreError::Txn(e @ TxnError::ClockUnbounded) => {
                let hint = "Start this node with --clock-error to write to a spread database.";
                Failure::from(PgError::error(code, e.message())).with_hint(hint)
            }
            StoreError::Txn(e) if e != TxnError::NoSuchTxn => {
                PgError::error(code, e.message()).into()
            }
            _ => PgError::error(code, e.to_string()).into(),
        }
    }
}

/// `e`, which `store` said. Names who leads its group if this node does not.
pub(crate) fn elsewhere(store: &Store, e: pscale_catalog::Error) -> Failure {
    let refused = e == pscale_catalog::Error::Store(StoreError::NotServing);
    let mut e = Failure::from(e);
    if refused
        && !store.leads()
        && let Some(n) = store.leader()
    {
        e.0.hint = Some(format!("Node {n} serves the databases.").into());
    }
    e
}

/// `40001` for a row that a commit after the snapshot changed.
pub(crate) fn concurrent_update(e: StoreError) -> Failure {
    match e {
        StoreError::Txn(TxnError::SerializationFailure) => changed_since(),
        e => e.into(),
    }
}

/// The error itself.
pub(crate) fn changed_since() -> Failure {
    PgError::error(
        *b"40001",
        "could not serialize access due to concurrent update",
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pscale_wire::Severity;

    #[test]
    fn a_stopped_store_ends_the_session() {
        for e in [StoreError::Stopped, StoreError::NotServing] {
            assert_eq!(Failure::from(e).0.severity, Severity::Fatal);
        }
        // Also when a scan ran into it.
        let state = pscale_exec::SqlState::Source(StoreError::NotServing.sqlstate());
        let e = Failure::from(ExecError::new(state, StoreError::NotServing.to_string())).0;
        assert_eq!((e.severity, &e.code), (Severity::Fatal, b"57P03"));
        let e = Failure::from(StoreError::Txn(TxnError::ReadOnlyTransaction)).0;
        assert_eq!(e.severity, Severity::Error);
        assert_eq!(e.message, TxnError::ReadOnlyTransaction.message());
        // A transaction the store no longer has is not one the client never began.
        let e = StoreError::Txn(TxnError::NoSuchTxn);
        assert_eq!(Failure::from(e).0.message, e.to_string());
        assert_ne!(e.to_string(), TxnError::NoSuchTxn.message());
    }
}
