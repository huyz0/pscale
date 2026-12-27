//! How far the sequences are: numbers that the log has already are given out from memory.
//!
//! A sequence's state is a row that a transaction of its own moves on, past a stretch of numbers.
//! The node that leads the database gives those out; another that leads it later goes on after the
//! stretch, as Postgres does after a crash. Whoever changes the row has the sequence's gate from
//! before it locks the row until memory agrees with what it wrote.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use pscale_exec::types::Datum;
use pscale_sql::{SequenceDef, SequenceState};
use pscale_store::{Ended, Limits, StoreError, Txn};
use pscale_txn::{BeginOptions, Isolation, LockMode, TxnError};

use crate::stored::{Cursor, STATES, id_datum};
use crate::{Database, Error};

/// How many numbers are logged ahead of those asked for: Postgres's `SEQ_LOG_VALS`.
const AHEAD: usize = 32;

/// The numbers of a sequence that memory may give out.
#[derive(Clone, Copy)]
struct Given {
    /// The last number given out, or the first to be.
    at: SequenceState,
    /// How many after it the log has already.
    left: usize,
    /// The state that the log has. Memory counts only as long as the sequence's row says the same.
    logged: SequenceState,
}

impl Given {
    /// Whether the log has numbers that nobody was given.
    fn is_ahead(&self) -> bool {
        self.at != self.logged
    }

    /// Gives out numbers until there are `n` in `out` or none is left; false if more are wanted.
    fn hand(&mut self, s: &SequenceDef, n: usize, out: &mut Vec<i64>) -> Result<bool, Error> {
        while out.len() < n {
            let Some(last) = s.params.next(self.at) else {
                return Err(s.params.exhausted(&s.name).into());
            };
            if self.left == 0 {
                return Ok(false);
            }
            self.left -= 1;
            self.at = SequenceState { last, called: true };
            out.push(last);
        }
        Ok(true)
    }
}

/// One sequence's.
#[derive(Default)]
struct Entry {
    gate: tokio::sync::Mutex<()>,
    memory: Mutex<Memory>,
}

/// What of a sequence is in memory.
#[derive(Default)]
struct Memory {
    given: Option<Given>,
    /// What `given` was when a transaction halted the sequence, which has not ended yet.
    halted: Option<Given>,
    /// Counts the halts and the states written.
    changes: u64,
}

impl Memory {
    /// The row is about to change, or its sequence to be halted: what was halted before is past.
    fn change(&mut self) {
        self.changes += 1;
        self.halted = None;
    }
}

impl Entry {
    fn memory(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Those of the sequences used since the database was opened, by storage.
#[derive(Clone, Default)]
pub(crate) struct Numbers(Arc<Mutex<BTreeMap<u32, Arc<Entry>>>>);

impl Numbers {
    fn of(&self, storage: u32) -> Arc<Entry> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(all.entry(storage).or_default())
    }

    /// Those of which memory has numbers that the log counts as given out.
    fn ahead(&self) -> Vec<(u32, Arc<Entry>)> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let ahead = |e: &Entry| e.memory().given.is_some_and(|g| g.is_ahead());
        let all = all.iter().filter(|(_, e)| ahead(e));
        all.map(|(s, e)| (*s, Arc::clone(e))).collect()
    }
}

/// How far the sequences are that a transaction made or changed itself, which nobody else sees:
/// their rows are written once, before it commits. Numbers taken are not given back by a
/// `ROLLBACK TO`, as in Postgres.
#[derive(Default)]
pub struct OwnNumbers(Mutex<Own>);

#[derive(Default)]
struct Own {
    /// How far they are, by storage.
    states: BTreeMap<u32, SequenceState>,
    /// Those storages in the order they were made.
    made: Vec<u32>,
    /// The ids of the sequences that are new, also of those that were undone.
    new: Vec<u32>,
    halted: Vec<Halted>,
}

/// A storage that a transaction puts an end to.
struct Halted {
    all: Numbers,
    storage: u32,
    entry: Arc<Entry>,
    /// [`Memory::changes`] then.
    changes: u64,
}

