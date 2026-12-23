//! Why handling a message stopped.

use std::io;

use crate::error::{PgError, code};

/// Why a message failed: an error to report, or the transport.
pub(crate) enum Failure {
    Pg(PgError),
    Io(io::Error),
}

impl From<PgError> for Failure {
    fn from(e: PgError) -> Self {
        Self::Pg(e)
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub(crate) fn no_statement(name: &str) -> PgError {
    if name.is_empty() {
        PgError::error(
            code::INVALID_STATEMENT_NAME,
            "unnamed prepared statement does not exist",
        )
    } else {
        PgError::error(
            code::INVALID_STATEMENT_NAME,
            format!("prepared statement \"{name}\" does not exist"),
        )
    }
}

pub(crate) fn no_portal(name: &str) -> PgError {
    PgError::error(
        code::INVALID_CURSOR_NAME,
        format!("portal \"{name}\" does not exist"),
    )
}
