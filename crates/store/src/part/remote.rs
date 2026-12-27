//! A transaction's part on another node, as the session's own node has it: a pipe there, and the
//! answers that came back.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use pscale_txn::wire::Wire;
use pscale_txn::{Branch, Stake, TxnError};

use super::of_part;
use super::said::{Head, Message, Op, Point, Rows, Tell, apart, both};
use crate::StoreError;

/// What a [`Pipe`] answers later.
pub type Later<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Two ends that messages go between in order until either is dropped.
pub trait Pipe: Send + Sync {
    /// Sends a message without waiting. It is lost if the other end is gone.
    fn send(&self, message: Vec<u8>);

    /// The next message, none once the other end is gone. A future that is dropped loses none.
    fn recv(&self) -> Later<'_, Option<Bytes>>;

    /// Which fragments the node at the other end knows ([`super::Fragments::version`]); 0 for none.
    fn knows(&self) -> Later<'_, u32> {
        Box::pin(std::future::ready(0))
    }

    /// The other end need not hear at once that this one is dropped.
    fn leave_later(&self) {}

    /// Whether there is a message to take, or the other end is gone.
    fn has_news(&self) -> bool;
}

/// The longest write that is held back: enough for a short row, and little for a session that rests in
/// its transaction to keep.
const HELD: usize = 4 << 10;

/// The part. Dropped, it ends there, unless it is being committed.
pub(crate) struct Remote {
    pipe: Box<dyn Pipe>,
    state: Mutex<State>,
    /// Whoever holds it reads the pipe, for all who wait.
    reads: tokio::sync::Mutex<()>,
}

struct State {
    /// The number of the next operation.
    next: u64,
    /// Those that are waited for.
    waits: BTreeSet<u64>,
    answers: BTreeMap<u64, (Option<StoreError>, Bytes)>,
    /// What it has to be committed, as far as known: none after something that may have
    /// changed it, until an operation asked for later is answered.
    holds: Option<Stake>,
    /// The first operation asked for since.
    since: u64,
    branch: Option<Branch>,
    /// How many writes were sent that nobody waits for.
    posted: u64,
    /// The opening or the last of those writes, if it did not go yet: it goes along with whatever is
    /// said next, most often the first operation and the question to prepare.
    held: Option<Vec<u8>>,
    /// Why nothing comes any more.
    lost: Option<StoreError>,
}

/// A leader of the group that is gone, as the session is to hear of it.
const GONE: StoreError = StoreError::Txn(TxnError::NoSuchTxn);

/// An operation on its way. Dropped, it is given up.
pub(crate) struct Asked {
    part: Arc<Remote>,
    n: u64,
}

impl fmt::Debug for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Remote({:?})", self.branch())
    }
}

impl fmt::Debug for Asked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Asked({})", self.n)
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        let mut s = self.part.state();
        let answered = s.answers.remove(&self.n).is_some();
        if s.waits.remove(&self.n) && !answered {
            // It may be done or not.
            s.forget();
            drop(s);
            // Of something that went before.
            self.part
                .pipe
                .send(Message::Tell(Tell::Cancel(self.n)).encode());
        }
    }
}

impl State {
    fn forget(&mut self) {
        self.holds = None;
        self.since = self.next;
    }

    /// Files an answer.
    fn take(&mut self, m: &Bytes) {
        let mut b = &m[..];
        let Some(head) = Head::take(&mut b) else {
            self.lost = Some(GONE);
            return;
        };
        if head.n == 0 {
            // The first is of the part itself.
            self.branch = Branch::read(b);
            if self.branch.is_none() {
                self.lost = Some(match head.failed {
                    None => GONE,
                    Some(e) => of_part(e),
                });
            }
            return;
        }
        if head.n >= self.since {
            self.holds = head.holds;
        }
        if self.waits.contains(&head.n) {
            let body = m.slice(m.len() - b.len()..);
            self.answers.insert(head.n, (head.failed, body));
        }
    }
}

