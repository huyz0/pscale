//! What a session knows of sequences, and what its queries ask of them (`sequence.c`).

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_catalog::{Error, OwnNumbers, Snapshot};
use pscale_exec::func::quote_ident;
use pscale_exec::types::TypeKind;
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::{SequenceDef, SequenceState, SqlError};
use pscale_store::blocking;
use tokio::runtime::Handle;

use crate::error::Failure;
use crate::host::{Caller, exec_error};
use crate::service::Open;
use crate::source::store_error;

/// The sequences of a session.
#[derive(Default)]
pub(crate) struct Numbers {
    /// How far those are that its transaction made.
    pub(crate) own: OwnNumbers,
    last: Mutex<Last>,
}

/// What the session took last.
#[derive(Default)]
struct Last {
    /// From each sequence, by id.
    of: BTreeMap<u32, i64>,
    /// The sequence that `nextval` was called for last.
    used: Option<u32>,
}

impl Numbers {
    fn last(&self) -> std::sync::MutexGuard<'_, Last> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets what was taken from the sequences that the transaction made, which is rolled back.
    pub(crate) fn forget_new(&self) {
        let new = self.own.new_ids();
        if new.is_empty() {
            return;
        }
        let last = &mut *self.last();
        last.of.retain(|id, _| !new.contains(id));
        last.used = last.used.filter(|id| !new.contains(id));
    }

    /// `DISCARD SEQUENCES`.
    pub(crate) fn discard(&self) {
        *self.last() = Last::default();
    }
}

/// `could not open relation`: nothing has this id.
fn gone(id: u32) -> ExecError {
    let e = format!("could not open relation with OID {id}");
    ExecError::new(SqlState::InternalError, e)
}

fn not_ready(e: String) -> ExecError {
    ExecError::new(SqlState::Source("55000"), e)
}

pub(crate) fn failed(e: Error) -> ExecError {
    match e {
        Error::Sql(e) => exec_error(e),
        Error::Violation(v) => exec_error(v.error),
        Error::Store(e) => store_error(e),
    }
}

impl Caller {
    /// The catalog that the statement sees.
    pub(crate) fn seen(&self) -> Result<Arc<Snapshot>> {
        let seen = self.lent.with(|gucs, _| Ok(gucs.seen()))?;
        seen.ok_or_else(|| ExecError::unsupported("a catalog outside a statement"))
    }

    /// `init_sequence`: the sequence `id`.
    fn sequence(&self, catalog: &Snapshot, id: u32) -> Result<Arc<SequenceDef>> {
        if let Some(s) = catalog.sequence_by_id(id) {
            return Ok(Arc::clone(s));
        }
        // The session's names know other relations too.
        let style = self.lent.with(|gucs, _| Ok(gucs.get().style.clone()))?;
        let mut name = String::new();
        let names = style.names.0.as_ref();
        match catalog.relation_name(id) {
            Some((_, n)) => name.push_str(n),
            None if names.is_some_and(|n| n.name(TypeKind::Regclass, id, &mut name)) => {}
            None => return Err(gone(id)),
        }
        let is_index = catalog.by_id(id).is_none() && catalog.relation_name(id).is_some();
        let what = match catalog.view_with(id) {
            Some(_) => "views",
            None if is_index => "indexes",
            None if catalog.stored_query(id).is_some() => "materialized views",
            None => "tables",
        };
        let e = format!("cannot open relation \"{name}\"");
        Err(ExecError::new(SqlState::Source("42809"), e)
            .with_detail(format!("This operation is not supported for {what}.")))
    }

    fn check_writable(&self, what: &str) -> Result<()> {
        self.lent.with(|_, modes| {
            if !modes.read_only {
                return Ok(());
            }
            let e = format!("cannot execute {what} in a read-only transaction");
            Err(ExecError::new(SqlState::Source("25006"), e))
        })
    }

    pub(crate) fn data(&self) -> Result<Arc<Open>> {
        let gone = || ExecError::unsupported("storage outside a session");
        self.open.upgrade().ok_or_else(gone)
    }

    /// Waits for `f`, unless the query is asked to stop.
    pub(crate) fn wait<T>(&self, f: impl Future<Output = Result<T, Error>>) -> Result<T> {
        self.waits(async { f.await.map_err(failed) })
    }

    /// [`wait`](Self::wait) for what fails as a query does.
    pub(crate) fn waits<T>(&self, f: impl Future<Output = Result<T>>) -> Result<T> {
        let f = async { Ok::<_, Failure>(f.await) };
        match blocking(|| Handle::current().block_on(self.stop.unless(pin!(f)))) {
            Ok(done) => done,
            Err(e) => {
                self.stop.interrupt.check()?;
                Err(ExecError::new(SqlState::InternalError, e.0.message))
            }
        }
    }

