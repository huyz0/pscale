//! Why a value cannot be.

/// An error in Postgres's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The SQLSTATE.
    pub state: &'static str,
    /// The message.
    pub message: String,
}

/// `syntax_error`.
pub(crate) const SYNTAX: &str = "42601";
/// `program_limit_exceeded`.
pub(crate) const LIMIT: &str = "54000";
/// `statement_too_complex`.
pub(crate) const TOO_DEEP: &str = "54001";
/// `invalid_parameter_value`.
pub(crate) const PARAMETER: &str = "22023";
/// `protocol_violation`.
pub(crate) const PROTOCOL: &str = "08P01";
/// `internal_error`, which Postgres gives for broken binary values.
pub(crate) const INTERNAL: &str = "XX000";

pub(crate) fn refused(state: &'static str, message: impl Into<String>) -> Refused {
    Refused {
        state,
        message: message.into(),
    }
}
