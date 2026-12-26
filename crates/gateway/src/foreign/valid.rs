//! Whether the rows that a table has keep a foreign key that is new (`RI_Initial_Check`).

use std::collections::HashSet;
use std::pin::pin;
use std::sync::Arc;

use pscale_txn::{RowOp, RowOps};

use super::refer::{Refers, key_of};
use super::scan::Newest;
use crate::error::Result;
use crate::session::Session;

/// How many keys that were found are remembered: rows often refer to the same few.
const KNOWN: usize = 4_096;

impl Session {
    /// Tests all rows of `table`, whose writers wait, for its foreign key `id`.
    pub(crate) async fn validate(&mut self, (table, id): (u32, u32)) -> Result<()> {
        let mut seen = self.see().await?;
        let catalog = Arc::clone(&seen.catalog);
        let Some((child, k)) = key_of(&catalog, table, id) else {
            return Ok(());
        };
        if child.is_divided() {
            // Its partitions have keys of their own, which are tested.
            return Ok(());
        }
        let st = self.statement(&mut seen, Arc::default());
        let refers = Refers::new(&st, k, child).await?;
        let at = st.stop.unless(pin!(st.txn.at(child.group))).await?;
        let mut rows = Newest::new(&st, child, &k.columns)?;
        let mut known: HashSet<Vec<u8>> = HashSet::new();
        let (mut ops, mut of, mut key) = (RowOps::default(), Vec::new(), Vec::new());
        while rows.next(&at).await? {
            ops.clear();
            of.clear();
            // One that refers to what cannot be.
            let mut last = None;
            for n in 0..rows.len() {
                if refers.is_free(&st, rows.row(n), &mut key)? || known.contains(&key) {
                    continue;
                }
                if key.is_empty() {
                    last = Some(n);
                    break;
                }
                ops.push(RowOp::There(&key));
                of.push(n);
                if known.len() == KNOWN {
                    known.clear();
                }
                known.insert(key.clone());
            }
            let missing = refers.missing_of(&st, &ops).await?;
            if let Some(n) = missing.map(|i| of[i]).or(last) {
                return Err(refers.broken(&st, rows.row(n)));
            }
        }
        Ok(())
    }
}
