//! Every function of the table over random arguments, against recorded
//! answers of Postgres 17: `func_oracle` has the values one thinks of, and
//! this the others (AC-205).

mod common;

#[path = "common/values.rs"]
mod values;

use common::recorded;
use pscale_exec::expr::{Expr, Func};
use pscale_exec::testgen::Rng;
use pscale_exec::types::{Datum, SqlType, TypeKind};
use values::{asks_catalog, values};

fn sign(rng: &mut Rng) -> &'static str {
    ["", "-"][rng.below(2) as usize]
}

/// A whole number of any size up to `bits`.
fn whole(rng: &mut Rng, bits: u64) -> i64 {
    let v = rng.next_u64() >> (64 - 1 - rng.below(bits));
    if rng.chance(3) { -(v as i64) } else { v as i64 }
}

fn digits(rng: &mut Rng, most: u64) -> String {
    let n = 1 + rng.below(most);
    (0..n)
        .map(|_| char::from(b'0' + rng.below(10) as u8))
        .collect()
}

/// Where a function goes from one way of computing to another.
const STEPS: [f64; 16] = [
    0.25,
    0.5,
    0.843_75,
    1.0,
    1.25,
    2.0,
    1.0 / 0.35,
    6.0,
    28.0,
    30.0,
    60.0,
    90.0,
    180.0,
    360.0,
    268_435_456.0,
    1.0 / 268_435_456.0,
];

fn float(rng: &mut Rng) -> f64 {
    let v = match rng.below(6) {
        0 => rng.pick(&STEPS),
        1 => f64::from_bits(rng.pick(&STEPS).to_bits() + 1),
        2 => f64::from_bits(rng.pick(&STEPS).to_bits() - 1),
        3 => whole(rng, 12) as f64 / 8.0,
        4 => rng.below(1 << 53) as f64 / (1u64 << 53) as f64,
        _ => rng.below(1 << 53) as f64 * 2f64.powi(rng.below(120) as i32 - 110),
    };
    if rng.chance(3) { -v } else { v }
}

/// A date and a time of day.
fn moment(rng: &mut Rng) -> String {
    let year = match rng.below(4) {
        0 => 1 + rng.below(9_999),
        _ => 1_890 + rng.below(160),
    };
    let (month, day) = (1 + rng.below(12), 1 + rng.below(28));
    let bc = if rng.chance(12) { " BC" } else { "" };
    format!("{year:04}-{month:02}-{day:02} {}{bc}", clock(rng))
}

fn clock(rng: &mut Rng) -> String {
    let (h, m, s) = (rng.below(24), rng.below(60), rng.below(60));
    match rng.below(3) {
        0 => format!("{h:02}:{m:02}:{s:02}"),
        1 => format!("{h:02}:00:00.{}", digits(rng, 6)),
        _ => format!("{h:02}:{m:02}:{s:02}.{}", digits(rng, 6)),
    }
}

/// Months, days and a time, each of either sign or none, and near the
/// ones that make up a larger unit.
fn interval(rng: &mut Rng) -> String {
    let part = |rng: &mut Rng, whole: u64| match rng.below(4) {
        0 => 0,
        1 => whole * rng.below(4),
        _ => rng.below(whole * 3),
    };
    let (months, days) = (part(rng, 12), part(rng, 30));
    let (a, b, c) = (sign(rng), sign(rng), sign(rng));
    let hours = part(rng, 24);
    let rest = match rng.below(3) {
        0 => "00:00".into(),
        _ => clock(rng)[3..].to_string(),
    };
    format!("{a}{months} mons {b}{days} days {c}{hours}:{rest}")
}

fn text(rng: &mut Rng) -> String {
    let pieces = [
        "a", "b", "ab", "B", "é", "Ü", "日", "😀", " ", " ", ",", "\\", "'", "\"", "_", "1", "x",
    ];
    (0..rng.below(8)).map(|_| rng.pick(&pieces)).collect()
}

