//! Where partitions go: those of equal remainder of all tables with one modulus to one group.

use pscale_exec::divide::Share;
use pscale_exec::types::Datum;
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::stored::{At, Cursor, GROUPS, corrupt, number};
use crate::{Database, Error};

impl Database {
    /// The group for a new partition with the rows of `share`.
    pub(super) async fn place_of(&self, txn: &Txn, share: Share) -> Result<u64, Error> {
        if !self.is_spread() {
            return Ok(self.home());
        }
        let all = self.spread_over(txn).await?;
        let at = share.remainder as usize % all.len().max(1);
        all.get(at).copied().ok_or_else(corrupt)
    }

    /// The groups that its tables are spread over. They are those that the server has when they are first asked for, for
    /// good: a table made later meets those from before, if the server got more groups in between.
    pub(crate) async fn spread_over(&self, txn: &Txn) -> Result<Vec<u64>, Error> {
        let known = self.list(txn).await?;
        if !known.is_empty() {
            return Ok(known);
        }
        // Whoever else writes them does so before or after this transaction.
        let lock = GROUPS.key(self.id(), &[Datum::Int4(-1)])?;
        txn.lock_object(&lock, LockMode::Update).await?;
        let known = self.list(txn).await?;
        if !known.is_empty() {
            return Ok(known);
        }
        let home = self.home();
        let others = self.groups().iter().copied().filter(|g| *g != home);
        let all: Vec<u64> = std::iter::once(home).chain(others).collect();
        for (at, group) in all.iter().enumerate() {
            let at = i32::try_from(at).map_err(|_| corrupt())?;
            GROUPS.put(txn, self.id(), &[Datum::Int4(at), number(*group)?])?;
        }
        Ok(all)
    }

    async fn list(&self, txn: &Txn) -> Result<Vec<u64>, Error> {
        let rows = GROUPS.all(txn, self.id(), At::Latest, None).await?;
        let group = |row: Vec<Datum>| {
            let mut c = Cursor::new(row);
            c.int()?;
            c.long()
        };
        rows.iter().map(group).collect()
    }
}
