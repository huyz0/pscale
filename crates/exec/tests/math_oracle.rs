//! Roots, powers and logarithms of `numeric` against recorded answers of
//! Postgres 17, to the last digit: numbers of any size and scale, near one,
//! and those whose exact result lies in the middle between two.

mod common;

use common::recorded;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType};

fn number(rng: &mut Rng) -> String {
    let digits = |rng: &mut Rng, most: u64| -> String {
        let n = 1 + rng.below(most);
        (0..n)
            .map(|_| (b'0' + rng.below(10) as u8) as char)
            .collect()
    };
    match rng.below(9) {
        0 => digits(rng, 2),
        1 => digits(rng, 18),
        2 => format!("0.{}", digits(rng, 20)),
        3 => format!("{}.{}", digits(rng, 3), digits(rng, 4)),
        4 => format!("{}.{}", digits(rng, 12), digits(rng, 12)),
        // Near one, from either side.
        5 => format!("1.{}{}", "0".repeat(rng.below(35) as usize), digits(rng, 3)),
        6 => format!(
            "0.{}{}",
            "9".repeat(1 + rng.below(35) as usize),
            digits(rng, 3)
        ),
        // Of more digits after the point than a result can have, or its square.
        7 if rng.below(2) == 0 => format!("{}e-{}", digits(rng, 38), 1_960 + rng.below(80)),
        7 => format!("{}e-{}", digits(rng, 38), rng.below(16_383)),
        _ => format!("{}e{}", digits(rng, 3), rng.below(60) as i64 - 40),
    }
}

/// Exponents: whole ones, some with zeros after the point, and others.
fn exponent(rng: &mut Rng) -> String {
    let sign = ["", "-"][rng.below(2) as usize];
    match rng.below(7) {
        0 => format!("{sign}{}", rng.below(8)),
        1 => format!("{sign}{}", rng.below(70)),
        2 => format!("{sign}{}", rng.below(5_000)),
        3 => format!("{sign}{}.000", rng.below(20)),
        4 => format!("{sign}{}.5", rng.below(12)),
        5 => format!("{sign}{}e{}", 1 + rng.below(999), rng.below(36)),
        _ => format!("{sign}{}", number(rng)),
    }
}

fn cases(seed: u64, n: usize) -> Vec<Expr> {
    let mut rng = Rng::new(seed);
    let num = |s: String| Expr::lit(Datum::Text(s.into())).cast(SqlType::NUMERIC);
    let mut out = Vec::new();
    let mut call = |oid: u32, args: Vec<Expr>| {
        let func = Func::by_oid(oid).expect("in the table");
        out.push(Expr::Func { func, args });
    };
    for i in 0..n {
        let x = number(&mut rng);
        match i % 7 {
            0 => call(1730, vec![num(x)]),
            1 => call(1732, vec![num(exponent(&mut rng))]),
            2 => call(1734, vec![num(x)]),
            3 => call(1741, vec![num(x)]),
            4 => call(1736, vec![num(x), num(number(&mut rng))]),
            _ => {
                // Half a unit times a number near one lies within Postgres's
                // own error of the middle between two results.
                let near = x.starts_with("1.000") || x.starts_with("0.999");
                let by = match exponent(&mut rng) {
                    by if near && by.ends_with(".5") => format!("{by}371"),
                    by => by,
                };
                let sign = ["", "", "-"][rng.below(3) as usize];
                call(2169, vec![num(format!("{sign}{x}")), num(by)]);
            }
        }
    }
    // Exact results of one digit more than is shown, which round away from
    // zero; and wide results that end in zeros.
    for base in [
        "1.5", "0.5", "2.5", "-0.5", "0.2", "0.15", "2", "-10", "100", "0.1",
    ] {
        for by in -40..=40 {
            call(2169, vec![num(base.into()), num(by.to_string())]);
        }
    }
    // Logarithms near 0, as they are and divided by one another; squares of
    // more digits after the point than twice a root's.
    let tiny = "1.0000000000000000000000000000000000006";
    let less = "0.99999999999999999999999999999998";
    for (base, by) in [
        (tiny, "1.00000000000000000000000000000000001"),
        (less, "1.00000000000000000000000002"),
        (less, tiny),
        ("170141183460469231731687303715884103618e-72", less),
        (tiny, "7"),
        ("7", tiny),
    ] {
        call(1736, vec![num(base.into()), num(by.into())]);
    }
    for by in [
        "4159112563763823536018704498207514235",
        "-1e37",
        "2147483647",
    ] {
        call(2169, vec![num(tiny.into()), num(by.into())]);
    }
    for square in [
        "8074e-2006",
        "6e-2001",
        "25e-2002",
        "1105e-2001",
        "1141e-2001",
        "25e-2000",
        "6e-9286",
        "1e-16383",
    ] {
        call(1730, vec![num(square.into())]);
    }
    out
}

#[test]
fn roots_powers_and_logarithms_match_recorded_postgres() {
    recorded::check_digits("numeric_logs", &cases(1, 1_000));
}

/// The same over other numbers: `PSCALE_FUZZ_SEEDS=<n>` of 20,000 each.
#[test]
#[ignore = "needs a Postgres 17 in PSCALE_PG17"]
fn roots_powers_and_logarithms_match_a_live_postgres() {
    let conn = common::pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let seeds = std::env::var("PSCALE_FUZZ_SEEDS").ok();
    let seeds = seeds.and_then(|s| s.parse().ok()).unwrap_or(1);
    for seed in 0..seeds {
        recorded::check_live(&conn, &cases(100 + seed, 20_000));
    }
}
