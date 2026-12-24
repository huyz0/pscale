//! Reads of many keys at once.

use std::ops::ControlFlow;

use pscale_bucket::Found;
use pscale_txn::{Base, Engine, Memory, Step, TxnId, View};

use crate::chunk::{CHUNK_BYTES, Row};
use crate::merge::is_known;
use crate::txn::Txn;
use crate::wait::Waits;
use crate::{Chunk, StoreError};

/// The most keys that [`Txn::read_many`] reads in one call: enough for their waits to overlap,
/// and as many blocks as a scan's largest read holds.
pub const LOOKUPS: usize = 64;

const _: () = assert!(LOOKUPS <= pscale_bucket::TOGETHER);

/// The bytes of rows it answers with, but for the last row's: they go to another node in one message.
const ANSWER_BYTES: usize = 2 << 20;

/// What memory says of a batch of keys.
#[derive(Default)]
struct Held {
    /// The row of each key looked at, if memory has one.
    rows: Vec<Option<Row>>,
    /// The keys that the files know of, and those files.
    below: Vec<u32>,
    base: Option<Base>,
}

impl Held {
    /// Starts again with the first key.
    fn restart(&mut self, chunk: &mut Chunk) {
        chunk.restart();
        self.rows.clear();
        self.below.clear();
        self.base = None;
    }

    /// Takes what memory says of the next key. Breaks after enough, or at one that needs other files
    /// than those before it: once the rows are many bytes, a scan's chunk of them if others are
    /// `waiting` for the lock.
    fn take(
        &mut self,
        key: &[u8],
        read: Result<Option<&[u8]>, &Base>,
        chunk: &mut Chunk,
        waiting: impl Fn() -> bool,
    ) -> ControlFlow<()> {
        let row = match read {
            Ok(v) => v.map(|v| chunk.copied(key, v)),
            Err(base) => {
                if self.base.as_ref().is_some_and(|b| b != base) {
                    return ControlFlow::Break(());
                }
                self.base.get_or_insert_with(|| base.clone());
                self.below.push(self.rows.len() as u32);
                None
            }
        };
        self.rows.push(row);
        let bytes = chunk.bytes();
        if bytes >= ANSWER_BYTES || bytes >= CHUNK_BYTES && waiting() {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }
}

impl Txn {
    /// [`Txn::read`] of the first of `keys`, at most [`LOOKUPS`], all of one database: fills
    /// `chunk` with the rows of those that have one, in the order of `keys`, and answers how many
    /// keys it looked at, one at least if there is any. Keys in order, or near to it, share the most
    /// work; the rows are the same in any.
    pub async fn read_many(
        &self,
        view: View,
        keys: &[&[u8]],
        chunk: &mut Chunk,
    ) -> Result<usize, StoreError> {
        let keys = &keys[..keys.len().min(LOOKUPS)];
        if let [key] = keys {
            // Alone it costs half as much as in a batch of its own.
            chunk.restart();
            let row = |v: Option<&[u8]>| v.map(|v| chunk.copied(key, v));
            if let Some(row) = self.read(view, key, row).await? {
                chunk.add(row);
            }
            return Ok(1);
        }
        let mut held = Held::default();
        let waiting = || self.store.is_asked();
        let shared = self.beside(|e, id| {
            held.restart(chunk);
            let mut known = true;
            let mut left = keys.iter();
            e.shared_reads(id, view, keys, |read| {
                known = read.err().is_none_or(|base| base.files.is_some());
                match left.next().filter(|_| known) {
                    Some(key) => held.take(key, read, chunk, waiting),
                    None => ControlFlow::Break(()),
                }
            })?;
            known.then_some(())
        });
        if shared.is_none() {
            let look = |e: &mut Engine, id: TxnId| {
                held.restart(chunk);
                for key in keys {
                    match e.read_at(id, view, key)? {
                        Step::Done(read) if !is_known(&read) => {
                            return Ok(Step::Done(read.map(|_| ())));
                        }
                        Step::Done(read) => {
                            let read = match &read {
                                Memory::Has(v) => Ok(*v),
                                Memory::Below(base) => Err(base),
                            };
                            if held.take(key, read, chunk, waiting).is_break() {
                                break;
                            }
                        }
                        Step::Wait(n) => return Ok(Step::Wait(n)),
                    }
                }
                Ok(Step::Done(Memory::Has(())))
            };
            self.ask(Waits::Commit, look).await?;
        }
        let Held { rows, below, base } = held;
        let mut found = Vec::new();
        if let Some(base) = base {
            let asked: Vec<&[u8]> = below.iter().map(|i| keys[*i as usize]).collect();
            found = self.below_many(&base, &asked, chunk.known).await?;
        }
        // The files may have answered fewer.
        let end = below.get(found.len()).map_or(rows.len(), |i| *i as usize);
        let mut found = below.iter().zip(found).peekable();
        let mut taken = 0;
        for (i, (row, key)) in rows.iter().zip(keys).enumerate().take(end) {
            let below = found.next_if(|(at, _)| **at as usize == i);
            let value = below.and_then(|(_, f)| f).and_then(|f| f.value);
            let row = row.or_else(|| value.map(|v| chunk.lent(key, v)));
            taken += row.map_or(0, |row| chunk.add(row));
            if taken >= ANSWER_BYTES {
                return Ok(i + 1);
            }
        }
        Ok(end)
    }

    /// What the files say of the first of `keys`, one at least.
    async fn below_many(
        &self,
        base: &Base,
        keys: &[&[u8]],
        known: bool,
    ) -> Result<Vec<Option<Found>>, StoreError> {
        let files = base.files.as_ref().expect("asked until they are known");
        let bucket = self.store.files().of(base.bucket);
        let got = bucket.get_many(files, keys, base.ts, known).await;
        got.map_err(|e| StoreError::from(&e))
    }
}
