//! What a run tells of the rows that its scans and joins gave (AC-720): each piece that says it was read
//! to its end gave what the same plan gives by itself, whoever ran it, and no answer changes.

mod common;

use std::sync::{Arc, Mutex};

use common::crew::{Simulated, answer, eager};
use pscale_exec::batch::Batch;
use pscale_exec::expr::{BinaryOp, Expr};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Gave, Helpers, Learns, Piece, Ready, Run, Settings};
use pscale_exec::plan::{IndexRef, JoinKind, PhysicalPlan, Query, TableRef};
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType};

/// Keeps what each run told.
#[derive(Default)]
struct Told(Mutex<Vec<Vec<Option<Gave>>>>);

impl Learns for Told {
    fn ended(&self, gave: &[Option<Gave>]) {
        self.0.lock().unwrap().push(gave.to_vec());
    }
}

/// Table `n`, from 1 on: a key, a column that joins, and one that a filter reads.
fn table(n: u8) -> TableRef {
    let col = |name| Field::new(name, SqlType::INT4, true);
    TableRef {
        alias: None,
        id: u64::from(n),
        name: format!("t{n}"),
        columns: vec![col("id"), col("j"), col("k")],
        primary_key: vec![0],
        short: None,
        scan: n,
        heap: 0,
    }
}

/// Tables of so many rows, each `j` of two rows or so.
fn source(rng: &mut Rng, rows: u64) -> Arc<MemSource> {
    let keys = rows.max(400) / 2;
    let mut source = MemSource::new().with_parts(100);
    for n in 1..=3 {
        let mut int = |below: u64| Datum::Int4(rng.below(below) as i32);
        let rows: Vec<Vec<Datum>> = (0..rows)
            .map(|id| vec![Datum::Int4(id as i32), int(keys), int(10)])
            .collect();
        source.insert(&table(n), &rows).unwrap();
    }
    Arc::new(source)
}

/// The rows of table `n` whose `k` is below `less`.
fn scan(n: u8, less: i32) -> PhysicalPlan {
    let less = Expr::Column(2).binary(BinaryOp::Lt, Expr::lit(Datum::Int4(less)));
    PhysicalPlan::SeqScan {
        table: table(n),
        projection: vec![0, 1, 2],
        filter: Some(less),
    }
}

fn join(left: PhysicalPlan, right: PhysicalPlan) -> PhysicalPlan {
    PhysicalPlan::HashJoin {
        left: Box::new(left),
        right: Box::new(right),
        kind: JoinKind::Inner,
        keys: vec![(Expr::Column(1), Expr::Column(1))],
        residual: None,
    }
}

const fn leaf(scans: u64) -> Piece {
    Piece { scans, leaf: true }
}

const fn joined(scans: u64) -> Piece {
    Piece { scans, leaf: false }
}

/// Runs `root` and stops once it has `rows` rows: how many it gave, and what it told.
fn run(
    root: &PhysicalPlan,
    pieces: &[Piece],
    source: &Arc<MemSource>,
    helpers: Option<Helpers>,
    rows: usize,
) -> (usize, Vec<Option<Gave>>) {
    let told = Arc::new(Told::default());
    let settings = Settings {
        params: [].into(),
        style: Default::default(),
        now: None,
        session: None,
        budget: MemoryBudget::new(1 << 30),
        interrupt: None,
        watch: None,
        learns: Some(Arc::clone(&told) as _),
        helpers,
    };
    let query = Query {
        init: vec![],
        root: root.clone(),
    };
    let ready = Ready::new(query).counting(pieces.into());
    let mut run = Run::new(Arc::new(ready), settings, Arc::clone(source) as _).unwrap();
    let (mut b, mut found) = (Batch::empty(), 0);
    while found < rows && run.next(&mut b).unwrap() {
        found += b.rows();
    }
    if found < rows {
        // It tells once, however often it is asked for more.
        assert!(!run.next(&mut b).unwrap());
    }
    drop(run);
    let mut told = told.0.lock().unwrap().clone();
    assert_eq!(told.len(), usize::from(found < rows));
    (found, told.pop().unwrap_or_default())
}

