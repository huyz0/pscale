//! Joins ordered by what queries counted (OQ-120), on tables with planted skew: from the third run with the
//! same constants a statement does about the work that it would in the best order (NFR-O12). Work is
//! counted here by what the nodes of the plan did, not by what the planner believes.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::sync::{Arc, Mutex};

use pscale_exec::batch::Batch;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Run, Settings as RunSettings, Watch};
use pscale_exec::plan::{InitValue, JoinKind, PhysicalPlan as P};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;
use pscale_sql::cache::{CacheKey, Common, CommonRoom, PlanCache};
use pscale_sql::feedback::History;
use pscale_sql::plan::{PlanSettings, Program, table_ref};
use pscale_sql::{Catalog, Constraint, MemCatalog, Settings, TableDef};

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A database whose tables have the rows that they say.
struct Database {
    of: MemCatalog,
    rows: BTreeMap<u32, f64>,
    history: Arc<History>,
    source: Arc<MemSource>,
}

impl Catalog for Database {
    fn version(&self) -> u64 {
        self.of.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.of.table(schema, name)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        self.of.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.of.schema_exists(schema)
    }

    fn rows(&self, table: &TableDef) -> Option<f64> {
        self.rows.get(&table.id).copied()
    }

    fn history(&self) -> Option<Arc<History>> {
        Some(Arc::clone(&self.history))
    }
}

/// `t0` refers to every other table, or each table to the one before it. A row's `k` is 0 for one row
/// alone, 1 for one in a hundred, and 2 for the others.
struct Case {
    db: Database,
    tables: usize,
    star: bool,
}

const COLUMNS: usize = 8;

impl Case {
    fn new(seed: u64, tables: usize) -> Case {
        let mut random = Random(seed);
        let star = random.below(2) == 0;
        let sizes: Vec<usize> = { 0..tables }
            .map(|t| match (star, t) {
                (true, 0) => 4_000,
                _ => [100, 400, 1_500][random.below(3)],
            })
            .collect();
        Case::of(random, sizes, star)
    }

    /// With so many rows in each table.
    fn of(mut random: Random, sizes: Vec<usize>, star: bool) -> Case {
        let tables = sizes.len();
        let mut of = MemCatalog::new();
        let mut source = MemSource::new();
        let mut rows = BTreeMap::new();
        for t in 0..tables {
            let refs: Vec<String> = (0..COLUMNS - 2).map(|i| format!(", r{i} int4")).collect();
            let refs = refs.concat();
            let sql = format!("create table t{t} (id int4 primary key, k int4{refs})");
            of.apply_ddl(&sql).unwrap();
            for r in 0..COLUMNS - 2 {
                let sql = format!("create index t{t}_r{r} on t{t} (r{r})");
                of.apply_ddl(&sql).unwrap();
            }
        }
        for (t, n) in sizes.iter().enumerate() {
            let table = of.table("public", &format!("t{t}")).unwrap();
            let alone = random.below(*n);
            let made: Vec<Vec<Datum>> = (0..*n)
                .map(|i| {
                    let k = match i {
                        i if i == alone => 0,
                        i if i % 100 == 7 => 1,
                        _ => 2,
                    };
                    let mut row = vec![Datum::Int4(i as i32), Datum::Int4(k)];
                    for r in 0..COLUMNS - 2 {
                        let of = sizes.get(if star { r + 1 } else { t.wrapping_sub(1) });
                        let to = of.map_or(0, |n| random.below(*n));
                        row.push(Datum::Int4(to as i32));
                    }
                    row
                })
                .collect();
            source.insert(&table_ref(&table).unwrap(), &made).unwrap();
            rows.insert(table.id, *n as f64);
        }
        Case {
            db: Database {
                of,
                rows,
                history: Arc::default(),
                source: Arc::new(source),
            },
            tables,
            star,
        }
    }

    fn sql(&self, constants: &[i32]) -> String {
        let from: Vec<String> = (0..self.tables).map(|t| format!("t{t}")).collect();
        let joined = (1..self.tables).map(|t| match self.star {
            true => format!("t0.r{} = t{t}.id", t - 1),
            false => format!("t{t}.r0 = t{}.id", t - 1),
        });
        let filters = constants.iter().enumerate();
        let filters = filters.map(|(t, k)| format!("t{t}.k = {k}"));
        let all: Vec<String> = joined.chain(filters).collect();
        format!(
            "select count(*) from {} where {}",
            from.join(", "),
            all.join(" and ")
        )
    }

