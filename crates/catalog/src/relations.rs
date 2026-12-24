//! The relations of a catalog by number and by name, its indexes and keys too, which no table's
//! definition is found by.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use crate::snapshot::{Snapshot, Table};

/// A schema and a name in it.
type Place<'a> = (&'a str, &'a str);

/// The indexes and keys by name and by number, made for the first that asks for one. Everybody
/// who reads this version of the catalog shares them.
#[derive(Debug, Default)]
pub(crate) struct Indexes(OnceLock<Made>);

#[derive(Debug, Default)]
struct Made {
    /// The table of each, whose schema is its schema too, and its name.
    names: BTreeMap<u32, (u32, Box<str>)>,
    ids: BTreeMap<String, BTreeMap<Box<str>, u32>>,
}

impl Made {
    fn of(catalog: &Snapshot) -> Made {
        let mut all = Made::default();
        for t in catalog.tables() {
            let ids = all.ids.entry(t.def.schema.clone()).or_default();
            let key = t.primary_key_id.zip(t.primary_key_name.as_deref());
            let indexes = t.indexes.iter().map(|i| (i.id, &*i.name));
            let searches = t.searches.iter().map(|i| (i.id, &*i.name));
            for (id, name) in key.into_iter().chain(indexes).chain(searches) {
                ids.insert(name.into(), id);
                all.names.insert(id, (t.def.id, name.into()));
            }
        }
        all
    }
}

impl Snapshot {
    fn indexes(&self) -> &Made {
        self.indexes.0.get_or_init(|| Made::of(self))
    }

    /// The table, index or key that is called `name` in `schema`.
    pub fn relation(&self, schema: &str, name: &str) -> Option<u32> {
        let table = self.find(schema, name).map(|t| t.def.id);
        table.or_else(|| self.indexes().ids.get(schema)?.get(name).copied())
    }

    /// The table `id`, or the one that the index or key `id` is of.
    pub fn table_of(&self, id: u32) -> Option<&Arc<Table>> {
        let own = self.by_id(id);
        own.or_else(|| self.by_id(self.indexes().names.get(&id)?.0))
    }

    /// The schema and the name of the table, index or key `id`.
    pub fn relation_name(&self, id: u32) -> Option<Place<'_>> {
        if let Some(t) = self.by_id(id) {
            return Some((&t.def.schema, &t.def.name));
        }
        let (table, name) = self.indexes().names.get(&id)?;
        Some((&self.by_id(*table)?.def.schema, name))
    }
}
