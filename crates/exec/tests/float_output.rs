//! The text of `real` and `double precision` against a live Postgres 17
//! (AC-201), over a million bit patterns each.

mod common;

use common::pg;
use pscale_exec::scalar::ops;
use pscale_exec::testgen::Rng;
use pscale_exec::types::Datum;

/// `real` and `double precision` print as Postgres prints them,
/// over random bit patterns, integers with many digits, and the
/// neighbours of every power of two and of ten.
#[test]
#[ignore = "needs Postgres 17: PSCALE_PG17"]
fn float_output_matches_live_postgres() {
    let n: usize = std::env::var("PSCALE_REALS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000_000);
    let mut rng = Rng::new(201);
    let mut reals: Vec<u32> = (0..n).map(|_| rng.next_u64() as u32).collect();
    let mut doubles: Vec<u64> = (0..n).map(|_| rng.next_u64()).collect();
    for _ in 0..n / 4 {
        // Few significant digits, and binary fractions that end in 5: ties
        // between two candidates, and decimals on a midpoint.
        let (m, k) = (rng.next_u64() >> 10, rng.below(64) as i32 - 40);
        reals.push(((m >> 29) as f32 * 2f32.powi(k)).to_bits());
        doubles.push((m as f64 * 2f64.powi(k)).to_bits());
        // Decimals of a few places, and the floats beside them.
        let (n, places) = (rng.next_u64() >> (14 + rng.below(40)), rng.below(6) as i32);
        let near = rng.below(3);
        let price = (n as f64 / 10f64.powi(places)).to_bits() + near;
        doubles.push(price.wrapping_sub(1));
        let price = ((n >> 24) as f32 / 10f32.powi(places)).to_bits() + near as u32;
        reals.push(price.wrapping_sub(1));
    }
    for e in -330..310 {
        let text = format!("1e{e}");
        let v: f64 = text.parse().expect("a float");
        doubles.extend([v.to_bits().wrapping_sub(1), v.to_bits(), v.to_bits() + 1]);
        let v: f32 = text.parse().expect("a float");
        reals.extend([v.to_bits().wrapping_sub(1), v.to_bits(), v.to_bits() + 1]);
    }
    for e in 0..2047u64 {
        let b = e << 52;
        doubles.extend([b.wrapping_sub(1), b, b + 1]);
    }
    for e in 0..255u32 {
        let b = e << 23;
        reals.extend([b.wrapping_sub(1), b, b + 1]);
    }
    let reals: Vec<Datum> = reals
        .into_iter()
        .map(|b| Datum::Float4(f32::from_bits(b)))
        .collect();
    let doubles: Vec<Datum> = doubles
        .into_iter()
        .map(|b| Datum::Float8(f64::from_bits(b)))
        .collect();
    compare_output("real", &reals);
    compare_output("double precision", &doubles);
}

/// Sends the values to Postgres in binary, so no text conversion comes
/// before the one compared.
fn compare_output(ty: &str, values: &[Datum]) {
    let conn = pg::conninfo().expect("PSCALE_PG17 names a Postgres 17");
    for chunk in values.chunks(200_000) {
        let path = std::env::temp_dir().join(format!("pscale-floats-{}", std::process::id()));
        std::fs::write(&path, copy_file(chunk)).expect("written");
        let theirs = pg::run(
            &conn,
            &format!(
                "CREATE TEMP TABLE r (n serial, f {ty});\n\
                 \\copy r (f) FROM '{}' WITH (FORMAT binary)\n\
                 SELECT f FROM r ORDER BY n;\n",
                path.display()
            ),
        );
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(theirs.lines().count(), chunk.len());
        for (d, theirs) in chunk.iter().zip(theirs.lines()) {
            let mut mine = String::new();
            ops::to_text(d, Default::default(), &mut mine);
            assert_eq!(mine, theirs, "{d:?}");
        }
    }
}

/// One float column in `COPY`'s binary format.
fn copy_file(values: &[Datum]) -> Vec<u8> {
    let mut out = b"PGCOPY\n\xff\r\n\0\0\0\0\0\0\0\0\0".to_vec();
    for d in values {
        out.extend(1u16.to_be_bytes());
        match d {
            Datum::Float4(v) => {
                out.extend(4u32.to_be_bytes());
                out.extend(v.to_be_bytes());
            }
            Datum::Float8(v) => {
                out.extend(8u32.to_be_bytes());
                out.extend(v.to_be_bytes());
            }
            d => unreachable!("{d:?} is not a float"),
        }
    }
    out.extend(u16::MAX.to_be_bytes());
    out
}