    /// The orders in which each table is joined to one that is there.
    fn orders(&self) -> Vec<Vec<usize>> {
        let mut all: Vec<Vec<usize>> = (0..self.tables).map(|t| vec![t]).collect();
        for _ in 1..self.tables {
            let more = |o: Vec<usize>| {
                let next: Vec<usize> = (0..self.tables)
                    .filter(|t| !o.contains(t))
                    .filter(|t| match self.star {
                        true => *t == 0 || o.contains(&0),
                        false => o.iter().any(|u| u.abs_diff(*t) == 1),
                    })
                    .collect();
                next.into_iter().map(move |t| [&o[..], &[t]].concat())
            };
            all = all.into_iter().flat_map(more).collect();
        }
        all
    }
}

/// The work of `p`'s nodes, in OQ-76's costs.
fn work(p: &P, watch: &Watch, sizes: &BTreeMap<u32, f64>) -> f64 {
    let seen = watch.seen(p);
    let read = (seen.rows + seen.dropped) as f64;
    let own = match p {
        P::Keyed { input, .. } => {
            let P::SeqScan { table, .. } = &**input else {
                panic!("a scan by key of {input:?}")
            };
            // The server reads all of a table rather than look much of it up; the source here does not.
            let whole = 0.06 * sizes[&(table.id as u32)];
            return match seen.by_key {
                true => (0.75 * read).min(whole),
                false => 0.06 * read,
            };
        }
        P::SeqScan { .. } => 0.06 * read,
        P::IndexScan { .. } | P::IndexProbe { .. } | P::PkGet { .. } => 0.75 * read,
        P::HashJoin { kind, .. } | P::NestedLoopJoin { kind, .. } => {
            assert_eq!(*kind, JoinKind::Inner);
            let given = p.children().into_iter().map(|c| watch.seen(c).rows);
            0.02 * (seen.rows + given.sum::<u64>()) as f64
        }
        _ => 0.0,
    };
    own + p
        .children()
        .into_iter()
        .map(|c| work(c, watch, sizes))
        .sum::<f64>()
}

struct Session<'a> {
    case: &'a Case,
    lent: bool, // Its last run was by a common plan.
    cache: Mutex<PlanCache>,
    common: Option<Arc<Common>>,
    key: CacheKey,
}

impl Session<'_> {
    fn new(case: &Case, plan: PlanSettings) -> Session<'_> {
        Session {
            case,
            lent: false,
            cache: Mutex::new(PlanCache::new(1 << 24)),
            common: None,
            key: CacheKey {
                database: 1,
                catalog_version: case.db.version(),
                search_path: Settings::default().search_path,
                role: 1,
                row_security: true,
                standard_conforming_strings: true,
                plan,
            },
        }
    }

    /// Runs `sql`: its one number, and the work that it took.
    fn run(&mut self, sql: &str) -> (i64, f64) {
        let db = &self.case.db;
        let env = Env::default();
        let (plans, settings) = ((&self.cache, self.common.as_deref()), Settings::default());
        let hit = PlanCache::plan_shared(plans, db, &settings, &self.key, sql, &env).unwrap();
        self.lent = hit.is_common();
        let Program::Read(query) = &hit.plan.generic.program else {
            panic!("a SELECT")
        };
        let params: Arc<[Datum]> = hit.params.clone().into();
        let watch = Arc::new(Watch::new(|| 0));
        let sizes = db.rows.clone();
        let learn = hit.learner();
        let settings = RunSettings {
            params: Arc::clone(&params),
            style: Style::default(),
            now: None,
            session: None,
            budget: MemoryBudget::new(1 << 30),
            interrupt: None,
            helpers: None,
            watch: Some(Arc::clone(&watch)),
            learns: learn.map(|l| l.run(&params, Arc::new(move |t| sizes.get(&t).copied()))),
        };
        let source = Arc::clone(&db.source);
        let mut run = Run::new(Arc::clone(query), settings, source).unwrap();
        let (mut b, mut found) = (Batch::empty(), None);
        while run.next(&mut b).unwrap() {
            found = Some(b.columns[0].datum(0));
        }
        let Some(Datum::Int8(found)) = found else {
            panic!("{found:?}")
        };
        let init = query.init.iter().flat_map(InitValue::plans);
        let all = init.chain([&query.root]).map(|p| work(p, &watch, &db.rows));
        (found, all.sum())
    }
}

