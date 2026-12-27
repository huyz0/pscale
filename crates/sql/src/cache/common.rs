//! Plans that databases have in common (OQ-122): one set for all those of a node whose whole schemas are one.
//!
//! A plan here serves any constants, and it has none: its text is the statement's words with the constants left out.
//! What a database's runs count stays with the database (`feedback::Learner`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};

use super::prepared::Planned;
use super::scan::{self, Role, Scan, Template};
use super::{CacheKey, Cached, Of, path_bytes};
use crate::catalog::Catalog;
use crate::feedback::Owed;
use crate::ir::Value;
use crate::plan::{Generic, Sizes};
use crate::types::SqlType;

/// So many plans a statement has here, for tables of other sizes.
const VARIANTS: usize = 4;

/// One database may bring in this part of the node's room.
const SHARE: usize = 4;

/// The room of a node for the plans that its databases have in common.
#[derive(Debug)]
pub struct CommonRoom {
    limit: usize,
    held: AtomicUsize,
    /// Numbers the plans.
    next: AtomicU64,
    sets: Mutex<Vec<Weak<Common>>>,
}

impl CommonRoom {
    /// Room for `limit` bytes of plans.
    pub fn new(limit: usize) -> Arc<CommonRoom> {
        Arc::new(CommonRoom {
            limit,
            held: AtomicUsize::new(0),
            next: AtomicU64::new(0),
            sets: Mutex::default(),
        })
    }

    /// Bytes held by all sets.
    pub fn held(&self) -> usize {
        self.held.load(Relaxed)
    }

    /// A set for one more schema.
    pub fn set(self: &Arc<Self>) -> Arc<Common> {
        let new = Arc::new(Common {
            room: Arc::clone(self),
            kept: RwLock::default(),
        });
        let mut sets = self.sets.lock().unwrap_or_else(PoisonError::into_inner);
        // Those that are gone go too whenever the list is to grow.
        if sets.len() == sets.capacity() {
            sets.retain(|s| s.strong_count() > 0);
            let used = sets.len();
            sets.reserve(used.max(16));
        }
        sets.push(Arc::downgrade(&new));
        new
    }

    /// Takes `bytes` of the room. If they are not free, whichever set has the most gives up what it has not used for
    /// longest. No set is locked by who asks. False if there is nothing more to give up.
    fn take(&self, bytes: usize) -> bool {
        let fits = |held: usize| Some(held + bytes).filter(|n| *n <= self.limit);
        let take = || self.held.fetch_update(Relaxed, Relaxed, fits).is_ok();
        if take() {
            return true;
        }
        let sets = self.sets.lock().unwrap_or_else(PoisonError::into_inner);
        let sets: Vec<_> = sets.iter().filter_map(Weak::upgrade).collect();
        while !take() {
            let most = sets.iter().max_by_key(|s| s.read().held);
            if !most.is_some_and(|s| s.write().evict_one(&self.held)) {
                return false;
            }
        }
        true
    }
}

/// Where a plan goes that is offered.
enum Place {
    /// Nowhere: there is one as good.
    There,
    /// Nowhere: the statement or the database has as many as it may.
    None,
    Free,
    /// Into that of this one.
    Of(u64),
}

struct One {
    key: CacheKey,
    /// The types of its parameters, if it is of a prepared statement.
    types: Option<Vec<SqlType>>,
    words: Box<str>,
    template: Template,
    plan: Of,
    hash: u64,
    /// The database that brought it.
    by: u64,
    bytes: usize,
    used: AtomicBool,
}

#[derive(Default)]
struct Kept {
    all: BTreeMap<u64, Box<One>>,
    by_words: BTreeSet<(u64, u64)>,
    /// The bytes that each database brought.
    brought: BTreeMap<u64, usize>,
    held: usize,
    hand: u64,
}

impl Kept {
    fn remove(&mut self, id: u64, held: &AtomicUsize) {
        let Some(one) = self.all.remove(&id) else {
            return;
        };
        self.by_words.remove(&(one.hash, id));
        self.held -= one.bytes;
        held.fetch_sub(one.bytes, Relaxed);
        if let Some(b) = self.brought.get_mut(&one.by) {
            *b -= one.bytes;
            if *b == 0 {
                self.brought.remove(&one.by);
            }
        }
    }

    /// Removes the first after the hand that was not used since the hand passed; false if there is none.
    fn evict_one(&mut self, held: &AtomicUsize) -> bool {
        loop {
            let next = self.all.range(self.hand..).next();
            let Some((&id, one)) = next.or_else(|| self.all.iter().next()) else {
                return false;
            };
            self.hand = id + 1;
            if !one.used.swap(false, Relaxed) {
                self.remove(id, held);
                return true;
            }
        }
    }

