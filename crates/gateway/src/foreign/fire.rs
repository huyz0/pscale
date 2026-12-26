//! What is to be done for foreign keys once a statement has written all its rows (`AfterTriggerEndQuery`).

use std::collections::{BTreeSet, VecDeque};
use std::pin::pin;
use std::sync::Arc;

use pscale_catalog::{Snapshot, Table};
use pscale_exec::memory::Reservation;
use pscale_exec::types::Datum;
use pscale_sql::SqlError;
use pscale_sql::foreign::{ForeignKey, RefAction};
use pscale_txn::LockMode;

use super::act::Act;
use super::again::{TOGETHER, look_again};
use super::defer::Only;
use super::left::Left;
use super::refer::{Pending, Refers, key_of};
use super::still;
use super::words::{looking, not_as_seen};
use crate::error::Result;
use crate::locks;
use crate::run::Statement;
use crate::session::Session;

/// A table that the catalog has not, though it is locked.
pub(super) fn lost() -> SqlError {
    SqlError::internal("a table of a foreign key is gone")
}

/// The values of a row that others may refer to and that it has no more: of the columns
/// [`After::referred`].
#[derive(Clone, Debug)]
pub(crate) struct Gone {
    pub(crate) old: Box<[Datum]>,
    /// The new ones, unless the row is deleted.
    pub(crate) new: Option<Box<[Datum]>>,
}

/// Whether a value that others may refer to is to the bit what it was (`datum_image_eq`).
pub(crate) fn is_alike(a: &Datum, b: &Datum) -> bool {
    match (a, b) {
        (Datum::Float8(a), Datum::Float8(b)) => a.to_bits() == b.to_bits(),
        (Datum::Float4(a), Datum::Float4(b)) => a.to_bits() == b.to_bits(),
        _ => a == b,
    }
}

impl Gone {
    /// About what it takes.
    pub(crate) fn bytes(&self) -> usize {
        let of = |v: &[Datum]| {
            let long = v.iter().map(|d| d.bytes().map_or(0, <[u8]>::len));
            size_of_val(v) + long.sum::<usize>()
        };
        size_of::<Gone>() + of(&self.old) + self.new.as_deref().map_or(0, of)
    }
}

/// What a statement leaves to be done.
#[derive(Clone)]
pub(crate) struct After {
    /// The table that it wrote.
    pub(crate) table: u32,
    pub(crate) pending: Pending,
    /// Whether it deleted rows.
    pub(crate) deletes: bool,
    pub(crate) referred: Vec<usize>,
    pub(crate) gone: Arc<Vec<Gone>>,
    /// The keys that `gone` is still to be looked at for, if not all.
    only: Only,
    held: Arc<Reservation>,
}

impl After {
    /// Of a write that [may take away](super::Watch::referred) values of `referred`.
    pub(crate) fn new(st: &Statement, table: u32, deletes: bool, referred: &[usize]) -> Self {
        After {
            table,
            pending: Pending::new(st.budget.reservation()),
            deletes,
            referred: referred.to_vec(),
            gone: Arc::default(),
            only: None,
            held: Arc::new(st.budget.reservation()),
        }
    }

