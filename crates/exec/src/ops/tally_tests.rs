//! What is counted of an operator that starts over: joins ask a scan for the rows of some keys after they
//! read on in it, and a join above them may ask again.

use std::sync::Mutex;

use super::*;
use crate::batch::{Batch, Column};
use crate::ops::WantedKeys;
use crate::testgen::source::MemSource;
use crate::types::{Datum, SqlType};

/// Gives batches of three rows and drops two more for each, `left` times.
struct Fake {
    schema: Arc<Schema>,
    left: u32,
    dropped: u64,
    /// What else it was told.
    notes: Arc<Mutex<Vec<&'static str>>>,
}

impl Fake {
    fn note(&self, what: &'static str) {
        self.notes.lock().unwrap().push(what);
    }
}

impl Operator for Fake {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self, _: &Context<'_>, out: &mut Batch) -> Result<bool> {
        if self.left == 0 {
            return Ok(false);
        }
        self.left -= 1;
        self.dropped += 2;
        *out = Batch::empty();
        out.len = 3;
        Ok(true)
    }

    fn rest(&mut self) {
        self.note("rest");
    }

    fn expect(&mut self, _: usize) {
        self.note("expect");
    }

    fn all(&mut self) {
        self.note("all");
    }

    fn again(&mut self) -> bool {
        self.note("again");
        self.left > 0
    }

    fn bound(&mut self, _: u64) {
        self.note("bound");
    }

    fn cut(&mut self, _: Cut) {
        self.note("cut");
    }

    fn fields(&mut self, _: usize, _: Vec<Expr>) {
        self.note("fields");
    }

    fn lacks(&mut self, _: &[Option<usize>], _: &Arc<Lacked>) {
        self.note("lacks");
    }

    fn first(&mut self, _: &[SortKey], _: u64) {
        self.note("first");
    }

    fn only(&mut self, _: &Wanted) -> Result<()> {
        self.left = 2;
        Ok(())
    }

    fn told(&self) -> Told {
        Told {
            dropped: self.dropped,
            ..Told::default()
        }
    }
}

fn counted() -> Counted {
    let count = Count::default();
    count.scan.store(true, Relaxed);
    count.due.store(1, Relaxed);
    Counted {
        op: Box::new(Fake {
            schema: Arc::new(Schema::default()),
            left: 5,
            dropped: 0,
            notes: Arc::default(),
        }),
        counts: [count].into(),
        piece: 0,
        open: true,
        given: 0,
        told: (0, 0),
        before: 0,
    }
}

/// Asks for `batches` more at most.
fn read(c: &mut Counted, batches: usize) {
    let source = MemSource::new();
    let cx = Context {
        env: Default::default(),
        source: &source,
        interrupt: None,
    };
    let mut b = Batch::empty();
    for _ in 0..batches {
        if !c.next(&cx, &mut b).unwrap() {
            return;
        }
    }
}

fn gave(c: Counted) -> Gave {
    let tally = Tally {
        nodes: [].into(),
        counts: Arc::clone(&c.counts),
    };
    drop(c);
    tally.gave()[0].unwrap()
}

#[test]
fn only_what_it_gave_since_it_was_asked_last_counts() {
    let keys = Wanted {
        columns: vec![Some(0)],
        keys: Arc::new(WantedKeys {
            rows: vec![vec![]],
            held: None,
        }),
    };
    // Read on in, to its end or not, before each of up to three times that it is asked.
    for before in [0, 1, 9] {
        for times in 1..4 {
            let mut c = counted();
            for _ in 0..times {
                read(&mut c, before);
                c.only(&keys).unwrap();
            }
            read(&mut c, 9);
            let gave = gave(c);
            assert_eq!((gave.rows, gave.read), (6, Some(10)), "{before}, {times}");
            assert!(gave.whole && gave.by_key, "{before}, {times}");
        }
    }
}

#[test]
fn what_was_read_before_a_stop_counts_and_is_not_whole() {
    let mut c = counted();
    read(&mut c, 2);
    let gave = gave(c);
    assert_eq!((gave.rows, gave.read, gave.whole), (6, Some(10), false));
}

#[test]
fn it_passes_on_what_it_is_told_and_notes_that_rows_are_left_out() {
    let notes = Arc::default();
    let with = || {
        let mut c = counted();
        c.op = Box::new(Fake {
            schema: Arc::new(Schema::default()),
            left: 1,
            dropped: 0,
            notes: Arc::clone(&notes),
        });
        c
    };
    let cut = || Cut {
        column: 0,
        key: SortKey::asc(Expr::col(0)),
        last: Column::from_datums(SqlType::INT8, &[Datum::Int8(1)]).unwrap(),
    };
    let since = || std::mem::take(&mut *notes.lock().unwrap());
    let mut c = with();
    c.rest();
    c.expect(1);
    c.all();
    c.bound(1);
    c.fields(0, vec![]);
    c.lacks(&[], &Arc::new(Lacked::new(1)));
    c.first(&[], 1);
    let all = ["rest", "expect", "all", "bound", "fields", "lacks", "first"];
    assert_eq!(since(), all);
    read(&mut c, 9);
    assert_eq!(c.told().dropped, 2);
    assert!(!c.again(), "it has none left, and says so");
    assert!(!gave(c).whole);
    let mut c = with();
    assert!(c.again());
    read(&mut c, 9);
    assert!(!gave(c).whole);
    let mut c = with();
    c.cut(cut());
    read(&mut c, 9);
    assert!(!gave(c).whole);
    assert_eq!(since(), ["again", "again", "cut"]);
}

#[test]
fn nothing_is_said_of_a_piece_that_was_not_built() {
    let tally = Tally::new(&[].into(), 2);
    assert_eq!(tally.gave(), [None, None]);
}
