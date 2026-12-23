//! The errors and notices a client sees: Postgres's severity, SQLSTATE and
//! message fields. The front end raises its own (protocol errors) and passes
//! the engine's through unchanged.

use std::borrow::Cow;

/// Postgres's severities, as `ErrorResponse` and `NoticeResponse` name them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Severity {
    /// The statement failed; the session continues.
    Error,
    /// The session ends after this message.
    Fatal,
    /// A warning notice.
    Warning,
    /// A notice.
    Notice,
}

impl Severity {
    /// The name Postgres sends in both `S` and `V`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Fatal => "FATAL",
            Self::Warning => "WARNING",
            Self::Notice => "NOTICE",
        }
    }

    /// True for the severities sent as `NoticeResponse`.
    pub fn is_notice(self) -> bool {
        matches!(self, Self::Warning | Self::Notice)
    }
}

/// One error or notice.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PgError {
    /// Its severity.
    pub severity: Severity,
    /// The five-character SQLSTATE.
    pub code: [u8; 5],
    /// The primary message.
    pub message: Cow<'static, str>,
    /// An optional detail line.
    pub detail: Option<Cow<'static, str>>,
    /// An optional hint line.
    pub hint: Option<Cow<'static, str>>,
    /// A 1-based character position in the statement text.
    pub position: Option<u32>,
    /// Where it happened (`W`), such as the parameter being converted.
    pub context: Option<Cow<'static, str>>,
    /// The object it is about, boxed: few errors name one.
    pub object: Option<Box<ErrorObject>>,
}

/// The fields that name the object an error is about, as Postgres sends
/// them after `W`: `s` schema, `t` table, `c` column, `d` data type, `n`
/// constraint.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ErrorObject {
    /// `s`: the schema.
    pub schema: Option<Cow<'static, str>>,
    /// `t`: the table.
    pub table: Option<Cow<'static, str>>,
    /// `c`: the column.
    pub column: Option<Cow<'static, str>>,
    /// `d`: the data type.
    pub datatype: Option<Cow<'static, str>>,
    /// `n`: the constraint.
    pub constraint: Option<Cow<'static, str>>,
}

impl ErrorObject {
    /// The fields in the order Postgres sends them, with their codes.
    pub fn fields(&self) -> [(u8, Option<&str>); 5] {
        [
            (b's', self.schema.as_deref()),
            (b't', self.table.as_deref()),
            (b'c', self.column.as_deref()),
            (b'd', self.datatype.as_deref()),
            (b'n', self.constraint.as_deref()),
        ]
    }
}

impl PgError {
    /// An error with a message and no other field.
    pub fn new(severity: Severity, code: [u8; 5], message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            severity,
            code,
            message: message.into(),
            detail: None,
            hint: None,
            position: None,
            context: None,
            object: None,
        }
    }

    /// `ERROR` with `code`.
    pub fn error(code: [u8; 5], message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(Severity::Error, code, message)
    }

    /// `FATAL` with `code`.
    pub fn fatal(code: [u8; 5], message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(Severity::Fatal, code, message)
    }

    /// The same error with a detail line.
    pub fn with_detail(mut self, detail: impl Into<Cow<'static, str>>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// The same error with a context line.
    pub fn with_context(mut self, context: impl Into<Cow<'static, str>>) -> Self {
        self.context = Some(context.into());
        self
    }

    /// The same error naming the object it is about.
    pub fn with_object(mut self, object: ErrorObject) -> Self {
        self.object = Some(Box::new(object));
        self
    }

    /// The same error with a statement position.
    pub fn at(mut self, position: u32) -> Self {
        self.position = Some(position);
        self
    }

    /// The SQLSTATE as text.
    pub fn sqlstate(&self) -> &str {
        std::str::from_utf8(&self.code).unwrap_or("XX000")
    }
}

/// SQLSTATEs the front end raises itself.
pub mod code {
    /// `08P01` protocol violation.
    pub const PROTOCOL_VIOLATION: [u8; 5] = *b"08P01";
    /// `0A000` feature not supported.
    pub const FEATURE_NOT_SUPPORTED: [u8; 5] = *b"0A000";
    /// `28000` invalid authorization specification.
    pub const INVALID_AUTHORIZATION: [u8; 5] = *b"28000";
    /// `28P01` invalid password.
    pub const INVALID_PASSWORD: [u8; 5] = *b"28P01";
    /// `26000` invalid SQL statement name.
    pub const INVALID_STATEMENT_NAME: [u8; 5] = *b"26000";
    /// `34000` invalid cursor name.
    pub const INVALID_CURSOR_NAME: [u8; 5] = *b"34000";
    /// `42P05` duplicate prepared statement.
    pub const DUPLICATE_STATEMENT: [u8; 5] = *b"42P05";
    /// `42P03` duplicate cursor.
    pub const DUPLICATE_CURSOR: [u8; 5] = *b"42P03";
    /// `53200` out of memory.
    pub const OUT_OF_MEMORY: [u8; 5] = *b"53200";
    /// `57014` query canceled.
    pub const QUERY_CANCELED: [u8; 5] = *b"57014";
    /// `25P02` in failed SQL transaction.
    pub const IN_FAILED_TRANSACTION: [u8; 5] = *b"25P02";
    /// `22021` character not in repertoire.
    pub const BAD_ENCODING: [u8; 5] = *b"22021";
    /// `cannot_connect_now`.
    pub const CANNOT_CONNECT_NOW: [u8; 5] = *b"57P03";
    /// `transaction_resolution_unknown`.
    pub const TRANSACTION_RESOLUTION_UNKNOWN: [u8; 5] = *b"08007";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builders_set_their_fields() {
        let e = PgError::fatal(code::PROTOCOL_VIOLATION, "x")
            .with_detail("d")
            .at(3)
            .with_context("w");
        assert_eq!(e.context.as_deref(), Some("w"));
        assert_eq!(e.severity, Severity::Fatal);
        assert_eq!(e.sqlstate(), "08P01");
        assert_eq!(e.detail.as_deref(), Some("d"));
        assert_eq!(e.position, Some(3));
        assert_eq!(PgError::error(*b"\xff0000", "y").sqlstate(), "XX000");
        assert!(Severity::Warning.is_notice() && !Severity::Fatal.is_notice());
        let e = e.with_object(ErrorObject {
            table: Some("t".into()),
            constraint: Some("n".into()),
            ..ErrorObject::default()
        });
        let named: Vec<_> = e
            .object
            .unwrap()
            .fields()
            .iter()
            .filter_map(|&(c, v)| Some((c, v?.to_owned())))
            .collect();
        assert_eq!(named, [(b't', "t".to_owned()), (b'n', "n".to_owned())]);
        assert_eq!(Severity::Warning.as_str(), "WARNING");
    }
}
