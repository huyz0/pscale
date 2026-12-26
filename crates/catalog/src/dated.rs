//! The catalog as it was at the one snapshot of a transaction.

use std::sync::{Arc, OnceLock};

use pscale_txn::View;

use crate::Error;
use crate::database::{Database, private_version};
use crate::snapshot::Snapshot;
use crate::stored::At;

/// The catalog that the snapshot of a transaction sees, where a newer one is there: names are looked
/// up in that, and the system tables show this. It is read when the first of them is.
pub struct Dated {
    view: View,
    then: OnceLock<Arc<Snapshot>>,
}

impl Dated {
    /// For a transaction whose snapshot is that of `view`, which it keeps readable while this is used.
    pub(crate) fn new(view: View) -> Self {
        let then = OnceLock::new();
        let view = View::at(view.ts(), 0, true);
        Dated { view, then }
    }

    /// It. A transaction of its own reads it: what a SERIALIZABLE one reads itself counts as read, and
    /// Postgres does not count its catalogs.
    pub async fn read(&self, db: &Database) -> Result<&Arc<Snapshot>, Error> {
        if let Some(s) = self.then.get() {
            return Ok(s);
        }
        let (txn, at) = (db.reader()?, At::View(self.view));
        let s = Snapshot::load(&txn, db, at, None, private_version()).await?;
        Ok(self.then.get_or_init(|| Arc::new(s)))
    }
}
