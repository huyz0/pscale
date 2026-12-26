//! Tables, their columns, indexes, constraints and defaults.

use std::sync::OnceLock;

use pscale_catalog::index_columns;
use pscale_exec::Result;
use pscale_exec::scalar::Style;
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::types::{SqlType, TEXT};
use pscale_sql::{ColumnDef, check_columns, shown_default};

use super::foreign::foreign;
use super::views;
use super::{
    BTREE, GIN, HEAP, Of, Wanted, char, indexes as indexes_of, list, numbers, sequences, shorts,
    storage, text, xid,
};
use crate::describe::{Tree, inner};
use crate::files;
use crate::objects::OWNER;

use Datum::{Bool, Int2, Int4, Null, Oid};

pub(super) type To<'a> = &'a mut dyn FnMut(&[Datum]) -> Result<()>;

/// The number of the `n`th column of an index or a view, from 0 on.
pub(super) fn number(n: usize) -> i16 {
    n as i16 + 1
}

/// The kind of a materialized view that nobody may read yet: Postgres says that in another column.
const UNFILLED: u8 = b'M';

/// What a row of `pg_class` says that another may not.
struct Relation<'a> {
    id: u32,
    name: &'a str,
    schema: u32,
    kind: u8,
    /// `pg_am`.
    method: u32,
    columns: usize,
    has_index: bool,
    checks: usize,
    /// As a table with a foreign key, or one that others refer to, has.
    has_triggers: bool,
    /// How many rows are known of. Nobody counted a table, which then has no pages either.
    rows: Option<f32>,
    options: Datum,
}

impl Relation<'_> {
    fn row(self) -> [Datum; 33] {
        let made = matches!(self.kind, b'm' | UNFILLED);
        let is_table = self.kind == b'r' || made;
        [
            Oid(self.id),
            text(self.name),
            Oid(self.schema),
            Oid(if is_table { self.id } else { 0 }),
            Oid(0),
            Oid(OWNER),
            Oid(self.method),
            Oid(self.id),
            Oid(0),
            Int4(self.rows.is_some().into()),
            Datum::Float4(self.rows.unwrap_or(-1.0)),
            Int4(0),
            Oid(0),
            Bool(self.has_index),
            Bool(false),
            char(b'p'),
            char(if made { b'm' } else { self.kind }),
            Int2(self.columns as i16),
            Int2(self.checks as i16),
            // The one that says what it was filled with.
            Bool(made),
            // Those that Postgres looks after a foreign key by, on both sides.
            Bool(self.has_triggers),
            Bool(false),
            Bool(false),
            Bool(false),
            Bool(self.kind != UNFILLED),
            char(if is_table { b'd' } else { b'n' }),
            Bool(false),
            Oid(0),
            xid(0),
            xid(0),
            Null,
            self.options,
            Null,
        ]
    }
}

pub(super) fn classes(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for t in wanted.tables(of.catalog) {
        if wanted.has(t.def.id) {
            let table = Relation {
                id: t.def.id,
                name: &t.def.name,
                schema: of.schema(&t.def.schema).unwrap_or_default(),
                kind: match &t.def.made {
                    None => b'r',
                    Some(m) if m.filled => b'm',
                    Some(_) => UNFILLED,
                },
                method: HEAP,
                columns: t.attributes().count(),
                has_index: indexes_of(t).next().is_some(),
                checks: t.def.checks.len(),
                has_triggers: !(t.foreign.is_empty() && t.referred.is_empty()),
                rows: None,
                options: Null,
            };
            to(&table.row())?;
        }
        for i in indexes_of(t).filter(|i| wanted.has(i.id)) {
            let options = i.options.as_deref().map(|o| {
                let all = o.split(',').map(text).collect();
                list(TypeKind::Text, all)
            });
            let index = Relation {
                id: i.id,
                name: i.name,
                schema: of.schema(&t.def.schema).unwrap_or_default(),
                kind: b'i',
                method: i.method,
                columns: i.columns.len(),
                has_index: false,
                checks: 0,
                has_triggers: false,
                rows: Some(0.0),
                options: options.transpose()?.unwrap_or(Null),
            };
            to(&index.row())?;
        }
    }
    for s in sequences::wanted(of.catalog, wanted) {
        let sequence = Relation {
            id: s.id,
            name: &s.name,
            schema: of.schema(&s.schema).unwrap_or_default(),
            kind: b'S',
            method: 0,
            columns: sequences::COLUMNS.len(),
            has_index: false,
            checks: 0,
            has_triggers: false,
            rows: Some(1.0),
            options: Null,
        };
        to(&sequence.row())?;
    }
    views::classes(of, wanted, to)
}

/// A column that is there without a table's definition.
fn fixed(name: &str, ty: u32) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        ty: SqlType::new(ty),
        not_null: true,
        default: None,
        identity: None,
        old_nulls: false,
        stats: None,
    }
}

const NAME: u32 = 19;
const CSTRING: u32 = 2275;
/// "C", in `pg_collation`.
const C_COLLATION: u32 = 950;

/// The columns that every table has beside its own: number, name and type (`SysAtt`).
pub(crate) const SYSTEM_COLUMNS: [(i16, &str, u32); 6] = [
    (-6, "tableoid", 26),
    (-5, "cmax", 29),
    (-4, "xmax", 28),
    (-3, "cmin", 29),
    (-2, "xmin", 28),
    (-1, "ctid", 27),
];

