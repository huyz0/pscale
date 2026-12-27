//! Which part a thread takes up next, and what an error ends.

use super::*;
use crate::memory::MemoryBudget;
use crate::ops::crew::{Crew, Helpers};
use crate::ops::{Operator, Settings};
use crate::plan::{PhysicalPlan, Query};
use crate::testgen::source::MemSource;
use crate::types::Schema;

/// Every part is two empty batches long. The last counts how often one was told to rest.
struct Two(Arc<Schema>, u32, Arc<AtomicU32>);

impl Operator for Two {
    fn schema(&self) -> &Arc<Schema> {
        &self.0
    }

    fn rest(&mut self) {
        self.2.fetch_add(1, Relaxed);
    }

    fn next(&mut self, _: &Context<'_>, _: &mut Batch) -> Result<bool> {
        let more = self.1 > 0;
        self.1 -= u32::from(more);
        Ok(more)
    }
    fn fork(&self, _: &Known) -> Option<BoxedOp> {
        Some(Box::new(Two(Arc::clone(&self.0), 0, Arc::clone(&self.2))))
    }
    fn feed(&mut self, _: Part) {
        self.1 = 2;
    }
}

struct Nothing;

impl RowCursor for Nothing {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        Ok(None)
    }
}

/// How many cores are idle, and how often someone was called.
#[derive(Default)]
struct Nobody(AtomicU32, AtomicU32);

impl Crew for Nobody {
    fn idle(&self) -> usize {
        self.0.load(Relaxed) as usize
    }
    fn call(&self, _: &Arc<dyn Help>, _: usize) {
        self.1.fetch_add(1, Relaxed);
    }
    fn dismiss(&self, _: &Arc<dyn Help>) {}
}

/// Which parts the batches were of.
#[derive(Default)]
struct Parts(Mutex<Vec<u32>>);

impl Task for Parts {
    type Own = ();
    fn own(&self) -> Result<()> {
        Ok(())
    }
    fn take(&self, _: &mut (), part: u32, _: &mut Batch, _: &Context<'_>) -> Result<()> {
        self.0.lock().unwrap().push(part);
        Ok(())
    }
    fn room(&self, _: bool) -> bool {
        true
    }
}

/// A job of part 0, begun, and `more` others.
fn job(more: usize) -> Arc<Job<Parts>> {
    called(more, &Arc::default(), &Arc::default())
}

fn called(more: usize, crew: &Arc<Nobody>, rests: &Arc<AtomicU32>) -> Arc<Job<Parts>> {
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 20),
        interrupt: None,
        helpers: None,
        watch: None,
        learns: None,
    };
    let root = PhysicalPlan::Values {
        schema: vec![],
        rows: vec![],
    };
    let query = Query { init: vec![], root };
    let source = Arc::new(MemSource::new()) as _;
    let helpers = Helpers::new(Arc::clone(crew) as _, 1);
    let shared = Arc::new(Shared::new(helpers, &settings, &source, &query));
    let schema = Arc::<Schema>::default();
    let first = Worker {
        op: Box::new(Two(Arc::clone(&schema), 2, Arc::clone(rests))),
        own: (),
        part: Some(0),
        batch: Batch::empty(),
    };
    let copy = Box::new(Two(schema, 0, Arc::clone(rests)));
    let parts = (0..more).map(|_| Box::new(Nothing) as Part).collect();
    let task = Parts::default();
    Arc::new(Job::new(task, shared, Known(vec![]), copy, first, parts))
}

#[test]
fn the_lowest_part_goes_first_and_none_after_the_last_wanted() {
    let j = job(3);
    let patterns = j.shared.patterns();
    let cx = &j.shared.context(&j.known, &patterns);
    let one = |upto| j.turn(cx, upto).unwrap();
    // A helper is in part 0: the thread that reads needs it next, and waits.
    let away = j.take_up(0).unwrap().unwrap();
    assert_eq!(away.part, Some(0));
    assert_eq!((one(0), j.lock().next), (Turn::Wait, 1));
    // With leave to read ahead it begins the next, and goes on with it.
    assert_eq!((one(1), j.lock().next), (Turn::Worked, 2));
    assert_eq!((one(1), j.lock().next), (Turn::Worked, 2));
    assert_eq!(j.lock().lowest().map(|l| l.1), Some(1));
    assert_eq!(one(0), Turn::Wait);
    // Put down, part 0 is the first again.
    j.lay_down(Some(away));
    while one(0) == Turn::Worked && j.lock().lowest().is_some_and(|l| l.1 == 0) {}
    assert_eq!(*j.task.0.lock().unwrap(), [1, 1, 0, 0]);
    while one(u32::MAX) == Turn::Worked {}
    assert_eq!(one(u32::MAX), Turn::Over);
    assert_eq!(*j.task.0.lock().unwrap(), [1, 1, 0, 0, 2, 2, 3, 3]);
    assert_eq!(j.lock().running, 0);
    assert!(j.finish().is_ok());
}

