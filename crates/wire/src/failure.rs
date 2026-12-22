//! Why handling a message stopped.

use std::io;

use crate::PgError;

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
