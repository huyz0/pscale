//! What a session can name: the objects every database has and those of the catalog that its
//! statement sees.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_catalog::Snapshot;

use crate::objects::{relations, schemas};

/// The objects a session can name. Its statements tell it of the catalog they see.
pub struct Directory {
    pub(crate) database: String,
    pub(crate) user: String,
    /// What the statement that runs sees; none between statements, or an idle session would keep a
    /// catalog that is long gone.
    seen: Mutex<Option<Arc<Snapshot>>>,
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
        if !seen.as_ref().is_some_and(|s| Arc::ptr_eq(s, catalog)) {
            *seen = Some(Arc::clone(catalog));
        }
    }

    /// The catalog that the statement sees.
    pub fn seen(&self) -> Option<Arc<Snapshot>> {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.clone()
    }

    /// The transaction is over, and nothing more is read or printed for it.
    pub fn forget(&self) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        *seen = None;
    }

    /// The first relation `name` in `schemas`.
    pub(crate) fn relation(&self, schemas: &[u32], name: &str) -> Option<u32> {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        find(seen.as_deref(), schemas, name)
    }

    /// Whether `oid` is a table or a view of the database, and so its row type's number too.
    pub(crate) fn has_rows(&self, oid: u32) -> bool {
        let catalog = self.seen();
        catalog.is_some_and(|c| {
            c.view_with(oid).is_some() || c.table_of(oid).is_some_and(|t| t.def.id == oid)
        })
    }

    /// Calls `print` with the schema and the name of relation `oid`, and whether it is the one that
    /// `schemas` have under this name; false if there is none.
    pub(crate) fn named_relation(
        &self,
        oid: u32,
        schemas: &[u32],
        print: impl FnOnce(u32, &str, bool),
    ) -> bool {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let catalog = seen.as_deref();
        let place = match relations().get(oid) {
            Some(r) => Some((r.schema, r.name)),
            None => catalog
                .and_then(|c| c.relation_name(oid))
                .and_then(|(s, name)| Some((schema(s)?, name))),
        };
        if let Some((schema, name)) = place {
            print(schema, name, find(catalog, schemas, name) == Some(oid));
        }
        place.is_some()
    }
}

/// The first relation `name` in `schemas`, of every database or of `catalog`.
fn find(catalog: Option<&Snapshot>, wanted: &[u32], name: &str) -> Option<u32> {
    wanted.iter().find_map(|&s| {
        let fixed = relations().named(name).find(|r| r.schema == s);
        fixed.map(|r| r.oid).or_else(|| {
            let schema = schemas().get(s)?;
            catalog?.relation(schema.name, name)
        })
    })
}
