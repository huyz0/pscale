//! That each step is taken once, whoever takes it, and what ends them early.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;

use super::super::tests::shared;
use super::super::{Crew, Known};
use super::*;
use crate::interrupt::{Interrupt, Reason};

/// Counts who took each step; one of them may panic, or stop the query.
#[derive(Default)]
struct Counted {
    taken: Vec<AtomicUsize>,
    panics: Option<usize>,
    stops: Option<(usize, Arc<Interrupt>)>,
}

impl Counted {
    fn new(n: usize) -> Counted {
        Counted {
            taken: (0..n).map(|_| AtomicUsize::new(0)).collect(),
            ..Counted::default()
        }
    }

    fn all(&self) -> Vec<usize> {
        self.taken.iter().map(|n| n.load(SeqCst)).collect()
    }
}

impl Steps for Counted {
    fn count(&self) -> usize {
        self.taken.len()
    }

    fn step(&self, i: usize) {
        assert!(self.panics != Some(i), "step {i}");
        self.taken[i].fetch_add(1, SeqCst);
        if let Some((at, interrupt)) = &self.stops
            && *at == i
        {
            interrupt.set(Reason::Cancel);
        }
    }
}

/// A helper that takes `turn` steps whenever a core is looked for.
struct Helper {
    turn: usize,
    works: Mutex<Vec<Arc<dyn Help>>>,
    calls: AtomicUsize,
    dismissed: AtomicUsize,
}

fn helper(turn: usize) -> Arc<Helper> {
    Arc::new(Helper {
        turn,
        works: Mutex::default(),
        calls: AtomicUsize::new(0),
        dismissed: AtomicUsize::new(0),
    })
}

impl Crew for Helper {
    fn idle(&self) -> usize {
        for w in &*self.works.lock().unwrap() {
            let mut left = self.turn;
            let mut stay = || {
                left -= 1;
                left > 0
            };
            let _ = catch_unwind(AssertUnwindSafe(|| w.help(&mut stay)));
        }
        1
    }

    fn call(&self, work: &Arc<dyn Help>, most: usize) {
        assert_eq!(most, 3);
        self.calls.fetch_add(1, SeqCst);
        *self.works.lock().unwrap() = vec![Arc::clone(work)];
    }

    fn dismiss(&self, _: &Arc<dyn Help>) {
        self.dismissed.fetch_add(1, SeqCst);
        self.works.lock().unwrap().clear();
    }
}

fn run(steps: Counted, crew: &Arc<Helper>, interrupt: &Arc<Interrupt>) -> Result<Counted> {
    let shared = shared(Arc::clone(crew) as _, interrupt);
    let (known, patterns) = (Known(vec![]), shared.patterns());
    let cx = shared.context(&known, &patterns);
    take(steps, &shared, &mut Watch::default(), &cx)
}

#[test]
fn every_step_is_taken_once() {
    for (n, turn, calls) in [
        (0, 1, 0),
        (1, 1, 0),
        (4, 1, 0),
        (5, 1, 1),
        (40, 1, 18),
        (40, 3, 9),
    ] {
        let crew = helper(turn);
        let steps = run(Counted::new(n), &crew, &Arc::default()).unwrap();
        assert_eq!(steps.all(), vec![1; n]);
        assert_eq!(crew.calls.load(SeqCst), calls, "{n} steps, {turn} a turn");
        assert_eq!(crew.dismissed.load(SeqCst), 1);
    }
}

#[test]
fn a_query_told_to_stop_begins_no_step() {
    let (crew, interrupt) = (helper(1), Arc::<Interrupt>::default());
    let mut steps = Counted::new(40);
    steps.stops = Some((9, Arc::clone(&interrupt)));
    let stopped = run(steps, &crew, &interrupt).err();
    assert_eq!(stopped, Some(Reason::Cancel.error()));
    assert_eq!(crew.dismissed.load(SeqCst), 1);
}

#[test]
fn a_panic_ends_the_query_and_nobody_waits() {
    // The helper's: its step stays undone.
    let crew = helper(1);
    let mut steps = Counted::new(40);
    steps.panics = Some(4);
    let lost = run(steps, &crew, &Arc::default()).err().unwrap();
    assert_eq!(lost.state.code(), "XX000");
    // The query's own.
    let crew = helper(1);
    let mut steps = Counted::new(40);
    steps.panics = Some(0);
    let own = || run(steps, &crew, &Arc::default()).is_ok();
    assert!(catch_unwind(AssertUnwindSafe(own)).is_err());
    assert_eq!(crew.dismissed.load(SeqCst), 1);
}
