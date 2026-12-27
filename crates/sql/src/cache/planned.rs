//! A query's plan, from the cache or made, and made again by what its runs counted.

use std::sync::Arc;

use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;

use super::common::{Asked, Common, Hold};
use super::scan::{self, Scan};
use super::{CacheKey, Cached, Found, Hit, Of, PlanCache, normalise, text_hash, value};
use crate::bind::Settings;
use crate::catalog::Catalog;
use crate::error::SqlResult;
use crate::feedback::{Apart, History, Learn, Learner, Next, Owed};
use crate::plan::{Generic, PlanSettings, plan_for};
use crate::{Bound, bind_simple};

/// What to do with the cache once it is locked.
pub(super) type OnCache<'a> = &'a mut dyn FnMut(&mut PlanCache);

/// The values of the slots of `plan` that the literals `at` of `text` supply, in the order in which a fresh plan
/// converts them.
pub(super) fn read(
    plan: &Generic,
    at: &[u32],
    (text, scan): (&str, &Scan),
    env: &Env<'_>,
) -> SqlResult<Vec<Datum>> {
    let one = |(slot, at): (&crate::plan::Slot, &u32)| {
        let l = &scan.lits()[*at as usize];
        let v = value(&text[l.start as usize..l.end as usize], l.class);
        slot.read(&v, env, text, l.start)
    };
    plan.slots.iter().zip(at).map(one).collect()
}

/// The common plan `plan` as one of a database's own for `text`, which learns from here on as `learn` says.
pub(super) fn own(
    plan: &Generic,
    at: &[u32],
    (text, scan): (&str, &Scan),
    learn: Arc<Learn>,
) -> Generic {
    let mut plan = plan.clone();
    for (slot, at) in plan.slots.iter_mut().zip(at) {
        let l = &scan.lits()[*at as usize];
        slot.value = value(&text[l.start as usize..l.end as usize], l.class);
        slot.loc = l.start;
    }
    plan.learn = Some(learn);
    plan
}

/// Whose a common plan is that a query runs with.
pub(super) struct Lent {
    id: u64,
    history: Arc<History>,
    owed: Owed,
}

impl Lent {
    pub(super) fn learner(&self, learn: &Arc<Learn>) -> Learner {
        if let Some(learned) = self.owed.of(self.id) {
            return Learner::own(&learned);
        }
        let (history, owed) = (Arc::clone(&self.history), self.owed.clone());
        Learner::common(learn, history, owed, self.id)
    }
}

/// A run of the common plan `found` with `params`, for the database of `catalog`.
fn lent(found: Hold<Cached>, params: Vec<Datum>, owed: Owed, catalog: &dyn Catalog) -> Hit {
    let learns = found.plan.generic.learn.is_some();
    let history = learns.then(|| catalog.history()).flatten();
    Hit {
        plan: found.plan,
        params,
        lent: Some(Lent {
            id: found.id,
            history: history.unwrap_or_default(),
            owed,
        }),
    }
}

