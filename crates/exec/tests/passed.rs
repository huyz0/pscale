//! What a long scan tells its session: how many rows it passed, and how many an index would have found.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use common::crew::{Simulated, eager};
use common::heard::{Asked, listens};
use pscale_exec::Result;
use pscale_exec::batch::Batch;
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{
    Access, Context, Helpers, KeyEnd, Operator, Ready, RowCursor, Run, Scan, Settings, TableSource,
    Wanted, WantedKeys, build,
};
use pscale_exec::plan::{
    Gives, IndexRef, InitValue, KeyBound, PhysicalPlan, Query, SortKey, Subplan, TableRef,
};
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::session::{Scanned, Session};
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType};

fn table() -> TableRef {
    TableRef {
        id: 7,
        name: "t".into(),
        alias: None,
        columns: ["k", "g", "n"]
            .map(|c| Field::new(c, SqlType::INT8, false))
            .into(),
        primary_key: vec![0],
        short: None,
        heap: 0,
        scan: 0,
    }
}

/// `rows` rows: `g` is one of 100 values and `n` one of 7.
fn source(rows: i64) -> MemSource {
    let mut s = MemSource::new();
    let row = |k: i64| vec![Datum::Int8(k), Datum::Int8(k % 100), Datum::Int8(k % 7)];
    let rows: Vec<_> = (0..rows).map(row).collect();
    s.insert(&table(), &rows).unwrap();
    s
}

fn literal(value: i64) -> Expr {
    Expr::Literal {
        value: Datum::Int8(value),
        ty: SqlType::INT8,
    }
}

fn is(column: usize, value: i64) -> Expr {
    Expr::Binary {
        op: BinaryOp::Eq,
        left: Box::new(Expr::Column(column)),
        right: Box::new(literal(value)),
    }
}

fn scan(filter: Option<Expr>) -> PhysicalPlan {
    PhysicalPlan::SeqScan {
        table: table(),
        projection: vec![0],
        filter,
    }
}

fn heard(
    plan: &PhysicalPlan,
    source: MemSource,
    test: Option<Option<Expr>>,
    helpers: Option<Helpers>,
    batches: usize,
) -> (Vec<Asked>, Vec<Scanned>) {
    let query = Query {
        init: vec![],
        root: plan.clone(),
    };
    let (asked, told, _) = heard_query(query, source, test, helpers, batches);
    (asked, told)
}

/// Runs `query` for `batches` of its batches; what was asked and told, and how often.
fn heard_query(
    query: Query,
    source: MemSource,
    test: Option<Option<Expr>>,
    helpers: Option<Helpers>,
    batches: usize,
) -> (Vec<Asked>, Vec<Scanned>, usize) {
    let (listener, session) = listens(test);
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: Some(Arc::new(session)),
        budget: MemoryBudget::new(1 << 30),
        interrupt: None,
        helpers,
        watch: None,
        learns: None,
    };
    let mut run = Run::new(Arc::new(Ready::new(query)), settings, Arc::new(source)).unwrap();
    let mut b = Batch::empty();
    let mut n = 0;
    while n < batches && run.next(&mut b).unwrap() {
        n += 1;
    }
    drop(run);
    let asked = std::mem::take(&mut *listener.asked.lock().unwrap());
    let told = std::mem::take(&mut *listener.told.lock().unwrap());
    let times = *listener.times.lock().unwrap();
    (asked, told, times)
}

fn sums(told: &[Scanned]) -> (u64, u64, u32) {
    let sum = |f: fn(&Scanned) -> u64| told.iter().map(f).sum();
    let ends = told.iter().map(|t| t.ends).sum();
    (sum(|t| t.read), sum(|t| t.found), ends)
}

const ALL: usize = usize::MAX;

#[test]
fn a_long_scan_tells_what_it_read_and_what_an_index_would_find() {
    let (asked, told) = heard(
        &scan(Some(is(1, 5))),
        source(100_000),
        Some(None),
        None,
        ALL,
    );
    assert_eq!(asked, [(None, 0, 1)]);
    assert_eq!(sums(&told), (100_000, 1_000, 1));
    assert!(told.iter().all(|t| !t.looked_up));
    // Also on the way, as nobody may read it to its end: all but the last 32 batches.
    let (_, told) = heard(&scan(Some(is(1, 5))), source(100_000), Some(None), None, 40);
    let (read, found, ends) = sums(&told);
    assert!(read > 0 && read < 100_000, "{read}");
    assert_eq!((found, ends), (read.div_ceil(100), 0));
}

#[test]
fn what_an_index_stands_for_is_tried_on_some_batches() {
    // Of the rows with `g` 5 a seventh has `n` 3, and the scan keeps no more.
    let both = Expr::And(vec![is(1, 5), is(2, 3)]);
    let (asked, told) = heard(
        &scan(Some(both)),
        source(200_000),
        Some(Some(is(1, 5))),
        None,
        ALL,
    );
    assert_eq!(asked, [(None, 0, 2)]);
    let (read, found, ends) = sums(&told);
    assert_eq!((read, ends), (200_000, 1));
    assert!((1_600..=2_400).contains(&found), "{found}");
}

