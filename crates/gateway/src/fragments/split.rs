//! Which nodes run a fragment, and what they give.

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_catalog::Table;
use pscale_exec::Result;
use pscale_exec::batch::Batch;
use pscale_exec::divide::hash;
use pscale_exec::expr::Expr;
use pscale_exec::memory::Reservation;
use pscale_exec::ops::{Pieces, Rows};
use pscale_exec::plan::pins::held;
use pscale_exec::plan::{PhysicalPlan, code};
use pscale_exec::types::Field;
use pscale_sql::Division;
use pscale_store::{Elsewhere, Led};

use super::said::{self, Came, Item, Known, VERSION};
use crate::source::{Reader, corrupt, settle};
use crate::stop::Stop;

/// The most groups that run one for others; the rows of the rest are read from here.
const MOST: usize = 64;
/// The longest that a plan and its tables may be in their code. The lists of a query can be of any length, and a
/// table have any number of partitions.
const LONGEST: usize = 1 << 20;

/// What `plan` reads, if each group that has some of it can do with what it has: the tables, and the groups in
/// order.
fn apart<'r>(
    of: &'r Reader,
    plan: &PhysicalPlan,
    with: &dyn code::Constants,
) -> Result<Option<(Vec<Known<'r>>, Vec<u64>)>> {
    let mut tables: BTreeMap<u32, &'r Table> = BTreeMap::new();
    // Of the partitions of the tables that are divided, if any is.
    let mut first: Option<(&Division, Vec<u64>)> = None;
    // The one partition that all their rows are of.
    let mut one = Some(None);
    for scan in code::scans(plan) {
        let Some((id, table)) = u32::try_from(scan.table.id)
            .ok()
            .and_then(|id| Some((id, of.catalog.by_id(id)?)))
        else {
            return Ok(None);
        };
        tables.insert(id, table);
        let Some(by) = table.def.divided.as_deref() else {
            continue;
        };
        let holder = holder(by, scan.plan, with)?;
        one = one
            .filter(|one| holder.is_some() && (one.is_none() || *one == holder))
            .map(|_| holder);
        if first.as_ref().is_some_and(|(b, _)| std::ptr::eq(*b, by)) {
            continue;
        }
        let group = |id: &u32| Some(of.catalog.by_id(*id)?.group);
        let Some(groups) = by.parts.iter().map(group).collect::<Option<Vec<_>>>() else {
            return Ok(None);
        };
        match &first {
            Some((b, g)) if b.shares != by.shares || *g != groups => return Ok(None),
            Some(_) => {}
            None => first = Some((by, groups)),
        }
    }
    let mut groups = match (first, one) {
        (Some((_, groups)), Some(Some(at))) => vec![groups[at]],
        (Some((_, groups)), _) => groups,
        (None, _) => {
            let own = tables.values().filter(|t| t.copies.is_empty());
            own.map(|t| t.group).collect()
        }
    };
    groups.sort_unstable();
    groups.dedup();
    let known = tables
        .into_values()
        .map(|t| match t.def.divided.as_deref() {
            Some(by) => Some(Known::Divided(t, by)),
            None => {
                let has = |g: &u64| t.groups().contains(g);
                groups.iter().all(has).then_some(Known::Whole(t))
            }
        });
    Ok(known.collect::<Option<_>>().map(|known| (known, groups)))
}

/// The partition that has all rows of `scan`, if it says so.
fn holder(by: &Division, scan: &PhysicalPlan, with: &dyn code::Constants) -> Result<Option<usize>> {
    let value = |e: &Expr| match e {
        Expr::Literal { value, .. } => Some(value.clone()),
        Expr::Param { index, .. } => with.param(*index),
        Expr::InitRef { index, .. } => with.init(*index),
        _ => None,
    };
    Ok(match held(scan, &by.columns, value) {
        Some(values) => by.shares.find(hash(&values)?),
        None => None,
    })
}

/// [`TableSource::pieces`](pscale_exec::ops::TableSource::pieces).
pub(crate) fn pieces(
    of: &Reader,
    plan: &PhysicalPlan,
    with: &dyn code::Constants,
) -> Result<Option<Pieces>> {
    if !of.spread || of.only.is_some() {
        return Ok(None);
    }
    let Some((tables, groups)) = apart(of, plan, with)? else {
        return Ok(None);
    };
    let led = async {
        let (mut here, mut there, mut fetched) = (Vec::new(), Vec::new(), Vec::new());
        for g in groups {
            match of.txn.led(g).await? {
                Led::Here => here.push(g),
                Led::There(VERSION) if there.len() < MOST => there.push(g),
                Led::There(_) => fetched.push(g),
            }
        }
        // Copies are read in the first of them.
        here.extend(fetched);
        Ok((here, there))
    };
    let (here, there) = settle(&of.stop, led)?;
    if there.is_empty() {
        return Ok(None);
    }
    let mut said = Vec::new();
    if !code::encode(plan, with, &mut said) {
        return Ok(None);
    }
    let schema: Arc<[Field]> = plan.schema()?.into();
    let how = said::How {
        memory: of.budget.limit(),
        ..of.how
    };
    // All is known to be short enough before the first begins.
    let code = |g: &u64| {
        let mut code = said::begin(how, &tables, *g, &of.catalog);
        code.extend_from_slice(&said);
        (code.len() <= LONGEST).then_some((*g, code))
    };
    let Some(codes) = there.iter().map(code).collect::<Option<Vec<_>>>() else {
        return Ok(None);
    };
    let begin = async {
        let mut all: Vec<Box<dyn Rows>> = Vec::with_capacity(there.len());
        for (g, code) in codes {
            all.push(Box::new(Far {
                from: of.txn.fragment(g, of.view, &code).await?,
                stop: Arc::clone(&of.stop),
                schema: Arc::clone(&schema),
                came: Came::default(),
                held: of.budget.reservation(),
            }));
        }
        Ok(all)
    };
    let there = settle(&of.stop, begin)?;
    let here = (!here.is_empty()).then(|| Arc::new(of.only(here)) as _);
    Ok(Some(Pieces { here, there }))
}

/// The rows of one on another node.
struct Far {
    from: Elsewhere,
    stop: Arc<Stop>,
    schema: Arc<[Field]>,
    came: Came,
    /// For what came.
    held: Reservation,
}

impl Rows for Far {
    fn next(&mut self, out: &mut Batch) -> Result<bool> {
        let damaged = || corrupt("damaged rows of another node");
        loop {
            match self.came.take(&self.schema) {
                Some(Item::Rows(rows)) => {
                    *out = rows;
                    return Ok(true);
                }
                Some(Item::Failed(e)) => return Err(e),
                Some(Item::Damaged) => return Err(damaged()),
                None => {}
            }
            let Some(chunk) = settle(&self.stop, self.from.next())? else {
                return match self.came.is_done() {
                    true => Ok(false),
                    false => Err(damaged()),
                };
            };
            self.came.add(chunk);
            self.held.resize(self.came.bytes())?;
        }
    }
}