    /// The place of `new`, of the statement that `is` tells under a hash, with so many bytes of the database `by`, which may bring
    /// in `most` in all, and is not to replace a plan that is `owed` one of its own.
    fn place(
        &self,
        (hash, is): (u64, impl Fn(&One) -> bool),
        new: &Of,
        (by, bytes): (u64, usize),
        (most, owed): (usize, Option<&Owed>),
    ) -> Place {
        let all: Vec<_> = self
            .of(hash, is)
            .filter_map(|id| Some((id, self.all.get(&id)?)))
            .collect();
        let same = all
            .iter()
            .find(|(_, o)| o.plan.sizes().are_like(new.sizes()));
        if let (Some((id, _)), Some(owed)) = (same, owed)
            && owed.of(*id).is_some()
        {
            return Place::None;
        }
        if same.is_some_and(|(_, o)| o.plan.is_counted() || !new.is_counted()) {
            return Place::There;
        }
        let brought = self.brought.get(&by).copied().unwrap_or(0);
        if brought + bytes > most {
            return Place::None;
        }
        if let Some((id, _)) = same {
            return Place::Of(*id);
        }
        if all.len() < VARIANTS {
            return Place::Free;
        }
        // One that nobody used since the last that found no place makes way.
        if let Some((id, _)) = all.iter().find(|(_, o)| !o.used.load(Relaxed)) {
            return Place::Of(*id);
        }
        all.iter().for_each(|(_, o)| o.used.store(false, Relaxed));
        Place::None
    }

    /// The plans under `hash` that are of the same statement.
    fn of<'a>(
        &'a self,
        hash: u64,
        is: impl Fn(&One) -> bool + 'a,
    ) -> impl Iterator<Item = u64> + 'a {
        let ids = self.by_words.range((hash, 0)..=(hash, u64::MAX));
        ids.map(|(_, id)| *id)
            .filter(move |id| self.all.get(id).is_some_and(|o| is(o)))
    }
}

/// The plans of databases whose whole schemas are one.
pub struct Common {
    room: Arc<CommonRoom>,
    kept: RwLock<Kept>,
}

impl std::fmt::Debug for Common {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Common").field("len", &self.len()).finish()
    }
}

/// What a statement is looked for by: its key, its text, the scan of that, and the types of its parameters, if it is
/// prepared.
#[derive(Clone, Copy)]
pub(super) struct Asked<'a> {
    pub key: &'a CacheKey,
    /// The hash of what the key has in common with those of other databases.
    pub hash: u64,
    pub text: &'a str,
    pub scan: &'a Scan,
    pub types: Option<&'a [SqlType]>,
}

/// A plan of the set.
pub(super) struct Hold<T> {
    pub id: u64,
    pub plan: Arc<T>,
    /// Which literal of the text supplies each slot.
    pub slots: Arc<[u32]>,
}

