//! Queries over tables of many shapes: wide rows, columns mostly null, skewed and unique keys,
//! short, long and non-ASCII strings, wide numerics, small and large documents. The statements
//! are in `shapes.sql`; each is planned once, as the plan cache does for a session, and run over an
//! in-memory table, so a number is the executor's. `scripts/shapes-vs-pg.sh` times the same
//! statements over the same rows on Postgres 17: with `PSCALE_SHAPES_DUMP=<directory>` this writes
//! the tables there for it instead of measuring, and with `PSCALE_SHAPES_BEST=<name>,<name>` it prints the shortest of
//! several runs of each, which a busy machine disturbs least, as `<name> <milliseconds>`.

#[path = "shapes/tables.rs"]
mod tables;

use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::Criterion;
use pscale_exec::batch::Batch;
use pscale_exec::error::Result;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{KeyEnd, RowCursor, Run, Settings as RunSettings, TableSource};
use pscale_exec::plan::{IndexRef, TableRef};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field};
use pscale_sql::cache::{CacheKey, PlanCache};
use pscale_sql::plan::{PlanSettings, program::Program};
use pscale_sql::types::SqlType;
use pscale_sql::{Catalog, ColumnDef, MemCatalog, Settings, TableDef};

#[global_allocator]
static JEMALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// `name|statement`, a line each.
const STATEMENTS: &str = include_str!("shapes/shapes.sql");

fn define(id: u32, t: &tables::Table) -> (TableDef, TableRef) {
    let def = TableDef {
        id,
        schema: "public".into(),
        name: t.name.into(),
        columns: t
            .columns
            .iter()
            .enumerate()
            .map(|(i, &(name, ty))| ColumnDef {
                name: name.into(),
                ty: SqlType::new(ty.oid()),
                not_null: i == 0,
                default: None,
                stats: None,
            })
            .collect(),
        primary_key: Some(vec![0]),
        indexes: Vec::new(),
        rows: Some(t.rows.len() as f64),
    };
    let fields = t.columns.iter().enumerate();
    let read = TableRef {
        id: id.into(),
        name: t.name.into(),
        columns: fields
            .map(|(i, &(n, ty))| Field::new(n, ty, i > 0))
            .collect(),
        primary_key: vec![0],
    };
    (def, read)
}

/// Rows handed out as the store does: a chunk at a time, copied out of where they lie into a
/// buffer that stays in the processor's cache. Without it each row of long strings would wait
/// for memory in the executor, which in a server the store does ahead of it.
struct Chunks {
    rows: Box<dyn RowCursor + Send>,
    data: Vec<u8>,
    ends: Vec<usize>,
    next: usize,
    done: bool,
}

/// The bytes of a chunk, as the store's.
const CHUNK: usize = 64 << 10;

impl RowCursor for Chunks {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        if self.next == self.ends.len() {
            self.data.clear();
            self.ends.clear();
            self.next = 0;
            while !self.done && self.data.len() < CHUNK {
                match self.rows.next_row()? {
                    Some(row) => self.data.extend_from_slice(row),
                    None => {
                        self.done = true;
                        break;
                    }
                }
                self.ends.push(self.data.len());
            }
        }
        let Some(&end) = self.ends.get(self.next) else {
            return Ok(None);
        };
        let start = self.next.checked_sub(1).map_or(0, |i| self.ends[i]);
        self.next += 1;
        Ok(Some(&self.data[start..end]))
    }
}

struct Chunked(MemSource);

impl TableSource for Chunked {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        Ok(Box::new(Chunks {
            rows: self.0.scan(table)?,
            data: Vec::with_capacity(2 * CHUNK),
            ends: Vec::new(),
            next: 0,
            done: false,
        }))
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
        self.0.range(table, index, lo, hi)
    }
}

/// The shortest of at least five runs and at least half a second of them, in milliseconds.
fn shortest(mut run: impl FnMut() -> usize) -> f64 {
    let begun = Instant::now();
    let mut best = Duration::MAX;
    let mut runs = 0;
    while runs < 5 || begun.elapsed() < Duration::from_millis(500) {
        let start = Instant::now();
        run();
        best = best.min(start.elapsed());
        runs += 1;
    }
    best.as_secs_f64() * 1e3
}

#[expect(clippy::print_stdout, reason = "a bench tells what it measured")]
fn main() {
    if let Some(dir) = std::env::var_os("PSCALE_SHAPES_DUMP") {
        tables::dump(dir.as_ref());
        return;
    }
    let mut catalog = MemCatalog::new();
    let mut source = MemSource::new();
    for (id, t) in (100..).zip(tables::all()) {
        let (def, read) = define(id, &t);
        source.insert(&read, &t.rows).expect("the rows fit");
        catalog.put(def);
    }
    let source = Arc::new(Chunked(source));
    let settings = RunSettings {
        helpers: None,
        params: Arc::new([]),
        style: Style::DEFAULT,
        now: Some(0),
        session: None,
        budget: MemoryBudget::new(4 << 30),
        interrupt: None,
    };
    let env = Env {
        now: settings.now,
        ..Env::default()
    };
    let key = CacheKey {
        database: 1,
        catalog_version: catalog.version(),
        search_path: vec!["public".into()],
        role: 10,
        row_security: true,
        standard_conforming_strings: true,
        plan: PlanSettings::default(),
    };
    let mut c = Criterion::default()
        .sample_size(10)
        .warm_up_time(Duration::from_millis(50))
        .measurement_time(Duration::from_millis(300))
        .configure_from_args();
    let best = std::env::var("PSCALE_SHAPES_BEST").ok();
    let mut g = c.benchmark_group("shapes");
    for line in STATEMENTS.lines().filter(|l| !l.starts_with("--")) {
        let (name, sql) = line.split_once('|').expect("name|statement");
        let ready = std::cell::OnceCell::new();
        let prepare = || {
            ready.get_or_init(|| {
                let bind = Settings::default();
                let hit = PlanCache::new(1 << 20).plan(&catalog, &bind, &key, sql, &env);
                let hit = hit.unwrap_or_else(|e| panic!("{name}: {e:?}"));
                let Program::Read(ready) = &hit.plan.generic.program else {
                    panic!("{name} writes");
                };
                let mut settings = settings.clone();
                settings.params = hit.params.into();
                (Arc::clone(ready), settings)
            })
        };
        let run = |out: &mut Batch| {
            let (ready, settings) = prepare();
            let mut run = Run::new(Arc::clone(ready), settings.clone(), source.clone())
                .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let mut rows = 0;
            while run.next(out).unwrap_or_else(|e| panic!("{name}: {e:?}")) {
                rows += out.rows();
            }
            black_box(rows)
        };
        let mut out = Batch::empty();
        if let Some(names) = &best {
            if names.split(',').any(|n| n == name) {
                run(&mut out);
                println!("{name} {:.3}", shortest(|| run(&mut out)));
            }
            continue;
        }
        g.bench_function(name, |b| b.iter(|| run(&mut out)));
    }
    g.finish();
}
