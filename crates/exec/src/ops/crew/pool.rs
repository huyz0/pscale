//! The node's helper threads. A core runs a session, helps a query, or does
//! nothing: helpers and busy session threads together are never more than
//! the cores for longer than a batch takes, as a helper asks after each
//! whether a session has taken its place. While short statements come and
//! go, the cores they use most of the time and one more are kept for them,
//! as one that is free between two of them is not idle; and what other
//! processes use is not idle either ([`Pool::observe`]).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use super::{Crew, Help};

/// A query that asked for help.
struct Asked {
    work: Arc<dyn Help>,
    most: usize,
    helping: usize,
    /// It has nothing to begin, or ends.
    enough: bool,
}

#[derive(Default)]
struct Jobs {
    asked: Vec<Asked>,
    closed: bool,
}

/// How many times in a row the machine is looked at before what it always
/// showed is believed.
const LOOKS: usize = 4;
/// So many turns of sessions within so many looks are traffic, for which
/// cores are kept.
const TRAFFIC: usize = 8;
const WINDOW: usize = 16;
/// Over how many looks the cores that sessions use are averaged: over fewer
/// the average of a full node often seems to be that of a half full one.
const USUAL: usize = 64;

/// The last looks at the machine.
struct Seen {
    looks: usize,
    others: [usize; LOOKS],
    turns: [usize; WINDOW],
    busy: [usize; USUAL],
}

/// See the module documentation.
pub struct Pool {
    cores: usize,
    /// Threads that run a session now.
    busy: AtomicUsize,
    /// How often a thread began to run one.
    turns: AtomicUsize,
    /// Cores to leave to what [`Pool::observe`] saw.
    others: AtomicUsize,
    /// Cores to keep for sessions while short statements come and go.
    kept: AtomicUsize,
    seen: Mutex<Seen>,
    closed: AtomicBool,
    /// Threads that help now.
    helping: AtomicUsize,
    /// Moves when a query has fewer helpers than others, and no core is free.
    unfair: AtomicU64,
    jobs: Mutex<Jobs>,
    /// A query asks for help.
    asks: Condvar,
    /// A helper left.
    left: Condvar,
    /// How a query's thread sleeps.
    sleep: Sleep,
}

/// Runs what it is given, for which the thread sleeps.
type Sleep = fn(&mut dyn FnMut());

