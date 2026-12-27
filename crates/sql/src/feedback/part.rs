//! What a piece of a plan was taken to give, and what a run says of that.

use std::sync::Arc;

use pscale_exec::ops::{Gave, Piece};

use super::{Atom, Key, work};

/// A scan that was asked for some keys tells which share its filter keeps by the rows that it read, and
/// what was thought before counts as so many more. Once it read [`SAMPLE`] it can say that a plan is off.
const THOUGHT: f64 = 8.0;
const SAMPLE: u64 = 64;

/// A piece of a plan, and what it was taken to give.
#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub piece: Piece,
    /// Its relations and conditions.
    pub atoms: Vec<Arc<Atom>>,
    /// The tables it reads and their rows, by id.
    pub tables: Vec<(u32, f64)>,
    /// The places of its relations among the pieces.
    pub leaves: Vec<usize>,
    pub rows: f64,
    /// Whether that was counted, not guessed.
    pub counted: bool,
}

impl Part {
    pub(crate) fn key(&self, value: impl Fn(u32) -> Option<u64>) -> Key {
        let atoms = self.atoms.iter();
        atoms.fold(Key::NONE, |key, a| key.with(a, &value))
    }

    /// The rows it gives of a table of `table`, and whether that is told by some of them, and if so by few.
    pub(super) fn gives(&self, gave: &Gave, table: f64) -> Option<Gives> {
        match gave.read {
            Some(read) if gave.by_key => {
                let thought = THOUGHT * (self.rows / table.max(1.0)).min(1.0);
                let share = (gave.rows as f64 + thought) / (read as f64 + THOUGHT);
                (read > 0).then_some(Gives {
                    rows: table * share,
                    sampled: true,
                    is_sure: read >= SAMPLE,
                })
            }
            _ => (gave.whole && !gave.by_key).then_some(Gives {
                rows: gave.rows as f64,
                sampled: false,
                is_sure: true,
            }),
        }
    }

    /// The work of a run for it, whose table has `table` rows: many are not looked up but all read.
    pub(super) fn work(&self, gave: &Gave, table: f64) -> f64 {
        let read = gave.read.unwrap_or(0) as f64;
        let read = match gave.looks_up {
            true => (read * work::LOOKED_UP).min(table * work::SCANNED),
            false => read * work::SCANNED,
        };
        read + gave.rows as f64 * work::JOINED
    }
}

/// What the counts of one run say of a piece.
pub(super) struct Gives {
    pub rows: f64,
    pub sampled: bool,
    pub is_sure: bool,
}
