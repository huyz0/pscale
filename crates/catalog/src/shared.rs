//! One copy of what several databases of a node define alike (decision OQ-122).
//!
//! A committed catalog is compared part by part with those that are in memory, and each part that equals one
//! there becomes that one. Whoever changes a definition makes a new one, so nothing that is shared changes.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use pscale_sql::cache::CommonRoom;

use crate::schema::Schemas;
use crate::snapshot::{Defined, Sequences, Snapshot};
use crate::table::Table;
use crate::view::Views;

/// The definitions of one kind that are in use.
struct Set<T> {
    /// By a hash that equal ones have in common; others may have it too.
    all: BTreeMap<u64, Vec<Weak<T>>>,
    /// How many there are, some of them no longer in use, and how many of them were when they were counted last.
    held: usize,
    used: usize,
}

impl<T> Default for Set<T> {
    fn default() -> Self {
        Set {
            all: BTreeMap::new(),
            held: 0,
            used: 0,
        }
    }
}

impl<T> Set<T> {
    /// The one that is `same` as `new` for the hash `h`, or `new`, which others find from now on.
    fn one(&mut self, h: u64, new: Arc<T>, same: impl Fn(&T, &T) -> bool) -> Arc<T> {
        let known = self.all.get(&h).into_iter().flatten();
        let mut known = known.filter_map(Weak::upgrade);
        if let Some(known) = known.find(|k| same(k, &new)) {
            return known;
        }
        // What is over is looked for as often as the set has doubled, if nobody sweeps it.
        if self.held > 2 * self.used + 64 {
            self.sweep();
        }
        self.all.entry(h).or_default().push(Arc::downgrade(&new));
        self.held += 1;
        new
    }

    /// Lets go of those that nobody uses.
    fn sweep(&mut self) {
        self.all.retain(|_, some| {
            some.retain(|s| s.strong_count() > 0);
            some.shrink_to_fit();
            !some.is_empty()
        });
        self.held = self.all.values().map(Vec::len).sum();
        self.used = self.held;
    }
}

#[derive(Default)]
struct Sets {
    tables: Set<Table>,
    sequences: Set<Sequences>,
    views: Set<Views>,
    schemas: Set<Schemas>,
    /// Those whose parts are all the same ones.
    whole: Set<Defined>,
}

/// The definitions that the databases of a node have in common, and the plans of those whose schemas are one.
#[derive(Clone)]
pub struct Shared {
    sets: Arc<Mutex<Sets>>,
    room: Arc<CommonRoom>,
}

impl Default for Shared {
    /// Definitions alone: there is no room for plans.
    fn default() -> Self {
        Shared::new(0)
    }
}

fn hash(of: impl FnOnce(&mut DefaultHasher)) -> u64 {
    let mut h = DefaultHasher::new();
    of(&mut h);
    h.finish()
}

/// What tells most tables apart. Two that differ in something else have one hash, and are compared.
fn of_table(t: &Table, h: &mut DefaultHasher) {
    let def = &t.def;
    (
        def.id,
        &def.schema,
        &def.name,
        def.heap,
        &def.short,
        t.group,
    )
        .hash(h);
    for c in &def.columns {
        (&c.name, c.ty, c.not_null, &c.default).hash(h);
    }
    for i in &t.indexes {
        (i.id, &i.name).hash(h);
    }
    for i in &t.searches {
        (i.id, &i.name).hash(h);
    }
    for c in &def.checks {
        (c.id, &c.name, &c.expr).hash(h);
    }
    for k in t.foreign.iter().chain(&t.referred) {
        (k.id, &k.name).hash(h);
    }
}

/// Whether two have the same tables and so on, and not just equal ones.
fn is_same(a: &Defined, b: &Defined) -> bool {
    let tables = || a.ids.values().zip(b.ids.values());
    a.ids.len() == b.ids.len()
        && tables().all(|(a, b)| Arc::ptr_eq(a, b))
        && Arc::ptr_eq(&a.sequences, &b.sequences)
        && Arc::ptr_eq(&a.views, &b.views)
        && Arc::ptr_eq(&a.schemas, &b.schemas)
}

impl Shared {
    /// With room for `plans` bytes of plans.
    pub fn new(plans: usize) -> Shared {
        Shared {
            sets: Arc::default(),
            room: CommonRoom::new(plans),
        }
    }

    /// Bytes of plans that are held.
    pub fn plans_held(&self) -> usize {
        self.room.held()
    }

    fn sets(&self) -> MutexGuard<'_, Sets> {
        self.sets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `s` with each part that is here already as it is here.
    pub(crate) fn share(&self, mut s: Snapshot) -> Snapshot {
        let d = &s.defined;
        let tables: Vec<_> = { d.ids.values() }
            .map(|t| (hash(|h| of_table(t, h)), Arc::clone(t)))
            .collect();
        let sequences = hash(|h| {
            let all = d.sequences.ids.values();
            all.for_each(|s| (s.id, &s.schema, &s.name, s.params, s.storage).hash(h));
        });
        let views = hash(|h| {
            let all = d.views.all();
            all.for_each(|v| (v.id, &v.schema, &v.name, &v.query).hash(h));
        });
        let schemas = d.schemas.number();
        let whole = hash(|h| {
            tables.iter().for_each(|t| t.0.hash(h));
            (sequences, views, schemas).hash(h);
        });
        let mut sets = self.sets();
        let sets = &mut *sets;
        let tables: Vec<_> = { tables.into_iter() }
            .map(|(h, t)| sets.tables.one(h, t, Table::eq))
            .collect();
        let mut defined = Defined::of(
            tables.into_iter(),
            { &mut sets.sequences }.one(sequences, Arc::clone(&d.sequences), Sequences::eq),
            sets.views.one(views, Arc::clone(&d.views), Views::eq),
            { &mut sets.schemas }.one(schemas, Arc::clone(&d.schemas), Schemas::eq),
        );
        defined.room = Some(Arc::clone(&self.room));
        s.defined = sets.whole.one(whole, Arc::new(defined), is_same);
        s
    }

    /// Frees what nobody uses any more of the lists of what there is.
    pub fn sweep(&self) {
        let mut sets = self.sets();
        sets.tables.sweep();
        sets.sequences.sweep();
        sets.views.sweep();
        sets.schemas.sweep();
        sets.whole.sweep();
    }

    /// How many tables, and how many whole schemas, are listed.
    pub fn len(&self) -> (usize, usize) {
        let sets = self.sets();
        (sets.tables.held, sets.whole.held)
    }

    /// Whether nothing is listed.
    pub fn is_empty(&self) -> bool {
        let sets = self.sets();
        let parts = sets.sequences.held + sets.views.held + sets.schemas.held;
        sets.tables.held + sets.whole.held + parts == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AC-802: what comes and goes takes no more room than what is in use, though nobody sweeps.
    #[test]
    fn a_set_holds_little_that_is_over() {
        let mut set = Set::default();
        let used: Vec<_> = (0..100).map(|n| set.one(n, Arc::new(n), u64::eq)).collect();
        for n in 100..10_000 {
            set.one(n, Arc::new(n), u64::eq);
            assert!(set.held <= 2 * 100 + 65, "{}", set.held);
        }
        for n in &used {
            assert!(Arc::ptr_eq(n, &set.one(**n, Arc::new(**n), u64::eq)));
        }
        // Equal hashes are not equal values.
        let other = set.one(5, Arc::new(6), u64::eq);
        assert_eq!((*other, *set.one(5, Arc::new(5), u64::eq)), (6, 5));
        drop((used, other));
        set.sweep();
        assert_eq!((set.held, set.all.len()), (0, 0));
    }
}
