//! A session's server that writes down what scans ask and tell.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use pscale_crypto::SeededRandom;
use pscale_exec::expr::Expr;
use pscale_exec::plan::TableRef;
use pscale_exec::scalar::session::{Host, Identity, Passing, Scanned, Served, Session};
use pscale_exec::{ExecError, Result};
use pscale_sim::Entropy;

/// What was asked: the index that was read, how many conditions that stands for, and those of the filter.
pub type Asked = (Option<u64>, usize, usize);

/// Answers that an index on column 1 would help.
pub struct Listener {
    /// None: that no index would.
    test: Option<Option<Expr>>,
    /// The index has the rows in no order that is wanted.
    unordered: bool,
    pub asked: Mutex<Vec<Asked>>,
    /// What each scan did in all, by what it told last.
    pub told: Mutex<Vec<Scanned>>,
    /// How often one told.
    pub times: Mutex<usize>,
    /// The columns with keys of a join, and how many there are to the order.
    pub wanted: Mutex<Vec<(Vec<usize>, usize)>>,
}

struct Hosted(Arc<Listener>);

fn no<T>() -> Result<T> {
    Err(ExecError::unsupported("this"))
}

impl Host for Hosted {
    fn passing(&self, p: &Passing<'_>) -> Option<Served> {
        let tests = match p.filter {
            Some(Expr::And(v)) => v.len(),
            f => usize::from(f.is_some()),
        };
        let index = p.index.map(|i| i.id);
        let wanted = (p.keys.to_vec(), p.order.len());
        self.0.wanted.lock().unwrap().push(wanted);
        self.0
            .asked
            .lock()
            .unwrap()
            .push((index, p.held.len(), tests));
        self.0.test.clone().map(|test| Served {
            equal: vec![1],
            range: None,
            test,
            exact: false,
            ordered: !p.order.is_empty() && p.keys.is_empty() && !self.0.unordered,
        })
    }

    fn scanned(&self, table: &TableRef, served: &Served, before: &Scanned, now: &Scanned) {
        assert_eq!((table.id, &served.equal), (7, &vec![1]));
        *self.0.times.lock().unwrap() += 1;
        let mut told = self.0.told.lock().unwrap();
        match told.iter_mut().find(|t| *t == before) {
            Some(last) => *last = *now,
            None => {
                assert_eq!(before.read, 0, "each says what comes after the last");
                told.push(*now);
            }
        }
    }

    fn setting(&self, _: &str) -> Result<Option<String>> {
        no()
    }
    fn set(&self, _: &str, _: Option<&str>, _: bool) -> Result<String> {
        no()
    }
    fn identity(&self, _: Identity) -> Result<Option<String>> {
        no()
    }
    fn no_setting(&self, name: &str) -> ExecError {
        ExecError::unsupported(name)
    }
    fn index_status(&self, _: &[String]) -> Result<String> {
        no()
    }
    fn next_numbers(&self, _: u32, _: usize) -> Result<Vec<i64>> {
        no()
    }
    fn last_number(&self, _: Option<u32>) -> Result<i64> {
        no()
    }
    fn set_number(&self, _: u32, _: i64, _: bool) -> Result<()> {
        no()
    }
    fn number(&self, _: u32) -> Result<(i64, i64, bool)> {
        no()
    }
    fn serial_sequence(&self, _: &str, _: &str) -> Result<Option<String>> {
        no()
    }
    fn sleep(&self, _: Duration) -> Result<()> {
        no()
    }
}

/// A session that writes down what it is told, and answers `test` to who asks.
pub fn listens(test: Option<Option<Expr>>) -> (Arc<Listener>, Session) {
    listens_to(test, false)
}

/// The same; of an index that has rows in no order that is wanted, if `unordered`.
pub fn listens_to(test: Option<Option<Expr>>, unordered: bool) -> (Arc<Listener>, Session) {
    let listener = Arc::new(Listener {
        test,
        asked: Mutex::default(),
        told: Mutex::default(),
        times: Mutex::default(),
        wanted: Mutex::default(),
        unordered,
    });
    let session = Session::new(Box::new(|| 0), Box::new(SeededRandom::new(Entropy::new(7))));
    let session = session.with_host(Box::new(Hosted(Arc::clone(&listener))));
    (listener, session)
}
