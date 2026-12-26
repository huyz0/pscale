//! The rows of a database's own objects in the system tables, made of its catalog.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use pscale_catalog::{Snapshot, Table as OwnTable};
use pscale_exec::Result;
use pscale_exec::func::quote_ident;
use pscale_exec::memory::Reservation;
use pscale_exec::scalar::regs::vector;
use pscale_exec::types::array::{self, Dim};
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::ViewDef;
use pscale_sql::search::{Holds, Method};
use pscale_sql::types::{BPCHAR, TSVECTOR, VARCHAR};

use crate::directory::{Directory, PUBLIC, schema_in};
use crate::files;
use crate::objects::{self, OWNER, PG_CATALOG};
use crate::rows::Rows;
use crate::tables::Table;

mod classes;
mod comments;
mod defaults;
mod depends;
mod divided;
mod foreign;
pub(crate) mod relations;
mod schemas;
pub(crate) mod sequences;
mod types;
pub(crate) mod views;

pub(crate) use classes::class;

/// `pg_am`: what tables are kept by, and what indexes.
const HEAP: u32 = 2;
const BTREE: u32 = 403;
const HNSW: u32 = 9100;
const GIN: u32 = 2742;
const IVFFLAT: u32 = 9101;
const BM25: u32 = 9103;

/// Which rows a statement asks for, by the first column of their key.
#[derive(Clone, Debug)]
pub(crate) enum Wanted {
    All,
    /// These numbers alone, sorted.
    These(Vec<u32>),
}

impl Wanted {
    fn has(&self, oid: u32) -> bool {
        match self {
            Wanted::All => true,
            Wanted::These(all) => all.binary_search(&oid).is_ok(),
        }
    }

    /// The tables that a wanted number is of, itself or as an index of it.
    fn tables<'a>(&self, catalog: &'a Snapshot) -> Vec<&'a Arc<OwnTable>> {
        match self {
            Wanted::All => catalog.tables().collect(),
            Wanted::These(all) => {
                let found = all.iter().filter_map(|&id| catalog.table_of(id));
                let by_id: BTreeMap<u32, _> = found.map(|t| (t.def.id, t)).collect();
                by_id.into_values().collect()
            }
        }
    }
}

impl Wanted {
    fn views<'a>(&self, catalog: &'a Snapshot) -> impl Iterator<Item = &'a Arc<ViewDef>> {
        let (all, these) = match self {
            Wanted::All => (Some(catalog.views()), &[][..]),
            Wanted::These(ids) => (None, &ids[..]),
        };
        let these = these.iter().filter_map(|id| catalog.view_with(*id));
        all.into_iter().flatten().chain(these.collect::<Vec<_>>())
    }
}

/// What the rows are made of.
pub(crate) struct Of<'a> {
    pub(crate) catalog: &'a Snapshot,
    pub(crate) directory: &'a Directory,
    /// The database's number.
    pub(crate) db: u32,
}

impl Of<'_> {
    /// The number of schema `name`, which something of the catalog is in.
    fn schema(&self, name: &str) -> Option<u32> {
        schema_in(Some(self.catalog), name)
    }
}

/// An index or a key of a table, as the catalog shows it.
pub(crate) struct Index<'a> {
    pub(crate) id: u32,
    pub(crate) name: &'a str,
    /// By ordinal.
    pub(crate) columns: &'a [usize],
    /// How many of them are its key; the others are included.
    pub(crate) keys: usize,
    /// The configuration under which its key is `to_tsvector` of its one column.
    pub(crate) config: Option<u32>,
    pub(crate) unique: bool,
    pub(crate) primary: bool,
    pub(crate) constraint: bool,
    pub(crate) method: u32,
    /// The operator classes of its columns where they are not their types' own, as in `IndexDef`.
    pub(crate) classes: Vec<Option<&'static str>>,
    /// The parameters it was made with, as `reloptions` has them.
    pub(crate) options: Option<String>,
    /// The index of the whole table that it is a part of.
    pub(crate) part_of: Option<u32>,
}

/// The index that index `id` of the partition `t` is a part of.
fn whole(t: &OwnTable, id: u32) -> Option<u32> {
    let all = &t.part.as_ref()?.indexes;
    all.iter().find(|(_, own)| *own == id).map(|(of, _)| *of)
}

