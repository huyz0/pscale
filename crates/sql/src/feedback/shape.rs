//! What a piece of a plan is found by: a hash of its tables and conditions, once with the values of its
//! constants and once without. Column ids differ from statement to statement, so a column is named by the
//! relation it is of and its place there.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::mem::discriminant;

use pscale_exec::types::Datum;

use crate::ir::{ColId, Expr, Rel};
use crate::plan::slot::{Slot, slot_to_param};

/// A hash that is the same in each run of the program.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hash(u64);

impl Hash {
    pub(crate) fn new(tag: u64) -> Hash {
        Hash(0xcbf2_9ce4_8422_2325).with(tag)
    }

    pub(crate) fn with(self, v: u64) -> Hash {
        // SplitMix64's last step.
        let mut x = (self.0 ^ v).wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Hash(x ^ (x >> 31))
    }

    fn add(&mut self, v: u64) {
        *self = self.with(v);
    }

    /// Adds what `v` is printed as.
    fn print(&mut self, v: &impl std::fmt::Debug) {
        // Writing to a hash does not fail.
        let _ = write!(self, "{v:?}");
        self.add(u64::MAX);
    }

    pub(crate) fn get(self) -> u64 {
        self.0
    }
}

impl Write for Hash {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for c in s.as_bytes().chunks(8) {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            self.add(u64::from_le_bytes(b) ^ ((c.len() as u64) << 60));
        }
        Ok(())
    }
}

/// What the counts of a piece are kept under when it was asked for some keys only.
pub(crate) fn sampled(key: u64) -> u64 {
    Hash::new(1).with(key).get()
}

/// The hash of a constant's value.
pub(crate) fn of_value(v: &Datum) -> u64 {
    let mut h = Hash::new(2);
    h.print(v);
    h.get()
}

/// A relation or a condition: its hash without the values of its constants, and which parameters those
/// are, in the order that they are met.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Atom {
    pub hash: u64,
    pub params: Vec<u32>,
}

/// What a piece is looked up by: with the values of its constants, and without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub exact: u64,
    pub loose: u64,
}

impl Key {
    /// That of no relation yet.
    pub(crate) const NONE: Key = Key { exact: 0, loose: 0 };

    /// The same piece with `atom` too, in whatever order they come; `value` gives the hashes of the
    /// constants' values, none for a parameter of the statement's own.
    pub(crate) fn with(self, atom: &Atom, value: impl Fn(u32) -> Option<u64>) -> Key {
        let loose = Hash::new(3).with(atom.hash);
        let values = atom.params.iter().filter_map(|n| value(*n));
        let exact = values.fold(loose, Hash::with);
        Key {
            exact: self.exact.wrapping_add(exact.get()),
            loose: self.loose.wrapping_add(loose.get()),
        }
    }
}

/// The names of columns, and the literals that have not become parameters yet.
#[derive(Default)]
pub(crate) struct Shaper {
    names: BTreeMap<ColId, u64>,
    pub slots: Vec<Slot>,
    by_loc: BTreeMap<(u32, u32, i32), u32>,
    /// It met something that means one thing in this statement and another in the next.
    foreign: bool,
}

/// Literals that have not become parameters are numbered from here.
pub(crate) const LITERALS: u32 = 1 << 30;

impl Shaper {
    /// The atom of relation `r`, whose columns are named by it from now on; none if another statement
    /// may say the same and mean other rows. The tables that it reads go to `tables`, which is empty.
    pub(crate) fn rel(&mut self, r: &Rel, tables: &mut Vec<u32>) -> Option<Atom> {
        self.foreign = false;
        let mut atom = Atom {
            hash: 0,
            params: Vec::new(),
        };
        let mut hash = Hash::new(4);
        self.walk(r, &mut hash, &mut atom.params, tables);
        atom.hash = hash.get();
        for (i, (id, _)) in r.output().into_iter().enumerate() {
            let name = Hash::new(5).with(atom.hash).with(i as u64);
            self.names.insert(id, name.get());
        }
        (!self.foreign).then_some(atom)
    }

