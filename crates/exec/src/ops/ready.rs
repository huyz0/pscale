//! A query that is ready to run: checked once, for all its runs.

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use super::tally::{self, Nodes};
use super::{Node, Piece, check, common};
use crate::error::Result;
use crate::plan::{InitValue, PhysicalPlan, Query, Strength};

/// What a plan is found to be when it is checked.
#[derive(Debug)]
pub(super) struct Checked {
    pub(super) root: Node,
    /// How many read each init value.
    pub(super) readers: Vec<usize>,
    /// The nodes that are pieces.
    pub(super) pieces: Nodes,
}

/// A query with what checking it for the executor found, kept from its first
/// [`Run`](super::Run) for the next ones: a cached plan is checked once.
#[derive(Debug)]
pub struct Ready {
    query: Query,
    /// Whether others read its init values too, any number of times ([`Run::swap_values`](super::Run::swap_values)).
    lends: bool,
    /// The tables whose rows it locks, and how.
    locks: Vec<(u64, Strength)>,
    /// The indexes that it may read, by id.
    indexes: Vec<u64>,
    /// The pieces whose rows are counted.
    pieces: Arc<[Piece]>,
    checked: OnceLock<Result<Checked>>,
    quick: AtomicBool,
}

impl Ready {
    /// `query`, not checked yet.
    pub fn new(query: Query) -> Ready {
        let (mut locks, mut indexes) = (Vec::new(), Vec::new());
        let init = query.init.iter().flat_map(InitValue::plans);
        init.chain([&query.root]).for_each(|p| {
            p.locks(&mut locks);
            p.indexes(&mut indexes);
        });
        Ready {
            query,
            locks,
            indexes,
            lends: false,
            pieces: Arc::default(),
            checked: OnceLock::new(),
            quick: AtomicBool::new(false),
        }
    }

    /// The same, whose runs lend their init values to runs of other queries: their rows are kept
    /// to the end.
    pub fn lending(query: Query) -> Ready {
        Ready {
            lends: true,
            ..Ready::new(query)
        }
    }

    /// The same, counting the rows of `pieces`.
    pub fn counting(self, pieces: Arc<[Piece]>) -> Ready {
        Ready { pieces, ..self }
    }

    /// The pieces whose rows are counted.
    pub fn pieces(&self) -> Arc<[Piece]> {
        Arc::clone(&self.pieces)
    }

    /// The places among its pieces of those that `plan` is, a node of its query.
    pub fn places(&self, plan: &PhysicalPlan) -> Vec<usize> {
        let nodes = self.checked().map(|c| &*c.pieces).unwrap_or_default();
        tally::places(nodes, plan).collect()
    }

    /// Whether rows of its pieces are counted, for who is told in [`Settings::learns`](super::Settings::learns).
    pub fn counts(&self) -> bool {
        !self.pieces.is_empty()
    }

    /// The tables whose rows it locks, by id, and how strongly.
    pub fn locks(&self) -> &[(u64, Strength)] {
        &self.locks
    }

    /// The indexes that its plan names, by id: a table's primary key too.
    pub fn indexes(&self) -> &[u64] {
        &self.indexes
    }

    /// What [`Ready::set_quick`] was last told; false before that.
    pub fn is_quick(&self) -> bool {
        self.quick.load(Ordering::Relaxed)
    }

    /// Keeps for the next runs whether this one was quick, as whoever runs the query sees it.
    pub fn set_quick(&self, quick: bool) {
        if self.is_quick() != quick {
            self.quick.store(quick, Ordering::Relaxed);
        }
    }

    /// What checking it found; an error each time if it is none for the executor.
    pub(super) fn checked(&self) -> Result<&Checked> {
        let checked = self.checked.get_or_init(|| {
            self.query.schema()?;
            let init = self.query.init.iter().flat_map(InitValue::plans);
            { init.chain([&self.query.root]) }.try_for_each(PhysicalPlan::all_filled)?;
            let mut readers = common::readers(&self.query);
            if self.lends {
                readers.fill(usize::MAX);
            }
            let mut pieces = Vec::new();
            if self.counts() {
                let init = self.query.init.iter().flat_map(InitValue::plans);
                init.chain([&self.query.root]).for_each(|p| {
                    tally::find(p, &self.pieces, &mut pieces);
                });
            }
            Ok(Checked {
                pieces: pieces.into(),
                root: check(&self.query.root)?,
                readers,
            })
        });
        checked.as_ref().map_err(Clone::clone)
    }
}

impl Deref for Ready {
    type Target = Query;

    fn deref(&self) -> &Query {
        &self.query
    }
}
