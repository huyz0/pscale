//! `LOCK TABLE`.

use pscale_sql::utility::TableName;
use pscale_sql::{SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::database::Database;
use crate::error::Error;

impl Database {
    /// Locks the table that `name` means on `path`, until `txn` ends, as [`Database::lock_table`] does.
    pub async fn lock_named(
        &self,
        txn: &Txn,
        name: &TableName,
        path: &[String],
        mode: LockMode,
    ) -> Result<(), Error> {
        let Some(found) = self.find_and_lock(txn, name, path, mode).await? else {
            return Err(self.undefined(txn, "relation", name).await);
        };
        if found.is_table() {
            return Ok(());
        }
        let e = format!("cannot lock relation \"{}\"", name.name);
        Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
            .with_detail(found.kind().unfit())
            .into())
    }
}
