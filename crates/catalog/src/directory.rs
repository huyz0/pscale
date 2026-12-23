//! The databases of a server: their names, their ids and the groups they are in.

use pscale_exec::types::Datum;
use pscale_sql::{SqlError, SqlState};
use pscale_store::{Limits, Store, Txn};
use pscale_txn::{BeginOptions, Insert, Isolation, SPREAD};
use tokio::sync::Mutex;

use crate::Error;
use crate::stored::{ANCHORS, At, Cursor, DATABASES, corrupt, text};

/// The directory's own database; those of users follow. Database 0 is the storage path's.
const DIRECTORY: u64 = 1;

/// The group that keeps the directory, and every database that no row says is elsewhere.
const FIRST: u64 = 1;

/// Where a database is, which never changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Home {
    /// The database's id, with which all its keys begin.
    pub id: u64,
    /// Its anchor: the group whose leader runs its sessions.
    pub group: u64,
}

/// The databases by name. One value per term of the group that keeps them: it hands out the ids.
pub struct Directory {
    store: Store,
    /// The next id, but for the bit that a spread database's has. Held while a database is created: rare, and an id must be given once.
    next: Mutex<u64>,
}

impl Directory {
    /// Opens the directory of `store`.
    pub async fn open(store: Store) -> Result<Self, Error> {
        let txn = begin(&store)?;
        let mut next = DIRECTORY + 1;
        let rows = DATABASES.all(&txn, DIRECTORY, At::Latest, None).await?;
        for row in rows.iter() {
            next = next.max((id_of(row)? & !SPREAD) + 1);
        }
        drop(txn);
        Ok(Directory {
            store,
            next: Mutex::new(next),
        })
    }

    /// Where the database `name` is, `None` if there is none. Two reads in memory.
    pub async fn find(&self, name: &str) -> Result<Option<Home>, Error> {
        let txn = begin(&self.store)?;
        let row = DATABASES.latest(&txn, DIRECTORY, &[text(name)]).await?;
        let Some(id) = row.map(id_of).transpose()? else {
            return Ok(None);
        };
        // Written with the name, so it is there if the name is.
        let row = ANCHORS.latest(&txn, DIRECTORY, &[number(id)?]).await?;
        let group = row.map_or(Ok(FIRST), |row| {
            let mut c = Cursor::new(row);
            c.long()?;
            c.long()
        })?;
        Ok(Some(Home { id, group }))
    }

    /// `CREATE DATABASE`, in a transaction of its own; `spread`: its tables may lie in several groups.
    /// `anchor` picks the group by the id.
    pub async fn create(
        &self,
        name: &str,
        spread: bool,
        anchor: impl FnOnce(u64) -> u64,
    ) -> Result<Home, Error> {
        let mut next = self.next.lock().await;
        let id = if spread { *next | SPREAD } else { *next };
        let home = Home {
            id,
            group: anchor(id),
        };
        let row = [text(name), number(id)?];
        let (key, value) = (DATABASES.key(DIRECTORY, &row)?, DATABASES.value(&row)?);
        let txn = begin(&self.store)?;
        if txn.insert_unique(&key, &value).await? == Insert::Exists {
            return Err(SqlError::new(
                SqlState::DUPLICATE_DATABASE,
                format!("database \"{name}\" already exists"),
            )
            .into());
        }
        if home.group != FIRST {
            ANCHORS.put(&txn, DIRECTORY, &[number(id)?, number(home.group)?])?;
        }
        // Whatever the commit's outcome, the id is not given again.
        *next += 1;
        txn.commit().await?;
        Ok(home)
    }
}

fn begin(store: &Store) -> Result<Txn, Error> {
    let opts = BeginOptions::new(Isolation::ReadCommitted);
    Ok(store.begin(opts, Limits::default())?)
}

fn number(n: u64) -> Result<Datum, Error> {
    i64::try_from(n).map(Datum::Int8).map_err(|_| corrupt())
}

fn id_of(row: Vec<Datum>) -> Result<u64, Error> {
    let mut c = Cursor::new(row);
    c.text()?;
    c.long()
}
