//! The plan cache (OQ-52): plans generic over their literals, found first by the statement's
//! exact text and then by its text with the literals normalised to their value classes, under
//! a key of everything else a plan depends on. Bounded in bytes; one cache serves one database.

mod prepared;
mod scan;
mod shared;

use prepared::Planned;
pub use prepared::Prepared;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;

use crate::bind::Settings;
use crate::catalog::Catalog;
use crate::error::SqlResult;
use crate::ir::Value;
use crate::plan::{Generic, PlanSettings, Sizes, plan_generic};
use crate::{Bound, OutputColumn, bind_simple};
use scan::{Class, Role, Scan, Template};

/// Everything besides the text that a plan depends on: no lookup returns an entry built under
/// another key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheKey {
    /// The database.
    pub database: u64,
    /// The catalog version the plan was built under.
    pub catalog_version: u64,
    /// `search_path`, schemas in order.
    pub search_path: Vec<String>,
    /// The role names resolve and permissions check as.
    pub role: u64,
    /// `row_security`.
    pub row_security: bool,
    /// `standard_conforming_strings`.
    pub standard_conforming_strings: bool,
    /// The planner settings.
    pub plan: PlanSettings,
}

impl CacheKey {
    fn hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        eat(&self.database.to_le_bytes());
        eat(&self.catalog_version.to_le_bytes());
        eat(&self.role.to_le_bytes());
        for s in &self.search_path {
            eat(s.as_bytes());
            eat(&[0]);
        }
        eat(&[
            u8::from(self.row_security),
            u8::from(self.standard_conforming_strings),
            u8::from(self.plan.indexscan),
            u8::from(self.plan.seqscan),
            u8::from(self.plan.hashjoin),
            u8::from(self.plan.nestloop),
        ]);
        h
    }
}

/// A cached statement: its plan, generic over its slots, and what describe reports.
#[derive(Debug)]
pub struct Cached {
    /// The plan and its slots.
    pub generic: Generic,
    /// The result columns.
    pub columns: Vec<OutputColumn>,
    /// What the order of its joins was chosen by.
    sizes: Sizes,
}

/// A lookup's answer: the statement's plan and its slot values, converted for this execution.
pub struct Hit {
    /// The plan.
    pub plan: Arc<Cached>,
    /// The parameters to run it with: the statement's own (none for a simple query) and then
    /// one per slot.
    pub params: Vec<Datum>,
}

/// What an entry is the plan of. Neither kind of statement is answered with the other's.
enum Of {
    /// A simple query.
    Query(Arc<Cached>),
    /// A statement prepared for parameters of the types it says.
    Prepared(Arc<Planned>),
}

/// A plan found, and which literal of the text supplies each of its slots; none if the text is the
/// one it was planned from.
type Found = (Arc<Cached>, Option<Arc<[u32]>>);

struct Entry {
    key: CacheKey,
    plan: Of,
    /// The text it was planned from (its slot values there are the plan's slots' own).
    text: String,
    /// The normalised text, when every slot is a literal the scanner found; literals that are
    /// not slots are pinned to their text.
    template: Option<Template>,
    /// The hash that `by_text` lists the entry by.
    text_hash: u64,
    /// The template's hash under the key, as `by_template` lists the entry.
    template_hash: Option<u64>,
    bytes: usize,
    used: bool,
}

/// A byte-bounded plan cache for one database.
pub struct PlanCache {
    budget: usize,
    held: usize,
    next: u64,
    /// Boxed: a B-tree node holds eleven, and moves them as it splits.
    entries: BTreeMap<u64, Box<Entry>>,
    /// Entry ids by (text hash, id) and by (template hash, id): no list per hash to allocate.
    by_text: BTreeSet<(u64, u64)>,
    by_template: BTreeSet<(u64, u64)>,
    hand: u64,
    hits: u64,
    misses: u64,
}

