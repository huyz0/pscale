//! What a plan was made for, what its runs counted, and when to make another (OQ-120).
//!
//! A plan is made again once a count is off by [`OFF`] times, and by twice as much for each change after
//! that, so a statement whose counts differ from run to run comes to rest. If the pieces that are off have
//! constants that the plan also takes others for, these constants get a plan of their own, at most
//! [`APART`] of them. If a new plan does more work than the one before did for the same constants, they
//! get that one back and stay with it.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use pscale_exec::ops::{Gave, Learns, Piece};
use pscale_exec::types::Datum;

use super::shape::{Hash, of_value};
use super::{Atom, History, Key, Of, is_off, work};
use crate::plan::Generic;

/// A count that is off by so many times makes another plan.
const OFF: f64 = 4.0;

/// So many constants of a statement have plans of their own.
const APART: u32 = 4;

/// A new plan is compared with the one before for so many runs with the constants it was made for, of so
/// many runs at most, and may do so many times its work.
const TRIAL: u32 = 8;
const TRIALS: u32 = 16 * TRIAL;
const DEARER: f64 = 1.1;

/// Work of a run that is not worth going back for.
const LITTLE: f64 = 50.0;

/// A scan that was asked for some keys tells which share its filter keeps by the rows that it read, and
/// what was thought before counts as so many more. Once it read [`SAMPLE`] it can say that a plan is off.
const THOUGHT: f64 = 8.0;
const SAMPLE: u64 = 64;

/// The rows a table has now, by its id.
pub type RowsNow = Arc<dyn Fn(u32) -> Option<f64> + Send + Sync>;

/// A piece of a plan, and what it was taken to give.
#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub piece: Piece,
    /// Its relations and conditions.
    pub atoms: Vec<Arc<Atom>>,
    /// The tables it reads and their rows, by id.
    pub tables: Vec<(u32, f64)>,
    /// The places of its relations among the pieces.
    pub leaves: Vec<usize>,
    pub rows: f64,
    /// Whether that was counted, not guessed.
    pub counted: bool,
}

impl Part {
    pub(crate) fn key(&self, value: impl Fn(u32) -> Option<u64>) -> Key {
        let atoms = self.atoms.iter();
        atoms.fold(Key::NONE, |key, a| key.with(a, &value))
    }

    /// The rows it gives of a table of `table`, and whether that is told by some of them, and if so by few.
    fn gives(&self, gave: &Gave, table: f64) -> Option<Gives> {
        match gave.read {
            Some(read) if gave.by_key => {
                let thought = THOUGHT * (self.rows / table.max(1.0)).min(1.0);
                let share = (gave.rows as f64 + thought) / (read as f64 + THOUGHT);
                (read > 0).then_some(Gives {
                    rows: table * share,
                    sampled: true,
                    is_sure: read >= SAMPLE,
                })
            }
            _ => (gave.whole && !gave.by_key).then_some(Gives {
                rows: gave.rows as f64,
                sampled: false,
                is_sure: true,
            }),
        }
    }

    /// The work of a run for it, whose table has `table` rows: many are not looked up but all read.
    fn work(&self, gave: &Gave, table: f64) -> f64 {
        let read = gave.read.unwrap_or(0) as f64;
        let read = match gave.looks_up {
            true => (read * work::LOOKED_UP).min(table * work::SCANNED),
            false => read * work::SCANNED,
        };
        read + gave.rows as f64 * work::JOINED
    }
}

/// What the counts of one run say of a piece.
struct Gives {
    rows: f64,
    sampled: bool,
    is_sure: bool,
}

/// What [`Learn::next`] says.
const STAY: u8 = 0;
const AGAIN: u8 = 1;
const BACK: u8 = 2;

/// A run that another plan is compared with: its work, and the hash of all its constants.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Asked {
    work: f64,
    constants: u64,
}

fn hash<'a>(values: impl Iterator<Item = Option<&'a Datum>>) -> u64 {
    let with = |h: Hash, v: Option<&Datum>| h.with(v.map_or(0, of_value));
    values.fold(Hash::new(10), with).get()
}

/// Constants that are to have a plan of their own: which slots, and the hash of their values.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Apart {
    pub slots: Vec<u32>,
    values: u64,
    /// The run that asked for it.
    by: Asked,
    /// Whether that is to be the plan before.
    back: bool,
}