    /// Calls `f` with sequence `id` until it finds it as it is: a definition that was committed
    /// meanwhile has it looked up again.
    fn of_sequence<T>(
        &self,
        id: u32,
        open: &Open,
        mut f: impl FnMut(&SequenceDef) -> Result<Option<T>>,
    ) -> Result<T> {
        let mut seen = self.seen()?;
        loop {
            let s = self.sequence(&seen, id)?;
            if let Some(done) = f(&s)? {
                return Ok(done);
            }
            seen = self.wait(open.data.last_committed())?;
            if seen
                .sequence_by_id(id)
                .is_some_and(|new| new.storage == s.storage)
            {
                return Err(gone(id));
            }
        }
    }

    /// Locks a sequence that the log is to be written for, in the query's own transaction.
    fn hold(&self, open: &Open, s: &SequenceDef) -> Result<()> {
        let none = || ExecError::unsupported("a sequence outside a transaction");
        let txn = self.lent.txn().ok_or_else(none)?;
        self.wait(open.data.lock_sequence_used(&txn, s))
    }

    pub(crate) fn next(&self, id: u32, n: usize) -> Result<Vec<i64>> {
        let open = self.data()?;
        self.sequence(&*self.seen()?, id)?;
        self.check_writable("nextval()")?;
        let own = &self.lent.numbers.own;
        let mut out = Vec::with_capacity(n); // ALLOC: the rows of a batch
        let done = self.of_sequence(id, &open, |s| {
            let more = n - out.len();
            let at_hand = open.data.numbers_at_hand(s, own, more, &mut out);
            if at_hand.map_err(failed)? {
                return Ok(Some(()));
            }
            self.hold(&open, s)?;
            let more = n - out.len();
            let done = self.wait(open.data.next_numbers(s, own, more, &mut out))?;
            Ok(done.then_some(()))
        });
        // Those before an error are taken.
        if let Some(v) = out.last() {
            let mut last = self.lent.numbers.last();
            last.used = Some(id);
            last.of.insert(id, *v);
        }
        done.map(|()| out)
    }

    pub(crate) fn last(&self, id: Option<u32>) -> Result<i64> {
        let seen = self.seen()?;
        let last = self.lent.numbers.last();
        let Some(id) = id else {
            let used = last.used.filter(|id| seen.sequence_by_id(*id).is_some());
            let found = used.and_then(|id| last.of.get(&id).copied());
            return found
                .ok_or_else(|| not_ready("lastval is not yet defined in this session".into()));
        };
        let s = self.sequence(&seen, id)?;
        last.of.get(&id).copied().ok_or_else(|| {
            let e = format!(
                "currval of sequence \"{}\" is not yet defined in this session",
                s.name
            );
            not_ready(e)
        })
    }

    pub(crate) fn set_last(&self, id: u32, value: i64, called: bool) -> Result<()> {
        let open = self.data()?;
        let own = &self.lent.numbers.own;
        self.sequence(&*self.seen()?, id)?;
        self.check_writable("setval()")?;
        let state = SequenceState {
            last: value,
            called,
        };
        self.of_sequence(id, &open, |s| {
            let (min, max) = (s.params.min, s.params.max);
            if !(min..=max).contains(&value) {
                let e = format!(
                    "setval: value {value} is out of bounds for sequence \"{}\" ({min}..{max})",
                    s.name
                );
                return Err(ExecError::new(SqlState::NumericValueOutOfRange, e));
            }
            self.hold(&open, s)?;
            let done = self.wait(open.data.set_number(s, own, state))?;
            Ok(done.then_some(()))
        })?;
        if called {
            self.lent.numbers.last().of.insert(id, value);
        }
        Ok(())
    }

    pub(crate) fn state(&self, id: u32) -> Result<(i64, i64, bool)> {
        let open = self.data()?;
        let own = &self.lent.numbers.own;
        self.of_sequence(id, &open, |s| {
            let found = self.wait(open.data.number(s, own))?;
            Ok(found.map(|(at, left)| (at.last, left as i64, at.called)))
        })
    }

    /// `pg_get_serial_sequence`.
    pub(crate) fn serial(&self, table: &str, column: &str) -> Result<Option<String>> {
        let catalog = self.seen()?;
        let style = self.lent.with(|gucs, _| Ok(gucs.get().style.clone()))?;
        let names = style.names.0.as_ref();
        let named = names.map(|n| n.find(TypeKind::Regclass, table));
        let id = named.ok_or_else(|| ExecError::unsupported("a name outside a session"))??;
        let def = &catalog.by_id(id).ok_or_else(|| gone(id))?.def;
        let is = |c: &pscale_sql::ColumnDef| !c.is_hidden() && *c.name == *column;
        let Some(at) = def.columns.iter().position(is) else {
            let e = format!(
                "column \"{column}\" of relation \"{}\" does not exist",
                def.name
            );
            return Err(exec_error(SqlError::new(
                pscale_sql::SqlState::UNDEFINED_COLUMN,
                e,
            )));
        };
        let owned =
            |s: &&Arc<SequenceDef>| s.owner.is_some_and(|o| (o.table, o.column) == (id, at));
        let found = { catalog.sequences() }.find(owned);
        let name =
            |s: &Arc<SequenceDef>| format!("{}.{}", quote_ident(&s.schema), quote_ident(&s.name));
        Ok(found.map(name))
    }
}
