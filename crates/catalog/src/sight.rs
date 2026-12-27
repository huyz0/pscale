//! The catalog that each statement of a transaction plans with.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use pscale_exec::types::Datum;
use pscale_sql::Catalog;
use pscale_store::{Sight, Txn};

use crate::Error;
use crate::database::{Database, private_version};
use crate::dated::Dated;
use crate::snapshot::{Later, Snapshot};
use crate::stored::{At, COLUMNS, HEAPS, INDEXES, SEARCHES, TABLES, id_datum};

/// The search indexes of `s` that `txn` itself has written anew: each is under another number than that which was
/// committed, whose version says nothing of a row written over.
async fn own_moved(db: &Database, txn: &Txn, s: &Snapshot) -> Result<BTreeSet<(u32, u32)>, Error> {
    let of = |s: &Snapshot| -> BTreeMap<(u32, u32), u32> {
        let all = s
            .tables()
            .flat_map(|t| t.searches.iter().map(|i| (t.def.id, i)));
        let all = all.filter(|(_, i)| i.moved != 0);
        all.map(|(t, i)| ((t, i.id), i.moved)).collect()
    };
    let mut own = of(s);
    if !own.is_empty() {
        let known = of(&*db.newest(txn).await?);
        own.retain(|i, moved| known.get(i) != Some(moved));
    }
    Ok(own.into_keys().collect())
}

/// The search indexes of `s` that are as nobody has committed them.
async fn own_searches(db: &Database, txn: &Txn, s: &Snapshot) -> Result<Later, Error> {
    let mut own = Later {
        indexes: own_moved(db, txn, s).await?,
        ..Later::default()
    };
    for t in s.tables() {
        for i in &t.searches {
            let key = SEARCHES.key(db.id(), &[id_datum(t.def.id), id_datum(i.id)])?;
            if txn.newest_version(&key).await?.as_u64() == 0 {
                own.indexes.insert((t.def.id, i.id));
            }
        }
    }
    Ok(own)
}

/// What of `s`, the newest catalog, was made after `snapshot` or, with `defined`, by `txn` itself.
async fn later(
    db: &Database,
    txn: &Txn,
    s: &Snapshot,
    (snapshot, defined): (u64, bool),
) -> Result<Later, Error> {
    let before = async |key: Vec<u8>| {
        let made = txn.newest_version(&key).await?.as_u64();
        Ok::<_, Error>(made != 0 && made <= snapshot)
    };
    let mut later = Later::default();
    if defined {
        later.indexes = own_moved(db, txn, s).await?;
    }
    for t in s.tables() {
        let table = id_datum(t.def.id);
        for i in &t.indexes {
            if !before(INDEXES.key(db.id(), &[table.clone(), id_datum(i.id)])?).await? {
                later.indexes.insert((t.def.id, i.id));
            }
        }
        for i in &t.searches {
            if !before(SEARCHES.key(db.id(), &[table.clone(), id_datum(i.id)])?).await? {
                later.indexes.insert((t.def.id, i.id));
            }
        }
        // What the transaction wrote itself it sees.
        if t.def.heap != 0 {
            let key = HEAPS.key(db.id(), std::slice::from_ref(&table))?;
            if txn.newest_version(&key).await?.as_u64() > snapshot {
                later.heaps.insert(t.def.id);
            }
        }
        // A `NOT NULL` that is new writes the row of its table too.
        if !defined && before(TABLES.key(db.id(), std::slice::from_ref(&table))?).await? {
            continue;
        }
        for (at, c) in t.def.columns.iter().enumerate() {
            if !c.not_null || t.rows.primary_key.contains(&at) {
                continue;
            }
            let key = [table.clone(), Datum::Int4(i32::try_from(at).unwrap_or(-1))];
            // The version of a row that the transaction wrote over is not its own.
            if defined || !before(COLUMNS.key(db.id(), &key)?).await? {
                later.not_null.insert((t.def.id, at));
            }
        }
    }
    // What is later in a partition is so in the table that it is a part of.
    for (id, p) in s
        .tables()
        .filter_map(|t| Some((t.def.id, t.part.as_ref()?)))
    {
        for (of, own) in &p.indexes {
            if later.indexes.contains(&(id, *own)) {
                later.indexes.insert((p.parent, *of));
            }
        }
        let nulls = later.not_null.range((id, 0)..=(id, usize::MAX));
        let nulls: Vec<_> = nulls.map(|(_, at)| (p.parent, *at)).collect();
        later.not_null.extend(nulls);
    }
    Ok(later)
}

