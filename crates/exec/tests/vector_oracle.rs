//! `vector` against recorded answers of pgvector 0.8.0 on Postgres 17: texts, casts, dimensions,
//! order, arithmetic and distances (AC-80). To record them the server needs the extension.

mod common;

use common::recorded;
use pscale_exec::batch::{Batch, Column, Sel};
use pscale_exec::eval::eval;
use pscale_exec::expr::{AggExpr, AggFunc, BinaryOp, Expr, Func};
use pscale_exec::memory::MemoryBudget;
use pscale_exec::ops::run_query;
use pscale_exec::plan::{PhysicalPlan, Query};
use pscale_exec::scalar::eval::{Env, eval_row};
use pscale_exec::testgen::Rng;
use pscale_exec::testgen::source::MemSource;
use pscale_exec::types::{Datum, Field, SqlType, TypeKind};

const VECTOR: SqlType = SqlType::of(TypeKind::Vector);

fn text(s: &str, ty: SqlType) -> Expr {
    Expr::lit(Datum::Text(s.into())).cast(ty)
}

fn array(kind: TypeKind) -> SqlType {
    SqlType::of(kind.array().expect("a kind that has arrays"))
}

fn sized(n: i32) -> SqlType {
    SqlType {
        typmod: n,
        ..VECTOR
    }
}

fn int(v: i32) -> Expr {
    Expr::lit(Datum::Int4(v))
}

fn call(oid: u32, args: &[&Expr]) -> Expr {
    Expr::Func {
        func: Func::by_oid(oid).expect("a function"),
        args: args.iter().map(|a| (*a).clone()).collect(),
    }
}

/// `n` elements that `each` gives, as a literal.
fn literal(n: usize, mut each: impl FnMut() -> String) -> String {
    let all: Vec<String> = (0..n).map(|_| each()).collect();
    format!("[{}]", all.join(","))
}

const TEXTS: [&str; 74] = [
    "[1,2,3]",
    "[-1,-2,-3]",
    "[1.,2.,3.]",
    " [ 1,  2 ,    3  ] ",
    "\t\n[\r1\u{b},\u{c}2]\t",
    "[1.23456]",
    "[hello,1]",
    "[NaN,1]",
    "[nan(1_a),1]",
    "[nan(1-a),1]",
    "[nan(1,1]",
    "[-nan]",
    "[Infinity,1]",
    "[-Infinity,1]",
    "[inf]",
    "[infinit]",
    "[+INFx]",
    "[1.5e38,-1.5e38]",
    "[1.5e+38,-1.5e+38]",
    "[1.5e-38,-1.5e-38]",
    "[4e38,1]",
    "[-4e38,1]",
    "[1e400,1]",
    "[1e-46,1]",
    "[-1e-46,1]",
    "[1e-400,-1e-400]",
    "[1e-45,1.17549435e-38]",
    "[3.4028235e38]",
    "[3.40282356e38]",
    "[3.40282357e38]",
    "[1,2,3",
    "[1,2,3]9",
    "[1,2,3] ]",
    "1,2,3",
    "",
    " ",
    "[",
    "[ ",
    "[,",
    "[]",
    "[ ]",
    "[,]",
    "[1,]",
    "[1a]",
    "[1,,3]",
    "[1, ,3]",
    "[1 2]",
    "[1e]",
    "[1e+]",
    "[1e2.5]",
    "[.5,5.,.]",
    "[.5,5.]",
    "[.]",
    "[+1,-1,+.5e1]",
    "[+-1]",
    "[- 1]",
    "[0x10,-0X1.8p1,0x.8]",
    "[0x]",
    "[0xg]",
    "[0x1p200]",
    "[0x1p-200]",
    "[-0x1p-200]",
    "[-0x1p-149]",
    "[0,-0,0.0,-0.0]",
    "[0.1,0.2,0.3]",
    "[16777217,16777219]",
    "[1e10,1e15,1e16,123456789]",
    "[0.0001,0.00001]",
    "[1]é",
    "[é]",
    "é[1]",
    "{1,2}",
    "[1,2}",
    "[[1]]",
];

