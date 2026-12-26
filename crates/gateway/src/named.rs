//! Statements prepared and run in SQL: `PREPARE`, `EXECUTE`, `DEALLOCATE` (`prepare.c`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::batch::Batch;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;
use pscale_sql::plan::program::{Values, plan_values};
use pscale_sql::utility::{Execute, Given, Prepare};
use pscale_wire::{Change, Field, Named, PgError};

use crate::answer::Rows;
use crate::error::{Result, fail};
use crate::portal::{Kind, Plan, Statement};
use crate::rows::fields;
use crate::run::Text;
use crate::session::Session;
use crate::written::Written;

/// A named statement.
enum Entry {
    Here(Statement),
    /// It is prepared again once it is run.
    Elsewhere(Box<str>, Box<[u32]>),
}

/// A session's named statements, however they were prepared.
#[derive(Default)]
pub(crate) struct Statements {
    all: BTreeMap<Box<str>, Entry>,
    /// What commands did to them that the front end has not asked for.
    changes: Vec<Change<Statement>>,
}

impl Statements {
    pub(crate) fn note(&mut self, name: &str, now: Named<'_, Statement>) {
        let entry = match now {
            Named::Here(s) => Entry::Here(s.clone()),
            Named::Elsewhere(sql, types) => Entry::Elsewhere(sql.into(), types.into()),
            Named::Closed => {
                self.all.remove(name);
                return;
            }
        };
        self.all.insert(name.into(), entry);
    }

    /// The next of the changes, oldest first.
    pub(crate) fn change(&mut self) -> Option<Change<Statement>> {
        (!self.changes.is_empty()).then(|| self.changes.remove(0))
    }

    /// `DropAllPreparedStatements`.
    pub(crate) fn drop_all(&mut self) {
        self.all.clear();
        self.changes.push(Change::DroppedAll);
    }

    /// `DropPreparedStatement`.
    pub(crate) fn drop_one(&mut self, name: &str) -> Result<()> {
        if self.all.remove(name).is_none() {
            return Err(missing(name).into());
        }
        self.changes.push(Change::Dropped(name.into()));
        Ok(())
    }

    /// The columns of what `name` runs, if it is there and has any.
    pub(crate) fn fields(&self, name: &str) -> Option<Vec<Field>> {
        let Some(Entry::Here(s)) = self.all.get(name) else {
            return None;
        };
        let Kind::Planned(plan) = s.kind() else {
            return None;
        };
        columns_of(plan)
    }
}

/// The columns of what `plan` runs, if it returns rows.
pub(crate) fn columns_of(plan: &Mutex<Plan>) -> Option<Vec<Field>> {
    let plan = plan.lock().unwrap_or_else(PoisonError::into_inner);
    let p = &plan.prepared;
    (!p.columns().is_empty() || p.reads()).then(|| fields(p.columns()))
}

fn missing(name: &str) -> PgError {
    let e = format!("prepared statement \"{name}\" does not exist");
    PgError::error(*b"26000", e)
}

impl Session {
    /// `PrepareQuery`.
    pub(crate) async fn prepare_named(&mut self, p: &Prepare) -> Result<()> {
        if !p.schemas.is_empty() {
            let seen = self.see().await?;
            let mut named = p.schemas.iter();
            if let Some((_, missing)) = named.find(|(s, _)| !seen.catalog.has_schema(s)) {
                return Err(missing.clone().into());
            }
        }
        let types: Vec<u32> = p.types.clone()?.iter().map(|t| t.oid).collect();
        let made = self.prepare(&p.statement.text, &types).await;
        let (statement, desc) = made.map_err(|e| e.moved(p.statement.before))?;
        let all = &mut self.statements;
        if all.all.contains_key(&*p.name) {
            let e = format!("prepared statement \"{}\" already exists", p.name);
            return fail(b"42P05", e);
        }
        all.note(&p.name, Named::Here(&statement));
        all.changes.push(Change::Prepared {
            name: p.name.clone(),
            sql: p.statement.text.clone(),
            statement,
            desc,
        });
        Ok(())
    }

    /// Statement `name`, prepared again if it was prepared at another node.
    pub(crate) async fn named(&mut self, name: &str) -> Result<Statement> {
        let (sql, types) = match self.statements.all.get(name) {
            None => return Err(missing(name).into()),
            Some(Entry::Here(s)) => return Ok(s.clone()),
            Some(Entry::Elsewhere(sql, types)) => (sql.clone(), types.clone()),
        };
        let (statement, _) = self.prepare(&sql, &types).await?;
        self.statements.note(name, Named::Here(&statement));
        Ok(statement)
    }

    /// `ExecuteQuery`.
    pub(crate) async fn execute(&mut self, e: &Execute) -> Result<Rows> {
        let statement = self.named(&e.name).await?;
        let Kind::Planned(plan) = statement.kind() else {
            let e = "EXECUTE of a statement that is not a query or a write is not supported";
            return fail(b"0A000", e);
        };
        let params = self.values(e, plan).await?;
        let mut rows = self.start(Text::Prepared(plan, &params)).await?;
        // `PORTAL_UTIL_SELECT`: it runs to its end even if it only reads.
        rows.whole = true;
        Ok(rows)
    }

    /// `EvaluateParams`.
    pub(crate) async fn values(&mut self, e: &Execute, plan: &Mutex<Plan>) -> Result<Arc<[Datum]>> {
        let types = {
            let plan = plan.lock().unwrap_or_else(PoisonError::into_inner);
            plan.prepared.params().to_vec()
        };
        if types.is_empty() {
            // `EvaluateParams` is not asked, so values are not looked at.
            return Ok(Arc::default());
        }
        let count = e.values.as_ref().map_or(0, Given::len);
        if types.len() != count {
            let m = format!(
                "wrong number of parameters for prepared statement \"{}\"",
                e.name
            );
            let detail = format!("Expected {} parameters but got {count}.", types.len());
            return Err(PgError::error(*b"42601", m).with_detail(detail).into());
        }
        let Some(values) = &e.values else {
            return Ok(Arc::default());
        };
        let mut seen = self.see().await?;
        let d = self.gucs.get();
        let budget = self.queries.clone();
        let env = Env {
            budget: Some(&budget),
            ..self.env()
        };
        let catalog = self.sized(&seen);
        let values = plan_values(&catalog, &d.bind, &d.plan, values, &types, &env)?;
        let (query, literals) = match values {
            Values::Row(row) => return Ok(row.into()),
            Values::Query(query, literals) => (query, literals),
        };
        let st = self.statement(&mut seen, literals.into());
        self.lend();
        let mut run = st.run(&query, Written::new(&st))?;
        run.start()?;
        let mut row = Batch::empty();
        while run.next(&mut row)? && row.rows() == 0 {}
        self.take_back();
        Ok(row.row(0).into())
    }
}
