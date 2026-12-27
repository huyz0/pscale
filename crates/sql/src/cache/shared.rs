//! Prepared statements that sessions share: a driver that keeps none sends `Parse` with the same
//! text before each run, and every session of an application prepares the same ones. A text found
//! here is neither parsed, bound nor planned again; its literals are read again, as the session's
//! settings and clock may read them otherwise.

use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::scalar::eval::Env;

use super::common::{Asked, Common, Hold};
use super::prepared::Planned;
use super::scan::{self, Scan};
use super::{CacheKey, Entry, Of, PlanCache, Prepared, normalise, text_hash};
use crate::catalog::Catalog;
use crate::error::SqlResult;
use crate::feedback::Owed;
use crate::types::SqlType;

/// A hash of a prepared statement's text, the types of its parameters and `key`.
fn prepared_hash(key: &CacheKey, text: &str, types: &[SqlType]) -> u64 {
    let mut h = !key.hash();
    for t in types {
        h = (h ^ u64::from(t.oid)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    text_hash(text, h)
}

/// A statement that a session prepared, for another to prepare.
pub struct Shared {
    planned: Arc<Planned>,
    version: u64,
}

impl Shared {
    /// The statement prepared, its literals read under `env`.
    pub fn prepare(self, env: &Env<'_>) -> SqlResult<Prepared> {
        Prepared::of(self.planned, self.version, env)
    }
}

/// A statement whose plan databases have in common, as a session's `text` asks for it.
#[derive(Clone, Copy)]
struct Words<'a> {
    key: &'a CacheKey,
    text: &'a str,
    types: &'a [SqlType],
}

impl Words<'_> {
    fn find(&self, common: &Common, catalog: Option<&dyn Catalog>) -> Option<Hold<Planned>> {
        let mut scan = Scan::EMPTY;
        if !self.key.standard_conforming_strings || !scan::scan_into(self.text, &mut scan) {
            return None;
        }
        let asked = Asked {
            key: self.key,
            hash: self.key.common_hash(),
            text: self.text,
            scan: &scan,
            types: Some(self.types),
        };
        common.prepared(asked, catalog)
    }
}

impl Common {
    /// Whether it has a plan of the statement `text` for parameters of `types`, for tables of whatever size.
    pub fn has_prepared(&self, key: &CacheKey, text: &str, types: &[SqlType]) -> bool {
        Words { key, text, types }.find(self, None).is_some()
    }

    /// The statement `text` for parameters of `types`, with the plan that is here for tables of the sizes that `catalog`
    /// tells. Its literals are read under `env`. If the database, whose own `plans` are, found that the plan is not one
    /// for it, another is made before the first run, and other texts of the statement don't get it at all.
    pub fn prepare(
        &self,
        (key, text, types): (&CacheKey, &str, &[SqlType]),
        plans: &Mutex<PlanCache>,
        catalog: &dyn Catalog,
        env: &Env<'_>,
    ) -> SqlResult<Option<Prepared>> {
        let Some(found) = (Words { key, text, types }).find(self, Some(catalog)) else {
            return Ok(None);
        };
        Prepared::lent((found, owed(plans)), text, catalog, env)
    }

    /// Offers it the plan of `prepared`, planned under `key` by the database whose own `plans` are: true if it has one
    /// of that statement now which is for that database too.
    pub fn keep_prepared(
        &self,
        key: &CacheKey,
        prepared: &Prepared,
        plans: &Mutex<PlanCache>,
    ) -> bool {
        prepared.is_lent()
            || is_under(prepared, key)
                && self.offer_planned(key, &prepared.planned, Some(&owed(plans)))
    }

    fn offer_planned(&self, key: &CacheKey, planned: &Arc<Planned>, owed: Option<&Owed>) -> bool {
        let mut scan = Scan::EMPTY;
        let text = &planned.text;
        if !key.standard_conforming_strings || !scan::scan_into(text, &mut scan) {
            return false;
        }
        let plan = planned.plan.as_ref().ok();
        let template = plan.and_then(|p| normalise(text, &scan, p));
        template.is_some_and(|t| {
            let plan = Of::Prepared(Arc::clone(planned));
            self.offer(key, (text, &t), &plan, owed)
        })
    }
}

/// What the database of `plans` learned of common ones.
fn owed(plans: &Mutex<PlanCache>) -> Owed {
    let plans = plans.lock().unwrap_or_else(PoisonError::into_inner);
    plans.owed.clone()
}

