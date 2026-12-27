//! What is noted while the joins of a statement are ordered: which pieces the plan has, by what they
//! are found, and what the counts tell of them.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_exec::ops::Piece;
use pscale_exec::scalar::eval::Env;

use super::shape::{LITERALS, Shaper, of_value};
use super::{Atom, History, Of, Part};
use crate::ir::{ColId, Expr, Rel};
use crate::plan::{Slot, rows_of};

/// Table ids from here on are not of tables (`plan::program`).
const NO_TABLE: u32 = u32::MAX - 15;

/// Those before are of Postgres's catalogs. The rows of these are not counted: tools take the order in which
/// such a query happens to give its rows for the order there is, so its plan is to stay.
const FIRST_TABLE: u32 = 16_384;

#[derive(Debug, Default)]
struct Pieces {
    parts: Vec<Part>,
    /// The numbers of the scans, by their first columns.
    scans: BTreeMap<ColId, u8>,
}

/// The notes on one statement.
#[derive(Debug)]
pub(crate) struct Notes {
    history: Arc<History>,
    /// The hashes of the slots' values, and the number of the parameter before the first.
    values: Vec<Option<u64>>,
    first: u32,
    pieces: RefCell<Pieces>,
}

fn hashes(slots: &[Slot], env: &Env<'_>) -> Vec<Option<u64>> {
    // One that is not a value of its type fails when the statement runs.
    let hash = |s: &Slot| s.datum(&s.value, env).ok().map(|v| of_value(&v));
    slots.iter().map(hash).collect()
}

impl Notes {
    /// `slots` are the parameters after the `first`, their values read under `env`.
    pub(crate) fn new(history: Arc<History>, slots: &[Slot], first: u32, env: &Env<'_>) -> Notes {
        Notes {
            history,
            values: hashes(slots, env),
            first,
            pieces: RefCell::default(),
        }
    }

    /// The number of the scan whose first column is `id`, 0 if its rows are not counted.
    pub(crate) fn scan(&self, id: Option<&ColId>) -> u8 {
        let pieces = self.pieces.borrow();
        id.and_then(|id| pieces.scans.get(id)).copied().unwrap_or(0)
    }

    /// The history and the pieces that the plan is to count.
    pub(crate) fn done(self) -> (Arc<History>, Vec<Part>) {
        (self.history, self.pieces.into_inner().parts)
    }

    /// Numbers the scans of `r`: a bit for each, none if one has no number.
    fn number(&self, r: &Rel) -> Option<u64> {
        let mut pieces = self.pieces.borrow_mut();
        let mut all = Some(0);
        r.walk(&mut |r| {
            let Rel::Scan { table, cols } = r else { return };
            let next = pieces.scans.len() as u8 + 1;
            let n = cols
                .first()
                .filter(|_| (FIRST_TABLE..NO_TABLE).contains(&table.id))
                .and_then(|c| {
                    let known = pieces.scans.get(c).copied();
                    known.or_else(|| (next <= 64).then(|| *pieces.scans.entry(*c).or_insert(next)))
                });
            all = all.zip(n).map(|(all, n)| all | 1 << (n - 1));
        });
        all.filter(|all| *all != 0)
    }
}

/// A relation of a join group.
#[derive(Clone, Debug)]
struct Leaf {
    atom: Arc<Atom>,
    scans: u64,
    tables: Vec<(u32, f64)>,
}

/// What is known of the sets of relations of one join group, which are given as masks.
pub(crate) struct Counted<'a> {
    notes: &'a Notes,
    shaper: Shaper,
    leaves: Vec<Option<Leaf>>,
    /// The conditions and what they read, unless one has no shape.
    conds: Option<Vec<(Arc<Atom>, u64)>>,
    /// The hashes of literals that no slot stands for.
    literals: Vec<Option<u64>>,
    /// The rows of the sets looked up.
    known: BTreeMap<u64, Option<f64>>,
    /// The places of the relations among the pieces.
    at: BTreeMap<u64, usize>,
}

fn product(set: u64, rows: &[f64]) -> f64 {
    let within = |(i, rows): (usize, &f64)| (set & (1 << i) != 0).then_some(rows.max(1.0));
    rows.iter().enumerate().filter_map(within).product()
}

