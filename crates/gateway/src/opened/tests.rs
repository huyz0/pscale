use std::cell::Cell;
use std::future::pending;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::task::{Context, Poll, Waker};

use super::*;

#[derive(Debug, Default)]
struct Db {
    number: u32,
    used: AtomicBool,
    /// Used from the second look on.
    used_next: AtomicBool,
    unsettled: AtomicBool,
}

impl Used for Db {
    fn is_used(&self) -> bool {
        let next = self.used_next.swap(false, SeqCst);
        self.used.fetch_or(next, SeqCst)
    }

    fn is_settled(&self) -> bool {
        !self.unsettled.load(SeqCst)
    }
}

const AFTER: Duration = Duration::from_secs(60);

fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// The outcome of `f` if it need not wait.
fn now<T>(f: impl Future<Output = T>) -> Option<T> {
    match pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(t) => Some(t),
        Poll::Pending => None,
    }
}

/// Opens databases and counts them.
#[derive(Default)]
struct Opens {
    all: Opened<Db>,
    made: Cell<u32>,
}

impl Opens {
    fn get(&self, id: u64) -> Arc<Db> {
        let open = async || {
            self.made.set(self.made.get() + 1);
            Ok::<_, ()>(Db {
                number: self.made.get(),
                ..Db::default()
            })
        };
        now(self.all.get(id, open)).unwrap().unwrap()
    }

    fn sweep(&self, seconds: u64) -> usize {
        let (closed, unsettled) = self.all.close_idle(at(seconds), AFTER);
        assert_eq!(unsettled.len(), 0);
        closed
    }
}

/// AC-740: neither sooner nor much later, and a use between two sweeps counts.
#[test]
fn a_database_is_closed_when_nobody_has_used_it_for_a_while() {
    let o = Opens::default();
    drop(o.get(1));
    assert_eq!((o.sweep(100), o.sweep(159), o.all.len()), (0, 0, 1));
    assert_eq!(o.get(1).number, 1);
    assert_eq!((o.sweep(160), o.sweep(219), o.sweep(220)), (0, 0, 1));
    assert_eq!(o.all.len(), 0);
    assert_eq!(o.get(1).number, 2);
    // A clock that goes back closes nothing.
    assert_eq!((o.sweep(300), o.sweep(200), o.sweep(360)), (0, 0, 1));
}

/// AC-741: whoever holds it, or a part of it, keeps it open, and the time begins when they let go.
#[test]
fn a_database_in_use_stays_open() {
    let o = Opens::default();
    let held = o.get(1);
    assert_eq!((o.sweep(0), o.sweep(1_000)), (0, 0));
    held.used.store(true, SeqCst);
    let weak = Arc::downgrade(&held);
    drop(held);
    assert_eq!((o.sweep(2_000), o.sweep(3_000)), (0, 0));
    weak.upgrade().unwrap().used.store(false, SeqCst);
    assert_eq!((o.sweep(4_000), o.sweep(4_059)), (0, 0));
    // One that only knows of it does not.
    assert_eq!(o.sweep(4_060), 1);
    assert!(weak.upgrade().is_none());
}

/// AC-740: the time begins anew with the end of any use, also of an opening or of a part that nobody asked for here.
#[test]
fn the_time_begins_with_the_end_of_a_use() {
    let o = Opens::default();
    let held = o.get(1);
    let taken = Arc::clone(&o.all.all()[&1].db);
    assert_eq!((o.sweep(0), o.sweep(100)), (0, 0));
    drop(held);
    assert_eq!((o.sweep(200), o.sweep(300)), (0, 0));
    drop(taken);
    assert_eq!((o.sweep(400), o.sweep(459)), (0, 0));
    let used = |used| {
        let all = o.all.all();
        all[&1].db.get().unwrap().used.store(used, SeqCst);
    };
    used(true);
    assert_eq!(o.sweep(500), 0);
    used(false);
    assert_eq!((o.sweep(510), o.sweep(569), o.sweep(570)), (0, 0, 1));
}

/// A part that is taken just as the sweep closes the database.
#[test]
fn a_database_that_a_sweep_can_not_close_stays() {
    let o = Opens::default();
    drop(o.get(1));
    // The sweep looks once at each, and again when it has it.
    let db = |all: &BTreeMap<_, Slot<Db>>| Arc::clone(all[&1].db.get().unwrap());
    assert_eq!(o.sweep(0), 0);
    db(&o.all.all()).used_next.store(true, SeqCst);
    assert_eq!((o.sweep(60), o.all.len()), (0, 1));
    db(&o.all.all()).used.store(false, SeqCst);
    assert_eq!((o.sweep(61), o.get(1).number), (1, 2));
}