/// The hash of a statement whose words hash to `words`.
fn hash(key: u64, words: u64, types: Option<&[SqlType]>) -> u64 {
    let mut h = words ^ key;
    for t in types.into_iter().flatten() {
        h = (h ^ u64::from(t.oid)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    match types {
        Some(_) => !h,
        None => h,
    }
}

/// `plan` without a value or a count of the database that it is from. Its slots begin where they do in `template`.
fn bare(plan: &Generic, template: &Template) -> Generic {
    let mut plan = plan.clone();
    for (slot, at) in plan.slots.iter_mut().zip(&*template.slots) {
        slot.value = Value::Null;
        slot.loc = template.lits[*at as usize].0.start;
    }
    // Nor with the plan before.
    let kept = plan.learn.as_ref().map_or(0, |l| l.kept());
    plan.bytes = plan.bytes.saturating_sub(kept);
    plan.learn = plan.learn.map(|l| Arc::new(l.common()));
    plan
}

impl Of {
    fn generic(&self) -> Option<&Generic> {
        match self {
            Of::Query(p) => Some(&p.generic),
            Of::Prepared(p) => p.plan.as_ref().ok(),
        }
    }

    fn sizes(&self) -> &Sizes {
        match self {
            Of::Query(p) => &p.sizes,
            Of::Prepared(p) => &p.sizes,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Of::Query(p) => p.bytes(),
            Of::Prepared(p) => p.bytes(),
        }
    }

    fn types(&self) -> Option<&[SqlType]> {
        match self {
            Of::Query(_) => None,
            Of::Prepared(p) => Some(&p.param_types),
        }
    }

    fn is_counted(&self) -> bool {
        let learn = self.generic().and_then(|g| g.learn.as_ref());
        learn.is_some_and(|l| l.is_counted())
    }
}

impl Common {
    fn read(&self) -> RwLockReadGuard<'_, Kept> {
        self.kept.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Kept> {
        self.kept.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many plans it has.
    pub fn len(&self) -> usize {
        self.read().all.len()
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The plan of `asked` for tables as large as those of `catalog`, or for any without one. That may have to ask
    /// others for the sizes, so nothing is locked meanwhile.
    fn find<T>(
        &self,
        asked: Asked<'_>,
        catalog: Option<&dyn Catalog>,
        get: fn(&Of) -> Option<&Arc<T>>,
        sizes: fn(&T) -> &Sizes,
    ) -> Option<Hold<T>> {
        let h = hash(asked.hash, asked.scan.hash, asked.types);
        let is = |o: &One| {
            o.types.as_deref() == asked.types
                && o.key.is_alike(asked.key)
                && scan::matches(asked.text, asked.scan, &o.words, &o.template)
        };
        let mut after = None;
        loop {
            let (found, is_marked) = {
                let kept = self.read();
                let id = kept.of(h, is).find(|id| Some(*id) > after)?;
                let one = kept.all.get(&id)?;
                let found = Hold {
                    id,
                    plan: Arc::clone(get(&one.plan)?),
                    slots: Arc::clone(&one.template.slots),
                };
                (found, one.used.load(Relaxed))
            };
            if !catalog.is_some_and(|c| sizes(&found.plan).have_changed(c)) {
                if !is_marked && let Some(one) = self.read().all.get(&found.id) {
                    one.used.store(true, Relaxed);
                }
                return Some(found);
            }
            after = Some(found.id);
        }
    }

    /// The plan of a simple query.
    pub(super) fn query(&self, asked: Asked<'_>, catalog: &dyn Catalog) -> Option<Hold<Cached>> {
        let get: fn(&Of) -> Option<&Arc<Cached>> = |of| match of {
            Of::Query(p) => Some(p),
            Of::Prepared(_) => None,
        };
        self.find(asked, Some(catalog), get, |p| &p.sizes)
    }

    /// The plan of a prepared statement.
    pub(super) fn prepared(
        &self,
        asked: Asked<'_>,
        catalog: Option<&dyn Catalog>,
    ) -> Option<Hold<Planned>> {
        let get: fn(&Of) -> Option<&Arc<Planned>> = |of| match of {
            Of::Prepared(p) => Some(p),
            Of::Query(_) => None,
        };
        self.find(asked, catalog, get, |p| &p.sizes)
    }

    /// Offers it `plan` of the statement with `text` and its template: true if there is one here for tables of these
    /// sizes now, this or another. One of which some was counted takes the place of one that was made by guesses, unless
    /// that one is `owed` a plan which is for the database alone until it has shown its worth.
    pub(super) fn offer(
        &self,
        key: &CacheKey,
        (text, template): (&str, &Template),
        plan: &Of,
        owed: Option<&Owed>,
    ) -> bool {
        let Some(generic) = plan.generic() else {
            return false;
        };
        let is_for_all = generic.learn.as_ref().is_none_or(|l| l.is_for_all());
        // Tables of up to four times the rows on both sides are sixteen times the pairs, and so on with each such join.
        if !is_for_all
            || generic.pairs_all()
            || template.lits.iter().any(|(_, role)| *role != Role::Slot)
        {
            return false;
        }
        let mut scanned = Scan::EMPTY;
        if !scan::scan_into(text, &mut scanned) {
            return false;
        }
        let (words, template) = scan::words(text, template);
        let bare = bare(generic, &template);
        let new = match plan {
            Of::Query(p) => Of::Query(Arc::new(Cached {
                generic: bare,
                columns: p.columns.clone(),
                sizes: p.sizes.clone(),
            })),
            Of::Prepared(p) => Of::Prepared(Arc::new(p.common(bare))),
        };
        let types = plan.types().map(<[_]>::to_vec);
        let bytes = new.bytes()
            + words.len()
            + template.bytes()
            + size_of::<One>()
            + path_bytes(&key.search_path)
            // The two index nodes.
            + 64;
        let (h, by) = (
            hash(key.common_hash(), scanned.hash, types.as_deref()),
            key.database,
        );
        let is = |o: &One| {
            o.types == types
                && o.key.is_alike(key)
                && o.words == words
                && o.template.lits == template.lits
        };
        // Others make way only for what is let in.
        let limits = (self.room.limit / SHARE, owed);
        let place = |kept: &Kept| kept.place((h, is), &new, (by, bytes), limits);
        match place(&self.read()) {
            Place::There => return true,
            Place::None => return false,
            Place::Free | Place::Of(_) => {}
        }
        if !self.room.take(bytes) {
            return false;
        }
        let mut kept = self.write();
        let instead = match place(&kept) {
            Place::Of(id) => Some(id),
            Place::Free => None,
            there => {
                self.room.held.fetch_sub(bytes, Relaxed);
                return matches!(there, Place::There);
            }
        };
        if let Some(id) = instead {
            kept.remove(id, &self.room.held);
        }
        let id = self.room.next.fetch_add(1, Relaxed);
        kept.held += bytes;
        *kept.brought.entry(by).or_default() += bytes;
        kept.by_words.insert((h, id));
        let key = CacheKey {
            database: 0,
            catalog_version: 0,
            ..key.clone()
        };
        let one = One {
            key,
            types,
            words,
            template,
            plan: new,
            hash: h,
            by,
            bytes,
            used: AtomicBool::new(true),
        };
        kept.all.insert(id, Box::new(one));
        true
    }
}

impl Drop for Common {
    fn drop(&mut self) {
        let kept = self.kept.get_mut().unwrap_or_else(PoisonError::into_inner);
        self.room.held.fetch_sub(kept.held, Relaxed);
    }
}

#[cfg(test)]
#[path = "common_tests.rs"]
mod tests;