impl<'a> Counted<'a> {
    pub(crate) fn new(notes: &'a Notes) -> Counted<'a> {
        Counted {
            notes,
            shaper: Shaper::default(),
            leaves: Vec::new(),
            conds: Some(Vec::new()),
            literals: Vec::new(),
            known: BTreeMap::new(),
            at: BTreeMap::new(),
        }
    }

    /// Adds the next relation, as it is before its own joins are ordered.
    pub(crate) fn leaf(&mut self, r: &Rel) {
        let mut tables = Vec::new();
        let atom = self.shaper.rel(r, &mut tables);
        let scans = self.notes.number(r);
        let mut rows = Vec::new();
        r.walk(&mut |r| {
            if let Rel::Scan { table, .. } = r {
                rows.push((table.id, rows_of(table)));
            }
        });
        rows.sort_by_key(|t| t.0);
        self.leaves.push(atom.zip(scans).map(|(atom, scans)| Leaf {
            atom: Arc::new(atom),
            scans,
            tables: rows,
        }));
    }

    /// Adds a condition over the relations `rels`, once all of these are there.
    pub(crate) fn cond(&mut self, e: &Expr, rels: u64) {
        let atom = self.shaper.expr(e).filter(|_| rels != 0);
        self.conds = self.conds.take().zip(atom).map(|(mut all, atom)| {
            all.push((Arc::new(atom), rels));
            all
        });
    }

    /// Reads the literals, once all is there.
    pub(crate) fn ready(&mut self) {
        self.literals = hashes(&self.shaper.slots, &Env::default());
    }

    /// The piece that gives the rows of `set`, if they can be counted.
    fn part(&self, set: u64) -> Option<Part> {
        let leaf = set.is_power_of_two();
        let within = (0..self.leaves.len()).filter(|i| set & (1 << i) != 0);
        let leaves: Vec<&Leaf> = within
            .map(|i| self.leaves[i].as_ref())
            .collect::<Option<_>>()?;
        let mut atoms: Vec<_> = leaves.iter().map(|l| Arc::clone(&l.atom)).collect();
        if !leaf {
            let conds = self.conds.as_ref()?.iter();
            let conds = conds.filter(|(_, rels)| rels & !set == 0);
            atoms.extend(conds.map(|(a, _)| Arc::clone(a)));
        }
        let mut tables: Vec<_> = leaves
            .iter()
            .flat_map(|l| l.tables.iter().copied())
            .collect();
        tables.sort_by_key(|t| t.0);
        Some(Part {
            piece: Piece {
                scans: leaves.iter().fold(0, |all, l| all | l.scans),
                leaf,
            },
            atoms,
            tables,
            leaves: Vec::new(),
            rows: 0.0,
            counted: false,
        })
    }

    /// The rows that `set` is known to give, where the relations have the rows `all`.
    pub(crate) fn rows(&mut self, set: u64, all: &[f64]) -> Option<f64> {
        if let Some(rows) = self.known.get(&set) {
            return *rows;
        }
        let rows = self.part(set).and_then(|p| {
            let value = |n: u32| match n.checked_sub(LITERALS + 1) {
                Some(i) => *self.literals.get(i as usize)?,
                None => {
                    let i = n.checked_sub(self.notes.first + 1)?;
                    *self.notes.values.get(i as usize)?
                }
            };
            let sizes: Vec<f64> = p.tables.iter().map(|t| t.1).collect();
            let of = Of {
                sizes: &sizes,
                product: (!p.piece.leaf).then(|| product(set, all)),
            };
            self.notes.history.rows(p.key(value), &of)
        });
        self.known.insert(set, rows);
        rows
    }

    /// Whether something was counted at all.
    pub(crate) fn is_new(&self) -> bool {
        self.notes.history.is_empty()
    }

    /// Notes that the plan has a piece that gives the rows of `set`, and is made for `rows` of them.
    /// The relations have the rows `all`; they are noted before their joins.
    pub(crate) fn takes(&mut self, set: u64, rows: f64, all: &[f64]) {
        let counted = self.rows(set, all).is_some();
        if let Some(part) = self.part(set) {
            let mut pieces = self.notes.pieces.borrow_mut();
            if part.piece.leaf {
                self.at.insert(set, pieces.parts.len());
            }
            let leaves = self.at.iter().filter(|(leaf, _)| *leaf & set != 0);
            let leaves = leaves.map(|(_, at)| *at).collect();
            pieces.parts.push(Part {
                leaves,
                rows,
                counted,
                ..part
            });
        }
    }
}
