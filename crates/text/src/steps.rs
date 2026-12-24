//! Counts what one call does and holds, so that its [`Watch`] is asked
//! seldom, and in time.

use crate::parser::Watch;

/// How many steps, of some nanoseconds each, are taken without asking.
const EVERY: usize = 1 << 14;
/// How many bytes are held without asking.
const FREE: usize = 1 << 12;

pub(crate) struct Steps<W> {
    watch: W,
    taken: usize,
    /// The bytes held now, and the most that the watch knows of.
    live: usize,
    held: usize,
}

impl<W: Watch> Steps<W> {
    pub fn new(watch: W) -> Self {
        Self {
            watch,
            taken: 0,
            live: 0,
            held: FREE,
        }
    }

    /// So many more steps.
    #[inline]
    pub fn take(&mut self, steps: usize) -> Result<(), W::Stop> {
        self.taken += steps;
        if self.taken >= EVERY {
            self.taken = 0;
            return self.watch.go_on();
        }
        Ok(())
    }

    /// So many more bytes, until they are given back.
    #[inline]
    pub fn hold(&mut self, bytes: usize) -> Result<(), W::Stop> {
        self.live += bytes;
        if self.live > self.held {
            self.watch.hold(self.live - self.held)?;
            self.held = self.live;
        }
        Ok(())
    }

    #[inline]
    pub fn give(&mut self, bytes: usize) {
        self.live -= bytes;
    }

    /// Makes room for so many more.
    pub fn grow<T>(&mut self, all: &mut Vec<T>, more: usize) -> Result<(), W::Stop> {
        let (len, before) = (all.len() + more, all.capacity());
        if len > before {
            // What is there moves, so for a moment both are held.
            let after = len.max(2 * before);
            self.hold(after * size_of::<T>())?;
            all.reserve_exact(after - all.len());
            self.give(before * size_of::<T>());
        }
        Ok(())
    }
}