#[test]
fn texts_and_dimensions_match_recorded_pgvector() {
    let mut out = Vec::new();
    for s in TEXTS {
        out.push(text(s, VECTOR));
        out.extend([1, 2, 3].map(|n| text(s, sized(n))));
        out.push(text(s, VECTOR).cast(array(TypeKind::Float4)));
        out.push(text(s, VECTOR).cast(SqlType::varchar(6)));
    }
    let mut rng = Rng::new(80);
    for bits in [0, 7, 20] {
        // Every size of number, by its bits.
        let mut each = || {
            let v = f32::from_bits((rng.next_u64() >> 32) as u32 >> bits << bits);
            format!("{:e}", if v.is_finite() { v } else { 0.5 })
        };
        out.extend((0..40).map(|_| text(&literal(3, &mut each), VECTOR)));
    }
    for n in [15_999, 16_000, 16_001] {
        let v = text(&literal(n, || "1".into()), VECTOR);
        out.push(call(9020, &[&v]));
    }
    recorded::check("vector_texts", &out);
}

#[test]
fn casts_from_arrays_match_recorded_pgvector() {
    let mut out = Vec::new();
    let arrays = [
        "{1,2,3}",
        "{}",
        "{NULL}",
        "{1,NULL,3}",
        "{{1,2},{3,4}}",
        "{{1}}",
        "[5:6]={1,2}",
        "{16777217,-2147483648,2147483647}",
        "{0.1,-0.5,1.17549435e-38}",
        "{NaN,1}",
        "{1,Infinity}",
        "{-Infinity}",
        "{1e39,1}",
        "{1e-46,1}",
        "{4e38,NaN}",
        "{123456789012345678901234567890.123,-0.000001}",
    ];
    for kind in [
        TypeKind::Int4,
        TypeKind::Float4,
        TypeKind::Float8,
        TypeKind::Numeric,
    ] {
        // A `numeric` of more than 38 digits is refused here before.
        let large = |s: &&str| kind != TypeKind::Numeric || !s.contains("e3");
        for s in arrays.into_iter().filter(large) {
            let v = text(s, array(kind));
            out.push(v.clone().cast(VECTOR));
            out.extend([1, 3].map(|n| v.clone().cast(sized(n))));
        }
    }
    let one = text("[1,2]", VECTOR);
    let no = Expr::lit(Datum::Bool(false));
    for n in [-1, 0, 2, 3] {
        out.push(call(9010, &[&one, &int(n), &no]));
        out.push(call(9015, &[&one, &int(n), &no]));
    }
    // Arrays of vectors: their text, order and casts.
    let many = [
        r#"{"[1,2]","[3]",NULL}"#,
        r#"{"[1,2]","[3,4]"}"#,
        r#"{"[-0,2]","[3,4]"}"#,
        r#"{"[0,2]","[3,4]"}"#,
        r#"{"[1,2]"}"#,
        "{}",
        "{[1]}",
        "{[1,2]}",
    ];
    for a in many {
        let v = text(a, array(TypeKind::Vector));
        out.push(v.clone());
        out.push(v.clone().cast(SqlType {
            typmod: 2,
            ..array(TypeKind::Vector)
        }));
        for b in many {
            for op in COMPARE {
                let other = text(b, array(TypeKind::Vector));
                out.push(v.clone().binary(op, other));
            }
        }
    }
    recorded::check("vector_casts", &out);
}

const COMPARE: [BinaryOp; 6] = [
    BinaryOp::Eq,
    BinaryOp::Ne,
    BinaryOp::Lt,
    BinaryOp::Le,
    BinaryOp::Gt,
    BinaryOp::Ge,
];

/// Of two vectors: every function but those whose sums are rounded.
const EXACT: [u32; 11] = [
    9024, 9025, 9026, 9027, 9028, 9029, 9030, 9031, 9032, 9033, 9034,
];
/// The distances and products.
const ROUNDED: [u32; 7] = [9016, 9017, 9018, 9019, 9035, 9036, 9037];

