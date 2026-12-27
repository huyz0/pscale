//! A transaction's parts in other groups of its database (decision OQ-69). The session's own
//! transaction is the part in the database's home group; it begins one in another group with the
//! first operation there, on whichever node leads that group.
//!
//! All parts read at the snapshot that the home group gives, and each knows by a number which of
//! its writes a view of the session's sees.

mod at;
pub(crate) mod behind;
mod fragments;
mod hosted;
mod remote;
mod rows;
mod said;
mod scan;
mod serve;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pscale_txlog::GroupId;
use pscale_txn::wire::Wire;
use pscale_txn::{
    BeginOptions, Branch, Isolation, LockMode, RowOp, RowOps, Stake, TxnError, TxnName, View,
};

pub use at::At;
pub use fragments::{Elsewhere, Fragment, Fragments, Led, Over};
use hosted::Hosted;
pub(crate) use remote::Asked;
pub(crate) use remote::Remote;
pub use remote::{Later, Pipe};
pub use said::PART;
use said::{Op, Opening};
pub(crate) use said::{Point, Tell};

use crate::begin::Way;
use crate::carry::Others;
use crate::limits::Limits;
use crate::store::Store;
use crate::txn::Txn;
use crate::{Ended, StoreError};

/// What a transaction of a spread database knows of its parts in other groups.
pub(crate) struct Across {
    db: u64,
    name: TxnName,
    /// The part in the home group.
    home: Branch,
    isolation: Isolation,
    read_only: bool,
    state: Mutex<State>,
}

struct State {
    /// The newest view.
    now: Point,
    limits: Limits,
    saves: Vec<u32>,
    pins: Vec<Point>,
    parts: BTreeMap<GroupId, Part>,
    /// Scans over other nodes' rows so far, and fragments there.
    scans: u64,
    /// The row that was locked along with its table for the statement of a view, if one was.
    locked: Option<Locked>,
}

impl State {
    fn next_scan(&mut self) -> u64 {
        self.scans += 1;
        self.scans
    }
}

/// A row on another node that a statement has locked already, and which is as its view shows it.
struct Locked {
    view: Point,
    key: Vec<u8>,
    mode: LockMode,
}

/// One part.
#[derive(Clone)]
enum Part {
    /// This node leads its group.
    Here(Arc<Hosted>),
    There(Arc<Remote>),
}

/// What an error of a part is to the session. A group that its leader lost is no reason to end the
/// session, whose own group may go on: the transaction is to be tried again.
fn of_part(e: StoreError) -> StoreError {
    match e {
        StoreError::NotServing | StoreError::Stopped => TxnError::NoSuchTxn.into(),
        e => e,
    }
}

impl Part {
    fn tell(&self, what: Tell) {
        match self {
            // The next operation finds a transaction that cannot do what it is told.
            Part::Here(p) => drop(p.tell(what)),
            Part::There(p) => p.tell(what),
        }
    }

    async fn holds(&self) -> Result<Stake, StoreError> {
        let r = match self {
            Part::Here(p) => p.holds().await,
            Part::There(p) => p.holds().await,
        };
        r.map_err(of_part)
    }

    /// Its name, and how many writes were posted to it.
    fn branch(&self) -> Option<(Branch, u64)> {
        match self {
            Part::Here(p) => Some((p.branch(), 0)),
            Part::There(p) => p.branch(),
        }
    }

    /// The part, if its last write did not go yet.
    fn held_back(&self) -> Option<Arc<Remote>> {
        match self {
            Part::There(p) if p.holds_back() => Some(Arc::clone(p)),
            _ => None,
        }
    }

    /// `COMMIT` with `others`.
    async fn commit(&self, others: Vec<(Branch, u64)>) -> Result<Ended, StoreError> {
        match self {
            Part::Here(p) => p.commit(others).await.map_err(of_part),
            Part::There(p) => {
                let asked = p.ask(Point::default(), Op::Commit(others.into())).await;
                // Of a leader that is gone nobody knows how far it came.
                asked.map_err(|e| match e {
                    StoreError::Txn(TxnError::NoSuchTxn) => StoreError::Unknown,
                    e => of_part(e),
                })
            }
        }
    }
}

