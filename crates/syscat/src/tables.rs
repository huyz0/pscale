//! The system tables: their definitions, and the rows that every database has in them, both made
//! of what was recorded from Postgres at the first use in this process.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use pscale_exec::plan::TableRef;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::cast;
use pscale_exec::types::array::{self, Dim};
use pscale_exec::types::{Datum, SqlType as ExecType, TypeKind};
use pscale_exec::{ExecError, Result, SqlState};
use pscale_sql::plan::table_ref;
use pscale_sql::types::{self, SqlType};
use pscale_sql::{ColumnDef, Place, TableDef};

use crate::files;
use crate::objects::schemas;
use crate::rows::Rows;
use crate::tsv::Row;

/// The first number of a user's object: below it are Postgres's own.
pub const FIRST_OWN: u32 = 16_384;

/// A system table.
#[derive(Debug)]
pub(crate) struct Table {
    pub(crate) def: Arc<TableDef>,
    pub(crate) rows: TableRef,
    stored: OnceLock<Rows>,
}

struct Tables {
    all: BTreeMap<u32, Table>,
    names: BTreeMap<&'static str, BTreeMap<&'static str, u32>>,
}

fn broken(what: &str) -> ExecError {
    ExecError::new(SqlState::DataCorrupted, what)
}

/// The type a column has here: a domain's own, and text for one that is only shown, such as
/// `anyarray`.
fn column_type(oid: u32, base: &BTreeMap<u32, u32>) -> u32 {
    let oid = base.get(&oid).copied().unwrap_or(oid);
    match types::is_supported(oid) {
        true => oid,
        false => types::TEXT,
    }
}

fn all() -> &'static Tables {
    static ALL: OnceLock<Tables> = OnceLock::new();
    ALL.get_or_init(|| {
        let (class, classes) = files::rows("pg_class");
        let (attribute, attributes) = files::rows("pg_attribute");
        let (index, indexes) = files::rows("pg_index");
        let (of_type, all_types) = files::rows("pg_type");
        let (oid, base) = (of_type.column("oid"), of_type.column("typbasetype"));
        let base: BTreeMap<u32, u32> = all_types
            .map(|r| (r.number(oid), r.number(base)))
            .filter(|(_, base)| *base != 0)
            .collect();
        let [rel, name, ty, typmod, num, not_null] = [
            "attrelid",
            "attname",
            "atttypid",
            "atttypmod",
            "attnum",
            "attnotnull",
        ]
        .map(|c| attribute.column(c));
        let mut columns: BTreeMap<u32, Vec<ColumnDef>> = BTreeMap::new();
        for r in attributes.filter(|r| !r.text(num).starts_with('-')) {
            // They are in the order of their numbers.
            columns.entry(r.number(rel)).or_default().push(ColumnDef {
                name: r.text(name).into(),
                ty: SqlType::with_typmod(
                    column_type(r.number(ty), &base),
                    r.text(typmod).parse().unwrap_or(-1),
                ),
                not_null: r.text(not_null) == "true",
                default: None,
                identity: None,
                old_nulls: false,
                stats: None,
            });
        }
        let [of, primary, keys] = ["indrelid", "indisprimary", "indkey"].map(|c| index.column(c));
        let primary: BTreeMap<u32, Vec<usize>> = indexes
            .filter(|r| r.text(primary) == "true")
            .map(|r| {
                let keys = r.text(keys).split(' ').flat_map(str::parse::<usize>);
                (r.number(of), keys.map(|k| k - 1).collect())
            })
            .collect();
        let [oid, name, schema, kind] =
            ["oid", "relname", "relnamespace", "relkind"].map(|c| class.column(c));
        let mut out = Tables {
            all: BTreeMap::new(),
            names: BTreeMap::new(),
        };
        for r in classes.filter(|r| matches!(r.text(kind), "r" | "t")) {
            let (id, name) = (r.number(oid), r.text(name));
            let schema = schemas().get(r.number(schema)).map_or("", |s| s.name);
            let def = TableDef {
                id,
                schema: schema.to_string(),
                name: name.to_string(),
                columns: columns.remove(&id).unwrap_or_default(),
                primary_key: primary.get(&id).cloned(),
                indexes: Vec::new(),
                searches: Vec::new(),
                checks: Vec::new(),
                rows: None,
                short: None,
                heap: 0,
                made: None,
                divided: None,
                place: Place::Home,
            };
            // Every column has a type that is supported.
            let Ok(mut rows) = table_ref(&def) else {
                continue;
            };
            rows.heap = def.heap;
            out.names.entry(schema).or_default().insert(name, id);
            out.all.insert(
                id,
                Table {
                    def: Arc::new(def),
                    rows,
                    stored: OnceLock::new(),
                },
            );
        }
        out
    })
}