/// Small whole numbers, whose sums are exact, and some at an edge.
fn small(rng: &mut Rng) -> Vec<String> {
    let edges = [
        "[1,2,3]",
        "[1,2]",
        "[1]",
        "[0,0,0]",
        "[-0,0,-0]",
        "[1,2,4]",
        "[1,2,3,0]",
        "[3e38,3e38,-3e38]",
        "[-3e38,3e38,3e38]",
        "[1e-38,1,1e-38]",
        "[1e-10,1,1e-37]",
        "[1e20,1,1]",
        "[1e-30,0,0]",
        "[-1,-2,-3]",
    ];
    let mut all: Vec<String> = edges.map(String::from).to_vec();
    for n in [2, 3, 7, 8, 9, 31, 32, 33, 40, 63, 65, 100] {
        for _ in 0..2 {
            all.push(literal(n, || (rng.below(21) as i64 - 10).to_string()));
        }
    }
    all
}

#[test]
fn functions_match_recorded_pgvector() {
    let mut rng = Rng::new(81);
    let values = small(&mut rng);
    let mut out = Vec::new();
    let ends = [i32::MIN, -1, 0, 1, 2, 3, 9, i32::MAX];
    for a in &values {
        let x = text(a, VECTOR);
        out.extend([9020, 9021, 9022].map(|f| call(f, &[&x])));
        for from in ends {
            for n in ends {
                out.push(call(9023, &[&x, &int(from), &int(n)]));
            }
        }
        for b in &values {
            // Few of the pairs of different dimensions, which all fail alike.
            if a.matches(',').count() != b.matches(',').count() && !rng.chance(8) {
                continue;
            }
            let y = text(b, VECTOR);
            out.extend(COMPARE.map(|op| x.clone().binary(op, y.clone())));
            out.extend(EXACT.map(|f| call(f, &[&x, &y])));
            out.extend(ROUNDED.map(|f| call(f, &[&x, &y])));
        }
    }
    recorded::check("vector_functions", &out);
}

#[test]
fn distances_of_any_vectors_are_near_recorded_pgvector() {
    let mut rng = Rng::new(82);
    let mut out = Vec::new();
    for n in [1, 2, 5, 8, 13, 31, 32, 33, 64, 100, 128, 301] {
        for scale in [1.0, 1e-3, 1e4] {
            let mut each = || {
                let v = rng.below(1 << 24) as f32 / (1 << 23) as f32 - 1.0;
                format!("{}", v * scale)
            };
            let (a, b) = (literal(n, &mut each), literal(n, &mut each));
            let (x, y) = (text(&a, VECTOR), text(&b, VECTOR));
            out.extend(ROUNDED.map(|f| call(f, &[&x, &y])));
            out.push(call(9021, &[&x]));
        }
    }
    recorded::check_sums("vector_distances", &out);
}

/// Rows of a group's number and a vector or null.
type Rows = Vec<(i32, Option<String>)>;

/// `sum` or `avg` of each group, a line each, or the error.
fn aggregated(func: AggFunc, rows: &Rows, grouped: bool) -> String {
    let budget = MemoryBudget::new(1 << 20);
    let env = Env {
        budget: Some(&budget),
        ..Env::default()
    };
    let value = |v: &Option<String>| match v {
        Some(s) => text(s, VECTOR),
        None => Expr::null(VECTOR),
    };
    let query = Query {
        init: Vec::new(),
        root: PhysicalPlan::HashAggregate {
            input: Box::new(PhysicalPlan::Values {
                schema: vec![
                    Field::new("g", SqlType::INT4, false),
                    Field::new("v", VECTOR, true),
                ],
                rows: rows.iter().map(|(g, v)| vec![int(*g), value(v)]).collect(),
            }),
            group_by: grouped
                .then(|| (Expr::col(0), "g".into()))
                .into_iter()
                .collect(),
            aggs: vec![(AggExpr::new(func, Some(Expr::col(1))), "a".into())],
        },
    };
    let shown = Expr::col(usize::from(grouped)).cast(SqlType::TEXT);
    let all = run_query(&query, &budget, env, &MemSource::default()).and_then(|rows| {
        let mut lines = rows
            .iter()
            .map(|row| {
                Ok(match (&row[0], eval_row(&shown, row, &env)?) {
                    (Datum::Int4(g), Datum::Text(t)) => format!("{g}:{t}"),
                    (_, Datum::Text(t)) => t.to_string(),
                    (Datum::Int4(g), _) => format!("{g}:none"),
                    _ => "none".into(),
                })
            })
            .collect::<pscale_exec::Result<Vec<String>>>()?;
        lines.sort();
        Ok(lines.join("|"))
    });
    match all {
        Ok(s) => s,
        Err(e) => format!("ERROR {} {}", e.state.code(), e.message),
    }
}