/// What one case showed.
#[derive(Debug, Default)]
struct Shown {
    /// Over all runs from the third with the same constants: the work, and that of the best order.
    settled: Vec<(f64, f64)>,
    /// The sets of constants for which more than 8 runs did over a tenth more than by guesses.
    dearer: usize,
}

/// What reading a small table takes is no matter.
const LITTLE: f64 = 60.0;

/// Runs a statement with `sets` sets of constants that take turns.
fn show(seed: u64, tables: usize, sets: usize) -> Shown {
    let case = Case::new(seed, tables);
    let mut random = Random(seed ^ 77);
    let turns: Vec<String> = (0..sets)
        .map(|_| {
            let k: Vec<i32> = (0..tables).map(|_| random.below(3) as i32).collect();
            case.sql(&k)
        })
        .collect();
    let by_guess = PlanSettings {
        feedback: false,
        ..PlanSettings::default()
    };
    let mut guessed = Session::new(&case, by_guess.clone());
    let guesses: Vec<(i64, f64)> = turns.iter().map(|sql| guessed.run(sql)).collect();
    let mut best = vec![f64::INFINITY; turns.len()];
    for order in case.orders() {
        let forced = PlanSettings {
            join_order: Some(order),
            ..by_guess.clone()
        };
        let mut forced = Session::new(&case, forced);
        for ((sql, best), (rows, _)) in turns.iter().zip(&mut best).zip(&guesses) {
            let (found, work) = forced.run(sql);
            assert_eq!(found, *rows, "{sql}");
            *best = best.min(work);
        }
    }
    let mut session = Session::new(&case, PlanSettings::default());
    let mut settled = Vec::new();
    let mut dearer = vec![0; sets];
    for round in 0..12 {
        for (i, sql) in turns.iter().enumerate() {
            let (rows, guess) = guesses[i];
            let (found, work) = session.run(sql);
            assert_eq!(found, rows, "{sql}");
            if round >= 2 {
                settled.push((work, best[i]));
            }
            dearer[i] += usize::from(work > 1.1 * guess + LITTLE);
            if std::env::var_os("PSCALE_SHOW").is_some() {
                let best = best[i];
                _ = writeln!(
                    std::io::stdout(),
                    "{seed} {round} {work:9.0} best {best:9.0} guess {guess:9.0} {sql}"
                );
            }
        }
    }
    Shown {
        settled,
        dearer: dearer.into_iter().filter(|n| *n > 8).count(),
    }
}

/// The cases of joins of `tables` tables, 10 unless `PSCALE_SEEDS` says how many.
fn cases(tables: usize, sets: usize) -> Vec<(u64, Shown)> {
    let seeds = std::env::var("PSCALE_SEEDS").ok();
    let seeds = seeds.and_then(|n| n.parse().ok()).unwrap_or(10);
    let seeds = (0..seeds).map(|s| s + 1_000 * tables as u64);
    seeds.map(|s| (s, show(s, tables, sets))).collect()
}

/// With one set of constants every run from the third does at most 1.2 times the work of the best order.
fn alone(tables: usize) {
    let mut bad = Vec::new();
    for (seed, shown) in cases(tables, 1) {
        let off = |(work, best): &&(f64, f64)| *work > 1.2 * best + LITTLE;
        let off = shown.settled.iter().filter(off).count();
        if off > 0 || shown.dearer > 0 {
            bad.push((seed, off, shown.dearer));
        }
    }
    assert!(bad.is_empty(), "seed, runs off, whether dearer: {bad:?}");
}

/// Four sets of constants that take turns do so together. One of them may do more: what its filters keep
/// is not known of tables that its plan never came to read.
fn in_turns(tables: usize) {
    let (mut work, mut best, mut dearer) = (0.0, 0.0, 0);
    let cases = cases(tables, 4);
    for (_, shown) in &cases {
        work += shown.settled.iter().map(|s| s.0).sum::<f64>();
        best += shown.settled.iter().map(|s| s.1).sum::<f64>();
        dearer += shown.dearer;
    }
    let all = 4 * cases.len();
    assert!(
        dearer * 40 <= all,
        "{dearer} of {all} are dearer than by guesses"
    );
    assert!(work <= 1.3 * best, "{} times the best", work / best);
}

#[test]
fn three_tables_are_joined_in_about_the_best_order_from_the_third_run() {
    alone(3);
}