/// [`PlanCache::plan`] on the cache that `with` gives to what it is called with.
pub(super) fn plan_in(
    with: &mut dyn FnMut(OnCache<'_>),
    common: Option<&Common>,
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
    let common_hash = key.common_hash();
    let kh = key.hash_after(common_hash);
    let hashes = (kh, text_hash(text, kh));
    // With `standard_conforming_strings` off a string reads backslash escapes, which the
    // scanner does not model: such a text is cached by its exact text alone.
    let mut sc = Scan::EMPTY;
    let scanned =
        (key.standard_conforming_strings && scan::scan_into(text, &mut sc)).then_some(&sc);
    let (mut hit, mut owed): (Option<Found>, _) = (None, Owed::default());
    // The common plan that another is made after.
    let mut after = None;
    with(&mut |cache| {
        hit = cache.lookup(key, hashes, text, scanned);
        match &hit {
            Some((plan, _)) => {
                cache.hits += 1;
                let learn = plan.generic.learn.as_ref();
                if let Some(common) = common.filter(|_| learn.is_some_and(|l| l.is_ready())) {
                    cache.hand_over(plan, common);
                }
            }
            None => {
                cache.misses += 1;
                owed = cache.owed.clone();
            }
        }
    });
    // The catalog may have to ask others for its tables' sizes: not while the cache is locked.
    if let Some((plan, _)) = &hit
        && plan.sizes.have_changed(catalog)
    {
        with(&mut |cache| _ = cache.forget(plan));
        hit = None;
    }
    let asked = scanned.map(|scan| Asked {
        key,
        hash: common_hash,
        text,
        scan,
        types: None,
    });
    if hit.is_none()
        && let (Some(common), Some(asked)) = (common, asked)
        && let Some(found) = common.query(asked, catalog)
    {
        let params = read(&found.plan.generic, &found.slots, (text, &sc), env)?;
        let learns = found.plan.generic.learn.is_some();
        let learned = learns.then(|| owed.of(found.id)).flatten();
        let next = learned.as_ref().map_or(Next::Stay, |l| l.next(&params));
        let (Some(learned), Next::Again | Next::Apart(_)) = (learned, &next) else {
            return Ok(lent(found, params, owed, catalog));
        };
        // Another is to be made after it as after one of the database's own.
        let plan = Arc::new(Cached {
            generic: own(&found.plan.generic, &found.slots, (text, &sc), learned),
            columns: found.plan.columns.clone(),
            sizes: found.plan.sizes.clone(),
        });
        after = Some((found.id, next));
        hit = Some((plan, None));
    }
    if let Some((plan, at)) = hit {
        let params = match &at {
            None => convert(&plan, env, text)?,
            Some(at) => read(&plan.generic, at, (text, &sc), env)?,
        };
        let learn = plan.generic.learn.as_ref();
        let (after, next) = match after {
            Some((id, next)) => (Some(id), next),
            None => (None, learn.map_or(Next::Stay, |l| l.next(&params))),
        };
        let apart = match next {
            Next::Stay => return Ok(Hit::own(plan, params)),
            Next::Back(mut before, apart) => {
                before.slots.clone_from(&plan.generic.slots);
                // For these constants alone it is a plan of this text.
                for (slot, at) in before.slots.iter_mut().zip(at.iter().flat_map(|at| &**at)) {
                    let l = &sc.lits()[*at as usize];
                    if apart.is_some() {
                        slot.value = value(&text[l.start as usize..l.end as usize], l.class);
                        slot.loc = l.start;
                    }
                }
                let before = Arc::new(Cached {
                    generic: *before,
                    columns: plan.columns.clone(),
                    sizes: plan.sizes.clone(),
                });
                with(&mut |cache| match &apart {
                    None => cache.put(&plan, Arc::clone(&before)),
                    Some(a) => {
                        let (new, beside) = (Arc::clone(&before), Some((&plan, a)));
                        cache.insert(key, hashes, text, scanned, new, (beside, false));
                    }
                });
                return Ok(Hit::own(before, params));
            }
            Next::Again => None,
            Next::Apart(a) => Some(a),
        };
        let mut bound = bind_simple(catalog, settings, text)?;
        bound.measure(catalog);
        let new = prepare(bound, &key.plan, env, Some((&plan, apart.as_ref())))?;
        with(&mut |cache| {
            let beside = apart.as_ref().map(|a| (&plan, a));
            let pins = match beside {
                Some(_) => None,
                None => cache.pins(&plan),
            };
            let aparts = beside.is_none() && cache.forget(&plan);
            if let (None, Some(id), Some(scan)) = (beside, after, scanned) {
                cache.forget_aparts(key, kh, text, scan);
                owed.forget(id);
            }
            let beside = beside.or(pins.as_ref().map(|a| (&plan, a)));
            cache.insert(
                key,
                hashes,
                text,
                scanned,
                Arc::clone(&new),
                (beside, aparts),
            );
        });
        let params = convert(&new, env, text)?;
        return Ok(Hit::own(new, params));
    }
    let mut bound = bind_simple(catalog, settings, text)?;
    bound.measure(catalog);
    let plan = prepare(bound, &key.plan, env, None)?;
    let params = convert(&plan, env, text)?;
    // A plan that others can use is theirs too.
    let template = scanned.filter(|_| common.is_some());
    let template = template.and_then(|s| normalise(text, s, &plan.generic));
    let is_common = common.zip(template).is_some_and(|(common, template)| {
        let plan = Of::Query(Arc::clone(&plan));
        common.offer(key, (text, &template), &plan, None)
    });
    // It is told of its run as every other that is to use it.
    if is_common
        && let (Some(common), Some(asked)) = (common, asked)
        && let Some(found) = common.query(asked, catalog)
    {
        return Ok(lent(found, params, owed, catalog));
    }
    if !is_common {
        with(&mut |cache| {
            cache.insert(key, hashes, text, scanned, Arc::clone(&plan), (None, false));
        });
    }
    Ok(Hit::own(plan, params))
}

/// The plan for `bound`, generic over its slots; made after another for the same text, or for some constants of it alone.
fn prepare(
    bound: Bound,
    settings: &PlanSettings,
    env: &Env<'_>,
    after: Option<(&Arc<Cached>, Option<&Apart>)>,
) -> SqlResult<Arc<Cached>> {
    let columns = bound.columns().into_iter().cloned().collect();
    let sizes = bound.sizes.clone();
    let mut generic = plan_for(bound, settings, env)?;
    if let (Some((old, apart)), Some(learn)) = (after, &mut generic.learn) {
        let learn = Arc::get_mut(learn);
        generic.bytes += learn.map_or(0, |l| l.follow(&old.generic, apart));
    }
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
