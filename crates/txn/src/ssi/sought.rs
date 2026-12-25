//! What a search by an index was for: which rows would have been found, had they been there.

use std::fmt;
use std::sync::Arc;

type Finds = dyn Fn(&[u8]) -> bool + Send + Sync;

/// What the search itself takes beside what it holds.
const OVERHEAD: usize = 256;

/// Whether a search finds a row, by its value. It is asked under the engine's lock, of rows that others write
/// meanwhile, as long as that takes no more work than there is room for.
#[derive(Clone)]
pub struct Sought {
    finds: Arc<Finds>,
    bytes: usize,
    price: usize,
}

impl Sought {
    /// `finds`, which holds about so many `bytes`. To ask it takes `price` for each byte of the row, where 1 is
    /// about what it costs to look at the byte once or twice.
    pub fn new(
        bytes: usize,
        price: usize,
        finds: impl Fn(&[u8]) -> bool + Send + Sync + 'static,
    ) -> Self {
        Sought {
            finds: Arc::new(finds),
            bytes: OVERHEAD + bytes,
            price,
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
}

/// The tests of one call into the engine, which holds its lock for them. What there is no more room for may be found.
#[derive(Debug)]
pub(crate) struct Tests {
    room: usize,
}

impl Tests {
    /// So many bytes of rows at the price 1.
    const ROOM: usize = 256 << 10;
    /// What each test costs at the least.
    const EACH: usize = 1 << 10;

    pub(crate) fn new() -> Self {
        Tests { room: Self::ROOM }
    }

    /// Whether `sought` finds `row`, or may.
    pub(crate) fn finds(&mut self, sought: &Sought, row: &[u8]) -> bool {
        let cost = row.len().saturating_mul(sought.price).max(Self::EACH);
        match self.room.checked_sub(cost) {
            Some(room) => {
                self.room = room;
                (sought.finds)(row)
            }
            None => {
                // Neither for a cheaper one after it, so that it ends soon.
                self.room = 0;
                true
            }
        }
    }
}

impl fmt::Debug for Sought {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sought").finish_non_exhaustive()
    }
}
