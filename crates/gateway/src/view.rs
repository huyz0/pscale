//! `CREATE VIEW`.

use std::pin::pin;

use pscale_sql::Catalog;
use pscale_sql::utility::CreateView;

use crate::error::Result;
use crate::session::Session;

impl Session {
    /// `CREATE VIEW`: the catalog that counts is the one seen after what the query names is locked.
    pub(crate) async fn create_view(&mut self, v: &CreateView) -> Result<()> {
        let mut seen = self.see().await?;
        let new = loop {
            let bind = &self.gucs.get().bind;
            let new = v.read(&self.sized(&seen), bind, &self.env())?;
            let hold = self
                .db
                .data
                .hold_needed(&seen.txn, &new.query, &seen.catalog);
            self.stop.unless(pin!(hold)).await?;
            let again = self.see().await?;
            let same = again.catalog.version() == seen.catalog.version();
            seen = again;
            if same {
                break new;
            }
        };
        let txn = self.define()?;
        let path = &self.gucs.get().bind.search_path;
        let made = self.db.data.create_view(&txn, v, &new, path);
        self.stop.unless(pin!(made)).await?;
        self.block.define();
        Ok(())
    }
}
