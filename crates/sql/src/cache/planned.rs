//! A query's plan, from the cache or made, and made again by what its runs counted.

use std::sync::Arc;

use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;

use super::scan::{self, Scan};
use super::{CacheKey, Cached, Hit, PlanCache, text_hash, value};
use crate::bind::Settings;
use crate::catalog::Catalog;
use crate::error::SqlResult;
use crate::feedback::{Apart, Next};
use crate::plan::{PlanSettings, plan_for};
use crate::{Bound, bind_simple};

/// What to do with the cache once it is locked.
pub(super) type OnCache<'a> = &'a mut dyn FnMut(&mut PlanCache);

/// [`PlanCache::plan`] on the cache that `with` gives to what it is called with.
pub(super) fn plan_in(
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
        with(&mut |cache| _ = cache.forget(plan));
        hit = None;
    }
    if let Some((plan, at)) = hit {
        let params = match &at {
            None => convert(&plan, env, text)?,
            // Converted in slot order, as a fresh plan converts them.
            Some(at) => plan
                .generic
                .slots
                .iter()
                .zip(&**at)
                .map(|(slot, at)| {
                    let l = &sc.lits()[*at as usize];
                    let v = value(&text[l.start as usize..l.end as usize], l.class);
                    slot.read(&v, env, text, l.start)
                })
                .collect::<SqlResult<_>>()?,
        };
        let next = plan.generic.learn.as_ref().map(|l| l.next(&params));
        let apart = match next.unwrap_or(Next::Stay) {
            Next::Stay => return Ok(Hit { plan, params }),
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
                return Ok(Hit {
                    plan: before,
                    params,
                });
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
        return Ok(Hit { plan: new, params });
    }
    let mut bound = bind_simple(catalog, settings, text)?;
    bound.measure(catalog);
    let plan = prepare(bound, &key.plan, env, None)?;
    let params = convert(&plan, env, text)?;
    with(&mut |cache| cache.insert(key, hashes, text, scanned, Arc::clone(&plan), (None, false)));
    Ok(Hit { plan, params })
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
