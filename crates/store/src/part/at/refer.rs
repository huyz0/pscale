//! The question whether there is a row to refer to, in one group.

use pscale_txn::View;

use super::super::Part;
use super::super::said::Op;
use super::At;
use crate::StoreError;

impl At<'_> {
    /// [`Txn::refer`](crate::Txn::refer), in one message to another node.
    pub async fn refer(
        &self,
        view: View,
        key: &[u8],
        heap: Option<u32>,
    ) -> Result<bool, StoreError> {
        let Some((a, part)) = &self.part else {
            return self.txn.refer(view, key, heap).await;
        };
        let (now, view) = (a.state().now, view.into());
        let r = async {
            match part {
                Part::Here(p) => {
                    p.follow(now).await?;
                    p.refer(view, key, heap).await
                }
                Part::There(p) => p.ask(now, Op::Refer(view, key, heap)).await,
            }
        };
        self.txn.fails(r.await)
    }
}
