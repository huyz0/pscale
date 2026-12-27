//! Where tables go. Partitions of equal remainder of all tables with one modulus go to one group; a reference
//! table has a copy in each.

use pscale_exec::divide::Share;
use pscale_exec::types::Datum;
use pscale_sql::utility::Lies;
use pscale_sql::{SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::database::{Groups, Unnamed};
use crate::stored::{
    At, Cursor, EVERYWHERE, FORMAT_DIVIDED, GROUPS, PLACES, corrupt, id_datum, number,
};
use crate::{Database, Error};

#[cold]
fn not_spread() -> Error {
    let e = "the database is not spread over groups";
    SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e)
        .with_hint("CREATE DATABASE ... WITH spread = true makes one that is.")
        .into()
}

impl Database {
    /// Has the rows of new table `id` lie as its definition says, or as the server likes. One that is `divided`
    /// has none, and its lock is for definitions.
    pub(crate) async fn put_place(
        &self,
        txn: &Txn,
        id: u32,
        (lies, divided): (Option<Lies>, bool),
    ) -> Result<(), Error> {
        if divided {
            return match lies {
                Some(Lies::Everywhere) => {
                    let e = "a partitioned table with a copy in every group";
                    Err(SqlError::unsupported(e).into())
                }
                _ => Ok(()),
            };
        }
        let everywhere = self.is_spread() && self.groups.unnamed == Unnamed::Everywhere;
        let group = match lies.or(everywhere.then_some(Lies::Everywhere)) {
            Some(Lies::Everywhere) if !self.is_spread() => return Err(not_spread()),
            Some(Lies::Everywhere) => {
                self.raise_format(txn, FORMAT_DIVIDED).await?;
                self.spread_over(txn).await?;
                EVERYWHERE
            }
            Some(Lies::In(group)) => self.place(id, Some(group))?,
            None => self.place(id, None)?,
        };
        if group != self.home() {
            PLACES.put(txn, self.id(), &[id_datum(id), number(group)?])?;
        }
        Ok(())
    }

    /// The group for new table `id`, which its definition may have `named`.
    pub(crate) fn place(&self, id: u32, named: Option<u64>) -> Result<u64, Error> {
        let bad = |e: String| SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e);
        let Groups { all, unnamed } = &self.groups;
        match named {
            Some(g) if g == self.home() => Ok(g),
            Some(_) if !self.is_spread() => Err(not_spread()),
            Some(g) if !all.contains(&g) => Err(bad(format!("the server has no group {g}")).into()),
            Some(g) => Ok(g),
            None if *unnamed == Unnamed::InTurn && self.is_spread() && !all.is_empty() => {
                Ok(all[id as usize % all.len()])
            }
            None => Ok(self.home()),
        }
    }

    /// The group of table `id` as the newest catalog and this transaction have it.
    pub(crate) async fn group_of(&self, txn: &Txn, id: u32) -> Result<u64, Error> {
        if !self.is_spread() {
            return Ok(self.home());
        }
        let group = self.place_in(txn, id).await?;
        let group = group.filter(|g| *g != EVERYWHERE);
        Ok(group.unwrap_or(self.home()))
    }

    /// The groups that have the rows of table `id`, likewise.
    pub(crate) async fn groups_of(&self, txn: &Txn, id: u32) -> Result<Vec<u64>, Error> {
        if self.is_spread() && self.place_in(txn, id).await? == Some(EVERYWHERE) {
            return self.list(txn, At::Latest).await;
        }
        Ok(vec![self.group_of(txn, id).await?])
    }

    async fn place_in(&self, txn: &Txn, id: u32) -> Result<Option<u64>, Error> {
        let row = PLACES.latest(txn, self.id(), &[id_datum(id)]).await?;
        let group = row.map(|row| {
            let mut c = Cursor::new(row);
            c.id()?;
            c.long()
        });
        group.transpose()
    }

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
        let known = self.list(txn, At::Latest).await?;
        if !known.is_empty() {
            return Ok(known);
        }
        // Whoever else writes them does so before or after this transaction.
        let lock = GROUPS.key(self.id(), &[Datum::Int4(-1)])?;
        txn.lock_object(&lock, LockMode::Update).await?;
        let known = self.list(txn, At::Latest).await?;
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

    /// Those of the list as `at` sees it; none if it is not there yet.
    pub(crate) async fn list(&self, txn: &Txn, at: At) -> Result<Vec<u64>, Error> {
        let rows = GROUPS.all(txn, self.id(), at, None).await?;
        let group = |row: Vec<Datum>| {
            let mut c = Cursor::new(row);
            c.int()?;
            c.long()
        };
        rows.iter().map(group).collect()
    }
}
