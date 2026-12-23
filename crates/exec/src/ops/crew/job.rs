//! A job: parts of a scan, and the workers that run over them. A worker is a
//! copy of the operators with what it has computed; no thread owns one
//! longer than it runs it. Parts are begun in order, and a worker that was
//! put down inside a part is taken up before a new part is begun.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::{Help, Known, Shared, Watch};
use crate::batch::Batch;
use crate::error::{ExecError, Result, SqlState};
use crate::ops::{BoxedOp, Context, RowCursor};

/// A part of a scan.
pub type Part = Box<dyn RowCursor + Send>;

/// What a job does with the batches of its parts.
pub trait Task: Send + Sync + 'static {
    /// What each worker keeps for itself.
    type Own: Send;

    /// A new worker's.
    fn own(&self) -> Result<Self::Own>;

    /// Takes a batch of part `part`, whose batches come in order.
    fn take(
        &self,
        own: &mut Self::Own,
        part: u32,
        batch: &mut Batch,
        cx: &Context<'_>,
    ) -> Result<()>;

    /// Part `part` has no more batches.
    fn end(&self, _part: u32) {}

    /// Whether a helper may stay, or, if it is to `begin`, come.
    fn room(&self, begin: bool) -> bool;

    /// Whether there is something for the query's thread, which may wait.
    fn ready(&self) -> bool {
        false
    }
}

/// A copy of the operators at work, or put down.
pub struct Worker<O> {
    pub(crate) op: BoxedOp,
    pub(crate) own: O,
    /// The part it is in.
    pub(super) part: Option<u32>,
    pub(super) batch: Batch,
}

struct State<O> {
    /// The parts nobody has begun, the first one's number `next`.
    parts: VecDeque<Part>,
    next: u32,
    /// Workers put down.
    idle: Vec<Worker<O>>,
    /// Workers being run, by helpers and the query's thread.
    running: usize,
    /// The error of the lowest part that has one.
    failed: Option<(u32, ExecError)>,
    /// What a helper forks new workers from.
    copy: BoxedOp,
}

impl<O> State<O> {
    /// The put-down worker in the lowest part, and that part.
    fn lowest(&self) -> Option<(usize, u32)> {
        let inside = self.idle.iter().enumerate();
        inside
            .filter_map(|(i, w)| Some((i, w.part?)))
            .min_by_key(|&(_, part)| part)
    }

    /// Puts `w` down for the worker in the lowest part.
    fn swap_lowest(&mut self, w: &mut Worker<O>) {
        if let Some((i, _)) = self.lowest() {
            std::mem::swap(&mut self.idle[i], w);
        }
    }
}

/// See the module documentation.
pub struct Job<T: Task> {
    pub(crate) task: T,
    shared: Arc<Shared>,
    known: Known,
    state: Mutex<State<T::Own>>,
    /// A worker was put down.
    put_down: Condvar,
    /// Parts from here on are not wanted.
    until: AtomicU32,
    /// The query's thread is away: workers put down rest.
    resting: AtomicBool,
}

/// What a turn of the query's thread came to.
#[derive(Debug, PartialEq)]
pub(crate) enum Turn {
    /// A batch was worked on.
    Worked,
    /// Others run all there is.
    Wait,
    /// Every part is done.
    Over,
}

