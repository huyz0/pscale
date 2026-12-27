//! What those above a scan want of its rows, for which it reads them all as no index finds them.

use std::sync::Arc;

use crate::batch::Batch;
use crate::expr::Expr;
use crate::ops::Lacked;
use crate::plan::SortKey;

/// Of a scan and its copies.
#[derive(Clone, Default)]
pub(super) struct Wants {
    pub keys: Option<Arc<Keys>>,
    /// The keys are of the last run, and no join has named others since.
    pub old: bool,
    pub first: Option<Arc<First>>,
}

/// A join wants the rows with some keys.
pub(super) struct Keys {
    /// The columns of the table that have parts of them.
    pub columns: Vec<usize>,
    pub of: Arc<Lacked>,
    /// Which part, and its column of the scan's output.
    parts: Vec<(usize, usize)>,
}

/// A sort keeps the first rows.
pub(super) struct First {
    /// By columns of the table.
    pub keys: Vec<SortKey>,
    pub rows: u64,
}

impl Keys {
    /// None if it has no part of them.
    pub(super) fn new(
        columns: &[Option<usize>],
        of: &Arc<Lacked>,
        projection: &[usize],
    ) -> Option<Keys> {
        let parts = columns.iter().take(Lacked::PARTS).enumerate();
        let parts: Vec<_> = parts.filter_map(|(p, c)| Some((p, (*c)?))).collect();
        (!parts.is_empty()).then(|| Keys {
            columns: parts.iter().map(|(_, c)| projection[*c]).collect(),
            of: Arc::clone(of),
            parts,
        })
    }

    /// Asks the join for them.
    pub(super) fn ask(&self) {
        self.of.ask(self.parts.iter().map(|(p, _)| *p));
    }

    /// How many of `rows` of a batch have one, if they are known yet. `hashes` is room.
    pub(super) fn meets(&self, batch: &Batch, rows: &[u32], hashes: &mut Vec<u64>) -> Option<u64> {
        let parts = self.parts.iter().map(|(_, c)| &batch.columns[*c]);
        self.of.meets(parts, rows, hashes)
    }
}

impl First {
    pub(super) fn new(keys: &[SortKey], rows: u64, projection: &[usize]) -> Option<First> {
        let of_table = |k: &SortKey| match k.expr {
            Expr::Column(c) => Some(SortKey {
                expr: Expr::Column(*projection.get(c)?),
                ..k.clone()
            }),
            _ => None,
        };
        let keys = keys.iter().map(of_table).collect::<Option<_>>()?;
        Some(First { keys, rows })
    }
}
