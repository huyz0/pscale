//! What a plan in the cache makes way for: another for all its constants, one for some of them beside it, or one that
//! databases have in common.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::common::Common;
use super::scan::{self, Role, Scan, Template};
use super::{CacheKey, Cached, Entry, Of, PlanCache};
use crate::feedback::Apart;

impl PlanCache {
    pub(super) fn entry_of(&mut self, plan: &Arc<Cached>) -> Option<&mut Entry> {
        let is = |e: &Entry| matches!(&e.plan, Of::Query(p) if Arc::ptr_eq(p, plan));
        self.entries.values_mut().find(|e| is(e)).map(|e| &mut **e)
    }

    /// Drops the entry of `plan`, which is made again. If it is for any constants, those that some have
    /// beside it go too; if not, tells whether there are any.
    pub(super) fn forget(&mut self, plan: &Arc<Cached>) -> bool {
        let Some(e) = self.entry_of(plan) else {
            return false;
        };
        let (h, th) = (e.template_hash, e.text_hash);
        let (own, aparts) = (e.apart > 0, e.aparts && e.apart == 0);
        let still = own && e.aparts;
        let is = |e: &Entry| matches!(&e.plan, Of::Query(p) if Arc::ptr_eq(p, plan));
        let ids = self.by_text.range((th, 0)..=(th, u64::MAX));
        let others = h.filter(|_| aparts).into_iter();
        let others = others.flat_map(|h| self.by_template.range((h, 0)..=(h, u64::MAX)));
        let all: BTreeSet<u64> = ids.chain(others).map(|(_, id)| *id).collect();
        for id in all {
            if self
                .entries
                .get(&id)
                .is_some_and(|e| is(e) || (aparts && e.apart > 0))
            {
                self.remove(id);
            }
        }
        still
    }

    /// Drops the plans that constants of the statement `text` have for themselves.
    pub(super) fn forget_aparts(&mut self, key: &CacheKey, kh: u64, text: &str, scan: &Scan) {
        let h = scan.hash ^ kh;
        let is = |e: &Entry| {
            let of = |t: &Template| scan::matches(text, scan, &e.text, t);
            e.apart > 0 && e.key == *key && e.template.as_ref().is_some_and(of)
        };
        let ids = self.by_template.range((h, 0)..=(h, u64::MAX));
        let ids = ids.map(|(_, id)| *id);
        let ids: Vec<u64> = ids
            .filter(|id| self.entries.get(id).is_some_and(|e| is(e)))
            .collect();
        ids.into_iter().for_each(|id| self.remove(id));
    }

    /// Gives `plan`, which its runs have settled, to `common` in place of having it, if that takes it.
    pub(super) fn hand_over(&mut self, plan: &Arc<Cached>, common: &Common) {
        let Some(e) = self.entry_of(plan) else { return };
        let Some(template) = &e.template else { return };
        if common.offer(
            &e.key,
            (&e.text, template),
            &Of::Query(Arc::clone(plan)),
            None,
        ) {
            self.forget(plan);
        }
    }

    /// The slots of `plan` whose values are those of its text, if it is for some constants alone.
    pub(super) fn pins(&mut self, plan: &Arc<Cached>) -> Option<Apart> {
        let e = self.entry_of(plan).filter(|e| e.apart > 0)?;
        let t = e.template.as_ref()?;
        let pinned = |(_, at): &(u32, &u32)| t.lits[**at as usize].1 == Role::Pinned;
        let slots = (0..).zip(&*t.slots).filter(pinned);
        Some(Apart::slots(slots.map(|(s, _)| s).collect()))
    }

    /// Puts `new` in the place of `old`, for the same text and constants.
    pub(super) fn put(&mut self, old: &Arc<Cached>, new: Arc<Cached>) {
        if let Some(e) = self.entry_of(old) {
            e.plan = Of::Query(new);
        }
    }
}
