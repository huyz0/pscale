//! The rows of `pg_depend` that a database's own tables and sequences make.

use std::collections::BTreeSet;

use pscale_exec::Result;
use pscale_exec::types::Datum::{Int4, Oid};
use pscale_sql::{Needed, TableDef, check_columns, uses};

use super::defaults::default_numbers;
use super::foreign::whole_of;
use super::relations::{To, has_default};
use super::{Index, Of, char, indexes, views};
use crate::describe::inner;

// The system tables that the objects are in.
const CLASS: u32 = 1259;
const TYPE: u32 = 1247;
const ATTRDEF: u32 = 2604;
const CONSTRAINT: u32 = 2606;
const NAMESPACE: u32 = 2615;
const REWRITE: u32 = 2618;

/// An object by its table, its number and its column's.
type Address = (u32, u32, i32);

fn is_column(needed: Needed) -> bool {
    matches!(needed, Needed::Column(_))
}

/// The parts of `def` that name relations: it, the part and the relation.
fn named_by(def: &TableDef) -> Result<Vec<(u32, u32, u32)>> {
    let all = uses(def).map_err(inner)?.into_iter();
    Ok(all.map(|u| (def.id, u.part, u.of)).collect())
}

/// Those of each table: on its schema, its row type on it, and of its indexes, keys, defaults and `CHECK`s on its
/// columns, and of the last two on the relations that they name; those of each foreign key, on the
/// columns of both tables and the index that it goes by; those of each view, on its schema, its row type and its rule on it, that on what its query needs, and
/// of the defaults of its columns; and those of each sequence, on its schema and the column that it is of.
pub(super) fn depends(of: &Of<'_>, to: To<'_>) -> Result<()> {
    let mut one = |(class, object, column): Address, on: Address, kind: u8| {
        to(&[
            Oid(class),
            Oid(object),
            Int4(column),
            Oid(on.0),
            Oid(on.1),
            Int4(on.2),
            char(kind),
        ])
    };
    // A table, the default or the `CHECK` of it, and a relation which that names.
    let mut named = BTreeSet::new();
    let of_part = |named: &BTreeSet<_>, table, part| {
        let these = named.range((table, part, 0)..=(table, part, u32::MAX));
        these.map(|n: &(_, _, u32)| n.2).collect::<Vec<_>>()
    };
    for t in of.catalog.tables() {
        let table = t.def.id;
        let number = |column| i32::from(t.attnum(column));
        named.extend(named_by(&t.def)?);
        let namespace = of.schema(&t.def.schema).unwrap_or_default();
        one((CLASS, table, 0), (NAMESPACE, namespace, 0), b'n')?;
        one((TYPE, table, 0), (CLASS, table, 0), b'i')?;
        for c in t.def.divided.iter().flat_map(|d| &d.columns) {
            one((CLASS, table, number(*c)), (CLASS, table, 0), b'i')?;
        }
        if let Some(part) = &t.part {
            one((CLASS, table, 0), (CLASS, part.parent, 0), b'a')?;
        }
        for Index {
            id,
            columns,
            constraint,
            part_of,
            ..
        } in indexes(t)
        {
            let owner = match constraint {
                true => (CONSTRAINT, id, 0),
                false => (CLASS, id, 0),
            };
            if constraint {
                one((CLASS, id, 0), owner, b'i')?;
            }
            if let Some(whole) = part_of {
                one((CLASS, id, 0), (CLASS, whole, 0), b'P')?;
                one((CLASS, id, 0), (CLASS, table, 0), b'S')?;
                if constraint {
                    one(owner, (CONSTRAINT, whole, 0), b'P')?;
                    one(owner, (CLASS, table, 0), b'S')?;
                }
            }
            for (i, c) in columns.iter().enumerate() {
                if !columns[..i].contains(c) {
                    one(owner, (CLASS, table, number(*c)), b'a')?;
                }
            }
        }
        for c in &t.def.checks {
            let columns = check_columns(&t.def, c).map_err(inner)?;
            let check = (CONSTRAINT, c.id, 0);
            if columns.is_empty() {
                one(check, (CLASS, table, 0), b'a')?;
            }
            // A column of a table stands for the table too.
            let whole = columns.is_empty();
            let others = of_part(&named, table, c.id);
            for on in others.into_iter().filter(|on| whole || *on != table) {
                one(check, (CLASS, on, 0), b'n')?;
            }
            for column in columns {
                for kind in *b"an" {
                    one(check, (CLASS, table, number(column)), kind)?;
                }
            }
        }
    }
    for k in of.catalog.tables().flat_map(|t| &t.foreign) {
        let key = (CONSTRAINT, k.id, 0);
        let sides = [(k.table, &k.columns, b'a'), (k.of, &k.keys, b'n')];
        for (table, columns, kind) in sides {
            let Some(t) = of.catalog.by_id(table) else {
                continue;
            };
            for (i, c) in columns.iter().enumerate() {
                if !columns[..i].contains(c) {
                    one(key, (CLASS, table, t.attnum(*c).into()), kind)?;
                }
            }
        }
        one(key, (CLASS, k.index, 0), b'n')?;
        if let Some(whole) = whole_of(of, k) {
            one(key, (CONSTRAINT, whole, 0), b'P')?;
            one(key, (CLASS, k.table, 0), b'S')?;
        }
    }
    for v in of.catalog.views() {
        named.extend(named_by(&v.as_table())?);
    }
    for (oid, d) in default_numbers(of.catalog) {
        if has_default(&d.column)? {
            for on in of_part(&named, d.of, d.at as u32) {
                one((ATTRDEF, oid, 0), (CLASS, on, 0), b'n')?;
            }
            one((ATTRDEF, oid, 0), (CLASS, d.of, d.number.into()), b'a')?;
        }
    }
    for v in of.catalog.views() {
        let namespace = of.schema(&v.schema).unwrap_or_default();
        one((CLASS, v.id, 0), (NAMESPACE, namespace, 0), b'n')?;
        one((TYPE, v.id, 0), (CLASS, v.id, 0), b'i')?;
    }
    for v in of.catalog.queries() {
        let rule = (REWRITE, views::rule(v.id), 0);
        one(rule, (CLASS, v.id, 0), b'i')?;
        let needs = of.catalog.view_needs(v.id);
        for (on, needed) in needs {
            let table = of.catalog.by_id(*on);
            let on = match needed {
                // A column stands for its relation too.
                Needed::Whole if needs.iter().any(|n| n.0 == *on && is_column(n.1)) => continue,
                Needed::Whole => (CLASS, *on, 0),
                Needed::Column(at) => {
                    let number = table.map_or(*at as i32 + 1, |t| t.attnum(*at).into());
                    (CLASS, *on, number)
                }
                Needed::Key => match table.and_then(|t| indexes(t).find(|i| i.primary)) {
                    Some(key) => (CONSTRAINT, key.id, 0),
                    None => continue,
                },
            };
            one(rule, on, b'n')?;
        }
    }
    for s in of.catalog.sequences() {
        let namespace = of.schema(&s.schema).unwrap_or_default();
        one((CLASS, s.id, 0), (NAMESPACE, namespace, 0), b'n')?;
        if let Some(o) = s.owner {
            let kind = if o.identity.is_some() { b'i' } else { b'a' };
            let t = of.catalog.by_id(o.table);
            if let Some(n) = t.map(|t| t.attnum(o.column)) {
                one((CLASS, s.id, 0), (CLASS, o.table, n.into()), kind)?;
            }
        }
    }
    Ok(())
}