impl<T: Task> Job<T> {
    pub(super) fn new(
        task: T,
        shared: Arc<Shared>,
        known: Known,
        copy: BoxedOp,
        first: Worker<T::Own>,
        parts: Vec<Part>,
    ) -> Job<T> {
        Job {
            task,
            shared,
            known,
            state: Mutex::new(State {
                parts: parts.into(),
                next: 1,
                idle: vec![first],
                running: 0,
                failed: None,
                copy,
            }),
            put_down: Condvar::new(),
            until: AtomicU32::new(u32::MAX),
            resting: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T::Own>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes up a worker: the one in the lowest part, else one for the next
    /// part; a part up to `upto`, or nothing.
    fn take_up(&self, upto: u32) -> Result<Option<Worker<T::Own>>> {
        let mut s = self.lock();
        let mut w = match s.lowest() {
            Some((i, part)) if part <= upto => s.idle.swap_remove(i),
            Some(_) => return Ok(None),
            None if s.parts.is_empty() || s.next > upto => return Ok(None),
            None => match s.idle.pop() {
                Some(w) => w,
                None => Worker {
                    // It was forked before, with the same values known.
                    op: s.copy.fork(&self.known).ok_or_else(|| {
                        ExecError::new(SqlState::InternalError, "operators that do not fork twice")
                    })?,
                    own: self.task.own()?,
                    part: None,
                    batch: Batch::empty(),
                },
            },
        };
        if w.part.is_none() {
            Self::next_part(&mut s, &mut w);
        }
        s.running += 1;
        Ok(Some(w))
    }

    fn next_part(s: &mut State<T::Own>, w: &mut Worker<T::Own>) {
        if let Some(p) = s.parts.pop_front() {
            w.op.feed(p);
            w.part = Some(s.next);
            s.next += 1;
        }
    }

    /// One batch of the worker's part; false once the worker is of no more
    /// use: its part failed.
    fn step(&self, w: &mut Worker<T::Own>, cx: &Context<'_>) -> bool {
        let Some(part) = w.part else {
            return true;
        };
        if part >= self.until.load(Relaxed) {
            return false;
        }
        let r = match w.op.next(cx, &mut w.batch) {
            Ok(true) => self.task.take(&mut w.own, part, &mut w.batch, cx),
            Ok(false) => {
                w.part = None;
                self.task.end(part);
                Ok(())
            }
            Err(e) => Err(e),
        };
        let Err(e) = r else {
            return true;
        };
        self.fail(part, e);
        false
    }

    fn fail(&self, part: u32, e: ExecError) {
        let mut s = self.lock();
        if s.failed.as_ref().is_none_or(|(p, _)| part < *p) {
            s.failed = Some((part, e));
            self.until.fetch_min(part, Relaxed);
        }
        // Parts are begun in order: those left come after it.
        s.parts.clear();
        s.idle.retain(|w| w.part.is_none_or(|p| p < part));
    }

    fn lay_down(&self, mut w: Option<Worker<T::Own>>) {
        let mut s = self.lock();
        // Under the lock: whoever goes away rests those put down before.
        if self.resting.load(Relaxed)
            && let Some(w) = &mut w
        {
            w.op.rest();
        }
        let until = self.until.load(Relaxed);
        s.idle
            .extend(w.filter(|w| w.part.is_none_or(|p| p < until)));
        s.running -= 1;
        drop(s);
        self.put_down.notify_all();
    }

    /// The query's thread goes away until the next [`Job::turn`]: the workers put down rest, and
    /// those that helpers still run do once they are.
    pub(crate) fn rest(&self) {
        let mut s = self.lock();
        self.resting.store(true, Relaxed);
        s.idle.iter_mut().for_each(|w| w.op.rest());
    }

    /// One batch by the query's own thread, of the lowest part up to `upto`
    /// that nobody works on.
    pub(crate) fn turn(&self, cx: &Context<'_>, upto: u32) -> Result<Turn> {
        self.resting.store(false, Relaxed);
        let Some(mut w) = self.take_up(upto)? else {
            let s = self.lock();
            return Ok(if s.running > 0 {
                Turn::Wait
            } else if s.lowest().is_none() && s.parts.is_empty() {
                Turn::Over
            } else {
                // One was put down since.
                Turn::Worked
            });
        };
        let guard = Running(self);
        let good = self.step(&mut w, cx);
        std::mem::forget(guard);
        self.lay_down(good.then_some(w));
        Ok(Turn::Worked)
    }

    /// Waits until there is something for the query's thread: the task's, or
    /// a worker put down in a part up to `upto`, or nobody at work.
    pub(crate) fn wait(&self, upto: u32) {
        let nothing = |s: &mut State<T::Own>| {
            s.running > 0 && !self.task.ready() && s.lowest().is_none_or(|(_, p)| p > upto)
        };
        self.shared.helpers.crew.sleep(&mut || {
            drop(self.put_down.wait_while(self.lock(), nothing));
        });
    }

    /// Asks for helpers after another batch, if cores are idle.
    pub(crate) fn call(self: &Arc<Self>, watch: &mut Watch) {
        let helpers = &self.shared.helpers;
        if watch.calm(helpers) && self.wants() {
            let me: Arc<dyn Help> = Arc::clone(self) as _;
            helpers.crew.call(&me, helpers.most);
        }
    }

    /// Takes back the parts nobody has begun: the job is over once those
    /// begun are.
    pub(crate) fn recall(&self) -> VecDeque<Part> {
        std::mem::take(&mut self.lock().parts)
    }

    /// Ends a job that is over, or that is given up: nobody is at work when
    /// it returns the workers, or the error of the lowest part with one.
    pub(crate) fn finish(self: &Arc<Self>) -> Result<Vec<Worker<T::Own>>> {
        self.recall();
        let me: Arc<dyn Help> = Arc::clone(self) as _;
        self.shared.helpers.crew.dismiss(&me);
        let mut s = self.lock();
        let idle = std::mem::take(&mut s.idle);
        match s.failed.take() {
            Some((_, e)) => Err(e),
            None => Ok(idle),
        }
    }

    /// Gives up on everything, for a query that is dropped.
    pub(crate) fn close(self: &Arc<Self>) {
        self.until.store(0, Relaxed);
        drop(self.finish());
    }

    fn wants(&self) -> bool {
        self.task.room(true) && {
            let s = self.lock();
            !s.parts.is_empty() || s.lowest().is_some()
        }
    }
}

/// Dropped by a panic: the worker is lost, and the query must not wait for it.
struct Running<'a, T: Task>(&'a Job<T>);

impl<T: Task> Drop for Running<'_, T> {
    fn drop(&mut self) {
        let e = ExecError::new(SqlState::InternalError, "a thread of the query panicked");
        self.0.fail(0, e);
        self.0.lay_down(None);
    }
}

impl<T: Task> Help for Job<T> {
    fn help(&self, stay: &mut dyn FnMut() -> bool) {
        if !self.task.room(true) {
            return;
        }
        let mut w = match self.take_up(u32::MAX) {
            Ok(Some(w)) => w,
            Ok(None) => return,
            Err(e) => return self.fail(u32::MAX, e),
        };
        let guard = Running(self);
        let patterns = self.shared.patterns();
        let cx = self.shared.context(&self.known, &patterns);
        let good = loop {
            if !self.step(&mut w, &cx) {
                break false;
            }
            if !stay() || !self.task.room(false) {
                break true;
            }
            if w.part.is_none() {
                let mut s = self.lock();
                // A part someone left comes before a new one.
                if s.lowest().is_none() {
                    Self::next_part(&mut s, &mut w);
                } else {
                    s.swap_lowest(&mut w);
                }
                if w.part.is_none() {
                    break true;
                }
            }
            if self.task.ready() {
                // Taken so that a thread about to wait is waiting.
                drop(self.lock());
                self.put_down.notify_all();
            }
        };
        std::mem::forget(guard);
        self.lay_down(good.then_some(w));
    }
}

#[cfg(test)]
mod tests;
