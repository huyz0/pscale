//! Scans of a part's rows, by chunks: of another node's the next one is asked for ahead.

use std::ops::Bound;

use pscale_txn::TxnError;

use super::said::{Op, Point, ScanOf};
use super::{Across, Part};
use crate::{Chunk, StoreError};

impl Across {
    /// The next chunk of a scan of `part`, at `view` or of the newest versions.
    pub(super) async fn scan(
        &self,
        part: &Part,
        view: Option<Point>,
        (start, end): (Bound<&[u8]>, Bound<&[u8]>),
        chunk: &mut Chunk,
    ) -> Result<(), StoreError> {
        let p = match part {
            Part::Here(p) => {
                let now = self.state().now;
                p.follow(now).await?;
                return p.scan(view, (start, end), chunk).await;
            }
            Part::There(p) => p,
        };
        if chunk.is_done() {
            chunk.clear();
            return Ok(());
        }
        let ask = |scan: u64, after: Option<&[u8]>| {
            let now = self.state().now;
            let next = ScanOf {
                scan,
                view,
                start,
                end,
                after,
            };
            p.send(now, Op::Scan(next))
        };
        let (scan, asked) = match chunk.ahead.take() {
            Some(ahead) => ahead,
            None => {
                let scan = {
                    let mut s = self.state();
                    s.scans += 1;
                    s.scans
                };
                (scan, ask(scan, chunk.after()))
            }
        };
        let came = asked.answer().await?;
        chunk
            .fill_with(&came)
            .ok_or(StoreError::Txn(TxnError::NoSuchTxn))?;
        // Not of the newest versions, which the caller may change before it asks for more.
        if view.is_some() && chunk.more() {
            chunk.ahead = Some((scan, ask(scan, chunk.after())));
        }
        Ok(())
    }
}