/// Whether `prepared` has a plan that was made under `key`. One whose folding fails is planned again, as it fails.
fn is_under(prepared: &Prepared, key: &CacheKey) -> bool {
    let planned = &prepared.planned;
    planned.plan.is_ok()
        && planned.plan_settings == key.plan
        && prepared.version() == key.catalog_version
}

impl PlanCache {
    /// Gives the plan of the statement `text`, which its runs have settled, to `common` in place of having it, if
    /// that takes it.
    pub fn hand_over_prepared(
        &mut self,
        common: &Common,
        key: &CacheKey,
        text: &str,
        types: &[SqlType],
    ) {
        let Some(id) = self.id_of(key, text, types) else {
            return;
        };
        if let Some(e) = self.entries.get(&id)
            && let Of::Prepared(p) = &e.plan
            && p.learn().is_some_and(|l| l.is_ready())
            && common.offer_planned(key, p, None)
        {
            self.remove(id);
        }
    }

    /// The statement `text` for parameters of `types`, as some session prepared it under `key`.
    pub fn prepared(&mut self, key: &CacheKey, text: &str, types: &[SqlType]) -> Option<Shared> {
        let found = self.find_prepared(key, text, types);
        match found {
            Some(_) => self.hits += 1,
            None => self.misses += 1,
        }
        let version = key.catalog_version;
        found.map(|planned| Shared { planned, version })
    }

    fn find_prepared(
        &mut self,
        key: &CacheKey,
        text: &str,
        types: &[SqlType],
    ) -> Option<Arc<Planned>> {
        let id = self.id_of(key, text, types)?;
        let e = self.entries.get_mut(&id)?;
        e.used = true;
        match &e.plan {
            Of::Prepared(p) => Some(Arc::clone(p)),
            Of::Query(_) => None,
        }
    }

    fn id_of(&self, key: &CacheKey, text: &str, types: &[SqlType]) -> Option<u64> {
        let h = prepared_hash(key, text, types);
        let mut ids = self
            .by_text
            .range((h, 0)..=(h, u64::MAX))
            .map(|(_, id)| *id);
        ids.find(|id| {
            self.entries.get(id).is_some_and(|e| {
                matches!(&e.plan, Of::Prepared(p) if p.param_types == types)
                    && e.text == text
                    && e.key == *key
            })
        })
    }