impl Pool {
    /// Helpers for `cores` cores. A query's thread waits for its helpers
    /// inside `sleep`.
    pub fn new(cores: usize, sleep: Sleep) -> Pool {
        Pool {
            cores,
            busy: AtomicUsize::new(0),
            turns: AtomicUsize::new(0),
            others: AtomicUsize::new(0),
            kept: AtomicUsize::new(0),
            seen: Mutex::new(Seen {
                looks: 0,
                others: [0; LOOKS],
                turns: [0; WINDOW],
                busy: [0; USUAL],
            }),
            closed: AtomicBool::new(false),
            helping: AtomicUsize::new(0),
            unfair: AtomicU64::new(0),
            jobs: Mutex::default(),
            asks: Condvar::new(),
            left: Condvar::new(),
            sleep,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cores it is for.
    pub fn cores(&self) -> usize {
        self.cores
    }

    /// Threads that run a session now.
    pub fn sessions(&self) -> usize {
        self.busy.load(SeqCst)
    }

    /// A thread begins to run a session.
    pub fn enter(&self) {
        self.busy.fetch_add(1, SeqCst);
        self.turns.fetch_add(1, Relaxed);
    }

    /// It is done for now.
    pub fn leave(&self) {
        self.busy.fetch_sub(1, SeqCst);
    }

    /// Looks at the machine, which is to happen some hundred times a second:
    /// `running` threads want a core now, this one not counted, of all
    /// processes on it, and it has `elsewhere` cores that are not the pool's.
    /// None if the system does not say.
    pub fn observe(&self, running: Option<usize>, elsewhere: usize) {
        let busy = self.busy.load(SeqCst);
        let own = busy + self.helping.load(SeqCst);
        let others = running.unwrap_or(0).saturating_sub(own + elsewhere);
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let turns = self.turns.load(Relaxed);
        let at = seen.looks;
        seen.looks += 1;
        seen.others[at % LOOKS] = others;
        let before = std::mem::replace(&mut seen.turns[at % WINDOW], turns);
        seen.busy[at % USUAL] = busy;
        let least = seen.others.iter().min().copied();
        self.others.store(least.unwrap_or(0), SeqCst);
        let traffic = turns.wrapping_sub(before) >= TRAFFIC;
        let usual = (seen.busy.iter().sum::<usize>() + USUAL / 2) / USUAL;
        self.kept.store(if traffic { usual + 1 } else { 0 }, SeqCst);
    }

    /// Takes a core that nobody uses.
    fn claim(&self) -> bool {
        let free = |h| (h < self.idle()).then_some(h + 1);
        self.helping.fetch_update(SeqCst, SeqCst, free).is_ok()
    }

    /// Gives the core back if a session needs it.
    fn yields(&self) -> bool {
        let over = |h| (h > self.idle()).then(|| h - 1);
        self.helping.fetch_update(SeqCst, SeqCst, over).is_ok()
    }

    /// A helper thread's work, until [`Pool::close`].
    pub fn run(&self) {
        let mut jobs = self.lock();
        while !jobs.closed {
            // The query with the fewest helpers first.
            let wanting = jobs.asked.iter_mut();
            let next = wanting
                .filter(|a| !a.enough && a.helping < a.most)
                .min_by_key(|a| a.helping);
            let Some(next) = next.filter(|_| self.claim()) else {
                jobs = self.asks.wait(jobs).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            next.helping += 1;
            let work = Arc::clone(&next.work);
            drop(jobs);
            let yielded = self.help(&work);
            if !yielded {
                self.helping.fetch_sub(1, SeqCst);
            }
            jobs = self.lock();
            if let Some(a) = find(&mut jobs, &work) {
                a.helping -= 1;
                // It is asked again after the query's next batch.
                a.enough = true;
            }
            // Before the query hears of it, which then holds the last one.
            drop(work);
            self.left.notify_all();
        }
    }

    /// Whether the core was given back by the helper itself.
    fn help(&self, work: &Arc<dyn Help>) -> bool {
        let mut yielded = false;
        let mut seen = self.unfair.load(SeqCst);
        let mut stay = || {
            yielded = self.yields();
            let now = self.unfair.load(SeqCst);
            !yielded && (now == std::mem::replace(&mut seen, now) || !self.over(work))
        };
        // A job whose worker panicked fails by itself.
        let _ = catch_unwind(AssertUnwindSafe(|| work.help(&mut stay)));
        yielded
    }

    /// Whether `work` has more helpers than its share while another has less.
    fn over(&self, work: &Arc<dyn Help>) -> bool {
        let mut jobs = self.lock();
        let least = jobs.asked.iter().filter(|a| !a.enough).map(|a| a.helping);
        let least = least.min();
        let mine = find(&mut jobs, work).map_or(0, |a| a.helping);
        least.is_some_and(|l| l + 1 < mine)
    }

    /// Sends the threads home, after the batch they are at.
    pub fn close(&self) {
        self.closed.store(true, SeqCst);
        self.lock().closed = true;
        self.asks.notify_all();
    }
}

fn find<'a>(jobs: &'a mut Jobs, work: &Arc<dyn Help>) -> Option<&'a mut Asked> {
    jobs.asked.iter_mut().find(|a| Arc::ptr_eq(&a.work, work))
}

impl Crew for Pool {
    fn idle(&self) -> usize {
        if self.closed.load(SeqCst) {
            return 0;
        }
        let sessions = self.busy.load(SeqCst).max(self.kept.load(SeqCst));
        self.cores
            .saturating_sub(sessions + self.others.load(SeqCst))
    }

