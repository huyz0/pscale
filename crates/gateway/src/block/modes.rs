//! A transaction's modes.

use pscale_sql::utility::Level;
use pscale_txn::Isolation;

use crate::guc::Derived;

/// A transaction's modes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Modes {
    pub(crate) level: Level,
    pub(crate) read_only: bool,
    pub(crate) deferrable: bool,
}

/// The name of an isolation level.
pub(crate) fn level_name(level: Level) -> &'static str {
    match level {
        Level::ReadUncommitted => "read uncommitted",
        Level::ReadCommitted => "read committed",
        Level::RepeatableRead => "repeatable read",
        Level::Serializable => "serializable",
    }
}

pub(super) fn isolation(level: Level) -> Isolation {
    match level {
        Level::ReadUncommitted | Level::ReadCommitted => Isolation::ReadCommitted,
        Level::RepeatableRead => Isolation::RepeatableRead,
        Level::Serializable => Isolation::Serializable,
    }
}

impl Modes {
    pub(super) fn of(d: &Derived) -> Self {
        Modes {
            level: d.level,
            read_only: d.read_only,
            deferrable: d.deferrable,
        }
    }
}