/// The system table `name` in `schema`.
pub(crate) fn named(schema: &str, name: &str) -> Option<&'static Table> {
    let all = all();
    all.all.get(all.names.get(schema)?.get(name)?)
}

/// The system table `id`.
pub(crate) fn by_id(id: u64) -> Option<&'static Table> {
    all().all.get(&u32::try_from(id).ok()?)
}

/// A list of `aclitem`, which no cast reads. One that names Postgres's first user is not shown, as
/// each database has an owner of its own name instead.
pub(crate) fn rights(list: &str) -> Result<Datum> {
    if list.contains("postgres") {
        return Ok(Datum::Null);
    }
    let mut items = list.trim_matches(['{', '}']).split(',');
    let len = items.clone().count() as i32;
    let each = |_| {
        let item = items.next().map(|s| Datum::Text(s.into()));
        Ok::<_, ExecError>(item.unwrap_or(Datum::Null))
    };
    let dims = [Dim { len, lower: 1 }];
    Ok(Datum::Array(array::build(TypeKind::AclItem, &dims, each)?))
}

/// The value of a column of `ty` that a file has as `text`.
pub(crate) fn value(text: Option<&str>, ty: ExecType) -> Result<Datum> {
    match text {
        None => Ok(Datum::Null),
        Some(s) if ty.kind.element() == Some(TypeKind::AclItem) => rights(s),
        Some(s) if ty.kind == TypeKind::PgNodeTree => Ok(Datum::Text(s.into())),
        Some(s) => cast(
            &Datum::Text(s.into()),
            ExecType::of(ty.kind),
            &Env::default(),
        ),
    }
}

impl Table {
    /// The rows of what extensions have in a schema, and which column has its number; none in most
    /// tables.
    pub(crate) fn of_extensions(&self) -> Result<Vec<(usize, Vec<Datum>)>> {
        let names = self
            .def
            .columns
            .iter()
            .position(|c| c.name.ends_with("namespace"));
        let Some(at) = names else {
            return Ok(Vec::new());
        };
        let of = |row: Row| {
            let all = row.values().zip(&self.rows.columns);
            let all: Result<_> = all.map(|(v, c)| value(v.as_deref(), c.ty)).collect();
            Ok((at, all?))
        };
        files::of_extensions(&self.def.name).map(of).collect()
    }

    /// The rows that every database has.
    pub(crate) fn stored(&self) -> Result<&Rows> {
        if let Some(rows) = self.stored.get() {
            return Ok(rows);
        }
        let mut rows = Rows::default();
        let mut values = Vec::with_capacity(self.rows.columns.len());
        for r in files::rows(&self.def.name).1 {
            values.clear();
            for (v, c) in r.values().zip(&self.rows.columns) {
                values.push(value(v.as_deref(), c.ty)?);
            }
            if values.len() != self.rows.columns.len() {
                return Err(broken(&format!("a recorded row of {}", self.def.name)));
            }
            rows.push(&self.rows, &values)?;
        }
        // Two that come at once make it twice, and one of them stays.
        Ok(self.stored.get_or_init(|| rows.sorted()))
    }
}