    /// Keeps `prepared`, planned under `key`, for the sessions that prepare its text again.
    pub fn keep_prepared(&mut self, key: &CacheKey, prepared: &Prepared) {
        let planned = &prepared.planned;
        if prepared.is_lent() || !is_under(prepared, key) {
            return;
        }
        let (text, types) = (&planned.text, &planned.param_types);
        // One that is there was made for tables of other sizes, or by another session just now.
        if let Some(id) = self.id_of(key, text, types) {
            self.remove(id);
        }
        self.add(Entry {
            key: key.clone(),
            plan: Of::Prepared(Arc::clone(planned)),
            text: text.clone(),
            template: None,
            text_hash: prepared_hash(key, text, types),
            template_hash: None,
            bytes: planned.bytes(),
            used: false,
            apart: 0,
            aparts: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use pscale_exec::types::Datum;

    use super::*;
    use crate::MemCatalog;
    use crate::bind::Settings;
    use crate::catalog::Catalog;
    use crate::plan::PlanSettings;
    use crate::types::{INT4, INT8};

    fn catalog() -> MemCatalog {
        let mut c = MemCatalog::new();
        c.apply_ddl("create table t (a int4, d date)").expect("ddl");
        c
    }

    fn key(c: &MemCatalog) -> CacheKey {
        CacheKey {
            database: 1,
            catalog_version: c.version(),
            search_path: Settings::default().search_path,
            role: 1,
            row_security: true,
            standard_conforming_strings: true,
            plan: PlanSettings::default(),
        }
    }

    fn new(c: &MemCatalog, sql: &str, types: &[SqlType]) -> Prepared {
        let (s, p) = (Settings::default(), PlanSettings::default());
        Prepared::new(c, &s, &p, sql, types, &Env::default()).expect("prepares")
    }

    #[test]
    fn a_text_is_found_under_the_types_and_the_key_it_was_kept_with() {
        let (c, sql) = (catalog(), "select a from t where a = $1");
        let (int4, int8) = (SqlType::new(INT4), SqlType::new(INT8));
        let mut cache = PlanCache::new(1 << 20);
        let k = key(&c);
        assert!(cache.prepared(&k, sql, &[]).is_none());
        let p = new(&c, sql, &[]);
        cache.keep_prepared(&k, &p);
        cache.keep_prepared(&k, &p);
        assert_eq!((cache.len(), cache.stats()), (1, (0, 1)));
        let again = cache.prepared(&k, sql, &[]).expect("kept");
        let again = again.prepare(&Env::default()).expect("prepares");
        assert!(Arc::ptr_eq(&again.planned, &p.planned));
        assert_eq!(
            (again.version(), again.params()),
            (c.version(), &[int4][..])
        );
        assert_eq!(cache.stats(), (1, 1));
        // Other types, another text and another key are other statements.
        assert!(cache.prepared(&k, sql, &[int8]).is_none());
        cache.keep_prepared(&k, &new(&c, sql, &[int8]));
        let wide = cache.prepared(&k, sql, &[int8]).expect("kept");
        assert_eq!(wide.planned.param_types, [int8]);
        assert!(cache.prepared(&k, "select a from t", &[]).is_none());
        let later = CacheKey {
            catalog_version: k.catalog_version + 1,
            ..k.clone()
        };
        assert!(cache.prepared(&later, sql, &[]).is_none());
        // Planned under another version than the key says: not kept.
        cache.keep_prepared(&later, &p);
        assert!(cache.prepared(&later, sql, &[]).is_none());
    }

    #[test]
    fn a_simple_query_and_a_prepared_one_are_not_taken_for_each_other() {
        let (c, sql) = (catalog(), "select a from t where a = 5");
        let (mut cache, k) = (PlanCache::new(1 << 20), key(&c));
        cache.keep_prepared(&k, &new(&c, sql, &[]));
        let mut plan = |sql: &str| {
            let hit = cache.plan(&c, &Settings::default(), &k, sql, &Env::default());
            hit.expect("plans").params
        };
        assert_eq!(plan(sql), [Datum::Int4(5)]);
        assert_eq!(plan("select a from t where a = 6"), [Datum::Int4(6)]);
        assert_eq!((cache.len(), cache.stats()), (2, (1, 1)));
        assert!(cache.prepared(&k, sql, &[]).is_some());
    }

    #[test]
    fn literals_are_read_again_and_a_failing_constant_is_not_kept() {
        use pscale_exec::scalar::datetime::{DateOrder, DateStyle};
        let c = catalog();
        let (mut cache, k) = (PlanCache::new(1 << 20), key(&c));
        let sql = "select a from t where d = '01/02/2020'";
        cache.keep_prepared(&k, &new(&c, sql, &[]));
        let style = |order| DateStyle {
            order,
            ..DateStyle::default()
        };
        let mut read = |order| {
            let env = Env {
                style: &style(order).into(),
                ..Env::default()
            };
            let p = cache.prepared(&k, sql, &[]).expect("kept");
            p.prepare(&env)
                .map(|p| p.program().expect("a plan").1.to_vec())
        };
        assert_eq!(read(DateOrder::Mdy), Ok(vec![Datum::Date(7_306)]));
        assert_eq!(read(DateOrder::Dmy), Ok(vec![Datum::Date(7_336)]));
        let sql = "select a from t where d = '13/14/2020'";
        let e = Prepared::new(
            &c,
            &Settings::default(),
            &PlanSettings::default(),
            sql,
            &[],
            &Env::default(),
        );
        assert_eq!(e.expect_err("no such month").code.as_str(), "22008");
        let sql = "select 1/0 from t group by 1/0";
        let p = new(&c, sql, &[]);
        assert!(p.program().is_err());
        cache.keep_prepared(&k, &p);
        assert!(cache.prepared(&k, sql, &[]).is_none());
    }

    #[test]
    fn it_is_evicted_as_the_others_are() {
        let c = catalog();
        let k = key(&c);
        let text = |n: usize| format!("select a + {n} from t where a = $1");
        let one = new(&c, &text(0), &[]).planned.bytes();
        let mut cache = PlanCache::new(6 * one);
        for n in 0..50 {
            cache.keep_prepared(&k, &new(&c, &text(n), &[]));
            assert!(cache.held() <= 6 * one);
        }
        assert!((2..=6).contains(&cache.len()), "{}", cache.len());
        assert_eq!(cache.by_text.len(), cache.len());
        assert!(cache.prepared(&k, &text(0), &[]).is_none());
        assert!(cache.prepared(&k, &text(49), &[]).is_some());
    }
}
