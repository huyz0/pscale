//! Random numbers, UUIDs and the clock, per row, against Postgres
//! (`scripts/exec-funcs-vs-pg.sh`).

use std::hint::black_box;
use std::time::{SystemTime, UNIX_EPOCH};

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_crypto::module::ModuleRandom;
use pscale_exec::batch::{BATCH_ROWS, Batch, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::Expr;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::session::Session;
use pscale_exec::testgen::call;
use pscale_exec::types::{Datum, Numeric, TypeKind};

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_micros() as i64 - 946_684_800_000_000
}

fn bench(c: &mut Criterion) {
    let session = Session::new(Box::new(now), Box::new(ModuleRandom::new()));
    let env = Env {
        session: Some(&session),
        ..Env::default()
    };
    let int = |v| Expr::lit(Datum::Int4(v));
    let cents = |mantissa| Expr::lit(Datum::Numeric(Numeric { mantissa, scale: 2 }));
    let cases = [
        ("random", call("random", &[], vec![])),
        (
            "random_int",
            call("random", &[TypeKind::Int4; 2], vec![int(1), int(1000)]),
        ),
        (
            "random_numeric",
            call(
                "random",
                &[TypeKind::Numeric; 2],
                vec![cents(0), cents(99_999)],
            ),
        ),
        ("uuid", call("gen_random_uuid", &[], vec![])),
        ("clock", call("clock_timestamp", &[], vec![])),
    ];
    let b = Batch::new(vec![], BATCH_ROWS);
    let mut g = c.benchmark_group("funcs");
    g.throughput(Throughput::Elements(BATCH_ROWS as u64));
    for (name, e) in &cases {
        g.bench_function(*name, |x| {
            x.iter(|| black_box(eval(e, &b, Sel::All(b.len), &env).unwrap()));
        });
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
