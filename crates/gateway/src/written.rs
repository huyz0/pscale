//! What a write is called, and what it hands on to its `RETURNING`.

use std::ops::Deref;

use pscale_exec::memory::Reservation;
use pscale_sql::plan::program::WriteKind;

use crate::error::Result;
use crate::run::Statement;

/// The rows a write keeps for its `RETURNING`, encoded and charged to the statement.
#[derive(Default)]
pub(crate) struct Written {
    rows: Vec<Vec<u8>>,
    /// None if there can be none.
    held: Option<Reservation>,
    /// Of those of a recheck: whether the first, what the changed row was joined to, stands for none.
    pub(crate) is_alone: bool,
}

impl Written {
    pub(crate) fn new(st: &Statement) -> Self {
        Written {
            rows: Vec::new(),
            held: Some(st.budget.reservation()),
            is_alone: false,
        }
    }

    /// Says that the changed row behind the first was joined to none.
    pub(crate) fn alone(&mut self) {
        self.is_alone = true;
    }

    pub(crate) fn push(&mut self, row: Vec<u8>) -> Result<()> {
        if let Some(held) = &mut self.held {
            held.grow(size_of::<Vec<u8>>() + row.capacity())?;
        }
        self.rows.push(row);
        Ok(())
    }
}

impl Deref for Written {
    type Target = [Vec<u8>];

    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

/// The name of a write in its errors, and its tag.
pub(crate) fn names(kind: &WriteKind) -> (&'static str, &'static str) {
    match kind {
        WriteKind::Insert => ("INSERT", "INSERT 0"),
        WriteKind::Update(_) => ("UPDATE", "UPDATE"),
        WriteKind::Delete => ("DELETE", "DELETE"),
        WriteKind::Merge(..) => ("MERGE", "MERGE"),
    }
}