#[test]
fn a_short_scan_or_one_that_no_index_helps_tells_nothing() {
    let nothing = (vec![], vec![]);
    let of = |filter, rows| heard(&scan(filter), source(rows), Some(None), None, ALL);
    assert_eq!(of(Some(is(1, 5)), 4_096), nothing);
    assert_eq!(sums(&of(Some(is(1, 5)), 4_097).1), (4_097, 41, 1));
    assert_eq!(of(None, 50_000), nothing);
    let key = PhysicalPlan::PkGet {
        table: table(),
        key: vec![literal(4)],
        projection: vec![0],
        filter: Some(is(1, 5)),
    };
    assert_eq!(heard(&key, source(50_000), Some(None), None, ALL), nothing);
    // It is asked once.
    let none = heard(&scan(Some(is(1, 5))), source(50_000), None, None, ALL);
    assert_eq!(none, (vec![(None, 0, 1)], vec![]));
}

/// The rows with `n` 3 by index `id`, of which the filter keeps those with `g` 5.
fn range(id: u64) -> PhysicalPlan {
    let end = Some(KeyBound {
        values: vec![literal(3)],
        inclusive: true,
    });
    PhysicalPlan::IndexScan {
        table: table(),
        index: IndexRef {
            id,
            name: "i".into(),
            columns: vec![2, 0],
            unique: false,
        },
        lo: end.clone(),
        hi: end,
        not_null: false,
        backward: false,
        ordered: false,
        projection: vec![0],
        filter: Some(is(1, 5)),
    }
}

#[test]
fn a_range_of_an_index_says_what_it_stands_for() {
    for (id, looked_up) in [(9, true), (0, false)] {
        let (asked, told) = heard(&range(id), source(70_000), Some(None), None, ALL);
        assert_eq!(asked, [(Some(id), 1, 1)]);
        assert_eq!(sums(&told), (10_000, 100, 1));
        assert!(told.iter().all(|t| t.looked_up == looked_up));
    }
}

#[test]
fn helpers_tell_of_the_index_that_the_scan_reads() {
    let mut asked_all = 0;
    for seed in 0..8 {
        let crew = Simulated::new(seed);
        let helpers = Some(eager(Arc::clone(&crew) as _));
        let source = source(200_000).with_parts(10_000);
        let (asked, told) = heard(&range(9), source, Some(None), helpers, ALL);
        assert!(asked.iter().all(|a| *a == (Some(9), 1, 1)), "{asked:?}");
        assert!(told.iter().all(|t| t.looked_up), "seed {seed}");
        asked_all += asked.len();
    }
    assert!(asked_all > 8, "no copy asked");
}

/// `n` rows, each with a scan of `rows` rows of its own.
fn times(n: i64, rows: i64) -> (Vec<Asked>, Vec<Scanned>, usize) {
    let outer = PhysicalPlan::Values {
        schema: vec![Field::new("x", SqlType::INT8, false)],
        rows: (0..n).map(|i| vec![literal(i)]).collect(),
    };
    let subplan = Subplan {
        first: 0,
        outer: 1,
        plan: scan(Some(is(1, 5))),
        gives: Gives::Rows,
        known: None,
    };
    let query = Query {
        init: vec![
            InitValue::Outer(SqlType::INT8),
            InitValue::Subplan(Box::new(subplan)),
        ],
        root: PhysicalPlan::Lateral {
            input: Box::new(outer),
            index: 1,
            args: vec![(Expr::Column(0), SqlType::INT8)],
            outer: false,
            schema: vec![Field::new("k", SqlType::INT8, false)],
        },
    };
    heard_query(query, source(rows), Some(None), None, ALL)
}

#[test]
fn many_short_runs_tell_together() {
    let (asked, told, n) = times(10, 1_200);
    assert_eq!(asked.len(), 1);
    // Four of them are long together, and the next four; the last two are not.
    assert_eq!((n, sums(&told)), (2, (9_600, 96, 8)));
    assert_eq!(times(10, 100).1.len(), 0);
    // No sooner than after 41 of them.
    assert_eq!(times(200, 100).2, 4);
    let (asked, told, _) = times(10, 10_000);
    assert_eq!((asked.len(), sums(&told)), (1, (100_000, 1_000, 10)));
}

