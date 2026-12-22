//! Transactions by number, each with a part in every group it reached.

use std::collections::BTreeMap;

use pscale_txn::Branch;

use crate::groups::*;
use crate::three::*;

/// A transaction's part in group `g`, begun if there is none.
pub fn part(s: &mut Groups, parts: &mut BTreeMap<usize, Branch>, n: u64, g: usize) -> Branch {
    *parts.entry(g).or_insert_with(|| {
        let r = s.rep(g);
        r.begin_part(name(n), BeginOptions::new(RC)).unwrap().1
    })
}

/// Transactions, each with its parts by group.
#[derive(Default)]
pub struct Txns(pub BTreeMap<u64, BTreeMap<usize, Branch>>);

impl Txns {
    /// `n` writes key `k` of group `g`; whether it has to wait.
    pub fn write(&mut self, s: &mut Groups, n: u64, g: usize, k: u8) -> bool {
        let b = part(s, self.0.entry(n).or_default(), n, g);
        let e = s.rep(g).engine().unwrap();
        let w = e.write(b.id, &key(k), Some(&[n as u8]), false).unwrap();
        matches!(w, Step::Wait(_))
    }

    pub fn check(&self, s: &mut Groups, n: u64, g: usize) -> Result<(), TxnError> {
        let id = self.0[&n][&g].id;
        s.rep(g).check_deadlock(id)
    }

    pub fn end(&mut self, s: &mut Groups, n: u64) {
        for (g, b) in self.0.remove(&n).into_iter().flatten() {
            s.rep(g).engine().unwrap().rollback(b.id).unwrap();
        }
    }

    pub fn of(&self, g: usize, id: u64) -> u64 {
        let mut all = self.0.iter();
        let found = all.find(|(_, p)| p.get(&g).is_some_and(|b| b.id == id));
        *found.expect("a transaction of the test").0
    }
}
