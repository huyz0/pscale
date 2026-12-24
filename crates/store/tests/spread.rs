//! A database spread over groups in a store with one: its commits wait for the clocks.

mod common;

use std::time::Duration;

use common::{Disk, Seeded, Steps, begin, run};
use pscale_sim::{Clock, Entropy, SimTime};
use pscale_store::{Ended, Keys, Settings, Store, StoreError};
use pscale_txn::Isolation::ReadCommitted;
use pscale_txn::{SPREAD, TxnError};

const ERROR: Duration = Duration::from_millis(5);

fn key(k: u8) -> Vec<u8> {
    [&(SPREAD | 7).to_be_bytes()[..], &[k]].concat()
}

/// Moves 20 microseconds at each reading, so that a store that opens is not at it for long.
#[derive(Clone, Default)]
struct Strides(Steps);

impl Clock for Strides {
    fn now(&self) -> SimTime {
        self.0.jump(Duration::from_micros(19));
        self.0.now()
    }
}

fn open(disk: &Disk, clock: &Strides, error: Option<Duration>) -> Store {
    let settings = Settings {
        clock_error: error,
        ..Settings::default()
    };
    let keys = Keys::new(Seeded(Entropy::new(3)));
    Store::open(disk.clone(), keys, clock.clone(), settings).unwrap()
}

async fn newest(s: &Store) -> Option<Vec<u8>> {
    let t = begin(s, ReadCommitted);
    let r = t.read_latest(&key(1), |v| v.map(<[u8]>::to_vec)).await;
    r.unwrap()
}

/// Whether `f` still waits after a while in which the clock stands.
async fn waits<F: Future + Unpin>(f: &mut F) -> bool {
    tokio::time::timeout(Duration::from_millis(50), f)
        .await
        .is_err()
}

#[test]
fn a_commit_is_answered_and_shown_once_every_clock_is_past_it() {
    run(async {
        let (disk, clock) = (Disk::default(), Strides::default());
        let s = open(&disk, &clock, Some(ERROR));
        let t = begin(&s, ReadCommitted);
        t.write(&key(1), Some(b"1")).unwrap();
        let mut commit = Box::pin(t.commit());
        assert!(waits(&mut commit).await);
        let mut read = Box::pin(newest(&s));
        let other = begin(&s, ReadCommitted);
        let of = key(1);
        let mut version = Box::pin(other.newest_version(&of));
        s.tick().unwrap();
        assert!(waits(&mut read).await && waits(&mut commit).await);
        assert!(waits(&mut version).await);
        clock.0.jump(2 * ERROR);
        s.tick().unwrap();
        assert_eq!(commit.await, Ok(Ended::Committed));
        assert_eq!(read.await.as_deref(), Some(&b"1"[..]));
        assert!(version.await.unwrap().as_u64() > 0);
    });
}

/// Not only at the next tick: the store says when to ask, and that then is late enough and no sooner than
/// it need be.
#[test]
fn a_commit_is_shown_when_the_store_says_so() {
    run(async {
        let (disk, clock) = (Disk::default(), Strides::default());
        let s = open(&disk, &clock, Some(ERROR));
        s.show();
        assert_eq!(s.shown_in(), None);
        let txns = [1, 2, 3].map(|k| (k, begin(&s, ReadCommitted)));
        let mut all = Vec::new();
        for (k, t) in &txns {
            t.write(&key(*k), Some(b"1")).unwrap();
            let mut commit = Box::pin(t.commit());
            assert!(waits(&mut commit).await);
            all.push(commit);
            let wait = s.shown_in().expect("it waits for the clocks");
            assert!(wait <= 2 * ERROR + Duration::from_micros(1), "{wait:?}");
            clock.0.jump(ERROR / 2);
        }
        // The first one's turn, then each other's. The clock moves on whenever it is read.
        for mut commit in all {
            let wait = s.shown_in().expect("it waits for the clocks");
            clock
                .0
                .jump(wait.saturating_sub(Duration::from_micros(200)));
            s.show();
            assert!(waits(&mut commit).await);
            clock.0.jump(s.shown_in().expect("it still waits"));
            s.show();
            assert_eq!(commit.await, Ok(Ended::Committed));
        }
        assert_eq!(s.shown_in(), None);
        assert_eq!(newest(&s).await.as_deref(), Some(&b"1"[..]));
    });
}

/// A store opens with such commits in its log: it waits until they may be shown, by its bound or
/// without one, and then takes writes only with one.
#[test]
fn a_store_opens_over_commits_that_wait() {
    run(async {
        let (disk, clock) = (Disk::default(), Strides::default());
        for error in [Some(ERROR), None, Some(ERROR)] {
            let s = open(&disk, &clock, error);
            let had = newest(&s).await;
            let t = begin(&s, ReadCommitted);
            t.write(&key(1), Some(b"1")).unwrap();
            let mut commit = Box::pin(t.commit());
            if error.is_none() {
                assert_eq!(had.as_deref(), Some(&b"1"[..]));
                let refused = StoreError::Txn(TxnError::ClockUnbounded);
                assert_eq!(commit.await, Err(refused));
                continue;
            }
            // The process ends before it is answered.
            assert!(waits(&mut commit).await);
        }
        let s = open(&disk, &clock, None);
        assert_eq!(newest(&s).await.as_deref(), Some(&b"1"[..]));
    });
}
