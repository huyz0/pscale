//! The fragments that other nodes send to this one.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::time::Duration;

use bytes::Bytes;
use pscale_exec::batch::Batch;
use pscale_exec::interrupt::Reason;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::{Helpers, Ready, Run, Settings};
use pscale_exec::plan::Query;
use pscale_exec::scalar::Style;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_store::{Fragment, Fragments, Later, Over};
use tokio::task::spawn_blocking;

use super::said::{self, Told, put_error, put_rows};
use crate::guc::Look;
use crate::shares::{Own, Shares};
use crate::source::Reader;
use crate::stop::Stop;

/// So many bytes make a chunk.
const CHUNK: usize = 64 << 10;
/// Or so many batches from the first with a row: the reader may need no more.
const BATCHES: usize = 16;
/// And no chunk is longer: what is goes in several.
const LONGEST: usize = 1 << 20;

/// What this node did for others.
#[derive(Debug, Default)]
pub struct Ran {
    begun: AtomicU64,
    going: AtomicUsize,
    sent: AtomicU64,
}

impl Ran {
    /// The fragments that began, so far.
    pub fn begun(&self) -> u64 {
        self.begun.load(Relaxed)
    }

    /// Those that are not over yet.
    pub fn going(&self) -> usize {
        self.going.load(Relaxed)
    }

    /// The bytes of what they gave, so far.
    pub fn sent(&self) -> u64 {
        self.sent.load(Relaxed)
    }
}

/// One that is not over, counted until dropped.
struct Counted(Arc<Ran>);

impl Counted {
    fn new(ran: &Arc<Ran>) -> Counted {
        ran.going.fetch_add(1, Relaxed);
        Counted(Arc::clone(ran))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.going.fetch_sub(1, Relaxed);
    }
}

/// Runs them.
pub(crate) struct Runner {
    helpers: Option<Helpers>,
    /// The most memory that one takes.
    memory: usize,
    shares: Arc<Shares>,
    ran: Arc<Ran>,
}

impl Runner {
    pub(crate) fn new(
        helpers: Option<Helpers>,
        memory: usize,
        shares: Arc<Shares>,
        ran: Arc<Ran>,
    ) -> Runner {
        Runner {
            ran,
            helpers,
            memory,
            shares,
        }
    }

    /// The one that `code` is, ready to be read from.
    fn work(&self, over: Over, code: &[u8], stop: &Arc<Stop>) -> Result<Work> {
        let damaged = || ExecError::new(SqlState::InternalError, "a damaged fragment of a plan");
        let Told { how, catalog, plan } = said::read(code).ok_or_else(damaged)?;
        let own = self.shares.of(over.db);
        let budget = own.memory.budget(how.memory.min(self.memory));
        // A plan that reads the session's settings or its time has no code.
        let settings = Settings {
            params: Arc::default(),
            style: Style::default(),
            now: None,
            session: None,
            watch: None,
            learns: None,
            budget: budget.clone(),
            interrupt: Some(Arc::clone(&stop.interrupt)),
            helpers: self.helpers.as_ref().map(|h| Helpers {
                most: h.most.min(how.helpers),
                ..h.clone()
            }),
        };
        let held = budget.reservation();
        let source = Reader {
            txn: over.txn,
            stop: Arc::clone(stop),
            view: over.view,
            ahead: None,
            db: over.db,
            catalog: Arc::new(catalog),
            system: None,
            // The part has the rows of its group alone.
            spread: false,
            only: Some(Arc::default()),
            how,
            budget,
            rows: Arc::default(),
            keeper: None,
            look: Look::default(),
            wait: Duration::ZERO,
        };
        let query = Query {
            root: plan,
            init: Vec::new(),
        };
        let run = Run::new(Arc::new(Ready::new(query)), settings, Arc::new(source))?;
        Ok(Work {
            run,
            batch: Batch::empty(),
            made: Vec::new(),
            sent: 0,
            is_over: false,
            held,
            own,
            _counted: Counted::new(&self.ran),
        })
    }
}

