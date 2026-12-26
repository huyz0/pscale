//! Foreign keys as `pg_constraint` has them.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use pscale_catalog::Table;
use pscale_exec::Result;
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::foreign::ForeignKey;

use super::{BTREE, Of, Wanted, char, class, shorts, text};
use crate::files;

/// The operator of a family that says whether two values of these types are equal
/// (`get_opfamily_member`).
fn equality(family: u32, left: u32, right: u32) -> Option<u32> {
    static ALL: OnceLock<BTreeMap<(u32, u32, u32), u32>> = OnceLock::new();
    // `BTEqualStrategyNumber`.
    let equal = "3";
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_amop");
        let names = ["amopfamily", "amoplefttype", "amoprighttype", "amopopr"];
        let [family, left, right, operator] = names.map(|c| f.column(c));
        let [strategy, method] = ["amopstrategy", "amopmethod"].map(|c| f.column(c));
        rows.filter(|r| r.text(strategy) == equal && r.number(method) == BTREE)
            .map(|r| {
                let of = (r.number(family), r.number(left), r.number(right));
                (of, r.number(operator))
            })
            .collect()
    });
    all.get(&(family, left, right)).copied()
}

/// The family of an operator class, and the type that it takes.
fn family(class: u32) -> Option<(u32, u32)> {
    static ALL: OnceLock<BTreeMap<u32, (u32, u32)>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_opclass");
        let [oid, family, takes] = ["oid", "opcfamily", "opcintype"].map(|c| f.column(c));
        rows.map(|r| (r.number(oid), (r.number(family), r.number(takes))))
            .collect()
    });
    all.get(&class).copied()
}

/// What compares a column of type `key` with one of type `from` that refers to it, two keys, and two that
/// refer (`ATAddForeignKeyConstraint`).
fn operators(key: u32, from: u32) -> [u32; 3] {
    let Some((family, takes)) = family(class(BTREE, key, None)) else {
        return [0; 3];
    };
    let keys = equality(family, takes, takes).unwrap_or_default();
    let mixed = equality(family, takes, from).zip(equality(family, from, from));
    match mixed {
        Some((mixed, own)) => [mixed, keys, own],
        // After an implicit cast.
        None => [keys; 3],
    }
}

/// The foreign key of the whole table that `k`, one of a partition, is a part of. The two have the same
/// name.
pub(super) fn whole_of(of: &Of<'_>, k: &ForeignKey) -> Option<u32> {
    let part = of.catalog.by_id(k.table)?.part.as_ref()?;
    let mut all = of.catalog.by_id(part.parent)?.foreign.iter();
    all.find(|w| w.name == k.name).map(|w| w.id)
}

/// The row of `k`, a foreign key of `t`.
fn row(of: &Of<'_>, t: &Table, k: &ForeignKey) -> Result<Vec<Datum>> {
    use Datum::{Bool, Int2, Null, Oid};
    let Some(to) = of.catalog.by_id(k.of) else {
        return Ok(Vec::new());
    };
    let each = k.columns.iter().zip(&k.keys);
    let each = each.map(|(c, key)| {
        let (c, key) = (&t.def.columns[*c], &to.def.columns[*key]);
        operators(key.ty.oid, c.ty.oid)
    });
    let each: Vec<[u32; 3]> = each.collect();
    let operators = |n: usize| {
        let all = each.iter().map(|o| Datum::Oid(o[n]));
        super::list(TypeKind::Oid, all.collect())
    };
    let whole = whole_of(of, k);
    let letter = |l: &str| char(l.as_bytes()[0]);
    Ok(vec![
        Oid(k.id),
        text(&k.name),
        Oid(of.schema(&t.def.schema).unwrap_or_default()),
        char(b'f'),
        Bool(k.deferrable),
        Bool(k.deferred),
        Bool(k.valid),
        Oid(k.table),
        Oid(0),
        Oid(k.index),
        Oid(whole.unwrap_or(0)),
        Oid(k.of),
        letter(k.on_update.letter()),
        letter(k.on_delete.letter()),
        char(if k.full { b'f' } else { b's' }),
        Bool(whole.is_none()),
        Int2(whole.is_some().into()),
        Bool(whole.is_none() && !t.is_divided()),
        shorts(k.columns.iter().map(|c| t.attnum(*c)))?,
        shorts(k.keys.iter().map(|c| to.attnum(*c)))?,
        operators(0)?,
        operators(1)?,
        operators(2)?,
        match k.set.is_empty() {
            true => Null,
            false => shorts(k.set.iter().map(|c| t.attnum(*c)))?,
        },
        Null,
        Null,
    ])
}

/// Those of the database's own tables.
pub(super) fn foreign(
    of: &Of<'_>,
    wanted: &Wanted,
    to: &mut dyn FnMut(&[Datum]) -> Result<()>,
) -> Result<()> {
    for t in of.catalog.tables() {
        for k in t.foreign.iter().filter(|k| wanted.has(k.id)) {
            let row = row(of, t, k)?;
            if !row.is_empty() {
                to(&row)?;
            }
        }
    }
    Ok(())
}
