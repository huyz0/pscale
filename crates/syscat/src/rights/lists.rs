//! What is recorded of the rights to the objects that every database has.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::directory::schema;
use crate::{files, objects};

/// Whether relation `oid` is one of the catalog's own, which only a superuser may write to
/// (`IsSystemClass`).
pub(super) fn is_catalog(oid: u32) -> bool {
    let toast = schema("pg_toast");
    let relation = objects::relations().get(oid);
    oid < 12000 || relation.is_some_and(|r| Some(r.schema) == toast)
}

/// The owner of schema `oid`, who may do everything with it. All else belongs to the user.
pub(super) fn owner_of_schema(oid: u32) -> Option<u32> {
    let (f, mut rows) = files::rows("pg_namespace");
    let [own, owner] = ["oid", "nspowner"].map(|c| f.column(c));
    let row = rows.find(|r| r.number(own) == oid)?;
    Some(row.number(owner))
}

pub(super) type Lists = BTreeMap<u32, &'static str>;

/// The list of rights of an object that a file has one for.
pub(super) fn listed(
    (file, column): (&'static str, &'static str),
    all: &'static OnceLock<Lists>,
    oid: u32,
) -> Option<&'static str> {
    let all = all.get_or_init(|| {
        let (f, rows) = files::rows(file);
        let [oid, acl] = ["oid", column].map(|c| f.column(c));
        let some = rows.filter(|r| r.text(acl) != "\\N");
        some.map(|r| (r.number(oid), r.text(acl))).collect()
    });
    all.get(&oid).copied()
}

/// A column that every database has: its number, its name and its list of rights.
pub(super) type Column = (i32, &'static str, &'static str);

/// Those of relation `oid`.
pub(super) fn recorded_columns(oid: u32) -> &'static [Column] {
    static ALL: OnceLock<BTreeMap<u32, Vec<Column>>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let (f, rows) = files::rows("pg_attribute");
        let [rel, num, name, acl] =
            ["attrelid", "attnum", "attname", "attacl"].map(|c| f.column(c));
        let mut all: BTreeMap<u32, Vec<Column>> = BTreeMap::new();
        for r in rows {
            let n = r.text(num).parse().unwrap_or_default();
            let of = all.entry(r.number(rel)).or_default();
            of.push((n, r.text(name), r.text(acl)));
        }
        all
    });
    all.get(&oid).map_or(&[], |v| v)
}
