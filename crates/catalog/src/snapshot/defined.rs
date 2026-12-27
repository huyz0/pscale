//! What is defined in a database and may be the same in others.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use pscale_sql::SequenceDef;
use pscale_sql::cache::{Common, CommonRoom};

use crate::relations::Indexes;
use crate::schema::Schemas;
use crate::table::Table;
use crate::view::Views;

/// All that is defined in a database.
#[derive(Debug, Default)]
pub(crate) struct Defined {
    pub(super) names: BTreeMap<String, BTreeMap<String, Arc<Table>>>,
    pub(crate) ids: BTreeMap<u32, Arc<Table>>,
    /// Made of the tables.
    pub(crate) indexes: Indexes,
    pub(crate) sequences: Arc<Sequences>,
    pub(crate) views: Arc<Views>,
    pub(crate) schemas: Arc<Schemas>,
    /// Where the plans go of the databases that have this, once others may have it too.
    pub(crate) room: Option<Arc<CommonRoom>>,
    pub(super) plans: OnceLock<Arc<Common>>,
}

impl Defined {
    pub(super) fn insert(&mut self, t: Arc<Table>) {
        let schema = self.names.entry(t.def.schema.clone()).or_default();
        schema.insert(t.def.name.clone(), Arc::clone(&t));
        self.ids.insert(t.def.id, t);
    }

    /// These, by id and by name.
    pub(crate) fn of(
        tables: impl Iterator<Item = Arc<Table>>,
        sequences: Arc<Sequences>,
        views: Arc<Views>,
        schemas: Arc<Schemas>,
    ) -> Defined {
        let mut out = Defined {
            sequences,
            views,
            schemas,
            ..Defined::default()
        };
        tables.for_each(|t| out.insert(t));
        out
    }
}

/// The sequences of a database, by id and by name.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Sequences {
    pub(crate) ids: BTreeMap<u32, Arc<SequenceDef>>,
    pub(super) names: BTreeMap<String, BTreeMap<String, u32>>,
}