/// The catalog as one transaction sees it, statement by statement.
#[derive(Default)]
pub struct TxnCatalog {
    /// How many definitions the transaction ran or undid: none means it sees a shared catalog.
    changes: u64,
    /// The last private catalog and what it was made from.
    private: Option<(Basis, Arc<Snapshot>)>,
    /// The catalog of its one snapshot, if the last statement got a newer one and nothing was defined.
    dated: Option<Arc<Dated>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Basis {
    /// The newest committed version in it.
    committed: u64,
    changes: u64,
    /// The snapshot that hides later indexes, unless the transaction reads newer ones anyway.
    hides_after: Option<u64>,
}

impl TxnCatalog {
    /// Notes that the transaction ran a definition, or undid some by `ROLLBACK TO`.
    pub fn changed(&mut self) {
        self.changes += 1;
    }

    /// Whether plans made now must not be shared with other sessions.
    pub fn is_private(&self) -> bool {
        self.changes > 0
    }

    /// The catalog of the transaction's one snapshot, if [`at`](Self::at) answered a newer one last. None
    /// once it defined something itself, as that may be a part of what is newer.
    pub fn dated(&self) -> Option<Arc<Dated>> {
        self.dated.clone()
    }

    /// What [`at`](Self::at) answers, if that takes no read: nothing was defined since the last
    /// statement here.
    pub fn known(&self, db: &Database, sight: Sight, one_snapshot: bool) -> Option<Arc<Snapshot>> {
        let version = sight
            .version
            .filter(|_| !one_snapshot && self.changes == 0)?;
        Some(db.cached()).filter(|c| c.version() == version.as_u64())
    }

    /// The catalog for a statement of `txn` that sees `sight`. With `one_snapshot`, at
    /// REPEATABLE READ and SERIALIZABLE, names are looked up in the newest catalog, and an
    /// index committed after the snapshot, or made by the transaction itself, is kept up to
    /// date but not read: it may lack rows that the snapshot sees. Those rows may hold nulls where
    /// a column has become `NOT NULL` since.
    pub async fn at(
        &mut self,
        db: &Database,
        txn: &Txn,
        sight: impl Into<Sight>,
        one_snapshot: bool,
    ) -> Result<Arc<Snapshot>, Error> {
        let sight = sight.into();
        if !one_snapshot && self.changes == 0 {
            return db.committed(txn, sight).await;
        }
        let view = sight.view;
        let snapshot = view.ts().as_u64();
        loop {
            let committed = if one_snapshot {
                if sight.version.is_none() {
                    // Else that waited for them: commits on their way that are in the snapshot. A
                    // catalog without them may have an index that is gone.
                    txn.version_at(view, &db.version_key).await?;
                }
                txn.newest_version(&db.version_key).await?.as_u64()
            } else {
                txn.version_at(view, &db.version_key).await?.as_u64()
            };
            let basis = Basis {
                committed,
                changes: self.changes,
                hides_after: one_snapshot.then_some(snapshot),
            };
            if let Some((b, s)) = &self.private
                && *b == basis
            {
                return Ok(Arc::clone(s));
            }
            let loaded = if self.changes == 0 {
                let newest = db.newest(txn).await?;
                if newest.version() <= snapshot {
                    return Ok(newest);
                }
                Ok(newest)
            } else if one_snapshot {
                let v = private_version();
                let s = Box::pin(Snapshot::load(txn, db, At::Latest, None, v)).await;
                s.map(|mut s| {
                    s.committed = committed;
                    Arc::new(s)
                })
            } else {
                let v = private_version();
                let mut s = Box::pin(Snapshot::load(txn, db, At::View(view), None, v)).await?;
                s.committed = committed;
                // Its own search indexes are nowhere yet: they are made, or made anew, after the commit.
                let own = own_searches(db, txn, &s).await?;
                let s = Arc::new(match own.indexes.is_empty() {
                    true => s,
                    false => s.hiding(v, &own),
                });
                self.private = Some((basis, Arc::clone(&s)));
                return Ok(s);
            };
            // The parts of a newest catalog are read one after another: only an unchanged
            // version makes them one, and an error of theirs one of the catalog.
            if txn.newest_version(&db.version_key).await?.as_u64() != committed {
                continue;
            }
            let loaded = loaded?;
            let defined = self.changes > 0;
            let later = later(db, txn, &loaded, (snapshot, defined)).await?;
            let hidden = loaded.hiding(private_version(), &later);
            let hidden = Arc::new(hidden);
            self.dated = match self.dated.take() {
                _ if defined || committed <= snapshot => None,
                Some(d) => Some(d),
                None => Some(Arc::new(Dated::new(view))),
            };
            self.private = Some((basis, Arc::clone(&hidden)));
            return Ok(hidden);
        }
    }
}
