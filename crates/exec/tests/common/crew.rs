//! Helpers whose turns come from a seed, and a plan's whole answer.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use pscale_exec::batch::Batch;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Crew, Help, Helpers, Ready, Run, Settings, TableSource};
use pscale_exec::plan::{PhysicalPlan, Query};
use pscale_exec::testgen::Rng;

/// Helpers that work when the query's thread asks whether cores are idle, up to three at once:
/// while one is between two batches, others take turns.
pub struct Simulated {
    state: Mutex<(Rng, Vec<Arc<dyn Help>>)>,
    /// Turns taken.
    pub helped: AtomicUsize,
    /// Turns taken while another helper held a worker.
    pub beside: AtomicUsize,
}

impl Simulated {
    pub fn new(seed: u64) -> Arc<Simulated> {
        Arc::new(Simulated {
            state: Mutex::new((Rng::new(seed), Vec::new())),
            helped: AtomicUsize::new(0),
            beside: AtomicUsize::new(0),
        })
    }

    /// Whether a query still asks for help.
    pub fn is_asked(&self) -> bool {
        !self.state.lock().unwrap().1.is_empty()
    }

    /// Some turns of some of `works`, `others` helpers being in the middle of theirs.
    fn turns(&self, rng: &mut Rng, works: &[Arc<dyn Help>], others: usize) {
        if works.is_empty() {
            return;
        }
        for _ in 0..rng.below(4) {
            let leaves = 1 + rng.below(4);
            let work = Arc::clone(&works[rng.below(works.len() as u64) as usize]);
            work.help(&mut || {
                self.helped.fetch_add(1, SeqCst);
                self.beside.fetch_add(usize::from(others > 0), SeqCst);
                if others < 2 && rng.chance(3) {
                    self.turns(rng, works, others + 1);
                }
                !rng.chance(leaves)
            });
        }
    }
}

impl Crew for Simulated {
    fn idle(&self) -> usize {
        let (mut rng, works) = {
            let mut s = self.state.lock().unwrap();
            let seed = s.0.next_u64();
            (Rng::new(seed), s.1.clone())
        };
        self.turns(&mut rng, &works, 0);
        rng.below(3) as usize
    }

    fn call(&self, work: &Arc<dyn Help>, _: usize) {
        let mut s = self.state.lock().unwrap();
        if !s.1.iter().any(|w| Arc::ptr_eq(w, work)) {
            s.1.push(Arc::clone(work));
        }
    }

    fn dismiss(&self, work: &Arc<dyn Help>) {
        let mut s = self.state.lock().unwrap();
        s.1.retain(|w| !Arc::ptr_eq(w, work));
    }
}

/// The rows, printed so that values that are equal and differ do differ,
/// and the error that ended them.
pub type Answer = (Vec<String>, Option<(String, String)>);

pub fn answer(
    plan: &PhysicalPlan,
    src: &Arc<impl TableSource + Send + Sync + 'static>,
    helpers: Option<Helpers>,
    budget: usize,
) -> Answer {
    let query = Query {
        init: vec![],
        root: plan.clone(),
    };
    query_answer(query, src, helpers, budget)
}

pub fn query_answer(
    query: Query,
    src: &Arc<impl TableSource + Send + Sync + 'static>,
    helpers: Option<Helpers>,
    budget: usize,
) -> Answer {
    stepped_answer(query, src, helpers, budget, |_| ())
}

/// The same, with `between` run after each batch.
pub fn stepped_answer(
    query: Query,
    src: &Arc<impl TableSource + Send + Sync + 'static>,
    helpers: Option<Helpers>,
    budget: usize,
    mut between: impl FnMut(&mut Run),
) -> Answer {
    let budget = MemoryBudget::new(budget);
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: budget.clone(),
        interrupt: None,
        watch: None,
        learns: None,
        helpers,
    };
    let mut rows = Vec::new();
    let mut run = Run::new(Arc::new(Ready::new(query)), settings, Arc::clone(src) as _).unwrap();
    let mut b = Batch::empty();
    let error = loop {
        match run.next(&mut b) {
            Ok(true) => {
                rows.extend((0..b.rows()).map(|i| format!("{:?}", b.row(i))));
                between(&mut run);
            }
            Ok(false) => break None,
            Err(e) => break Some((e.state.code().to_string(), e.message)),
        }
    };
    drop(run);
    drop(b);
    assert_eq!(budget.used(), 0, "everything is given back");
    (rows, error)
}

pub fn eager(crew: Arc<dyn Crew>) -> Helpers {
    Helpers {
        start: 1,
        calm: 1,
        ..Helpers::new(crew, 3)
    }
}