/// What a column is of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Table,
    /// By its method.
    Index(u32),
    View,
}

/// In place of an access method: such a column is stored as the table has it.
const INCLUDED: u32 = 0;

pub(super) fn attributes(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    let mut attribute = |rel: u32, n: i16, c: &ColumnDef, of: Kind| {
        let method = match of {
            Kind::Index(method) => Some(method),
            _ => None,
        };
        let of_index = method.is_some();
        // What an index keeps of a `name` (`opckeytype` of `name_ops`).
        let is_name = method == Some(BTREE) && c.ty.oid == NAME;
        let mut s = storage(if is_name { CSTRING } else { c.ty.oid });
        if is_name {
            s.collation = C_COLLATION;
        } else if method == Some(GIN) || method == Some(INCLUDED) {
            s.collation = 0;
        }
        // Those that are written, which none is of a view's.
        let is_array = pscale_sql::types::element_type(c.ty.oid).is_some();
        let dims = i16::from(is_array && of != Kind::View);
        let dropped = c.is_hidden();
        let name = if dropped {
            text(&format!("........pg.dropped.{n}........"))
        } else {
            text(&c.name)
        };
        to(&[
            Oid(rel),
            name,
            Oid(match c.ty.oid {
                _ if dropped => 0,
                _ if is_name => CSTRING,
                oid => oid,
            }),
            Int2(s.len),
            Int2(n),
            Int4(-1),
            Int4(c.ty.typmod),
            Int2(dims),
            Bool(s.by_value),
            char(s.align),
            char(s.storage),
            char(0),
            Bool(c.not_null && !of_index && !dropped),
            Bool(!of_index && has_default(c)?),
            Bool(false),
            char(match c.identity.filter(|_| !of_index) {
                None => 0,
                Some(i) if i.always => b'a',
                Some(_) => b'd',
            }),
            char(0),
            Bool(dropped),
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
                attribute(t.def.id, n, &fixed(name, ty), Kind::Table)?;
            }
            for (i, c) in t.attributes() {
                let of = match t.def.is_materialized() {
                    true => Kind::View,
                    false => Kind::Table,
                };
                attribute(t.def.id, t.attnum(i), c, of)?;
            }
        }
        for index in indexes_of(t).filter(|i| wanted.has(i.id)) {
            let names = index.columns.iter().enumerate().map(|(i, &c)| {
                let made = index.config.filter(|_| i < index.keys);
                made.map_or(&*t.def.columns[c].name, |_| "to_tsvector")
            });
            let names = index_columns(&names.collect::<Vec<_>>());
            for (i, (&c, name)) in index.columns.iter().zip(names).enumerate() {
                let column = &ColumnDef {
                    name: name.into(),
                    ..t.def.columns[c].clone()
                };
                let of = Kind::Index(index.method);
                match index.method {
                    _ if i >= index.keys => {
                        attribute(index.id, number(i), column, Kind::Index(INCLUDED))?
                    }
                    // It keeps words (`opckeytype` of `tsvector_ops`).
                    GIN => {
                        let word = ColumnDef {
                            ty: SqlType::new(TEXT),
                            ..column.clone()
                        };
                        attribute(index.id, number(i), &word, of)?;
                    }
                    _ => attribute(index.id, number(i), column, of)?,
                }
            }
        }
    }
    for s in sequences::wanted(of.catalog, wanted) {
        for (n, name, ty) in SYSTEM_COLUMNS {
            attribute(s.id, n, &fixed(name, ty), Kind::Table)?;
        }
        for (i, (name, ty)) in sequences::COLUMNS.into_iter().enumerate() {
            attribute(s.id, number(i), &fixed(name, ty), Kind::Table)?;
        }
    }
    for v in wanted.views(of.catalog) {
        for (i, c) in v.columns.iter().enumerate() {
            attribute(v.id, number(i), &views::column(c), Kind::View)?;
        }
    }
    Ok(())
}

pub(super) fn indexes(of: &Of<'_>, wanted: &Wanted, to: To<'_>) -> Result<()> {
    for t in wanted.tables(of.catalog) {
        for i in indexes_of(t).filter(|i| wanted.has(i.id)) {
            let types = || i.types(t);
            let keys = i.columns.iter().enumerate().map(|(n, c)| match i.config {
                Some(_) if n < i.keys => Int2(0),
                _ => Int2(t.attnum(*c)),
            });
            let expression = i.config.map(|_| Tree::Key(t.def.id, i.id));
            let width = i.columns.len() as i16;
            to(&[
                Oid(i.id),
                Oid(t.def.id),
                Int2(width),
                Int2(i.keys as i16),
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
                numbers(TypeKind::OidVector, i.classes(t).map(Oid))?,
                numbers(TypeKind::Int2Vector, types().map(|_| Int2(0)))?,
                expression.map_or(Null, |e| text(&e.to_string())),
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
pub(super) fn has_default(c: &ColumnDef) -> Result<bool> {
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
                Oid(of.schema(&t.def.schema).unwrap_or_default()),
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
                    shorts(columns.into_iter().map(|c| t.attnum(c)))?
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
                Oid(of.schema(&t.def.schema).unwrap_or_default()),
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
                shorts(i.columns.iter().map(|c| t.attnum(*c)))?,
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
    checks(of, wanted, to)?;
    foreign(of, wanted, to)
}