/// A worker that a helper has while the query's thread goes away rests once it is put down.
#[test]
fn workers_rest_while_the_querys_thread_is_away() {
    let rests = Arc::default();
    let j = called(3, &Arc::default(), &rests);
    let patterns = j.shared.patterns();
    let cx = &j.shared.context(&j.known, &patterns);
    let away = j.take_up(0).unwrap();
    j.turn(cx, 1).unwrap();
    assert_eq!(rests.load(Relaxed), 0);
    j.rest();
    assert_eq!(rests.load(Relaxed), 1, "the one put down");
    j.lay_down(away);
    assert_eq!(rests.load(Relaxed), 2, "the helper's");
    j.turn(cx, 1).unwrap();
    assert_eq!(rests.load(Relaxed), 2, "nobody is away");
}

#[test]
fn a_helper_leaves_after_the_batch_it_is_told() {
    let j = job(3);
    let mut turns = 0;
    let mut stay = |n| {
        j.help(&mut || {
            turns += 1;
            turns < n
        });
    };
    stay(1);
    assert_eq!(*j.task.0.lock().unwrap(), [0]);
    assert_eq!(j.lock().lowest().map(|l| l.1), Some(0));
    // Two batches and the end of each part take three turns.
    stay(1 + 2 + 3 + 1);
    assert_eq!(*j.task.0.lock().unwrap(), [0, 0, 1, 1, 2]);
    let s = j.lock();
    assert_eq!((s.running, s.idle.len()), (0, 1));
}

#[test]
fn help_is_called_while_cores_are_idle_and_there_is_work() {
    let crew = Arc::<Nobody>::default();
    let j = called(1, &crew, &Arc::default());
    let mut watch = Watch::default();
    let mut calls = |n: u32| {
        let before = crew.1.load(Relaxed);
        (0..n).for_each(|_| j.call(&mut watch));
        crew.1.load(Relaxed) - before
    };
    assert_eq!(calls(9), 0);
    crew.0.store(1, Relaxed);
    assert_eq!(calls(3), 0, "idle for a moment");
    assert_eq!(calls(5), 5);
    // Another is in part 0, and part 1 is not begun; then it is put down, and nobody is.
    let away = j.take_up(0).unwrap();
    assert_eq!(calls(1), 1);
    j.recall();
    assert_eq!(calls(1), 0);
    j.lay_down(away);
    assert_eq!(calls(1), 1);
}

#[test]
fn the_error_of_the_lowest_part_is_told_and_those_before_it_go_on() {
    let j = job(4);
    let patterns = j.shared.patterns();
    let cx = &j.shared.context(&j.known, &patterns);
    let mut all: Vec<_> = (0..4).map(|_| j.take_up(9).unwrap().unwrap()).collect();
    let error = |m: &str| ExecError::new(SqlState::DivisionByZero, m);
    j.lay_down(all.pop());
    j.fail(2, error("two"));
    // The part after it is put away, and nobody begins the last.
    assert!(j.lock().idle.is_empty() && j.lock().parts.is_empty());
    j.fail(3, error("three"));
    j.fail(2, error("two again"));
    let mut three = all.pop().unwrap();
    assert!(!j.step(&mut three, cx), "the part that failed");
    j.lay_down(None);
    // One that comes back later stays only if it is before it.
    for w in all {
        j.lay_down(Some(w));
    }
    assert_eq!(j.lock().idle.len(), 2);
    j.fail(1, error("one"));
    assert_eq!(j.lock().idle.len(), 1);
    while j.turn(cx, u32::MAX).unwrap() == Turn::Worked {}
    assert_eq!(*j.task.0.lock().unwrap(), [0, 0]);
    assert_eq!(j.finish().err().unwrap().message, "one");
}