    fn walk(&mut self, r: &Rel, h: &mut Hash, params: &mut Vec<u32>, tables: &mut Vec<u32>) {
        h.print(&discriminant(r));
        match r {
            Rel::Scan { table, cols } => {
                h.add(u64::from(table.id));
                // Of the same table twice, the first and the second.
                let nth = tables.len() as u64;
                tables.push(table.id);
                for (i, id) in cols.iter().enumerate() {
                    let name = Hash::new(6).with(nth).with(i as u64);
                    self.names.insert(*id, name.get());
                }
            }
            Rel::Join { kind, .. } => h.print(kind),
            Rel::Common(_) | Rel::Lateral { .. } | Rel::Write(..) | Rel::With { .. } => {
                self.foreign = true;
            }
            Rel::Aggregate { groups, aggs, .. } => {
                h.add(groups.len() as u64);
                for (_, a) in aggs {
                    h.add(u64::from(a.oid));
                    h.add(u64::from(a.distinct));
                }
            }
            Rel::Window { frame, calls, .. } => {
                h.print(&discriminant(&frame.start));
                h.print(&discriminant(&frame.end));
                calls.iter().for_each(|(_, c)| h.add(u64::from(c.oid)));
            }
            Rel::Limit { limit, .. } => h.add(u64::from(limit.is_some())),
            Rel::Ranking { column, .. } => h.add(self.names.get(column).copied().unwrap_or(0)),
            Rel::Values { rows, .. } => h.add(rows.len() as u64),
            Rel::Expand { sets, outer, .. } => {
                sets.iter().for_each(|s| h.print(&s.func));
                h.add(u64::from(*outer));
            }
            _ => {}
        }
        for i in r.inputs() {
            self.walk(i, h, params, tables);
        }
        // What it makes has names by the order it is met in.
        let inner: Vec<ColId> = { r.output().into_iter() }
            .map(|(id, _)| id)
            .filter(|id| !self.names.contains_key(id))
            .collect();
        r.each_expr(|e| self.walk_expr(e, h, params));
        for (i, id) in inner.into_iter().enumerate() {
            let name = h.with(i as u64);
            self.names.insert(id, name.get());
        }
        h.add(7);
    }

    /// The atom of a condition over relations that have names; none as for [`rel`](Self::rel).
    pub(crate) fn expr(&mut self, e: &Expr) -> Option<Atom> {
        self.foreign = false;
        let (mut hash, mut params) = (Hash::new(8), Vec::new());
        self.walk_expr(e, &mut hash, &mut params);
        let atom = Atom {
            hash: hash.get(),
            params,
        };
        (!self.foreign).then_some(atom)
    }

    fn walk_expr(&mut self, e: &Expr, h: &mut Hash, params: &mut Vec<u32>) {
        let mut literal = false;
        e.visit(&mut |e| literal |= matches!(e, Expr::Const { slot: Some(_), .. }));
        if !literal {
            return self.put(e, h, params);
        }
        // As the plan that is kept for other constants has it.
        let mut e = e.clone();
        slot_to_param(&mut e, LITERALS, &mut self.slots, &mut self.by_loc);
        self.put(&e, h, params);
    }

    fn put(&mut self, e: &Expr, h: &mut Hash, params: &mut Vec<u32>) {
        h.print(&discriminant(e));
        match e {
            Expr::Col { id, .. } => match self.names.get(id) {
                Some(name) => h.add(*name),
                None => self.foreign = true,
            },
            Expr::Const { value, ty, .. } => {
                h.print(value);
                h.add(u64::from(ty.oid));
            }
            Expr::Param { n, ty } => {
                params.push(*n);
                h.add(u64::from(ty.oid));
            }
            Expr::Cast { ty, .. } => {
                h.add(u64::from(ty.oid));
                h.add(ty.typmod as u64);
            }
            Expr::Op { oid, .. } | Expr::Func { oid, .. } | Expr::Set { oid, .. } => {
                h.add(u64::from(*oid));
            }
            Expr::IsNull { negated, .. } => h.add(u64::from(*negated)),
            Expr::BoolTest { test, .. } => h.print(test),
            Expr::Distinct { eq, negated, .. } => {
                h.add(u64::from(*eq));
                h.add(u64::from(*negated));
            }
            Expr::Case { operand, whens, .. } => {
                h.add(u64::from(operand.is_some()));
                h.add(whens.len() as u64);
            }
            Expr::Extreme { greatest, .. } => h.add(u64::from(*greatest)),
            Expr::InList { list, op, all, .. } => {
                h.add(list.len() as u64);
                h.add(u64::from(*op));
                h.add(u64::from(*all));
            }
            Expr::Array { form, .. } => h.print(form),
            Expr::Agg { index, .. } | Expr::Window { index, .. } => h.add(*index as u64),
            Expr::Init { .. } | Expr::Subplan { .. } | Expr::Subquery { .. } => {
                self.foreign = true;
            }
            Expr::And(_)
            | Expr::Or(_)
            | Expr::Not(_)
            | Expr::Coalesce { .. }
            | Expr::NullIf { .. } => {}
        }
        for c in e.children() {
            self.put(c, h, params);
        }
        h.add(9);
    }
}