#[test]
fn helpers_tell_of_their_parts() {
    let mut ended = 0;
    for seed in 0..20 {
        let crew = Simulated::new(seed);
        let helpers = Some(eager(Arc::clone(&crew) as _));
        let source = source(300_000).with_parts(20_000);
        let (_, told) = heard(&scan(Some(is(1, 5))), source, Some(None), helpers, ALL);
        let (read, found, ends) = sums(&told);
        // Who read less than is long says nothing, though it may be the scan that has the copies.
        assert!(ends <= 1, "seed {seed}: {ends}");
        ended += ends;
        assert!((250_000..=300_000).contains(&read), "seed {seed}: {read}");
        assert!(found.abs_diff(read / 100) <= 60, "seed {seed}: {found}");
    }
    assert!(ended > 10, "{ended}");
}

/// Says of every range that it is most of the table, once told to.
struct Broad(MemSource, AtomicBool);

struct Rows(Box<dyn RowCursor + Send>, bool);

impl RowCursor for Rows {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        self.0.next_row()
    }
    fn is_broad(&mut self) -> Result<bool> {
        Ok(self.1)
    }
}

impl TableSource for Broad {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        self.0.scan(table)
    }
    fn get(&self, table: &TableRef, key: &[Datum], row: &mut Vec<u8>) -> Result<bool> {
        self.0.get(table, key, row)
    }
    fn range(
        &self,
        table: &TableRef,
        index: &IndexRef,
        lo: Option<KeyEnd<'_>>,
        hi: Option<KeyEnd<'_>>,
    ) -> Result<Box<dyn RowCursor + Send>> {
        let rows = self.0.range(table, index, lo, hi)?;
        Ok(Box::new(Rows(rows, self.1.load(Relaxed))))
    }
    fn probe(
        &self,
        table: &TableRef,
        index: &IndexRef,
        keys: &[Vec<Datum>],
    ) -> Result<Box<dyn RowCursor + Send>> {
        self.0.probe(table, index, keys)
    }
}

fn context<'a>(source: &'a dyn TableSource, session: &'a Session) -> Context<'a> {
    let env = Env {
        session: Some(session),
        ..Env::default()
    };
    Context {
        env,
        source,
        interrupt: None,
    }
}

fn drain(op: &mut dyn Operator, cx: &Context<'_>) {
    let mut b = Batch::empty();
    while op.next(cx, &mut b).unwrap() {}
}

#[test]
fn a_run_that_reads_the_whole_table_after_all_says_so() {
    let source = Broad(source(70_000), AtomicBool::new(false));
    let (listener, session) = listens(Some(None));
    let cx = context(&source, &session);
    let mut op = build(&range(9), &MemoryBudget::new(1 << 30)).unwrap();
    op.first(&[SortKey::asc(Expr::Column(0))], 10);
    drain(op.as_mut(), &cx);
    source.1.store(true, Relaxed);
    assert!(op.again());
    drain(op.as_mut(), &cx);
    let told = listener.told.lock().unwrap();
    for (looked_up, read) in [(true, 10_000), (false, 70_000)] {
        let of = told.iter().filter(|t| t.looked_up == looked_up);
        assert_eq!(of.map(|t| t.read).sum::<u64>(), read);
    }
    let wanted = listener.wanted.lock().unwrap();
    assert_eq!(*wanted, [(vec![], 1), (vec![], 1)]);
    assert_eq!(
        *listener.asked.lock().unwrap(),
        [(Some(9), 1, 1), (None, 0, 2)]
    );
}

#[test]
fn rows_found_by_the_keys_of_a_join_are_not_told() {
    let source = source(40_000);
    let (listener, session) = listens(Some(None));
    let cx = context(&source, &session);
    let index = IndexRef {
        id: 9,
        name: "i".into(),
        columns: vec![2, 0],
        unique: false,
    };
    let schema = vec![Field::new("n", SqlType::INT8, false)];
    let mut op = Scan::new(table(), Access::All, vec![2], Some(is(1, 5)), schema)
        .keyed(Some((&index, 0, true)));
    let mut b = Batch::empty();
    while listener.told.lock().unwrap().is_empty() {
        assert!(op.next(&cx, &mut b).unwrap());
    }
    listener.told.lock().unwrap().clear();
    let keys = WantedKeys {
        rows: vec![vec![Datum::Int8(3)]],
        held: None,
    };
    op.only(&Wanted {
        columns: vec![Some(0)],
        keys: Arc::new(keys),
    })
    .unwrap();
    // 5,714 rows.
    drain(&mut op, &cx);
    assert!(listener.told.lock().unwrap().is_empty());
}

#[test]
fn a_run_that_is_cut_short_was_one_too() {
    let source = source(20_000);
    let (listener, session) = listens(Some(None));
    let cx = context(&source, &session);
    let mut op = build(&scan(Some(is(1, 5))), &MemoryBudget::new(1 << 30)).unwrap();
    let mut b = Batch::empty();
    for _ in 0..10 {
        assert!(op.next(&cx, &mut b).unwrap());
        assert!(op.again());
    }
    drain(op.as_mut(), &cx);
    assert_eq!(sums(&listener.told.lock().unwrap()).2, 11);
}
