//! The rows that a query locks.

use std::sync::Arc;

use pscale_exec::plan::{IfHeld, Strength};

use super::ColId;
use crate::catalog::TableDef;

/// A table whose rows a query locks (`RowMarkClause`).
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// The table.
    pub table: Arc<TableDef>,
    /// The ids of its scan's columns.
    pub cols: Vec<ColId>,
    /// How strong the locks are.
    pub strength: Strength,
    /// What to do about a row that another transaction has locked.
    pub held: IfHeld,
}

impl Mark {
    /// Its columns that are the table's primary key, or the hidden row id.
    pub fn key(&self) -> Vec<ColId> {
        let mut key = self.own_key();
        let by = self.table.divided.iter().flat_map(|d| &d.columns);
        for c in by.map(|c| self.cols[*c]) {
            if !key.contains(&c) {
                key.push(c);
            }
        }
        key
    }

    fn own_key(&self) -> Vec<ColId> {
        match &self.table.primary_key {
            Some(key) => key.iter().map(|&k| self.cols[k]).collect(),
            // A catalog that tells of no row id has it last.
            None => {
                let mut all = self.cols.iter().zip(&self.table.columns);
                let id = all.find(|(_, c)| c.is_row_id()).map(|(id, _)| id);
                id.or(self.cols.last()).copied().into_iter().collect()
            }
        }
    }
}

/// One of the tables, functions and subqueries that a row to lock is joined from.
#[derive(Clone, Debug, PartialEq)]
pub struct Leaf {
    /// The init that stands for its row.
    pub work: u32,
    /// The columns that are read of it.
    pub cols: Vec<ColId>,
    /// One of `cols`, never null, if an outer join may find no row of it.
    pub found: Option<ColId>,
}
