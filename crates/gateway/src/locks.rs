//! The tables that a statement locks before it runs: those it writes, and those whose rows it locks.

use std::sync::Arc;

use pscale_exec::ops::Ready;
use pscale_exec::plan::Strength;
use pscale_sql::plan::Program;
use pscale_sql::plan::program::Write;
use pscale_txn::LockMode;

use crate::run::names;

/// The tables locked so far, by id.
#[derive(Default)]
pub(crate) struct Locked {
    /// Those that are written.
    written: Vec<u64>,
    /// Those with rows to lock.
    rows: Vec<u64>,
}

impl Locked {
    pub(crate) fn add(&mut self, id: u64, mode: LockMode) {
        match mode {
            LockMode::KeyShare => self.rows.push(id),
            _ => self.written.push(id),
        }
    }

    /// The next table of `program` that is to be locked, how, and the command as a read-only
    /// transaction refuses it.
    pub(crate) fn next(&self, program: &Program) -> Option<(u64, LockMode, &'static str)> {
        let main = match program {
            Program::With(w) => &w.main,
            main => main,
        };
        let what = match main {
            Program::Write(w) => names(&w.kind).0,
            Program::Read(q) => reading(q),
            Program::With(_) => unreachable!("a statement has one WITH"),
        };
        let one = |w: &Arc<Write>| {
            let is_new = !self.written.contains(&w.table.id);
            let rows = || self.new_of(w.source.locks());
            { is_new.then_some((w.table.id, LockMode::Share)) }.or_else(rows)
        };
        let next = match program {
            Program::Read(_) => None,
            Program::Write(w) => one(w),
            Program::With(w) => w.writes().find_map(one),
        };
        let next = next.or_else(|| match main {
            Program::Read(q) => self.new_of(q.locks()),
            _ => None,
        });
        next.map(|(id, mode)| (id, mode, what))
    }

    /// The first of `rows` that is not locked yet.
    fn new_of(&self, rows: &[(u64, Strength)]) -> Option<(u64, LockMode)> {
        let is_new = |id: &u64| !self.written.contains(id) && !self.rows.contains(id);
        let (table, _) = rows.iter().find(|(id, _)| is_new(id))?;
        Some((*table, LockMode::KeyShare))
    }
}

/// `CreateCommandName` of the query `q`: it goes by the first rows that are locked.
fn reading(q: &Ready) -> &'static str {
    match q.locks().first() {
        None => "SELECT",
        Some((_, Strength::KeyShare)) => "SELECT FOR KEY SHARE",
        Some((_, Strength::Share)) => "SELECT FOR SHARE",
        Some((_, Strength::NoKeyUpdate)) => "SELECT FOR NO KEY UPDATE",
        Some((_, Strength::Update)) => "SELECT FOR UPDATE",
    }
}