/// A point of a transaction, for [`OwnNumbers::undo`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mark {
    made: usize,
    halted: usize,
}

impl OwnNumbers {
    fn own(&self) -> std::sync::MutexGuard<'_, Own> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `s` is one of them, and how far it is.
    pub(crate) fn get(&self, s: &SequenceDef) -> Option<SequenceState> {
        self.own().states.get(&s.storage).copied()
    }

    /// The sequence has a state of its own from here on; `new` is its id if the transaction made it too.
    pub(crate) fn begin(&self, storage: u32, state: SequenceState, new: Option<u32>) {
        let mut own = self.own();
        own.states.insert(storage, state);
        own.made.push(storage);
        own.new.extend(new);
    }

    /// The ids of the sequences that the transaction made. Once it is rolled back, others may get them.
    pub fn new_ids(&self) -> Vec<u32> {
        self.own().new.clone()
    }

    /// Whether the transaction put an end to this storage, whose row it has locked.
    fn has_halted(&self, storage: u32) -> bool {
        self.own().halted.iter().any(|h| h.storage == storage)
    }

    /// Where the transaction is.
    pub fn mark(&self) -> Mark {
        let own = self.own();
        Mark {
            made: own.made.len(),
            halted: own.halted.len(),
        }
    }

    /// What was made and changed since `mark` is undone. The sequences go on where they were, unless
    /// others have used them since: the transaction may have lost its locks before this is called.
    pub fn undo(&self, mark: Mark) {
        let own = &mut *self.own();
        for storage in own.made.drain(mark.made.min(own.made.len())..) {
            own.states.remove(&storage);
        }
        for h in own.halted.drain(mark.halted.min(own.halted.len())..) {
            let mut memory = h.entry.memory();
            if memory.changes == h.changes {
                memory.given = memory.halted.take();
            }
        }
    }

    /// The transaction is over. If it committed, `kept`, nobody needs what it put an end to; if it is
    /// not known to have, the rows say how far the sequences are.
    pub fn forget(&self, kept: bool) {
        let own = std::mem::take(&mut *self.own());
        for h in own.halted.into_iter().filter(|_| kept) {
            let mut all = h.all.0.lock().unwrap_or_else(PoisonError::into_inner);
            all.remove(&h.storage);
        }
    }
}

fn state_row(storage: u32, state: SequenceState) -> [Datum; 3] {
    [
        id_datum(storage),
        Datum::Int8(state.last),
        Datum::Bool(state.called),
    ]
}

impl Database {
    /// The state of `storage` as the newest catalog and this transaction have it.
    async fn state(&self, txn: &Txn, storage: u32) -> Result<Option<SequenceState>, Error> {
        let row = STATES.latest(txn, self.id(), &[id_datum(storage)]).await?;
        row.map(|row| {
            let mut c = Cursor::new(row);
            c.id()?;
            Ok(SequenceState {
                last: c.signed()?,
                called: c.flag()?,
            })
        })
        .transpose()
    }

    /// Writes a state whose row the transaction has locked or makes.
    pub(crate) fn put_state(
        &self,
        txn: &Txn,
        storage: u32,
        state: SequenceState,
    ) -> Result<(), Error> {
        STATES.put(txn, self.id(), &state_row(storage, state))
    }

    /// Writes how far the transaction's own sequences are, those that it still has.
    pub async fn keep_numbers(&self, txn: &Txn, own: &OwnNumbers) -> Result<(), Error> {
        let all = std::mem::take(&mut own.own().states);
        for (storage, state) in all {
            if self
                .state(txn, storage)
                .await?
                .is_some_and(|was| was != state)
            {
                self.put_state(txn, storage, state)?;
            }
        }
        Ok(())
    }