/// What a plan's runs ask for.
#[derive(Debug)]
pub(crate) enum Next {
    /// Nothing, or another session does it.
    Stay,
    /// To plan again.
    Again,
    /// A plan for these constants alone.
    Apart(Apart),
    /// The plan before, to stay with: for these constants alone, or in the place of this one.
    Back(Box<Generic>, Option<Apart>),
}

impl Apart {
    fn new(slots: Vec<u32>, first: u32, params: &[Datum], by: Asked) -> Apart {
        let values = hash(slots.iter().map(|s| params.get((first + s) as usize)));
        Apart {
            slots,
            values,
            by,
            back: false,
        }
    }

    /// These slots, whatever they are.
    pub(crate) fn slots(slots: Vec<u32>) -> Apart {
        Apart {
            slots,
            values: 0,
            by: Asked::default(),
            back: false,
        }
    }

    fn is_of(&self, other: &Apart) -> bool {
        self.slots == other.slots && self.values == other.values
    }
}

/// The plan before, and the run that made it one.
#[derive(Clone, Debug)]
struct Before {
    plan: Generic,
    by: Asked,
}

#[derive(Debug, Default)]
struct Course {
    before: Option<Before>,
    /// The runs of this plan, those of them that are compared with it, and the work of these.
    all: u32,
    runs: u32,
    work: f64,
    /// The run that asked for another plan.
    asked: Asked,
    apart: Vec<Apart>,
}

/// What a plan learns from its runs.
#[derive(Debug)]
pub struct Learn {
    history: Arc<History>,
    parts: Vec<Part>,
    /// The statement's own parameters are the first so many.
    first: u32,
    /// The slots whose constants are always the same.
    fixed: OnceLock<Vec<u32>>,
    /// How many plans the statement has for some constants alone.
    pinned: Arc<AtomicU32>,
    /// How often the statement was planned again.
    changes: u32,
    /// Whether it is made after another plan of the same statement.
    is_later: bool,
    /// The size of the plan before, which it keeps.
    kept: usize,
    course: Mutex<Course>,
    next: AtomicU8,
    /// Whether constants wait for a plan of their own.
    waits: AtomicBool,
    /// Whether runs are compared with the plan before.
    trial: AtomicBool,
    noted: AtomicBool,
    /// Whether no other plan can be made.
    stopped: AtomicBool,
}

impl Learn {
    pub(crate) fn new(history: Arc<History>, parts: Vec<Part>, first: u32) -> Learn {
        Learn {
            history,
            parts,
            first,
            fixed: OnceLock::new(),
            pinned: Arc::default(),
            changes: 0,
            is_later: false,
            kept: 0,
            course: Mutex::default(),
            next: AtomicU8::new(STAY),
            waits: AtomicBool::new(false),
            trial: AtomicBool::new(false),
            noted: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
        }
    }

    fn course(&self) -> MutexGuard<'_, Course> {
        self.course.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// The pieces whose rows it wants to know.
    pub(crate) fn pieces(&self) -> Arc<[Piece]> {
        self.parts.iter().map(|p| p.piece).collect()
    }

    /// The plan that it is of is used only for the constants it has at `slots`.
    pub(crate) fn fix(&self, slots: Vec<u32>) {
        _ = self.fixed.set(slots);
    }

