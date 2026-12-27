//! What every operator does.

use std::sync::Arc;

use super::{Context, Cut, Known, Lacked, Part, Told, Wanted};
use crate::batch::Batch;
use crate::error::Result;
use crate::expr::Expr;
use crate::plan::SortKey;
use crate::types::Schema;

/// A running operator. It borrows nothing between calls, so a query can
/// be suspended and resumed, on another thread too.
pub trait Operator {
    /// The output columns.
    fn schema(&self) -> &Arc<Schema>;
    /// Fills `out` with the next batch and returns true, or returns false
    /// when done. `out` is the caller's: an operator overwrites all of it
    /// and reuses its buffers, so a pipeline allocates nothing per batch
    /// once warm. A batch may have no live rows.
    fn next(&mut self, cx: &Context<'_>, out: &mut Batch) -> Result<bool>;

    /// Has the cursors below it rest ([`super::RowCursor::rest`]) until the next batch is asked for.
    fn rest(&mut self);

    /// The reader will likely stop after `rows` rows; asked before the first
    /// batch. An operator that gives a row for each of its input passes it on.
    fn expect(&mut self, _rows: usize) {}

    /// Says, before the first batch, that every row will be asked for, whatever becomes of those
    /// before it: numbers of sequences may then be taken for a batch together. One that fails
    /// has taken those of rows after it.
    fn all(&mut self) {}

    /// Whether [`Operator::only`] would find rows by their keys: an index of
    /// the table below begins with some of these output columns.
    fn finds(&self, _columns: &[Option<usize>]) -> bool {
        false
    }

    /// Starts over, whatever batches it gave, and gives the rows with one of
    /// `keys`, in any order and maybe others too. Only if it
    /// [`finds`](Operator::finds) them.
    fn only(&mut self, _keys: &Wanted) -> Result<()> {
        Ok(())
    }

    /// Says that a join wants the rows with one of `keys` in `columns` only, for which it would have called
    /// [`only`](Operator::only) had it [found](Operator::finds) them. All its rows are to come nonetheless.
    /// Goes no further where `finds` is false for another reason than that no index has the columns.
    fn lacks(&mut self, _columns: &[Option<usize>], _keys: &Arc<Lacked>) {}

    /// Says, before the first batch, that a sort by `keys` keeps the first `rows` rows. All rows are to come nonetheless.
    fn first(&mut self, _keys: &[SortKey], _rows: u64) {}

    /// A copy to run over other parts of the scan that drives this operator,
    /// at the same time on another thread; none if its rows depend on more
    /// than a scan's row, or on something not computed yet.
    fn fork(&self, _known: &Known) -> Option<BoxedOp> {
        None
    }

    /// Cuts the rows the driving scan has not read into parts
    /// ([`super::RowCursor::split`]): `next` then returns false after the rows
    /// before them.
    fn split(&mut self) -> Result<Vec<Part>> {
        Ok(Vec::new())
    }

    /// Goes on with the rows of `part`, once `next` has returned false.
    fn feed(&mut self, _part: Part) {}

    /// Starts over for another step of a recursion: what it gives then may differ only by the rows
    /// that the step reads. False if it cannot, and is to be built anew.
    fn again(&mut self) -> bool {
        false
    }

    /// Says, before the first batch, that no more than the first `rows` rows will be asked for
    /// (Postgres's `ExecSetTupleBound`): a sort then keeps no others.
    fn bound(&mut self, _rows: u64) {}

    /// Says, between batches, that rows outside `cut` are no longer wanted. They may still come:
    /// an operator that cannot tell, or that would have to fail on such a row, takes no notice.
    fn cut(&mut self, _cut: Cut) {}

    /// Says, before the first batch, that of the `jsonb` documents in output column `column` only the fields
    /// that `names` name are read (a key, or an object with those keys). The others may be left out.
    fn fields(&mut self, _column: usize, _names: Vec<Expr>) {}

    /// What a watcher is told of what it has done.
    fn told(&self) -> Told {
        Told::default()
    }
}

/// An operator tree ready to run.
pub type BoxedOp = Box<dyn Operator + Send>;
