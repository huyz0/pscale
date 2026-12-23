//! `json_to_recordset` and its `jsonb` kin by how many columns there are and
//! how an object's keys stand to them: 100,000 members in all, the reading of
//! the document included. Reports time per member.
//! In Postgres: `SELECT count(c0) FROM json_to_recordset(..) x(c0 int, ..)`.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use pscale_exec::arrays::ArrayOp;
use pscale_exec::batch::Batch;
use pscale_exec::expr::Expr;
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::{Context, build};
use pscale_exec::plan::{PhysicalPlan, SetCall};
use pscale_exec::scalar::eval::Env;
use pscale_exec::sets::SetFunc;
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

const MEMBERS: usize = 100_000;

/// The records of the array that `doc` is, of `n` integers each.
fn plan(oid: u32, doc: String, n: usize) -> PhysicalPlan {
    let text = |s: String| Expr::lit(Datum::Text(s.into()));
    let ty = if oid == 3205 {
        SqlType::JSON
    } else {
        SqlType::JSONB
    };
    let names = Expr::Array {
        op: ArrayOp::Build { nested: false },
        args: (0..n).map(|i| text(format!("c{i}"))).collect(),
        ty: SqlType::of(TypeKind::Text.array().unwrap()),
    };
    let column = |i| Field::new(format!("c{i}"), SqlType::INT4, true);
    PhysicalPlan::Expand {
        input: Box::new(PhysicalPlan::Values {
            schema: Vec::new(),
            rows: vec![Vec::new()],
        }),
        carry: Vec::new(),
        sets: vec![SetCall {
            func: SetFunc::by_oid(oid).unwrap(),
            args: vec![text(doc).cast(ty), names],
            cols: (0..n).map(column).collect(),
        }],
        ordinality: None,
        outer: false,
        on: None,
    }
}

fn bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("records");
    g.sample_size(10);
    g.throughput(Throughput::Elements(MEMBERS as u64));
    let (budget, src) = (MemoryBudget::new(1 << 30), MemSource::default());
    let cx = Context {
        env: Env::default(),
        source: &src,
        interrupt: None,
    };
    let mut rng = Rng::new(1);
    for n in [5, 40, 100] {
        let ordered: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
        let mut mixed = ordered.clone();
        for i in 1..n {
            mixed.swap(i, rng.below(i as u64 + 1) as usize);
        }
        let others = (0..n).map(|i| format!("k{i}")).collect();
        for (order, keys) in [("ordered", ordered), ("mixed", mixed), ("others", others)] {
            let members: Vec<String> = keys.iter().map(|k| format!("\"{k}\":7")).collect();
            let object = format!("{{{}}}", members.join(","));
            let doc = format!("[{}]", vec![object; MEMBERS / n].join(","));
            for (kind, oid) in [("json", 3205), ("jsonb", 3491)] {
                let plan = plan(oid, doc.clone(), n);
                let mut out = Batch::empty();
                g.bench_function(format!("{kind}_{n}_{order}"), |b| {
                    b.iter(|| {
                        let mut op = build(&plan, &budget).unwrap();
                        let mut rows = 0;
                        while op.next(&cx, &mut out).unwrap() {
                            rows += out.rows();
                        }
                        assert_eq!(black_box(rows), MEMBERS / n);
                    });
                });
            }
        }
    }
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
