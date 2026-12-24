//! One group's state: copied into another's groups, and begun anew.

use super::pick::{Kept, Pick};
use super::spread::Spread;
use super::state::State;

impl State {
    /// Copies the one group of `from`, a state of the same aggregate, to group `g`.
    pub(super) fn put(&mut self, g: usize, from: &State) {
        match (self, from) {
            (State::Count { n, .. }, State::Count { n: m, .. }) => n[g] = m[0],
            (State::Int { sum, n, .. }, State::Int { sum: s, n: m, .. }) => {
                (sum[g], n[g]) = (s[0], m[0]);
            }
            (State::FloatSum { sum, n }, State::FloatSum { sum: s, n: m }) => {
                (sum[g], n[g]) = (s[0], m[0]);
            }
            (State::Float4Sum { sum, n }, State::Float4Sum { sum: s, n: m }) => {
                (sum[g], n[g]) = (s[0], m[0]);
            }
            (
                State::FloatAvg { n, sx, sxx },
                State::FloatAvg {
                    n: m,
                    sx: x,
                    sxx: q,
                },
            ) => {
                (n[g], sx[g], sxx[g]) = (m[0], x[0], q[0]);
            }
            (State::Num { sum, n, .. }, State::Num { sum: s, n: m, .. }) => {
                (sum[g], n[g]) = (s[0], m[0]);
            }
            (State::Spans { v, .. }, State::Spans { v: w, .. }) => v[g] = w[0],
            (State::Vectors(v), State::Vectors(w)) => v.put(g, w),
            (State::Pick(p), State::Pick(q)) => p.put(g, q),
            (State::Bool { v, .. }, State::Bool { v: w, .. }) => v[g] = w[0],
            (State::Bits(_, v), State::Bits(_, w)) => v[g] = w[0],
            (State::Spread(s), State::Spread(t)) => s.put(g, t),
            _ => {}
        }
    }
}

impl State {
    /// Empties the one group.
    pub(super) fn restart(&mut self) {
        match self {
            // What it holds is overwritten, but for a sum's.
            State::Pick(p) => {
                p.set[0] = false;
                if let Kept::Ints(v) = &mut p.vals {
                    v[0] = 0;
                }
            }
            State::Vectors(v) => v.restart(),
            _ => {
                self.resize(0);
                self.resize(1);
            }
        }
    }

    /// The bytes that a copy of the one group takes beside its place.
    pub(super) fn heap_of_one(&self) -> usize {
        match self {
            State::Pick(Pick {
                vals: Kept::Bytes(v, _),
                ..
            }) => v[0].len(),
            State::Vectors(v) => 8 * v.sums[0].len(),
            _ => 0,
        }
    }
}

impl Spread {
    fn put(&mut self, g: usize, from: &Spread) {
        match (self, from) {
            (Spread::Ints(_, v), Spread::Ints(_, w)) => v[g] = w[0],
            (Spread::Nums(_, v), Spread::Nums(_, w)) => v[g] = w[0],
            (Spread::Floats(_, v), Spread::Floats(_, w)) => v[g] = w[0],
            (Spread::Regr(_, v), Spread::Regr(_, w)) => v[g] = w[0],
            _ => {}
        }
    }
}

impl Pick {
    fn put(&mut self, g: usize, from: &Pick) {
        self.set[g] = from.set[0];
        match (&mut self.vals, &from.vals) {
            (Kept::Ints(v), Kept::Ints(w)) => v[g] = w[0],
            (Kept::Floats(v), Kept::Floats(w)) => v[g] = w[0],
            (Kept::Nums(v), Kept::Nums(w)) => v[g] = w[0],
            (Kept::Wides(v), Kept::Wides(w)) => v[g] = w[0],
            (Kept::Intervals(v), Kept::Intervals(w)) => v[g] = w[0],
            (Kept::Bytes(v, heap), Kept::Bytes(w, _)) => {
                *heap += w[0].len();
                v[g].clone_from(&w[0]);
            }
            _ => {}
        }
    }
}
