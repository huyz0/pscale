//! Random numbers after a seed, against those Postgres 17 drew after the
//! same one, in order.

mod common;

use common::recorded;
use pscale_crypto::SeededRandom;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::scalar::session::Session;
use pscale_exec::scalar::{Style, ops};
use pscale_exec::testgen::sql;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use pscale_sim::Entropy;

const SEED: u32 = 1599;
const UNIT: u32 = 1598;
const NORMAL: u32 = 6212;
const INT4: u32 = 6339;
const INT8: u32 = 6340;
const NUMERIC: u32 = 6341;

/// Calls, each a function's OID and its arguments.
fn calls() -> Vec<(u32, Vec<&'static str>)> {
    let mut out = Vec::new();
    for seed in ["0.25", "-0.5", "0", "1", "-1"] {
        out.push((SEED, vec![seed]));
        for _ in 0..6 {
            out.push((UNIT, vec![]));
            out.push((NORMAL, vec!["0", "1"]));
            out.push((NORMAL, vec!["-3.5", "0.25"]));
        }
    }
    for (oid, least, most) in [
        (INT4, "-3", "3"),
        (INT4, "7", "7"),
        (INT4, "3", "-3"),
        (INT4, "-2147483648", "2147483647"),
        (INT8, "0", "1"),
        (INT8, "-9223372036854775808", "9223372036854775807"),
        (INT8, "1", "0"),
        (NUMERIC, "1", "1.00"),
        (NUMERIC, "1.01", "1"),
        (NUMERIC, "NaN", "1"),
        (NUMERIC, "1", "NaN"),
        (NUMERIC, "-Infinity", "1"),
        (NUMERIC, "1", "Infinity"),
        // Below, at and above the most that is one draw, for each number of
        // decimals in the last digit of the base.
        (NUMERIC, "0", "9999999999999998"),
        (NUMERIC, "0", "9999999999999999"),
        (NUMERIC, "0", "10000000000000000"),
        (NUMERIC, "0", "99999999999999.8"),
        (NUMERIC, "0", "999999999999.9"),
        (NUMERIC, "0", "1000000000000.0"),
        (NUMERIC, "0", "1000000000000.01"),
        (NUMERIC, "0", "1000000000000.001"),
        (NUMERIC, "0", "1000000000000.0001"),
        (NUMERIC, "-0.3", "0.4"),
        (NUMERIC, "-12.345", "98765432109876543210.12"),
        // The first digit is small, so many a draw is past the end.
        (NUMERIC, "0", "1000000000000000000000000"),
        (NUMERIC, "5", "10000000000000000000000000000.00005"),
        (NUMERIC, "-1234567890123456789012.345678", "0.1"),
        (NUMERIC, "0", "12345678901234567890123456789012345678"),
        (NUMERIC, "0", "123456789012345678901234567890.12345"),
        (NUMERIC, "0", "0.12345678901234567890123456789012345678"),
        (NUMERIC, "0", "0.0000000000000000000000000000000000017"),
    ] {
        for _ in 0..12 {
            out.push((oid, vec![least, most]));
        }
    }
    out
}

#[test]
fn the_same_numbers_are_drawn_after_a_seed() {
    let session = Session::new(Box::new(|| 0), Box::new(SeededRandom::new(Entropy::new(7))));
    let env = Env {
        session: Some(&session),
        ..Env::default()
    };
    let (mut queries, mut ours) = (Vec::new(), Vec::new());
    for (oid, args) in calls() {
        let func = Func::by_oid(oid).expect("in the table");
        let kinds = func.args().iter();
        let arg =
            |(v, k): (&str, &TypeKind)| Expr::lit(Datum::Text(v.into())).cast(SqlType::of(*k));
        let args = args.into_iter().zip(kinds).map(arg).collect();
        let e = Expr::Func { func, args };
        queries.push(format!("SELECT CAST({} AS text)", sql::expr(&e, &[], &[])));
        ours.push(match eval_row(&e, &[], &env) {
            Ok(d) => {
                let mut s = String::new();
                ops::to_text(&d, &Style::default(), &mut s);
                s
            }
            Err(e) => format!("ERROR {} {}", e.state.code(), e.message),
        });
    }
    recorded::check_answers("draws", "", &queries, &ours);
}