#[test]
fn a_piece_read_to_its_end_tells_all_its_rows_whoever_reads_them() {
    let (mut whole, mut helped) = (0, 0);
    for seed in 0..20 {
        let mut rng = Rng::new(seed);
        let source = source(&mut rng, 4_000);
        let mut less = || 1 + rng.below(10) as i32;
        let scans = [scan(1, less()), scan(2, less()), scan(3, less())];
        let [a, b, c] = scans.clone();
        let inner = join(a, b);
        let root = match seed % 2 {
            0 => join(inner.clone(), c),
            _ => join(c, inner.clone()),
        };
        let pieces = [leaf(1), leaf(2), leaf(4), joined(3), joined(7), leaf(3)];
        let [a, b, c] = &scans;
        let plans = [a, b, c, &inner, &root, &inner];
        let alone = answer(&root, &source, None, 1 << 30).0.len();
        let crew = Simulated::new(seed);
        for helpers in [None, Some(eager(Arc::clone(&crew) as _))] {
            let (found, gave) = run(&root, &pieces, &source, helpers, usize::MAX);
            assert_eq!(found, alone, "seed {seed}");
            for ((plan, piece), gave) in plans.iter().zip(&pieces).zip(&gave) {
                let gave = gave.unwrap_or_default();
                if !gave.whole {
                    continue;
                }
                whole += 1;
                let own = answer(plan, &source, None, 1 << 30).0.len() as u64;
                assert_eq!(gave.rows, own, "seed {seed}, {piece:?}");
                let is_scan = piece.scans.is_power_of_two();
                assert_eq!(
                    gave.read,
                    is_scan.then_some(4_000),
                    "seed {seed}, {piece:?}"
                );
                assert!(!gave.by_key && !gave.looks_up);
            }
        }
        helped += usize::from(crew.helped.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }
    assert!(whole > 150 && helped > 10, "{whole} whole, {helped} helped");
}

#[test]
fn a_run_that_is_not_ended_tells_nothing() {
    let source = source(&mut Rng::new(1), 4_000);
    let root = join(scan(1, 10), scan(2, 10));
    let (found, gave) = run(&root, &[joined(3)], &source, None, 1);
    assert!(found > 0 && gave.is_empty());
}

#[test]
fn what_a_limit_leaves_is_not_whole() {
    let source = source(&mut Rng::new(1), 4_000);
    let root = PhysicalPlan::Limit {
        input: Box::new(join(scan(1, 10), scan(2, 10))),
        limit: Some(Expr::lit(Datum::Int8(3))),
        offset: None,
    };
    let (found, gave) = run(&root, &[joined(3), leaf(1), leaf(2)], &source, None, 9);
    assert_eq!(found, 3);
    let is_whole = |g: &Option<Gave>| g.is_some_and(|g| g.whole);
    assert!(!is_whole(&gave[0]), "{gave:?}");
    assert!(!gave[1..].iter().all(is_whole), "{gave:?}");
}

#[test]
fn a_side_that_nobody_asked_for_is_not_whole() {
    let source = source(&mut Rng::new(1), 400);
    // Nothing is below 0.
    let root = join(scan(1, 10), scan(2, 0));
    let (found, gave) = run(&root, &[leaf(1), leaf(2), joined(3)], &source, None, 9);
    assert_eq!(found, 0);
    let read = |g: &Option<Gave>| g.and_then(|g| g.read);
    assert_eq!(read(&gave[1]), Some(400));
    assert!(gave[1].is_some_and(|g| g.whole && g.rows == 0));
    assert!(!gave[0].is_some_and(|g| g.whole), "{gave:?}");
}

#[test]
fn a_scan_asked_for_some_keys_tells_so() {
    let source = source(&mut Rng::new(3), 4_000);
    let inner = PhysicalPlan::Keyed {
        input: Box::new(scan(2, 5)),
        pins: 0,
        index: IndexRef {
            id: 0,
            name: "t2_pkey".into(),
            columns: vec![0],
            unique: true,
        },
        one: true,
        only: true,
    };
    let few = PhysicalPlan::SeqScan {
        table: table(1),
        projection: vec![0, 1, 2],
        filter: Some(Expr::Column(0).binary(BinaryOp::Lt, Expr::lit(Datum::Int4(30)))),
    };
    let root = PhysicalPlan::HashJoin {
        left: Box::new(few),
        right: Box::new(inner),
        kind: JoinKind::Inner,
        keys: vec![(Expr::Column(1), Expr::Column(0))],
        residual: None,
    };
    let (_, gave) = run(&root, &[leaf(1), leaf(2)], &source, None, usize::MAX);
    let by_key = gave[1].unwrap();
    assert!(by_key.by_key && by_key.looks_up, "{gave:?}");
    let read = by_key.read.unwrap();
    // 30 rows want at most 30 keys, and the filter keeps some of these.
    assert!(read > 5 && read <= 30 && by_key.rows < read, "{gave:?}");
    let left = gave[0].unwrap();
    assert!(left.whole && left.rows == 30 && !left.by_key, "{gave:?}");
}
