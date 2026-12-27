//! Runs of plans, a database's own and those that it has in common with others (OQ-122).
//!
//! A plan that several databases use counts nothing for itself, as their tables have other rows. A run of it says
//! whether the plan is one for the database: if it is not, the database learns from this run on as it would have with a
//! plan of its own.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use pscale_exec::ops::{Gave, Learns};
use pscale_exec::types::Datum;

use super::{Learn, OFF, RowsNow};
use crate::feedback::{History, is_off};

/// What it learned of so many common plans a database keeps.
const LEARNED: usize = 64;

/// What a database learned of the common plans that were off for it, by the plan's number: it uses them on, but for
/// the constants that they are off for, as it would a plan of its own.
#[derive(Clone, Debug, Default)]
pub(crate) struct Owed(Arc<Mutex<All>>);

#[derive(Debug, Default)]
struct All {
    learned: BTreeMap<u64, Arc<Learn>>,
    /// Its rough size in bytes.
    held: usize,
}

impl All {
    fn remove(&mut self, id: u64) {
        let gone = self.learned.remove(&id);
        self.held -= gone.map_or(0, |l| l.bytes());
    }
}

impl Owed {
    fn all(&self) -> MutexGuard<'_, All> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A rough size in bytes, for the budget of the database's plans.
    pub(crate) fn bytes(&self) -> usize {
        self.all().held
    }

    /// What was learned of plan `id`.
    pub(crate) fn of(&self, id: u64) -> Option<Arc<Learn>> {
        self.all().learned.get(&id).cloned()
    }

    /// The database has a plan of its own in the place of plan `id`.
    pub(crate) fn forget(&self, id: u64) {
        self.all().remove(id);
    }

    fn put(&self, id: u64, learn: Arc<Learn>) {
        let mut all = self.all();
        all.remove(id);
        all.held += learn.bytes();
        all.learned.insert(id, learn);
        // The oldest are those most likely to be there no more.
        if all.learned.len() > LEARNED
            && let Some(oldest) = all.learned.keys().copied().find(|i| *i != id)
        {
            all.remove(oldest);
        }
    }
}

/// Whose plan it is that runs.
#[derive(Clone)]
enum Whose {
    Own,
    /// A common one, of a query: its number.
    Common(Arc<History>, Owed, u64),
    /// The same of a statement that a session prepared, which keeps what is found for itself too.
    Prepared(Arc<History>, Owed, u64, Arc<OnceLock<Arc<Learn>>>),
}

/// What learns from a plan's runs.
#[derive(Clone)]
pub struct Learner {
    learn: Arc<Learn>,
    whose: Whose,
}

impl Learner {
    pub(crate) fn own(learn: &Arc<Learn>) -> Learner {
        Learner {
            learn: Arc::clone(learn),
            whose: Whose::Own,
        }
    }

    pub(crate) fn common(learn: &Arc<Learn>, history: Arc<History>, owed: Owed, id: u64) -> Self {
        Learner {
            learn: Arc::clone(learn),
            whose: Whose::Common(history, owed, id),
        }
    }

    pub(crate) fn prepared(
        learn: &Arc<Learn>,
        (history, owed, id): (Arc<History>, Owed, u64),
        found: &Arc<OnceLock<Arc<Learn>>>,
    ) -> Self {
        Learner {
            learn: Arc::clone(learn),
            whose: Whose::Prepared(history, owed, id, Arc::clone(found)),
        }
    }

    /// Who is told of the rows of a run with `params`; `now` says how many rows the tables have.
    pub fn run(&self, params: &Arc<[Datum]>, now: RowsNow) -> Arc<dyn Learns> {
        Arc::new(Running {
            of: self.clone(),
            params: Arc::clone(params),
            now,
        })
    }
}

/// A run of a plan that learns.
struct Running {
    of: Learner,
    params: Arc<[Datum]>,
    now: RowsNow,
}

impl Learns for Running {
    fn ended(&self, gave: &[Option<Gave>]) {
        let learn = &self.of.learn;
        let lent = |history, fixed| learn.lent(history, fixed, gave, &self.params, &self.now);
        match &self.of.whose {
            Whose::Own => learn.ended(gave, &self.params, &self.now),
            Whose::Common(history, owed, id) => {
                if owed.of(*id).is_none()
                    && let Some(own) = lent(history, false)
                {
                    owed.put(*id, own);
                }
            }
            Whose::Prepared(history, owed, id, found) => {
                if found.get().is_none()
                    && let Some(own) = lent(history, true)
                {
                    _ = found.set(own);
                    // Each session that has it makes its plan once, and so does who prepares it next.
                    if let Some(next) = lent(history, true) {
                        owed.put(*id, next);
                    }
                }
            }
        }
    }
}

impl Learn {
    /// [`Learner::run`] of a plan of the database's own.
    pub fn run(self: &Arc<Learn>, params: &Arc<[Datum]>, now: RowsNow) -> Arc<dyn Learns> {
        Learner::own(self).run(params, now)
    }

    /// What a common plan has in place of this: what it was made for, and nothing of the database's counts.
    pub(crate) fn common(&self) -> Learn {
        Learn::new(Arc::default(), self.parts.clone(), self.first)
    }

    /// Whether the plan may become a common one: it is the one that the statement is to have, for any constants.
    /// A plan that was made anew has to have run once as it was meant to.
    pub(crate) fn is_for_all(&self) -> bool {
        !self.asks()
            && !self.differs
            && self.pinned.load(Relaxed) == 0
            && (!self.is_later || self.proven.load(Relaxed))
    }

    /// Whether it was made anew by what its runs counted, and may become a common one now. True once.
    pub(crate) fn is_ready(&self) -> bool {
        self.proven.load(Relaxed) && self.is_for_all() && !self.offered.swap(true, Relaxed)
    }

    /// Whether some of what it was made for was counted.
    pub(crate) fn is_counted(&self) -> bool {
        self.parts.iter().any(|p| p.counted)
    }

    /// A run of a common plan, for a database whose counts are in `history`: what it learns if it is to have a plan of
    /// its own. If the plan fits, nothing is noted.
    fn lent(
        &self,
        history: &Arc<History>,
        fixed: bool,
        gave: &[Option<Gave>],
        params: &[Datum],
        now: &RowsNow,
    ) -> Option<Arc<Learn>> {
        let ran = self.parts.iter().zip(gave);
        let ran = ran.filter_map(|(p, g)| {
            let gives = p.gives(g.as_ref()?, p.tables.first().map_or(0.0, |t| t.1));
            gives.map(|g| (p, g))
        });
        let (mut told, mut differs) = (false, false);
        for (p, g) in ran {
            told = true;
            differs |= g.is_sure && is_off(g.rows, p.rows, OFF);
        }
        if !differs && !(told && self.is_guess()) {
            return None;
        }
        // Guesses may be as far off for all: what comes of the counts is to take their place.
        let own = Learn {
            differs: differs && self.is_counted(),
            ..Learn::new(Arc::clone(history), self.parts.clone(), self.first)
        };
        if fixed {
            own.fix((0..params.len() as u32 - self.first).collect());
        }
        own.ended(gave, params, now);
        own.asks().then(|| Arc::new(own))
    }
}