    /// No other plan can be made of the statement: this one stays.
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Relaxed);
    }

    /// The plan is made after `plan`, for the same statement, or for the constants `apart` of it. Returns the
    /// size of what it keeps to go back to.
    pub(crate) fn follow(&mut self, plan: &Generic, apart: Option<&Apart>) -> usize {
        let Some(old) = &plan.learn else { return 0 };
        let mut course = old.course();
        let this = Before {
            plan: Generic {
                learn: None,
                bytes: plan.bytes.saturating_sub(old.kept),
                ..plan.clone()
            },
            by: apart.map_or(course.asked, |a| a.by),
        };
        // The best so far is the one to go back to.
        let before = match apart {
            Some(_) => None,
            None => course.before.take(),
        };
        let is_best = |b: &Before| b.by.constants == this.by.constants && b.by.work <= this.by.work;
        let before = before.filter(is_best).unwrap_or(this);
        self.kept = before.plan.bytes;
        self.is_later = true;
        // By guesses alone it was no choice to stand by.
        let changes = old.changes + u32::from(!old.is_guess() || old.is_later);
        self.changes = apart.map_or(changes, |_| 0);
        // One for all constants is there alone at first.
        if apart.is_some() || old.fixed.get().is_some() {
            self.pinned = Arc::clone(&old.pinned);
        }
        *self.trial.get_mut() = true;
        *self
            .course
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = Course {
            before: Some(before),
            ..Course::default()
        };
        self.kept
    }

    /// A rough size in bytes.
    pub(crate) fn bytes(&self) -> usize {
        let atom = |a: &Arc<Atom>| 2 * size_of::<usize>() + size_of_val(&a.params[..]);
        let part = |p: &Part| {
            size_of::<Part>() + size_of_val(&p.tables[..]) + p.atoms.iter().map(atom).sum::<usize>()
        };
        size_of::<Learn>() + self.parts.iter().map(part).sum::<usize>()
    }

    /// What is to be done before the plan runs with `params`. One caller is told so, who does it.
    pub(crate) fn next(&self, params: &[Datum]) -> Next {
        if !self.is_due() && !self.waits.load(Relaxed) {
            return Next::Stay;
        }
        match self.next.swap(STAY, Relaxed) {
            AGAIN => return Next::Again,
            BACK => {
                let before = self.course().before.take();
                return before.map_or(Next::Stay, |b| Next::Back(Box::new(b.plan), None));
            }
            _ => {}
        }
        let mut course = self.course();
        let is = |a: &Apart| Apart::new(a.slots.clone(), self.first, params, a.by).is_of(a);
        let Some(at) = course.apart.iter().position(is) else {
            return Next::Stay;
        };
        self.pinned.fetch_add(1, Relaxed);
        let found = course.apart.remove(at);
        self.waits.store(!course.apart.is_empty(), Relaxed);
        if !found.back {
            return Next::Apart(found);
        }
        let before = course.before.take();
        before.map_or(Next::Stay, |b| Next::Back(Box::new(b.plan), Some(found)))
    }

    /// Whether another plan is to be used for all its constants.
    pub(crate) fn is_due(&self) -> bool {
        self.next.load(Relaxed) != STAY
    }

    /// Who is told of the rows of a run with `params`; `now` says how many rows the tables have.
    pub fn run(self: &Arc<Learn>, params: &Arc<[Datum]>, now: RowsNow) -> Arc<dyn Learns> {
        Arc::new(Running {
            learn: Arc::clone(self),
            params: Arc::clone(params),
            now,
        })
    }

    /// Whether nothing was known when the plan was made, and its relations can be joined in several orders.
    fn is_guess(&self) -> bool {
        let relations = self.parts.iter().filter(|p| p.piece.leaf).count();
        relations > 2 && !self.parts.iter().any(|p| p.counted)
    }

    fn off(&self) -> f64 {
        OFF * f64::from(self.changes.min(40)).exp2()
    }

    /// The slots that the constants of `part` are.
    fn slots<'a>(&'a self, part: &'a Part) -> impl Iterator<Item = u32> + 'a {
        let params = part.atoms.iter().flat_map(|a| &a.params);
        params.filter_map(|n| n.checked_sub(self.first + 1))
    }

    fn ended(&self, gave: &[Option<Gave>], params: &[Datum], now: &RowsNow) {
        let ran = || self.parts.iter().zip(gave);
        let ran = || ran().filter_map(|(p, g)| Some((p, g.as_ref()?)));
        let table = |p: &Part| p.tables.first().map_or(0.0, |t| t.1);
        let sure = |p: &Part, g: &Gave| p.gives(g, table(p)).filter(|g| g.is_sure);
        let off = self.off();
        let is_off_now =
            ran().any(|(p, g)| sure(p, g).is_some_and(|g| is_off(g.rows, p.rows, off)));
        let trial = self.trial.load(Relaxed);
        let told = || ran().any(|(p, g)| p.gives(g, table(p)).is_some());
        if self.stopped.load(Relaxed)
            || !is_off_now && !trial && (self.noted.load(Relaxed) || !told())
        {
            return;
        }
        let work: f64 = ran().map(|(p, g)| p.work(g, table(p))).sum();
        let value = |n: u32| {
            let slot = n > self.first;
            slot.then(|| params.get(n as usize - 1).map(of_value))?
        };
        // Once there are counts, what a join takes is known better too: see `plan::joincost`.
        let is_first =
            told() && !self.noted.swap(true, Relaxed) && self.is_guess() && !self.is_later;
        let (mut again, mut most, mut apart) = (is_first, false, BTreeSet::new());
        let fixed = self.fixed.get().map_or(&[][..], |f| f);
        for (part, its) in ran() {
            let sizes: Vec<f64> = { part.tables.iter() }
                .map(|(id, then)| now(*id).unwrap_or(*then))
                .collect();
            let first = sizes.first().copied().unwrap_or(0.0);
            let Some(gives) = part.gives(its, first) else {
                continue;
            };
            let rows = gives.rows;
            let key = part.key(value);
            // Of a join it is known which share of its relations' rows it gives if theirs are.
            let leaves = || {
                part.leaves
                    .iter()
                    .map(|i| (&self.parts[*i], gave[*i].as_ref()))
            };
            let given = |(p, g): (&Part, Option<&Gave>)| {
                let given = g.and_then(|g| p.gives(g, table(p))).map(|g| g.rows);
                given.or(p.counted.then_some(p.rows))
            };
            let thought = |(p, g)| given((p, g)).unwrap_or(p.rows).max(1.0);
            let of = Of {
                sizes: &sizes,
                product: (!part.piece.leaf).then(|| leaves().map(thought).product()),
            };
            let is_share = part.piece.leaf || leaves().all(|l| given(l).is_some());
            self.history.note(key, gives.sampled, is_share, rows, &of);
            let now = |key: Key| self.history.rows(key, &of).unwrap_or(rows);
            if !gives.is_sure || !is_off(rows, part.rows, off) || !is_off(now(key), part.rows, off)
            {
                continue;
            }
            let free = || self.slots(part).filter(|s| !fixed.contains(s));
            if !part.counted || free().next().is_none() {
                again = true;
            } else {
                apart.extend(free());
                // If too many constants differ, the plan is made for most of them.
                let others = Key {
                    exact: key.loose,
                    ..key
                };
                most |= is_off(now(others), part.rows, off);
            }
        }
        let by = Asked {
            work,
            constants: hash(params.iter().map(Some)),
        };
        let mut course = self.course();
        let pinned = self.pinned.load(Relaxed);
        // Constants that keep other rows than those the plan is made for say nothing of its guesses.
        let again = match apart.is_empty() {
            true => again,
            false => most && pinned >= APART,
        };
        if again {
            // Whoever plans again has the counts of this run.
            course.asked = by;
            self.next.store(AGAIN, Relaxed);
        } else if !apart.is_empty() {
            let waiting = course.apart.len() as u32;
            apart.extend(fixed);
            let new = Apart::new(apart.into_iter().collect(), self.first, params, by);
            if pinned + waiting < APART && !course.apart.iter().any(|a| a.is_of(&new)) {
                course.apart.push(new);
                self.waits.store(true, Relaxed);
            }
        } else if trial && !is_off_now {
            let before = course.before.as_ref().map_or(by, |b| b.by);
            course.all += 1;
            if before.constants == by.constants {
                course.runs += 1;
                course.work += work;
            }
            if course.work > f64::from(TRIAL) * (DEARER * before.work + LITTLE) {
                self.trial.store(false, Relaxed);
                let slots = params.len() as u32 - self.first;
                if fixed.len() as u32 == slots {
                    self.next.store(BACK, Relaxed);
                } else if pinned + (course.apart.len() as u32) < APART {
                    let all = Apart::new((0..slots).collect(), self.first, params, by);
                    course.apart.push(Apart { back: true, ..all });
                    self.waits.store(true, Relaxed);
                }
            } else if course.runs >= TRIAL || course.all >= TRIALS {
                self.trial.store(false, Relaxed);
                course.before = None;
            }
        }
    }
}

/// A run of a plan that learns.
struct Running {
    learn: Arc<Learn>,
    params: Arc<[Datum]>,
    now: RowsNow,
}

impl Learns for Running {
    fn ended(&self, gave: &[Option<Gave>]) {
        self.learn.ended(gave, &self.params, &self.now);
    }
}

#[cfg(test)]
#[path = "course_tests.rs"]
mod tests;
