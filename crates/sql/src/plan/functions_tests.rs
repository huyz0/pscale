//! The catalog's functions against the executor's table.

use std::collections::BTreeSet;

use pscale_exec::arrays::ArrayFunc;
use pscale_exec::expr::Func;

use crate::pgcat::pg;
use crate::resolve::func_signature;
use crate::types::is_supported;

const REFUSED: &str = include_str!("../../tests/oracle/functions.tsv");

/// Every function that binds runs, or is listed with the reason it does not.
#[test]
fn a_function_that_does_not_run_is_listed() {
    // SQL functions of `quote_literal(text)`, `quote_nullable(text)` and `substring(text, text)`, and
    // the casts of `name` and `"char"` to `text`.
    let inlined = [1285, 1290, 2074, 406, 946];
    let missing: BTreeSet<String> = pg()
        .procs
        .iter()
        .filter(|p| p.kind == b'f' && !p.retset && is_supported(p.result))
        .filter(|p| p.args.iter().all(|a| is_supported(*a)))
        .filter(|p| Func::by_oid(p.oid).is_none() && ArrayFunc::by_oid(p.oid).is_none())
        .filter(|p| !inlined.contains(&p.oid))
        .map(|p| func_signature(p.name, &p.args))
        .collect();
    let listed: BTreeSet<String> = REFUSED
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            l.split_once('\t')
                .expect("a function and a reason")
                .0
                .to_string()
        })
        .collect();
    assert_eq!(missing, listed);
}

/// A function is stable where `pg_proc` says so, and where its result depends on a setting though
/// `pg_proc` calls it immutable.
#[test]
fn functions_are_as_stable_as_postgres_s() {
    let more: Vec<String> = pg()
        .procs
        .iter()
        .filter_map(|p| {
            let array = || ArrayFunc::by_oid(p.oid).map(ArrayFunc::is_stable);
            let stable = Func::by_oid(p.oid).map(Func::is_stable).or_else(array);
            Some((p, stable?))
        })
        .filter(|(p, stable)| (p.volatility != b'i') != *stable)
        // Those that depend on `lc_monetary` or on the encoding of the database, which are one here.
        .filter(|(p, _)| !(p.name == "money" || p.name.starts_with("convert") || p.oid == 1713))
        .map(|(p, stable)| format!("{} {stable}", func_signature(p.name, &p.args)))
        .collect();
    let age = "age(timestamp with time zone, timestamp with time zone) true";
    // It names the role that the session knows.
    let acldefault = "acldefault(\"char\", oid) true";
    // It names the type as `format_type` does.
    let interval = "_pg_interval_type(oid, integer) true";
    // They ask the session's catalog, which is not at hand while a plan is made.
    let root = "pg_partition_root(regclass) true";
    let partition = "satisfies_hash_partition(oid, integer, integer, \"any\") true";
    assert_eq!(more, [age, root, acldefault, partition, interval]);
}

/// The executor's functions on arrays are the catalog's, by the same names.
#[test]
fn array_functions_are_the_catalog_s() {
    for f in ArrayFunc::all() {
        let p = pg().procs.iter().find(|p| p.oid == f.oid());
        let p = p.expect("a function of `pg_proc`");
        assert_eq!((p.name, p.volatility == b'v'), (f.name(), f.is_volatile()));
    }
}