    /// `nextval`, `n` times, as far as the log has numbers: they go to `out`, and those before an
    /// error are taken. True if that did.
    pub fn numbers_at_hand(
        &self,
        s: &SequenceDef,
        own: &OwnNumbers,
        n: usize,
        out: &mut Vec<i64>,
    ) -> Result<bool, Error> {
        let n = out.len() + n;
        if let Some(state) = own.own().states.get_mut(&s.storage) {
            let mut given = Given {
                at: *state,
                left: usize::MAX,
                logged: *state,
            };
            let done = given.hand(s, n, out);
            *state = given.at;
            return done;
        }
        let entry = self.numbers.of(s.storage);
        let given = &mut entry.memory().given;
        given.as_mut().map_or(Ok(false), |g| g.hand(s, n, out))
    }

    /// The same for more numbers than that: a stretch of them is logged first.
    /// False if a definition changed the sequence meanwhile: it is to be looked up again. The caller's
    /// transaction has the sequence [locked](Self::lock_sequence_used), so that this waits only for
    /// transactions as short as its own.
    pub async fn next_numbers(
        &self,
        s: &SequenceDef,
        own: &OwnNumbers,
        n: usize,
        out: &mut Vec<i64>,
    ) -> Result<bool, Error> {
        if own.has_halted(s.storage) {
            // It would wait for its own transaction.
            return Ok(false);
        }
        let n = out.len() + n;
        let entry = self.numbers.of(s.storage);
        let _gate = entry.gate.lock().await;
        // Another session may have fetched some meanwhile.
        if let Some(given) = &mut entry.memory().given
            && given.hand(s, n, out)?
        {
            return Ok(true);
        }
        let (txn, stored) = self.change_state(s.storage).await?;
        let Some(stored) = stored else {
            return Ok(false);
        };
        let (at, logged, left) = {
            let mut memory = entry.memory();
            let known = memory.given.filter(|g| g.logged == stored);
            let at = known.map_or(stored, |g| g.at);
            let (logged, left) = s.params.skip(at, n - out.len() + AHEAD);
            if left == 0 {
                return Err(s.params.exhausted(&s.name).into());
            }
            // Nobody is given what is taken from here on, also if a definition that is undone just
            // now has brought it back.
            memory.change();
            memory.given = None;
            (at, logged, left)
        };
        self.put_state(&txn, s.storage, logged)?;
        commit(&txn).await?;
        let mut given = Given { at, left, logged };
        let done = given.hand(s, n, out);
        entry.memory().given = Some(given);
        done
    }

    /// Whether [`give_back_numbers`](Self::give_back_numbers) has something to do.
    pub fn has_numbers(&self) -> bool {
        !self.numbers.ahead().is_empty()
    }

    /// Writes how far the sequences really are, in one commit, so that no number is lost when the
    /// database leaves memory. A sequence that somebody changes just now is left out. If the store does
    /// not serve, memory keeps all. After another error, or if this is given up, the numbers of those that it came to are
    /// lost, as after a crash, and the others are still in memory.
    pub async fn give_back_numbers(&self) -> Result<(), Error> {
        let ahead = self.numbers.ahead();
        let txn = self.store().begin(
            BeginOptions::new(Isolation::ReadCommitted),
            Limits::default(),
        )?;
        for (storage, entry) in &ahead {
            // Who changes the row or what memory has of it has the row locked. No gate: whoever wants a number once
            // memory has none waits for the row too.
            let key = STATES.key(self.id(), &[id_datum(*storage)])?;
            if !txn.try_lock_object(&key, LockMode::Update).await? {
                continue;
            }
            let Some(given) = entry.memory().given.take() else {
                continue;
            };
            entry.memory().change();
            if self.state(&txn, *storage).await? == Some(given.logged) {
                self.put_state(&txn, *storage, given.at)?;
            }
        }
        commit(&txn).await
    }

    /// Locks a sequence for a transaction that takes numbers of it which the log has not: definitions
    /// of it wait until that ends, and a deadlock with one is found.
    pub async fn lock_sequence_used(&self, txn: &Txn, s: &SequenceDef) -> Result<(), Error> {
        self.lock_table(txn, (s.id, self.home()), LockMode::Share)
            .await
    }