    /// Adds what a row that was written has no more.
    pub(crate) fn lose(&mut self, gone: Option<Gone>) -> Result<()> {
        if let Some(gone) = gone {
            if let Some(held) = Arc::get_mut(&mut self.held) {
                held.grow(gone.bytes())?;
            }
            Arc::make_mut(&mut self.gone).push(gone);
        }
        Ok(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.gone.is_empty()
    }

    /// About what it takes.
    pub(super) fn bytes(&self) -> usize {
        self.pending.bytes() + self.gone.iter().map(Gone::bytes).sum::<usize>()
    }
}

/// The tables of `changes`, and those whose rows the foreign keys change in turn.
pub(crate) fn reached(catalog: &Snapshot, mut changes: Vec<u64>) -> Vec<u64> {
    let mut at = 0;
    while let Some(id) = changes.get(at).copied() {
        at += 1;
        let table = u32::try_from(id).ok().and_then(|id| catalog.by_id(id));
        for k in table.iter().flat_map(|t| &t.referred) {
            let acts = !k.on_delete.only_tests() || !k.on_update.only_tests();
            if acts && !changes.contains(&u64::from(k.table)) {
                changes.push(k.table.into());
            }
        }
    }
    changes
}

/// `k` at the end of a row that is gone, or changed.
fn action(k: &ForeignKey, deletes: bool) -> RefAction {
    if deletes { k.on_delete } else { k.on_update }
}

/// The runs of `gone` and of the keys to look at together. Postgres takes one row after the other, and
/// for each one key after the other; that is to be told apart only where a key takes away what
/// another one tests.
fn together(keys: &[Arc<ForeignKey>], deletes: bool, gone: usize) -> usize {
    let tests = |k: &&Arc<ForeignKey>| action(k, deletes).only_tests();
    let tested: BTreeSet<u32> = keys.iter().filter(tests).map(|k| k.table).collect();
    let acts = |k: &Arc<ForeignKey>| !tests(&k) && tested.contains(&k.table);
    if keys.iter().any(acts) {
        1
    } else {
        gone.max(1)
    }
}

impl Session {
    /// Does what `after` says, and what follows from that.
    pub(crate) async fn fire(&mut self, after: After) -> Result<()> {
        self.fire_all(VecDeque::from([after])).await
    }

    /// The same for several. What is about constraints that wait is left to the end of the transaction.
    pub(crate) async fn fire_all(&mut self, mut queue: VecDeque<After>) -> Result<()> {
        while let Some(a) = queue.pop_front() {
            let mut next = Vec::new();
            self.settle_referred(&a, &mut next).await?;
            self.settle_pending(&a).await?;
            queue.extend(next.into_iter().filter(|a| !a.is_empty()));
        }
        Ok(())
    }

    /// The rows that refer to those that are gone.
    async fn settle_referred(&mut self, a: &After, after: &mut Vec<After>) -> Result<()> {
        if a.gone.is_empty() {
            return Ok(());
        }
        let seen = self.see().await?;
        let parent = seen.catalog.by_id(a.table).ok_or_else(lost)?;
        let of = |k: &&Arc<ForeignKey>| {
            k.keys.iter().any(|c| a.referred.contains(c))
                && a.only.as_ref().is_none_or(|only| only.contains(&k.id))
        };
        let waits = |k: &Arc<ForeignKey>| {
            action(k, a.deletes) == RefAction::NoAction && self.block.waits.has(k)
        };
        let keys = parent.referred.iter().filter(of).cloned();
        let (later, keys): (Vec<_>, Vec<_>) = keys.partition(waits);
        if !later.is_empty() {
            let only = later.iter().map(|k| k.id).collect();
            let later = After {
                pending: Pending::new(a.held.another()),
                only: Some(Arc::new(only)),
                ..a.clone()
            };
            self.wait(later)?;
        }
        for some in a.gone.chunks(together(&keys, a.deletes, a.gone.len())) {
            for k in &keys {
                let at = |c: &usize| a.referred.binary_search(c);
                let at: Vec<usize> = k.keys.iter().flat_map(at).collect();
                // Nothing referred to a row with a null, and a key that is as it was is not gone.
                let gone = some.iter().filter(|g| {
                    let changed =
                        |new: &[Datum]| at.iter().any(|c| !is_alike(&new[*c], &g.old[*c]));
                    !at.iter().any(|c| g.old[*c].is_null()) && g.new.as_deref().is_none_or(changed)
                });
                let gone: Vec<&Gone> = gone.collect();
                if !gone.is_empty() {
                    self.settle_key(k, a, &gone, after).await?;
                }
            }
        }
        Ok(())
    }

