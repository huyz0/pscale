//! A view that stays readable in every group a database's tables lie in.

use std::collections::BTreeSet;

use pscale_store::{Pin, Txn};

use crate::{Database, Error};

impl Database {
    /// Keeps what `txn`'s statement sees readable until the answer is dropped, for other transactions
    /// too. A group keeps it from the first time it is read there, so each that has tables is read now.
    pub async fn pin(&self, txn: &Txn) -> Result<Pin, Error> {
        let pin = txn.pin(txn.look().await?)?;
        let mut groups = BTreeSet::new();
        if self.is_spread() {
            // Not the copy kept here, which may be older than the view.
            let catalog = self.last_committed().await?;
            groups.extend(catalog.tables().flat_map(|t| t.groups()));
            groups.remove(&self.home());
        }
        for group in groups {
            let at = txn.at(group).await?;
            // No row has this key; that there is none is not what counts.
            at.read(pin.view(), &self.id().to_be_bytes(), |_| ())
                .await?;
        }
        Ok(pin)
    }
}
