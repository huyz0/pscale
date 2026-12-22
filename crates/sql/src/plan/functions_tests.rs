//! The catalog's functions against the executor's table.

use std::collections::BTreeSet;

use pscale_exec::expr::Func;

use crate::pgcat::pg;
use crate::types::is_supported;

const REFUSED: &str = include_str!("../../tests/oracle/functions.tsv");

/// Every function that binds runs, or is listed with the reason it does not.
#[test]
fn a_function_that_does_not_run_is_listed() {
    // SQL functions of `quote_literal(text)` and `quote_nullable(text)`.
    let inlined = [1285, 1290];
    let missing: BTreeSet<&str> = pg()
        .procs
        .iter()
        .filter(|p| p.kind == b'f' && !p.retset && is_supported(p.result))
        .filter(|p| p.args.iter().all(|a| is_supported(*a)))
        .filter(|p| Func::by_oid(p.oid).is_none() && !inlined.contains(&p.oid))
        .map(|p| p.name)
        .collect();
    let listed: BTreeSet<&str> = REFUSED
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split_once('\t').expect("a name and a reason").0)
        .collect();
    assert_eq!(missing, listed);
}
