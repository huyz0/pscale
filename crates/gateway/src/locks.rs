//! The tables that a statement locks before it runs: the one it writes, and those whose rows it locks.

use pscale_exec::plan::Strength;
use pscale_sql::plan::Program;
use pscale_txn::LockMode;

use crate::run::names;

/// The tables locked so far, by id.
#[derive(Default)]
pub(crate) struct Locked {
    /// The one that is written.
    written: Option<u64>,
    /// Those with rows to lock.
    rows: Vec<u64>,
}

impl Locked {
    pub(crate) fn add(&mut self, id: u64, mode: LockMode) {
        match mode {
            LockMode::KeyShare => self.rows.push(id),
            _ => self.written = Some(id),
        }
    }

    /// The next table of `program` that is to be locked, how, and the command as a read-only
    /// transaction refuses it.
    pub(crate) fn next(&self, program: &Program) -> Option<(u64, LockMode, &'static str)> {
        let (rows, what) = match program {
            Program::Read(q) => (q.locks(), None),
            Program::Write(w) => {
                let (what, _) = names(&w.kind);
                if self.written != Some(w.table.id) {
                    return Some((w.table.id, LockMode::Share, what));
                }
                (w.source.locks(), Some(what))
            }
        };
        let is_new = |id: &u64| self.written != Some(*id) && !self.rows.contains(id);
        let (table, _) = rows.iter().find(|(id, _)| is_new(id))?;
        // `CreateCommandName` goes by the first.
        let what = what.unwrap_or(match rows[0].1 {
            Strength::KeyShare => "SELECT FOR KEY SHARE",
            Strength::Share => "SELECT FOR SHARE",
            Strength::NoKeyUpdate => "SELECT FOR NO KEY UPDATE",
            Strength::Update => "SELECT FOR UPDATE",
        });
        Some((*table, LockMode::KeyShare, what))
    }
}
