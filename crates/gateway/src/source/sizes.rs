//! How many rows tables have, which orders joins: asked of the storage when a join is planned or run,
//! and kept for a while for all sessions of the database.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use pscale_catalog::Snapshot;
use pscale_sql::feedback::History;
use pscale_sql::{Catalog, Constraint, Division, TableDef, ViewDef};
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

    /// The rows that `table` had when they were asked for last.
    pub(crate) fn last(&self, table: u32) -> Option<f64> {
        self.get(table).map(|s| s.rows)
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
    pub(crate) history: &'a Arc<History>,
    pub(crate) txn: &'a Arc<Txn>,
    pub(crate) stop: &'a Arc<Stop>,
    pub(crate) db: u64,
    /// The group that the transaction began in.
    pub(crate) home: u64,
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

impl Sized<'_> {
    /// What the partitions of the transaction's own group tell about all of them, whose rows a hash has
    /// spread. The others are not asked: a statement may want none of theirs, and one of their groups may
    /// have no leader. Without any at home the first one tells.
    fn weigh_parts(&self, by: &Division) -> Option<Weight> {
        let parts: Vec<_> = { by.parts.iter().zip(by.shares.all()) }
            .filter_map(|(id, share)| {
                Some((self.catalog.by_id(*id)?, 1.0 / f64::from(share.modulus)))
            })
            .collect();
        let at_home = |group| !self.spread || group == self.home;
        let mut asked: Vec<_> = { parts.iter() }.filter(|p| at_home(p.0.group)).collect();
        if asked.is_empty() {
            asked.extend(parts.first());
        }
        let (mut found, mut share) = (Weight { keys: 0, own: 0 }, 0.0);
        for (part, its) in asked {
            let one = self.weigh((part.def.id, part.def.heap))?;
            found.keys += one.keys;
            found.own += one.own;
            share += its;
        }
        // Without partitions it is 0 by 0, which makes 0 rows.
        let times = parts.iter().map(|p| p.1).sum::<f64>() / share;
        Some(Weight {
            keys: (found.keys as f64 * times) as usize,
            own: (found.own as f64 * times) as usize,
        })
    }

    fn whole(&self) -> pscale_syscat::Whole<'_> {
        pscale_syscat::Whole(self.catalog)
    }
}

impl Catalog for Sized<'_> {
    fn version(&self) -> u64 {
        self.catalog.version()
    }

    fn table(&self, schema: &str, name: &str) -> Option<Arc<TableDef>> {
        self.whole().table(schema, name)
    }

    fn view(&self, schema: &str, name: &str) -> Option<Arc<ViewDef>> {
        self.whole().view(schema, name)
    }

    fn table_by_id(&self, id: u32) -> Option<Arc<TableDef>> {
        self.catalog.table_by_id(id)
    }

    fn view_by_id(&self, id: u32) -> Option<Arc<ViewDef>> {
        self.catalog.view_by_id(id)
    }

    fn relation_id(&self, schema: &str, name: &str) -> Option<u32> {
        self.whole().relation_id(schema, name)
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

    fn schema_version(&self) -> u64 {
        self.catalog.schema_version()
    }

    fn schema_exists(&self, schema: &str) -> bool {
        self.catalog.schema_exists(schema)
    }

    fn history(&self) -> Option<Arc<History>> {
        Some(Arc::clone(self.history))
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
        let weight = match &table.divided {
            None => {
                // Plans do not say where the rows are.
                let own = self.catalog.by_id(table.id);
                self.weigh((table.id, own.map_or(table.heap, |t| t.def.heap)))
            }
            Some(d) => self.weigh_parts(d),
        };
        let Some(Weight { keys, own }) = weight else {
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
