//! Charging the budget before a state's vectors grow ("reserve before
//! allocating"): each vector reserved to its new capacity once the budget
//! has accepted the bytes.

use super::pick::{Kept, Pick};
use super::spread::{Spread, groups};
use super::state::State;
use crate::error::Result;

impl State {
    /// Grows the vectors to hold `groups` groups without reallocating,
    /// telling `charge` the bytes first; `strings` bounds the string bytes
    /// the next update may add over `rows` rows.
    pub(super) fn reserve(
        &mut self,
        groups: usize,
        strings: usize,
        rows: usize,
        charge: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        fn room<T>(
            v: &mut Vec<T>,
            groups: usize,
            charge: &mut dyn FnMut(usize) -> Result<()>,
        ) -> Result<()> {
            if groups > v.capacity() {
                let cap = groups.max(2 * v.capacity());
                // While the values move both buffers are there; what is held is counted anew
                // after each batch.
                charge(cap * std::mem::size_of::<T>())?;
                v.reserve_exact(cap - v.len());
            }
            Ok(())
        }
        match self {
            State::Count { n, .. } => room(n, groups, charge),
            State::Int { sum, n, .. } => {
                room(sum, groups, charge)?;
                room(n, groups, charge)
            }
            State::Float4Sum { sum, n } => {
                room(sum, groups, charge)?;
                room(n, groups, charge)
            }
            State::FloatSum { sum, n } => {
                room(sum, groups, charge)?;
                room(n, groups, charge)
            }
            State::FloatAvg { n, sx, sxx } => {
                room(n, groups, charge)?;
                room(sx, groups, charge)?;
                room(sxx, groups, charge)
            }
            State::Num { sum, n, .. } => {
                room(sum, groups, charge)?;
                room(n, groups, charge)
            }
            State::Pick(Pick { vals, set, .. }) => {
                room(set, groups, charge)?;
                match vals {
                    Kept::Ints(v) => room(v, groups, charge),
                    Kept::Floats(v) => room(v, groups, charge),
                    Kept::Nums(v) => room(v, groups, charge),
                    Kept::Wides(v) => room(v, groups, charge),
                    Kept::Intervals(v) => room(v, groups, charge),
                    Kept::Bytes(v, _) => {
                        room(v, groups, charge)?;
                        // A string copied in may at most double its buffer,
                        // which holds at least 8 bytes.
                        charge(2 * strings + 8 * rows)
                    }
                }
            }
            State::Vectors(v) => {
                room(&mut v.sums, groups, charge)?;
                room(&mut v.n, groups, charge)?;
                // Each element that begins a sum is kept in twice its bytes.
                charge(2 * strings)
            }
            State::Spans { v, .. } => room(v, groups, charge),
            State::Bits(_, v) => room(v, groups, charge),
            State::Spread(s) => groups!(s, v => room(v, groups, charge)),
            State::Bool { v, .. } => room(v, groups, charge),
            State::None => Ok(()),
        }
    }
}
