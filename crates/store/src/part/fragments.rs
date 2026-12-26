//! Pieces of a statement's plan that run where a group's rows are, over the transaction's part there
//! (decision OQ-108). The store carries what they are and what they give as bytes, and knows neither: that is
//! for the [`Fragments`] that the layer above installs.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use pscale_txlog::GroupId;
use pscale_txn::wire::Wire;
use pscale_txn::{TxnError, View};

use super::hosted::Hosted;
use super::remote::{Asked, Remote};
use super::said::{Op, Piece, Point, Tell};
use super::{Across, Later, Part, of_part};
use crate::StoreError;
use crate::store::Store;
use crate::txn::Txn;

/// The most that one part has going on: a statement has a few, and a session some cursors.
const OPEN: usize = 64;

/// What runs them on this node.
pub trait Fragments: Send + Sync {
    /// Which fragments it knows. Another node sends one only if this is what it knows too.
    fn version(&self) -> u32;

    /// Begins the one that `code` is.
    fn begin(&self, over: Over, code: Bytes) -> Box<dyn Fragment>;
}

/// What a fragment runs over.
#[derive(Clone)]
pub struct Over {
    /// The part of the transaction: the rows of its group are those of the transaction's own.
    pub txn: Arc<Txn>,
    /// The view of the statement there.
    pub view: View,
    /// The database, of whose rows alone it may read.
    pub db: u64,
}

/// One that runs. Dropped, it stops.
pub trait Fragment: Send {
    /// Appends what comes next to `out`, a chunk of it, and says whether there may be more. What went wrong is
    /// told there too, as nothing here depends on it.
    fn next<'a>(&'a mut self, out: &'a mut Vec<u8>) -> Later<'a, bool>;
}

/// Those that go on in a part, by the session's numbers.
#[derive(Default)]
pub(super) struct Running(BTreeMap<u64, Box<dyn Fragment>>);

impl Running {
    /// The session asks for no more of it.
    pub(super) fn leave(&mut self, id: u64) {
        self.0.remove(&id);
    }

    /// Writes whether there may be more after this, and then the next chunk. One that is given up while it
    /// works on that is over.
    pub(super) async fn next(
        &mut self,
        part: &Hosted,
        (now, piece): (Point, Piece<'_>),
        out: &mut Vec<u8>,
    ) -> Result<(), StoreError> {
        let mut fragment = match piece.code {
            Some(code) => {
                let with = part.txn().store.all.fragments.get();
                let with = with.ok_or(TxnError::NoSuchTxn)?;
                if self.0.len() >= OPEN {
                    return Err(TxnError::OutOfMemory.into());
                }
                let over = part.over(now, piece.view)?;
                with.begin(over, Bytes::copy_from_slice(code))
            }
            None => self.0.remove(&piece.id).ok_or(TxnError::NoSuchTxn)?,
        };
        let at = out.len();
        false.put(out);
        if fragment.next(out).await {
            out[at] = 1;
            self.0.insert(piece.id, fragment);
        }
        Ok(())
    }
}

/// Where the rows of a group are to a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Led {
    /// This node leads it.
    Here,
    /// Another does, which knows these fragments: 0 for none.
    There(u32),
}

/// A fragment on another node, whose next chunk is asked for before it is wanted. Dropped, it stops.
pub struct Elsewhere {
    across: Arc<Across>,
    part: Arc<Remote>,
    id: u64,
    view: Point,
    /// None once it is over, and if who waited for it gave up.
    asked: Option<Asked>,
    is_over: bool,
}

impl fmt::Debug for Elsewhere {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Elsewhere({} in {:?})", self.id, self.part)
    }
}

impl Store {
    /// Has `with` run the fragments that other nodes send. The first one stays.
    pub fn run_fragments(&self, with: Arc<dyn Fragments>) {
        let _ = self.all.fragments.set(with);
    }

    /// Which fragments this node knows, for the others that ask; 0 for none.
    pub fn fragments(&self) -> u32 {
        self.all.fragments.get().map_or(0, |f| f.version())
    }
}

impl Hosted {
    /// What a fragment that begins now reads: `view`, and nothing that the statement writes from now on.
    fn over(&self, now: Point, view: Point) -> Result<Over, StoreError> {
        self.writes(now)?;
        Ok(Over {
            txn: Arc::clone(self.txn()),
            view: self.view(view)?,
            db: self.db(),
        })
    }
}

impl Txn {
    /// Who leads `group`, one of those that the transaction's database is spread over.
    pub async fn led(&self, group: GroupId) -> Result<Led, StoreError> {
        let at = self.at(group).await?;
        Ok(match &at.part {
            Some((_, Part::There(p))) => Led::There(p.knows().await),
            _ => Led::Here,
        })
    }

    /// Begins the fragment that `code` is over the rows of `group`, which is not led here, at `view`.
    pub async fn fragment(
        &self,
        group: GroupId,
        view: View,
        code: &[u8],
    ) -> Result<Elsewhere, StoreError> {
        let at = self.at(group).await?;
        let (Some((_, Part::There(part))), Some(across)) = (&at.part, &self.across) else {
            return Err(TxnError::NoSuchTxn.into());
        };
        let id = across.state().next_scan();
        let mut it = Elsewhere {
            across: Arc::clone(across),
            part: Arc::clone(part),
            id,
            view: view.into(),
            asked: None,
            is_over: false,
        };
        it.ask(Some(code));
        Ok(it)
    }
}

impl Elsewhere {
    fn ask(&mut self, code: Option<&[u8]>) {
        let now = self.across.state().now;
        let (id, view) = (self.id, self.view);
        let next = Op::Fragment(Piece { id, view, code });
        self.asked = Some(self.part.send(now, next));
    }

    /// The next chunk; none after the last. If this is dropped before it answers, the chunk is lost and what
    /// comes after it fails.
    pub async fn next(&mut self) -> Result<Option<Bytes>, StoreError> {
        if self.is_over {
            return Ok(None);
        }
        let asked = self.asked.take().ok_or(TxnError::NoSuchTxn)?;
        let came = asked.answer().await.map_err(of_part)?;
        let mut rest = &came[..];
        let more = bool::take(&mut rest).ok_or(TxnError::NoSuchTxn)?;
        match more {
            true => self.ask(None),
            false => self.is_over = true,
        }
        Ok(Some(came.slice(1..)))
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        // What it works on is given up first.
        self.asked = None;
        if !self.is_over {
            self.part.tell(Tell::Leave(self.id));
        }
    }
}