/// Those of `t`, its key first.
pub(crate) fn indexes(t: &OwnTable) -> impl Iterator<Item = Index<'_>> {
    let key = t.primary_key_id.zip(t.primary_key_name.as_deref());
    let key = key.map(|(id, name)| Index {
        id,
        name,
        columns: t.def.primary_key.as_deref().unwrap_or_default(),
        keys: t.def.primary_key.as_ref().map_or(0, Vec::len),
        config: None,
        unique: true,
        primary: true,
        constraint: true,
        method: BTREE,
        classes: Vec::new(),
        options: None,
        part_of: whole(t, id),
    });
    let plain = t.indexes.iter().map(|i| Index {
        id: i.id,
        name: &i.name,
        columns: &i.columns,
        keys: i.columns.len(),
        config: None,
        unique: i.unique,
        primary: false,
        constraint: t.unique_constraints.contains(&i.name),
        method: BTREE,
        classes: i.classes.clone(),
        options: None,
        part_of: whole(t, i.id),
    });
    let searches = t.searches.iter().map(|i| Index {
        id: i.id,
        name: &i.name,
        columns: &i.columns,
        keys: 1,
        config: match i.holds {
            Holds::Lexemes(config) => config,
            Holds::Vector(_) | Holds::Ranked(_) => None,
        },
        unique: false,
        primary: false,
        constraint: false,
        method: match i.method {
            Method::Hnsw => HNSW,
            Method::Ivfflat => IVFFLAT,
            Method::Gin => GIN,
            Method::Bm25 => BM25,
        },
        classes: vec![Some(i.holds.class())],
        options: Some(i.options.text()).filter(|o| !o.is_empty()),
        part_of: None,
    });
    key.into_iter().chain(plain).chain(searches)
}

impl Index<'_> {
    /// The number of the operator class of each key, whose types are those of `of`.
    pub(crate) fn classes(&self, of: &OwnTable) -> impl Iterator<Item = u32> {
        let named = self.classes.iter().copied().chain(std::iter::repeat(None));
        let types = self.types(of).zip(named);
        types.map(|(ty, named)| class(self.method, ty, named))
    }

    /// The types of its keys, which are columns of `of`.
    pub(crate) fn types(&self, of: &OwnTable) -> impl Iterator<Item = u32> {
        let keys = &self.columns[..self.keys];
        keys.iter().map(|&c| match self.config {
            Some(_) => TSVECTOR,
            None => of.def.columns[c].ty.oid,
        })
    }

    /// Its key as `pg_get_indexdef` writes it, if that is an expression.
    pub(crate) fn expression(&self, of: &OwnTable, pretty: bool) -> Option<String> {
        let config = objects::configs().get(self.config?)?;
        let column = &of.def.columns[*self.columns.first()?];
        let name = quote_ident(&column.name);
        let text = match (column.ty.oid, pretty) {
            (VARCHAR | BPCHAR, false) => format!("({name})::text"),
            (VARCHAR | BPCHAR, true) => format!("{name}::text"),
            _ => name,
        };
        Some(format!("to_tsvector('{}'::regconfig, {text})", config.name))
    }
}

/// What `pg_type` says of how a type is stored.
#[derive(Clone, Copy)]
struct Storage {
    len: i16,
    by_value: bool,
    align: u8,
    storage: u8,
    collation: u32,
}

fn storage(ty: u32) -> Storage {
    static ALL: OnceLock<BTreeMap<u32, Storage>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_type");
        let names = [
            "oid",
            "typlen",
            "typbyval",
            "typalign",
            "typstorage",
            "typcollation",
        ];
        let [oid, len, by_value, align, storage, collation] = names.map(|c| f.column(c));
        let first = |s: &str| s.bytes().next().unwrap_or(b'i');
        rows.map(|r| {
            let s = Storage {
                len: r.text(len).parse().unwrap_or(-1),
                by_value: r.text(by_value) == "true",
                align: first(r.text(align)),
                storage: first(r.text(storage)),
                collation: r.number(collation),
            };
            (r.number(oid), s)
        })
        .collect()
    });
    let unknown = Storage {
        len: -1,
        by_value: false,
        align: b'i',
        storage: b'x',
        collation: 0,
    };
    all.get(&ty).copied().unwrap_or(unknown)
}

fn text(s: &str) -> Datum {
    Datum::Text(s.into())
}

fn char(c: u8) -> Datum {
    Datum::Word(TypeKind::Char, c.into())
}

fn xid(v: u32) -> Datum {
    Datum::Word(TypeKind::Xid, v.into())
}

/// An `int2[]` whose first element is number 1.
fn shorts(all: impl Iterator<Item = i16>) -> Result<Datum> {
    list(TypeKind::Int2, all.map(Datum::Int2).collect())
}

fn list(element: TypeKind, items: Vec<Datum>) -> Result<Datum> {
    let dims = [Dim {
        len: items.len() as i32,
        lower: 1,
    }];
    let mut items = items.into_iter();
    let each = |_| Ok::<_, pscale_exec::ExecError>(items.next().unwrap_or(Datum::Null));
    Ok(Datum::Array(array::build(element, &dims, each)?))
}

fn numbers(kind: TypeKind, all: impl Iterator<Item = Datum>) -> Result<Datum> {
    vector(kind, all.collect())
}