impl Remote {
    /// The part at the other end of `pipe`, which `opening` opens there once something is said to it.
    pub(crate) fn new(pipe: Box<dyn Pipe>, opening: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            pipe,
            state: Mutex::new(State {
                next: 1,
                waits: BTreeSet::new(),
                answers: BTreeMap::new(),
                holds: Some(Stake::Nothing),
                since: 1,
                branch: None,
                posted: 0,
                held: Some(opening),
                lost: None,
            }),
            reads: tokio::sync::Mutex::new(()),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends `m` after what was held back.
    fn say(&self, m: &Message<'_>) {
        let m = m.encode();
        // Under the lock, or what another thread says next would come before the write.
        let mut s = self.state();
        match s.held.take() {
            Some(held) => self.pipe.send(both(&held, &m)),
            None => {
                drop(s);
                self.pipe.send(m);
            }
        }
    }

    /// What the deciding group's leader says to the part. It goes with the write that was held back.
    pub(crate) fn vote(&self, m: pscale_txn::Message) {
        self.say(&Message::Vote(m));
    }

    /// Sends the write that was held back, if there is one.
    pub(crate) fn let_go(&self) {
        let mut s = self.state();
        if let Some(held) = s.held.take() {
            self.pipe.send(held);
        }
    }

    pub(crate) fn holds_back(&self) -> bool {
        self.state().held.is_some()
    }

    pub(super) fn knows(&self) -> Later<'_, u32> {
        self.pipe.knows()
    }

    pub(crate) fn tell(&self, what: Tell) {
        if matches!(what, Tell::RollbackTo(_) | Tell::Fail) {
            self.state().forget();
        }
        self.say(&Message::Tell(what));
    }

    /// Asks for `op`, and answers what waits for it.
    pub(crate) fn send(self: &Arc<Self>, now: Point, op: Op<'_>) -> Asked {
        let n = {
            let mut s = self.state();
            let n = s.next;
            s.next += 1;
            s.waits.insert(n);
            n
        };
        self.say(&Message::Ask(n, now, op));
        Asked {
            part: Arc::clone(self),
            n,
        }
    }

    /// Sends writes that cannot but succeed, of rows that are locked. If one fails there after all,
    /// so does whatever is asked for next, and the commit.
    /// A short one is held back until something else is said.
    pub(crate) fn post(&self, (now, view): (Point, Point), rows: Rows<'_>) {
        let m = Message::Post(now, view, rows).encode();
        let mut s = self.state();
        s.posted += 1;
        if let Some(before) = s.held.take() {
            self.pipe.send(before);
        }
        if m.len() <= HELD {
            s.held = Some(m);
        } else {
            self.pipe.send(m);
        }
    }

    /// [`Remote::send`] and [`Asked::answer`].
    pub(crate) async fn ask<T: Wire>(
        self: &Arc<Self>,
        now: Point,
        op: Op<'_>,
    ) -> Result<T, StoreError> {
        let body = self.send(now, op).answer().await?;
        T::read(&body).ok_or(GONE)
    }

    /// What it has to be committed.
    pub(crate) async fn holds(self: &Arc<Self>) -> Result<Stake, StoreError> {
        let known = {
            let s = self.state();
            (s.holds, s.lost)
        };
        match known {
            // What it had is gone with it, if it had anything.
            (Some(Stake::Nothing), _) => Ok(Stake::Nothing),
            (_, Some(e)) => Err(e),
            (Some(has), None) => Ok(has),
            (None, None) => self.ask(Point::default(), Op::Holds).await,
        }
    }

    /// The transaction committed: the part has nothing left that others wait for.
    pub(crate) fn committed(&self) {
        self.pipe.leave_later();
    }

    /// The part's name, once it answered anything, and how many writes were posted to it.
    pub(crate) fn branch(&self) -> Option<(Branch, u64)> {
        let s = self.state();
        Some((s.branch?, s.posted))
    }
}

impl Asked {
    /// What came back.
    pub(crate) async fn answer(self) -> Result<Bytes, StoreError> {
        let part = &self.part;
        loop {
            if let Some(r) = self.taken() {
                return r;
            }
            let _reads = part.reads.lock().await;
            // Another may have read it meanwhile.
            if let Some(r) = self.taken() {
                return r;
            }
            let came = part.pipe.recv().await;
            let mut s = part.state();
            match came {
                Some(m) => {
                    // The answer to the opening may have come along.
                    let (m, next) = apart(m);
                    s.take(&m);
                    next.iter().for_each(|m| s.take(m));
                }
                None => s.lost = s.lost.or(Some(GONE)),
            }
        }
    }

    fn taken(&self) -> Option<Result<Bytes, StoreError>> {
        let mut s = self.part.state();
        if let Some((failed, body)) = s.answers.remove(&self.n) {
            s.waits.remove(&self.n);
            return Some(failed.map_or(Ok(body), Err));
        }
        s.lost.map(Err)
    }
}
