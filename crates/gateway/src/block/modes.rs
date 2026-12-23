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
    /// For [`Modes::read`], at another node.
    pub(crate) fn code(self) -> u8 {
        let level = match self.level {
            Level::ReadUncommitted => 0,
            Level::ReadCommitted => 1,
            Level::RepeatableRead => 2,
            Level::Serializable => 3,
        };
        level | u8::from(self.read_only) << 2 | u8::from(self.deferrable) << 3
    }

    pub(super) fn read(code: u8) -> Self {
        Modes {
            level: match code & 3 {
                0 => Level::ReadUncommitted,
                1 => Level::ReadCommitted,
                2 => Level::RepeatableRead,
                _ => Level::Serializable,
            },
            read_only: code & 4 != 0,
            deferrable: code & 8 != 0,
        }
    }

    pub(super) fn of(d: &Derived) -> Self {
        Modes {
            level: d.level,
            read_only: d.read_only,
            deferrable: d.deferrable,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_read_as_it_was_written() {
        for code in 0..16 {
            let m = Modes::read(code);
            assert_eq!(m.code(), code);
        }
        let m = Modes::read(
            Modes {
                level: Level::Serializable,
                read_only: true,
                deferrable: false,
            }
            .code(),
        );
        assert_eq!(
            (m.level, m.read_only, m.deferrable),
            (Level::Serializable, true, false)
        );
    }
}