    fn call(&self, work: &Arc<dyn Help>, most: usize) {
        let mut jobs = self.lock();
        let helping = match find(&mut jobs, work) {
            Some(a) => {
                a.enough = false;
                a.helping
            }
            None => {
                jobs.asked.push(Asked {
                    work: Arc::clone(work),
                    most,
                    helping: 0,
                    enough: false,
                });
                0
            }
        };
        if helping >= most {
            return;
        }
        let others = jobs.asked.iter().map(|a| a.helping).max();
        drop(jobs);
        let (idle, now) = (self.idle(), self.helping.load(SeqCst));
        for _ in now..idle.min(now + most - helping) {
            self.asks.notify_one();
        }
        if now >= idle && others.is_some_and(|m| helping + 1 < m) {
            self.unfair.fetch_add(1, SeqCst);
        }
    }

    fn dismiss(&self, work: &Arc<dyn Help>) {
        let mut jobs = self.lock();
        if let Some(a) = find(&mut jobs, work) {
            a.enough = true;
        }
        let busy = |j: &mut Jobs| find(j, work).is_some_and(|a| a.helping > 0);
        if busy(&mut jobs) {
            drop(jobs);
            self.sleep(&mut || drop(self.left.wait_while(self.lock(), busy)));
            jobs = self.lock();
        }
        jobs.asked.retain(|a| !Arc::ptr_eq(&a.work, work));
    }

