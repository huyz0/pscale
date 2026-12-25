//! `EXPLAIN` (`explain.c`): the plan of a statement, and with `ANALYZE` what each of its nodes did.

mod clock;

use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::batch::{Batch, Column};
use pscale_exec::ops::Watch;
use pscale_exec::types::{Datum, SqlType};
use pscale_sql::explain::{Format, Ran, Shown};
use pscale_sql::plan::Program;
use pscale_sql::types::SqlType as Type;
use pscale_sql::utility::{Explain, Explained};
use pscale_wire::Field;

use crate::answer::{Rows, Tag};
use crate::error::{Result, fail};
use crate::portal::{Kind, Plan};
use crate::rows::field;
use crate::run::Text;
use crate::see::Seen;
use crate::session::Session;
use clock::nanoseconds;

/// A statement that `EXPLAIN` plans, and runs if it is to be analysed.
pub(crate) struct Explaining {
    sql: String,
    /// The types of its parameters, if it can have some.
    params: Option<Vec<Type>>,
    /// Whether it is to be run.
    analyze: bool,
    pub(crate) watch: Arc<Watch>,
    /// What it was planned as, and the time that took.
    planned: Mutex<Option<(Arc<Shown>, u64)>>,
}

/// The column that `EXPLAIN` answers.
pub(crate) fn fields(e: &Explain) -> Vec<Field> {
    const JSON: u32 = 114;
    const XML: u32 = 142;
    const TEXT: u32 = 25;
    let oid = match e.options.format {
        Format::Json => JSON,
        Format::Xml => XML,
        Format::Text | Format::Yaml => TEXT,
    };
    vec![field("QUERY PLAN", oid, -1)]
}

impl Session {
    /// Plans what is explained, as of `seen`.
    pub(crate) fn plan_explained(&self, e: &Explaining, seen: &Seen) -> Result<Arc<Shown>> {
        let d = self.gucs.get();
        let from = nanoseconds();
        let params = e.params.as_deref();
        let shown = Shown::new(&self.sized(seen), &d.bind, &d.plan, &e.sql, params)?;
        // Its writes share what the others computed, so that no one plan has all counts.
        if e.analyze && matches!(shown.program, Program::With(_)) {
            return fail(
                b"0A000",
                "EXPLAIN ANALYZE of data-modifying statements in WITH is not supported",
            );
        }
        let shown = Arc::new(shown);
        let took = nanoseconds() - from;
        let mut planned = e.planned.lock().unwrap_or_else(PoisonError::into_inner);
        *planned = Some((Arc::clone(&shown), took));
        Ok(shown)
    }

    /// `ExplainQuery`; `given` is the query if that was prepared, with parameters.
    pub(crate) async fn explain(
        &mut self,
        e: &Explain,
        given: Option<(&Mutex<Plan>, &Arc<[Datum]>)>,
    ) -> Result<Rows> {
        let types = |plan: &Mutex<Plan>| {
            let plan = plan.lock().unwrap_or_else(PoisonError::into_inner);
            plan.prepared.params().to_vec()
        };
        let new = |sql: &str, params| Explaining {
            sql: sql.to_string(),
            params,
            analyze: e.options.analyze,
            watch: Arc::new(Watch::new(nanoseconds)),
            planned: Mutex::default(),
        };
        let lines = match &e.what {
            Explained::Query(part) => {
                let (params, values) = match given {
                    Some((plan, values)) => (Some(types(plan)), Arc::clone(values)),
                    None => (e.options.generic.then(Vec::new), Arc::default()),
                };
                let explaining = new(&part.text, params);
                let lines = self.explained(e, &explaining, values).await;
                lines.map_err(|e| e.moved(part.before))?
            }
            Explained::Execute(x) => {
                let statement = self.named(&x.name).await?;
                let Kind::Planned(plan) = statement.kind() else {
                    return fail(
                        b"0A000",
                        "EXPLAIN EXECUTE of this statement is not supported",
                    );
                };
                let params = self.values(x, plan).await?;
                let text = {
                    let plan = plan.lock().unwrap_or_else(PoisonError::into_inner);
                    plan.prepared.text().to_string()
                };
                let explaining = new(&text, Some(types(plan)));
                self.explained(e, &explaining, params).await?
            }
        };
        let lines: Vec<Datum> = lines
            .iter()
            .map(|l| Datum::Text(l.as_str().into()))
            .collect();
        let column = Column::from_datums(SqlType::TEXT, &lines)?;
        Ok(Rows::kept(
            Batch::new(vec![column], lines.len()),
            Tag::Plain("EXPLAIN"),
        ))
    }

    async fn explained(
        &mut self,
        e: &Explain,
        what: &Explaining,
        params: Arc<[Datum]>,
    ) -> Result<Vec<String>> {
        let mut ran = Ran::default();
        if e.options.analyze {
            let from = nanoseconds();
            let mut rows = self.start(Text::Explained(what, &params)).await?;
            let mut batch = Batch::empty();
            if let Some((run, pace)) = &mut rows.run {
                while pace.step(run, &mut batch)? {
                    ran.returned += batch.rows() as u64;
                }
            } else {
                // Those a write returns, kept until it is done.
                ran.returned = rows.batch.rows() as u64;
            }
            ran.running = nanoseconds() - from;
            ran.watch = Some(&what.watch);
        } else {
            let seen = self.see().await?;
            self.plan_explained(what, &seen)?;
        }
        ran.params = params;
        if e.options.settings {
            ran.settings = self.gucs.explained();
        }
        let planned = what.planned.lock().unwrap_or_else(PoisonError::into_inner);
        let Some((shown, took)) = &*planned else {
            return Ok(Vec::new());
        };
        ran.planning = *took;
        ran.running = ran.running.saturating_sub(*took);
        Ok(shown.lines(&e.options, &self.gucs.get().style, &ran)?)
    }
}
