//! The databases of a group.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::types::Datum;
use pscale_sql::{SqlError, SqlState};
use pscale_store::{Limits, Store, Txn};
use pscale_txn::{BeginOptions, Insert, Isolation};
use tokio::sync::Mutex as AsyncMutex;

use crate::stored::{At, Cursor, DATABASES, text};
use crate::{Database, Error};

/// The directory's own database; those of users follow. Database 0 is the storage path's.
const DIRECTORY: u64 = 1;

/// The databases of a group by name, each opened once.
pub struct Directory {
    store: Store,
    open: Mutex<BTreeMap<u64, Arc<Database>>>,
    /// Held while a database is opened or created: rare, and an id must be given once.
    next: AsyncMutex<u64>,
}

impl Directory {
    /// Opens the directory of `store`.
    pub async fn open(store: Store) -> Result<Self, Error> {
        let txn = begin(&store)?;
        let mut next = DIRECTORY + 1;
        let rows = DATABASES.all(&txn, DIRECTORY, At::Latest, None).await?;
        for row in rows.iter() {
            next = next.max(id_of(row)? + 1);
        }
        drop(txn);
        Ok(Directory {
            store,
            open: Mutex::default(),
            next: AsyncMutex::new(next),
        })
    }

    /// The database `name`, `None` if there is none. An open one costs one read in memory.
    pub async fn find(&self, name: &str) -> Result<Option<Arc<Database>>, Error> {
        let row = DATABASES
            .latest(&begin(&self.store)?, DIRECTORY, &[text(name)])
            .await?;
        let Some(id) = row.map(id_of).transpose()? else {
            return Ok(None);
        };
        let opened = || {
            let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
            open.get(&id).cloned()
        };
        if let Some(db) = opened() {
            return Ok(Some(db));
        }
        let _opening = self.next.lock().await;
        if let Some(db) = opened() {
            return Ok(Some(db));
        }
        let db = Arc::new(Database::open(self.store.clone(), id).await?);
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.insert(id, Arc::clone(&db));
        Ok(Some(db))
    }

    /// `CREATE DATABASE`, in a transaction of its own.
    pub async fn create(&self, name: &str) -> Result<(), Error> {
        let mut next = self.next.lock().await;
        let id = i64::try_from(*next).map_err(|_| crate::stored::corrupt())?;
        let row = [text(name), Datum::Int8(id)];
        let (key, value) = (DATABASES.key(DIRECTORY, &row)?, DATABASES.value(&row)?);
        let txn = begin(&self.store)?;
        if txn.insert_unique(&key, &value).await? == Insert::Exists {
            return Err(SqlError::new(
                SqlState::DUPLICATE_DATABASE,
                format!("database \"{name}\" already exists"),
            )
            .into());
        }
        // Whatever the commit's outcome, the id is not given again.
        *next += 1;
        txn.commit().await?;
        Ok(())
    }
}

fn begin(store: &Store) -> Result<Txn, Error> {
    let opts = BeginOptions::new(Isolation::ReadCommitted);
    Ok(store.begin(opts, Limits::default())?)
}

fn id_of(row: Vec<Datum>) -> Result<u64, Error> {
    let mut c = Cursor::new(row);
    c.text()?;
    c.long()
}
