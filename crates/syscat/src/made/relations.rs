//! Tables, their columns, indexes, constraints and defaults.

use std::sync::OnceLock;

use pscale_catalog::Table;
use pscale_exec::Result;
use pscale_exec::scalar::Style;
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::types::SqlType;
use pscale_sql::{ColumnDef, check_columns, shown_default};

use super::{
    BTREE, HEAP, Index, Of, Wanted, char, indexes as indexes_of, list, numbers, schema, shorts,
    storage, text, xid,
};
use crate::describe::{Tree, inner};
use crate::files;
use crate::objects::OWNER;

use Datum::{Bool, Int2, Int4, Null, Oid};

type To<'a> = &'a mut dyn FnMut(&[Datum]) -> Result<()>;

/// The columns that a statement can name.
fn columns(t: &Table) -> impl Iterator<Item = &ColumnDef> {
    t.def.columns.iter().filter(|c| !c.is_hidden())
}

/// The number of a column, counted from 1.
fn number(ordinal: usize) -> i16 {
    ordinal as i16 + 1
}

pub(super) fn classes(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    let mut class = |t: &Table, id: u32, name: &str, index: Option<&Index<'_>>| {
        if !wanted.has(id) {
            return Ok(());
        }
        let options = index.and_then(|i| i.options.as_deref()).map(|o| {
            let all = o.split(',').map(text).collect();
            list(TypeKind::Text, all)
        });
        let width = index.map_or_else(|| columns(t).count(), |i| i.columns.len());
        to(&[
            Oid(id),
            text(name),
            Oid(schema(&t.def.schema).unwrap_or_default()),
            Oid(0),
            Oid(0),
            Oid(OWNER),
            Oid(index.map_or(HEAP, |i| i.method)),
            Oid(id),
            Oid(0),
            // Nobody counted a table; an index has a page from the start.
            Int4(index.is_some().into()),
            Datum::Float4(if index.is_some() { 0.0 } else { -1.0 }),
            Int4(0),
            Oid(0),
            Bool(index.is_none() && indexes_of(t).next().is_some()),
            Bool(false),
            char(b'p'),
            char(if index.is_some() { b'i' } else { b'r' }),
            Int2(width as i16),
            Int2(index.map_or(t.def.checks.len(), |_| 0) as i16),
            Bool(false),
            Bool(false),
            Bool(false),
            Bool(false),
            Bool(false),
            Bool(true),
            char(if index.is_some() { b'n' } else { b'd' }),
            Bool(false),
            Oid(0),
            xid(0),
            xid(0),
            Null,
            options.transpose()?.unwrap_or(Null),
            Null,
        ])
    };
    for t in wanted.tables(of.catalog) {
        class(t, t.def.id, &t.def.name, None)?;
        for i in indexes_of(t) {
            class(t, i.id, i.name, Some(&i))?;
        }
    }
    Ok(())
}

const NAME: u32 = 19;
const CSTRING: u32 = 2275;
/// "C", in `pg_collation`.
const C_COLLATION: u32 = 950;

/// The columns that every table has beside its own: number, name and type (`SysAtt`).
const SYSTEM_COLUMNS: [(i16, &str, u32); 6] = [
    (-6, "tableoid", 26),
    (-5, "cmax", 29),
    (-4, "xmax", 28),
    (-3, "cmin", 29),
    (-2, "xmin", 28),
    (-1, "ctid", 27),
];

pub(super) fn attributes(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    let mut attribute = |rel: u32, n: i16, c: &ColumnDef, of_index: bool| {
        // What an index keeps of a `name` (`opckeytype` of `name_ops`).
        let is_name = of_index && c.ty.oid == NAME;
        let mut s = storage(if is_name { CSTRING } else { c.ty.oid });
        if is_name {
            s.collation = C_COLLATION;
        }
        let dims = i16::from(pscale_sql::types::element_type(c.ty.oid).is_some());
        to(&[
            Oid(rel),
            text(&c.name),
            Oid(if is_name { CSTRING } else { c.ty.oid }),
            Int2(s.len),
            Int2(n),
            Int4(-1),
            Int4(c.ty.typmod),
            Int2(dims),
            Bool(s.by_value),
            char(s.align),
            char(s.storage),
            char(0),
            Bool(c.not_null && !of_index),
            Bool(!of_index && has_default(c)?),
            Bool(false),
            char(match c.identity.filter(|_| !of_index) {
                None => 0,
                Some(i) if i.always => b'a',
                Some(_) => b'd',
            }),
            char(0),
            Bool(false),
            Bool(true),
            Int2(0),
            Oid(s.collation),
            Null,
            Null,
            Null,
            Null,
            Null,
        ])
    };
    for t in wanted.tables(of.catalog) {
        if wanted.has(t.def.id) {
            for (n, name, ty) in SYSTEM_COLUMNS {
                let c = ColumnDef {
                    name: name.into(),
                    ty: SqlType::new(ty),
                    not_null: true,
                    default: None,
                    identity: None,
                    stats: None,
                };
                attribute(t.def.id, n, &c, false)?;
            }
            for (i, c) in columns(t).enumerate() {
                attribute(t.def.id, number(i), c, false)?;
            }
        }
        for index in indexes_of(t).filter(|i| wanted.has(i.id)) {
            for (i, &c) in index.columns.iter().enumerate() {
                attribute(index.id, number(i), &t.def.columns[c], true)?;
            }
        }
    }
    Ok(())
}

