//! Tables with planted skew that refer to each other, joins of them, and sessions that run these and tell the work
//! that the nodes of a plan did.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use pscale_exec::batch::Batch;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Run, Settings as RunSettings, Watch};
use pscale_exec::plan::{InitValue, JoinKind, PhysicalPlan as P};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;
use pscale_sql::cache::{CacheKey, Common, PlanCache};
use pscale_sql::feedback::History;
use pscale_sql::plan::{PlanSettings, Program, table_ref};
use pscale_sql::{Catalog, Constraint, MemCatalog, Settings, TableDef};

/// SplitMix64.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A database whose tables have the rows that they say.
pub struct Database {
    pub of: MemCatalog,
    pub rows: BTreeMap<u32, f64>,
    pub history: Arc<History>,
    pub source: Arc<MemSource>,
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
pub struct Case {
    pub db: Database,
    pub tables: usize,
    pub star: bool,
}

pub const COLUMNS: usize = 8;

impl Case {
    pub fn new(seed: u64, tables: usize) -> Case {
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
    pub fn of(mut random: Random, sizes: Vec<usize>, star: bool) -> Case {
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

    pub fn sql(&self, constants: &[i32]) -> String {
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
    pub fn orders(&self) -> Vec<Vec<usize>> {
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
pub fn work(p: &P, watch: &Watch, sizes: &BTreeMap<u32, f64>) -> f64 {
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

pub struct Session<'a> {
    pub case: &'a Case,
    pub lent: bool, // Its last run was by a common plan.
    pub cache: Mutex<PlanCache>,
    pub common: Option<Arc<Common>>,
    pub key: CacheKey,
}

impl Session<'_> {
    pub fn new(case: &Case, plan: PlanSettings) -> Session<'_> {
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
    pub fn run(&mut self, sql: &str) -> (i64, f64) {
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