impl Fragments for Runner {
    fn version(&self) -> u32 {
        said::VERSION
    }

    fn begin(&self, over: Over, code: Bytes) -> Box<dyn Fragment> {
        let stop = Arc::<Stop>::default();
        self.ran.begun.fetch_add(1, Relaxed);
        Box::new(Going {
            ran: Arc::clone(&self.ran),
            work: Some(self.work(over, &code, &stop)),
            stop,
            shares: Arc::clone(&self.shares),
        })
    }
}

/// One that runs.
struct Going {
    /// None while it makes a chunk, and at the end.
    work: Option<Result<Work>>,
    stop: Arc<Stop>,
    shares: Arc<Shares>,
    ran: Arc<Ran>,
}

/// Dropped, the thread that makes a chunk is to stop: nobody waits for it.
struct Asks<'a>(&'a Stop);

impl Drop for Asks<'_> {
    fn drop(&mut self) {
        self.0.ask(Reason::Cancel);
    }
}

impl Fragment for Going {
    fn next<'a>(&'a mut self, out: &'a mut Vec<u8>) -> Later<'a, bool> {
        Box::pin(async {
            let mut work = match self.work.take() {
                Some(Ok(work)) => work,
                Some(Err(e)) => {
                    put_error(&e, out);
                    return false;
                }
                None => return false,
            };
            if work.is_sent() {
                let place = self.shares.place(&work.own).await;
                let asks = Asks(&self.stop);
                let made = spawn_blocking(move || {
                    // The thread's own: it may work on a little after nobody waits for it.
                    let _place = place;
                    work.make();
                    work
                });
                let made = made.await;
                std::mem::forget(asks);
                match made {
                    Ok(made) => work = made,
                    Err(_) => {
                        let e = "a fragment of a plan broke off";
                        put_error(&ExecError::new(SqlState::InternalError, e), out);
                        return false;
                    }
                }
            }
            let before = out.len();
            let more = work.send(out);
            let sent = (out.len() - before) as u64;
            self.ran.sent.fetch_add(sent, Relaxed);
            if more {
                self.work = Some(Ok(work));
            }
            more
        })
    }
}

/// A fragment and what it made that is not sent.
struct Work {
    run: Run,
    batch: Batch,
    made: Vec<u8>,
    sent: usize,
    /// It makes no more.
    is_over: bool,
    /// For `made`.
    held: Reservation,
    /// Of its database, for as long as one of its fragments goes on.
    own: Arc<Own>,
    _counted: Counted,
}

impl Work {
    fn is_sent(&self) -> bool {
        self.sent == self.made.len() && !self.is_over
    }

    /// Makes the next chunk.
    fn make(&mut self) {
        self.made.clear();
        self.sent = 0;
        if let Err(e) = self.rows() {
            put_error(&e, &mut self.made);
            self.is_over = true;
        }
    }

    fn rows(&mut self) -> Result<()> {
        let mut batches = 0;
        while self.made.len() < CHUNK && batches < BATCHES {
            if !self.run.next(&mut self.batch)? {
                self.is_over = true;
                return Ok(());
            }
            if self.batch.rows() > 0 {
                put_rows(&self.batch, &mut self.made);
                self.held.resize(self.made.capacity())?;
            }
            batches += usize::from(!self.made.is_empty());
        }
        // The next one may be asked for much later.
        self.run.rest();
        Ok(())
    }

    /// Appends what is made to `out`, as much as may go at once; whether there is more.
    fn send(&mut self, out: &mut Vec<u8>) -> bool {
        let some = LONGEST.min(self.made.len() - self.sent);
        out.extend_from_slice(&self.made[self.sent..self.sent + some]);
        self.sent += some;
        self.sent < self.made.len() || !self.is_over
    }
}