pub(super) fn indexes(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for t in wanted.tables(of.catalog) {
        for i in indexes_of(t).filter(|i| wanted.has(i.id)) {
            let types = || i.columns.iter().map(|c| t.def.columns[*c].ty.oid);
            let keys = i.columns.iter().map(|c| Int2(number(*c)));
            let width = i.columns.len() as i16;
            to(&[
                Oid(i.id),
                Oid(t.def.id),
                Int2(width),
                Int2(width),
                Bool(i.unique),
                Bool(false),
                Bool(i.primary),
                Bool(false),
                Bool(true),
                Bool(false),
                Bool(true),
                Bool(false),
                Bool(true),
                Bool(true),
                Bool(false),
                numbers(TypeKind::Int2Vector, keys)?,
                numbers(
                    TypeKind::OidVector,
                    types().map(|ty| Oid(storage(ty).collation)),
                )?,
                numbers(
                    TypeKind::OidVector,
                    types().map(|ty| Oid(class(i.method, ty, i.class))),
                )?,
                numbers(TypeKind::Int2Vector, i.columns.iter().map(|_| Int2(0)))?,
                Null,
                Null,
            ])?;
        }
    }
    Ok(())
}

/// An operator class (`pg_opclass`).
struct Class {
    oid: u32,
    method: u32,
    name: &'static str,
    takes: u32,
    default: bool,
}

/// `GetDefaultOpClass`, or the class called `name`.
pub(crate) fn class(method: u32, ty: u32, name: Option<&str>) -> u32 {
    static ALL: OnceLock<Vec<Class>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_opclass");
        let names = ["oid", "opcmethod", "opcname", "opcintype", "opcdefault"];
        let [oid, method, name, takes, default] = names.map(|c| f.column(c));
        rows.map(|r| Class {
            oid: r.number(oid),
            method: r.number(method),
            name: r.text(name),
            takes: r.number(takes),
            default: r.text(default) == "true",
        })
        .collect()
    });
    let of = |ty: u32| {
        let mut all = all.iter().filter(|c| c.method == method);
        all.find(|c| match name {
            Some(name) => c.name == name,
            None => c.default && c.takes == ty,
        })
    };
    // Types that are another's under a name of their own.
    let as_another = || match TypeKind::of_oid(ty)? {
        TypeKind::Varchar => of(25),
        TypeKind::Cidr => of(869),
        k if k.is_reg() => of(26),
        k if k.is_array() || k == TypeKind::Int2Vector => of(2277),
        _ => None,
    };
    of(ty).or_else(as_another).map_or(0, |c| c.oid)
}

/// Whether Postgres keeps the default that `c` has, which it does unless that is a null.
fn has_default(c: &ColumnDef) -> Result<bool> {
    Ok(match &c.default {
        None => false,
        Some(d) if !d.to_ascii_lowercase().contains("null") => true,
        Some(_) => shown_default(c, &Style::DEFAULT, false)
            .map_err(inner)?
            .is_some(),
    })
}

/// The `CHECK`s of the database's own tables.
fn checks(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for t in of.catalog.tables() {
        for c in t.def.checks.iter().filter(|c| wanted.has(c.id)) {
            let columns = check_columns(&t.def, c).map_err(inner)?;
            to(&[
                Oid(c.id),
                text(&c.name),
                Oid(schema(&t.def.schema).unwrap_or_default()),
                char(b'c'),
                Bool(false),
                Bool(false),
                Bool(c.valid),
                Oid(t.def.id),
                Oid(0),
                Oid(0),
                Oid(0),
                Oid(0),
                char(b' '),
                char(b' '),
                char(b' '),
                Bool(true),
                Int2(0),
                Bool(c.no_inherit),
                if columns.is_empty() {
                    Null
                } else {
                    shorts(columns.into_iter().map(number))?
                },
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
                text(&Tree::Check(t.def.id, c.id).to_string()),
            ])?;
        }
    }
    Ok(())
}

pub(super) fn constraints(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for t in wanted.tables(of.catalog) {
        for i in indexes_of(t).filter(|i| i.constraint && wanted.has(i.id)) {
            debug_assert_eq!(i.method, BTREE);
            to(&[
                // The index's own number: Postgres gives the two one each.
                Oid(i.id),
                text(i.name),
                Oid(schema(&t.def.schema).unwrap_or_default()),
                char(if i.primary { b'p' } else { b'u' }),
                Bool(false),
                Bool(false),
                Bool(true),
                Oid(t.def.id),
                Oid(0),
                Oid(i.id),
                Oid(0),
                Oid(0),
                char(b' '),
                char(b' '),
                char(b' '),
                Bool(true),
                Int2(0),
                Bool(true),
                shorts(i.columns.iter().map(|c| number(*c)))?,
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
                Null,
            ])?;
        }
    }
    checks(of, wanted, to)
}

/// The number of the first default: those of a catalog are counted from here.
const DEFAULTS: u32 = 0xC000_0000;

pub(super) fn defaults(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    // The catalog gives defaults no numbers: they are counted, which holds within a statement.
    let mut oid = DEFAULTS;
    for t in of.catalog.tables() {
        for (i, c) in columns(t).enumerate() {
            if c.default.is_none() {
                continue;
            }
            if wanted.has(oid) && has_default(c)? {
                let tree = Tree::Default(t.def.id, number(i)).to_string();
                to(&[Oid(oid), Oid(t.def.id), Int2(number(i)), text(&tree)])?;
            }
            oid += 1;
        }
    }
    Ok(())
}
