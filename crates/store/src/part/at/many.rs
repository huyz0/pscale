//! Reads of many keys or short ranges in a group, in one message to another node.

use std::ops::RangeInclusive;

use pscale_sst::KeyRange;
use pscale_txn::wire::Wire;
use pscale_txn::{TxnError, View};

use super::At;
use crate::part::Part;
use crate::part::said::Op;
use crate::{Chunk, LOOKUPS, StoreError};

/// How many keys or ranges, of so `many`, a part answered with the rows that go into `chunk`.
fn counted(
    mut said: &[u8],
    many: RangeInclusive<usize>,
    chunk: &mut Chunk,
) -> Result<usize, StoreError> {
    let n = usize::take(&mut said).filter(|n| many.contains(n));
    let n = n.filter(|_| chunk.fill_with(said).is_some());
    n.ok_or(StoreError::Txn(TxnError::NoSuchTxn))
}

impl At<'_> {
    /// [`Txn::read_many`](crate::Txn::read_many), in one message to another node.
    pub async fn read_many(
        &self,
        view: View,
        keys: &[&[u8]],
        chunk: &mut Chunk,
    ) -> Result<usize, StoreError> {
        let Some((a, part)) = self.part.as_ref().filter(|_| !keys.is_empty()) else {
            return self.txn.read_many(view, keys, chunk).await;
        };
        let (now, view) = (a.state().now, view.into());
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.read_many(view, keys, chunk).await
                }
                Part::There(p) => {
                    let keys = &keys[..keys.len().min(LOOKUPS)];
                    let said = p.send(now, Op::Reads(view, keys.into())).answer().await?;
                    chunk.restart();
                    counted(&said, 1..=keys.len(), chunk)
                }
            }
        };
        self.txn.fails(r.await)
    }

    /// [`Txn::scan_many`](crate::Txn::scan_many), in one message to another node.
    pub async fn scan_many(
        &self,
        view: View,
        ranges: &[KeyRange],
        chunk: &mut Chunk,
    ) -> Result<usize, StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.scan_many(view, ranges, chunk).await;
        };
        let (now, view) = (a.state().now, view.into());
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.scan_many(view, ranges, chunk).await
                }
                Part::There(p) => {
                    let ranges = &ranges[..ranges.len().min(LOOKUPS)];
                    let said = p.send(now, Op::Few(view, ranges.into())).answer().await?;
                    chunk.restart();
                    counted(&said, 0..=ranges.len(), chunk)
                }
            }
        };
        self.txn.fails(r.await)
    }
}