#[test]
fn four_tables_are_joined_in_about_the_best_order_from_the_third_run() {
    alone(4);
}

#[test]
fn five_tables_are_joined_in_about_the_best_order_from_the_third_run() {
    alone(5);
}

#[test]
fn three_tables_are_joined_well_for_constants_that_take_turns() {
    in_turns(3);
}

#[test]
fn four_tables_are_joined_well_for_constants_that_take_turns() {
    in_turns(4);
}

#[test]
fn five_tables_are_joined_well_for_constants_that_take_turns() {
    in_turns(5);
}

/// AC-807: databases with one schema and tables of about the same sizes, but other rows, share plans. Their statements
/// take turns, with constants that keep one row, few or most, which most databases soon find off and have plans of
/// their own for. They do no more work than with sharing off, and after a database's first run at most one in a
/// hundred by a shared plan does over a tenth more. The largest table has up to twice `PSCALE_ROWS` rows.
fn shared(tables: usize) {
    let seeds = std::env::var("PSCALE_SEEDS").map_or(20, |n| n.parse().unwrap());
    let (mut runs, mut dearer, mut cheaper, mut works) = (0, 0, 0, [0.0; 2]);
    let most = std::env::var("PSCALE_ROWS").map_or(1_500_usize, |n| n.parse().unwrap());
    let (mut lent, mut lent_dearer) = (0, 0);
    for seed in 0..seeds {
        let room = CommonRoom::new(16 << 20);
        let common = room.set();
        // About as many rows in each: from 10 to the most, few as often as many, and half to twice that.
        let share = |random: &mut Random| random.below(1_000) as f64 / 1_000.0;
        let mut random = Random(seed + 7_000);
        let usual: Vec<f64> = (0..tables)
            .map(|_| 10.0 * (most as f64 / 10.0).powf(share(&mut random)))
            .collect();
        // Twice each, as what one counted is not for the other to know.
        let case = |d: u64| {
            let mut random = Random(seed * 100 + d);
            let size = |n: &f64| (n * 2_f64.powf(2.0 * share(&mut random) - 1.0)) as usize;
            let sizes = usual.iter().map(size).collect();
            Case::of(random, sizes, seed % 2 == 0)
        };
        let cases: Vec<[Case; 2]> = (0..6).map(|d| [case(d), case(d)]).collect();
        let session = |d: usize, common: Option<&Arc<Common>>| {
            let mut s = Session::new(
                &cases[d][usize::from(common.is_none())],
                PlanSettings::default(),
            );
            s.key.database = d as u64 + 1;
            s.common = common.cloned();
            s
        };
        let mut all: Vec<[Session<'_>; 2]> = (0..cases.len())
            .map(|d| [session(d, Some(&common)), session(d, None)])
            .collect();
        let mut random = Random(seed ^ 99);
        let mut new: BTreeSet<usize> = (0..all.len()).collect();
        for _ in 0..200 {
            let d = random.below(all.len());
            // Most ask for what is common, as most tenants do.
            let k: Vec<i32> = (0..tables)
                .map(|_| [2, 2, 2, 1, 0][random.below(5)])
                .collect();
            let sql = cases[d][0].sql(&k);
            let [(rows, with), (same, without)] = all[d].each_mut().map(|s| s.run(&sql));
            assert_eq!(rows, same, "{sql}");
            runs += 1;
            let over = with > 1.1 * without + LITTLE;
            dearer += usize::from(over);
            let counts = !new.remove(&d) && all[d][0].lent; // Of first runs both plans are guesses.

            lent += usize::from(counts);
            lent_dearer += usize::from(counts && over);
            cheaper += usize::from(without > 1.1 * with + LITTLE);
            works[0] += with;
            works[1] += without;
        }
    }
    let said = format!(
        "{dearer} of {runs} dearer, {cheaper} cheaper; {lent_dearer} of {lent} by common plans later; work {works:?}"
    );
    _ = writeln!(std::io::stdout(), "{said}");
    assert!(lent * 20 >= runs && lent_dearer * 100 <= lent, "{said}");
    assert!(works[0] <= 1.02 * works[1], "{said}");
}

#[test]
fn three_tables_are_joined_as_well_by_shared_plans() {
    shared(3);
}

#[test]
fn four_tables_are_joined_as_well_by_shared_plans() {
    shared(4);
}

#[test]
fn five_tables_are_joined_as_well_by_shared_plans() {
    shared(5);
}
