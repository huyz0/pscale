use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use super::Pool;
use super::pool::Taken;
use crate::error::SqlState;

const MB: usize = 1 << 20;

/// AC-500: budgets that are far larger than the pool together never hold more than it has, whatever
/// threads do, and what is reserved never exceeds what is held.
#[test]
fn budgets_never_hold_more_than_the_pool() {
    // Too small for one thread, so that it is short whatever the threads' turns are.
    const SMALL: usize = 5 * MB;
    let pool = Pool::new(SMALL);
    let shares = [pool.share(), pool.share()];
    let refused = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for t in 0..4u64 {
            let (pool, refused) = (&pool, &refused);
            let budget = shares[t as usize % 2].budget(8 * MB);
            // Two threads to a budget, as a query and its helper.
            for h in 0..2 {
                let budget = budget.clone();
                s.spawn(move || {
                    let mut x = 0x2545_F491_4F6C_DD1D ^ (t * 2 + h + 1) << 7;
                    let mut held: Vec<_> = (0..4).map(|_| budget.reservation()).collect();
                    for _ in 0..20_000 {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        let to = (x >> 8) as usize % (2 * MB);
                        if held[x as usize % 4].resize(to).is_err() {
                            refused.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        assert!(pool.left() <= SMALL, "went below nothing");
                        let mine: usize = held.iter().map(|r| r.bytes()).sum();
                        assert!(mine <= SMALL - pool.left(), "reserved but not taken");
                        if x % 64 == 0 {
                            held.iter_mut().for_each(|r| r.resize(0).unwrap());
                        }
                    }
                });
            }
        }
    });
    assert!(refused.into_inner() > 100, "the pool was never short");
    assert_eq!(pool.left(), SMALL, "all of it came back");
}

/// AC-500: a query that the pool can't serve fails with `53200`, keeps what it had, and goes on once others
/// gave theirs back.
#[test]
fn a_full_pool_refuses_and_recovers() {
    let pool = Pool::new(MB);
    let (one, two) = (pool.share().budget(MB), pool.share().budget(MB));
    let (mut a, mut b) = (one.reservation(), two.reservation());
    a.grow(700_000).unwrap();
    b.grow(100_000).unwrap();
    let e = b.grow(300_000).unwrap_err();
    assert_eq!(e.state, SqlState::OutOfMemory);
    let e = e.to_string();
    assert!(
        e.contains("the memory for all queries of 1048576 bytes"),
        "{e}"
    );
    assert_eq!((b.bytes(), two.used()), (100_000, 100_000));
    drop(a);
    b.grow(300_000).unwrap();
    // Its own limit still counts, and says so.
    let e = b.grow(MB).unwrap_err().to_string();
    assert!(e.contains("the query's budget"), "{e}");
    drop((b, one, two));
    assert_eq!(pool.left(), MB);
}

/// AC-501: one database gets four fifths of the pool, by however many queries, and leaves the rest to
/// the next, which gets as much of it.
#[test]
fn a_database_leaves_room_for_the_next() {
    let pool = Pool::new(100 * MB);
    let fill = |share: &Arc<super::Share>| {
        let mut held = Vec::new();
        for _ in 0..1_000 {
            let mut r = share.budget(MB).reservation();
            if r.grow(MB / 4).is_err() {
                break;
            }
            held.push(r);
        }
        held
    };
    let shares = [pool.share(), pool.share(), pool.share()];
    let first = fill(&shares[0]);
    assert_eq!(first.len(), 320);
    let second = fill(&shares[1]);
    assert_eq!(second.len(), 64);
    // Once the first is done with half, both could have more.
    let first: Vec<_> = first.into_iter().take(160).collect();
    let more = fill(&shares[1]);
    assert!(more.len() > 100, "{}", more.len());
    drop((first, second, more));
    assert_eq!(pool.left(), 100 * MB);
}

/// AC-502: a query that grows row by row goes to the pool some dozens of times, not once a row, and holds
/// at most a quarter more than it uses, or 8 KB, while it grows.
#[test]
fn a_growing_query_rarely_asks_the_pool() {
    let pool = Pool::new(1 << 30);
    let budget = pool.share().budget(512 * MB);
    let mut r = budget.reservation();
    let (mut asked, mut left) = (0, pool.left());
    for _ in 0..1_000_000 {
        r.grow(200).unwrap();
        asked += usize::from(pool.left() != left);
        left = pool.left();
        let held = (1 << 30) - left;
        assert!(held <= r.bytes() + r.bytes() / 4 + (8 << 10));
    }
    assert!(asked < 60, "{asked} times");
    // And gives back what it no longer needs, without waiting for the end.
    r.resize(MB).unwrap();
    assert_eq!((1 << 30) - pool.left(), MB + MB / 4);
    r.resize(0).unwrap();
    // A little stays for the next batch, until the session has nothing to do.
    assert_eq!((1 << 30) - pool.left(), 64 << 10);
    let left = pool.left();
    for _ in 0..100 {
        r.resize(60_000).unwrap();
        assert_eq!(pool.left(), left);
        r.resize(0).unwrap();
        assert_eq!(pool.left(), left);
    }
    r.resize(10_000).unwrap();
    budget.rest();
    assert_eq!((1 << 30) - pool.left(), 10_000);
    drop(r);
    budget.rest();
    assert_eq!(pool.left(), 1 << 30);
}

/// AC-500: what another thread reserves while a budget gives back is still covered: here at the worst time,
/// after the budget looked at what is used. `model/QueryPool.tla` tries all others.
#[test]
fn a_budget_gives_back_nothing_that_is_used() {
    let pool = Pool::new(64 * MB);
    let taken = Taken::new(&pool.share(), 32 * MB);
    let used = AtomicUsize::new(10 * MB);
    assert!(taken.cover(10 * MB, &used));
    used.store(MB, SeqCst);
    let reserve = |now: usize| {
        used.fetch_add(2 * MB, SeqCst);
        assert!(taken.cover(now + 2 * MB, &used));
        now
    };
    taken.keep(&used, reserve, |used| used);
    assert_eq!(64 * MB - pool.left(), 3 * MB);
    // Who asked for much and lost it to another's turn takes nothing more.
    assert!(taken.cover(5 * MB, &used));
    assert_eq!(64 * MB - pool.left(), 3 * MB);
    // And if nobody comes, no more is kept than was said.
    used.store(MB, SeqCst);
    taken.keep(&used, |now| now + 5, |used| used);
    assert_eq!(64 * MB - pool.left(), MB + 5);
}

/// AC-502: a budget takes no more than it may use.
#[test]
fn a_budget_takes_no_more_than_its_limit() {
    let pool = Pool::new(64 * MB);
    let budget = pool.share().budget(10 * MB);
    let mut r = budget.reservation();
    while r.grow(100_000).is_ok() {
        assert!(64 * MB - pool.left() <= 10 * MB);
    }
    let rest = 10 * MB - budget.used();
    assert!(budget.is_over(rest + 1) && !budget.is_over(rest));
}