/// What a sweep does if somebody takes the database between its look and its hand.
#[test]
fn a_database_that_is_taken_meanwhile_comes_back() {
    let slot = |db: &Arc<Db>| Slot {
        db: Arc::new(OnceCell::new_with(Some(Arc::clone(db)))),
        idle: Some(at(1)),
    };
    let db = Arc::<Db>::default();
    let back = slot(&db).close().expect_err("it is held");
    assert!(Arc::ptr_eq(back.db.get().unwrap(), &db) && back.idle == Some(at(1)));
    // Somebody is about to take it.
    let taker = Arc::clone(&back.db);
    drop(db);
    let back = back.close().expect_err("it is being taken");
    drop(taker);
    back.db.get().unwrap().used.store(true, SeqCst);
    let back = back.close().expect_err("a part is held");
    back.db.get().unwrap().used.store(false, SeqCst);
    assert!(back.close().is_ok_and(|db| db.is_some()));
}

/// AC-749: one with something to write is handed out for that, and closed by the same time after it, unless
/// somebody came meanwhile.
#[test]
fn a_database_is_settled_before_it_is_closed() {
    let o = Opens::default();
    let sweep = |s| o.all.close_idle(at(s), AFTER);
    for comes in [true, false] {
        o.get(1).unsettled.store(true, SeqCst);
        assert_eq!((sweep(0).1.len(), sweep(59).1.len()), (0, 0));
        let (closed, unsettled) = sweep(60);
        assert_eq!((closed, unsettled.len(), o.all.len()), (0, 1, 1));
        unsettled[0].unsettled.store(false, SeqCst);
        if comes {
            drop(o.get(1));
        }
        drop(unsettled);
        assert_eq!(sweep(60).0, usize::from(!comes));
    }
}

/// AC-743: the second waits for the first, and gets what that opened; others wait for neither.
#[test]
fn a_database_is_opened_by_one() {
    let o = Opens::default();
    let gate = tokio::sync::Semaphore::new(0);
    let slow = async || {
        let _go = gate.acquire().await;
        Ok::<_, ()>(Db {
            number: 77,
            ..Db::default()
        })
    };
    let never = async || -> Result<Db, ()> { unreachable!("two open one database") };
    let mut first = pin!(o.all.get(1, slow));
    let mut second = pin!(o.all.get(1, never));
    assert!(now(first.as_mut()).is_none() && now(second.as_mut()).is_none());
    assert_eq!(o.get(2).number, 1);
    // One that is being opened is in use, however long that takes.
    assert_eq!((o.sweep(0), o.sweep(500), o.all.len()), (0, 1, 0));
    gate.add_permits(1);
    let (a, b) = (now(first).unwrap().unwrap(), now(second).unwrap().unwrap());
    assert!(a.number == 77 && Arc::ptr_eq(&a, &b));
}

/// AC-743: an opening that fails, or whose client goes, is as if it had never been.
#[test]
fn a_database_that_was_not_opened_is_opened_by_the_next() {
    let o = Opens::default();
    let failed = now(o.all.get(1, async || Err::<Db, _>("no"))).unwrap();
    assert_eq!(failed.unwrap_err(), "no");
    assert!(now(o.all.get(1, async || pending::<Result<Db, ()>>().await)).is_none());
    assert_eq!(o.all.len(), 0);
    // Nothing is left of those that nobody opened in the end.
    assert_eq!((o.sweep(0), o.sweep(60)), (0, 0));
    assert!(o.all.all().is_empty());
    assert_eq!(o.get(1).number, 1);
}

/// A sweep looks at all, some at a time.
#[test]
fn every_database_is_looked_at() {
    for n in [0, 1, STEP, STEP + 1, 3 * STEP + 5] {
        let o = Opens::default();
        let held: Vec<_> = (0..n as u64).map(|id| o.get(id)).collect();
        let odd: Vec<_> = held.into_iter().skip(1).step_by(2).collect();
        assert_eq!((o.sweep(0), o.sweep(60)), (0, n - odd.len()));
        assert_eq!(o.all.len(), odd.len());
        drop(odd);
        assert_eq!((o.sweep(61), o.sweep(121), o.all.len()), (0, n / 2, 0));
    }
}
