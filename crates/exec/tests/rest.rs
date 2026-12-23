//! A query told to rest, as a suspended portal's is, lets go of its cursors and goes on after.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use common::cases::{case, compare};
use common::crew::{Simulated, answer, eager, stepped_answer};
use pscale_exec::error::Result;
use pscale_exec::ops::{KeyEnd, RowCursor, TableSource};
use pscale_exec::plan::{IndexRef, Query, TableRef};
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::Datum;

/// The rows of another source, whose cursors count while they do not rest.
struct Restless(Arc<MemSource>, Arc<AtomicUsize>);

struct Awake {
    rows: Box<dyn RowCursor + Send>,
    all: Arc<AtomicUsize>,
    awake: bool,
}

impl Awake {
    fn over(rows: Box<dyn RowCursor + Send>, all: &Arc<AtomicUsize>) -> Box<dyn RowCursor + Send> {
        let all = Arc::clone(all);
        Box::new(Awake {
            rows,
            all,
            awake: false,
        })
    }
}

impl RowCursor for Awake {
    fn next_row(&mut self) -> Result<Option<&[u8]>> {
        if !std::mem::replace(&mut self.awake, true) {
            self.all.fetch_add(1, SeqCst);
        }
        self.rows.next_row()
    }

    fn rest(&mut self) {
        if std::mem::take(&mut self.awake) {
            self.all.fetch_sub(1, SeqCst);
        }
    }

    fn split(&mut self) -> Result<Vec<Box<dyn RowCursor + Send>>> {
        let parts = self.rows.split()?.into_iter();
        Ok(parts.map(|c| Awake::over(c, &self.all)).collect())
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.rest();
    }
}

impl TableSource for Restless {
    fn scan(&self, table: &TableRef) -> Result<Box<dyn RowCursor + Send>> {
        Ok(Awake::over(self.0.scan(table)?, &self.1))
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
        Ok(Awake::over(self.0.range(table, index, lo, hi)?, &self.1))
    }
}

/// A query told to rest after each batch has every cursor rest, those of helpers too, and answers
/// the same.
#[test]
fn a_query_at_rest_has_no_cursor_awake() {
    let (mut woke, mut helped) = (0, 0);
    for seed in 2_000..2_012 {
        let (src, plans) = case(seed);
        for (i, plan) in plans.iter().enumerate() {
            let alone = answer(plan, &src, None, 1 << 30);
            for help in [false, true] {
                let awake = Arc::<AtomicUsize>::default();
                let restless = Arc::new(Restless(Arc::clone(&src), Arc::clone(&awake)));
                let crew = Simulated::new(seed * 4 + i as u64);
                let helpers = help.then(|| eager(Arc::clone(&crew) as _));
                let query = Query {
                    init: vec![],
                    root: plan.clone(),
                };
                let got = stepped_answer(query, &restless, helpers, 1 << 30, |run| {
                    woke += awake.load(SeqCst);
                    run.rest();
                    assert_eq!(awake.load(SeqCst), 0, "seed {seed}: {plan:?}");
                });
                compare(&format!("seed {seed} plan {i}"), plan, &alone, &got);
                helped += crew.helped.load(SeqCst);
            }
        }
    }
    assert!(woke > 30 && helped > 100, "{woke} awake, {helped} turns");
}
