//! Rows that a transaction writes in whole sheets.

use std::sync::Arc;

use pscale_txn::{Sheet, View};

use super::At;
use crate::StoreError;
use crate::rows::apart;

impl At<'_> {
    /// [`Txn::write_sheet`](crate::Txn::write_sheet).
    pub async fn write_sheet(
        &self,
        view: View,
        sheet: &Arc<Sheet>,
    ) -> Result<Option<usize>, StoreError> {
        if self.part.is_none() && self.copies.is_empty() {
            return self.txn.write_sheet(view, sheet).await;
        }
        // Another group, and each copy, has them from this one row by row.
        let ops = apart(sheet);
        let (done, r) = self.run_rows(view, &ops, 0).await;
        r.map(|()| (done < ops.len()).then_some(done))
    }
}
