//! A catalog of made-up tables.

use std::sync::Arc;

use pscale_catalog::{Snapshot, Table};
use pscale_sql::plan::table_ref;
use pscale_sql::types::SqlType;
use pscale_sql::{CheckDef, ColumnDef, IndexDef, Place, TableDef};

/// Table number `n` of four columns, with a key and an index: ids from `id` on.
fn table(n: u32, id: u32) -> Table {
    let column = |name: &str, ty: u32| ColumnDef {
        name: name.into(),
        ty: SqlType::new(ty),
        not_null: name == "id",
        default: (name == "name").then(|| "'none'::text".to_string()),
        identity: None,
        old_nulls: false,
        stats: None,
    };
    let index = IndexDef {
        id: id + 2,
        name: format!("t{n}_name"),
        columns: vec![1, 3],
        classes: Vec::new(),
        unique: false,
        moved: 0,
    };
    let check = CheckDef {
        id: id + 3,
        name: format!("t{n}_check"),
        expr: "id > 0 AND name <> 'x'".to_string(),
        valid: true,
        no_inherit: false,
    };
    let def = TableDef {
        id,
        schema: "public".to_string(),
        name: format!("t{n}"),
        columns: vec![
            column("id", 23),
            column("name", 25),
            column("tags", 1009),
            column("at", 1184),
        ],
        primary_key: Some(vec![0]),
        indexes: vec![index.clone()],
        searches: Vec::new(),
        checks: vec![check],
        rows: None,
        short: None,
        heap: 0,
        made: None,
        divided: None,
        place: Place::Home,
    };
    Table {
        rows: table_ref(&def).unwrap(),
        def: Arc::new(def),
        primary_key_name: Some(format!("t{n}_pkey")),
        primary_key_id: Some(id + 1),
        indexes: vec![index],
        unready: Default::default(),
        searches: Vec::new(),
        foreign: Vec::new(),
        referred: Vec::new(),
        unique_constraints: Default::default(),
        group: 0,
        copies: Default::default(),
        part: None,
    }
}

/// The catalog of `n` such tables.
pub fn catalog(n: u32) -> Snapshot {
    Snapshot::of(7, (0..n).map(|i| table(i, 16_384 + 4 * i)))
}