#[test]
fn sums_and_averages_match_recorded_pgvector() {
    let mut rng = Rng::new(83);
    let (mut queries, mut here) = (Vec::new(), Vec::new());
    let edges = ["[3e38,1]", "[-3e38,1]", "[1e-45,-0]", "[16777216,0.1]"];
    for round in 0..120 {
        let n = rng.below(12);
        let rows: Rows = (0..n)
            .map(|_| {
                let v = match rng.below(if round % 3 == 0 { 9 } else { 6 }) {
                    0 => None,
                    // Another number of dimensions, or a sum that may be too large.
                    7 => Some(rng.pick(&edges).to_owned()),
                    8 => Some("[1,2,3]".to_owned()),
                    _ => Some(literal(2, || format!("{}", rng.below(2_000) as f32 / 7.0))),
                };
                (rng.below(3) as i32, v)
            })
            .collect();
        let list: Vec<String> = rows
            .iter()
            .map(|(g, v)| match v {
                Some(v) => format!("({g}, '{v}'::vector)"),
                None => format!("({g}, null::vector)"),
            })
            .collect();
        let from = match list.is_empty() {
            true => "(select 1 g, null::vector v where false) r".to_owned(),
            false => format!("(values {}) r(g, v)", list.join(", ")),
        };
        for (name, func) in [("sum", AggFunc::Sum), ("avg", AggFunc::Avg)] {
            queries.push(format!(
                "select coalesce({name}(v)::text, 'none') from {from}"
            ));
            here.push(aggregated(func, &rows, false));
            queries.push(format!(
                "select coalesce(string_agg(g || ':' || coalesce(a::text, 'none'), '|' order by g), '') \
                 from (select g, {name}(v) a from {from} group by g) s"
            ));
            here.push(aggregated(func, &rows, true));
        }
    }
    recorded::check_answers("vector_aggregates", "", &queries, &here);
}

/// Vectors and their texts are counted while they are written, not once they are there.
#[test]
fn vectors_as_text_are_charged_to_the_budget() {
    let rows = 64;
    let elements = vec![-1.234_567_8e-38_f32; 16_000];
    let bytes: Vec<u8> = elements.iter().flat_map(|v| v.to_le_bytes()).collect();
    let v = Datum::Packed(TypeKind::Vector, bytes.into());
    let long = Column::from_datums(SqlType::of(TypeKind::Vector), &vec![v.clone(); rows]).unwrap();
    let ones = Datum::Text(format!("[1{}]", ",1".repeat(15_999)).into());
    let texts = Column::from_datums(SqlType::TEXT, &vec![ones; rows]).unwrap();
    let batch = Batch::new(vec![long, texts], rows);
    for (column, to, bytes) in [
        (0, SqlType::TEXT, rows * 240_000),
        (1, SqlType::of(TypeKind::Vector), rows * 64_000),
    ] {
        let cast = Expr::col(column).cast(to);
        let run = |most| {
            let budget = MemoryBudget::new(most);
            let env = Env {
                budget: Some(&budget),
                ..Env::default()
            };
            let done = eval(&cast, &batch, Sel::All(rows), &env).map(|_| ());
            assert_eq!(budget.used(), 0);
            done
        };
        assert_eq!(run(bytes / 2).unwrap_err().state.code(), "53200");
        run(bytes * 4).unwrap();
    }
}