    /// `setval`; false as in [`next_numbers`](Self::next_numbers).
    pub async fn set_number(
        &self,
        s: &SequenceDef,
        own: &OwnNumbers,
        state: SequenceState,
    ) -> Result<bool, Error> {
        if let Some(at) = own.own().states.get_mut(&s.storage) {
            *at = state;
            return Ok(true);
        }
        if own.has_halted(s.storage) {
            return Ok(false);
        }
        let entry = self.numbers.of(s.storage);
        let _gate = entry.gate.lock().await;
        let (txn, stored) = self.change_state(s.storage).await?;
        if stored.is_none() {
            return Ok(false);
        }
        self.put_state(&txn, s.storage, state)?;
        // From here on numbers are given out by who has the gate, after what the row says then.
        {
            let mut memory = entry.memory();
            memory.change();
            memory.given = None;
        }
        commit(&txn).await?;
        entry.memory().given = Some(Given {
            at: state,
            left: 0,
            logged: state,
        });
        Ok(true)
    }

    /// The last number that was given out and how many the log has after it, as `SELECT` shows
    /// them; `None` if it is to be looked up again.
    pub async fn number(
        &self,
        s: &SequenceDef,
        own: &OwnNumbers,
    ) -> Result<Option<(SequenceState, usize)>, Error> {
        if let Some(state) = own.get(s) {
            return Ok(Some((state, 0)));
        }
        let entry = self.numbers.of(s.storage);
        let known = {
            let memory = entry.memory();
            memory.given.or(memory.halted)
        };
        if let Some(given) = known {
            return Ok(Some((given.at, given.left)));
        }
        let state = self.state(&self.reader()?, s.storage).await?;
        Ok(state.map(|s| (s, 0)))
    }

    /// Locks the state of `s` for the rest of the transaction, so that nobody gets a number of it that
    /// memory has not: how far it is.
    pub(crate) async fn halt(
        &self,
        txn: &Txn,
        s: &SequenceDef,
        own: &OwnNumbers,
    ) -> Result<SequenceState, Error> {
        if let Some(state) = own.get(s) {
            return Ok(state);
        }
        let entry = self.numbers.of(s.storage);
        let _gate = entry.gate.lock().await;
        let key = STATES.key(self.id(), &[id_datum(s.storage)])?;
        txn.lock_object(&key, LockMode::Update).await?;
        let stored = self.state(txn, s.storage).await?;
        let mut memory = entry.memory();
        let given = memory.given.take();
        memory.change();
        memory.halted = given;
        let changes = memory.changes;
        drop(memory);
        own.own().halted.push(Halted {
            all: self.numbers.clone(),
            storage: s.storage,
            entry: Arc::clone(&entry),
            changes,
        });
        let known = given.filter(|g| Some(g.logged) == stored);
        known
            .map(|g| g.at)
            .or(stored)
            .ok_or_else(crate::stored::corrupt)
    }

    /// Removes the state of `s`, which is halted.
    pub(crate) fn drop_state(&self, txn: &Txn, s: &SequenceDef) -> Result<(), Error> {
        let key = STATES.key(self.id(), &[id_datum(s.storage)])?;
        Ok(txn.write(&key, None)?)
    }

    /// Begins a transaction that is to change the state of `storage`, which is locked and read. It
    /// waits for definitions of the sequence that are not committed.
    async fn change_state(&self, storage: u32) -> Result<(Txn, Option<SequenceState>), Error> {
        let opts = BeginOptions::new(Isolation::ReadCommitted);
        let txn = self.store().begin(opts, Limits::default())?;
        let key = STATES.key(self.id(), &[id_datum(storage)])?;
        txn.lock_object(&key, LockMode::Update).await?;
        let state = self.state(&txn, storage).await?;
        Ok((txn, state))
    }
}

pub(crate) async fn commit(txn: &Txn) -> Result<(), Error> {
    match txn.commit().await? {
        Ended::Committed => Ok(()),
        Ended::RolledBack => Err(StoreError::Txn(TxnError::SerializationFailure).into()),
    }
}
