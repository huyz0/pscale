//! The statements by which Postgres looks after foreign keys, as errors tell of them (`ri_GenerateQual`).

use pscale_catalog::Table;
use pscale_sql::foreign::{ForeignKey, compared};
use pscale_sql::types::{BPCHAR, FLOAT8, Oid, type_name};

use crate::error::{Failure, concurrent_update};

/// `quoteOneName`.
pub(super) fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// `pg_type.typname` of what a value may be converted to.
fn typname(ty: Oid) -> String {
    match ty {
        BPCHAR => "bpchar".into(),
        FLOAT8 => "float8".into(),
        ty => type_name(ty).to_string(),
    }
}

/// `t`, without those that inherit from it.
pub(super) fn only(t: &Table) -> String {
    format!("ONLY {}.{}", quoted(&t.def.schema), quoted(&t.def.name))
}

/// The conditions that the columns of `child`, or of `parent` if `of_parent`, are those of `k`; the
/// parameters from `$n` on have the others.
pub(super) fn conditions(
    k: &ForeignKey,
    (child, parent): (&Table, &Table),
    of_parent: bool,
    mut n: usize,
) -> String {
    let mut out = String::new();
    for (c, key) in k.columns.iter().zip(&k.keys) {
        let sides = [&parent.def.columns[*key], &child.def.columns[*c]];
        let is = [of_parent, !of_parent];
        let compared = compared(sides[0].ty.oid, sides[1].ty.oid);
        let [left, right] = [0, 1].map(|i| {
            let name = match is[i] {
                true => quoted(&sides[i].name),
                false => format!("${n}"),
            };
            match compared[i] == sides[i].ty.oid {
                true => name,
                false => format!("{name}::pg_catalog.{}", typname(compared[i])),
            }
        });
        out += if out.is_empty() { " WHERE " } else { " AND " };
        out += &format!("{left} OPERATOR(pg_catalog.=) {right}");
        n += 1;
    }
    out
}

/// The statement of an error's context.
pub(super) fn statement(sql: &str) -> String {
    format!("SQL statement \"{sql}\"")
}

/// `e` is an error of looking for a row of `parent`, or of `child` that refers to one.
pub(super) fn looking(
    e: Failure,
    k: &ForeignKey,
    (child, parent): (&Table, &Table),
    of_parent: bool,
) -> Failure {
    let mut e = e.0;
    e.context.get_or_insert_with(|| {
        let table = only(if of_parent { parent } else { child });
        let of = conditions(k, (child, parent), of_parent, 1);
        statement(&format!("SELECT 1 FROM {table} x{of} FOR KEY SHARE OF x")).into()
    });
    Failure(e)
}

/// The error that a row is not as the transaction's snapshot has it.
pub(super) fn not_as_seen() -> Failure {
    use pscale_store::StoreError;
    use pscale_txn::TxnError;
    concurrent_update(StoreError::Txn(TxnError::SerializationFailure))
}