fn random(func: Func, kind: TypeKind, rng: &mut Rng) -> String {
    let known = values(func, kind);
    let any = |rng: &mut Rng| rng.pick(known).to_string();
    // What says how much is made, or what is read by a rule.
    let small = known.contains(&"30")
        || matches!(
            func.name(),
            "repeat" | "lpad" | "rpad" | "factorial" | "chr"
        );
    let ruled = !known.contains(&"Hello wORLD-x9");
    match kind {
        TypeKind::Int2 => whole(rng, 15).to_string(),
        TypeKind::Int4 if small => (rng.below(60) as i64 - 12).to_string(),
        TypeKind::Int4 if matches!(func.args(), [TypeKind::Interval, _]) => any(rng),
        TypeKind::Int4 => whole(rng, 31).to_string(),
        TypeKind::Int8 if small => (rng.below(40) as i64 - 5).to_string(),
        TypeKind::Int8 => whole(rng, 63).to_string(),
        TypeKind::Float4 => (float(rng) as f32).to_string(),
        TypeKind::Float8 => float(rng).to_string(),
        TypeKind::Numeric => match rng.below(3) {
            0 => format!("{}{}", sign(rng), digits(rng, 9)),
            1 => format!("{}{}.{}", sign(rng), digits(rng, 3), digits(rng, 4)),
            _ => format!("{}{}.{}", sign(rng), digits(rng, 10), digits(rng, 7)),
        },
        TypeKind::Text | TypeKind::Bpchar if ruled => any(rng),
        TypeKind::Text | TypeKind::Bpchar => text(rng),
        TypeKind::Bytea => {
            let bytes = (0..rng.below(9)).map(|_| format!("{:02x}", rng.below(256)));
            format!("\\x{}", bytes.collect::<String>())
        }
        TypeKind::Date | TypeKind::Timestamp | TypeKind::TimestampTz => moment(rng),
        TypeKind::Time => clock(rng),
        TypeKind::TimeTz => format!(
            "{}{}{:02}:{:02}",
            clock(rng),
            ["+", "-"][rng.below(2) as usize],
            rng.below(16),
            rng.below(60)
        ),
        TypeKind::Interval => interval(rng),
        _ => any(rng),
    }
}

/// Functions with random answers, of a session, or with an oracle of random
/// arguments of their own.
fn elsewhere(f: Func) -> bool {
    let name = f.name();
    let asks = [
        "statement_timestamp",
        "version",
        "current_setting",
        "pg_get_serial_sequence",
    ];
    let other = |k: &TypeKind| {
        use TypeKind::{Cidr, Inet, Json, Jsonb, Macaddr, Macaddr8, Uuid};
        matches!(k, Cidr | Inet | Json | Jsonb | Macaddr | Macaddr8 | Uuid) || k.element().is_some()
    };
    let begins = ["to_char", "to_date", "to_number", "json", "to_json"];
    let ruled = ["regex", "_escape", "part", "trunc", "extract", "age"];
    f.is_volatile()
        || asks_catalog(f)
        || !f.is_strict()
        || f.args().is_empty()
        || asks.contains(&name)
        // As long as they are told.
        || ["bit", "varbit"].contains(&name)
        // Since today.
        || (name == "age" && f.args().len() == 1)
        // pgvector's: `vector_oracle`.
        || f.oid() >= 9000
        // `search_oracle`.
        || common::is_search(f)
        || f.args().iter().any(other)
        || begins.iter().any(|b| name.starts_with(b))
        || (f.args().contains(&TypeKind::Text) && ruled.iter().any(|r| name.contains(r)))
}

fn cases(seed: u64, n: usize) -> Vec<Expr> {
    let mut out = Vec::new();
    for func in Func::all().filter(|f| !elsewhere(*f)) {
        // Each its own, so that one more function changes no other's.
        let mut rng = Rng::new(seed << 32 | u64::from(func.oid()));
        for _ in 0..n {
            let args = func.args().iter().map(|k| {
                let v = random(func, *k, &mut rng);
                Expr::lit(Datum::Text(v.into())).cast(SqlType::of(*k))
            });
            out.push(Expr::Func {
                func,
                args: args.collect(),
            });
        }
    }
    out
}

#[test]
fn functions_of_random_arguments_match_recorded_postgres() {
    recorded::check_near("functions_random", &cases(1, 24));
}

/// The same over other arguments: `PSCALE_FUZZ_SEEDS=<n>` of 200 a function.
#[test]
#[ignore = "needs a Postgres 17 in PSCALE_PG17"]
fn functions_of_random_arguments_match_a_live_postgres() {
    let conn = common::pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    let seeds = std::env::var("PSCALE_FUZZ_SEEDS").ok();
    let seeds = seeds.and_then(|s| s.parse().ok()).unwrap_or(1);
    for seed in 0..seeds {
        recorded::check_live_near(&conn, &cases(100 + seed, 200));
    }
}