    /// `RI_FKey_noaction_del` and the others: `gone` are rows that somebody may refer to by `k`.
    async fn settle_key(
        &mut self,
        k: &ForeignKey,
        a: &After,
        gone: &[&Gone],
        after: &mut Vec<After>,
    ) -> Result<()> {
        let mut seen = self.lock_child(k.table).await?;
        let catalog = Arc::clone(&seen.catalog);
        let Some((child, k)) = key_of(&catalog, k.table, k.id) else {
            return Ok(());
        };
        let parent = catalog.by_id(a.table).ok_or_else(lost)?;
        let action = action(k, a.deletes);
        let one = self.block.one_snapshot();
        let act = Act {
            key: k,
            action,
            deletes: a.deletes,
            child,
            parent,
            of: &a.referred,
        };
        let told = |e| match action.only_tests() {
            true => looking(e, k, (child, parent), false),
            false => act.told(e),
        };
        let left = Left {
            key: k,
            child,
            parent,
            of: &a.referred,
            may_return: action != RefAction::Restrict,
            one_snapshot: one,
            told: &told,
        };
        if !action.only_tests() {
            // The snapshot may have rows that refer to it no more.
            if one {
                let st = self.statement(&mut seen, Arc::default());
                if Box::pin(left.find(&st, gone)).await?.is_none() {
                    return Ok(());
                }
            }
            let mut now = Some(seen);
            Box::pin(self.act(&mut now, &act, gone, after)).await?;
            if action != RefAction::SetDefault && !one {
                return Ok(());
            }
            // Somebody may have the default now that is gone; and what the transaction's snapshot has not
            // was not changed.
            seen = match now {
                Some(seen) => seen,
                None => self.see().await?,
            };
        }
        let st = self.statement(&mut seen, Arc::default());
        let Some(found) = Box::pin(left.find(&st, gone)).await? else {
            return Ok(());
        };
        if !action.only_tests() {
            let at = st.stop.unless(pin!(st.txn.at(found.group))).await?;
            let own = st.stop.unless(pin!(at.wrote(&found.row))).await?;
            if one && !own {
                return Err(act.told(not_as_seen()));
            }
        }
        let mut row = vec![Datum::Null; parent.def.columns.len()];
        for (c, v) in a.referred.iter().zip(&gone[found.gone].old) {
            row[*c] = v.clone();
        }
        Err(still(k, (child, parent), &row, &st.style))
    }

    /// Locks table `id` for a write of its rows, and sees what is there then.
    async fn lock_child(&mut self, id: u32) -> Result<crate::see::Seen> {
        let mut seen = self.see().await?;
        let mut locked = Vec::new();
        while seen.catalog.by_id(id).is_some() {
            // One of its partitions may have been attached meanwhile, or it itself, and be elsewhere.
            let all = locks::whole(&seen.catalog, id.into());
            if all.iter().all(|t| locked.contains(t)) {
                break;
            }
            let some = Box::pin(self.lock_whole(&seen, id.into(), LockMode::Share));
            locked.extend(some.await?);
            seen = self.see().await?;
        }
        Ok(seen)
    }

    /// Rows whose references were not there when they were written.
    async fn settle_pending(&mut self, a: &After) -> Result<()> {
        if a.pending.is_empty() {
            return Ok(());
        }
        let mut seen = self.see().await?;
        let catalog: Arc<Snapshot> = Arc::clone(&seen.catalog);
        let mut later = Pending::new(a.held.another());
        {
            let st = self.statement(&mut seen, Arc::default());
            let mut refers: Vec<Refers<'_>> = Vec::new();
            // Each with the table that its row is in.
            let mut tables: Vec<&Table> = Vec::new();
            let mut asked: Vec<(usize, &[u8])> = Vec::new();
            for (id, row) in a.pending.iter() {
                let Some((child, k)) = key_of(&catalog, a.table, id) else {
                    continue;
                };
                if self.block.waits.has(k) {
                    later.add(id, row)?;
                    continue;
                }
                let at = match refers.iter().position(|r| r.key.id == id) {
                    Some(at) => at,
                    None => {
                        refers.push(Refers::new(&st, k, child).await?);
                        tables.push(child);
                        refers.len() - 1
                    }
                };
                asked.push((at, row));
                if asked.len() == TOGETHER {
                    look_again(&st, &tables, &refers, &asked).await?;
                    asked.clear();
                }
            }
            look_again(&st, &tables, &refers, &asked).await?;
        }
        self.wait(After {
            pending: later,
            gone: Arc::default(),
            ..a.clone()
        })
    }
}
