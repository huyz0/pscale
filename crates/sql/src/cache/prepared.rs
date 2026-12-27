//! Prepared statements (extended protocol `Parse`): planned once with their literals converted
//! as Postgres converts them at `Parse`, and replanned, as `RevalidateCachedQuery` does, when
//! a table they read has changed since, or a schema was made, renamed or dropped: Postgres invalidates a plan by the relations it
//! references, so a table created elsewhere, even one that would now shadow a name, leaves it
//! standing. As there, a different `search_path` also replans. A replan whose result row type
//! differs fails with `0A000`.
//!
//! The plan is the cache's: generic over the literals, whose values follow the statement's own
//! parameters. They are read once, when the statement is prepared, under the session's settings
//! then, and a string that its type does not take is that moment's error. An error of folding a
//! constant (`1/0`) is one of planning, which Postgres does at `Bind`: a hoisted constant raises
//! it when the plan runs, any other is kept until the plan is asked for.

use std::sync::{Arc, OnceLock};

use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;

use super::common::Hold;
use super::path_bytes;
use super::planned::{own, read as read_slots};
use super::scan::{self, Scan};
use crate::bind::Settings;
use crate::bind::{Bound, Statement};
use crate::catalog::Catalog;
use crate::catalog::{TableDef, ViewDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::feedback::{History, Learn, Learner, Next, Owed};
use crate::plan::{Generic, PlanSettings, Program, Sizes, lacked, plan_for, tables as read};
use crate::types::SqlType;
use crate::{OutputColumn, bind_sql};

/// The tables `bound` reads or writes, subqueries' included.
fn tables(bound: &Bound) -> Vec<Arc<TableDef>> {
    let mut out: Vec<_> = bound.stmt.table().cloned().into_iter().collect();
    for rel in bound.stmt.sources().into_iter().flatten() {
        read(rel, &mut out);
    }
    out
}

/// What is the same for every session that prepares a text for parameters of the same types.
#[derive(Clone, Debug)]
pub(super) struct Planned {
    pub(super) text: String,
    pub(super) param_types: Vec<SqlType>,
    search_path: Vec<String>,
    /// The schemas that there were ([`Catalog::schema_version`]).
    schemas: u64,
    pub(super) plan_settings: PlanSettings,
    columns: Vec<OutputColumn>,
    params: Vec<SqlType>,
    tables: Vec<Arc<TableDef>>,
    views: Vec<Arc<ViewDef>>,
    /// What the order of its joins was chosen by.
    pub(super) sizes: Sizes,
    /// It is a `SELECT`.
    reads: bool,
    /// Whether it writes, if only in a `WITH`.
    writes: bool,
    /// The plan, or an error that waits for its first use.
    pub(super) plan: SqlResult<Generic>,
    /// What was made in its place, by what its runs counted.
    newer: OnceLock<Arc<Planned>>,
}

impl Planned {
    /// A rough size in bytes.
    pub(super) fn bytes(&self) -> usize {
        let columns = self.columns.iter();
        let names: usize = columns.map(|c| 2 * (size_of_val(c) + c.name.len())).sum();
        size_of::<Self>()
            + names
            + self.text.len()
            + size_of_val(&self.param_types[..])
            + size_of_val(&self.params[..])
            + size_of_val(&self.tables[..])
            + lacked(self.tables.iter())
            + size_of_val(&self.views[..])
            + self.sizes.bytes()
            + path_bytes(&self.search_path)
            + self.plan.as_ref().map_or(0, |p| p.bytes)
    }

    /// The same for all databases with its schema: `plan` is its own without what is of one of them.
    pub(super) fn common(&self, plan: Generic) -> Planned {
        Planned {
            text: String::new(),
            plan: Ok(plan),
            newer: OnceLock::new(),
            ..self.clone()
        }
    }

    pub(super) fn learn(&self) -> Option<&Arc<Learn>> {
        self.plan.as_ref().ok()?.learn.as_ref()
    }

    /// Whether a plan made by what its runs counted is there or is to be made.
    fn is_outdone(&self) -> bool {
        self.newer.get().is_some() || self.learn().is_some_and(|l| l.is_due())
    }

    /// Whether its plan is one for `catalog`: what it reads is as it was, and names mean the same.
    fn is_for(&self, catalog: &dyn Catalog, settings: &Settings) -> bool {
        settings.search_path == self.search_path
            && catalog.schema_version() == self.schemas
            && !self.sizes.have_changed(catalog)
            && !self.plan.as_ref().is_ok_and(Generic::names_relations)
            && self.tables.iter().all(|t| {
                let now = catalog.table(&t.schema, &t.name);
                now.is_some_and(|now| *now == **t)
            })
            && self.views.iter().all(|v| {
                let now = catalog.view(&v.schema, &v.name);
                now.is_some_and(|now| Arc::ptr_eq(&now, v) || *now == **v)
            })
    }
}

/// A statement prepared under one catalog version.
#[derive(Debug)]
pub struct Prepared {
    pub(super) planned: Arc<Planned>,
    version: u64,
    /// The literals' values.
    values: Vec<Datum>,
    /// If the plan is a common one: what is the session's own beside it.
    lent: Option<Box<Lent>>,
}

/// What a statement has of its own whose plan is a common one.
#[derive(Debug)]
struct Lent {
    text: String,
    /// Which literal of the text supplies each slot.
    slots: Arc<[u32]>,
    /// The plan's number, and what the database learned of such.
    id: u64,
    owed: Owed,
    history: Arc<History>,
    /// What a run learned that the plan is not one for.
    found: Arc<OnceLock<Arc<Learn>>>,
}

fn plan(bound: Bound, settings: &PlanSettings, env: &Env<'_>) -> SqlResult<SqlResult<Generic>> {
    match plan_for(bound, settings, env) {
        Err(e) if e.code.as_str().starts_with("22") => Ok(Err(e)),
        Err(e) => Err(e),
        Ok(generic) => Ok(Ok(generic)),
    }
}

impl Prepared {
    /// Parses, binds and plans `text` with the declared `param_types`, its literals read under
    /// `env`'s settings and clock.
    pub fn new(
        catalog: &dyn Catalog,
        settings: &Settings,
        plan_settings: &PlanSettings,
        text: &str,
        param_types: &[SqlType],
        env: &Env<'_>,
    ) -> SqlResult<Prepared> {
        let mut bound = bind_sql(catalog, settings, text, param_types)?;
        bound.measure(catalog);
        let planned = Planned {
            reads: matches!(bound.stmt, Statement::Select { .. }),
            writes: bound.stmt.writes(),
            text: text.to_string(),
            param_types: param_types.to_vec(),
            search_path: settings.search_path.clone(),
            schemas: catalog.schema_version(),
            plan_settings: plan_settings.clone(),
            columns: bound.columns().into_iter().cloned().collect(),
            params: bound.params.clone(),
            tables: tables(&bound),
            views: bound.views.clone(),
            sizes: bound.sizes.clone(),
            plan: plan(bound, plan_settings, env)?,
            newer: OnceLock::new(),
        };
        // Its literals are always the same.
        if let Ok(Generic {
            learn: Some(l),
            slots,
            ..
        }) = &planned.plan
        {
            l.fix((0..slots.len() as u32).collect());
        }
        Self::of(Arc::new(planned), catalog.version(), env)
    }

    /// The statement `planned` under catalog version `version`, its literals read under `env`.
    pub(super) fn of(planned: Arc<Planned>, version: u64, env: &Env<'_>) -> SqlResult<Prepared> {
        let values = match &planned.plan {
            Ok(p) => p.values(env, &planned.text)?,
            Err(_) => Vec::new(),
        };
        Ok(Prepared {
            planned,
            version,
            values,
            lent: None,
        })
    }

    /// The statement `text` with a common plan, whose slots the literals `slots` supply.
    pub(super) fn lent(
        (found, owed): (Hold<Planned>, Owed),
        text: &str,
        catalog: &dyn Catalog,
        env: &Env<'_>,
    ) -> SqlResult<Option<Prepared>> {
        let Hold {
            id,
            plan: planned,
            slots,
        } = found;
        let mut scan = Scan::EMPTY;
        let Ok(plan) = &planned.plan else {
            return Ok(None);
        };
        if !scan::scan_into(text, &mut scan) {
            return Ok(None);
        }
        let values = read_slots(plan, &slots, (text, &scan), env)?;
        let history = plan.learn.as_ref().and_then(|_| catalog.history());
        let learned = plan.learn.as_ref().and_then(|_| owed.of(id));
        // The plan made in its place is another text's: this one is planned by what was counted since.
        if learned.as_ref().is_some_and(|l| !l.asks()) {
            return Ok(None);
        }
        Ok(Some(Prepared {
            version: catalog.version(),
            values,
            lent: Some(Box::new(Lent {
                text: text.to_string(),
                slots,
                history: history.unwrap_or_default(),
                found: Arc::new(learned.map_or_else(OnceLock::new, OnceLock::from)),
                id,
                owed,
            })),
            planned,
        }))
    }

    /// Whether its plan is one that databases have in common.
    pub fn is_lent(&self) -> bool {
        self.lent.is_some()
    }

    /// Whether another plan is there or due.
    fn is_outdone(&self) -> bool {
        match &self.lent {
            Some(l) => l.found.get().is_some(),
            None => self.planned.is_outdone(),
        }
    }

    /// The same with the plan as the database's own, if a run found that the common one is not for it.
    fn owned(&self) -> Option<Prepared> {
        let lent = self.lent.as_ref()?;
        let learn = lent.found.get()?;
        let mut scan = Scan::EMPTY;
        let plan = self.planned.plan.as_ref().ok()?;
        if !scan::scan_into(&lent.text, &mut scan) {
            return None;
        }
        let plan = own(plan, &lent.slots, (&lent.text, &scan), Arc::clone(learn));
        Some(Prepared {
            planned: Arc::new(Planned {
                text: lent.text.clone(),
                ..self.planned.common(plan)
            }),
            version: self.version,
            values: self.values.clone(),
            lent: None,
        })
    }

    /// The result columns, as `Describe` reports them.
    pub fn columns(&self) -> &[OutputColumn] {
        &self.planned.columns
    }

    /// The parameter types, declared or inferred.
    pub fn params(&self) -> &[SqlType] {
        &self.planned.params
    }

    /// The catalog version the plan was built under.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Its text.
    pub fn text(&self) -> &str {
        self.lent.as_ref().map_or(&self.planned.text, |l| &l.text)
    }

    /// Whether nothing changed since it was planned, and its tables have about the rows they had.
    pub fn stands(&self, catalog: &dyn Catalog, settings: &Settings) -> bool {
        catalog.version() == self.version
            && self.is_planned_under(settings)
            && !self.is_outdone()
            && !self.planned.sizes.have_changed(catalog)
    }

    /// Whether its plan may be used under `catalog`, if there may be a better one.
    pub fn is_valid(&self, catalog: &dyn Catalog, settings: &Settings) -> bool {
        self.planned.is_for(catalog, settings)
    }

    /// Whether its names were looked up as `settings` says: if not, it may be about other tables.
    pub fn is_planned_under(&self, settings: &Settings) -> bool {
        settings.search_path == self.planned.search_path
    }

    /// Makes sure that the plan is one for `catalog`'s current version, as
    /// [`replanned`](Self::replanned) says.
    pub fn revalidate(
        &mut self,
        catalog: &dyn Catalog,
        settings: &Settings,
        env: &Env<'_>,
    ) -> SqlResult<()> {
        match self.replanned(catalog, settings, env)? {
            Some(new) => *self = new,
            None => self.keep(catalog),
        }
        Ok(())
    }

    /// The statement planned again for `catalog`'s current version, or `None` if its plan stands:
    /// every table it reads is as it was, those it joins are about as large, `search_path` is the
    /// one it was planned under, the schemas are the same, and no literal is the name of a relation, which was looked up. A new plan whose result row type (column names, types and modifiers) differs fails with `0A000`.
    pub fn replanned(
        &self,
        catalog: &dyn Catalog,
        settings: &Settings,
        env: &Env<'_>,
    ) -> SqlResult<Option<Prepared>> {
        let standing = self.stands(catalog, settings) || self.planned.is_for(catalog, settings);
        if standing && self.is_outdone() {
            let Some(own) = self.owned() else {
                return self.outdone(catalog, settings, env);
            };
            let newer = own.outdone(catalog, settings, env)?;
            return Ok(Some(newer.unwrap_or(own)));
        }
        if standing {
            return Ok(None);
        }
        let new = Self::new(
            catalog,
            settings,
            &self.planned.plan_settings,
            self.text(),
            &self.planned.param_types,
            env,
        )?;
        // equalRowTypes: names, types and modifiers.
        let row = |c: &OutputColumn, d: &OutputColumn| {
            c.name == d.name && (c.ty.oid, c.ty.typmod) == (d.ty.oid, d.ty.typmod)
        };
        let same = new.planned.columns.len() == self.planned.columns.len()
            && new
                .planned
                .columns
                .iter()
                .zip(&self.planned.columns)
                .all(|(c, d)| row(c, d));
        if !same {
            return Err(SqlError::new(
                SqlState::FEATURE_NOT_SUPPORTED,
                "cached plan must not change result type",
            ));
        }
        Ok(Some(new))
    }

    /// The same statement with the plan that is there or due in place of its own, whose tables are as they were.
    fn outdone(
        &self,
        catalog: &dyn Catalog,
        settings: &Settings,
        env: &Env<'_>,
    ) -> SqlResult<Option<Prepared>> {
        let with = |planned: Arc<Planned>| Prepared {
            planned,
            version: catalog.version(),
            // What its literals were read as holds for as long as it is prepared.
            values: self.values.clone(),
            lent: None,
        };
        let mut newest = &self.planned;
        while let Some(newer) = newest.newer.get() {
            newest = newer;
        }
        if !Arc::ptr_eq(newest, &self.planned) && newest.is_for(catalog, settings) {
            return Ok(Some(with(Arc::clone(newest))));
        }
        let (Ok(plan), Some(learn)) = (&self.planned.plan, self.planned.learn()) else {
            return Ok(None);
        };
        let new = match learn.next(&[]) {
            Next::Back(before, _) => Planned {
                plan: Ok(*before),
                newer: OnceLock::new(),
                ..Planned::clone(&self.planned)
            },
            Next::Again => {
                let p = &self.planned;
                let (text, types) = (&p.text, &p.param_types);
                // Under other settings its literals may be read as something else, or not at all: the plan there is
                // stands then.
                let new = Self::new(catalog, settings, &p.plan_settings, text, types, env).ok();
                let new = new.and_then(|new| Arc::into_inner(new.planned));
                let is_same =
                    |new: &Planned| { new.plan.as_ref() }.is_ok_and(|p| p.slots == plan.slots);
                let Some(mut new) = new.filter(is_same) else {
                    learn.stop();
                    return Ok(None);
                };
                if let Ok(new) = &mut new.plan
                    && let Some(l) = new.learn.as_mut().and_then(Arc::get_mut)
                {
                    new.bytes += l.follow(plan, None);
                }
                new
            }
            Next::Stay | Next::Apart(_) => return Ok(None),
        };
        let new = Arc::new(new);
        _ = self.planned.newer.set(Arc::clone(&new));
        Ok(Some(with(new)))
    }

    /// Its plan stands under `catalog`'s version too: [`replanned`](Self::replanned) gave none.
    pub fn keep(&mut self, catalog: &dyn Catalog) {
        self.version = catalog.version();
    }

    /// Whether it is a `SELECT`.
    pub fn reads(&self) -> bool {
        self.planned.reads
    }

    /// Whether it writes, as a `SELECT` does whose `WITH` has a write.
    pub fn writes(&self) -> bool {
        self.planned.writes
    }

    /// The plan as its runner wants it, and what follows the statement's own parameters.
    pub fn program(&self) -> SqlResult<(&Program, &[Datum])> {
        match &self.planned.plan {
            Ok(p) => Ok((&p.program, &self.values)),
            Err(e) => Err(e.clone()),
        }
    }

    /// What learns from its plan's runs, if it does.
    pub fn learner(&self) -> Option<Learner> {
        let learn = self.planned.learn()?;
        Some(match &self.lent {
            None => Learner::own(learn),
            Some(l) => {
                let of = (Arc::clone(&l.history), l.owed.clone(), l.id);
                Learner::prepared(learn, of, &l.found)
            }
        })
    }

    /// A rough size in bytes, for a session's budget.
    pub fn bytes(&self) -> usize {
        // The values of the text's literals are copies.
        let own = self
            .lent
            .as_ref()
            .map_or(0, |l| size_of::<Lent>() + l.text.len());
        size_of::<Self>() + self.planned.bytes() + self.planned.text.len() + own
    }
}

#[cfg(test)]
#[path = "prepared_tests.rs"]
mod tests;
