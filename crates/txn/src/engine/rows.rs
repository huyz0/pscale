//! Many row operations in one call: what a statement that writes several rows asks of the
//! engine, up to the first operation that cannot be done at once.

use super::{Base, Current, Engine, Insert, Known, Memory, Referred, View};
use crate::{LockMode, Step, TxnError, TxnId};

#[derive(Clone, Copy, Debug)]
enum What {
    Lock(LockMode),
    Object(LockMode),
    Seen,
    Insert,
    Put,
    Fresh,
    Delete,
    Moved,
    Refer,
    There,
    Take,
}

/// One operation: its key, and its value or the row's new key behind it.
#[derive(Clone, Copy, Debug)]
struct Op {
    what: What,
    key: usize,
    value: usize,
}

/// One operation of a [`RowOps`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowOp<'a> {
    /// [`Engine::lock_current`], done if the row is as the view saw it.
    Lock(&'a [u8], LockMode),
    /// [`Engine::lock_object`].
    Object(&'a [u8], LockMode),
    /// Nothing, done if the row is as the view saw it and nobody is changing it
    /// ([`Engine::is_as_seen`]).
    Seen(&'a [u8]),
    /// [`Engine::insert_unique`], done if the key was free.
    Insert(&'a [u8], &'a [u8]),
    /// [`Engine::write_derived`] of a value.
    Put(&'a [u8], &'a [u8]),
    /// [`Engine::write_fresh`], done if it did.
    Fresh(&'a [u8], &'a [u8]),
    /// [`Engine::write_derived`] of a delete.
    Delete(&'a [u8]),
    /// [`Engine::note_move`]: the old key and the new one.
    Moved(&'a [u8], &'a [u8]),
    /// [`Engine::refer`], done if the row is there and nobody has to be waited for.
    Refer(&'a [u8], Option<u32>),
    /// Done if there is a row under the key now, whatever the view sees, which nobody else may be about to
    /// change: the caller sees to that.
    There(&'a [u8]),
    /// Left to the caller, who deletes what is under the key if it is this value: that has to be read first.
    Take(&'a [u8], &'a [u8]),
}

/// Operations on rows, in order, in two allocations however many they are.
#[derive(Debug, Default)]
pub struct RowOps {
    bytes: Vec<u8>,
    ops: Vec<Op>,
}

impl<'a> RowOp<'a> {
    /// What it locks, if that is all it does, and how.
    pub fn lock(self) -> Option<(&'a [u8], LockMode)> {
        match self {
            RowOp::Lock(k, mode) | RowOp::Object(k, mode) => Some((k, mode)),
            _ => None,
        }
    }
}

impl RowOp<'_> {
    /// Its key.
    pub fn key(&self) -> &[u8] {
        match self {
            RowOp::Lock(k, _) | RowOp::Object(k, _) | RowOp::Seen(k) => k,
            RowOp::Delete(k) | RowOp::Refer(k, _) | RowOp::There(k) => k,
            RowOp::Insert(k, _) | RowOp::Put(k, _) | RowOp::Moved(k, _) | RowOp::Fresh(k, _) => k,
            RowOp::Take(k, _) => k,
        }
    }
}

impl RowOps {
    /// Adds one.
    pub fn push(&mut self, op: RowOp<'_>) {
        let heap;
        let (what, key, value) = match op {
            RowOp::Lock(k, mode) => (What::Lock(mode), k, &[][..]),
            RowOp::Object(k, mode) => (What::Object(mode), k, &[][..]),
            RowOp::Seen(k) => (What::Seen, k, &[][..]),
            RowOp::Insert(k, v) => (What::Insert, k, v),
            RowOp::Put(k, v) => (What::Put, k, v),
            RowOp::Fresh(k, v) => (What::Fresh, k, v),
            RowOp::Delete(k) => (What::Delete, k, &[][..]),
            RowOp::Moved(old, new) => (What::Moved, old, new),
            RowOp::Refer(k, None) => (What::Refer, k, &[][..]),
            RowOp::Refer(k, Some(under)) => {
                heap = under.to_be_bytes();
                (What::Refer, k, &heap[..])
            }
            RowOp::There(k) => (What::There, k, &[][..]),
            RowOp::Take(k, v) => (What::Take, k, v),
        };
        let at = self.bytes.len();
        self.bytes.extend_from_slice(key);
        self.bytes.extend_from_slice(value);
        self.ops.push(Op {
            what,
            key: at,
            value: at + key.len(),
        });
    }

    /// The operation at `i`.
    ///
    /// # Panics
    ///
    /// If there are not so many.
    #[inline]
    pub fn get(&self, i: usize) -> RowOp<'_> {
        let op = self.ops[i];
        let end = self.ops.get(i + 1).map_or(self.bytes.len(), |o| o.key);
        let (key, value) = (&self.bytes[op.key..op.value], &self.bytes[op.value..end]);
        match op.what {
            What::Lock(mode) => RowOp::Lock(key, mode),
            What::Object(mode) => RowOp::Object(key, mode),
            What::Seen => RowOp::Seen(key),
            What::Insert => RowOp::Insert(key, value),
            What::Put => RowOp::Put(key, value),
            What::Fresh => RowOp::Fresh(key, value),
            What::Delete => RowOp::Delete(key),
            What::Moved => RowOp::Moved(key, value),
            What::Refer => RowOp::Refer(key, value.try_into().ok().map(u32::from_be_bytes)),
            What::There => RowOp::There(key),
            What::Take => RowOp::Take(key, value),
        }
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Bytes of their keys and values.
    pub fn bytes(&self) -> usize {
        self.bytes.len()
    }

    /// Bytes of its two allocations.
    pub fn capacity(&self) -> usize {
        self.bytes.capacity() + self.ops.capacity() * size_of::<Op>()
    }

    /// Forgets all, and keeps the room.
    pub fn clear(&mut self) {
        self.bytes.clear();
        self.ops.clear();
    }
}

/// What becomes of a row that another transaction has locked (`LockWaitPolicy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfHeld {
    /// It is waited for.
    Wait,
    /// It is passed over: [`Current::Held`].
    Skip,
    /// The rows end with it, [`Current::Held`] too.
    Stop,
}

/// Why [`Engine::run_rows`] did not go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowsStop {
    /// Everything asked for is done.
    Done,
    /// The next operation must wait, or has another answer than the usual one: nothing of it is
    /// done, but its place in a queue is kept, unless it is a [`RowOp::Refer`] or [`RowOp::There`].
    /// The caller asks for it alone.
    Alone,
    /// The files know whether the key of the next operation is live. The caller reads
    /// them and calls again with what they said.
    Below(Base),
    /// The next operation failed the transaction, or its innermost savepoint.
    Failed(TxnError),
}

impl Engine {
    /// Runs the operations of `ops` from `from` to `to` in order, as one call for each would, until
    /// one cannot be done at once. Returns how many of `ops` are done, those before `from` among
    /// them, and why it stopped. `known` is what the files said of the operation at `from`.
    pub fn run_rows(
        &mut self,
        id: TxnId,
        view: View,
        ops: &RowOps,
        (from, to): (usize, usize),
        known: Option<&Known>,
    ) -> (usize, RowsStop) {
        for i in from..to {
            let known = known.filter(|_| i == from);
            match self.run_row(id, view, ops.get(i), known) {
                Ok(RowsStop::Done) => {}
                Ok(stop) => return (i, stop),
                Err(e) => return (i, RowsStop::Failed(e)),
            }
        }
        (to, RowsStop::Done)
    }

    /// Locks the rows of `ops`, all of them [`RowOp::Lock`], from the one that `found` has no answer
    /// for, as [`Engine::lock_current`] does each, and adds where each is now; at most `turn` of them.
    /// It ends once `want` of all that were found are locked. The next may have to be waited for,
    /// unless `held` is [`IfHeld::Wait`] only for the outcome of a transaction that is committing.
    ///
    /// # Panics
    ///
    /// If one is another operation.
    pub fn lock_rows(
        &mut self,
        id: TxnId,
        view: View,
        ops: &RowOps,
        (held, want, turn): (IfHeld, usize, usize),
        found: &mut Vec<Current>,
    ) -> Result<Step<()>, TxnError> {
        let mut left = want.saturating_sub(found.iter().filter(|f| f.is_locked()).count());
        let end = ops.len().min(found.len() + turn);
        while found.len() < end && left > 0 {
            let RowOp::Lock(key, mode) = ops.get(found.len()) else {
                panic!("not a lock of a row");
            };
            match self.lock_found(id, view, (key, mode), held == IfHeld::Wait)? {
                Step::Wait(by) => return Ok(Step::Wait(by)),
                Step::Done(now) => {
                    left -= usize::from(now.is_locked());
                    let stops = held == IfHeld::Stop && now == Current::Held;
                    found.push(now);
                    if stops {
                        break;
                    }
                }
            }
        }
        Ok(Step::Done(()))
    }

    fn run_row(
        &mut self,
        id: TxnId,
        view: View,
        op: RowOp<'_>,
        known: Option<&Known>,
    ) -> Result<RowsStop, TxnError> {
        let done = match op {
            RowOp::Lock(key, mode) => {
                let now = self.lock_current(id, view, key, mode)?;
                now == Step::Done(Current::Same)
            }
            RowOp::Object(key, mode) => self.lock_object(id, key, mode)? == Step::Done(()),
            RowOp::Seen(key) => self.is_as_seen(id, view, key),
            RowOp::Insert(key, value) => match self.insert_unique(id, key, value, known)? {
                Step::Done(Memory::Below(base)) => return Ok(RowsStop::Below(base)),
                now => now == Step::Done(Memory::Has(Insert::Inserted)),
            },
            RowOp::Put(key, value) => {
                self.write_derived(id, key, Some(value))?;
                true
            }
            RowOp::Fresh(key, value) => self.write_fresh(id, key, value)?,
            RowOp::Delete(key) => {
                self.write_derived(id, key, None)?;
                true
            }
            RowOp::Moved(old, new) => {
                self.note_move(id, old, new)?;
                true
            }
            RowOp::Refer(key, heap) => match self.refer(id, view, (key, heap), known, false)? {
                Step::Done(Memory::Below(base)) => return Ok(RowsStop::Below(base)),
                now => now == Step::Done(Memory::Has(Referred::Kept)),
            },
            RowOp::There(key) => match self.is_there(id, key, known)? {
                Memory::Below(base) => return Ok(RowsStop::Below(base)),
                Memory::Has(there) => there,
            },
            RowOp::Take(..) => false,
        };
        Ok(if done {
            RowsStop::Done
        } else {
            RowsStop::Alone
        })
    }
}