    fn sleep(&self, wait: &mut dyn FnMut()) {
        (self.sleep)(wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(cores: usize) -> Pool {
        Pool::new(cores, |wait| wait())
    }

    struct Nothing;

    impl Help for Nothing {
        fn help(&self, _: &mut dyn FnMut() -> bool) {}
    }

    fn work() -> Arc<dyn Help> {
        Arc::new(Nothing)
    }

    #[test]
    fn a_helper_has_a_core_until_a_session_takes_it() {
        let p = pool(3);
        p.enter();
        assert_eq!(p.idle(), 2);
        assert!(p.claim() && p.claim() && !p.claim());
        assert!(!p.yields());
        p.enter();
        // One of the two gives way.
        assert!(p.yields() && !p.yields());
        p.enter();
        p.enter();
        assert_eq!(p.idle(), 0);
        assert!(p.yields() && !p.claim());
        (0..4).for_each(|_| p.leave());
        assert_eq!(p.idle(), 3);
        p.close();
        p.observe(None, 0);
        assert_eq!(p.idle(), 0);
    }

    #[test]
    fn cores_are_kept_while_short_statements_come_and_go() {
        let p = pool(4);
        p.enter();
        let rounds = |turns: usize, also: usize| {
            for _ in 0..USUAL {
                (0..turns).for_each(|_| {
                    p.enter();
                    p.leave();
                });
                (0..also).for_each(|_| p.enter());
                p.observe(None, 0);
                (0..also).for_each(|_| p.leave());
            }
        };
        // A long query alone: nothing is kept but its own.
        rounds(0, 0);
        assert_eq!(p.idle(), 3);
        // Short ones that hardly take time: one more.
        rounds(2, 0);
        assert_eq!(p.idle(), 2);
        // That take two cores of the time, though none now.
        rounds(1, 2);
        assert_eq!(p.idle(), 0);
        // They stop.
        rounds(0, 0);
        assert_eq!(p.idle(), 3);
    }

    #[test]
    fn half_a_core_counts_as_one() {
        let p = pool(4);
        assert_eq!(p.cores(), 4);
        for i in 0..2 * USUAL {
            (0..TRAFFIC).for_each(|_| {
                p.enter();
                p.leave();
            });
            (0..i % 2).for_each(|_| p.enter());
            p.observe(None, 0);
            (0..i % 2).for_each(|_| p.leave());
        }
        assert_eq!(p.idle(), 4 - (1 + 1));
    }

    #[test]
    fn what_others_use_all_the_time_is_not_idle() {
        let p = pool(4);
        p.enter();
        assert!(p.claim());
        // The two are the pool's own; four cores more are not its business.
        (0..LOOKS).for_each(|_| p.observe(Some(2 + 4), 4));
        assert_eq!(p.idle(), 3);
        (1..LOOKS).for_each(|_| p.observe(Some(2 + 4 + 2), 4));
        assert_eq!(p.idle(), 3, "not for long enough");
        p.observe(Some(2 + 4 + 3), 4);
        assert_eq!(p.idle(), 1);
        p.observe(Some(2), 4);
        assert_eq!(p.idle(), 3);
    }

    /// Asks `stay` once and again after each of some things happen.
    struct Told(Vec<fn(&Pool)>, Arc<Pool>, Mutex<Vec<bool>>);

    impl Help for Told {
        fn help(&self, stay: &mut dyn FnMut() -> bool) {
            let mut told = vec![stay()];
            for happens in &self.0 {
                happens(&self.1);
                told.push(stay());
            }
            *self.2.lock().unwrap() = told;
        }
    }

    #[test]
    fn a_helper_is_told_to_leave_for_a_session_or_another_query() {
        // The query's own thread, one that helps it, and room for one more session.
        let told = |helping, happens: Vec<fn(&Pool)>| {
            let p = Arc::new(pool(3));
            p.enter();
            assert!(p.claim());
            let told = Arc::new(Told(happens, Arc::clone(&p), Mutex::default()));
            let work: Arc<dyn Help> = Arc::clone(&told) as _;
            p.call(&work, 9);
            p.call(&self::work(), 9);
            find(&mut p.lock(), &work).unwrap().helping = helping;
            let yielded = p.help(&work);
            let told = told.2.lock().unwrap().clone();
            assert_eq!(p.helping.load(SeqCst), usize::from(!yielded));
            (told, yielded)
        };
        assert_eq!(told(1, vec![Pool::enter]), (vec![true, true], false));
        let two: Vec<fn(&Pool)> = vec![Pool::enter, Pool::enter];
        assert_eq!(told(1, two), (vec![true, true, false], true));
        // Another query has none, and this one more than it needs: looked at when that is told.
        let unfair = |p: &Pool| {
            p.unfair.fetch_add(1, SeqCst);
        };
        assert_eq!(told(2, vec![unfair]), (vec![true, false], false));
        assert_eq!(told(2, vec![|_| ()]), (vec![true, true], false));
        assert_eq!(told(1, vec![unfair]), (vec![true, true], false));
    }

    #[test]
    fn a_query_with_more_than_its_share_shares() {
        let p = pool(1);
        let (a, b) = (work(), work());
        p.enter();
        p.call(&a, 3);
        p.call(&b, 3);
        assert_eq!(
            p.idle(),
            0,
            "the session's alone: a query that waits has no core"
        );
        p.leave();
        assert_eq!(p.idle(), 1);
        p.enter();
        find(&mut p.lock(), &a).unwrap().helping = 3;
        assert!(!p.over(&b) && p.over(&a));
        let before = p.unfair.load(SeqCst);
        p.call(&b, 3);
        assert_eq!(p.unfair.load(SeqCst), before + 1);
        p.call(&a, 3);
        find(&mut p.lock(), &b).unwrap().helping = 2;
        assert!(!p.over(&a));
        p.call(&b, 3);
        assert_eq!(p.unfair.load(SeqCst), before + 1);
        // One that wants no more has no share.
        find(&mut p.lock(), &b).unwrap().helping = 0;
        find(&mut p.lock(), &b).unwrap().enough = true;
        assert!(!p.over(&a));
        find(&mut p.lock(), &a).unwrap().helping = 0;
    }
}
