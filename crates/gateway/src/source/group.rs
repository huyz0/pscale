//! The rows of one group, as a statement reads them.

use std::ops::Bound;
use std::sync::Arc;

use pscale_exec::Result;
use pscale_store::{Chunk, KeyRange, Txn, Weight};
use pscale_txn::View;

use super::settle;
use crate::stop::Stop;

/// The rows of one group; `None` for the transaction's own.
#[derive(Clone)]
pub(super) struct InGroup {
    pub(super) txn: Arc<Txn>,
    pub(super) stop: Arc<Stop>,
    pub(super) group: Option<u64>,
}

/// Reads the row under `key` into `row`, in the transaction's own group or the one given; false if
/// there is none.
pub(super) fn read(
    (txn, stop, group): (&Txn, &Stop, Option<u64>),
    view: View,
    key: &[u8],
    row: &mut Vec<u8>,
) -> Result<bool> {
    let found = |found: Option<&[u8]>| {
        row.clear();
        row.extend_from_slice(found.unwrap_or_default());
        found.is_some()
    };
    match group {
        None => settle(stop, txn.read(view, key, found)),
        Some(g) => settle(stop, async {
            txn.at(g).await?.read(view, key, found).await
        }),
    }
}

impl InGroup {
    /// [`Txn::cuts`]; none for a group that is not the transaction's own.
    pub(super) fn cuts(&self, lo: Bound<&[u8]>, hi: Bound<&[u8]>) -> Result<Vec<Vec<u8>>> {
        settle(&self.stop, async {
            Ok(match self.group {
                None => self.txn.cuts(lo, hi).await,
                Some(g) => self.txn.at(g).await?.cuts(lo, hi).await,
            })
        })
    }

    /// [`Txn::weigh`]. It fails only if the statement is told to stop.
    pub(super) fn weigh(&self, lo: Bound<&[u8]>, hi: Bound<&[u8]>) -> Result<Option<Weight>> {
        settle(&self.stop, async {
            Ok(match self.group {
                None => self.txn.weigh(lo, hi).await,
                Some(g) => self.txn.weigh_at(g, lo, hi).await,
            })
        })
    }

    /// [`Txn::tail`].
    pub(super) fn tail(
        &self,
        lo: Bound<&[u8]>,
        hi: Bound<&[u8]>,
        keys: usize,
    ) -> Result<Option<Vec<u8>>> {
        match self.group {
            None => settle(&self.stop, self.txn.tail(lo, hi, keys)),
            Some(g) => settle(&self.stop, async {
                self.txn.at(g).await?.tail(lo, hi, keys).await
            }),
        }
    }

    /// [`Txn::read_many`].
    pub(super) fn read_many(&self, view: View, keys: &[&[u8]], chunk: &mut Chunk) -> Result<usize> {
        match self.group {
            None => settle(&self.stop, self.txn.read_many(view, keys, chunk)),
            Some(g) => settle(&self.stop, async {
                self.txn.at(g).await?.read_many(view, keys, chunk).await
            }),
        }
    }

    /// [`Txn::scan_many`].
    pub(super) fn scan_many(
        &self,
        view: View,
        ranges: &[KeyRange],
        chunk: &mut Chunk,
    ) -> Result<usize> {
        match self.group {
            None => settle(&self.stop, self.txn.scan_many(view, ranges, chunk)),
            Some(g) => settle(&self.stop, async {
                self.txn.at(g).await?.scan_many(view, ranges, chunk).await
            }),
        }
    }

    pub(super) fn scan(
        &self,
        view: View,
        lo: Bound<&[u8]>,
        hi: Bound<&[u8]>,
        chunk: &mut Chunk,
    ) -> Result<()> {
        match self.group {
            None => settle(&self.stop, self.txn.scan(view, lo, hi, chunk)),
            Some(g) => settle(&self.stop, async {
                self.txn.at(g).await?.scan(view, lo, hi, chunk).await
            }),
        }
    }
}
