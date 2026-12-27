//! What is defined in a database and may be the same in others.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use pscale_sql::SequenceDef;
use pscale_sql::cache::{Common, CommonRoom};

use crate::ids::STORED;
use crate::relations::Indexes;
use crate::schema::Schemas;
use crate::table::Table;
use crate::view::Views;

/// All that is defined in a database.
#[derive(Debug, Default)]
pub(crate) struct Defined {
    pub(crate) names: BTreeMap<String, BTreeMap<String, Arc<Table>>>,
    pub(crate) ids: BTreeMap<u32, Arc<Table>>,
    /// Made of the tables.
    pub(crate) indexes: Indexes,
    pub(crate) sequences: Arc<Sequences>,
    pub(crate) views: Arc<Views>,
    pub(crate) schemas: Arc<Schemas>,
    /// The same without what is of one database alone, if there is any of that: what plans are made from.
    pub(crate) plain: Option<Arc<Defined>>,
    /// Where the plans go of the databases that have this, once others may have it too.
    pub(crate) room: Option<Arc<CommonRoom>>,
    pub(super) plans: OnceLock<Arc<Common>>,
}

impl Defined {
    /// What plans are made from.
    pub(crate) fn planned(&self) -> &Defined {
        self.plain.as_deref().unwrap_or(self)
    }

    /// The same as plans know it: without where rows, entries and the states of sequences lie, and what rows
    /// lack. None if it is that.
    pub(crate) fn to_plain(&self) -> Option<Defined> {
        if self.ids.values().all(|t| t.is_plain()) && self.sequences.is_plain() {
            return None;
        }
        let tables = self.ids.values().map(|t| match t.is_plain() {
            true => Arc::clone(t),
            false => Arc::new(t.to_plain()),
        });
        let sequences = match self.sequences.is_plain() {
            true => Arc::clone(&self.sequences),
            false => Arc::new(self.sequences.to_plain()),
        };
        let (views, schemas) = (Arc::clone(&self.views), Arc::clone(&self.schemas));
        Some(Defined::of(tables, sequences, views, schemas))
    }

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

impl Sequences {
    fn is_plain(&self) -> bool {
        self.ids.values().all(|s| s.storage < STORED)
    }

    /// The same, each state that was begun anew without its number.
    fn to_plain(&self) -> Sequences {
        let plain = |s: &Arc<SequenceDef>| match s.storage < STORED {
            true => Arc::clone(s),
            false => Arc::new(SequenceDef {
                storage: s.id,
                ..(**s).clone()
            }),
        };
        Sequences {
            ids: self.ids.iter().map(|(id, s)| (*id, plain(s))).collect(),
            names: self.names.clone(),
        }
    }
}