/// Adds the rows of the database's own objects in `table` whose numbers are `wanted`.
/// They are paid for from `held`.
pub(crate) fn make(
    table: &Table,
    of: &Of<'_>,
    wanted: &Wanted,
    out: &mut Rows,
    held: &mut Reservation,
) -> Result<()> {
    let to = &mut |row: &[Datum]| {
        out.reserve(held)?;
        let size = out.size();
        out.push(&table.rows, row)?;
        // A row longer than there was room for.
        held.grow(out.size() - size)
    };
    if extensions_moved(of) {
        for (schema, mut row) in table.of_extensions()? {
            row[schema] = Datum::Oid(PG_CATALOG);
            to(&row)?;
        }
    }
    match (&*table.def.schema, &*table.def.name) {
        ("pg_catalog", "pg_class") => relations::classes(of, wanted, to),
        ("pg_catalog", "pg_attribute") => relations::attributes(of, wanted, to),
        ("pg_catalog", "pg_index") => relations::indexes(of, wanted, to),
        ("pg_catalog", "pg_constraint") => relations::constraints(of, wanted, to),
        ("pg_catalog", "pg_attrdef") => defaults::defaults(of, wanted, to),
        ("pg_catalog", "pg_inherits") => divided::inherits(of, wanted, to),
        ("pg_catalog", "pg_partitioned_table") => divided::tables(of, wanted, to),
        ("pg_catalog", "pg_sequence") => sequences::sequences(of, wanted, to),
        ("pg_catalog", "pg_namespace") => schemas::schemas(of, wanted, to),
        ("pg_catalog", "pg_init_privs") => schemas::first_rights(of, to),
        ("pg_catalog", "pg_rewrite") => views::rules(of, wanted, to),
        ("pg_catalog", "pg_type") => types::types(of, wanted, to),
        ("pg_catalog", "pg_depend") => depends::depends(of, to),
        ("pg_catalog", "pg_description") => comments::comments(of, wanted, to),
        ("pg_catalog", "pg_shdescription") => comments::shared(of, wanted, to),
        ("pg_catalog", "pg_authid") => to(&[
            Datum::Oid(OWNER),
            text(of.directory.user()),
            Datum::Bool(true),
            Datum::Bool(true),
            Datum::Bool(true),
            Datum::Bool(true),
            Datum::Bool(true),
            Datum::Bool(true),
            Datum::Bool(true),
            Datum::Int4(-1),
            Datum::Null,
            Datum::Null,
        ]),
        ("pg_catalog", "pg_database") => to(&[
            Datum::Oid(of.db),
            text(&of.directory.database),
            Datum::Oid(OWNER),
            // UTF8, and the order of its bytes.
            Datum::Int4(6),
            char(b'c'),
            Datum::Bool(false),
            Datum::Bool(true),
            Datum::Bool(false),
            Datum::Int4(-1),
            xid(0),
            xid(0),
            Datum::Oid(1663),
            text("C"),
            text("C"),
            Datum::Null,
            Datum::Null,
            Datum::Null,
            Datum::Null,
        ]),
        _ => Ok(()),
    }
}

/// Whether the schema that extensions are in is gone. They are not, and are shown as the system's.
fn extensions_moved(of: &Of<'_>) -> bool {
    of.catalog.schema_name(PUBLIC).is_none()
}

/// The keys of the recorded rows of `table` that this database has something else for, or nothing.
pub(crate) fn in_place(table: &Table, of: &Of<'_>) -> Result<Vec<Vec<Datum>>> {
    let mut keys = Vec::new();
    if extensions_moved(of) {
        for (_, row) in table.of_extensions()? {
            let key = table.def.primary_key.iter().flatten();
            keys.push(key.map(|&c| row[c].clone()).collect());
        }
    }
    match (&*table.def.schema, &*table.def.name) {
        ("pg_catalog", "pg_description") => keys.extend(comments::in_place(of)),
        ("pg_catalog", "pg_namespace") => keys.extend(schemas::in_place(of)),
        _ => {}
    }
    Ok(keys)
}

/// About how many rows `table` has beside the recorded ones.
pub(crate) fn count(table: &Table, catalog: &Snapshot) -> usize {
    let (tables, views) = (catalog.tables().len(), catalog.views().len());
    let queries = catalog.queries().count();
    let sequences = catalog.sequences().count();
    match &*table.def.name {
        "pg_class" => 3 * tables + sequences + views,
        "pg_index" | "pg_constraint" => 3 * tables,
        "pg_depend" => 7 * tables + 3 * sequences + 6 * queries,
        "pg_attribute" => 10 * (tables + views) + 9 * sequences,
        "pg_inherits" => {
            let parts = catalog.tables().filter_map(|t| t.part.as_ref());
            parts.map(|p| 1 + p.indexes.len()).sum()
        }
        "pg_partitioned_table" => catalog.tables().filter(|t| t.is_divided()).count(),
        "pg_sequence" => sequences,
        "pg_namespace" => catalog.schemas().count(),
        "pg_description" => catalog.comments().count(),
        "pg_attrdef" => tables,
        "pg_rewrite" => queries,
        "pg_type" => tables + views,
        "pg_authid" | "pg_database" => 1,
        _ => 0,
    }
}
