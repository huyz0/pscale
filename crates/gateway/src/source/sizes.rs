//! How many rows tables have, which orders joins: asked of the storage when a join is planned or run,
//! and kept for a while for all sessions of the database.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use pscale_catalog::Snapshot;
use pscale_sql::{Catalog, Constraint, TableDef, ViewDef};
use pscale_store::{Txn, Weight};

use super::{InGroup, key, slice};
use crate::stop::Stop;

/// How long a size holds at first. Each time that it turns out about the same it holds twice as long,
/// up to [`LONGEST`]: joins that run all the time ask for a table's size once a minute.
const SHORTEST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(64);

/// Smaller tables are taken to be so large: their joins are planned once, whatever they have.
const SMALL: f64 = 1_000.0;

/// So many tables' sizes are kept, some 200 KiB.
const TABLES: usize = 4_096;

#[derive(Clone, Copy)]
struct Size {
    rows: f64,
    at: Instant,
    holds: Duration,
}

/// The sizes of a database's tables that its joins asked for.
#[derive(Default)]
pub(crate) struct Sizes(Mutex<BTreeMap<u32, Size>>);

impl Sizes {
    fn get(&self, table: u32) -> Option<Size> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(&table).copied()
    }

    /// Notes that `table` has `rows` at `at`.
    fn note(&self, table: u32, rows: f64, at: Instant) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let holds = match all.get(&table) {
            Some(s) if rows < 2.0 * s.rows && s.rows < 2.0 * rows => (2 * s.holds).min(LONGEST),
            _ => SHORTEST,
        };
        if all.len() >= TABLES && !all.contains_key(&table) {
            all.clear();
        }
        all.insert(table, Size { rows, at, holds });
    }
}

/// A catalog that knows how large its tables are, as a transaction's statement asks for it.
pub(crate) struct Sized<'a> {
    pub(crate) catalog: &'a Snapshot,
    pub(crate) sizes: &'a Sizes,
    pub(crate) txn: &'a Arc<Txn>,
    pub(crate) stop: &'a Arc<Stop>,
    pub(crate) db: u64,
    /// Whether its tables may be in several groups.
    pub(crate) spread: bool,
}

impl Sized<'_> {
    /// Asks the storage; `None` where it does not tell.
    fn weigh(&self, (table, heap): (u32, u32)) -> Option<Weight> {
        let rows = InGroup {
            txn: Arc::clone(self.txn),
            stop: Arc::clone(self.stop),
            group: match self.spread {
                true => Some(self.catalog.by_id(table)?.group),
                false => None,
            },
        };
        let mut prefix = Vec::with_capacity(key::PREFIX);
        key::begin(&mut prefix, self.db, table, heap);
        let (lo, hi) = key::all(&prefix);
        // Who is told to stop meets that again.
        rows.weigh(slice(&lo), slice(&hi)).ok()?
    }
}

impl Catalog for Sized<'_> {
    fn version(&self) -> u64 {
        self.catalog.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        let system = match schema {
            "pg_catalog" | "information_schema" => pscale_syscat::table(schema, name),
            _ => None,
        };
        system.or_else(|| self.catalog.table(schema, name))
    }

    fn view(&self, schema: &str, name: &str) -> Option<Arc<ViewDef>> {
        match schema {
            "pg_catalog" | "information_schema" => pscale_syscat::view(schema, name),
            _ => self.catalog.view(schema, name),
        }
    }

    // Those of the system are not asked for by their numbers.
    fn table_by_id(&self, id: u32) -> Option<Arc<TableDef>> {
        self.catalog.table_by_id(id)
    }

    fn view_by_id(&self, id: u32) -> Option<Arc<ViewDef>> {
        self.catalog.view_by_id(id)
    }

    fn relation_id(&self, schema: &str, name: &str) -> Option<u32> {
        let system = || {
            let table = pscale_syscat::table(schema, name).map(|t| t.id);
            table.or_else(|| Some(pscale_syscat::view(schema, name)?.id))
        };
        match schema {
            "pg_catalog" | "information_schema" => system(),
            _ => self.catalog.relation_id(schema, name),
        }
    }

    fn sequence_schema(&self, id: u32) -> Option<String> {
        self.catalog.sequence_schema(id)
    }

    fn sequence(&self, schema: &str, name: &str) -> Option<u32> {
        self.catalog.sequence(schema, name)
    }

    fn constraint(&self, table: &TableDef, name: &str) -> Option<Constraint> {
        self.catalog.constraint(table, name)
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.catalog.schema_exists(schema)
    }

    fn rows(&self, table: &TableDef) -> Option<f64> {
        if pscale_syscat::is_system(table.id.into()) {
            return pscale_syscat::rows(table.id, self.catalog);
        }
        let (known, now) = (self.sizes.get(table.id), Instant::now());
        if let Some(s) = known
            && now.saturating_duration_since(s.at) < s.holds
        {
            return Some(s.rows);
        }
        let Some(Weight { keys, own }) = self.weigh((table.id, table.heap)) else {
            return known.map(|s| s.rows);
        };
        let of = |rows: usize| (rows as f64).max(SMALL);
        // What only this transaction sees is not for the others, if it is much.
        if own as f64 <= of(keys) / 8.0 {
            self.sizes.note(table.id, of(keys), now);
        }
        Some(of(keys + own))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_that_stays_holds_longer() {
        let (sizes, at) = (Sizes::default(), Instant::now());
        let holds = |rows| {
            sizes.note(1, rows, at);
            sizes.get(1).unwrap().holds.as_secs()
        };
        assert_eq!([holds(1e3), holds(1.9e3), holds(1e3)], [1, 2, 4]);
        assert_eq!([holds(2e3), holds(1e3), holds(1e3)], [1, 1, 2]);
        (0..9).for_each(|_| _ = holds(1e3));
        assert_eq!(holds(1e3), 64);
        for t in 2..=TABLES as u32 {
            sizes.note(t, 1e3, at);
        }
        assert!(sizes.get(1).is_some());
        sizes.note(0, 1e3, at);
        assert!(sizes.get(1).is_none() && sizes.get(0).is_some());
    }
}
