//! Statements that the client prepares, and those that sessions share.

use std::borrow::Cow;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pscale_catalog::Snapshot;
use pscale_sql::cache::{CacheKey, Common, PlanCache, Prepared};
use pscale_sql::parse::parse;
use pscale_sql::types::SqlType;
use pscale_sql::utility::{Explained, Given, Utility, utility};
use pscale_sql::{Catalog, SqlError, SqlState};
use pscale_wire::StatementDesc;

use super::Session;
use crate::error::Result;
use crate::guc::follow;
use crate::planning::planning;
use crate::portal::{Kind, Plan, Statement};
use crate::rows::fields;

impl Session {
    pub(crate) async fn prepare(
        &mut self,
        sql: &str,
        types: &[u32],
    ) -> Result<(Statement, StatementDesc)> {
        let types: Vec<SqlType> = types.iter().map(|t| SqlType::new(*t)).collect();
        if let Some(st) = self.prepare_again(sql, &types).await? {
            return Ok(st);
        }
        let strings = self.gucs.get().bind.standard_conforming_strings;
        let all = planning(sql, || parse(sql, strings))?;
        let raw = match all.as_slice() {
            [] => {
                let held = self.hold(512 + sql.len())?;
                return Ok((Statement::new(Kind::Empty(held)), StatementDesc::default()));
            }
            [one] => one,
            _ => {
                let e = "cannot insert multiple commands into a prepared statement";
                return Err(SqlError::new(SqlState::SYNTAX_ERROR, e).into());
            }
        };
        let command = utility(raw, sql);
        if !matches!(&command, Ok(Some(u)) if u.ends_failed_block()) {
            self.block.check_failed()?;
        }
        if let Some(u) = command? {
            let within = match &u {
                Utility::Declare(d) => Some(Cow::Borrowed(&d.query)),
                Utility::CreateAs(c) => Some(Cow::Owned(c.query()?)),
                Utility::Explain(e) => match &e.what {
                    Explained::Query(q) => Some(Cow::Borrowed(q)),
                    Explained::Execute(_) => None,
                },
                _ => None,
            };
            if let Some(q) = within {
                let (query, desc) = match self.prepare_again(&q.text, &types).await? {
                    Some(st) => st,
                    None => {
                        let made = self.plan_query(&q.text, &types).await;
                        made.map_err(|e| e.moved(q.before))?
                    }
                };
                let desc = StatementDesc {
                    params: desc.params,
                    fields: self.fields(&u),
                };
                let kind = match u {
                    Utility::Declare(d) => Kind::Declared(d, query),
                    Utility::Explain(e) => Kind::Explained(e, query),
                    Utility::CreateAs(c) if c.materialized && !desc.params.is_empty() => {
                        let e = "materialized views may not be defined using bound parameters";
                        return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e).into());
                    }
                    Utility::CreateAs(c) => Kind::Filled(c, query),
                    _ => return Err(SqlError::internal("a statement within none").into()),
                };
                return Ok((Statement::new(kind), desc));
            }
            let desc = StatementDesc {
                params: types.iter().map(|t| t.oid).collect(),
                fields: self.fields(&u),
            };
            let values = match &u {
                Utility::Execute(e) => e.values.as_ref().map_or(0, Given::len),
                _ => 0,
            };
            let held = self.hold(512 + 4 * sql.len() + 512 * values)?;
            return Ok((Statement::new(Kind::Command(u, held)), desc));
        }
        self.plan_query(sql, &types).await
    }

    /// Plans `sql`, one statement, and keeps the plan for other sessions.
    async fn plan_query(
        &mut self,
        sql: &str,
        types: &[SqlType],
    ) -> Result<(Statement, StatementDesc)> {
        self.enter()?;
        let seen = self.see().await?;
        let version = seen.catalog.version();
        let shared = !self.block.catalog.is_private();
        if shared && version != self.key.catalog_version {
            // This session's first statement, or the first after a change of the catalog.
            self.key.catalog_version = version;
            let found = self.plans().prepared(&self.key, sql, types);
            if let Some(found) = found {
                let p = found.prepare(&self.env())?;
                return self.planned(p);
            }
        }
        let d = self.gucs.get();
        let env = self.env();
        let p = planning(sql, || {
            Prepared::new(&self.sized(&seen), &d.bind, &d.plan, sql, types, &env)
        })?;
        if shared {
            follow(&mut self.key, d);
            self.key.catalog_version = version;
            self.keep(&self.key, &p, &seen.catalog);
        }
        self.planned(p)
    }

    pub(crate) fn plans(&self) -> MutexGuard<'_, PlanCache> {
        self.db.plans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `p`, planned under `key` for `catalog`, for those who prepare it later: the sessions of all databases
    /// with that schema, or else of this one.
    pub(crate) fn keep(&self, key: &CacheKey, p: &Prepared, catalog: &Snapshot) {
        if !self
            .common_under(key, catalog)
            .is_some_and(|c| c.keep_prepared(key, p, &self.db.plans))
        {
            self.plans().keep_prepared(key, p);
        }
    }

    /// Gives a statement that was planned again to the sessions that prepare it later.
    pub(crate) fn share(&self, p: &Prepared, catalog: &Snapshot) {
        if !self.block.catalog.is_private() {
            let mut key = self.key.clone();
            follow(&mut key, self.gucs.get());
            key.catalog_version = p.version();
            self.keep(&key, p, catalog);
        }
    }

    /// The statement `sql` if a session has prepared it before and nothing it depends on has
    /// changed.
    async fn prepare_again(
        &mut self,
        sql: &str,
        types: &[SqlType],
    ) -> Result<Option<(Statement, StatementDesc)>> {
        if self.block.catalog.is_private() {
            return Ok(None);
        }
        follow(&mut self.key, self.gucs.get());
        // The version that this session's last statement saw: likely the one there still is.
        let known = self.db.data.cached();
        let found = {
            let mut plans = self.plans();
            if let Some(common) = self.common_under(&self.key, &known) {
                plans.hand_over_prepared(common, &self.key, sql, types);
            }
            plans.prepared(&self.key, sql, types)
        };
        let Some(found) = found else {
            return self.prepare_common(sql, types, &known).await;
        };
        self.block.check_failed()?;
        self.enter()?;
        let seen = self.see().await?;
        if seen.catalog.version() != self.key.catalog_version {
            return Ok(None);
        }
        let p = found.prepare(&self.env())?;
        self.planned(p).map(Some)
    }

    /// The statement `sql` if a session of any database with the schema `known` has prepared it before.
    async fn prepare_common(
        &mut self,
        sql: &str,
        types: &[SqlType],
        known: &Snapshot,
    ) -> Result<Option<(Statement, StatementDesc)>> {
        let is_known = |c: &&Arc<Common>| c.has_prepared(&self.key, sql, types);
        if self.common(known).filter(is_known).is_none() {
            return Ok(None);
        }
        self.block.check_failed()?;
        self.enter()?;
        let seen = self.see().await?;
        let Some(common) = self.common(&seen.catalog) else {
            return Ok(None);
        };
        let catalog = self.sized(&seen);
        let p = common.prepare(
            (&self.key, sql, types),
            &self.db.plans,
            &catalog,
            &self.env(),
        )?;
        p.map(|p| self.planned(p)).transpose()
    }

    fn planned(&self, p: Prepared) -> Result<(Statement, StatementDesc)> {
        let desc = describe(&p);
        let plan = Plan {
            held: Arc::new(self.hold(p.bytes())?),
            prepared: p,
        };
        Ok((Statement::new(Kind::Planned(Mutex::new(plan))), desc))
    }

    pub(super) async fn recheck(&mut self, st: &Statement) -> Result<Option<StatementDesc>> {
        let Kind::Planned(q) = st.kind() else {
            return Ok(None);
        };
        self.enter()?;
        let seen = self.see().await?;
        let mut q = q.lock().unwrap_or_else(PoisonError::into_inner);
        self.replan(&mut q, &seen)?;
        Ok(None)
    }
}

fn describe(p: &Prepared) -> StatementDesc {
    StatementDesc {
        params: p.params().iter().map(|t| t.oid).collect(),
        fields: (!p.columns().is_empty() || p.reads()).then(|| fields(p.columns())),
    }
}