impl Across {
    pub(crate) fn new(
        (db, name, home): (u64, TxnName, Branch),
        opts: BeginOptions,
        limits: Limits,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            name,
            home,
            isolation: opts.isolation,
            read_only: opts.read_only,
            state: Mutex::new(State {
                now: Point::default(),
                limits,
                saves: Vec::new(),
                pins: Vec::new(),
                parts: BTreeMap::new(),
                scans: 0,
                locked: None,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `ops`, of a statement with this `view`, can only succeed: they write one row, which is
    /// locked and as the view shows it.
    fn is_sure(&self, view: Point, ops: &RowOps) -> bool {
        let s = self.state();
        let Some(l) = s.locked.as_ref() else {
            return false;
        };
        // None at all, if the statement failed before it had a row to write.
        !ops.is_empty()
            && l.view == view
            && matches!(ops.get(0), RowOp::Lock(k, mode) if k == l.key && mode == l.mode)
            && (1..ops.len()).all(|i| {
                matches!(
                    ops.get(i),
                    RowOp::Put(..) | RowOp::Delete(_) | RowOp::Moved(..)
                )
            })
    }

    /// A new view of the session's: it gets its number.
    pub(crate) fn saw(&self, view: &mut View) {
        let mut s = self.state();
        view.tag = s.now.seq + 1;
        s.now = Point::from(*view);
    }

    /// Something for every part, those that come later too.
    pub(crate) fn tell(&self, what: Tell) {
        let mut s = self.state();
        match what {
            Tell::Savepoint(h) => s.saves.push(h),
            Tell::RollbackTo(h) => {
                let at = s.saves.iter().position(|o| *o == h);
                s.saves.truncate(at.map_or(0, |at| at + 1));
            }
            Tell::Release(h) => {
                let at = s.saves.iter().position(|o| *o == h);
                s.saves.truncate(at.unwrap_or(0));
            }
            Tell::Pin(p) => s.pins.push(p),
            Tell::Unpin(p) => {
                if let Some(at) = s.pins.iter().position(|o| *o == p) {
                    s.pins.remove(at);
                }
            }
            Tell::Limits(limits) => s.limits = limits,
            Tell::Fail | Tell::Cancel(_) | Tell::Leave(_) => {}
        }
        s.parts.values().for_each(|p| p.tell(what));
    }

    /// The part in `group`, begun if there is none.
    async fn part(&self, store: &Store, group: GroupId) -> Result<Part, StoreError> {
        let begun = self.state().parts.get(&group).cloned();
        match begun {
            Some(p) => Ok(p),
            // Rare, and its future is large.
            None => Box::pin(self.begin(store, group)).await,
        }
    }

    async fn begin(&self, store: &Store, group: GroupId) -> Result<Part, StoreError> {
        let gone = StoreError::Txn(TxnError::NoSuchTxn);
        // It did nothing in the group yet, so nothing is lost by waiting for one that serves it.
        let way = store.way_to(group).await.ok_or(gone)?;
        let mut s = self.state();
        if let Some(p) = s.parts.get(&group) {
            // Begun meanwhile.
            return Ok(p.clone());
        }
        let mut pins = s.pins.clone();
        pins.sort_unstable();
        let how = Opening {
            group,
            name: self.name,
            db: self.db,
            isolation: self.isolation,
            read_only: self.read_only,
            limits: s.limits,
            saves: s.saves.clone(),
            pins,
        };
        let part = match way {
            Way::There(pipe) => {
                let mut opening = vec![PART];
                how.put(&mut opening);
                Part::There(Remote::new(pipe, opening))
            }
            Way::Here(g) => Part::Here(Arc::new(Hosted::open(&g, how).map_err(of_part)?)),
        };
        s.parts.insert(group, part.clone());
        Ok(part)
    }

    /// Ends the parts, but for what the protocol of a commit goes on with.
    pub(crate) fn end(&self) {
        let parts = std::mem::take(&mut self.state().parts);
        drop(parts);
    }
}

impl Txn {
    /// [`at`](Self::at) of a group whose rows are at hand; none if they have to be asked for.
    #[inline]
    pub fn at_hand(&self, group: GroupId) -> Option<At<'_>> {
        let is = { self.across.as_ref() }.is_none_or(|a| a.home.group == group && self.is_open());
        is.then(|| At {
            txn: self,
            part: None,
            copies: Vec::new(),
            beside: Vec::new(),
        })
    }

    /// The rows of `group`, one of those that the transaction's database is spread over: the
    /// operations of [`Txn`] on them. For the group the transaction began in too.
    pub async fn at(&self, group: GroupId) -> Result<At<'_>, StoreError> {
        let part = match &self.across {
            Some(_) if !self.is_open() => return Err(TxnError::NoSuchTxn.into()),
            Some(a) if a.home.group != group => {
                let part = a.part(&self.store, group).await;
                Some((&**a, self.fails(part)?))
            }
            _ => None,
        };
        Ok(At {
            txn: self,
            part,
            copies: Vec::new(),
            beside: Vec::new(),
        })
    }

    /// Fails the statement in every part if one of them failed it.
    fn fails<T>(&self, r: Result<T, StoreError>) -> Result<T, StoreError> {
        r.map_err(|e| {
            let _ = self.fail_statement();
            of_part(e)
        })
    }

    /// `COMMIT` with the parts in other groups. None if there is nothing in them to commit.
    pub(crate) async fn commit_parts(&self, across: &Across) -> Option<Result<Ended, StoreError>> {
        let parts: Vec<Part> = across.state().parts.values().cloned().collect();
        if parts.is_empty() {
            return None;
        }
        // One that failed or is gone takes the whole transaction with it.
        let failed = |e| match e {
            StoreError::Txn(TxnError::InFailedTransaction) => Ok(Ended::RolledBack),
            e => Err(e),
        };
        let home = || self.store.takes_part(&across.home);
        let home = match self.store.once_it_serves(home).await {
            Ok(has) => has,
            Err(e) => return Some(failed(e)),
        };
        let (mut takers, mut only_read) = (Vec::new(), Vec::new());
        for p in parts {
            match p.holds().await {
                Ok(Stake::Writes) => takers.push(p),
                Ok(Stake::Reads) => only_read.push(p),
                Ok(Stake::Nothing) => {}
                Err(e) => return Some(failed(e)),
            }
        }
        if takers.is_empty() && (home != Stake::Writes || only_read.is_empty()) {
            return None;
        }
        // One of those that wrote decides: the home group if it did, for the least on the way.
        let first = (home != Stake::Writes).then(|| takers.remove(0));
        // What was read has to be as it was, at SERIALIZABLE.
        takers.append(&mut only_read);
        let others: Option<Vec<_>> = takers.iter().map(Part::branch).collect();
        let Some(mut others) = others else {
            return Some(Err(StoreError::Txn(TxnError::NoSuchTxn)));
        };
        if home == Stake::Reads {
            others.push((across.home, 0));
        }
        // The home group is ended by a rollback if it takes no part.
        let ended = match first {
            None => {
                let held = takers.iter().filter_map(Part::held_back).collect();
                let (db, parts) = (across.db, others);
                self.commit_here(Some(Others { db, parts, held })).await
            }
            Some(p) => {
                // They are asked from there.
                takers
                    .iter()
                    .filter_map(Part::held_back)
                    .for_each(|p| p.let_go());
                p.commit(others).await
            }
        };
        if ended == Ok(Ended::Committed) {
            for p in across.state().parts.values() {
                if let Part::There(p) = p {
                    p.committed();
                }
            }
        }
        Some(ended)
    }
}
