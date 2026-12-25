//! How much there is in one group.

use std::ops::Bound;

use pscale_txlog::GroupId;

use super::super::said::Op;
use super::super::{Part, of_part};
use crate::{StoreError, Txn, Weight};

impl Txn {
    /// [`Txn::weigh`] in `group`, as [`Txn::at`] has it. Nothing fails with it: what cannot be asked has no
    /// weight, and the reads that follow tell why.
    pub async fn weigh_at(
        &self,
        group: GroupId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Option<Weight> {
        let across = self.across.as_ref().filter(|a| a.home.group != group);
        let Some(a) = across else {
            return self.weigh(start, end).await;
        };
        if !self.is_open() {
            return None;
        }
        match a.part(&self.store, group).await.ok()? {
            Part::Here(p) => p.weigh(start, end).await,
            Part::There(p) => {
                let now = a.state().now;
                p.ask(now, Op::Weigh(start, end)).await.ok()?
            }
        }
    }

    /// [`Txn::size`] in `group`.
    pub async fn size_at(
        &self,
        group: GroupId,
        start: Bound<&[u8]>,
        end: Bound<&[u8]>,
    ) -> Result<u64, StoreError> {
        let across = self.across.as_ref().filter(|a| a.home.group != group);
        let Some(a) = across else {
            return self.size(start, end).await;
        };
        let size = match a.part(&self.store, group).await? {
            Part::Here(p) => p.size(start, end).await,
            Part::There(p) => {
                let now = a.state().now;
                p.ask(now, Op::Size(start, end)).await
            }
        };
        size.map_err(of_part)
    }
}
