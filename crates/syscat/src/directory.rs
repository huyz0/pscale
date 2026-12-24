//! What a session can name: the objects every database has and those of the catalog that its
//! statement sees.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use pscale_catalog::Snapshot;

use crate::objects::{Object, relations, schemas};

/// A relation's schema and name.
type Place = (u32, String);

/// The relations of a catalog by number and by name, indexes too. A table's definition is by its
/// name and its number already, but not an index's.
#[derive(Debug, Default)]
struct Relations {
    by_oid: BTreeMap<u32, Place>,
    by_name: BTreeMap<Place, u32>,
}

impl Relations {
    fn of(catalog: &Snapshot) -> Relations {
        let mut all = Relations::default();
        for t in catalog.tables() {
            let Some(schema) = schema(&t.def.schema) else {
                continue;
            };
            let key = t.primary_key_id.zip(t.primary_key_name.as_deref());
            let indexes = t.indexes.iter().map(|i| (i.id, &*i.name));
            let searches = t.searches.iter().map(|i| (i.id, &*i.name));
            let own = std::iter::once((t.def.id, &*t.def.name));
            for (oid, name) in own.chain(key).chain(indexes).chain(searches) {
                all.by_oid.insert(oid, (schema, name.to_string()));
                all.by_name.insert((schema, name.to_string()), oid);
            }
        }
        all
    }
}

/// A catalog, and its relations once somebody asked for one.
#[derive(Clone, Default)]
struct Seen {
    catalog: Arc<Snapshot>,
    relations: Arc<OnceLock<Relations>>,
}

/// The objects a session can name. Its statements tell it of the catalog they see.
pub struct Directory {
    pub(crate) database: String,
    pub(crate) user: String,
    seen: Mutex<Seen>,
}

impl fmt::Debug for Directory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Directory").finish_non_exhaustive()
    }
}

/// The number of a schema.
pub(crate) fn schema(name: &str) -> Option<u32> {
    schemas().named(name).next().map(|s| s.oid)
}

impl Directory {
    /// What a session of `user` in `database` can name before its first statement.
    pub fn new(database: &str, user: &str) -> Directory {
        Directory {
            database: database.to_string(),
            user: user.to_string(),
            seen: Mutex::default(),
        }
    }

    /// Whose session it is.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// The statement that runs now sees `catalog`.
    pub fn see(&self, catalog: &Arc<Snapshot>) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if !Arc::ptr_eq(&seen.catalog, catalog) {
            *seen = Seen {
                catalog: Arc::clone(catalog),
                relations: Arc::default(),
            };
        }
    }

    fn seen(&self) -> Seen {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.clone()
    }

    /// The relation `name` in the schema.
    pub(crate) fn relation(&self, schema: u32, name: &str) -> Option<u32> {
        let fixed = relations().named(name).find(|r| r.schema == schema);
        fixed.map(|r| r.oid).or_else(|| {
            let seen = self.seen();
            let all = seen.relations.get_or_init(|| Relations::of(&seen.catalog));
            all.by_name.get(&(schema, name.to_string())).copied()
        })
    }

    /// The schema and the name of relation `oid`.
    pub(crate) fn relation_name(&self, oid: u32) -> Option<Place> {
        if let Some(&Object { schema, name, .. }) = relations().get(oid) {
            return Some((schema, name.to_string()));
        }
        let seen = self.seen();
        let all = seen.relations.get_or_init(|| Relations::of(&seen.catalog));
        all.by_oid.get(&oid).cloned()
    }
}