fn text_hash(text: &str, key: u64) -> u64 {
    let mut h = key;
    for &b in text.as_bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// A literal's value as the binder reads it.
fn value(text: &str, class: Class) -> Value {
    match class {
        Class::Int4 | Class::Int8 => text
            .parse()
            .map_or_else(|_| Value::Numeric(text.into()), Value::Int),
        Class::Numeric => Value::Numeric(text.into()),
        Class::Str => Value::Str(scan::unquote(text)),
    }
}

impl PlanCache {
    /// An empty cache holding at most `budget` bytes of plans.
    pub fn new(budget: usize) -> PlanCache {
        PlanCache {
            budget,
            held: 0,
            next: 0,
            entries: BTreeMap::new(),
            by_text: BTreeSet::new(),
            by_template: BTreeSet::new(),
            hand: 0,
            hits: 0,
            misses: 0,
        }
    }

    /// Bytes held.
    pub fn held(&self) -> usize {
        self.held
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache holds nothing.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Lookups answered and missed so far.
    pub fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    /// The plan for `text` under `key`, from the cache or planned and cached, with its
    /// parameters converted under `env` (`env.params` are ignored: a simple query has none).
    pub fn plan(
        &mut self,
        catalog: &dyn Catalog,
        settings: &Settings,
        key: &CacheKey,
        text: &str,
        env: &Env<'_>,
    ) -> SqlResult<Hit> {
        plan_in(&mut |f| f(self), catalog, settings, key, text, env)
    }

    /// The same from a cache that sessions share, which is locked for the lookup and for the
    /// insertion alone: a statement that takes long to plan keeps no other session waiting. Two
    /// sessions that miss at once both plan.
    pub fn plan_shared(
        cache: &Mutex<PlanCache>,
        catalog: &dyn Catalog,
        settings: &Settings,
        key: &CacheKey,
        text: &str,
        env: &Env<'_>,
    ) -> SqlResult<Hit> {
        let mut with = |f: &mut dyn FnMut(&mut PlanCache)| {
            f(&mut cache.lock().unwrap_or_else(PoisonError::into_inner));
        };
        plan_in(&mut with, catalog, settings, key, text, env)
    }

    fn lookup(
        &mut self,
        key: &CacheKey,
        (kh, th): (u64, u64),
        text: &str,
        scanned: Option<&scan::Scan>,
    ) -> Option<Found> {
        for (_, id) in self.by_text.range((th, 0)..=(th, u64::MAX)) {
            let e = self.entries.get_mut(id)?;
            if let Of::Query(plan) = &e.plan
                && e.text == text
                && e.key == *key
            {
                e.used = true;
                return Some((Arc::clone(plan), None));
            }
        }
        let scan = scanned?;
        let h = scan.hash ^ kh;
        for (_, id) in self.by_template.range((h, 0)..=(h, u64::MAX)) {
            let e = self.entries.get_mut(id)?;
            let (Of::Query(plan), Some(template)) = (&e.plan, &e.template) else {
                continue;
            };
            if e.key != *key || !scan::matches(text, scan, &e.text, template) {
                continue;
            }
            let mut pairs = scan.lits().iter().zip(&template.lits);
            if pairs.any(|(l, (m, r))| {
                *r == Role::Pinned
                    && text[l.start as usize..l.end as usize]
                        != e.text[m.start as usize..m.end as usize]
            }) {
                continue;
            }
            e.used = true;
            return Some((Arc::clone(plan), Some(Arc::clone(&template.slots))));
        }
        None
    }

    fn insert(
        &mut self,
        key: &CacheKey,
        (kh, th): (u64, u64),
        text: &str,
        scanned: Option<&scan::Scan>,
        plan: Arc<Cached>,
    ) {
        // Another session may have planned it meanwhile.
        let same = self.by_text.range((th, 0)..=(th, u64::MAX));
        let mut same = same.filter_map(|(_, id)| self.entries.get(id));
        if same.any(|e| matches!(e.plan, Of::Query(_)) && e.text == text && e.key == *key) {
            return;
        }
        let template = scanned.and_then(|s| normalise(text, s, &plan));
        let bytes = template.as_ref().map_or(0, Template::bytes)
            + plan.generic.bytes
            + plan.sizes.bytes()
            + plan
                .generic
                .slots
                .iter()
                .map(|s| value_bytes(&s.value))
                .sum::<usize>()
            + plan
                .columns
                .iter()
                .map(|c| std::mem::size_of_val(c) + c.name.len())
                .sum::<usize>();
        let template_hash = scanned.filter(|_| template.is_some()).map(|s| s.hash ^ kh);
        self.add(Entry {
            key: key.clone(),
            plan: Of::Query(plan),
            text: text.to_string(),
            template,
            text_hash: th,
            template_hash,
            bytes,
            used: false,
        });
    }

    /// Lists `entry`, whose `bytes` are its plan's alone, if there can be room for it.
    fn add(&mut self, mut entry: Entry) {
        entry.bytes += entry.text.len()
            + std::mem::size_of::<Entry>()
            + path_bytes(&entry.key.search_path)
            // The two index nodes.
            + 64;
        let bytes = entry.bytes;
        if bytes > self.budget {
            return;
        }
        while self.held + bytes > self.budget && !self.entries.is_empty() {
            self.evict_one();
        }
        let id = self.next;
        self.next += 1;
        self.by_text.insert((entry.text_hash, id));
        if let Some(h) = entry.template_hash {
            self.by_template.insert((h, id));
        }
        self.held += bytes;
        self.entries.insert(id, Box::new(entry));
    }

    /// Evicts one entry by the clock: the first after the hand not used since the hand passed.
    fn evict_one(&mut self) {
        loop {
            let id = match self.entries.range(self.hand..).next() {
                Some((&id, _)) => id,
                None => match self.entries.keys().next() {
                    Some(&id) => id,
                    None => return,
                },
            };
            self.hand = id + 1;
            let e = self.entries.get_mut(&id).expect("listed");
            if e.used {
                e.used = false;
                continue;
            }
            return self.remove(id);
        }
    }

    fn remove(&mut self, id: u64) {
        let Some(e) = self.entries.remove(&id) else {
            return;
        };
        self.held -= e.bytes;
        self.by_text.remove(&(e.text_hash, id));
        if let Some(h) = e.template_hash {
            self.by_template.remove(&(h, id));
        }
    }

    /// Drops the entry of `plan`, which is made again.
    fn forget(&mut self, plan: &Arc<Cached>) {
        let is = |e: &Entry| matches!(&e.plan, Of::Query(p) if Arc::ptr_eq(p, plan));
        let found = self.entries.iter().find(|(_, e)| is(e)).map(|(id, _)| *id);
        found.into_iter().for_each(|id| self.remove(id));
    }
}

/// What to do with the cache once it is locked.
type OnCache<'a> = &'a mut dyn FnMut(&mut PlanCache);

/// [`PlanCache::plan`] on the cache that `with` gives to what it is called with.
fn plan_in(
    with: &mut dyn FnMut(OnCache<'_>),
    catalog: &dyn Catalog,
    settings: &Settings,
    key: &CacheKey,
    text: &str,
    env: &Env<'_>,
) -> SqlResult<Hit> {
    if key.catalog_version != catalog.version()
        || key.search_path != settings.search_path
        || key.standard_conforming_strings != settings.standard_conforming_strings
    {
        return Err(crate::SqlError::internal(
            "the cache key disagrees with the session",
        ));
    }
    let kh = key.hash();
    let hashes = (kh, text_hash(text, kh));
    // With `standard_conforming_strings` off a string reads backslash escapes, which the
    // scanner does not model: such a text is cached by its exact text alone.
    let mut sc = Scan::EMPTY;
    let scanned =
        (key.standard_conforming_strings && scan::scan_into(text, &mut sc)).then_some(&sc);
    let mut hit = None;
    with(&mut |cache| {
        hit = cache.lookup(key, hashes, text, scanned);
        match hit {
            Some(_) => cache.hits += 1,
            None => cache.misses += 1,
        }
    });
    // The catalog may have to ask others for its tables' sizes: not while the cache is locked.
    if let Some((plan, _)) = &hit
        && plan.sizes.have_changed(catalog)
    {
        with(&mut |cache| cache.forget(plan));
        hit = None;
    }
    if let Some((plan, slots)) = hit {
        let params = match slots {
            None => convert(&plan, env, text)?,
            // Converted in slot order, as a fresh plan converts them.
            Some(at) => plan
                .generic
                .slots
                .iter()
                .zip(&*at)
                .map(|(slot, at)| {
                    let l = &sc.lits()[*at as usize];
                    let v = value(&text[l.start as usize..l.end as usize], l.class);
                    slot.read(&v, env, text, l.start)
                })
                .collect::<SqlResult<_>>()?,
        };
        return Ok(Hit { plan, params });
    }
    let mut bound = bind_simple(catalog, settings, text)?;
    bound.measure(catalog);
    let plan = prepare(bound, &key.plan)?;
    let params = convert(&plan, env, text)?;
    with(&mut |cache| cache.insert(key, hashes, text, scanned, Arc::clone(&plan)));
    Ok(Hit { plan, params })
}

/// What a `search_path` holds on the heap.
pub fn path_bytes(path: &[String]) -> usize {
    path.iter()
        .map(|s| size_of::<String>() + 16 + s.len())
        .sum()
}

/// What `v` holds, inline and on the heap.
fn value_bytes(v: &Value) -> usize {
    std::mem::size_of::<Value>()
        + match v {
            Value::Numeric(s) | Value::Str(s) => s.len(),
            _ => 0,
        }
}

/// The plan for `bound`, generic over its slots.
fn prepare(bound: Bound, settings: &PlanSettings) -> SqlResult<Arc<Cached>> {
    let columns = bound.columns().into_iter().cloned().collect();
    let sizes = bound.sizes.clone();
    let generic = plan_generic(bound, settings)?;
    Ok(Arc::new(Cached {
        generic,
        columns,
        sizes,
    }))
}

/// The plan's slot values, as its `text` read them, converted under `env`.
fn convert(plan: &Cached, env: &Env<'_>, text: &str) -> SqlResult<Vec<Datum>> {
    plan.generic.values(env, text)
}

/// The template tier's entry for `text`: every slot must start at a literal the scanner found
/// with the value the binder read; the scanner's other literals are pinned.
fn normalise(text: &str, scan: &Scan, plan: &Cached) -> Option<Template> {
    let mut template = Template::new(scan);
    let mut slots = Vec::with_capacity(plan.generic.slots.len());
    for s in &plan.generic.slots {
        // Slots are one per literal location (the planner merges repeats), so no literal
        // is found twice.
        let at = template.lits.binary_search_by_key(&s.loc, |(l, _)| l.start);
        let at = at.ok()?;
        let (l, role) = &mut template.lits[at];
        if value(&text[l.start as usize..l.end as usize], l.class) != s.value {
            return None;
        }
        *role = Role::Slot;
        slots.push(u32::try_from(at).ok()?);
    }
    template.slots = slots.into();
    Some(template)
}

#[cfg(test)]
mod sizes_tests;
#[cfg(test)]
mod tests;
