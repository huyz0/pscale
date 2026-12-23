//! Reads of many keys at once.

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
    /// Looks at the keys in memory with `read`, which answers `None` for one that has to wait.
    /// Stops early at one that needs other files than those before it, and once the rows are many
    /// bytes: a scan's chunk of them if others are `waiting` for the lock.
    fn look<E>(
        &mut self,
        keys: &[&[u8]],
        chunk: &mut Chunk,
        waiting: impl Fn() -> bool,
        mut read: impl FnMut(&[u8], &mut dyn FnMut(&[u8]) -> Row) -> Result<Memory<Option<Row>>, E>,
    ) -> Result<Memory<()>, E> {
        chunk.restart();
        self.rows.clear();
        self.below.clear();
        self.base = None;
        for (i, key) in keys.iter().enumerate() {
            let row = match read(key, &mut |v| chunk.copied(key, v))? {
                Memory::Has(row) => row,
                m @ Memory::Below(_) if !is_known(&m) => return Ok(m.map(|_| ())),
                Memory::Below(base) => {
                    if self.base.as_ref().is_some_and(|b| *b != base) {
                        break;
                    }
                    self.base = Some(base);
                    self.below.push(i as u32);
                    None
                }
            };
            self.rows.push(row);
            let bytes = chunk.bytes();
            if bytes >= ANSWER_BYTES || bytes >= CHUNK_BYTES && waiting() {
                break;
            }
        }
        Ok(Memory::Has(()))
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
            let looked = held.look(keys, chunk, waiting, |key, row| {
                let v = e.shared_read(id, view, key).ok_or(())?;
                Ok::<_, ()>(v.map(|v| v.map(row)))
            });
            looked.ok().filter(is_known)
        });
        if shared.is_none() {
            let look = |e: &mut Engine, id: TxnId| {
                let looked = held.look(keys, chunk, waiting, |key, row| {
                    match e.read_at(id, view, key).map_err(Err)? {
                        Step::Done(v) => Ok(v.map(|v| v.map(row))),
                        Step::Wait(n) => Err(Ok(n)),
                    }
                });
                match looked {
                    Ok(m) => Ok(Step::Done(m)),
                    Err(Ok(n)) => Ok(Step::Wait(n)),
                    Err(Err(e)) => Err(e),
                }
            };
            self.ask(Waits::Commit, look).await?;
        }
        let Held { rows, below, base } = held;
        let mut found = Vec::new();
        if let Some(base) = base {
            let asked: Vec<&[u8]> = below.iter().map(|i| keys[*i as usize]).collect();
            found = self.below_many(&base, &asked).await?;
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
    ) -> Result<Vec<Option<Found>>, StoreError> {
        let files = base.files.as_ref().expect("asked until they are known");
        let bucket = self.store.files().of(base.bucket);
        let got = bucket.get_many(files, keys, base.ts).await;
        got.map_err(|e| StoreError::from(&e))
    }
}
